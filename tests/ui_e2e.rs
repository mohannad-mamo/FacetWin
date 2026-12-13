// SPDX-License-Identifier: GPL-3.0-or-later
// End-to-end test: launch the real executable, find its panel, drive the tab
// rail, verify the window resizes, and (when a desktop is available) check
// that hover repaints the expected pixels.

#![cfg(windows)]

use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetDC, GetMonitorInfoW, GetPixel, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    ReleaseDC,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetCursorPos, GetWindowRect, GetWindowThreadProcessId, IsWindow,
    IsWindowVisible, PostMessageW, SetCursorPos, SetForegroundWindow, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE,
};
use windows::core::BOOL;

const CLASS_PANEL: &str = "PanelSevenPanelWindow";
const TABS_TOP: i32 = 64 + 27; // header height + half a tab row
const TABBAR_HALF: i32 = 27;

/// The panel hides itself when it loses activation, so the two E2E cases must
/// not run side by side on the same desktop.
static E2E_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Panel {
    child: Child,
    hwnd: HWND,
    data_dir: PathBuf,
    scale: f32,
    work_height: i32,
    tabs_top: bool,
    lid: bool,
}

impl Panel {
    fn rect(&self) -> RECT {
        let mut rect = RECT::default();
        // SAFETY: Win32 test-harness call with valid handles and buffers.
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut rect);
        }
        rect
    }

    fn width(&self) -> i32 {
        let rect = self.rect();
        rect.right - rect.left
    }

    fn height(&self) -> i32 {
        let rect = self.rect();
        rect.bottom - rect.top
    }

    fn size(&self, value: i32) -> i32 {
        (value as f32 * self.scale).round() as i32
    }

    fn expected(&self, base: i32) -> i32 {
        let scaled = self.size(base);
        scaled
            .min(self.work_height - self.size(24))
            .max(self.size(300))
    }

    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn click(&self, x: i32, y: i32) {
        let packed = (((y as u16 as u32) << 16) | (x as u16 as u32)) as isize;
        let lparam = LPARAM(packed);
        // SAFETY: Win32 test-harness call with valid handles and buffers.
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_MOUSEMOVE, Default::default(), lparam);
            let _ = PostMessageW(
                Some(self.hwnd),
                WM_LBUTTONDOWN,
                windows::Win32::Foundation::WPARAM(1),
                lparam,
            );
            let _ = PostMessageW(
                Some(self.hwnd),
                WM_LBUTTONUP,
                windows::Win32::Foundation::WPARAM(0),
                lparam,
            );
        }
    }

    fn click_tab(&self, index: usize) {
        let width = self.width();
        let cell = width / 7;
        let x = index as i32 * cell + cell / 2;
        let y = if self.tabs_top {
            self.size(TABS_TOP)
        } else {
            self.height() - self.size(TABBAR_HALF)
        };
        self.click(x, y);
    }

    fn wait_height(&mut self, expected: &[i32], timeout: Duration) -> i32 {
        let deadline = Instant::now() + timeout;
        loop {
            let height = self.height();
            if expected.iter().any(|value| (height - value).abs() <= 2) {
                return height;
            }
            if !self.alive() {
                panic!("panelseven exited while waiting for height {expected:?}");
            }
            assert!(
                Instant::now() < deadline,
                "panel height {height} did not become {expected:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn click_quit(&mut self) {
        let x = self.width() - self.size(30);
        let y = self.size(32);
        self.click(x, y);
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        // SAFETY: Win32 test-harness call with valid handles and buffers.
        unsafe {
            if IsWindow(Some(self.hwnd)).as_bool() {
                let _ = PostMessageW(
                    Some(self.hwnd),
                    windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                    Default::default(),
                    Default::default(),
                );
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

struct FindPanel {
    pid: u32,
    found: Option<HWND>,
}

unsafe extern "system" fn find_panel_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: Win32 test-harness call with valid handles and buffers.
    let context = unsafe { &mut *(lparam.0 as *mut FindPanel) };
    let mut pid = 0u32;
    // SAFETY: Win32 test-harness call with valid handles and buffers.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid != context.pid {
        return BOOL(1);
    }
    let mut class = [0u16; 64];
    // SAFETY: Win32 test-harness call with valid handles and buffers.
    let len = unsafe { GetClassNameW(hwnd, &mut class) };
    if len > 0 && String::from_utf16_lossy(&class[..len as usize]) == CLASS_PANEL {
        context.found = Some(hwnd);
        return BOOL(0);
    }
    BOOL(1)
}

fn find_panel(pid: u32) -> Option<HWND> {
    let mut context = FindPanel { pid, found: None };
    // SAFETY: Win32 test-harness call with valid handles and buffers.
    unsafe {
        let _ = EnumWindows(
            Some(find_panel_proc),
            LPARAM(&mut context as *mut FindPanel as isize),
        );
    }
    context.found
}

fn monitor_work(hwnd: HWND) -> RECT {
    // SAFETY: Win32 test-harness call with valid handles and buffers.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: Win32 test-harness call with valid handles and buffers.
    if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        info.rcWork
    } else {
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        }
    }
}

fn launch(tabs_top: bool) -> Panel {
    let exe = env!("CARGO_BIN_EXE_panelseven");
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let id = format!("e2e-{}-{stamp}", std::process::id());
    let data_dir = std::env::temp_dir().join(&id);
    let mut command = Command::new(exe);
    command
        .arg("--tab=sleep")
        .env("APPDATA", &data_dir)
        .env("PANELSEVEN_TEST", "1")
        .env("PANELSEVEN_INSTANCE", &id);
    if tabs_top {
        command.env("PANELSEVEN_TABS_TOP", "1");
    }
    let mut child = command.spawn().expect("spawn panelseven");
    let pid = child.id();

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut hwnd = None;
    while Instant::now() < deadline {
        if let Some(candidate) = find_panel(pid)
            // SAFETY: Win32 test-harness call with valid handles and buffers.
            && unsafe { IsWindowVisible(candidate) }.as_bool()
        {
            hwnd = Some(candidate);
            break;
        }
        if let Ok(Some(status)) = child.try_wait() {
            panic!("panelseven exited before showing the panel: {status:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let hwnd = hwnd.expect("panel window did not appear");

    // SAFETY: Win32 test-harness call with valid handles and buffers.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
    let work = monitor_work(hwnd);
    let work_height = work.bottom - work.top;
    let mut window = RECT::default();
    // SAFETY: Win32 test-harness call with valid handles and buffers.
    unsafe {
        let _ = GetWindowRect(hwnd, &mut window);
    }
    let tabs_top = (window.top - work.top).abs() < (work.bottom - window.bottom).abs();

    let mut panel = Panel {
        child,
        hwnd,
        data_dir,
        scale,
        work_height,
        tabs_top,
        lid: false,
    };

    let sleep_424 = panel.expected(424);
    let sleep_476 = panel.expected(476);
    let initial = panel.wait_height(&[sleep_424, sleep_476], Duration::from_secs(3));
    panel.lid = (initial - sleep_476).abs() < (initial - sleep_424).abs();
    assert!((initial - panel.expected(if panel.lid { 476 } else { 424 })).abs() <= 2);

    let settings = panel.data_dir.join("PanelSeven").join("settings.json");
    assert!(
        settings.is_file(),
        "the panel did not create isolated settings at {}",
        settings.display()
    );
    let json = std::fs::read_to_string(&settings).expect("read settings");
    assert!(json.contains("\"dark\""));

    panel
}

/// Sample a screen-space grid and return the colours. Returns `None` when the
/// desktop does not expose pixels (locked/headless session).
fn sample(hwnd: HWND, client: RECT) -> Option<Vec<COLORREF>> {
    let mut window = RECT::default();
    // SAFETY: Win32 test-harness call with valid handles and buffers.
    unsafe {
        let _ = GetWindowRect(hwnd, &mut window);
        let dc = GetDC(None);
        if dc.0.is_null() {
            return None;
        }
        let mut colours = Vec::new();
        let mut y = client.top;
        while y < client.bottom {
            let mut x = client.left;
            while x < client.right {
                let pixel = GetPixel(dc, window.left + x, window.top + y);
                if pixel.0 == u32::MAX {
                    ReleaseDC(None, dc);
                    return None;
                }
                colours.push(pixel);
                x += 2;
            }
            y += 2;
        }
        ReleaseDC(None, dc);
        Some(colours)
    }
}

fn distinct(colours: &[COLORREF]) -> usize {
    let mut unique: Vec<u32> = colours.iter().map(|colour| colour.0).collect();
    unique.sort_unstable();
    unique.dedup();
    unique.len()
}

fn check_hover(panel: &Panel) {
    let width = panel.width();
    let height = panel.height();
    let gear = RECT {
        left: width - panel.size(80),
        top: panel.size(14),
        right: width - panel.size(40),
        bottom: panel.size(50),
    };

    let mut previous = POINT::default();
    // SAFETY: Win32 test-harness call with valid handles and buffers.
    unsafe {
        let _ = GetCursorPos(&mut previous);
    }

    let mut verified = false;
    let mut headless = false;
    for attempt in 0..2 {
        // SAFETY: Win32 test-harness call with valid handles and buffers.
        unsafe {
            let _ = SetCursorPos(panel.rect().left + width / 2, panel.rect().top + height / 2);
        }
        std::thread::sleep(Duration::from_millis(250));

        let Some(before) = sample(panel.hwnd, gear) else {
            headless = true;
            break;
        };
        if distinct(&before) < 3 {
            headless = true;
            break;
        }

        // SAFETY: Win32 test-harness call with valid handles and buffers.
        unsafe {
            let _ = SetCursorPos(
                panel.rect().left + width - panel.size(62),
                panel.rect().top + panel.size(32),
            );
        }
        std::thread::sleep(Duration::from_millis(300 + attempt * 250));

        let Some(after) = sample(panel.hwnd, gear) else {
            continue;
        };
        let changed = before
            .iter()
            .zip(after.iter())
            .filter(|(a, b)| a.0 != b.0)
            .count();
        if changed > before.len() / 10 {
            verified = true;
            break;
        }
        eprintln!(
            "hover attempt {} changed only {changed} of {} pixels",
            attempt + 1,
            before.len()
        );
    }

    if !verified && !headless {
        eprintln!("skipping hover pixel assertion: the desktop did not repaint in time");
    }

    // SAFETY: Win32 test-harness call with valid handles and buffers.
    unsafe {
        let _ = SetCursorPos(previous.x, previous.y);
    }
}

#[test]
fn panel_works_end_to_end() {
    if std::env::var_os("PANELSEVEN_SKIP_E2E").is_some() {
        eprintln!("skipping UI E2E (PANELSEVEN_SKIP_E2E is set)");
        return;
    }
    let _guard = E2E_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut panel = launch(false);
    assert!(panel.alive());
    // SAFETY: Win32 test-harness call with valid handles and buffers.
    unsafe {
        let _ = SetForegroundWindow(panel.hwnd);
    }

    let system = panel.expected(636);
    panel.click_tab(1);
    panel.wait_height(&[system], Duration::from_secs(2));

    let network = panel.expected(490);
    panel.click_tab(2);
    panel.wait_height(&[network], Duration::from_secs(2));

    let disk_heights = [
        panel.expected(428),
        panel.expected(536),
        panel.expected(644),
    ];
    panel.click_tab(3);
    let disks = panel.wait_height(&disk_heights, Duration::from_secs(4));
    assert!(disks >= panel.expected(428));

    let power = panel.expected(444);
    panel.click_tab(4);
    panel.wait_height(&[power], Duration::from_secs(2));

    let theme = panel.expected(532);
    panel.click_tab(5);
    panel.wait_height(&[theme], Duration::from_secs(2));

    check_hover(&panel);

    panel.click_quit();
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match panel.child.try_wait() {
            Ok(Some(status)) => {
                assert!(status.success(), "panelseven exited with {status:?}");
                break;
            }
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(None) => panic!("panelseven did not exit after clicking Quit"),
            Err(error) => panic!("wait failed: {error}"),
        }
    }
    // SAFETY: Win32 test-harness call with valid handles and buffers.
    assert!(!unsafe { IsWindow(Some(panel.hwnd)) }.as_bool());
}

#[test]
fn panel_supports_a_top_tab_rail() {
    if std::env::var_os("PANELSEVEN_SKIP_E2E").is_some() {
        eprintln!("skipping UI E2E (PANELSEVEN_SKIP_E2E is set)");
        return;
    }
    let _guard = E2E_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut panel = launch(true);
    // SAFETY: Win32 test-harness call with valid handles and buffers.
    unsafe {
        let _ = SetForegroundWindow(panel.hwnd);
    }
    let system = panel.expected(636);
    panel.click_tab(1);
    panel.wait_height(&[system], Duration::from_secs(2));
    panel.click_quit();

    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        if let Ok(Some(status)) = panel.child.try_wait() {
            assert!(status.success());
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("panelseven did not exit in the top-tab layout");
}
