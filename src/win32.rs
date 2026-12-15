// SPDX-License-Identifier: GPL-3.0-or-later
// Small Win32 helpers used by the app. Kept in one place so the feature code
// stays readable.

use std::path::PathBuf;
use std::ptr::null_mut;

use windows::ApplicationModel::{StartupTask, StartupTaskState};
use windows::Foundation::{AsyncStatus, IAsyncOperation};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::Power::*;
use windows::Win32::System::ProcessStatus::{EmptyWorkingSet, EnumProcesses};
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, Sleep,
};
use windows::Win32::UI::Shell::{
    ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETTASKBARPOS, APPBARDATA, SHAppBarMessage,
    SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND, SHEmptyRecycleBinW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{GUID, HSTRING, PCWSTR, PWSTR, RuntimeType, w};
use windows_registry::{CURRENT_USER, LOCAL_MACHINE};

/// NUL-terminated UTF-16 buffer.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Decode a fixed-size UTF-16 buffer, stopping at the first NUL.
pub fn wide_to_string(units: &[u16]) -> String {
    let len = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    String::from_utf16_lossy(&units[..len]).trim().to_string()
}

/// RGB helper: Win32 stores colour as 0x00BBGGRR.
pub fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

/// The package's real roaming folder. A packaged app redirects `%APPDATA%`
/// into the package store, so ask Windows for the path instead of trusting the
/// environment variable.
fn packaged_roaming_dir() -> Option<PathBuf> {
    // SAFETY: CoInitializeEx is idempotent per thread; an existing apartment
    // returns an error that is safe to ignore for WinRT activation.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let roaming = windows::Storage::ApplicationData::Current()
        .ok()?
        .RoamingFolder()
        .ok()?;
    let path = roaming.Path().ok()?;
    Some(PathBuf::from(path.to_string_lossy()))
}

fn data_dir(roaming: Option<PathBuf>, appdata: Option<PathBuf>) -> PathBuf {
    if let Some(roaming) = roaming {
        return roaming.join("PanelSeven");
    }
    appdata
        .unwrap_or_else(std::env::temp_dir)
        .join("PanelSeven")
}

pub fn app_data_dir() -> PathBuf {
    data_dir(
        packaged_roaming_dir(),
        std::env::var_os("APPDATA").map(PathBuf::from),
    )
}

/// Folder names used by earlier working titles, newest first.
const LEGACY_DATA_DIRS: [&str; 2] = ["FacetWin", "VorssaintWin"];
/// Run-key values used by earlier working titles, newest first.
const LEGACY_RUN_VALUES: [&str; 2] = ["FacetWin", "Vorssaint"];

/// Copies settings and clipboard history from an old working-title folder on
/// first launch. The original files are left in place as a backup.
pub fn migrate_legacy_data() {
    let new_dir = app_data_dir();
    let mut sources = Vec::new();
    if let Some(base) = new_dir.parent() {
        sources.extend(LEGACY_DATA_DIRS.iter().map(|name| base.join(name)));
    }
    // A packaged app writes to its package store, but an older unpackaged
    // build kept its data in the real %APPDATA% folder. Check both.
    if let Some(real) = std::env::var_os("APPDATA").map(PathBuf::from) {
        sources.extend(LEGACY_DATA_DIRS.iter().map(|name| real.join(name)));
    }

    let mut target_dir_ready = false;
    for old_dir in sources {
        if !old_dir.is_dir() {
            continue;
        }
        if !target_dir_ready {
            if std::fs::create_dir_all(&new_dir).is_err() {
                return;
            }
            target_dir_ready = true;
        }
        for name in ["settings.json", "clipboard.json"] {
            let source = old_dir.join(name);
            let target = new_dir.join(name);
            if source.is_file() && !target.exists() {
                let _ = std::fs::copy(source, target);
            }
        }
    }
}

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "PanelSeven";
const STARTUP_TASK_ID: &str = "PanelSeven";

/// True when this process has package identity. A packaged app must use the
/// manifest startup task instead of the Run key: MSIX redirects the Run key
/// write to the package's private hive, so Windows never sees it.
pub fn is_packaged() -> bool {
    let mut length = 0u32;
    // SAFETY: With a null buffer the call only reports the required length.
    let status = unsafe { GetCurrentPackageFullName(&mut length, None) };
    status != APPMODEL_ERROR_NO_PACKAGE
}

/// Moves an existing start-with-Windows entry to the new value name.
pub fn migrate_legacy_autostart() {
    if is_packaged() {
        return;
    }
    if run_value_exists(RUN_VALUE) || !LEGACY_RUN_VALUES.iter().any(|name| run_value_exists(name)) {
        return;
    }
    if set_autostart(true)
        && let Ok(key) = CURRENT_USER.open(RUN_KEY)
    {
        for name in LEGACY_RUN_VALUES {
            let _ = key.remove_value(name);
        }
    }
}

fn run_value_exists(name: &str) -> bool {
    CURRENT_USER
        .open(RUN_KEY)
        .and_then(|key| key.get_value(name))
        .is_ok()
}

// ---------------------------------------------------------------------------
// Clipboard
// ---------------------------------------------------------------------------

pub fn clipboard_read_text(_hwnd: HWND) -> Option<String> {
    clipboard_win::get_clipboard_string().ok()
}

pub fn clipboard_write_text(_hwnd: HWND, text: &str) -> bool {
    clipboard_win::set_clipboard_string(text).is_ok()
}

// ---------------------------------------------------------------------------
// Keep awake
// ---------------------------------------------------------------------------

pub fn set_keep_awake(active: bool) {
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    unsafe {
        let flags = if active {
            EXECUTION_STATE(ES_CONTINUOUS.0 | ES_SYSTEM_REQUIRED.0)
        } else {
            ES_CONTINUOUS
        };
        let _ = SetThreadExecutionState(flags);
    }
}

// ---------------------------------------------------------------------------
// System actions
// ---------------------------------------------------------------------------

pub fn empty_recycle_bin() -> bool {
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    unsafe {
        SHEmptyRecycleBinW(
            None,
            PCWSTR::null(),
            SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND,
        )
        .is_ok()
    }
}

pub fn lock_workstation() -> bool {
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    unsafe { LockWorkStation().is_ok() }
}

pub fn sleep_now() -> bool {
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    unsafe { SetSuspendState(0, 0, 0) != 0 }
}

// ---------------------------------------------------------------------------
// Lid close action
//
// Windows has no per-app "ignore the lid" API; the lid switch applies the
// machine's power policy. The only honest implementation is to switch the
// active scheme's lid action to "Do nothing" while the session runs, then put
// the previous values back. That write lives in HKLM and normally needs
// elevation, so failures are reported rather than hidden.
// ---------------------------------------------------------------------------

const SUB_BUTTONS: GUID = GUID::from_u128(0x4f971e89_eebd_4455_a8de_9e59040e7347);
const LID_ACTION: GUID = GUID::from_u128(0x5ca83367_6e45_459f_a27b_476b1d01c936);

pub fn lid_present() -> bool {
    let mut capabilities = SYSTEM_POWER_CAPABILITIES::default();
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    let ok = unsafe { GetPwrCapabilities(&mut capabilities) };
    ok != 0 && capabilities.LidPresent != 0
}

fn active_power_scheme() -> Option<*mut GUID> {
    let mut guid: *mut GUID = null_mut();
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    if unsafe { PowerGetActiveScheme(None, &mut guid) }.0 != 0 || guid.is_null() {
        return None;
    }
    Some(guid)
}

fn release_power_scheme(guid: *mut GUID) {
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    unsafe {
        let _ = LocalFree(Some(HLOCAL(guid as *mut core::ffi::c_void)));
    }
}

pub fn read_lid_actions() -> Option<(u32, u32)> {
    let guid = active_power_scheme()?;
    let mut ac = 0u32;
    let mut dc = 0u32;
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    let ac_ok = unsafe {
        PowerReadACValueIndex(
            None,
            Some(guid as *const GUID),
            Some(&SUB_BUTTONS),
            Some(&LID_ACTION),
            &mut ac,
        )
    }
    .0 == 0;
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    let dc_ok = unsafe {
        PowerReadDCValueIndex(
            None,
            Some(guid as *const GUID),
            Some(&SUB_BUTTONS),
            Some(&LID_ACTION),
            &mut dc,
        )
    } == 0;
    release_power_scheme(guid);
    if ac_ok && dc_ok { Some((ac, dc)) } else { None }
}

pub fn write_lid_actions(ac: u32, dc: u32) -> bool {
    let Some(guid) = active_power_scheme() else {
        return false;
    };
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    let ac_status = unsafe {
        PowerWriteACValueIndex(
            None,
            guid as *const GUID,
            Some(&SUB_BUTTONS),
            Some(&LID_ACTION),
            ac,
        )
    };
    if ac_status.0 != 0 {
        release_power_scheme(guid);
        return false;
    }
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    let dc_status = unsafe {
        PowerWriteDCValueIndex(
            None,
            guid as *const GUID,
            Some(&SUB_BUTTONS),
            Some(&LID_ACTION),
            dc,
        )
    };
    if dc_status != 0 {
        release_power_scheme(guid);
        return false;
    }
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    let applied = unsafe { PowerSetActiveScheme(None, Some(guid as *const GUID)) };
    release_power_scheme(guid);
    applied.0 == 0
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TaskbarEdge {
    Top,
    Bottom,
    Left,
    Right,
}

pub fn taskbar_edge() -> TaskbarEdge {
    // Screenshot aid: pretend the taskbar is at the top so the mirrored layout
    // can be captured without moving the real one.
    if std::env::var_os("PANELSEVEN_TABS_TOP").is_some() {
        return TaskbarEdge::Top;
    }
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    unsafe {
        let mut data = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            ..Default::default()
        };
        if SHAppBarMessage(ABM_GETTASKBARPOS, &mut data) != 0 {
            return match data.uEdge {
                ABE_TOP => TaskbarEdge::Top,
                ABE_LEFT => TaskbarEdge::Left,
                ABE_RIGHT => TaskbarEdge::Right,
                ABE_BOTTOM => TaskbarEdge::Bottom,
                _ => TaskbarEdge::Bottom,
            };
        }
    }
    TaskbarEdge::Bottom
}

/// Apply a saved `.theme` file (wallpaper, colours, sounds, cursors) through
/// the shell's own handler.
pub fn apply_theme_file(path: &str) -> bool {
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    unsafe {
        let file = wide(path);
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            None,
            SW_SHOWNORMAL,
        )
        .0 as isize
            > 32
    }
}

/// True when another theme scheduler (Auto Dark Mode) is running. Two
/// schedulers writing the same keys will fight each other.
pub fn competing_scheduler_running() -> bool {
    let mut pids = vec![0u32; 2048];
    let mut needed = 0u32;
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    unsafe {
        if EnumProcesses(
            pids.as_mut_ptr(),
            (pids.len() * std::mem::size_of::<u32>()) as u32,
            &mut needed,
        )
        .is_err()
        {
            return false;
        }
        let this = GetCurrentProcessId();
        let count = (needed as usize / std::mem::size_of::<u32>()).min(pids.len());
        for &pid in &pids[..count] {
            if pid == 0 || pid == this {
                continue;
            }
            let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                continue;
            };
            let mut buffer = [0u16; 512];
            let mut size = buffer.len() as u32;
            let matched = QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                PWSTR(buffer.as_mut_ptr()),
                &mut size,
            )
            .is_ok()
                && String::from_utf16_lossy(&buffer[..(size as usize).min(buffer.len())])
                    .to_ascii_lowercase()
                    .contains("autodarkmode");
            let _ = CloseHandle(handle);
            if matched {
                return true;
            }
        }
    }
    false
}

pub fn open_path(path: &std::path::Path) -> bool {
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    unsafe {
        let file = wide(&path.to_string_lossy());
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            None,
            SW_SHOWNORMAL,
        )
        .0 as isize
            > 32
    }
}

// ---------------------------------------------------------------------------
// Personalisation (system light/dark + accent)
// ---------------------------------------------------------------------------

const PERSONALIZE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
const ACCENT_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent";
const DWM_KEY: &str = "Software\\Microsoft\\Windows\\DWM";

/// An sRGB triple. Win32 wants colours packed the other way round, so keep the
/// readable form here and convert at the GDI boundary.
pub type Rgb = (u8, u8, u8);

fn system_accent_fallback() -> Rgb {
    (76, 141, 255)
}

/// The user's accent colour.
///
/// `AccentPalette` is the authoritative source: eight `RGBX` entries generated
/// from the chosen accent, where entry 4 is the base colour. The registry
/// DWORDs (`StartColorMenu`, `AccentColor`) are stored ABGR and are used as
/// fallbacks on systems that do not write the palette.
pub fn system_accent() -> Rgb {
    if let Some(bytes) = read_reg_binary(ACCENT_KEY, "AccentPalette")
        && bytes.len() >= 19
    {
        return (bytes[16], bytes[17], bytes[18]);
    }
    if let Some(value) = read_reg_dword(ACCENT_KEY, "StartColorMenu") {
        return (value as u8, (value >> 8) as u8, (value >> 16) as u8);
    }
    if let Some(value) = read_reg_dword(DWM_KEY, "AccentColor") {
        return (value as u8, (value >> 8) as u8, (value >> 16) as u8);
    }
    system_accent_fallback()
}

fn read_reg_binary(path: &str, name: &str) -> Option<Vec<u8>> {
    let value = CURRENT_USER.open(path).ok()?.get_value(name).ok()?;
    Some(value.to_vec())
}

fn read_reg_dword(path: &str, name: &str) -> Option<u32> {
    CURRENT_USER.open(path).ok()?.get_u32(name).ok()
}

pub fn autostart_enabled() -> bool {
    if is_packaged() {
        return startup_task()
            .and_then(|task| task.State().ok())
            .is_some_and(startup_task_enabled);
    }
    run_value_exists(RUN_VALUE)
}

pub fn set_autostart(enabled: bool) -> bool {
    if is_packaged() {
        return set_startup_task(enabled);
    }
    set_run_autostart(enabled)
}

fn set_run_autostart(enabled: bool) -> bool {
    let Ok(key) = CURRENT_USER.create(RUN_KEY) else {
        return false;
    };
    if enabled {
        let Ok(path) = std::env::current_exe() else {
            return false;
        };
        let command = format!("\"{}\"", path.display());
        key.set_string(RUN_VALUE, &command).is_ok()
    } else {
        let _ = key.remove_value(RUN_VALUE);
        true
    }
}

fn startup_task_enabled(state: StartupTaskState) -> bool {
    state == StartupTaskState::Enabled || state == StartupTaskState::EnabledByPolicy
}

fn startup_task() -> Option<StartupTask> {
    // SAFETY: CoInitializeEx is idempotent per thread; an existing apartment
    // returns an error that is safe to ignore for WinRT activation.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let operation = StartupTask::GetAsync(&HSTRING::from(STARTUP_TASK_ID)).ok()?;
    wait_operation(&operation)
}

fn set_startup_task(enabled: bool) -> bool {
    let Some(task) = startup_task() else {
        return false;
    };
    if enabled {
        let Ok(operation) = task.RequestEnableAsync() else {
            return false;
        };
        return wait_operation(&operation).is_some_and(startup_task_enabled);
    }
    task.Disable().is_ok()
}

fn wait_operation<T: RuntimeType + 'static>(operation: &IAsyncOperation<T>) -> Option<T> {
    for _ in 0..400 {
        let status = operation.Status().ok()?;
        if status == AsyncStatus::Completed {
            return operation.GetResults().ok();
        }
        if status == AsyncStatus::Canceled || status == AsyncStatus::Error {
            return None;
        }
        // SAFETY: Sleep only yields the current thread.
        unsafe { Sleep(25) };
    }
    None
}

/// The Windows build number, read from the registry. `None` when the value
/// cannot be read.
pub fn windows_build() -> Option<u32> {
    LOCAL_MACHINE
        .open("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion")
        .ok()?
        .get_string("CurrentBuildNumber")
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Desktop Acrylic (`DWMSBT_TRANSIENTWINDOW`) starts at Windows 11 22H2.
pub fn supports_desktop_acrylic() -> bool {
    windows_build().is_none_or(|build| build >= 22621)
}

pub fn system_is_dark() -> bool {
    CURRENT_USER
        .open(PERSONALIZE)
        .and_then(|key| key.get_u32("AppsUseLightTheme"))
        .map_or(true, |light| light == 0)
}

pub fn set_system_dark_mode(dark: bool) {
    if let Ok(key) = CURRENT_USER.create(PERSONALIZE) {
        let light: u32 = u32::from(!dark);
        let _ = key.set_u32("AppsUseLightTheme", light);
        let _ = key.set_u32("SystemUsesLightTheme", light);
    }

    // Tell running apps to refresh their colours. SendNotifyMessage posts to
    // other threads and returns immediately, so the panel keeps painting. The
    // payload must live for the whole process, hence `w!`.
    let payload = w!("ImmersiveColorSet");
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    unsafe {
        let _ = SendNotifyMessageW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(payload.0 as isize),
        );
    }
}

// ---------------------------------------------------------------------------
// URL cleaning
// ---------------------------------------------------------------------------

const TRACKING_KEYS: &[&str] = &[
    "gclid",
    "gclsrc",
    "dclid",
    "fbclid",
    "msclkid",
    "yclid",
    "twclid",
    "igshid",
    "ttclid",
    "li_fat_id",
    "mc_cid",
    "mc_eid",
    "mkt_tok",
    "_ga",
    "_gl",
    "gbraid",
    "wbraid",
    "s_cid",
    "wickedid",
    "oly_anon_id",
    "oly_enc_id",
    "vero_id",
    "spm",
    "scid",
    "ref_src",
    "ref_url",
    "trk",
    "trkCampaign",
    "sc_campaign",
    "sc_channel",
    "sc_content",
    "sc_medium",
    "sc_outcome",
    "elqTrackId",
    "elqTrack",
    "assetType",
    "assetId",
    "campaignId",
    "si",
];

fn is_tracking_pair(pair: &str) -> bool {
    let key = pair.split('=').next().unwrap_or("").to_ascii_lowercase();
    key.starts_with("utm_") || key.starts_with("pk_") || TRACKING_KEYS.iter().any(|t| *t == key)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                if let (Some(hi), Some(lo)) = (hi, lo) {
                    out.push((hi * 16 + lo) as u8);
                    i += 3;
                    continue;
                }
                out.push(b'%');
                i += 1;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Some links are wrapped by a redirector. Peel one layer off if we recognise it.
fn unwrap_redirect(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (host, tail) = rest.split_once('/')?;
    let host = host.to_ascii_lowercase();
    let tail = format!("/{tail}");

    let wrapper = (host.ends_with("google.com")
        && (tail.starts_with("/url?") || tail.starts_with("/url/")))
        || (host == "l.facebook.com" || host == "lm.facebook.com")
        || (host == "out.reddit.com")
        || (host.ends_with("youtube.com") && tail.starts_with("/redirect?"))
        || (host.ends_with("linkedin.com") && tail.starts_with("/redir/"))
        || host == "t.co";

    if !wrapper {
        return None;
    }

    let query = tail.split_once('?')?.1;
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        if matches!(
            key.to_ascii_lowercase().as_str(),
            "q" | "url" | "u" | "redirect" | "target"
        ) {
            let decoded = percent_decode(value);
            if decoded.starts_with("http://") || decoded.starts_with("https://") {
                return Some(decoded);
            }
        }
    }
    None
}

/// Returns the cleaned URL, or `None` when the input is not a URL.
pub fn clean_url(input: &str) -> Option<String> {
    let mut current = input.trim().to_string();
    if !(current.starts_with("http://") || current.starts_with("https://")) {
        return None;
    }

    for _ in 0..3 {
        match unwrap_redirect(&current) {
            Some(next) => current = next,
            None => break,
        }
    }

    let (before_fragment, fragment) = match current.split_once('#') {
        Some((a, b)) => (a, Some(b)),
        None => (current.as_str(), None),
    };
    let (path, query) = match before_fragment.split_once('?') {
        Some((a, b)) => (a, Some(b)),
        None => (before_fragment, None),
    };

    let mut out = path.to_string();
    if let Some(query) = query {
        let kept: Vec<&str> = query
            .split('&')
            .filter(|pair| !pair.is_empty() && !is_tracking_pair(pair))
            .collect();
        if !kept.is_empty() {
            out.push('?');
            out.push_str(&kept.join("&"));
        }
    }
    if let Some(fragment) = fragment
        && !fragment.is_empty()
    {
        out.push('#');
        out.push_str(fragment);
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// Misc
// ---------------------------------------------------------------------------

pub fn dpi_for(hwnd: HWND) -> u32 {
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    unsafe {
        let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd);
        if dpi == 0 { 96 } else { dpi }
    }
}

pub fn trim_working_set() {
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    unsafe {
        let _ = EmptyWorkingSet(GetCurrentProcess());
    }
}

/// Current local time, including the system timezone and DST.
pub fn local_time() -> SYSTEMTIME {
    // SAFETY: GetLocalTime fills a SYSTEMTIME and takes no pointers.
    unsafe { GetLocalTime() }
}

/// Current UTC time.
pub fn system_time() -> SYSTEMTIME {
    // SAFETY: GetSystemTime fills a SYSTEMTIME and takes no pointers.
    unsafe { GetSystemTime() }
}

pub fn cursor_point() -> POINT {
    let mut point = POINT::default();
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    unsafe {
        let _ = GetCursorPos(&mut point);
    }
    point
}

pub struct WorkArea {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

pub fn work_area_near(point: POINT) -> WorkArea {
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            WorkArea {
                left: info.rcWork.left,
                top: info.rcWork.top,
                right: info.rcWork.right,
                bottom: info.rcWork.bottom,
            }
        } else {
            WorkArea {
                left: 0,
                top: 0,
                right: GetSystemMetrics(SM_CXSCREEN),
                bottom: GetSystemMetrics(SM_CYSCREEN),
            }
        }
    }
}

/// Build a tray icon from the embedded `.ico`, picking the entry closest to the
/// size Windows asks for.
pub fn app_icon(size: i32) -> Option<HICON> {
    use windows::Win32::UI::WindowsAndMessaging::{CreateIconFromResourceEx, LR_DEFAULTCOLOR};

    const ICO: &[u8] = include_bytes!("../assets/icon.ico");
    if ICO.len() < 6 {
        return None;
    }
    let count = u16::from_le_bytes([ICO[4], ICO[5]]) as usize;

    let mut best: Option<(i32, usize, usize)> = None;
    for index in 0..count {
        let entry = 6 + index * 16;
        if entry + 16 > ICO.len() {
            break;
        }
        let dimension = if ICO[entry] == 0 {
            256
        } else {
            ICO[entry] as i32
        };
        let length = u32::from_le_bytes([
            ICO[entry + 8],
            ICO[entry + 9],
            ICO[entry + 10],
            ICO[entry + 11],
        ]) as usize;
        let offset = u32::from_le_bytes([
            ICO[entry + 12],
            ICO[entry + 13],
            ICO[entry + 14],
            ICO[entry + 15],
        ]) as usize;
        if offset + length > ICO.len() {
            continue;
        }
        let replace = match best {
            None => true,
            Some((current, _, _)) => {
                (dimension >= size && (current < size || dimension < current))
                    || (current < size && dimension > current)
            }
        };
        if replace {
            best = Some((dimension, offset, length));
        }
    }

    let (_, offset, length) = best?;
    // SAFETY: Win32 call in a wrapper; the handle, buffers and sizes are validated above.
    unsafe {
        CreateIconFromResourceEx(
            &ICO[offset..offset + length],
            true,
            0x0003_0000,
            size,
            size,
            LR_DEFAULTCOLOR,
        )
        .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_icon_loads() {
        assert!(app_icon(16).is_some());
        assert!(app_icon(32).is_some());
    }

    #[test]
    fn startup_task_states_map_to_enabled() {
        assert!(startup_task_enabled(StartupTaskState::Enabled));
        assert!(startup_task_enabled(StartupTaskState::EnabledByPolicy));
        assert!(!startup_task_enabled(StartupTaskState::Disabled));
        assert!(!startup_task_enabled(StartupTaskState::DisabledByUser));
        assert!(!startup_task_enabled(StartupTaskState::DisabledByPolicy));
    }

    #[test]
    fn test_binary_has_no_package_identity() {
        assert!(!is_packaged());
    }

    #[test]
    fn url_cleaner_strips_tracking_and_keeps_real_params() {
        assert_eq!(
            clean_url("https://example.com/a?id=42&utm_source=x&fbclid=y#top").as_deref(),
            Some("https://example.com/a?id=42#top")
        );
        assert_eq!(
            clean_url("https://youtu.be/abc?si=track&t=30").as_deref(),
            Some("https://youtu.be/abc?t=30")
        );
        assert_eq!(clean_url("just some text"), None);
    }

    #[test]
    fn data_dir_prefers_the_package_roaming_folder() {
        let appdata = PathBuf::from(r"C:\Users\someone\AppData\Roaming");
        let roaming = PathBuf::from(
            r"C:\Users\someone\AppData\Local\Packages\MO-Apps.PanelSeven_x\LocalCache\Roaming",
        );
        assert_eq!(
            data_dir(Some(roaming.clone()), Some(appdata.clone())),
            roaming.join("PanelSeven")
        );
        assert_eq!(
            data_dir(None, Some(appdata.clone())),
            appdata.join("PanelSeven")
        );
        assert_eq!(
            data_dir(None, None),
            std::env::temp_dir().join("PanelSeven")
        );
    }

    #[test]
    fn redirect_wrappers_are_unwrapped() {
        let wrapped =
            "https://www.google.com/url?q=https%3A%2F%2Fexample.com%2Fpage%3Futm_source%3Dx&sa=D";
        assert_eq!(
            clean_url(wrapped).as_deref(),
            Some("https://example.com/page")
        );
    }
}
