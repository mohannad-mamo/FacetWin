// SPDX-License-Identifier: GPL-3.0-or-later
// Panel Seven - tiny, native, one tray icon.

#![windows_subsystem = "windows"]

mod app;
mod metrics;
mod presenter;
mod solar;
mod storage;
mod tray;
mod ui;
mod win32;

use std::cell::{Cell, RefCell};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::UpdateWindow;
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, RemoveClipboardFormatListener,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use app::{App, Tab};

pub const WM_TRAY: u32 = WM_APP + 1;
const WM_SHOW_FROM_OTHER: u32 = WM_APP + 2;
const TIMER_TICK: usize = 1;
const WM_MOUSELEAVE: u32 = 0x02A3;

const CLASS_MESSAGE: PCWSTR = w!("PanelSevenMessageWindow");
const CLASS_PANEL: PCWSTR = w!("PanelSevenPanelWindow");

// ---------------------------------------------------------------------------
// Single-threaded global state
// ---------------------------------------------------------------------------

thread_local! {
    #[expect(
        clippy::missing_const_for_thread_local,
        reason = "the initializer already uses const; clippy still fires on the macro"
    )]
    static STATE: RefCell<Option<App>> = const { RefCell::new(None) };
    #[expect(
        clippy::missing_const_for_thread_local,
        reason = "the initializer already uses const; clippy still fires on the macro"
    )]
    static PAINT_PENDING: Cell<bool> = const { Cell::new(false) };
}

/// Run `f` with the app state. Nested window messages can arrive while an
/// outer handler already holds the state; those re-entrant calls get `None`
/// instead of aliasing it.
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    STATE.with(|cell| {
        let mut slot = cell.try_borrow_mut().ok()?;
        slot.as_mut().map(f)
    })
}

fn app<R>(f: impl FnOnce(&mut App) -> R) -> R {
    let result = with_app(f).expect("application state is not initialised");
    flush_paint();
    result
}

fn flush_paint() {
    if PAINT_PENDING.replace(false) {
        // A paint was requested while an outer handler held the state. The
        // borrow is gone now; fetch the handle and update without holding it.
        if let Some(hwnd) = with_app(|state| state.panel_hwnd) {
            // SAFETY: the handle comes from the live panel window in App.
            unsafe {
                let _ = UpdateWindow(hwnd);
            }
        }
    }
}

/// `--tab=<name>` opens the panel on that tab; unknown names fall back to Sleep.
fn parse_tab(args: &[String]) -> Option<Tab> {
    args.iter().find_map(|arg| {
        let name = arg.strip_prefix("--tab=")?;
        Some(match name {
            "system" => Tab::System,
            "network" => Tab::Network,
            "disks" => Tab::Disks,
            "power" => Tab::Power,
            "theme" => Tab::Theme,
            "tools" => Tab::Tools,
            _ => Tab::Sleep,
        })
    })
}

fn wants_panel(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "--panel")
}

// ---------------------------------------------------------------------------

fn main() {
    // SAFETY: Win32 call in the message loop with handles created by this process.
    unsafe {
        // Crisp text on scaled displays, before any window exists.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        // Tests run side by side with a normal Panel Seven instance, so they can
        // override the mutex and window title through the environment.
        let test_mode = std::env::var_os("PANELSEVEN_TEST").is_some();
        let instance = std::env::var("PANELSEVEN_INSTANCE")
            .unwrap_or_else(|_| "PanelSeven.SingleInstance".into());
        let mutex_name = win32::wide(&format!("Local\\{instance}"));
        let title = if instance == "PanelSeven.SingleInstance" {
            "Panel Seven".to_string()
        } else {
            format!("Panel Seven ({instance})")
        };
        let title = win32::wide(&title);

        if !test_mode && !win32::supports_desktop_acrylic() {
            let _ = MessageBoxW(
                None,
                w!("Panel Seven requires Windows 11 22H2 (build 22621) or newer."),
                w!("Panel Seven"),
                MB_OK | MB_ICONERROR,
            );
            return;
        }

        // One instance per session.
        let _single_instance = match CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())) {
            Ok(handle) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    if let Ok(existing) = FindWindowW(CLASS_MESSAGE, PCWSTR(title.as_ptr())) {
                        let _ =
                            PostMessageW(Some(existing), WM_SHOW_FROM_OTHER, WPARAM(0), LPARAM(0));
                    }
                    return;
                }
                handle
            }
            Err(_) => HANDLE(std::ptr::null_mut()),
        };

        let module = match GetModuleHandleW(None) {
            Ok(module) => HINSTANCE(module.0),
            Err(_) => return,
        };

        let message_class = WNDCLASSW {
            style: WNDCLASS_STYLES(0),
            lpfnWndProc: Some(window_proc),
            hInstance: module,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: win32::app_icon(32).unwrap_or_default(),
            lpszClassName: CLASS_MESSAGE,
            ..Default::default()
        };
        if RegisterClassW(&message_class) == 0 {
            return;
        }

        let panel_class = WNDCLASSW {
            style: CS_DROPSHADOW,
            lpszClassName: CLASS_PANEL,
            ..message_class
        };
        if RegisterClassW(&panel_class) == 0 {
            return;
        }

        let message_window = match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS_MESSAGE,
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module),
            None,
        ) {
            Ok(hwnd) => hwnd,
            Err(_) => return,
        };

        let panel_window = match create_panel_window() {
            Some(hwnd) => hwnd,
            None => return,
        };

        STATE.with(|cell| {
            *cell.borrow_mut() = Some(App::new(message_window, panel_window));
        });

        if !test_mode {
            tray::add(message_window, "Panel Seven");
        }
        let _ = AddClipboardFormatListener(message_window);
        let _ = SetTimer(Some(message_window), TIMER_TICK, 500, None);
        if !test_mode {
            app(|app| {
                app.refresh_tray();
                app.recover_lid();
            });
        }
        app(|app| app.start_theme_scheduler());

        // A tray-only app looks broken on first launch; show the panel once.
        if !test_mode && app(|app| app.first_run) {
            app(|app| app.show_panel());
        }

        // Development aid: launch straight into a specific panel tab.
        let args: Vec<String> = std::env::args().collect();
        let tab = parse_tab(&args);
        if let Some(tab) = tab {
            app(|app| app.select_tab(tab));
        }
        if tab.is_some() || wants_panel(&args) {
            app(|app| app.show_panel());
        }

        let mut message = MSG::default();
        loop {
            let result = GetMessageW(&mut message, None, 0, 0);
            if result.0 == 0 || result.0 == -1 {
                break;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }

        let _ = RemoveClipboardFormatListener(message_window);
        if !test_mode {
            tray::remove(message_window);
            app(|app| app.restore_lid());
        }
        let icon = app(|app| app.header_icon);
        let _ = DestroyIcon(icon);
    }
}

// ---------------------------------------------------------------------------

/// Create the translucent panel window.
pub fn create_panel_window() -> Option<HWND> {
    // SAFETY: Win32 call in the message loop with handles created by this process.
    let module = unsafe { GetModuleHandleW(None) }.ok()?;
    // SAFETY: Win32 call in the message loop with handles created by this process.
    unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP,
            CLASS_PANEL,
            w!("Panel Seven"),
            WS_POPUP,
            0,
            0,
            420,
            520,
            None,
            None,
            Some(HINSTANCE(module.0)),
            None,
        )
        .ok()
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_TRAY => {
            let event = (lparam.0 & 0xFFFF) as u32;
            if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK {
                with_app(|app| app.toggle_panel());
                flush_paint();
            } else if event == WM_RBUTTONUP
                && let Some(Some(action)) = with_app(|app| tray::show_menu(app))
            {
                with_app(|app| app.execute(action));
                flush_paint();
            }
            return LRESULT(0);
        }
        WM_SHOW_FROM_OTHER => {
            with_app(|app| app.show_panel());
            flush_paint();
            return LRESULT(0);
        }
        WM_CLIPBOARDUPDATE => {
            with_app(|app| {
                app.capture_clipboard();
            });
            return LRESULT(0);
        }
        WM_TIMER if wparam.0 == TIMER_TICK => {
            with_app(|app| {
                app.tick();
            });
            return LRESULT(0);
        }
        WM_PAINT => {
            match with_app(|state| {
                if hwnd != state.panel_hwnd {
                    return false;
                }
                state.paint(hwnd);
                true
            }) {
                Some(true) => return LRESULT(0),
                Some(false) => {}
                // The state is borrowed by an outer handler (for example while
                // ShowWindow is dispatching). Leave the update region dirty and
                // flush it once the outer handler has released the state.
                None => {
                    PAINT_PENDING.set(true);
                    return LRESULT(0);
                }
            }
        }
        WM_ERASEBKGND => {
            return LRESULT(1);
        }
        WM_MOUSEMOVE => {
            let (x, y) = point_from_lparam(lparam);
            let handled = with_app(|state| {
                if hwnd != state.panel_hwnd {
                    return false;
                }
                state.on_mouse_move(x, y);
                let mut track = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                // SAFETY: Win32 call in the message loop with handles created by this process.
                let _ = unsafe { TrackMouseEvent(&mut track) };
                true
            })
            .unwrap_or(false);
            if handled {
                return LRESULT(0);
            }
        }
        WM_MOUSELEAVE => {
            let handled = with_app(|state| {
                if hwnd != state.panel_hwnd {
                    return false;
                }
                state.on_mouse_leave();
                true
            })
            .unwrap_or(false);
            if handled {
                return LRESULT(0);
            }
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32 / 120;
            with_app(|state| state.scroll_theme_list(delta));
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let (x, y) = point_from_lparam(lparam);
            let handled = with_app(|state| {
                if hwnd != state.panel_hwnd {
                    return false;
                }
                state.on_click(x, y);
                true
            })
            .unwrap_or(false);
            if handled {
                return LRESULT(0);
            }
        }
        WM_KEYDOWN => {
            if wparam.0 == VK_ESCAPE.0 as usize {
                with_app(|state| state.hide_panel());
                return LRESULT(0);
            }
        }
        WM_KILLFOCUS => {
            with_app(|state| {
                if hwnd == state.panel_hwnd {
                    state.hide_panel();
                }
            });
            return LRESULT(0);
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                with_app(|state| {
                    if hwnd == state.panel_hwnd {
                        state.hide_panel();
                    }
                });
            }
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            with_app(|state| state.on_dpi_changed());
            return LRESULT(0);
        }
        WM_SETTINGCHANGE => {
            with_app(|state| state.reload_system_theme());
            return LRESULT(0);
        }
        WM_CLOSE => {
            let handled = with_app(|state| {
                if hwnd != state.panel_hwnd {
                    return false;
                }
                state.hide_panel();
                true
            })
            .unwrap_or(false);
            if handled {
                return LRESULT(0);
            }
        }
        WM_QUERYENDSESSION => {
            return LRESULT(1);
        }
        WM_DESTROY => {
            // Hiding the panel destroys its window; only the message window
            // ending means the application should quit. If the state is
            // already borrowed by an outer handler, leave the decision to it.
            if let Some(true) = with_app(|state| hwnd == state.msg_hwnd) {
                // SAFETY: Win32 call in the message loop with handles created by this process.
                unsafe { PostQuitMessage(0) };
            }
            return LRESULT(0);
        }
        _ => {}
    }

    // SAFETY: Win32 call in the message loop with handles created by this process.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn point_from_lparam(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
    }

    fn packed(x: i16, y: i16) -> LPARAM {
        let value = (y as u16 as u32) << 16 | x as u16 as u32;
        LPARAM(value as isize)
    }

    #[test]
    fn tab_argument_selects_each_tab() {
        for (name, expected) in [
            ("system", Tab::System),
            ("network", Tab::Network),
            ("disks", Tab::Disks),
            ("power", Tab::Power),
            ("theme", Tab::Theme),
            ("tools", Tab::Tools),
            ("sleep", Tab::Sleep),
        ] {
            let parsed = parse_tab(&args(&["panelseven.exe", &format!("--tab={name}")]));
            assert_eq!(parsed, Some(expected), "--tab={name}");
        }
    }

    #[test]
    fn unknown_or_absent_tab_argument() {
        assert_eq!(parse_tab(&args(&["panelseven.exe"])), None);
        assert_eq!(parse_tab(&args(&["panelseven.exe", "--panel"])), None);
        assert_eq!(
            parse_tab(&args(&["panelseven.exe", "--tab=unknown"])),
            Some(Tab::Sleep)
        );
        assert_eq!(
            parse_tab(&args(&["panelseven.exe", "before", "--tab=disks"])),
            Some(Tab::Disks)
        );
    }

    #[test]
    fn panel_argument_is_recognised() {
        assert!(!wants_panel(&args(&["panelseven.exe"])));
        assert!(!wants_panel(&args(&["panelseven.exe", "--tab=disks"])));
        assert!(wants_panel(&args(&["panelseven.exe", "--panel"])));
    }

    #[test]
    fn mouse_coordinates_are_sign_extended() {
        for (x, y) in [(0, 0), (10, 20), (-5, 30), (400, -300), (-32_768, 32_767)] {
            assert_eq!(point_from_lparam(packed(x, y)), (x as i32, y as i32));
        }
    }
}
