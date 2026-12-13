// SPDX-License-Identifier: GPL-3.0-or-later
// Live system readings for the dashboard tabs. Everything is sampled on the UI
// thread only while the panel is open, so idle cost stays at zero.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::Ndis::{IfOperStatusUp, NET_LUID_LH};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Performance::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::ProcessStatus::{
    EnumProcesses, GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::Threading::{
    ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetProcessTimes, GetSystemTimes, OpenProcess,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    QueryFullProcessImageNameW,
};
use windows::core::{GUID, PCWSTR, PWSTR, w};

use crate::storage;
use crate::win32::{wide, wide_to_string};

pub const HISTORY: usize = 60;
/// Duration covered by the sparkline at one sample per `SAMPLE_INTERVAL`.
pub const HISTORY_SECONDS: usize = HISTORY * 1500 / 1000;

#[derive(Clone, Default)]
pub struct DiskInfo {
    pub letter: char,
    pub label: String,
    pub free: u64,
    pub total: u64,
    pub model: String,
    pub kind: storage::DiskKind,
    pub temperature: Option<f32>,
    pub health: Option<storage::Health>,
    pub lifetime_read: Option<u64>,
    pub lifetime_written: Option<u64>,
    pub boot_read: Option<u64>,
    pub boot_written: Option<u64>,
}

impl DiskInfo {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.free)
    }

    pub fn used_fraction(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            self.used() as f32 / self.total as f32
        }
    }
}

#[derive(Clone, Default)]
pub struct PowerInfo {
    pub has_battery: bool,
    pub percent: u8,
    pub charging: bool,
    pub on_ac: bool,
    pub saver: bool,
    pub seconds_left: Option<u32>,
    pub plan: String,
}

struct GpuSampler {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

impl GpuSampler {
    fn new() -> Option<Self> {
        // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let mut counter = PDH_HCOUNTER::default();
            let path = w!("\\GPU Engine(*)\\Utilization Percentage");
            if PdhAddEnglishCounterW(query, path, 0, &mut counter) != 0 {
                let _ = PdhCloseQuery(query);
                return None;
            }
            // Prime the counter; the first read otherwise returns nothing.
            let _ = PdhCollectQueryData(query);
            Some(Self { query, counter })
        }
    }

    fn sample(&mut self) -> Option<f32> {
        // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let mut size = 0u32;
            let mut count = 0u32;
            let status = PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                None,
            );
            if status != PDH_MORE_DATA || size == 0 {
                return None;
            }
            // Keep the buffer 8-byte aligned for the item array.
            let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
            let mut size = (buffer.len() * 8) as u32;
            let status = PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                Some(buffer.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W),
            );
            if status != 0 {
                return None;
            }
            let items = std::slice::from_raw_parts(
                buffer.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W,
                count as usize,
            );
            let mut total = 0.0f64;
            let mut any = false;
            for item in items {
                if item.FmtValue.CStatus != PDH_CSTATUS_VALID_DATA {
                    continue;
                }
                let name = item.szName.to_string().unwrap_or_default();
                if name.contains("engtype_3d") {
                    total += item.FmtValue.Anonymous.doubleValue;
                    any = true;
                }
            }
            if !any {
                return Some(0.0);
            }
            Some(total.clamp(0.0, 100.0) as f32)
        }
    }
}

impl Drop for GpuSampler {
    fn drop(&mut self) {
        // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
        unsafe {
            let _ = PdhCloseQuery(self.query);
        }
    }
}

struct DiskSampler {
    query: PDH_HQUERY,
    read_rate: PDH_HCOUNTER,
    write_rate: PDH_HCOUNTER,
}

impl DiskSampler {
    fn new() -> Option<Self> {
        // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let mut read_rate = PDH_HCOUNTER::default();
            let mut write_rate = PDH_HCOUNTER::default();
            let counters = [
                (w!("\\LogicalDisk(*)\\Disk Read Bytes/sec"), &mut read_rate),
                (
                    w!("\\LogicalDisk(*)\\Disk Write Bytes/sec"),
                    &mut write_rate,
                ),
            ];
            for (path, counter) in counters {
                if PdhAddEnglishCounterW(query, path, 0, counter) != 0 {
                    let _ = PdhCloseQuery(query);
                    return None;
                }
            }
            let _ = PdhCollectQueryData(query);
            Some(Self {
                query,
                read_rate,
                write_rate,
            })
        }
    }

    fn sample(&mut self) -> Option<HashMap<char, DiskIo>> {
        // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let read_rates = pdh_array(self.read_rate)?;
            let write_rates = pdh_array(self.write_rate)?;

            let mut map: HashMap<char, DiskIo> = HashMap::new();
            for (name, value) in read_rates {
                if let Some(letter) = letter_of(&name) {
                    map.entry(letter).or_default().read_rate = value;
                }
            }
            for (name, value) in write_rates {
                if let Some(letter) = letter_of(&name) {
                    map.entry(letter).or_default().write_rate = value;
                }
            }
            Some(map)
        }
    }
}

impl Drop for DiskSampler {
    fn drop(&mut self) {
        // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
        unsafe {
            let _ = PdhCloseQuery(self.query);
        }
    }
}

fn letter_of(instance: &str) -> Option<char> {
    let bytes = instance.trim().as_bytes();
    if bytes.len() == 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        Some((bytes[0] as char).to_ascii_uppercase())
    } else {
        None
    }
}

fn pdh_array(counter: PDH_HCOUNTER) -> Option<HashMap<String, f64>> {
    // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
    unsafe {
        let mut size = 0u32;
        let mut count = 0u32;
        let status =
            PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, None);
        if status != PDH_MORE_DATA || size == 0 {
            return None;
        }
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let mut size = (buffer.len() * 8) as u32;
        let status = PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_DOUBLE,
            &mut size,
            &mut count,
            Some(buffer.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W),
        );
        if status != 0 {
            return None;
        }
        let items = std::slice::from_raw_parts(
            buffer.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W,
            count as usize,
        );
        let mut out = HashMap::new();
        for item in items {
            if item.FmtValue.CStatus != PDH_CSTATUS_VALID_DATA {
                continue;
            }
            let name = item.szName.to_string().unwrap_or_default();
            out.insert(name, item.FmtValue.Anonymous.doubleValue);
        }
        Some(out)
    }
}

/// Snapshot produced off the UI thread. SMART/health enumeration opens every
/// physical drive, and the first volume query can take hundreds of
/// milliseconds, so neither belongs on the paint thread.
struct StorageSnapshot {
    physical: Vec<storage::PhysicalDisk>,
    disks: Vec<DiskInfo>,
}

struct StorageWorker {
    request: Sender<()>,
    result: Receiver<StorageSnapshot>,
    pending: bool,
}

impl StorageWorker {
    fn start() -> Option<Self> {
        let (request, requests) = mpsc::channel::<()>();
        let (results, result) = mpsc::channel::<StorageSnapshot>();
        thread::Builder::new()
            .name("panelseven-storage".into())
            .spawn(move || {
                let snapshot = || {
                    let physical = storage::query_all();
                    let disks = read_disks(&physical);
                    StorageSnapshot { physical, disks }
                };
                // Warm the cache once at startup so the first panel open does
                // not wait for the volume and SMART queries.
                if results.send(snapshot()).is_err() {
                    return;
                }
                while requests.recv().is_ok() {
                    if results.send(snapshot()).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self {
            request,
            result,
            // The initial warm-up snapshot is already in flight.
            pending: true,
        })
    }
}

pub const SAMPLE_INTERVAL: Duration = Duration::from_millis(1500);
const PROCESS_INTERVAL: Duration = Duration::from_secs(5);
const STORAGE_INTERVAL: Duration = Duration::from_secs(30);

/// The parts of the dashboard the current tab actually displays. CPU and
/// memory are always sampled because they are cheap; everything else is
/// skipped when it is not on screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Focus {
    pub gpu: bool,
    pub processes: bool,
    pub net: bool,
    pub disks: bool,
    pub power: bool,
    pub storage: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProcessSort {
    #[default]
    Cpu,
    Ram,
}

#[derive(Clone, Default)]
pub struct DiskIo {
    pub read_rate: f64,
    pub write_rate: f64,
}

struct NetInterface {
    luid: u64,
    name: String,
    link: u64,
    traffic: u64,
}

struct NetSample {
    rx_rate: f64,
    tx_rate: f64,
    rx_total: u64,
    tx_total: u64,
    name: String,
    link: u64,
}

struct DiskSample {
    disks: Vec<DiskInfo>,
    read_rate: f64,
    write_rate: f64,
}

struct Snapshot {
    cpu: f32,
    mem_used: u64,
    mem_total: u64,
    gpu: Option<f32>,
    net: Option<NetSample>,
    disks: Option<DiskSample>,
    power: Option<PowerInfo>,
    uptime: u64,
    processes: u32,
    top_cpu: Option<Vec<(String, f32)>>,
    top_ram: Option<Vec<(String, u64)>>,
}

#[derive(Clone, Copy)]
enum Command {
    Enable(bool),
    Focus(Focus, ProcessSort),
    SampleNow,
}

struct MetricsWorker {
    commands: Sender<Command>,
    snapshots: Receiver<Snapshot>,
}

pub struct Metrics {
    pub cpu: f32,
    pub cpu_history: VecDeque<f32>,
    pub mem_used: u64,
    pub mem_total: u64,
    pub mem_history: VecDeque<f32>,
    pub gpu: Option<f32>,
    pub gpu_history: VecDeque<f32>,
    pub top_cpu: Vec<(String, f32)>,
    pub top_ram: Vec<(String, u64)>,

    pub rx_rate: f64,
    pub tx_rate: f64,
    pub rx_total: u64,
    pub tx_total: u64,
    pub rx_history: VecDeque<f32>,
    pub tx_history: VecDeque<f32>,
    pub net_name: String,
    pub net_link: u64,

    pub disks: Vec<DiskInfo>,
    pub disk_read_rate: f64,
    pub disk_write_rate: f64,
    pub disk_read_history: VecDeque<f32>,
    pub disk_write_history: VecDeque<f32>,
    pub power: PowerInfo,
    pub uptime: u64,
    pub processes: u32,

    worker: Option<MetricsWorker>,
    focus: Focus,
    sort: ProcessSort,
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            cpu: 0.0,
            cpu_history: std::iter::repeat_n(0.0, HISTORY).collect(),
            mem_used: 0,
            mem_total: 0,
            mem_history: std::iter::repeat_n(0.0, HISTORY).collect(),
            gpu: None,
            gpu_history: std::iter::repeat_n(0.0, HISTORY).collect(),
            top_cpu: Vec::new(),
            top_ram: Vec::new(),
            rx_rate: 0.0,
            tx_rate: 0.0,
            rx_total: 0,
            tx_total: 0,
            rx_history: std::iter::repeat_n(0.0, HISTORY).collect(),
            tx_history: std::iter::repeat_n(0.0, HISTORY).collect(),
            net_name: String::new(),
            net_link: 0,
            disks: Vec::new(),
            disk_read_rate: 0.0,
            disk_write_rate: 0.0,
            disk_read_history: std::iter::repeat_n(0.0, HISTORY).collect(),
            disk_write_history: std::iter::repeat_n(0.0, HISTORY).collect(),
            power: PowerInfo::default(),
            uptime: 0,
            processes: 0,
            worker: None,
            focus: Focus::default(),
            sort: ProcessSort::Cpu,
        }
    }
}

impl Metrics {
    /// Start the sampling thread. All measurement happens there; the UI thread
    /// only applies the snapshots and pushes history points.
    pub fn start(&mut self) {
        let (commands, command_rx) = mpsc::channel();
        let (snapshot_tx, snapshots) = mpsc::channel();
        let spawned = thread::Builder::new()
            .name("panelseven-metrics".into())
            .spawn(move || worker_loop(command_rx, snapshot_tx))
            .is_ok();
        if spawned {
            self.worker = Some(MetricsWorker {
                commands,
                snapshots,
            });
        }
    }

    pub fn begin_session(&mut self) {
        self.seed_histories();
        if let Some(worker) = &self.worker {
            let _ = worker.commands.send(Command::Enable(true));
        }
    }

    pub fn end_session(&mut self) {
        if let Some(worker) = &self.worker {
            let _ = worker.commands.send(Command::Enable(false));
        }
    }

    /// Tell the sampler which parts of the dashboard are on screen. Cheap to
    /// call on every tick; commands are only sent when something changed.
    pub fn set_focus(&mut self, focus: Focus, sort: ProcessSort) {
        let focus_changed = self.focus != focus;
        let sort_changed = self.sort != sort;

        if focus_changed {
            if focus.net && !self.focus.net {
                fill(&mut self.rx_history, 0.0);
                fill(&mut self.tx_history, 0.0);
            }
            if focus.disks && !self.focus.disks {
                fill(&mut self.disk_read_history, 0.0);
                fill(&mut self.disk_write_history, 0.0);
            }
            if focus.gpu && !self.focus.gpu {
                fill(&mut self.gpu_history, self.gpu.unwrap_or(0.0));
            }
            if focus.processes && !self.focus.processes {
                self.top_cpu.clear();
                self.top_ram.clear();
            }
            self.focus = focus;
        }
        if sort_changed {
            self.sort = sort;
            self.top_cpu.clear();
            self.top_ram.clear();
        }

        if (focus_changed || sort_changed)
            && let Some(worker) = &self.worker
        {
            let _ = worker.commands.send(Command::Focus(self.focus, self.sort));
        }
    }

    /// Ask the sampler for a reading immediately, for example after a tab
    /// switch or when the process sort changes.
    pub fn sample_now(&mut self) {
        if let Some(worker) = &self.worker {
            let _ = worker.commands.send(Command::SampleNow);
        }
    }

    /// Apply any finished snapshots. Returns true when the display changed.
    pub fn poll(&mut self) -> bool {
        let Some(worker) = self.worker.as_ref() else {
            return false;
        };
        let mut batch = Vec::new();
        while let Ok(snapshot) = worker.snapshots.try_recv() {
            batch.push(snapshot);
        }
        if batch.is_empty() {
            return false;
        }
        for snapshot in batch {
            self.apply(snapshot);
        }
        true
    }

    fn apply(&mut self, snapshot: Snapshot) {
        self.cpu = snapshot.cpu;
        push(&mut self.cpu_history, snapshot.cpu);

        self.mem_used = snapshot.mem_used;
        self.mem_total = snapshot.mem_total;
        let memory = self.mem_fraction() * 100.0;
        push(&mut self.mem_history, memory);

        if let Some(gpu) = snapshot.gpu {
            self.gpu = Some(gpu);
            push(&mut self.gpu_history, gpu);
        }

        if let Some(net) = snapshot.net {
            self.rx_rate = net.rx_rate;
            self.tx_rate = net.tx_rate;
            self.rx_total = net.rx_total;
            self.tx_total = net.tx_total;
            self.net_name = net.name;
            self.net_link = net.link;
            push(&mut self.rx_history, net.rx_rate as f32);
            push(&mut self.tx_history, net.tx_rate as f32);
        }

        if let Some(disks) = snapshot.disks {
            self.disks = disks.disks;
            self.disk_read_rate = disks.read_rate;
            self.disk_write_rate = disks.write_rate;
            push(&mut self.disk_read_history, disks.read_rate as f32);
            push(&mut self.disk_write_history, disks.write_rate as f32);
        }

        if let Some(power) = snapshot.power {
            self.power = power;
        }

        self.uptime = snapshot.uptime;
        self.processes = snapshot.processes;

        if let Some(top) = snapshot.top_cpu {
            self.top_cpu = top;
        }
        if let Some(top) = snapshot.top_ram {
            self.top_ram = top;
        }
    }

    fn seed_histories(&mut self) {
        let cpu = self.cpu;
        fill(&mut self.cpu_history, cpu);
        let memory = self.mem_fraction() * 100.0;
        fill(&mut self.mem_history, memory);
        fill(&mut self.gpu_history, self.gpu.unwrap_or(0.0));
        fill(&mut self.rx_history, self.rx_rate as f32);
        fill(&mut self.tx_history, self.tx_rate as f32);
        fill(&mut self.disk_read_history, self.disk_read_rate as f32);
        fill(&mut self.disk_write_history, self.disk_write_rate as f32);
        self.top_cpu.clear();
        self.top_ram.clear();
    }

    pub fn mem_fraction(&self) -> f32 {
        if self.mem_total == 0 {
            0.0
        } else {
            self.mem_used as f32 / self.mem_total as f32
        }
    }
}

fn fill(history: &mut VecDeque<f32>, value: f32) {
    history.clear();
    history.extend(std::iter::repeat_n(value, HISTORY));
}

fn worker_loop(commands: Receiver<Command>, snapshots: Sender<Snapshot>) {
    let mut sampler = Sampler::new();
    let mut enabled = false;

    loop {
        if !enabled {
            match commands.recv() {
                Ok(Command::Enable(true)) => {
                    enabled = true;
                    sampler.begin();
                    // Let the CPU and network counters accumulate a little so
                    // the first displayed reading is meaningful.
                    thread::sleep(Duration::from_millis(180));
                    if snapshots.send(sampler.sample()).is_err() {
                        break;
                    }
                }
                Ok(Command::Focus(focus, sort)) => sampler.set_focus(focus, sort),
                Ok(Command::Enable(false)) | Ok(Command::SampleNow) => {}
                Err(_) => break,
            }
            continue;
        }

        match commands.recv_timeout(SAMPLE_INTERVAL) {
            Ok(Command::Enable(false)) => enabled = false,
            Ok(Command::Enable(true)) => {}
            Ok(Command::Focus(focus, sort)) => {
                sampler.set_focus(focus, sort);
                if snapshots.send(sampler.sample()).is_err() {
                    break;
                }
            }
            Ok(Command::SampleNow) => {
                if snapshots.send(sampler.sample()).is_err() {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if snapshots.send(sampler.sample()).is_err() {
                    break;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

struct Sampler {
    focus: Focus,
    sort: ProcessSort,

    last_cpu: Option<(u64, u64, u64)>,
    last_sample: Option<Instant>,
    last_net: Option<(u64, u64)>,
    rx_total: u64,
    tx_total: u64,
    net_ifaces: Vec<NetInterface>,
    net_sampled: Option<Instant>,

    gpu_sampler: Option<GpuSampler>,
    gpu_failed: bool,

    disk_sampler: Option<DiskSampler>,
    disk_failed: bool,
    physical_disks: Vec<storage::PhysicalDisk>,
    disks: Vec<DiskInfo>,
    storage_sampled: Option<Instant>,
    storage_worker: Option<StorageWorker>,
    drive_mask: u32,
    plan_cache: Option<(String, Instant)>,

    proc_times: HashMap<u32, u64>,
    proc_names: HashMap<u32, String>,
    proc_sampled: Option<Instant>,
    proc_force: bool,
    top_cpu: Vec<(String, f32)>,
    top_ram: Vec<(String, u64)>,
}

impl Sampler {
    fn new() -> Self {
        Self {
            focus: Focus::default(),
            sort: ProcessSort::Cpu,
            last_cpu: None,
            last_sample: None,
            last_net: None,
            rx_total: 0,
            tx_total: 0,
            net_ifaces: Vec::new(),
            net_sampled: None,
            gpu_sampler: None,
            gpu_failed: false,
            disk_sampler: None,
            disk_failed: false,
            physical_disks: Vec::new(),
            disks: Vec::new(),
            storage_sampled: None,
            storage_worker: StorageWorker::start(),
            drive_mask: 0,
            plan_cache: None,
            proc_times: HashMap::new(),
            proc_names: HashMap::new(),
            proc_sampled: None,
            proc_force: false,
            top_cpu: Vec::new(),
            top_ram: Vec::new(),
        }
    }

    fn begin(&mut self) {
        // Reset the deltas so a panel opened after a long sleep does not show a
        // giant average rate for the gap.
        self.last_cpu = Some(system_times());
        let (rx, tx, _, _) = net_totals(&mut self.net_ifaces, &mut self.net_sampled);
        self.last_net = Some((rx, tx));
        self.last_sample = Some(Instant::now());
        self.rx_total = 0;
        self.tx_total = 0;
        self.proc_times.clear();
        self.proc_names.clear();
        self.proc_sampled = None;
        self.proc_force = false;
        self.top_cpu.clear();
        self.top_ram.clear();
        self.storage_sampled = None;
    }

    fn set_focus(&mut self, focus: Focus, sort: ProcessSort) {
        if focus != self.focus {
            if focus.net && !self.focus.net {
                let (rx, tx, _, _) = net_totals(&mut self.net_ifaces, &mut self.net_sampled);
                self.last_net = Some((rx, tx));
            }
            if focus.processes && !self.focus.processes {
                self.proc_times.clear();
                self.proc_names.clear();
                self.proc_sampled = None;
                self.proc_force = true;
                self.top_cpu.clear();
                self.top_ram.clear();
            }
            if focus.storage && !self.focus.storage {
                self.storage_sampled = None;
            }
            self.focus = focus;
        }
        if sort != self.sort {
            self.sort = sort;
            self.proc_force = true;
            self.top_cpu.clear();
            self.top_ram.clear();
        }
    }

    fn sample(&mut self) -> Snapshot {
        let now = Instant::now();

        let (idle, kernel, user) = system_times();
        let cpu = if let Some((last_idle, last_kernel, last_user)) = self.last_cpu {
            let idle_delta = idle.saturating_sub(last_idle);
            let total_delta = kernel.saturating_sub(last_kernel) + user.saturating_sub(last_user);
            if total_delta > 0 {
                let busy = total_delta.saturating_sub(idle_delta);
                (busy as f32 / total_delta as f32 * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            }
        } else {
            0.0
        };
        self.last_cpu = Some((idle, kernel, user));

        let mut memory = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        let mut mem_used = 0;
        let mut mem_total = 0;
        // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
        if unsafe { GlobalMemoryStatusEx(&mut memory) }.is_ok() {
            mem_total = memory.ullTotalPhys;
            mem_used = memory.ullTotalPhys.saturating_sub(memory.ullAvailPhys);
        }

        let gpu = if self.focus.gpu {
            if self.gpu_sampler.is_none() && !self.gpu_failed {
                self.gpu_sampler = GpuSampler::new();
                if self.gpu_sampler.is_none() {
                    self.gpu_failed = true;
                }
            }
            self.gpu_sampler
                .as_mut()
                .and_then(|sampler| sampler.sample())
        } else {
            None
        };

        let net = if self.focus.net {
            let (rx, tx, name, link) = net_totals(&mut self.net_ifaces, &mut self.net_sampled);
            let (rx_rate, tx_rate) = if let Some((last_rx, last_tx)) = self.last_net {
                let elapsed = self
                    .last_sample
                    .map_or(1.0, |at| now.duration_since(at).as_secs_f64())
                    .max(0.25);
                let rx_delta = rx.saturating_sub(last_rx);
                let tx_delta = tx.saturating_sub(last_tx);
                self.rx_total = self.rx_total.saturating_add(rx_delta);
                self.tx_total = self.tx_total.saturating_add(tx_delta);
                (rx_delta as f64 / elapsed, tx_delta as f64 / elapsed)
            } else {
                (0.0, 0.0)
            };
            self.last_net = Some((rx, tx));
            Some(NetSample {
                rx_rate,
                tx_rate,
                rx_total: self.rx_total,
                tx_total: self.tx_total,
                name,
                link,
            })
        } else {
            None
        };
        self.last_sample = Some(now);

        let mut disk_sample = None;
        if self.focus.disks || self.focus.storage {
            // Take a finished snapshot first. Only ask for a new one when the
            // previous request has completed, so the worker never queues up.
            let refreshed = self.storage_worker.as_mut().and_then(|worker| {
                worker.result.try_recv().ok().inspect(|_| {
                    worker.pending = false;
                })
            });
            if let Some(snapshot) = refreshed {
                self.physical_disks = snapshot.physical;
                self.disks = snapshot.disks;
                self.storage_sampled = Some(now);
            }

            // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
            let mask = unsafe { GetLogicalDrives() };
            if mask != self.drive_mask {
                self.drive_mask = mask;
                self.storage_sampled = None;
            }

            if self.focus.storage
                && self
                    .storage_sampled
                    .is_none_or(|at| now.duration_since(at) >= STORAGE_INTERVAL)
            {
                if let Some(worker) = self.storage_worker.as_mut() {
                    if !worker.pending && worker.request.send(()).is_ok() {
                        worker.pending = true;
                    }
                } else {
                    self.physical_disks = storage::query_all();
                    self.disks = read_disks(&self.physical_disks);
                    self.storage_sampled = Some(now);
                }
            }
        }

        if self.focus.disks {
            refresh_disk_space(&mut self.disks);

            if self.disk_sampler.is_none() && !self.disk_failed {
                // Created here, on the metrics thread, so the sampler never
                // crosses threads and never needs an unsafe Send impl.
                self.disk_sampler = DiskSampler::new();
                if self.disk_sampler.is_none() {
                    self.disk_failed = true;
                }
            }
            let map = self
                .disk_sampler
                .as_mut()
                .and_then(|sampler| sampler.sample())
                .unwrap_or_default();
            let read_rate = map.values().map(|io| io.read_rate).sum();
            let write_rate = map.values().map(|io| io.write_rate).sum();
            disk_sample = Some(DiskSample {
                disks: self.disks.clone(),
                read_rate,
                write_rate,
            });
        }

        let power = if self.focus.power {
            Some(read_power(&mut self.plan_cache))
        } else {
            None
        };
        // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
        let uptime = unsafe { GetTickCount64() } / 1000;
        let processes = process_count();

        let mut top_cpu = None;
        let mut top_ram = None;
        if self.focus.processes {
            let due = self.proc_force
                || self
                    .proc_sampled
                    .is_none_or(|at| now.duration_since(at) >= PROCESS_INTERVAL);
            if due {
                self.sample_processes(now);
            }
            if self.sort == ProcessSort::Cpu {
                top_cpu = Some(self.top_cpu.clone());
            } else {
                top_ram = Some(self.top_ram.clone());
            }
        }

        Snapshot {
            cpu,
            mem_used,
            mem_total,
            gpu,
            net,
            disks: disk_sample,
            power,
            uptime,
            processes,
            top_cpu,
            top_ram,
        }
    }

    fn sample_processes(&mut self, now: Instant) {
        let mut pids = vec![0u32; 2048];
        let mut needed = 0u32;
        let size = (pids.len() * std::mem::size_of::<u32>()) as u32;
        // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
        if unsafe { EnumProcesses(pids.as_mut_ptr(), size, &mut needed) }.is_err() {
            return;
        }
        let count = (needed as usize / std::mem::size_of::<u32>()).min(pids.len());
        let want_memory = self.sort == ProcessSort::Ram;
        let had_baseline = !self.proc_times.is_empty();

        let mut current = HashMap::with_capacity(count);
        // pid, CPU time delta (100 ns), working set
        let mut samples: Vec<(u32, u64, u64)> = Vec::with_capacity(count);
        for &pid in &pids[..count] {
            if pid == 0 {
                continue;
            }
            let access = if want_memory {
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ
            } else {
                PROCESS_QUERY_LIMITED_INFORMATION
            };
            // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
            let handle = unsafe {
                OpenProcess(access, false, pid)
                    .or_else(|_| OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid))
            };
            let Ok(handle) = handle else {
                continue;
            };

            let mut creation = FILETIME::default();
            let mut exit = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
            let times_ok = unsafe {
                GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user)
            }
            .is_ok();

            let working_set = if want_memory {
                let mut counters = PROCESS_MEMORY_COUNTERS_EX {
                    cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
                    ..Default::default()
                };
                // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
                let memory_ok = unsafe {
                    GetProcessMemoryInfo(
                        handle,
                        &mut counters as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
                        counters.cb,
                    )
                }
                .is_ok();
                if memory_ok {
                    counters.WorkingSetSize as u64
                } else {
                    0
                }
            } else {
                0
            };

            if !self.proc_names.contains_key(&pid)
                && let Some(name) = process_name_from_handle(handle)
            {
                self.proc_names.insert(pid, name);
            }

            // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
            let _ = unsafe { CloseHandle(handle) };
            if !times_ok {
                continue;
            }

            let cpu = filetime(kernel).saturating_add(filetime(user));
            current.insert(pid, cpu);
            let delta = self
                .proc_times
                .get(&pid)
                .map_or(0, |previous| cpu.saturating_sub(*previous));
            samples.push((pid, delta, working_set));
        }
        self.proc_times = current;
        self.proc_names
            .retain(|pid, _| self.proc_times.contains_key(pid));

        let elapsed = self
            .proc_sampled
            .map_or(PROCESS_INTERVAL.as_secs_f64(), |at| {
                now.duration_since(at).as_secs_f64()
            })
            .max(0.5);
        self.proc_sampled = Some(now);
        self.proc_force = !had_baseline;
        // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
        let cores = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1) as f64;

        // Sum per app name so multiple child processes do not fill the list.
        let mut cpu_by_name: HashMap<String, f64> = HashMap::new();
        let mut ram_by_name: HashMap<String, u64> = HashMap::new();
        for (pid, delta, working_set) in &samples {
            let Some(name) = self.proc_names.get(pid) else {
                continue;
            };
            if *delta > 0 {
                *cpu_by_name.entry(name.clone()).or_default() +=
                    *delta as f64 / 10_000_000.0 / elapsed / cores * 100.0;
            }
            if *working_set > 0 {
                *ram_by_name.entry(name.clone()).or_default() += working_set;
            }
        }

        let mut cpu: Vec<(String, f32)> = cpu_by_name
            .into_iter()
            .filter(|(_, percent)| *percent >= 0.05)
            .map(|(name, percent)| (name, percent as f32))
            .collect();
        cpu.sort_by(|a, b| b.1.total_cmp(&a.1));
        self.top_cpu = cpu.into_iter().take(6).collect();

        if want_memory {
            let mut ram: Vec<(String, u64)> = ram_by_name.into_iter().collect();
            ram.sort_by_key(|entry| std::cmp::Reverse(entry.1));
            self.top_ram = ram.into_iter().take(6).collect();
        }
    }
}

fn push(history: &mut VecDeque<f32>, value: f32) {
    if history.len() == HISTORY {
        history.pop_front();
    }
    history.push_back(value);
}

fn system_times() -> (u64, u64, u64) {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
    unsafe {
        let _ = GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user));
    }
    (filetime(idle), filetime(kernel), filetime(user))
}

fn filetime(value: FILETIME) -> u64 {
    ((value.dwHighDateTime as u64) << 32) | value.dwLowDateTime as u64
}

fn net_totals(
    cache: &mut Vec<NetInterface>,
    sampled: &mut Option<Instant>,
) -> (u64, u64, String, u64) {
    // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
    unsafe {
        // Rebuild the interface table only when it might have changed. Between
        // rebuilds, reading the cached rows directly avoids allocating and
        // filtering the whole NDIS table every second.
        if cache.is_empty() || sampled.is_none_or(|at| at.elapsed() >= Duration::from_secs(10)) {
            let mut table: *mut MIB_IF_TABLE2 = null_mut();
            if GetIfTable2(&mut table).0 != 0 || table.is_null() {
                return (0, 0, String::new(), 0);
            }
            let raw = table;
            let table = &*raw;
            let rows = std::slice::from_raw_parts(table.Table.as_ptr(), table.NumEntries as usize);

            cache.clear();
            let mut rx = 0u64;
            let mut tx = 0u64;
            for row in rows {
                if row.OperStatus != IfOperStatusUp {
                    continue;
                }
                if row.Type != IF_TYPE_ETHERNET_CSMACD && row.Type != IF_TYPE_IEEE80211 {
                    continue;
                }
                rx = rx.saturating_add(row.InOctets);
                tx = tx.saturating_add(row.OutOctets);
                cache.push(NetInterface {
                    luid: row.InterfaceLuid.Value,
                    name: wide_to_string(&row.Alias),
                    link: row.ReceiveLinkSpeed,
                    traffic: row.InOctets.saturating_add(row.OutOctets),
                });
            }

            FreeMibTable(raw as *const c_void);
            *sampled = Some(Instant::now());
            return net_summary(cache, rx, tx);
        }

        let mut rx = 0u64;
        let mut tx = 0u64;
        let mut stale = false;
        for iface in cache.iter_mut() {
            let mut row = MIB_IF_ROW2 {
                InterfaceLuid: NET_LUID_LH { Value: iface.luid },
                ..Default::default()
            };
            if GetIfEntry2(&mut row).0 != 0 {
                // The adapter disappeared: force a table rebuild next time.
                stale = true;
                break;
            }
            rx = rx.saturating_add(row.InOctets);
            tx = tx.saturating_add(row.OutOctets);
            iface.link = row.ReceiveLinkSpeed;
            iface.traffic = row.InOctets.saturating_add(row.OutOctets);
        }
        if stale {
            cache.clear();
            *sampled = None;
            return (0, 0, String::new(), 0);
        }
        net_summary(cache, rx, tx)
    }
}

fn net_summary(cache: &[NetInterface], rx: u64, tx: u64) -> (u64, u64, String, u64) {
    let best = cache.iter().max_by_key(|iface| iface.traffic);
    let (name, link) = best.map_or((String::new(), 0), |iface| (iface.name.clone(), iface.link));
    (rx, tx, name, link)
}

fn refresh_disk_space(disks: &mut [DiskInfo]) {
    for disk in disks {
        let root = format!("{}:\\", disk.letter);
        let root_w = wide(&root);
        let mut free = 0u64;
        let mut total = 0u64;
        let mut available = 0u64;
        // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
        if unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR(root_w.as_ptr()),
                Some(&mut available),
                Some(&mut total),
                Some(&mut free),
            )
        }
        .is_ok()
            && total > 0
        {
            disk.free = free;
            disk.total = total;
        }
    }
}

fn read_disks(physical: &[storage::PhysicalDisk]) -> Vec<DiskInfo> {
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;

    // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
    let mask = unsafe { GetLogicalDrives() };
    let mut disks = Vec::new();

    for index in 0..26u32 {
        if mask & (1 << index) == 0 {
            continue;
        }
        let letter = (b'A' + index as u8) as char;
        let root = format!("{letter}:\\");
        let root_w = wide(&root);

        // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
        let kind = unsafe { GetDriveTypeW(PCWSTR(root_w.as_ptr())) };
        if kind != DRIVE_FIXED && kind != DRIVE_REMOVABLE {
            continue;
        }

        let mut free = 0u64;
        let mut total = 0u64;
        let mut available = 0u64;
        // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
        if unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR(root_w.as_ptr()),
                Some(&mut available),
                Some(&mut total),
                Some(&mut free),
            )
        }
        .is_err()
            || total == 0
        {
            continue;
        }

        let mut label_buffer = [0u16; 64];
        // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
        let label = if unsafe {
            GetVolumeInformationW(
                PCWSTR(root_w.as_ptr()),
                Some(&mut label_buffer[..]),
                None,
                None,
                None,
                None,
            )
        }
        .is_ok()
        {
            wide_to_string(&label_buffer)
        } else {
            String::new()
        };

        let disk_number = storage::volume_disk_number(letter);
        let physical_disk =
            disk_number.and_then(|number| physical.iter().find(|disk| disk.number == number));
        let (
            model,
            kind,
            temperature,
            health,
            lifetime_read,
            lifetime_written,
            boot_read,
            boot_written,
        ) = match physical_disk {
            Some(disk) => (
                disk.model.clone(),
                disk.kind,
                disk.temperature,
                disk.health,
                disk.lifetime_read,
                disk.lifetime_written,
                disk.boot_read,
                disk.boot_written,
            ),
            None => (
                String::new(),
                storage::DiskKind::Other,
                None,
                None,
                None,
                None,
                None,
                None,
            ),
        };

        disks.push(DiskInfo {
            letter,
            label,
            free,
            total,
            model,
            kind,
            temperature,
            health,
            lifetime_read,
            lifetime_written,
            boot_read,
            boot_written,
        });
    }

    disks.sort_by_key(|disk| disk.letter);
    disks
}

fn read_power(plan_cache: &mut Option<(String, Instant)>) -> PowerInfo {
    let mut status = SYSTEM_POWER_STATUS::default();
    let mut info = PowerInfo::default();

    // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
    if unsafe { GetSystemPowerStatus(&mut status) }.is_ok() {
        let unknown = status.BatteryFlag == 255;
        info.has_battery =
            !unknown && status.BatteryFlag & 128 == 0 && status.BatteryLifePercent != 255;
        info.percent = if status.BatteryLifePercent == 255 {
            0
        } else {
            status.BatteryLifePercent
        };
        info.charging = status.BatteryFlag & 8 != 0;
        info.on_ac = status.ACLineStatus == 1;
        info.saver = status.SystemStatusFlag == 1;
        info.seconds_left = if status.BatteryLifeTime == u32::MAX {
            None
        } else {
            Some(status.BatteryLifeTime)
        };
    }
    info.plan = match plan_cache {
        // Reading the plan locates the active scheme and its friendly name.
        // It changes only when the user switches plans, so cache it briefly.
        Some((name, at)) if at.elapsed() < Duration::from_secs(30) => name.clone(),
        _ => {
            let name = active_power_plan();
            *plan_cache = Some((name.clone(), Instant::now()));
            name
        }
    };
    info
}

fn active_power_plan() -> String {
    // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
    unsafe {
        let mut guid: *mut GUID = null_mut();
        if PowerGetActiveScheme(None, &mut guid).0 != 0 || guid.is_null() {
            return String::new();
        }

        let mut size = 0u32;
        let _ = PowerReadFriendlyName(None, Some(guid), None, None, None, &mut size);
        let mut name = String::new();
        if size > 0 && size < 4096 {
            let mut buffer = vec![0u8; size as usize];
            let mut written = size;
            if PowerReadFriendlyName(
                None,
                Some(guid),
                None,
                None,
                Some(buffer.as_mut_ptr()),
                &mut written,
            )
            .0 == 0
            {
                let units: Vec<u16> = buffer
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| u16::from_le_bytes(*pair))
                    .collect();
                name = wide_to_string(&units);
            }
        }
        let _ = LocalFree(Some(HLOCAL(guid as *mut c_void)));
        name
    }
}

fn process_count() -> u32 {
    let mut pids = vec![0u32; 2048];
    let mut needed = 0u32;
    let size = (pids.len() * std::mem::size_of::<u32>()) as u32;
    // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
    if unsafe { EnumProcesses(pids.as_mut_ptr(), size, &mut needed) }.is_err() {
        return 0;
    }
    needed / std::mem::size_of::<u32>() as u32
}

fn process_name_from_handle(handle: HANDLE) -> Option<String> {
    // SAFETY: Windows/PDH call; handles and sizes come from the API and are checked here.
    unsafe {
        let mut buffer = [0u16; 512];
        let mut size = buffer.len() as u32;
        if QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut size,
        )
        .is_err()
        {
            return None;
        }
        let length = buffer
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(size as usize)
            .min(buffer.len());
        let path = String::from_utf16_lossy(&buffer[..length]);
        let name = std::path::Path::new(&path)
            .file_stem()?
            .to_string_lossy()
            .into_owned();
        if name.is_empty() { None } else { Some(name) }
    }
}

// ---------------------------------------------------------------------------
// Formatting
// ---------------------------------------------------------------------------

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let value = bytes as f64;
    if value >= TB {
        format!("{:.2} TB", value / TB)
    } else if value >= GB {
        format!("{:.1} GB", value / GB)
    } else if value >= MB {
        format!("{:.0} MB", value / MB)
    } else if value >= KB {
        format!("{:.0} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_rate(bytes_per_second: f64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    if bytes_per_second >= GB {
        format!("{:.2} GB/s", bytes_per_second / GB)
    } else if bytes_per_second >= MB {
        format!("{:.1} MB/s", bytes_per_second / MB)
    } else if bytes_per_second >= KB {
        format!("{:.0} KB/s", bytes_per_second / KB)
    } else {
        format!("{:.0} B/s", bytes_per_second)
    }
}

pub fn format_uptime(seconds: u64) -> String {
    let days = seconds / 86_400;
    let hours = (seconds % 86_400) / 3_600;
    let minutes = (seconds % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes:02}m")
    } else {
        format!("{minutes}m")
    }
}

pub fn format_duration_short(seconds: u32) -> String {
    let hours = seconds / 3_600;
    let minutes = (seconds % 3_600) / 60;
    if hours > 0 {
        format!("{hours}h {minutes:02}m")
    } else {
        format!("{minutes}m")
    }
}

pub fn format_link_speed(bits_per_second: u64) -> String {
    if bits_per_second >= 1_000_000_000 {
        format!("{:.0} Gbps", bits_per_second as f64 / 1_000_000_000.0)
    } else if bits_per_second >= 1_000_000 {
        format!("{:.0} Mbps", bits_per_second as f64 / 1_000_000.0)
    } else if bits_per_second > 0 {
        format!("{:.0} Kbps", bits_per_second as f64 / 1_000.0)
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_formatting_picks_a_sensible_unit() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1 KB");
        assert_eq!(format_bytes(5 * 1024), "5 KB");
        assert_eq!(format_bytes(1024 * 1024), "1 MB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5 MB");
        assert_eq!(format_bytes(1024 * 1024 * 1024), "1.0 GB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024 / 2), "1.5 GB");
        assert_eq!(format_bytes(1024_u64.pow(4)), "1.00 TB");
        assert_eq!(format_bytes(2 * 1024_u64.pow(4)), "2.00 TB");
        // Decimal disk capacities still land in the binary unit they belong to.
        assert_eq!(format_bytes(500_000_000_000), "465.7 GB");
    }

    #[test]
    fn rate_formatting_picks_a_sensible_unit() {
        assert_eq!(format_rate(0.0), "0 B/s");
        assert_eq!(format_rate(1023.0), "1023 B/s");
        assert_eq!(format_rate(1024.0), "1 KB/s");
        assert_eq!(format_rate(2048.0), "2 KB/s");
        assert_eq!(format_rate(1024.0 * 1024.0), "1.0 MB/s");
        assert_eq!(format_rate(1024.0 * 1024.0 * 1.5), "1.5 MB/s");
        assert_eq!(format_rate(1024.0 * 1024.0 * 1024.0), "1.00 GB/s");
    }

    #[test]
    fn uptime_formatting() {
        assert_eq!(format_uptime(0), "0m");
        assert_eq!(format_uptime(59), "0m");
        assert_eq!(format_uptime(60), "1m");
        assert_eq!(format_uptime(3599), "59m");
        assert_eq!(format_uptime(3600), "1h 00m");
        assert_eq!(format_uptime(3661), "1h 01m");
        assert_eq!(format_uptime(86_400), "1d 0h");
        assert_eq!(format_uptime(90_061), "1d 1h");
        assert_eq!(format_uptime(2 * 86_400), "2d 0h");
    }

    #[test]
    fn short_duration_formatting() {
        assert_eq!(format_duration_short(0), "0m");
        assert_eq!(format_duration_short(59), "0m");
        assert_eq!(format_duration_short(60), "1m");
        assert_eq!(format_duration_short(3599), "59m");
        assert_eq!(format_duration_short(3600), "1h 00m");
        assert_eq!(format_duration_short(7322), "2h 02m");
    }

    #[test]
    fn link_speed_formatting() {
        assert_eq!(format_link_speed(0), "");
        assert_eq!(format_link_speed(1000), "1 Kbps");
        assert_eq!(format_link_speed(10_000_000), "10 Mbps");
        assert_eq!(format_link_speed(867_000_000), "867 Mbps");
        assert_eq!(format_link_speed(1_000_000_000), "1 Gbps");
        assert_eq!(format_link_speed(10_000_000_000), "10 Gbps");
    }

    #[test]
    fn logical_disk_instances_map_to_volume_letters() {
        assert_eq!(letter_of("c:"), Some('C'));
        assert_eq!(letter_of(" d: "), Some('D'));
        assert_eq!(letter_of("Z:"), Some('Z'));
        assert_eq!(letter_of("_total"), None);
        assert_eq!(letter_of("harddiskvolume3"), None);
        assert_eq!(letter_of("c"), None);
        assert_eq!(letter_of("cc:"), None);
        assert_eq!(letter_of("1:"), None);
    }

    #[test]
    fn disk_usage_handles_empty_and_full_volumes() {
        let empty = DiskInfo::default();
        assert_eq!(empty.used_fraction(), 0.0);

        let half = DiskInfo {
            free: 40,
            total: 100,
            ..Default::default()
        };
        assert!((half.used_fraction() - 0.6).abs() < f32::EPSILON * 4.0);

        let full = DiskInfo {
            free: 0,
            total: 100,
            ..Default::default()
        };
        assert_eq!(full.used_fraction(), 1.0);
    }

    // -- snapshots and focus --------------------------------------------------

    fn empty_snapshot() -> Snapshot {
        Snapshot {
            cpu: 0.0,
            mem_used: 0,
            mem_total: 0,
            gpu: None,
            net: None,
            disks: None,
            power: None,
            uptime: 0,
            processes: 0,
            top_cpu: None,
            top_ram: None,
        }
    }

    #[test]
    fn snapshots_only_update_the_groups_that_were_sampled() {
        let mut metrics = Metrics::default();
        let rx_before = metrics.rx_history.clone();
        let disks_before = metrics.disk_read_history.clone();

        metrics.apply(Snapshot {
            cpu: 25.0,
            mem_used: 50,
            mem_total: 200,
            uptime: 123,
            processes: 9,
            ..empty_snapshot()
        });

        assert_eq!(metrics.cpu, 25.0);
        assert!((metrics.mem_fraction() - 0.25).abs() < 1e-6);
        assert_eq!(metrics.uptime, 123);
        assert_eq!(metrics.processes, 9);
        assert_eq!(metrics.rx_history, rx_before);
        assert_eq!(metrics.disk_read_history, disks_before);
        assert!(metrics.gpu.is_none());
    }

    #[test]
    fn snapshots_apply_net_disk_gpu_and_process_values() {
        let mut metrics = Metrics::default();
        metrics.apply(Snapshot {
            cpu: 10.0,
            gpu: Some(42.0),
            net: Some(NetSample {
                rx_rate: 2048.0,
                tx_rate: 512.0,
                rx_total: 10_000,
                tx_total: 5_000,
                name: "Ethernet".into(),
                link: 1_000_000_000,
            }),
            disks: Some(DiskSample {
                disks: vec![DiskInfo::default()],
                read_rate: 100.0,
                write_rate: 50.0,
            }),
            power: Some(PowerInfo {
                percent: 80,
                ..Default::default()
            }),
            top_cpu: Some(vec![("Editor".into(), 4.0)]),
            top_ram: Some(vec![("Browser".into(), 1024)]),
            ..empty_snapshot()
        });

        assert_eq!(metrics.gpu, Some(42.0));
        assert_eq!(*metrics.gpu_history.back().unwrap(), 42.0);
        assert_eq!(metrics.net_name, "Ethernet");
        assert_eq!(metrics.rx_rate, 2048.0);
        assert_eq!(metrics.tx_total, 5_000);
        assert_eq!(*metrics.rx_history.back().unwrap(), 2048.0);
        assert_eq!(metrics.disks.len(), 1);
        assert_eq!(metrics.disk_write_rate, 50.0);
        assert_eq!(*metrics.disk_write_history.back().unwrap(), 50.0);
        assert_eq!(metrics.power.percent, 80);
        assert_eq!(metrics.top_cpu.len(), 1);
        assert_eq!(metrics.top_ram.len(), 1);
    }

    #[test]
    fn histories_keep_a_fixed_window() {
        let mut metrics = Metrics::default();
        for index in 0..(HISTORY + 15) {
            metrics.apply(Snapshot {
                cpu: index as f32,
                ..empty_snapshot()
            });
        }
        assert_eq!(metrics.cpu_history.len(), HISTORY);
        assert_eq!(metrics.mem_history.len(), HISTORY);
        assert_eq!(*metrics.cpu_history.back().unwrap(), (HISTORY + 14) as f32);
    }

    #[test]
    fn focus_changes_reseed_and_clear_histories() {
        let mut metrics = Metrics {
            rx_rate: 123.0,
            ..Default::default()
        };
        metrics.set_focus(
            Focus {
                net: true,
                ..Default::default()
            },
            ProcessSort::Cpu,
        );
        assert!(metrics.rx_history.iter().all(|value| *value == 0.0));

        metrics.gpu = Some(33.0);
        metrics.set_focus(
            Focus {
                net: true,
                gpu: true,
                ..Default::default()
            },
            ProcessSort::Cpu,
        );
        assert!(metrics.gpu_history.iter().all(|value| *value == 33.0));

        metrics.top_cpu = vec![("Editor".into(), 1.0)];
        metrics.top_ram = vec![("Browser".into(), 1024)];
        metrics.set_focus(
            Focus {
                gpu: true,
                processes: true,
                ..Default::default()
            },
            ProcessSort::Cpu,
        );
        assert!(metrics.top_cpu.is_empty());
        assert!(metrics.top_ram.is_empty());

        metrics.top_cpu = vec![("Editor".into(), 1.0)];
        metrics.top_ram = vec![("Browser".into(), 1024)];
        metrics.set_focus(
            Focus {
                gpu: true,
                processes: true,
                ..Default::default()
            },
            ProcessSort::Ram,
        );
        assert!(metrics.top_cpu.is_empty());
        assert!(metrics.top_ram.is_empty());
    }

    #[test]
    fn net_summary_picks_the_busiest_interface() {
        let cache = [
            NetInterface {
                luid: 1,
                name: "quiet".into(),
                link: 100,
                traffic: 5,
            },
            NetInterface {
                luid: 2,
                name: "busy".into(),
                link: 1_000,
                traffic: 50,
            },
        ];
        assert_eq!(
            net_summary(&cache, 10, 20),
            (10, 20, "busy".to_string(), 1_000)
        );
        assert_eq!(net_summary(&[], 1, 2), (1, 2, String::new(), 0));
    }

    #[test]
    fn empty_memory_totals_have_no_fraction() {
        assert_eq!(Metrics::default().mem_fraction(), 0.0);
    }
}
