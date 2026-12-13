// SPDX-License-Identifier: GPL-3.0-or-later
// Application state. Everything here lives on the UI thread.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, HBITMAP, HDC, HGDIOBJ, InvalidateRect, SelectObject, UpdateWindow,
};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::{metrics, presenter, solar, tray, ui, win32};

pub const APP_NAME: &str = "Panel Seven";

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    Auto,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::Auto => "Auto",
            ThemeMode::Light => "Light",
            ThemeMode::Dark => "Dark",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeSettings {
    pub mode: ThemeMode,
    /// Paths to the `.theme` files to apply in each mode. `None` changes only
    /// the Windows light/dark flags.
    pub light_theme: Option<String>,
    pub dark_theme: Option<String>,
    pub city: String,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    /// Shifts sunrise and sunset by this many minutes.
    pub shift_minutes: i32,
}

impl Default for ThemeSettings {
    fn default() -> Self {
        Self {
            mode: ThemeMode::Auto,
            light_theme: None,
            dark_theme: None,
            city: String::new(),
            latitude: None,
            longitude: None,
            shift_minutes: 0,
        }
    }
}

impl ThemeSettings {
    pub fn location_set(&self) -> bool {
        self.latitude.is_some() && self.longitude.is_some()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LidPrevious {
    pub ac: u32,
    pub dc: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub dark: bool,
    pub clipboard_enabled: bool,
    pub clipboard_limit: usize,
    pub theme: ThemeSettings,
    pub lid_awake: bool,
    pub lid_applied: bool,
    pub lid_previous: Option<LidPrevious>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            dark: true,
            clipboard_enabled: true,
            clipboard_limit: 40,
            theme: ThemeSettings::default(),
            lid_awake: false,
            lid_applied: false,
            lid_previous: None,
        }
    }
}

impl Settings {
    fn path() -> PathBuf {
        win32::app_data_dir().join("settings.json")
    }

    pub fn load() -> Self {
        match std::fs::read(Self::path()) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|_| Self::fresh()),
            Err(_) => Self::fresh(),
        }
    }

    fn fresh() -> Self {
        Self {
            dark: win32::system_is_dark(),
            ..Default::default()
        }
    }

    pub fn save(&self) {
        let dir = win32::app_data_dir();
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(bytes) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::write(Self::path(), bytes);
        }
    }
}

// ---------------------------------------------------------------------------
// Clipboard history
// ---------------------------------------------------------------------------

pub struct ClipboardStore {
    pub items: Vec<String>,
}

impl ClipboardStore {
    fn path() -> PathBuf {
        win32::app_data_dir().join("clipboard.json")
    }

    pub fn load() -> Self {
        let items = std::fs::read(Self::path())
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<String>>(&bytes).ok())
            .unwrap_or_default();
        Self { items }
    }

    fn save(&self) {
        let dir = win32::app_data_dir();
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(bytes) = serde_json::to_vec(&self.items) {
            let _ = std::fs::write(Self::path(), bytes);
        }
    }

    pub fn push(&mut self, text: &str, limit: usize) -> bool {
        if !self.insert(text, limit) {
            return false;
        }
        self.save();
        true
    }

    /// Adds an entry without touching disk, so the rules can be tested.
    fn insert(&mut self, text: &str, limit: usize) -> bool {
        let text = text.trim_end();
        if text.trim().is_empty() {
            return false;
        }
        let mut text = text.to_string();
        if text.len() > 20_000 {
            // Never split a multi-byte character just to hit the byte limit.
            let mut end = 20_000;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        if self.items.first() == Some(&text) {
            return false;
        }
        // Move a repeated entry to the top instead of duplicating it.
        self.items.retain(|item| item != &text);
        self.items.insert(0, text);
        self.items.truncate(limit.max(1));
        true
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.save();
    }
}

// ---------------------------------------------------------------------------
// Keep awake
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeepAwakeMode {
    Off,
    M30,
    H1,
    H2,
    Forever,
}

impl KeepAwakeMode {
    pub const ALL: [KeepAwakeMode; 5] = [
        KeepAwakeMode::Off,
        KeepAwakeMode::M30,
        KeepAwakeMode::H1,
        KeepAwakeMode::H2,
        KeepAwakeMode::Forever,
    ];

    pub fn chip(self) -> &'static str {
        match self {
            KeepAwakeMode::Off => "Off",
            KeepAwakeMode::M30 => "30m",
            KeepAwakeMode::H1 => "1h",
            KeepAwakeMode::H2 => "2h",
            KeepAwakeMode::Forever => "\u{221e}",
        }
    }

    pub fn duration(self) -> Option<Duration> {
        match self {
            KeepAwakeMode::Off => None,
            KeepAwakeMode::M30 => Some(Duration::from_secs(30 * 60)),
            KeepAwakeMode::H1 => Some(Duration::from_secs(60 * 60)),
            KeepAwakeMode::H2 => Some(Duration::from_secs(2 * 60 * 60)),
            KeepAwakeMode::Forever => None,
        }
    }

    pub fn is_on(self) -> bool {
        self != KeepAwakeMode::Off
    }
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Sleep,
    System,
    Network,
    Disks,
    Power,
    Theme,
    Tools,
}

impl Tab {
    pub const ALL: [Tab; 7] = [
        Tab::Sleep,
        Tab::System,
        Tab::Network,
        Tab::Disks,
        Tab::Power,
        Tab::Theme,
        Tab::Tools,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tab::Sleep => "Sleep",
            Tab::System => "System",
            Tab::Network => "Network",
            Tab::Disks => "Disks",
            Tab::Power => "Power",
            Tab::Theme => "Theme",
            Tab::Tools => "Tools",
        }
    }

    pub fn icon(self) -> &'static str {
        // Segoe MDL2 Assets / Segoe Fluent Icons codepoints.
        match self {
            Tab::Sleep => "\u{E708}",   // QuietHours (moon)
            Tab::System => "\u{E950}",  // CPU chip
            Tab::Network => "\u{E969}", // signal tower
            Tab::Disks => "\u{EDA2}",   // drive
            Tab::Power => "\u{E83F}",   // battery
            Tab::Theme => "\u{E790}",   // colour palette
            Tab::Tools => "\u{E90F}",   // wrench
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThemeView {
    Main,
    Location,
    ThemeList,
}

#[derive(Clone)]
pub struct ThemeFile {
    pub name: String,
    pub path: String,
    pub system: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ProcessMetric {
    Cpu,
    Ram,
}

impl ProcessMetric {
    pub fn label(self) -> &'static str {
        match self {
            ProcessMetric::Cpu => "CPU",
            ProcessMetric::Ram => "RAM",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    ShowPanel,
    SelectTab(Tab),
    Keep(KeepAwakeMode),
    EmptyBin,
    Lock,
    Suspend,
    ToggleLid,
    SetThemeMode(ThemeMode),
    OpenThemeList(bool),
    ClearLightTheme,
    ClearDarkTheme,
    CloseThemeList,
    PickThemeFile(usize),
    OpenLocation,
    CloseLocation,
    PickCity(usize),
    ShiftLocation(i32),
    ToggleSystemApps,
    SetProcessMetric(ProcessMetric),
    Copy(usize),
    ClearClipboard,
    CleanLink,
    DiskHealth(usize),
    ToggleAutostart,
    SettingsFolder,
    Quit,
}

// ---------------------------------------------------------------------------
// App
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Paint buffer
// ---------------------------------------------------------------------------

/// Reusable 32bpp DIB and memory DC for the GDI UI. Creating a DIB section on
/// every paint shows up clearly while the mouse moves across the panel, because
/// each hover change repaints the whole surface.
struct PaintBuffer {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
}

impl PaintBuffer {
    fn new(reference: HDC, width: i32, height: i32) -> Option<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: Win32 call on the live panel window owned by App.
        unsafe {
            let dc = CreateCompatibleDC(Some(reference));
            if dc.0.is_null() {
                return None;
            }
            let mut bits = std::ptr::null_mut();
            let Ok(bitmap) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(dc);
                return None;
            };
            let old = SelectObject(dc, HGDIOBJ(bitmap.0));
            Some(Self {
                dc,
                bitmap,
                old,
                bits: bits as *mut u8,
                width,
                height,
            })
        }
    }
}

impl Drop for PaintBuffer {
    fn drop(&mut self) {
        // SAFETY: Win32 call on the live panel window owned by App.
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

pub struct App {
    pub msg_hwnd: HWND,
    pub panel_hwnd: HWND,
    pub settings: Settings,
    pub first_run: bool,
    pub clipboard: ClipboardStore,
    pub mode: KeepAwakeMode,
    pub awake_deadline: Option<Instant>,
    pub hover: Option<Action>,
    pub hits: Vec<ui::Hit>,
    pub cursor: (i32, i32),
    presenter: Option<presenter::Presenter>,
    paint: Option<PaintBuffer>,
    pub toast: Option<(String, Instant)>,
    pub dpi: u32,
    pub fonts: ui::Fonts,
    pub header_icon: HICON,
    pub accent: win32::Rgb,
    pub taskbar_edge: win32::TaskbarEdge,
    pub tab: Tab,
    pub metrics: metrics::Metrics,
    pub lid_present: bool,
    pub theme_view: ThemeView,
    pub location_scroll: i32,
    pub system_apps_expanded: bool,
    pub system_metric: ProcessMetric,
    pub theme_files: Vec<ThemeFile>,
    pub theme_list_dark: bool,
    pub theme_list_scroll: i32,
    pub competitor: bool,
    last_competitor_check: Option<Instant>,
    last_disk_count: usize,
    last_auto_dark: Option<bool>,
    last_schedule_check: Instant,
    pub visible: bool,
    last_status: String,
}

impl App {
    pub fn new(msg_hwnd: HWND, panel_hwnd: HWND) -> Self {
        let first_run = !Settings::path().exists();
        if std::env::var_os("PANELSEVEN_TEST").is_none() {
            win32::migrate_legacy_data();
            win32::migrate_legacy_autostart();
        }
        let settings = Settings::load();
        if !Settings::path().exists() {
            settings.save();
        }
        let dpi = win32::dpi_for(panel_hwnd);
        let mut clipboard = ClipboardStore::load();
        clipboard.items.truncate(settings.clipboard_limit.max(1));
        Self {
            msg_hwnd,
            panel_hwnd,
            clipboard,
            settings,
            first_run,
            mode: KeepAwakeMode::Off,
            awake_deadline: None,
            hover: None,
            hits: Vec::new(),
            cursor: (0, 0),
            presenter: None,
            paint: None,
            toast: None,
            dpi,
            fonts: ui::Fonts::new(dpi),
            header_icon: win32::app_icon(32).unwrap_or_default(),
            accent: win32::system_accent(),
            taskbar_edge: win32::taskbar_edge(),
            tab: Tab::Sleep,
            metrics: {
                let mut metrics = metrics::Metrics::default();
                metrics.start();
                metrics
            },
            // The Store package cannot elevate, so the lid override is portable-only.
            lid_present: (!win32::is_packaged() && win32::lid_present())
                || std::env::var_os("PANELSEVEN_FAKE_LID").is_some(),
            theme_view: ThemeView::Main,
            location_scroll: 0,
            system_apps_expanded: false,
            system_metric: ProcessMetric::Cpu,
            theme_files: Vec::new(),
            theme_list_dark: false,
            theme_list_scroll: 0,
            competitor: false,
            last_competitor_check: None,
            last_disk_count: 0,
            last_auto_dark: None,
            last_schedule_check: Instant::now(),
            visible: false,
            last_status: String::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn test_fixture() -> Self {
        Self {
            msg_hwnd: HWND::default(),
            panel_hwnd: HWND::default(),
            settings: Settings::default(),
            first_run: false,
            clipboard: ClipboardStore { items: Vec::new() },
            mode: KeepAwakeMode::Off,
            awake_deadline: None,
            hover: None,
            hits: Vec::new(),
            cursor: (0, 0),
            presenter: None,
            paint: None,
            toast: None,
            dpi: 96,
            fonts: ui::Fonts::new(96),
            header_icon: HICON::default(),
            accent: (142, 58, 167),
            taskbar_edge: win32::TaskbarEdge::Bottom,
            tab: Tab::Sleep,
            metrics: metrics::Metrics::default(),
            lid_present: false,
            theme_view: ThemeView::Main,
            location_scroll: 0,
            system_apps_expanded: false,
            system_metric: ProcessMetric::Cpu,
            theme_files: Vec::new(),
            theme_list_dark: false,
            theme_list_scroll: 0,
            competitor: false,
            last_competitor_check: None,
            last_disk_count: 0,
            last_auto_dark: None,
            last_schedule_check: Instant::now(),
            visible: false,
            last_status: String::new(),
        }
    }

    pub fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    pub fn awake(&self) -> bool {
        self.mode.is_on()
    }

    /// Fraction of the current timed session still to run, if timed.
    pub fn awake_progress(&self) -> Option<f32> {
        let total = self.mode.duration()?;
        let deadline = self.awake_deadline?;
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_secs_f32();
        Some((left / total.as_secs_f32()).clamp(0.0, 1.0))
    }

    pub fn status_short(&self) -> &'static str {
        if self.awake() { "Awake" } else { "Idle" }
    }

    pub fn subtitle(&self) -> String {
        match self.awake_deadline {
            Some(deadline) => {
                let left = deadline.saturating_duration_since(Instant::now());
                format!("Awake \u{00b7} {} left", format_duration(left))
            }
            None if self.awake() => "Keeping this PC awake".to_string(),
            _ => "Ready".to_string(),
        }
    }

    pub fn tray_tip(&self) -> String {
        let mut tip = format!("{APP_NAME} \u{00b7} {}", self.status_short());
        if let Some(deadline) = self.awake_deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            tip.push(' ');
            tip.push_str(&format_duration(left));
        }
        tip
    }

    // -- lifecycle ----------------------------------------------------------

    pub fn toggle_panel(&mut self) {
        if self.visible {
            self.hide_panel();
        } else {
            self.show_panel();
        }
    }

    pub fn show_panel(&mut self) {
        self.dpi = win32::dpi_for(self.panel_hwnd);
        self.taskbar_edge = win32::taskbar_edge();
        if self
            .last_competitor_check
            .is_none_or(|at| at.elapsed() > Duration::from_secs(60))
        {
            self.competitor = win32::competing_scheduler_running();
            self.last_competitor_check = Some(Instant::now());
        }
        let scale = self.scale();
        let point = win32::cursor_point();
        let work = win32::work_area_near(point);

        self.focus_metrics();
        self.metrics.begin_session();

        let margin = (12.0 * scale) as i32;
        let width = ui::width(self);
        let available = work.bottom - work.top - margin * 2;
        let height = ui::panel_height(self)
            .min(available)
            .max((300.0 * scale) as i32);

        // A horizontal taskbar keeps the tray on the right, so the panel hugs
        // that edge; vertical taskbars pin it to the matching side.
        let x = match self.taskbar_edge {
            win32::TaskbarEdge::Left => work.left + margin,
            _ => work.right - width - margin,
        };
        let y = match self.taskbar_edge {
            win32::TaskbarEdge::Top => work.top + margin,
            _ => work.bottom - height - margin,
        };
        let x = x.max(work.left + margin);

        if self
            .presenter
            .as_ref()
            .is_none_or(|presenter| !presenter.matches(width, height))
        {
            self.presenter = None;
        }

        // SAFETY: Win32 call on the live panel window owned by App.
        unsafe {
            let _ = SetWindowPos(
                self.panel_hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(self.panel_hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.panel_hwnd);
            let _ = SetFocus(Some(self.panel_hwnd));
        }

        // Create the composition target only after the window is visible.
        // DWM applies the system backdrop when the target is attached to a
        // visible window; doing it while hidden leaves the first frame opaque
        // until the next resize or tab switch.
        if self.presenter.is_none() {
            self.presenter =
                presenter::Presenter::new(self.panel_hwnd, width, height, self.settings.dark);
        }

        // SAFETY: Win32 call on the live panel window owned by App.
        unsafe {
            let _ = InvalidateRect(Some(self.panel_hwnd), None, false);
            let _ = UpdateWindow(self.panel_hwnd);
        }
        self.visible = true;
    }

    pub fn select_tab(&mut self, tab: Tab) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        self.focus_metrics();
        if tab == Tab::Theme {
            if self
                .last_competitor_check
                .is_none_or(|at| at.elapsed() > Duration::from_secs(60))
            {
                self.competitor = win32::competing_scheduler_running();
                self.last_competitor_check = Some(Instant::now());
            }
            self.theme_view = ThemeView::Main;
        }
        if self.visible {
            self.metrics.sample_now();
            self.resize_panel();
        }
        self.invalidate();
    }

    /// These tabs render sampled values, so a new snapshot needs a repaint.
    /// Sleep, Theme and Tools do not.
    fn tab_shows_metrics(&self) -> bool {
        !matches!(self.tab, Tab::Sleep | Tab::Theme | Tab::Tools)
    }

    /// Tell the sampler which parts of the dashboard the current tab shows.
    fn focus_metrics(&mut self) {
        let focus = match self.tab {
            Tab::System => metrics::Focus {
                gpu: true,
                processes: true,
                ..Default::default()
            },
            Tab::Network => metrics::Focus {
                net: true,
                ..Default::default()
            },
            Tab::Disks => metrics::Focus {
                disks: true,
                storage: true,
                ..Default::default()
            },
            Tab::Power => metrics::Focus {
                power: true,
                ..Default::default()
            },
            Tab::Sleep | Tab::Theme | Tab::Tools => metrics::Focus::default(),
        };
        let sort = match self.system_metric {
            ProcessMetric::Cpu => metrics::ProcessSort::Cpu,
            ProcessMetric::Ram => metrics::ProcessSort::Ram,
        };
        self.metrics.set_focus(focus, sort);
    }

    fn resize_panel(&mut self) {
        let mut rect = RECT::default();
        // SAFETY: Win32 call on the live panel window owned by App.
        unsafe {
            let _ = GetWindowRect(self.panel_hwnd, &mut rect);
        }
        let scale = self.scale();
        let point = win32::cursor_point();
        let work = win32::work_area_near(point);
        let margin = (12.0 * scale) as i32;
        let width = ui::width(self);
        let height = ui::panel_height(self)
            .min(work.bottom - work.top - margin * 2)
            .max((300.0 * scale) as i32);

        let y = match self.taskbar_edge {
            win32::TaskbarEdge::Top => rect.top,
            _ => (rect.bottom - height).max(work.top + margin),
        };

        // SAFETY: Win32 call on the live panel window owned by App.
        unsafe {
            let _ = SetWindowPos(
                self.panel_hwnd,
                Some(HWND_TOPMOST),
                rect.left,
                y,
                width,
                height,
                SWP_NOACTIVATE,
            );
        }
        if let Some(presenter) = self.presenter.as_mut() {
            presenter.resize(width, height);
        }
    }

    pub fn hide_panel(&mut self) {
        // SAFETY: Win32 call on the live panel window owned by App.
        unsafe {
            let _ = ShowWindow(self.panel_hwnd, SW_HIDE);
        }
        if let Some(presenter) = self.presenter.as_mut() {
            presenter.trim();
        }
        self.metrics.end_session();
        win32::trim_working_set();
        self.visible = false;
        self.hover = None;
    }

    pub fn invalidate(&self) {
        // SAFETY: Win32 call on the live panel window owned by App.
        unsafe {
            let _ = InvalidateRect(Some(self.panel_hwnd), None, false);
        }
    }

    pub fn refresh_tray(&self) {
        tray::set_tip(self.msg_hwnd, &self.tray_tip());
    }

    // -- events -------------------------------------------------------------

    pub fn capture_clipboard(&mut self) -> bool {
        if !self.settings.clipboard_enabled {
            return false;
        }
        let Some(text) = win32::clipboard_read_text(self.msg_hwnd) else {
            return false;
        };
        if self.clipboard.push(&text, self.settings.clipboard_limit) {
            self.invalidate();
            return true;
        }
        false
    }

    pub fn tick(&mut self) -> bool {
        let mut dirty = false;

        self.focus_metrics();
        self.check_schedule();
        if self.visible {
            let changed = self.metrics.poll();
            if changed && self.tab_shows_metrics() {
                dirty = true;
            }
            let disks = self.metrics.disks.len();
            if disks != self.last_disk_count {
                self.last_disk_count = disks;
                if self.tab == Tab::Disks {
                    // The Disks panel height depends on the drive count. The
                    // first snapshot may arrive after the tab was opened.
                    self.resize_panel();
                    dirty = true;
                }
            }
        }

        if let Some(deadline) = self.awake_deadline
            && Instant::now() >= deadline
        {
            self.set_mode(KeepAwakeMode::Off);
            dirty = true;
        }

        if let Some((_, started)) = &self.toast
            && started.elapsed() > Duration::from_millis(2600)
        {
            self.toast = None;
            dirty = true;
        }

        if self.awake() {
            let status = self.subtitle();
            if status != self.last_status {
                self.last_status = status;
                dirty = true;
            }
        } else if !self.last_status.is_empty() {
            self.last_status.clear();
            dirty = true;
        }

        if dirty {
            self.invalidate();
        }
        dirty
    }

    pub fn set_mode(&mut self, mode: KeepAwakeMode) {
        self.mode = mode;
        self.awake_deadline = mode.duration().map(|d| Instant::now() + d);
        win32::set_keep_awake(mode.is_on());
        if mode.is_on() {
            if self.settings.lid_awake {
                self.apply_lid();
            }
        } else {
            self.restore_lid();
        }
        self.last_status = self.subtitle();
        self.refresh_tray();
        self.invalidate();
    }

    // -- lid switch ---------------------------------------------------------

    pub fn toggle_lid(&mut self) {
        if !self.lid_present {
            self.toast("No lid switch on this PC");
            return;
        }
        if self.settings.lid_awake {
            self.settings.lid_awake = false;
            self.restore_lid();
            self.toast("Lid option off");
        } else {
            self.settings.lid_awake = true;
            if self.mode.is_on() {
                self.apply_lid();
            } else {
                self.toast("Applies when Keep awake starts");
            }
        }
        self.settings.save();
        self.invalidate();
    }

    fn apply_lid(&mut self) {
        if !self.lid_present || self.settings.lid_applied {
            return;
        }
        let Some((ac, dc)) = win32::read_lid_actions() else {
            self.toast("Could not read the lid power setting");
            return;
        };
        if !win32::write_lid_actions(0, 0) {
            self.toast("Changing the lid action needs administrator");
            return;
        }
        self.settings.lid_previous = Some(LidPrevious { ac, dc });
        self.settings.lid_applied = true;
        self.settings.save();
        self.toast("Lid close action: Do nothing");
    }

    pub fn restore_lid(&mut self) {
        if !self.settings.lid_applied {
            return;
        }
        let Some(previous) = self.settings.lid_previous.clone() else {
            self.settings.lid_applied = false;
            self.settings.save();
            return;
        };
        if win32::write_lid_actions(previous.ac, previous.dc) {
            self.settings.lid_applied = false;
            self.settings.lid_previous = None;
            self.settings.save();
        } else {
            self.toast("Could not restore the lid action");
        }
    }

    /// Undo a lid change left behind by a previous run.
    pub fn recover_lid(&mut self) {
        if self.settings.lid_applied {
            self.restore_lid();
        }
    }

    // -- theme --------------------------------------------------------------

    pub fn set_theme_mode(&mut self, mode: ThemeMode) {
        self.settings.theme.mode = mode;
        self.settings.save();
        match mode {
            ThemeMode::Light => {
                self.apply_theme(false);
                self.toast("Light mode");
            }
            ThemeMode::Dark => {
                self.apply_theme(true);
                self.toast("Dark mode");
            }
            ThemeMode::Auto => {
                if !self.settings.theme.location_set() {
                    self.theme_view = ThemeView::Location;
                    self.scroll_to_selected_city();
                    self.toast("Pick a city for sunrise and sunset");
                } else if let Some(dark) = self.auto_target() {
                    self.apply_theme(dark);
                    self.toast(if dark {
                        "Auto: dark until sunrise"
                    } else {
                        "Auto: light until sunset"
                    });
                }
            }
        }
        self.invalidate();
    }

    pub fn apply_theme(&mut self, dark: bool) {
        win32::set_system_dark_mode(dark);
        let path = if dark {
            self.settings.theme.dark_theme.clone()
        } else {
            self.settings.theme.light_theme.clone()
        };
        if let Some(path) = path
            && std::path::Path::new(&path).is_file()
        {
            let _ = win32::apply_theme_file(&path);
        }
        self.settings.dark = dark;
        self.settings.save();
        self.last_auto_dark = Some(dark);
        self.accent = win32::system_accent();
        if let Some(presenter) = self.presenter.as_mut() {
            presenter.set_dark(self.panel_hwnd, dark);
        }
        self.invalidate();
    }

    pub fn open_theme_list(&mut self, dark: bool) {
        self.refresh_theme_files();
        self.theme_list_dark = dark;
        self.theme_view = ThemeView::ThemeList;
        self.scroll_to_selected_theme();
        self.invalidate();
    }

    fn refresh_theme_files(&mut self) {
        let mut roots = Vec::new();
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let mut path = PathBuf::from(local);
            path.push("Microsoft\\Windows\\Themes");
            roots.push((path, false));
        }
        if let Some(windows) = std::env::var_os("WINDIR") {
            let mut path = PathBuf::from(windows);
            path.push("Resources\\Themes");
            roots.push((path, true));
        }

        let mut files = Vec::new();
        for (root, system) in roots {
            let Ok(entries) = std::fs::read_dir(&root) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("theme"))
                    && let Some(stem) = path.file_stem().and_then(|stem| stem.to_str())
                {
                    files.push(ThemeFile {
                        name: stem.to_string(),
                        path: path.to_string_lossy().into_owned(),
                        system,
                    });
                }
            }
        }
        files.sort_by_cached_key(|file| file.name.to_lowercase());
        files.dedup_by(|a, b| a.name.eq_ignore_ascii_case(&b.name));
        self.theme_files = files;
    }

    fn scroll_to_selected_theme(&mut self) {
        let current = if self.theme_list_dark {
            &self.settings.theme.dark_theme
        } else {
            &self.settings.theme.light_theme
        };
        let row = current
            .as_ref()
            .and_then(|path| {
                self.theme_files
                    .iter()
                    .position(|file| file.path.eq_ignore_ascii_case(path))
            })
            .map(|index| index as i32 + 1)
            .unwrap_or(0);
        let max = (self.theme_files.len() as i32 + 1 - 7).max(0);
        self.theme_list_scroll = (row - 3).clamp(0, max);
    }

    pub fn pick_theme_file(&mut self, index: usize) {
        let dark = self.theme_list_dark;
        if index == 0 {
            if dark {
                self.settings.theme.dark_theme = None;
            } else {
                self.settings.theme.light_theme = None;
            }
        } else if let Some(file) = self.theme_files.get(index - 1) {
            if dark {
                self.settings.theme.dark_theme = Some(file.path.clone());
            } else {
                self.settings.theme.light_theme = Some(file.path.clone());
            }
        } else {
            return;
        }
        self.settings.save();
        self.theme_view = ThemeView::Main;
        if self.settings.dark == dark {
            self.apply_theme(dark);
        }
        self.toast(if index == 0 {
            "Using Windows colours"
        } else {
            "Theme selected"
        });
        self.invalidate();
    }

    pub fn clear_theme(&mut self, dark: bool) {
        if dark {
            self.settings.theme.dark_theme = None;
        } else {
            self.settings.theme.light_theme = None;
        }
        self.settings.save();
        self.toast("Using Windows colours");
        self.invalidate();
    }

    pub fn pick_city(&mut self, index: usize) {
        let Some(city) = solar::CITIES.get(index) else {
            return;
        };
        self.settings.theme.city = format!("{}, {}", city.name, city.country);
        self.settings.theme.latitude = Some(city.lat);
        self.settings.theme.longitude = Some(city.lon);
        self.settings.save();
        self.theme_view = ThemeView::Main;
        if self.settings.theme.mode == ThemeMode::Auto
            && let Some(dark) = self.auto_target()
        {
            self.apply_theme(dark);
        }
        self.toast(format!("Location: {}", city.name));
        self.invalidate();
    }

    pub fn shift_location(&mut self, delta: i32) {
        let value = (self.settings.theme.shift_minutes + delta).clamp(-120, 120);
        if value == self.settings.theme.shift_minutes {
            return;
        }
        self.settings.theme.shift_minutes = value;
        self.settings.save();
        if self.settings.theme.mode == ThemeMode::Auto
            && let Some(dark) = self.auto_target()
        {
            self.apply_theme(dark);
        }
        self.invalidate();
    }

    pub fn scroll_theme_list(&mut self, delta: i32) {
        if delta == 0 {
            return;
        }
        match self.theme_view {
            ThemeView::Location => {
                let max = (solar::CITIES.len() as i32 - 7).max(0);
                self.location_scroll = (self.location_scroll - delta).clamp(0, max);
                self.invalidate();
            }
            ThemeView::ThemeList => {
                let max = (self.theme_files.len() as i32 + 1 - 7).max(0);
                self.theme_list_scroll = (self.theme_list_scroll - delta).clamp(0, max);
                self.invalidate();
            }
            ThemeView::Main => {}
        }
    }

    fn scroll_to_selected_city(&mut self) {
        let theme = &self.settings.theme;
        let index = solar::CITIES.iter().position(|city| {
            theme
                .latitude
                .is_some_and(|lat| (city.lat - lat).abs() < 1e-6)
                && theme
                    .longitude
                    .is_some_and(|lon| (city.lon - lon).abs() < 1e-6)
        });
        let max = (solar::CITIES.len() as i32 - 7).max(0);
        self.location_scroll = index
            .map(|index| (index as i32 - 3).clamp(0, max))
            .unwrap_or(0);
    }

    pub fn sunrise_sunset_today(&self) -> Option<(f64, f64)> {
        let theme = &self.settings.theme;
        let latitude = theme.latitude?;
        let longitude = theme.longitude?;
        let (year, month, day, _) = solar::local_now();
        let offset = solar::local_utc_offset_hours();
        let (sunrise, sunset) = solar::sun_times(year, month, day, latitude, longitude, offset)?;
        let shift = theme.shift_minutes as f64;
        Some((
            (sunrise + shift).rem_euclid(1440.0),
            (sunset + shift).rem_euclid(1440.0),
        ))
    }

    pub fn auto_target(&self) -> Option<bool> {
        let (sunrise, sunset) = self.sunrise_sunset_today()?;
        let (_, _, _, minutes) = solar::local_now();
        Some(auto_dark_at(minutes as f64, sunrise, sunset))
    }

    /// The next change and the local minute it happens at.
    pub fn next_switch(&self) -> Option<(bool, f64)> {
        let (sunrise, sunset) = self.sunrise_sunset_today()?;
        let (year, month, day, now) = solar::local_now();
        if let Some(next) = next_switch_at(now as f64, sunrise, sunset) {
            return Some(next);
        }
        let theme = &self.settings.theme;
        let latitude = theme.latitude?;
        let longitude = theme.longitude?;
        let (ny, nm, nd) = solar::next_date(year, month, day);
        let offset = solar::local_utc_offset_hours();
        let (tomorrow_sunrise, _) = solar::sun_times(ny, nm, nd, latitude, longitude, offset)?;
        let shift = theme.shift_minutes as f64;
        Some((false, (tomorrow_sunrise + shift).rem_euclid(1440.0)))
    }

    pub fn start_theme_scheduler(&mut self) {
        self.last_schedule_check = Instant::now();
        match self.settings.theme.mode {
            ThemeMode::Auto => {
                if let Some(dark) = self.auto_target() {
                    if win32::system_is_dark() != dark {
                        self.apply_theme(dark);
                    } else {
                        self.last_auto_dark = Some(dark);
                    }
                }
            }
            ThemeMode::Light => {
                if win32::system_is_dark() {
                    self.apply_theme(false);
                }
            }
            ThemeMode::Dark => {
                if !win32::system_is_dark() {
                    self.apply_theme(true);
                }
            }
        }
    }

    fn check_schedule(&mut self) {
        if self.settings.theme.mode != ThemeMode::Auto {
            return;
        }
        if self.last_schedule_check.elapsed() < Duration::from_secs(20) {
            return;
        }
        self.last_schedule_check = Instant::now();
        if let Some(dark) = self.auto_target()
            && self.last_auto_dark != Some(dark)
        {
            self.apply_theme(dark);
        }
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
        self.invalidate();
    }

    pub fn execute(&mut self, action: Action) {
        match action {
            Action::ShowPanel => self.show_panel(),
            Action::SelectTab(tab) => self.select_tab(tab),
            Action::Keep(mode) => self.set_mode(mode),
            Action::Suspend => {
                self.hide_panel();
                let _ = win32::sleep_now();
            }
            Action::ToggleLid => self.toggle_lid(),
            Action::SetThemeMode(mode) => self.set_theme_mode(mode),
            Action::OpenThemeList(dark) => self.open_theme_list(dark),
            Action::ClearLightTheme => self.clear_theme(false),
            Action::ClearDarkTheme => self.clear_theme(true),
            Action::CloseThemeList => {
                self.theme_view = ThemeView::Main;
                self.invalidate();
            }
            Action::PickThemeFile(index) => self.pick_theme_file(index),
            Action::OpenLocation => {
                self.theme_view = ThemeView::Location;
                self.scroll_to_selected_city();
                self.invalidate();
            }
            Action::CloseLocation => {
                self.theme_view = ThemeView::Main;
                self.invalidate();
            }
            Action::PickCity(index) => self.pick_city(index),
            Action::ShiftLocation(delta) => self.shift_location(delta),
            Action::ToggleSystemApps => {
                self.system_apps_expanded = !self.system_apps_expanded;
                if self.visible {
                    self.metrics.sample_now();
                    self.resize_panel();
                }
                self.invalidate();
            }
            Action::SetProcessMetric(metric) => {
                self.system_metric = metric;
                self.focus_metrics();
                self.metrics.sample_now();
                self.invalidate();
            }
            Action::EmptyBin => {
                if win32::empty_recycle_bin() {
                    self.toast("Recycle bin emptied");
                } else {
                    self.toast("Recycle bin is already empty");
                }
            }
            Action::Lock => {
                self.hide_panel();
                let _ = win32::lock_workstation();
            }
            Action::Copy(index) => {
                if let Some(text) = self.clipboard.items.get(index).cloned() {
                    if win32::clipboard_write_text(self.msg_hwnd, &text) {
                        self.toast("Copied to clipboard");
                    } else {
                        self.toast("Could not open the clipboard");
                    }
                }
            }
            Action::ClearClipboard => {
                self.clipboard.clear();
                self.toast("Clipboard history cleared");
            }
            Action::CleanLink => match win32::clipboard_read_text(self.msg_hwnd) {
                None => self.toast("Clipboard is empty"),
                Some(text) => match win32::clean_url(&text) {
                    None => self.toast("Clipboard does not contain a link"),
                    Some(clean) if clean == text => self.toast("Link is already clean"),
                    Some(clean) => {
                        if win32::clipboard_write_text(self.msg_hwnd, &clean) {
                            self.toast("Tracking parameters removed");
                        } else {
                            self.toast("Could not open the clipboard");
                        }
                    }
                },
            },
            Action::DiskHealth(_) => {}
            Action::SettingsFolder => {
                let dir = win32::app_data_dir();
                let _ = std::fs::create_dir_all(&dir);
                win32::open_path(&dir);
            }
            Action::ToggleAutostart => {
                let enabled = !win32::autostart_enabled();
                if win32::set_autostart(enabled) {
                    self.toast(if enabled {
                        "Will start with Windows"
                    } else {
                        "Removed from startup"
                    });
                } else {
                    self.toast("Could not update startup");
                }
            }
            // SAFETY: Win32 call on the live panel window owned by App.
            Action::Quit => unsafe {
                PostQuitMessage(0);
            },
        }
    }

    // -- painting -----------------------------------------------------------

    pub fn paint(&mut self, hwnd: HWND) {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::Graphics::Gdi::*;

        // SAFETY: Win32 call on the live panel window owned by App.
        unsafe {
            let mut paint = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut paint);
            let mut rect = RECT::default();
            let _ = GetClientRect(hwnd, &mut rect);
            let (width, height) = (rect.right, rect.bottom);

            let recreated = self
                .paint
                .as_ref()
                .is_none_or(|buffer| buffer.width != width || buffer.height != height);
            if recreated {
                self.paint = PaintBuffer::new(hdc, width, height);
            }

            let Some(buffer) = self.paint.as_ref() else {
                let _ = EndPaint(hwnd, &paint);
                return;
            };
            let (memory, bits) = (buffer.dc, buffer.bits);

            let full = RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            };
            let update = paint.rcPaint;
            let valid_update = update.right > update.left && update.bottom > update.top;
            let force_full = recreated
                || !valid_update
                || update == full
                || self
                    .presenter
                    .as_ref()
                    .is_some_and(|presenter| presenter.needs_full());
            let partial = valid_update && !force_full;

            if partial {
                IntersectClipRect(memory, update.left, update.top, update.right, update.bottom);
            }
            self.hits = ui::render(self, Some(memory), width, height);
            if partial {
                SelectClipRgn(memory, None);
            }

            if !bits.is_null() {
                let count = (width * height) as usize;
                if let Some(presenter) = self.presenter.as_mut() {
                    // The presenter treats the bitmap as opaque and applies the
                    // glass opacity at the composition-visual level, so the
                    // per-pixel alpha that GDI leaves at zero does not matter.
                    presenter.present(
                        std::slice::from_raw_parts(bits, count * 4),
                        width,
                        height,
                        partial.then_some(update),
                    );
                } else {
                    let _ = BitBlt(hdc, 0, 0, width, height, Some(memory), 0, 0, SRCCOPY);
                }
            }

            let _ = EndPaint(hwnd, &paint);
        }
    }

    pub fn on_mouse_move(&mut self, x: i32, y: i32) {
        self.cursor = (x, y);
        let hover = self.hit_at(x, y);
        if hover != self.hover {
            self.invalidate_hover(self.hover, hover);
            self.hover = hover;
        }
    }

    pub fn on_mouse_leave(&mut self) {
        if let Some(old) = self.hover.take() {
            self.invalidate_hover(Some(old), None);
        }
    }

    /// Repaint only the old and new hover targets. The disk health tooltip can
    /// be drawn anywhere near the cursor, so that case stays a full repaint.
    fn invalidate_hover(&self, old: Option<Action>, new: Option<Action>) {
        if matches!(old, Some(Action::DiskHealth(_))) || matches!(new, Some(Action::DiskHealth(_)))
        {
            self.invalidate();
            return;
        }

        use windows::Win32::Foundation::RECT;
        let rect = match (self.action_rect(old), self.action_rect(new)) {
            (Some(a), Some(b)) => RECT {
                left: a.left.min(b.left),
                top: a.top.min(b.top),
                right: a.right.max(b.right),
                bottom: a.bottom.max(b.bottom),
            },
            (Some(rect), None) | (None, Some(rect)) => rect,
            (None, None) => {
                self.invalidate();
                return;
            }
        };
        // SAFETY: Win32 call on the live panel window owned by App.
        unsafe {
            let _ = InvalidateRect(Some(self.panel_hwnd), Some(&rect), false);
        }
    }

    fn action_rect(&self, action: Option<Action>) -> Option<RECT> {
        let action = action?;
        self.hits
            .iter()
            .find(|hit| hit.action == action)
            .map(|hit| hit.rect)
    }

    pub fn on_click(&mut self, x: i32, y: i32) {
        if let Some(action) = self.hit_at(x, y) {
            self.execute(action);
        }
    }

    pub fn hit_at(&self, x: i32, y: i32) -> Option<Action> {
        self.hits
            .iter()
            .find(|hit| {
                x >= hit.rect.left && x < hit.rect.right && y >= hit.rect.top && y < hit.rect.bottom
            })
            .map(|hit| hit.action)
    }

    pub fn on_dpi_changed(&mut self) {
        self.dpi = win32::dpi_for(self.panel_hwnd);
        self.fonts = ui::Fonts::new(self.dpi);
        ui::clear_aa_cache();
        // The next open recomputes the size for the new monitor.
        self.hide_panel();
    }

    /// Follow a change made in Windows Settings: accent colour and light/dark.
    pub fn reload_system_theme(&mut self) {
        self.accent = win32::system_accent();
        self.taskbar_edge = win32::taskbar_edge();
        ui::clear_aa_cache();
        let dark = win32::system_is_dark();
        if dark != self.settings.dark {
            self.settings.dark = dark;
            self.settings.save();
        }
        self.invalidate();
    }
}

/// Auto mode is dark outside the sunrise-to-sunset window.
fn auto_dark_at(now: f64, sunrise: f64, sunset: f64) -> bool {
    now < sunrise || now >= sunset
}

/// The next change before midnight. `None` means the next one is tomorrow's
/// sunrise, which the caller has to compute.
fn next_switch_at(now: f64, sunrise: f64, sunset: f64) -> Option<(bool, f64)> {
    if now < sunrise {
        Some((false, sunrise))
    } else if now < sunset {
        Some((true, sunset))
    } else {
        None
    }
}

pub(crate) fn disk_health_tip(disk: &metrics::DiskInfo) -> String {
    match disk.health {
        Some(crate::storage::Health::Wear(used)) => {
            let health = 100u8.saturating_sub(used.min(100));
            format!(
                "Health {health}% = 100 - {used}% endurance used. This is the NVMe drive's wear estimate, not a failure prediction."
            )
        }
        Some(crate::storage::Health::Ok) => {
            "Healthy means Windows has not flagged this drive for predicted failure. SATA wear percentage is not reported here.".to_string()
        }
        Some(crate::storage::Health::Failing) => {
            "The drive has reported a failure warning. Back up now and plan a replacement.".to_string()
        }
        None => "This drive did not report health data.".to_string(),
    }
}

pub fn format_duration(d: Duration) -> String {
    let secs = d.as_secs();
    if secs >= 3600 {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // -- keep awake ---------------------------------------------------------

    #[test]
    fn keep_awake_modes_have_stable_labels_and_durations() {
        assert_eq!(KeepAwakeMode::ALL.len(), 5);
        assert_eq!(KeepAwakeMode::Off.chip(), "Off");
        assert_eq!(KeepAwakeMode::M30.chip(), "30m");
        assert_eq!(KeepAwakeMode::H1.chip(), "1h");
        assert_eq!(KeepAwakeMode::H2.chip(), "2h");
        assert_eq!(KeepAwakeMode::Forever.chip(), "\u{221e}");

        assert_eq!(KeepAwakeMode::Off.duration(), None);
        assert_eq!(
            KeepAwakeMode::M30.duration(),
            Some(Duration::from_secs(30 * 60))
        );
        assert_eq!(
            KeepAwakeMode::H1.duration(),
            Some(Duration::from_secs(60 * 60))
        );
        assert_eq!(
            KeepAwakeMode::H2.duration(),
            Some(Duration::from_secs(2 * 60 * 60))
        );
        assert_eq!(KeepAwakeMode::Forever.duration(), None);

        assert!(!KeepAwakeMode::Off.is_on());
        assert!(KeepAwakeMode::M30.is_on());
        assert!(KeepAwakeMode::Forever.is_on());
    }

    #[test]
    fn countdown_formatting() {
        assert_eq!(format_duration(Duration::ZERO), "0:00");
        assert_eq!(format_duration(Duration::from_secs(5)), "0:05");
        assert_eq!(format_duration(Duration::from_secs(65)), "1:05");
        assert_eq!(format_duration(Duration::from_secs(3599)), "59:59");
        assert_eq!(format_duration(Duration::from_secs(3600)), "1h 00m");
        assert_eq!(format_duration(Duration::from_secs(3661)), "1h 01m");
        assert_eq!(format_duration(Duration::from_secs(7325)), "2h 02m");
    }

    // -- tabs ---------------------------------------------------------------

    #[test]
    fn tab_labels_are_stable() {
        let labels: Vec<&str> = Tab::ALL.iter().map(|tab| tab.label()).collect();
        assert_eq!(
            labels,
            [
                "Sleep", "System", "Network", "Disks", "Power", "Theme", "Tools"
            ]
        );
        for tab in Tab::ALL {
            assert_eq!(tab.icon().chars().count(), 1, "{:?}", tab.label());
        }
    }

    // -- theme scheduling ---------------------------------------------------

    #[test]
    fn auto_mode_is_dark_outside_daylight() {
        let sunrise = 6.0 * 60.0;
        let sunset = 18.0 * 60.0;
        assert!(auto_dark_at(0.0, sunrise, sunset));
        assert!(auto_dark_at(sunrise - 0.1, sunrise, sunset));
        assert!(!auto_dark_at(sunrise, sunrise, sunset));
        assert!(!auto_dark_at(12.0 * 60.0, sunrise, sunset));
        assert!(!auto_dark_at(sunset - 0.1, sunrise, sunset));
        assert!(auto_dark_at(sunset, sunrise, sunset));
        assert!(auto_dark_at(23.0 * 60.0, sunrise, sunset));
    }

    #[test]
    fn next_switch_points_at_sunrise_then_sunset() {
        let sunrise = 6.0 * 60.0;
        let sunset = 18.0 * 60.0;
        assert_eq!(next_switch_at(0.0, sunrise, sunset), Some((false, sunrise)));
        assert_eq!(
            next_switch_at(sunrise, sunrise, sunset),
            Some((true, sunset))
        );
        assert_eq!(
            next_switch_at(12.0 * 60.0, sunrise, sunset),
            Some((true, sunset))
        );
        // After sunset the next change is tomorrow's sunrise.
        assert_eq!(next_switch_at(sunset, sunrise, sunset), None);
        assert_eq!(next_switch_at(23.0 * 60.0, sunrise, sunset), None);
    }

    #[test]
    fn theme_settings_default_to_auto() {
        assert_eq!(ThemeMode::Auto.label(), "Auto");
        assert_eq!(ThemeMode::Light.label(), "Light");
        assert_eq!(ThemeMode::Dark.label(), "Dark");
        let theme = ThemeSettings::default();
        assert_eq!(theme.mode, ThemeMode::Auto);
        assert!(!theme.location_set());
        assert!(theme.light_theme.is_none());
        assert!(theme.dark_theme.is_none());
    }

    #[test]
    fn theme_mode_serialises_as_a_name() {
        for mode in [ThemeMode::Auto, ThemeMode::Light, ThemeMode::Dark] {
            let json = serde_json::to_string(&mode).unwrap();
            assert_eq!(json, format!("\"{}\"", mode.label()));
            assert_eq!(serde_json::from_str::<ThemeMode>(&json).unwrap(), mode);
        }
    }

    #[test]
    fn theme_location_requires_both_coordinates() {
        let mut theme = ThemeSettings {
            latitude: Some(31.95),
            ..Default::default()
        };
        assert!(!theme.location_set());
        theme.longitude = Some(35.91);
        assert!(theme.location_set());
    }

    // -- settings -----------------------------------------------------------

    #[test]
    fn missing_settings_fields_get_defaults() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert!(settings.dark);
        assert!(settings.clipboard_enabled);
        assert_eq!(settings.clipboard_limit, 40);
        assert_eq!(settings.theme.mode, ThemeMode::Auto);
        assert!(!settings.lid_awake);
        assert!(!settings.lid_applied);
        assert!(settings.lid_previous.is_none());
    }

    #[test]
    fn settings_round_trip() {
        let settings = Settings {
            dark: false,
            clipboard_enabled: false,
            clipboard_limit: 12,
            theme: ThemeSettings {
                mode: ThemeMode::Dark,
                light_theme: Some(r"C:\themes\light.theme".into()),
                dark_theme: Some(r"C:\themes\dark.theme".into()),
                city: "Amman".into(),
                latitude: Some(31.9539),
                longitude: Some(35.9106),
                shift_minutes: -30,
            },
            lid_awake: true,
            lid_applied: true,
            lid_previous: Some(LidPrevious { ac: 2, dc: 1 }),
        };
        let json = serde_json::to_string_pretty(&settings).unwrap();
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.dark, settings.dark);
        assert_eq!(back.clipboard_enabled, settings.clipboard_enabled);
        assert_eq!(back.clipboard_limit, settings.clipboard_limit);
        assert_eq!(back.theme.mode, settings.theme.mode);
        assert_eq!(back.theme.light_theme, settings.theme.light_theme);
        assert_eq!(back.theme.dark_theme, settings.theme.dark_theme);
        assert_eq!(back.theme.city, settings.theme.city);
        assert_eq!(back.theme.latitude, settings.theme.latitude);
        assert_eq!(back.theme.longitude, settings.theme.longitude);
        assert_eq!(back.theme.shift_minutes, settings.theme.shift_minutes);
        assert_eq!(back.lid_awake, settings.lid_awake);
        assert_eq!(back.lid_applied, settings.lid_applied);
        let previous = back.lid_previous.unwrap();
        assert_eq!((previous.ac, previous.dc), (2, 1));
    }

    #[test]
    fn unknown_settings_fields_are_ignored() {
        let json = r#"{"dark":false,"future_option":{"nested":true}}"#;
        let settings: Settings = serde_json::from_str(json).unwrap();
        assert!(!settings.dark);
        assert!(settings.clipboard_enabled);
    }

    // -- clipboard ----------------------------------------------------------

    #[test]
    fn clipboard_ignores_blank_and_repeated_entries() {
        let mut store = ClipboardStore { items: Vec::new() };
        assert!(!store.insert("   ", 40));
        assert!(!store.insert("", 40));
        assert!(store.insert("hello", 40));
        assert!(!store.insert("hello", 40));
        assert_eq!(store.items, ["hello"]);
    }

    #[test]
    fn clipboard_trims_trailing_whitespace() {
        let mut store = ClipboardStore { items: Vec::new() };
        assert!(store.insert("hello  \n\t", 40));
        assert_eq!(store.items, ["hello"]);
    }

    #[test]
    fn clipboard_moves_repeats_to_the_top() {
        let mut store = ClipboardStore { items: Vec::new() };
        store.insert("one", 40);
        store.insert("two", 40);
        assert!(store.insert("one", 40));
        assert_eq!(store.items, ["one", "two"]);
    }

    #[test]
    fn clipboard_respects_the_limit() {
        let mut store = ClipboardStore { items: Vec::new() };
        for text in ["a", "b", "c"] {
            store.insert(text, 2);
        }
        assert_eq!(store.items, ["c", "b"]);

        // A zero limit still keeps the most recent entry.
        let mut store = ClipboardStore { items: Vec::new() };
        store.insert("only", 0);
        assert_eq!(store.items, ["only"]);
    }

    #[test]
    fn clipboard_truncation_keeps_utf8_boundaries() {
        let mut store = ClipboardStore { items: Vec::new() };
        let long = "é".repeat(15_000); // 30,000 bytes for 15,000 characters
        assert!(store.insert(&long, 40));
        let saved = &store.items[0];
        assert!(saved.len() <= 20_000);
        assert!(saved.chars().all(|ch| ch == 'é'));
        assert_eq!(saved.chars().count(), 10_000);
    }

    #[test]
    fn disk_health_tooltip_explains_nvme_wear() {
        let tip = disk_health_tip(&metrics::DiskInfo {
            health: Some(crate::storage::Health::Wear(8)),
            ..Default::default()
        });
        assert!(tip.contains("Health 92%"));
        assert!(tip.contains("8% endurance"));
        assert!(tip.contains("not a failure prediction"));
    }

    #[test]
    fn disk_health_tooltip_explains_sata_healthy() {
        let tip = disk_health_tip(&metrics::DiskInfo {
            health: Some(crate::storage::Health::Ok),
            ..Default::default()
        });
        assert!(tip.contains("Healthy"));
        assert!(tip.contains("SATA wear percentage is not reported"));
    }

    #[test]
    fn disk_health_tooltip_explains_failure_and_missing_data() {
        let failing = disk_health_tip(&metrics::DiskInfo {
            health: Some(crate::storage::Health::Failing),
            ..Default::default()
        });
        assert!(failing.contains("Back up now"));

        let missing = disk_health_tip(&metrics::DiskInfo::default());
        assert!(missing.contains("did not report"));
    }
}
