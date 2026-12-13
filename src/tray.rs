// SPDX-License-Identifier: GPL-3.0-or-later
// Tray icon and its native context menu.

use windows::Win32::Foundation::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use crate::WM_TRAY;
use crate::app::{Action, App, KeepAwakeMode};
use crate::win32::cursor_point;

const TRAY_ID: u32 = 1;

// NOTIFYICONDATAW carries a union; assigning fields explicitly is clearer than
// a 20-field struct literal.
#[allow(clippy::field_reassign_with_default)]
fn base(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW::default();
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = TRAY_ID;
    data
}

fn write_tip(buffer: &mut [u16; 128], tip: &str) {
    buffer.fill(0);
    for (slot, unit) in buffer.iter_mut().take(127).zip(tip.encode_utf16()) {
        *slot = unit;
    }
}

fn mode_label(mode: KeepAwakeMode) -> PCWSTR {
    match mode {
        KeepAwakeMode::Off => w!("Off"),
        KeepAwakeMode::M30 => w!("30 minutes"),
        KeepAwakeMode::H1 => w!("1 hour"),
        KeepAwakeMode::H2 => w!("2 hours"),
        KeepAwakeMode::Forever => w!("Until turned off"),
    }
}

pub fn add(hwnd: HWND, tip: &str) -> bool {
    // SAFETY: Shell_NotifyIcon/menu call with the live message window.
    unsafe {
        let mut data = base(hwnd);
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = WM_TRAY;
        let small = GetSystemMetrics(SM_CXSMICON);
        data.hIcon = crate::win32::app_icon(small)
            .unwrap_or_else(|| LoadIconW(None, IDI_APPLICATION).unwrap_or_default());
        write_tip(&mut data.szTip, tip);
        Shell_NotifyIconW(NIM_ADD, &data).as_bool()
    }
}

pub fn set_tip(hwnd: HWND, tip: &str) {
    // SAFETY: Shell_NotifyIcon/menu call with the live message window.
    unsafe {
        let mut data = base(hwnd);
        data.uFlags = NIF_TIP;
        write_tip(&mut data.szTip, tip);
        let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}

pub fn remove(hwnd: HWND) {
    // SAFETY: Shell_NotifyIcon/menu call with the live message window.
    unsafe {
        let data = base(hwnd);
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
    }
}

const MENU_OPEN: usize = 1;
const MENU_MODE_BASE: usize = 10;
const MENU_CLEAN: usize = 20;
const MENU_EMPTY_BIN: usize = 21;
const MENU_LOCK: usize = 22;
const MENU_AUTOSTART: usize = 23;
const MENU_EXIT: usize = 30;

pub fn show_menu(app: &App) -> Option<Action> {
    // SAFETY: Shell_NotifyIcon/menu call with the live message window.
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN, w!("Open Panel Seven"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, w!("Keep awake"));

        for (index, mode) in KeepAwakeMode::ALL.iter().enumerate() {
            let flags = if app.mode == *mode {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            let _ = AppendMenuW(menu, flags, MENU_MODE_BASE + index, mode_label(*mode));
        }

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, MENU_CLEAN, w!("Clean clipboard link"));
        let _ = AppendMenuW(menu, MF_STRING, MENU_EMPTY_BIN, w!("Empty recycle bin"));
        let _ = AppendMenuW(menu, MF_STRING, MENU_LOCK, w!("Lock this PC"));
        let autostart = if crate::win32::autostart_enabled() {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        let _ = AppendMenuW(menu, autostart, MENU_AUTOSTART, w!("Start with Windows"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, MENU_EXIT, w!("Exit"));

        let point = cursor_point();
        let _ = SetForegroundWindow(app.msg_hwnd);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            None,
            app.msg_hwnd,
            None,
        )
        .0 as usize;
        let _ = DestroyMenu(menu);
        let _ = PostMessageW(Some(app.msg_hwnd), WM_NULL, WPARAM(0), LPARAM(0));

        match chosen {
            MENU_OPEN => Some(Action::ShowPanel),
            MENU_CLEAN => Some(Action::CleanLink),
            MENU_EMPTY_BIN => Some(Action::EmptyBin),
            MENU_LOCK => Some(Action::Lock),
            MENU_AUTOSTART => Some(Action::ToggleAutostart),
            MENU_EXIT => Some(Action::Quit),
            id if id >= MENU_MODE_BASE && id < MENU_MODE_BASE + KeepAwakeMode::ALL.len() => {
                Some(Action::Keep(KeepAwakeMode::ALL[id - MENU_MODE_BASE]))
            }
            _ => None,
        }
    }
}
