// SPDX-License-Identifier: GPL-3.0-or-later
// Panel rendering: a Windows-style dashboard with a tab rail on the taskbar
// side. One pass builds both the pixels and the hit-test list.

#![allow(clippy::too_many_arguments)] // rendering helpers take explicit geometry

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::time::Instant;

use windows::Win32::Foundation::{COLORREF, POINT, RECT, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::{DI_NORMAL, DrawIconEx, HICON};
use windows::core::w;

use crate::app::{
    Action, App, ProcessMetric, Tab, ThemeMode, ThemeView, disk_health_tip, format_duration,
};
use crate::metrics::{self, HISTORY};
use crate::solar;
use crate::storage::{DiskKind, Health};
use crate::win32::{Rgb, rgb};

pub const HEADER_H: i32 = 64;
pub const TABBAR_H: i32 = 54;
const PAD: i32 = 16;

const SLEEP_H: i32 = 306;
const SYSTEM_H: i32 = 518;
const NETWORK_H: i32 = 372;
const POWER_H: i32 = 326;
const THEME_H: i32 = 414;
const TOOLS_H: i32 = 336;

#[derive(Clone, Copy)]
pub struct Hit {
    pub rect: RECT,
    pub action: Action,
}

pub struct Fonts {
    pub title: HFONT,
    pub big: HFONT,
    pub semibold: HFONT,
    pub body: HFONT,
    pub small: HFONT,
    pub tiny: HFONT,
    pub tooltip: HFONT,
    pub icon: HFONT,
    pub icon_small: HFONT,
}

impl Fonts {
    pub fn new(dpi: u32) -> Self {
        let scale = dpi as f32 / 96.0;
        Self {
            title: ui_font(16.0 * scale, 600),
            big: ui_font(22.0 * scale, 600),
            semibold: ui_font(13.0 * scale, 600),
            body: ui_font(12.0 * scale, 400),
            small: ui_font(11.0 * scale, 400),
            tiny: ui_font(10.0 * scale, 400),
            tooltip: ui_font(10.5 * scale, 400),
            icon: icon_font(17.0 * scale),
            icon_small: icon_font(14.0 * scale),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        // SAFETY: GDI call on the memory DC owned by the paint surface.
        unsafe {
            for font in [
                self.title,
                self.big,
                self.semibold,
                self.body,
                self.small,
                self.tiny,
                self.tooltip,
                self.icon,
                self.icon_small,
            ] {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
        }
    }
}

fn ui_font(px: f32, weight: i32) -> HFONT {
    // SAFETY: GDI call on the memory DC owned by the paint surface.
    unsafe {
        CreateFontW(
            -(px.round() as i32),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            FONT_OUTPUT_PRECISION(0),
            FONT_CLIP_PRECISION(0),
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI Variable Text"),
        )
    }
}

fn icon_font(px: f32) -> HFONT {
    // SAFETY: GDI call on the memory DC owned by the paint surface.
    unsafe {
        CreateFontW(
            -(px.round() as i32),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            FONT_OUTPUT_PRECISION(0),
            FONT_CLIP_PRECISION(0),
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe MDL2 Assets"),
        )
    }
}

pub fn width(app: &App) -> i32 {
    (420.0 * app.scale()).round() as i32
}

pub fn content_height(app: &App) -> i32 {
    match app.tab {
        Tab::Sleep => SLEEP_H + if app.lid_present { 52 } else { 0 },
        Tab::System => SYSTEM_H + if app.system_apps_expanded { 66 } else { 0 },
        Tab::Network => NETWORK_H,
        Tab::Disks => {
            let count = app.metrics.disks.len().clamp(1, 3) as i32;
            210 + count * 100 + (count - 1) * 8
        }
        Tab::Power => POWER_H,
        Tab::Theme => THEME_H,
        Tab::Tools => TOOLS_H,
    }
}

pub fn panel_height(app: &App) -> i32 {
    let scale = app.scale();
    let s = |value: i32| (value as f32 * scale).round() as i32;
    s(HEADER_H) + s(TABBAR_H) + s(content_height(app))
}

// ---------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------

struct Palette {
    bg: COLORREF,
    card: COLORREF,
    card_hover: COLORREF,
    chip: COLORREF,
    chip_hover: COLORREF,
    track: COLORREF,
    text: COLORREF,
    muted: COLORREF,
    accent: COLORREF,
    accent_ink: COLORREF,
    accent_text: COLORREF,
    accent_soft: COLORREF,
    green: COLORREF,
    border: COLORREF,
    danger: COLORREF,
    danger_soft: COLORREF,
}

fn palette(dark: bool, base_accent: Rgb) -> Palette {
    let accent_rgb = adjusted_accent(base_accent, dark);
    let accent = color(accent_rgb);
    let ink = color(accent_ink(base_accent, dark));
    let accent_text = color(text_on(accent_rgb));

    if dark {
        let bg = (23, 21, 28);
        Palette {
            bg: rgb(23, 21, 28),
            card: rgb(33, 31, 40),
            card_hover: rgb(45, 42, 54),
            chip: rgb(39, 36, 47),
            chip_hover: rgb(50, 46, 60),
            track: rgb(49, 46, 58),
            text: rgb(244, 243, 247),
            muted: rgb(165, 162, 176),
            accent,
            accent_ink: ink,
            accent_text,
            accent_soft: color(blend(accent_rgb, bg, 0.82)),
            green: rgb(74, 222, 128),
            border: rgb(44, 41, 53),
            danger: rgb(255, 107, 107),
            danger_soft: rgb(74, 28, 37),
        }
    } else {
        let bg = (247, 246, 252);
        Palette {
            bg: rgb(247, 246, 252),
            card: rgb(255, 255, 255),
            card_hover: rgb(240, 238, 247),
            chip: rgb(255, 255, 255),
            chip_hover: rgb(232, 230, 242),
            track: rgb(228, 226, 238),
            text: rgb(21, 20, 28),
            muted: rgb(77, 75, 89),
            accent,
            accent_ink: ink,
            accent_text,
            accent_soft: color(blend(accent_rgb, bg, 0.86)),
            green: rgb(21, 128, 61),
            border: rgb(225, 222, 232),
            danger: rgb(211, 58, 58),
            danger_soft: rgb(255, 228, 230),
        }
    }
}

fn color(value: Rgb) -> COLORREF {
    rgb(value.0, value.1, value.2)
}

fn adjusted_accent(base: Rgb, dark: bool) -> Rgb {
    let (hue, saturation, lightness) = rgb_to_hsl(base);
    let lightness = if dark {
        lightness.max(0.53)
    } else {
        lightness.min(0.44)
    };
    hsl_to_rgb(hue, saturation, lightness)
}

fn accent_ink(base: Rgb, dark: bool) -> Rgb {
    let (hue, saturation, mut lightness) = rgb_to_hsl(base);
    let background = if dark { (15, 16, 19) } else { (245, 246, 248) };
    let step = if dark { 0.01 } else { -0.01 };
    for _ in 0..101 {
        let candidate = hsl_to_rgb(hue, saturation, lightness);
        if contrast(candidate, background) >= 5.0 {
            return candidate;
        }
        lightness += step;
        if !(0.0..=1.0).contains(&lightness) {
            return hsl_to_rgb(hue, saturation, lightness.clamp(0.0, 1.0));
        }
    }
    hsl_to_rgb(hue, saturation, lightness.clamp(0.0, 1.0))
}

fn text_on(background: Rgb) -> Rgb {
    let white = (255, 255, 255);
    let black = (15, 16, 19);
    if contrast(white, background) >= contrast(black, background) {
        white
    } else {
        black
    }
}

fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (lighter, darker) = if luminance(a) > luminance(b) {
        (luminance(a), luminance(b))
    } else {
        (luminance(b), luminance(a))
    };
    (lighter + 0.05) / (darker + 0.05)
}

fn luminance(rgb: Rgb) -> f32 {
    fn channel(value: u8) -> f32 {
        let value = value as f32 / 255.0;
        if value <= 0.03928 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(rgb.0) + 0.7152 * channel(rgb.1) + 0.0722 * channel(rgb.2)
}

fn blend(foreground: Rgb, background: Rgb, weight: f32) -> Rgb {
    let mix = |a: u8, b: u8| ((a as f32 * (1.0 - weight)) + (b as f32 * weight)).round() as u8;
    (
        mix(foreground.0, background.0),
        mix(foreground.1, background.1),
        mix(foreground.2, background.2),
    )
}

fn rgb_to_hsl(rgb: Rgb) -> (f32, f32, f32) {
    let r = rgb.0 as f32 / 255.0;
    let g = rgb.1 as f32 / 255.0;
    let b = rgb.2 as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let lightness = (max + min) / 2.0;
    let delta = max - min;
    if delta < f32::EPSILON {
        return (0.0, 0.0, lightness);
    }
    let saturation = if lightness > 0.5 {
        delta / (2.0 - max - min)
    } else {
        delta / (max + min)
    };
    let hue = if max == r {
        ((g - b) / delta + if g < b { 6.0 } else { 0.0 }) / 6.0
    } else if max == g {
        ((b - r) / delta + 2.0) / 6.0
    } else {
        ((r - g) / delta + 4.0) / 6.0
    };
    (hue, saturation, lightness)
}

fn hsl_to_rgb(hue: f32, saturation: f32, lightness: f32) -> Rgb {
    if saturation <= f32::EPSILON {
        let value = (lightness * 255.0).round().clamp(0.0, 255.0) as u8;
        return (value, value, value);
    }
    let q = if lightness < 0.5 {
        lightness * (1.0 + saturation)
    } else {
        lightness + saturation - lightness * saturation
    };
    let p = 2.0 * lightness - q;
    let component = |mut t: f32| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        let value = if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        };
        (value * 255.0).round().clamp(0.0, 255.0) as u8
    };
    (
        component(hue + 1.0 / 3.0),
        component(hue),
        component(hue - 1.0 / 3.0),
    )
}

// ---------------------------------------------------------------------------
// Canvas
// ---------------------------------------------------------------------------

fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

struct Canvas {
    hdc: Option<HDC>,
    hover: Option<Action>,
    hits: Vec<Hit>,
}

// ---------------------------------------------------------------------------
// Anti-aliased rounded rectangles
//
// GDI's RoundRect is aliased and takes the corner *diameter*, which made every
// pill look half as round and visibly stair-stepped. Surfaces are rendered once
// into a 32bpp premultiplied DIB per (size, radius, colour) and blitted with
// AlphaBlend afterwards.
// ---------------------------------------------------------------------------

struct AaEntry {
    dc: HDC,
    bitmap: HBITMAP,
}

impl Drop for AaEntry {
    fn drop(&mut self) {
        // SAFETY: GDI call on the memory DC owned by the paint surface.
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
        }
    }
}

struct AaCache {
    entries: HashMap<(i32, i32, i32, u32), AaEntry>,
    bytes: usize,
}

impl AaCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            bytes: 0,
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    fn blit(&mut self, dst: HDC, rc: RECT, radius: i32, color: COLORREF) -> bool {
        let width = rc.right - rc.left;
        let height = rc.bottom - rc.top;
        if width <= 0 || height <= 0 {
            return true;
        }
        let radius = radius.clamp(0, width.min(height) / 2);
        let key = (width, height, radius, color.0);
        if !self.entries.contains_key(&key) {
            let size = width as usize * height as usize * 4;
            if self.bytes + size > 3 * 1024 * 1024 {
                self.clear();
            }
            match create_aa_rect(dst, width, height, radius, color) {
                Some(entry) => {
                    self.bytes += size;
                    self.entries.insert(key, entry);
                }
                None => return false,
            }
        }
        let entry = &self.entries[&key];
        // SAFETY: GDI call on the memory DC owned by the paint surface.
        unsafe {
            AlphaBlend(
                dst,
                rc.left,
                rc.top,
                width,
                height,
                entry.dc,
                0,
                0,
                width,
                height,
                BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                },
            )
            .as_bool()
        }
    }
}

thread_local! {
    static AA_CACHE: RefCell<AaCache> = RefCell::new(AaCache::new());
}

pub fn clear_aa_cache() {
    AA_CACHE.with(|cache| cache.borrow_mut().clear());
}

fn create_aa_rect(
    reference: HDC,
    width: i32,
    height: i32,
    radius: i32,
    color: COLORREF,
) -> Option<AaEntry> {
    // SAFETY: GDI call on the memory DC owned by the paint surface.
    unsafe {
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height; // top-down
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB.0;

        let mut bits: *mut c_void = null_mut();
        let bitmap =
            CreateDIBSection(Some(reference), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            return None;
        }
        let dc = CreateCompatibleDC(Some(reference));
        if dc.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            return None;
        }
        // Keep the bitmap selected: AlphaBlend reads from the DC's current bitmap.
        SelectObject(dc, HGDIOBJ(bitmap.0));

        let red = color.0 & 0xFF;
        let green = (color.0 >> 8) & 0xFF;
        let blue = (color.0 >> 16) & 0xFF;
        let (wf, hf, rf) = (width as f32, height as f32, radius as f32);

        let pixels =
            std::slice::from_raw_parts_mut(bits as *mut u8, width as usize * height as usize * 4);
        for y in 0..height {
            for x in 0..width {
                let coverage = rounded_coverage(x as f32 + 0.5, y as f32 + 0.5, wf, hf, rf);
                let alpha = (coverage * 255.0).round() as u32;
                let index = (y as usize * width as usize + x as usize) * 4;
                // Premultiplied BGRA for AC_SRC_ALPHA.
                pixels[index] = (blue * alpha / 255) as u8;
                pixels[index + 1] = (green * alpha / 255) as u8;
                pixels[index + 2] = (red * alpha / 255) as u8;
                pixels[index + 3] = alpha as u8;
            }
        }

        Some(AaEntry { dc, bitmap })
    }
}

fn rounded_coverage(x: f32, y: f32, width: f32, height: f32, radius: f32) -> f32 {
    let cx = width * 0.5;
    let cy = height * 0.5;
    let qx = (x - cx).abs() - (cx - radius);
    let qy = (y - cy).abs() - (cy - radius);
    let outside = (qx.max(0.0) * qx.max(0.0) + qy.max(0.0) * qy.max(0.0)).sqrt();
    let distance = outside + qx.max(qy).min(0.0) - radius;
    (0.5 - distance).clamp(0.0, 1.0)
}

impl Canvas {
    fn new(hdc: Option<HDC>, hover: Option<Action>) -> Self {
        Self {
            hdc,
            hover,
            hits: Vec::new(),
        }
    }

    fn is_hovered(&self, action: Action) -> bool {
        self.hover == Some(action)
    }

    fn hit(&mut self, rc: RECT, action: Action) {
        self.hits.push(Hit { rect: rc, action });
    }

    fn fill(&mut self, rc: RECT, color: COLORREF) {
        let Some(hdc) = self.hdc else { return };
        // SAFETY: GDI call on the memory DC owned by the paint surface.
        unsafe {
            let brush = CreateSolidBrush(color);
            FillRect(hdc, &rc, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
        }
    }

    fn round(&mut self, rc: RECT, radius: i32, color: COLORREF) {
        let Some(hdc) = self.hdc else { return };
        if AA_CACHE.with(|cache| cache.borrow_mut().blit(hdc, rc, radius, color)) {
            return;
        }
        // Fallback for the rare case the DIB could not be created.
        // SAFETY: GDI call on the memory DC owned by the paint surface.
        unsafe {
            let brush = CreateSolidBrush(color);
            let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
            let old_pen = SelectObject(hdc, GetStockObject(NULL_PEN));
            let diameter = radius * 2;
            let _ = RoundRect(
                hdc, rc.left, rc.top, rc.right, rc.bottom, diameter, diameter,
            );
            SelectObject(hdc, old_pen);
            SelectObject(hdc, old_brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
        }
    }

    fn surface(&mut self, rc: RECT, radius: i32, fill: COLORREF, border: COLORREF) {
        self.round(rc, radius, border);
        if rc.width() > 2 && rc.height() > 2 {
            self.round(
                RECT {
                    left: rc.left + 1,
                    top: rc.top + 1,
                    right: rc.right - 1,
                    bottom: rc.bottom - 1,
                },
                (radius - 1).max(1),
                fill,
            );
        }
    }

    fn text(
        &mut self,
        rc: RECT,
        label: &str,
        font: HFONT,
        color: COLORREF,
        format: DRAW_TEXT_FORMAT,
    ) {
        let Some(hdc) = self.hdc else { return };
        if label.is_empty() {
            return;
        }
        // SAFETY: GDI call on the memory DC owned by the paint surface.
        unsafe {
            let old = SelectObject(hdc, HGDIOBJ(font.0));
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, color);
            let mut units: Vec<u16> = label.encode_utf16().collect();
            let mut bounds = rc;
            DrawTextW(hdc, &mut units, &mut bounds, format);
            SelectObject(hdc, old);
        }
    }

    fn centered(&mut self, rc: RECT, label: &str, font: HFONT, color: COLORREF) {
        self.text(
            rc,
            label,
            font,
            color,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    fn icon(&mut self, rc: RECT, hicon: HICON, size: i32) {
        let Some(hdc) = self.hdc else { return };
        // SAFETY: GDI call on the memory DC owned by the paint surface.
        unsafe {
            let _ = DrawIconEx(hdc, rc.left, rc.top, hicon, size, size, 0, None, DI_NORMAL);
        }
    }

    fn measure(&self, label: &str, font: HFONT) -> i32 {
        let Some(hdc) = self.hdc else {
            return label.chars().count() as i32 * 7;
        };
        // SAFETY: GDI call on the memory DC owned by the paint surface.
        unsafe {
            let old = SelectObject(hdc, HGDIOBJ(font.0));
            let units: Vec<u16> = label.encode_utf16().collect();
            let mut size = SIZE::default();
            let _ = GetTextExtentPoint32W(hdc, &units, &mut size);
            SelectObject(hdc, old);
            size.cx
        }
    }

    fn bar(&mut self, rc: RECT, fraction: f32, fill: COLORREF, track: COLORREF) {
        let radius = (rc.bottom - rc.top) / 2;
        self.round(rc, radius, track);
        let width = (rc.right - rc.left) as f32 * fraction.clamp(0.0, 1.0);
        if width >= 2.0 {
            let fill_rect = rect(
                rc.left,
                rc.top,
                (width.round() as i32).min(rc.right - rc.left),
                rc.bottom - rc.top,
            );
            self.round(fill_rect, radius, fill);
        }
    }

    fn spark(
        &mut self,
        rc: RECT,
        data: &std::collections::VecDeque<f32>,
        max: f32,
        color: COLORREF,
    ) {
        if data.len() < 2 || max <= 0.0 {
            return;
        }
        let Some(hdc) = self.hdc else { return };
        let step = rc.right - rc.left;
        let step = step as f32 / (HISTORY as f32 - 1.0);
        let points: Vec<POINT> = data
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let from_right = (data.len() - 1 - index) as f32 * step;
                let x = rc.right - from_right.round() as i32 - 1;
                let normalized = (*value / max).clamp(0.0, 1.0);
                let y = rc.bottom - (normalized * (rc.bottom - rc.top) as f32).round() as i32;
                POINT { x, y }
            })
            .collect();

        // SAFETY: GDI call on the memory DC owned by the paint surface.
        unsafe {
            let pen = CreatePen(PS_SOLID, 2, color);
            let old = SelectObject(hdc, HGDIOBJ(pen.0));
            let _ = MoveToEx(hdc, points[0].x, points[0].y, None);
            for point in &points[1..] {
                let _ = LineTo(hdc, point.x, point.y);
            }
            SelectObject(hdc, old);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
        if let Some(last) = points.last() {
            self.round(rect(last.x - 2, last.y - 2, 5, 5), 2, color);
        }
    }
}

// ---------------------------------------------------------------------------
// Render
// ---------------------------------------------------------------------------

pub fn render(app: &App, hdc: Option<HDC>, w: i32, h: i32) -> Vec<Hit> {
    let p = palette(app.settings.dark, app.accent);
    let k = app.scale();
    let s = |value: i32| (value as f32 * k).round() as i32;
    let mut c = Canvas::new(hdc, app.hover);

    c.fill(rect(0, 0, w, h), p.bg);

    let header = rect(0, 0, w, s(HEADER_H));
    draw_header(&mut c, app, &p, header, s);

    let tabs_top = app.taskbar_edge == crate::win32::TaskbarEdge::Top;
    let tabbar = if tabs_top {
        rect(0, s(HEADER_H), w, s(TABBAR_H))
    } else {
        rect(0, h - s(TABBAR_H), w, s(TABBAR_H))
    };
    let content = if tabs_top {
        rect(
            0,
            s(HEADER_H) + s(TABBAR_H),
            w,
            h - s(HEADER_H) - s(TABBAR_H),
        )
    } else {
        rect(0, s(HEADER_H), w, h - s(HEADER_H) - s(TABBAR_H))
    };

    draw_tabbar(&mut c, app, &p, tabbar, s);

    match app.tab {
        Tab::Sleep => tab_sleep(&mut c, app, &p, content, s),
        Tab::System => tab_system(&mut c, app, &p, content, s),
        Tab::Network => tab_network(&mut c, app, &p, content, s),
        Tab::Disks => tab_disks(&mut c, app, &p, content, s),
        Tab::Power => tab_power(&mut c, app, &p, content, s),
        Tab::Theme => tab_theme(&mut c, app, &p, content, s),
        Tab::Tools => tab_tools(&mut c, app, &p, content, s),
    }

    if app.tab == Tab::Disks
        && let Some(Action::DiskHealth(index)) = app.hover
        && let Some(disk) = app.metrics.disks.get(index)
    {
        draw_health_tooltip(&mut c, app, &p, disk, s, w, h);
    }

    c.hits
}

fn draw_health_tooltip(
    c: &mut Canvas,
    app: &App,
    p: &Palette,
    disk: &metrics::DiskInfo,
    s: impl Fn(i32) -> i32 + Copy,
    w: i32,
    h: i32,
) {
    let width = s(250).min(w - s(16));
    let height = s(70);
    let (cursor_x, cursor_y) = app.cursor;
    let x = if cursor_x + s(14) + width <= w - s(8) {
        cursor_x + s(14)
    } else {
        (cursor_x - width - s(12)).max(s(8))
    };
    let y = if cursor_y + s(18) + height > h {
        (cursor_y - height - s(8)).max(s(8))
    } else {
        cursor_y + s(18)
    };

    let card = rect(x, y, width, height);
    c.surface(card, s(10), p.card, p.accent_soft);
    c.text(
        rect(x + s(10), y + s(8), width - s(20), height - s(16)),
        &disk_health_tip(disk),
        app.fonts.tooltip,
        p.text,
        DT_LEFT | DT_TOP | DT_WORDBREAK | DT_NOPREFIX,
    );
}

// ---------------------------------------------------------------------------
// Chrome
// ---------------------------------------------------------------------------

fn draw_header(c: &mut Canvas, app: &App, p: &Palette, area: RECT, s: impl Fn(i32) -> i32 + Copy) {
    let pad = s(PAD);
    let mark = s(32);
    let tile_side = s(40);
    let tile_top = area.top + s(16);
    let title_top = area.top + s(15);
    let subtitle_top = area.top + s(36);
    let button_top = area.top + s(18);

    c.surface(
        rect(pad, tile_top, tile_side, tile_side),
        s(12),
        p.chip,
        p.border,
    );
    let logo_left = pad + (tile_side - mark) / 2;
    let logo_top = tile_top + (tile_side - mark) / 2;
    if !app.header_icon.0.is_null() {
        c.icon(rect(logo_left, logo_top, mark, mark), app.header_icon, mark);
    } else {
        c.round(rect(logo_left, logo_top, mark, mark), s(9), p.accent);
        c.centered(
            rect(logo_left, logo_top, mark, mark),
            "F",
            app.fonts.title,
            p.accent_text,
        );
    }

    let power = rect(area.right - pad - s(28), button_top, s(28), s(28));
    let gear = rect(power.left - s(4) - s(28), button_top, s(28), s(28));
    icon_button(c, app, gear, "\u{E713}", Action::SettingsFolder, p, s);
    icon_button(c, app, power, "\u{E7E8}", Action::Quit, p, s);

    let x = pad + tile_side + s(10);
    let text_w = (gear.left - s(8) - x).max(0);
    c.text(
        rect(x, title_top, text_w, s(20)),
        "Panel Seven",
        app.fonts.title,
        p.text,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let subtitle_owned;
    let (subtitle, subtitle_color) = match &app.toast {
        Some((message, _)) => (message.as_str(), p.accent_ink),
        None => {
            subtitle_owned = app.subtitle();
            (subtitle_owned.as_str(), p.muted)
        }
    };

    let dot = s(6);
    c.round(rect(x, subtitle_top + s(5), dot, dot), dot / 2, p.green);
    c.text(
        rect(x + dot + s(6), subtitle_top, text_w - dot - s(6), s(16)),
        subtitle,
        app.fonts.small,
        subtitle_color,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
}

fn icon_button(
    c: &mut Canvas,
    app: &App,
    rc: RECT,
    glyph: &str,
    action: Action,
    p: &Palette,
    s: impl Fn(i32) -> i32 + Copy,
) {
    let hovered = c.is_hovered(action);
    let quit = action == Action::Quit;
    if hovered {
        c.round(rc, s(7), if quit { p.danger_soft } else { p.card_hover });
    }
    c.centered(
        rc,
        glyph,
        app.fonts.icon_small,
        if hovered {
            if quit { p.danger } else { p.text }
        } else {
            p.muted
        },
    );
    c.hit(rc, action);
}

fn draw_tabbar(c: &mut Canvas, app: &App, p: &Palette, area: RECT, s: impl Fn(i32) -> i32 + Copy) {
    let tabs_top = app.taskbar_edge == crate::win32::TaskbarEdge::Top;
    let separator_y = if tabs_top { area.bottom - 1 } else { area.top };
    c.fill(rect(area.left, separator_y, area.width(), 1), p.border);

    let cell_w = area.width() / Tab::ALL.len() as i32;
    for (index, tab) in Tab::ALL.iter().enumerate() {
        let cell = rect(
            area.left + index as i32 * cell_w,
            area.top + s(4),
            cell_w,
            area.height() - s(8),
        );
        let action = Action::SelectTab(*tab);
        let active = app.tab == *tab;

        if active {
            c.round(cell, s(10), p.accent_soft);
        } else if c.is_hovered(action) {
            c.round(cell, s(10), p.card_hover);
        }

        let color = if active { p.accent_ink } else { p.muted };
        c.centered(
            rect(cell.left, cell.top + s(5), cell.width(), s(20)),
            tab.icon(),
            app.fonts.icon,
            color,
        );
        c.centered(
            rect(cell.left, cell.top + s(25), cell.width(), s(16)),
            tab.label(),
            app.fonts.tiny,
            color,
        );
        c.hit(cell, action);
    }
}

fn section(
    c: &mut Canvas,
    app: &App,
    p: &Palette,
    x: i32,
    y: i32,
    w: i32,
    label: &str,
    s: impl Fn(i32) -> i32 + Copy,
) {
    c.text(
        rect(x, y, w, s(18)),
        label,
        app.fonts.small,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}

fn button(
    c: &mut Canvas,
    app: &App,
    p: &Palette,
    rc: RECT,
    label: &str,
    glyph: &str,
    action: Action,
    s: impl Fn(i32) -> i32 + Copy,
) {
    let hovered = c.is_hovered(action);
    c.round(rc, s(9), if hovered { p.chip_hover } else { p.chip });

    let label_w = c.measure(label, app.fonts.semibold);
    let icon_w = s(20);
    let gap = s(6);
    let total = icon_w + gap + label_w;
    let start = rc.left + (rc.width() - total) / 2;
    let color = p.text;

    c.centered(
        rect(start, rc.top, icon_w, rc.height()),
        glyph,
        app.fonts.icon_small,
        p.accent_ink,
    );
    c.text(
        rect(start + icon_w + gap, rc.top, label_w + 2, rc.height()),
        label,
        app.fonts.semibold,
        color,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    c.hit(rc, action);
}

// ---------------------------------------------------------------------------
// Sleep
// ---------------------------------------------------------------------------

fn tab_sleep(c: &mut Canvas, app: &App, p: &Palette, area: RECT, s: impl Fn(i32) -> i32 + Copy) {
    let pad = s(PAD);
    let x = area.left + pad;
    let w = area.width() - pad * 2;
    let mut y = area.top + s(14);

    section(c, app, p, x, y, w, "KEEP AWAKE", s);
    y += s(18) + s(10);

    let card = rect(x, y, w, s(96));
    c.surface(card, s(14), p.card, p.border);

    let awake = app.awake();
    c.round(
        rect(x + s(14), y + s(18), s(8), s(8)),
        s(4),
        if awake { p.green } else { p.muted },
    );
    c.text(
        rect(x + s(30), y + s(8), w / 2, s(28)),
        if awake { "Awake" } else { "Inactive" },
        app.fonts.big,
        p.text,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let countdown = match app.mode {
        crate::app::KeepAwakeMode::Off => "\u{2014}".to_string(),
        crate::app::KeepAwakeMode::Forever => "\u{221e}".to_string(),
        _ => app
            .awake_deadline
            .map(|deadline| format_duration(deadline.saturating_duration_since(Instant::now())))
            .unwrap_or_default(),
    };
    c.text(
        rect(x + w - s(124), y + s(8), s(110), s(28)),
        &countdown,
        app.fonts.big,
        if awake { p.accent_ink } else { p.muted },
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let detail = match app.mode {
        crate::app::KeepAwakeMode::Off => "Your PC follows the normal sleep plan",
        crate::app::KeepAwakeMode::Forever => "Staying awake until you turn it off",
        _ => "Preventing sleep while the timer runs",
    };
    c.text(
        rect(x + s(30), y + s(40), w - s(58), s(18)),
        detail,
        app.fonts.small,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    if let Some(fraction) = app.awake_progress() {
        c.bar(
            rect(x + s(14), y + s(74), w - s(28), s(6)),
            fraction,
            p.green,
            p.track,
        );
    } else {
        let hint = match app.mode {
            crate::app::KeepAwakeMode::Off => "Choose a duration above to start a session",
            crate::app::KeepAwakeMode::Forever => "No timer \u{2014} stays awake until you stop it",
            _ => "",
        };
        if !hint.is_empty() {
            c.text(
                rect(x + s(30), y + s(68), w - s(58), s(18)),
                hint,
                app.fonts.tiny,
                p.muted,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
    }

    y += s(96) + s(14);

    let gap = s(6);
    let chip_w = (w - gap * 4) / 5;
    for (index, mode) in crate::app::KeepAwakeMode::ALL.iter().enumerate() {
        let chip = rect(x + index as i32 * (chip_w + gap), y, chip_w, s(36));
        let action = Action::Keep(*mode);
        let selected = app.mode == *mode;
        let background = if selected {
            p.accent
        } else if c.is_hovered(action) {
            p.chip_hover
        } else {
            p.chip
        };
        c.round(chip, s(8), background);
        c.centered(
            chip,
            mode.chip(),
            app.fonts.semibold,
            if selected { p.accent_text } else { p.text },
        );
        c.hit(chip, action);
    }
    y += s(36);

    if app.lid_present {
        y += s(12);
        let row = rect(x, y, w, s(44));
        c.surface(row, s(12), p.card, p.border);
        c.text(
            rect(row.left + s(12), row.top + s(5), w - s(70), s(18)),
            "Keep going with the lid closed",
            app.fonts.small,
            p.text,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        c.text(
            rect(row.left + s(12), row.top + s(23), w - s(70), s(14)),
            "Applies while Keep awake is on",
            app.fonts.tiny,
            p.muted,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        let on = app.settings.lid_awake;
        let track = rect(row.right - s(12) - s(36), row.top + s(12), s(36), s(20));
        c.round(track, s(10), if on { p.accent } else { p.track });
        let knob = rect(
            if on {
                track.right - s(18)
            } else {
                track.left + s(2)
            },
            track.top + s(2),
            s(16),
            s(16),
        );
        c.round(knob, s(8), if on { p.accent_text } else { p.muted });
        c.hit(row, Action::ToggleLid);
        y += s(44) + s(12);
    } else {
        y += s(16);
    }

    let gap = s(8);
    let button_w = (w - gap) / 2;
    button(
        c,
        app,
        p,
        rect(x, y, button_w, s(42)),
        "Sleep now",
        "\u{E708}",
        Action::Suspend,
        s,
    );
    button(
        c,
        app,
        p,
        rect(x + button_w + gap, y, button_w, s(42)),
        "Lock",
        "\u{E72E}",
        Action::Lock,
        s,
    );
    y += s(42) + s(14);

    c.text(
        rect(x, y, w, s(32)),
        "Keep awake stops the PC and display from sleeping. Timed modes end on their own.",
        app.fonts.small,
        p.muted,
        DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
    );
}

// ---------------------------------------------------------------------------
// System
// ---------------------------------------------------------------------------

fn stat_tile(
    c: &mut Canvas,
    app: &App,
    p: &Palette,
    rc: RECT,
    label: &str,
    value: &str,
    fraction: f32,
    color: COLORREF,
    s: impl Fn(i32) -> i32 + Copy,
) {
    c.surface(rc, s(14), p.card, p.border);
    c.text(
        rect(rc.left + s(14), rc.top + s(12), rc.width() - s(28), s(16)),
        label,
        app.fonts.tiny,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    c.text(
        rect(rc.left + s(14), rc.top + s(30), rc.width() - s(28), s(30)),
        value,
        app.fonts.big,
        p.text,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    c.bar(
        rect(rc.left + s(14), rc.bottom - s(18), rc.width() - s(28), s(6)),
        fraction,
        color,
        p.track,
    );
}

fn tab_system(c: &mut Canvas, app: &App, p: &Palette, area: RECT, s: impl Fn(i32) -> i32 + Copy) {
    let pad = s(PAD);
    let x = area.left + pad;
    let w = area.width() - pad * 2;
    let mut y = area.top + s(14);
    let m = &app.metrics;

    section(c, app, p, x, y, w, "SYSTEM PERFORMANCE", s);
    y += s(18) + s(10);

    let gap = s(8);
    let tile_w = (w - gap * 2) / 3;
    stat_tile(
        c,
        app,
        p,
        rect(x, y, tile_w, s(92)),
        "CPU",
        &format!("{:.0}%", m.cpu),
        m.cpu / 100.0,
        p.accent,
        s,
    );
    let gpu_value = m
        .gpu
        .map(|value| format!("{value:.0}%"))
        .unwrap_or_else(|| "\u{2014}".to_string());
    stat_tile(
        c,
        app,
        p,
        rect(x + tile_w + gap, y, tile_w, s(92)),
        "GPU",
        &gpu_value,
        m.gpu.unwrap_or(0.0) / 100.0,
        p.green,
        s,
    );
    let mem_fraction = m.mem_fraction();
    stat_tile(
        c,
        app,
        p,
        rect(x + (tile_w + gap) * 2, y, tile_w, s(92)),
        "MEMORY",
        &format!("{:.0}%", mem_fraction * 100.0),
        mem_fraction,
        p.accent_ink,
        s,
    );
    y += s(92) + s(12);

    let graph = rect(x, y, w, s(104));
    c.surface(graph, s(14), p.card, p.border);
    c.text(
        rect(graph.left + s(14), graph.top + s(9), s(120), s(16)),
        "Processor",
        app.fonts.small,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let legend = graph.right - s(116);
    c.round(rect(legend, graph.top + s(15), s(6), s(6)), s(3), p.accent);
    c.text(
        rect(legend + s(10), graph.top + s(7), s(32), s(16)),
        "CPU",
        app.fonts.tiny,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    if m.gpu.is_some() {
        c.round(
            rect(legend + s(52), graph.top + s(15), s(6), s(6)),
            s(3),
            p.green,
        );
        c.text(
            rect(legend + s(62), graph.top + s(7), s(32), s(16)),
            "GPU",
            app.fonts.tiny,
            p.muted,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
    let plot = rect(graph.left + s(14), graph.top + s(32), w - s(28), s(62));
    for step in 1..4 {
        let gy = plot.top + plot.height() * step / 4;
        c.fill(rect(plot.left, gy, plot.width(), 1), p.border);
    }
    c.spark(plot, &m.cpu_history, 100.0, p.accent);
    if m.gpu.is_some() {
        c.spark(plot, &m.gpu_history, 100.0, p.green);
    }
    y += s(104) + s(12);

    let card = rect(x, y, w, s(74));
    c.surface(card, s(14), p.card, p.border);
    c.text(
        rect(card.left + s(12), card.top + s(8), s(60), s(16)),
        "Memory",
        app.fonts.small,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let (pressure, pressure_color) = if mem_fraction >= 0.85 {
        ("High", p.danger)
    } else if mem_fraction >= 0.70 {
        ("Elevated", p.accent_ink)
    } else {
        ("Normal", p.green)
    };
    let pill = rect(card.left + s(70), card.top + s(7), s(58), s(18));
    c.round(pill, s(12), p.chip);
    c.centered(pill, pressure, app.fonts.tiny, pressure_color);
    c.text(
        rect(card.right - s(198), card.top + s(8), s(186), s(16)),
        &format!(
            "{} of {}",
            metrics::format_bytes(m.mem_used),
            metrics::format_bytes(m.mem_total)
        ),
        app.fonts.small,
        p.text,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    c.bar(
        rect(card.left + s(12), card.top + s(48), w - s(24), s(7)),
        mem_fraction,
        pressure_color,
        p.track,
    );
    y += s(74) + s(12);

    let expanded = app.system_apps_expanded;
    let card = rect(x, y, w, s(if expanded { 166 } else { 100 }));
    c.surface(card, s(14), p.card, p.border);
    c.text(
        rect(card.left + s(12), card.top + s(9), s(130), s(16)),
        "Top processes",
        app.fonts.small,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let chevron = rect(card.right - s(12) - s(22), card.top + s(7), s(22), s(20));
    let toggle = rect(chevron.left - s(6) - s(76), card.top + s(7), s(76), s(18));
    for (index, metric) in [ProcessMetric::Cpu, ProcessMetric::Ram].iter().enumerate() {
        let cell = rect(toggle.left + index as i32 * s(38), toggle.top, s(38), s(18));
        let action = Action::SetProcessMetric(*metric);
        let selected = app.system_metric == *metric;
        if selected {
            c.round(cell, s(5), p.accent_soft);
        } else if c.is_hovered(action) {
            c.round(cell, s(5), p.card_hover);
        }
        c.centered(
            cell,
            metric.label(),
            app.fonts.tiny,
            if selected { p.accent_ink } else { p.muted },
        );
        c.hit(cell, action);
    }

    let hovered = c.is_hovered(Action::ToggleSystemApps);
    if hovered {
        c.round(chevron, s(5), p.card_hover);
    }
    c.centered(
        chevron,
        if expanded { "\u{E70E}" } else { "\u{E70D}" },
        app.fonts.icon_small,
        if hovered { p.text } else { p.muted },
    );
    c.hit(chevron, Action::ToggleSystemApps);

    let rows = if expanded { 6 } else { 3 };
    let empty = match app.system_metric {
        ProcessMetric::Cpu => m.top_cpu.is_empty(),
        ProcessMetric::Ram => m.top_ram.is_empty(),
    };
    if empty {
        c.text(
            rect(card.left + s(12), card.top + s(36), w - s(24), s(18)),
            "Sampling\u{2026}",
            app.fonts.small,
            p.muted,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    } else {
        match app.system_metric {
            ProcessMetric::Cpu => {
                for (index, (name, percent)) in m.top_cpu.iter().take(rows).enumerate() {
                    let row = card.top + s(32) + index as i32 * s(22);
                    c.text(
                        rect(card.left + s(12), row, w - s(92), s(18)),
                        name,
                        app.fonts.small,
                        p.text,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                    );
                    c.text(
                        rect(card.right - s(72), row, s(60), s(18)),
                        &format!("{percent:.1}%"),
                        app.fonts.small,
                        p.accent_ink,
                        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }
            }
            ProcessMetric::Ram => {
                for (index, (name, bytes)) in m.top_ram.iter().take(rows).enumerate() {
                    let row = card.top + s(32) + index as i32 * s(22);
                    c.text(
                        rect(card.left + s(12), row, w - s(110), s(18)),
                        name,
                        app.fonts.small,
                        p.text,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                    );
                    c.text(
                        rect(card.right - s(90), row, s(78), s(18)),
                        &metrics::format_bytes(*bytes),
                        app.fonts.small,
                        p.accent_ink,
                        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }
            }
        }
    }
    y += card.bottom - card.top + s(12);

    let info = rect(x, y, w, s(44));
    c.surface(info, s(12), p.card, p.border);
    let half = w / 2;
    c.text(
        rect(info.left + s(12), info.top + s(5), half - s(18), s(14)),
        "Uptime",
        app.fonts.tiny,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    c.text(
        rect(info.left + s(12), info.top + s(20), half - s(18), s(20)),
        &metrics::format_uptime(m.uptime),
        app.fonts.semibold,
        p.text,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    c.text(
        rect(
            info.left + half + s(2),
            info.top + s(5),
            half - s(14),
            s(14),
        ),
        "Processes",
        app.fonts.tiny,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    c.text(
        rect(
            info.left + half + s(2),
            info.top + s(20),
            half - s(14),
            s(20),
        ),
        &m.processes.to_string(),
        app.fonts.semibold,
        p.text,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}

// ---------------------------------------------------------------------------
// Network
// ---------------------------------------------------------------------------

fn rate_tile(
    c: &mut Canvas,
    app: &App,
    p: &Palette,
    rc: RECT,
    label: &str,
    arrow: &str,
    value: String,
    color: COLORREF,
    s: impl Fn(i32) -> i32 + Copy,
) {
    c.surface(rc, s(14), p.card, p.border);
    c.text(
        rect(rc.left + s(14), rc.top + s(12), rc.width() - s(28), s(16)),
        label,
        app.fonts.tiny,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    c.text(
        rect(rc.left + s(14), rc.top + s(34), s(20), s(26)),
        arrow,
        app.fonts.big,
        color,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    c.text(
        rect(rc.left + s(36), rc.top + s(32), rc.width() - s(48), s(30)),
        &value,
        app.fonts.big,
        p.text,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
}

fn tab_network(c: &mut Canvas, app: &App, p: &Palette, area: RECT, s: impl Fn(i32) -> i32 + Copy) {
    let pad = s(PAD);
    let x = area.left + pad;
    let w = area.width() - pad * 2;
    let mut y = area.top + s(14);
    let m = &app.metrics;

    section(c, app, p, x, y, w, "NETWORK", s);
    y += s(18) + s(10);

    let gap = s(10);
    let tile_w = (w - gap) / 2;
    rate_tile(
        c,
        app,
        p,
        rect(x, y, tile_w, s(96)),
        "DOWNLOAD",
        "\u{2193}",
        metrics::format_rate(m.rx_rate),
        p.accent_ink,
        s,
    );
    rate_tile(
        c,
        app,
        p,
        rect(x + tile_w + gap, y, tile_w, s(96)),
        "UPLOAD",
        "\u{2191}",
        metrics::format_rate(m.tx_rate),
        p.green,
        s,
    );
    y += s(96) + s(12);

    let graph = rect(x, y, w, s(120));
    c.surface(graph, s(14), p.card, p.border);
    c.text(
        rect(graph.left + s(14), graph.top + s(10), w / 2, s(16)),
        "Throughput",
        app.fonts.small,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let window = format!("{} s", metrics::HISTORY_SECONDS);
    c.text(
        rect(graph.right - s(74), graph.top + s(10), s(60), s(16)),
        &window,
        app.fonts.tiny,
        p.muted,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let peak = m
        .rx_history
        .iter()
        .chain(m.tx_history.iter())
        .fold(0.0f32, |a, b| a.max(*b))
        .max(1024.0)
        * 1.2;
    let plot = rect(graph.left + s(14), graph.top + s(34), w - s(28), s(72));
    for step in 1..4 {
        let gy = plot.top + plot.height() * step / 4;
        c.fill(rect(plot.left, gy, plot.width(), 1), p.border);
    }
    c.spark(plot, &m.tx_history, peak, p.green);
    c.spark(plot, &m.rx_history, peak, p.accent);
    y += s(120) + s(12);

    let session = rect(x, y, w, s(34));
    c.surface(session, s(10), p.card, p.border);
    c.text(
        rect(session.left + s(12), session.top, s(100), session.height()),
        "This session",
        app.fonts.small,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    c.text(
        rect(
            session.left + s(100),
            session.top,
            w - s(114),
            session.height(),
        ),
        &format!(
            "\u{2193} {}   \u{2191} {}",
            metrics::format_bytes(m.rx_total),
            metrics::format_bytes(m.tx_total)
        ),
        app.fonts.small,
        p.text,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    y += s(34) + s(8);

    let adapter = rect(x, y, w, s(34));
    c.surface(adapter, s(10), p.card, p.border);
    let name = if m.net_name.is_empty() {
        "No active adapter".to_string()
    } else {
        m.net_name.clone()
    };
    let link = metrics::format_link_speed(m.net_link);
    c.text(
        rect(
            adapter.left + s(12),
            adapter.top,
            w - s(120),
            adapter.height(),
        ),
        &name,
        app.fonts.small,
        if m.net_name.is_empty() {
            p.muted
        } else {
            p.text
        },
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
    c.text(
        rect(
            adapter.right - s(112),
            adapter.top,
            s(100),
            adapter.height(),
        ),
        &link,
        app.fonts.small,
        p.muted,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}

// ---------------------------------------------------------------------------
// Disks
// ---------------------------------------------------------------------------

/// Drive-kind glyph for the disk list. Drawn from the same rounded primitives as
/// the rest of the panel so it stays crisp at every scale, and carved with the
/// badge colour so the silhouettes read at 18 px.
fn disk_icon(
    c: &mut Canvas,
    badge: RECT,
    kind: DiskKind,
    ink: COLORREF,
    backdrop: COLORREF,
    s: impl Fn(i32) -> i32 + Copy,
) {
    let side = s(18).min(badge.width() - s(4)).max(s(10));
    let left = badge.left + (badge.width() - side) / 2;
    let top = badge.top + (badge.height() - side) / 2;
    let x = |v: i32| left + (v * side / 18);
    let y = |v: i32| top + (v * side / 18);
    let t = |v: i32| ((v * side) / 18).max(1);
    let piece = |l: i32, tp: i32, w: i32, h: i32| RECT {
        left: x(l),
        top: y(tp),
        right: x(l + w).max(x(l) + 1),
        bottom: y(tp + h).max(y(tp) + 1),
    };

    match kind {
        // M.2 stick: long body, controller chip, key notch and gold fingers.
        DiskKind::Nvme => {
            c.round(piece(0, 6, 18, 7), t(2), ink);
            c.round(piece(3, 8, 4, 3), t(1), backdrop);
            c.fill(piece(11, 11, 2, 2), backdrop);
            c.fill(piece(14, 7, 1, 5), backdrop);
            c.fill(piece(16, 7, 1, 5), backdrop);
        }
        // 2.5" drive: square body, label, connector pins.
        DiskKind::Ssd => {
            c.round(piece(2, 2, 14, 14), t(2), ink);
            c.round(piece(4, 4, 10, 6), t(1), backdrop);
            for pin in [4, 6, 8] {
                c.fill(piece(pin, 13, 1, 2), backdrop);
            }
        }
        // Spinning drive: platter and spindle, with vent slots.
        DiskKind::Hdd => {
            c.round(piece(2, 2, 14, 14), t(2), ink);
            c.round(piece(6, 5, 7, 7), t(4), backdrop);
            c.round(piece(9, 8, 2, 2), t(1), ink);
            c.fill(piece(3, 13, 5, 1), backdrop);
        }
        // SD card: clipped corner and label.
        DiskKind::Sd => {
            c.round(piece(3, 1, 12, 16), t(2), ink);
            c.fill(piece(11, 1, 4, 4), backdrop);
            c.round(piece(5, 7, 8, 7), t(1), backdrop);
        }
        // USB stick: narrow connector, wider body.
        DiskKind::Usb => {
            c.round(piece(7, 1, 4, 4), t(1), ink);
            c.round(piece(4, 5, 10, 12), t(2), ink);
            c.round(piece(6, 8, 2, 4), t(1), backdrop);
        }
        DiskKind::Removable => {
            c.round(piece(2, 4, 14, 10), t(2), ink);
            c.fill(piece(4, 6, 9, 2), backdrop);
            c.round(piece(12, 9, 2, 2), t(1), backdrop);
        }
        DiskKind::Other => {
            c.round(piece(2, 4, 14, 10), t(2), ink);
            c.round(piece(4, 6, 10, 6), t(1), backdrop);
        }
    }
}

fn tab_disks(c: &mut Canvas, app: &App, p: &Palette, area: RECT, s: impl Fn(i32) -> i32 + Copy) {
    let pad = s(PAD);
    let x = area.left + pad;
    let w = area.width() - pad * 2;
    let mut y = area.top + s(14);
    let m = &app.metrics;
    let disks = &m.disks;

    section(c, app, p, x, y, w, "DISKS", s);
    y += s(18) + s(10);

    // Throughput, mirroring the network tab.
    let throughput = rect(x, y, w, s(110));
    c.surface(throughput, s(14), p.card, p.border);
    c.text(
        rect(
            throughput.left + s(14),
            throughput.top + s(9),
            s(120),
            s(16),
        ),
        "Throughput",
        app.fonts.small,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    c.text(
        rect(
            throughput.right - s(250),
            throughput.top + s(9),
            s(236),
            s(16),
        ),
        &format!(
            "\u{2193} {}     \u{2191} {}",
            metrics::format_rate(m.disk_read_rate),
            metrics::format_rate(m.disk_write_rate)
        ),
        app.fonts.small,
        p.text,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let peak = m
        .disk_read_history
        .iter()
        .chain(m.disk_write_history.iter())
        .fold(0.0f32, |a, b| a.max(*b))
        .max(1024.0)
        * 1.2;
    let plot = rect(
        throughput.left + s(14),
        throughput.top + s(32),
        w - s(28),
        s(64),
    );
    for step in 1..4 {
        let gy = plot.top + plot.height() * step / 4;
        c.fill(rect(plot.left, gy, plot.width(), 1), p.border);
    }
    c.spark(plot, &m.disk_write_history, peak, p.green);
    c.spark(plot, &m.disk_read_history, peak, p.accent);
    y += s(110) + s(12);

    if disks.is_empty() {
        let card = rect(x, y, w, s(100));
        c.surface(card, s(14), p.card, p.border);
        c.text(
            rect(
                card.left + s(14),
                card.top,
                card.width() - s(28),
                card.height(),
            ),
            "No fixed disks reported",
            app.fonts.small,
            p.muted,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        return;
    }

    for (disk_index, disk) in disks.iter().take(3).enumerate() {
        let card = rect(x, y, w, s(100));
        c.surface(card, s(14), p.card, p.border);

        let badge = rect(card.left + s(12), card.top + s(12), s(34), s(34));
        c.round(badge, s(10), p.accent_soft);
        disk_icon(c, badge, disk.kind, p.accent_ink, p.accent_soft, s);
        let text_x = badge.right + s(10);

        let has_label = !disk.label.is_empty() && !disk.label.eq_ignore_ascii_case("Local Disk");
        let kind_label = match disk.kind {
            DiskKind::Nvme => "NVMe SSD",
            DiskKind::Ssd => "SSD",
            DiskKind::Hdd => "HDD",
            DiskKind::Sd => "SD card",
            DiskKind::Usb => "USB drive",
            DiskKind::Removable => "Removable",
            DiskKind::Other => "Drive",
        };
        let title = if has_label {
            disk.label.clone()
        } else if disk.model.is_empty() {
            "Local Disk".to_string()
        } else {
            disk.model.clone()
        };
        let subtitle = if has_label && !disk.model.is_empty() {
            format!("{}: \u{00b7} {}", disk.letter, disk.model)
        } else {
            format!("{}: \u{00b7} {kind_label}", disk.letter)
        };

        c.text(
            rect(text_x, card.top + s(6), card.right - text_x - s(70), s(20)),
            &title,
            app.fonts.semibold,
            p.text,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        c.text(
            rect(text_x, card.top + s(26), card.right - text_x - s(70), s(14)),
            &subtitle,
            app.fonts.tiny,
            p.muted,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );

        let temperature = disk
            .temperature
            .map(|value| format!("{value:.0} \u{00b0}C"))
            .unwrap_or_else(|| "\u{2014}".to_string());
        let temperature_color = if disk.temperature.is_some_and(|value| value >= 70.0) {
            p.danger
        } else {
            p.muted
        };
        let pill = rect(card.right - s(12) - s(52), card.top + s(7), s(52), s(18));
        c.round(pill, s(12), p.chip);
        c.centered(pill, &temperature, app.fonts.tiny, temperature_color);

        let (health_text, health_color) = match disk.health {
            Some(Health::Ok) => ("Healthy".to_string(), p.green),
            Some(Health::Failing) => ("Failing".to_string(), p.danger),
            Some(Health::Wear(used)) => {
                let health = 100u8.saturating_sub(used.min(100));
                let color = if used >= 90 {
                    p.danger
                } else if used >= 70 {
                    p.accent_ink
                } else {
                    p.green
                };
                (format!("Health {health}%"), color)
            }
            None => ("\u{2014}".to_string(), p.muted),
        };

        c.text(
            rect(
                text_x,
                card.top + s(44),
                (card.right - text_x - s(106)).max(0),
                s(16),
            ),
            &format!(
                "{} free of {}",
                metrics::format_bytes(disk.free),
                metrics::format_bytes(disk.total)
            ),
            app.fonts.small,
            p.muted,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        let health_rect = rect(card.right - s(12) - s(92), card.top + s(44), s(92), s(16));
        c.text(
            health_rect,
            &health_text,
            app.fonts.small,
            health_color,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        if disk.health.is_some() {
            let text_width = c.measure(&health_text, app.fonts.small);
            let start = health_rect.right - text_width;
            let step = s(4).max(1);
            let mut x = start;
            while x < health_rect.right {
                c.fill(
                    rect(x, health_rect.bottom - s(1), s(2).max(1), 1),
                    health_color,
                );
                x += step;
            }
        }
        c.hit(
            rect(
                health_rect.left - s(4),
                health_rect.top - s(2),
                health_rect.width() + s(8),
                health_rect.height() + s(4),
            ),
            Action::DiskHealth(disk_index),
        );

        let used = disk.used_fraction();
        c.bar(
            rect(card.left + s(12), card.top + s(70), w - s(24), s(5)),
            used,
            if used > 0.92 { p.danger } else { p.accent },
            p.track,
        );

        let lifetime =
            if let (Some(read), Some(written)) = (disk.lifetime_read, disk.lifetime_written) {
                format!(
                    "Lifetime \u{00b7} read {} \u{00b7} written {}",
                    metrics::format_bytes(read),
                    metrics::format_bytes(written)
                )
            } else if let (Some(read), Some(written)) = (disk.boot_read, disk.boot_written) {
                format!(
                    "Since boot \u{00b7} read {} \u{00b7} written {}",
                    metrics::format_bytes(read),
                    metrics::format_bytes(written)
                )
            } else {
                "Read/write statistics unavailable".to_string()
            };
        c.text(
            rect(card.left + s(12), card.top + s(80), w - s(24), s(14)),
            &lifetime,
            app.fonts.tiny,
            p.muted,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );

        y += s(100) + s(8);
    }

    let total: u64 = disks.iter().map(|disk| disk.total).sum();
    let free: u64 = disks.iter().map(|disk| disk.free).sum();
    let suffix = if disks.len() > 3 {
        format!(" (showing 3 of {})", disks.len())
    } else {
        String::new()
    };
    c.text(
        rect(x, y + s(2), w, s(18)),
        &format!(
            "{} free of {} across {} drives{}",
            metrics::format_bytes(free),
            metrics::format_bytes(total),
            disks.len(),
            suffix
        ),
        app.fonts.tiny,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}

// ---------------------------------------------------------------------------
// Power
// ---------------------------------------------------------------------------

fn power_row(
    c: &mut Canvas,
    app: &App,
    p: &Palette,
    rc: RECT,
    label: &str,
    value: &str,
    color: COLORREF,
    s: impl Fn(i32) -> i32 + Copy,
) {
    c.surface(rc, s(12), p.card, p.border);
    c.text(
        rect(rc.left + s(12), rc.top, rc.width() / 2, rc.height()),
        label,
        app.fonts.small,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    c.text(
        rect(
            rc.left + rc.width() / 2,
            rc.top,
            rc.width() / 2 - s(12),
            rc.height(),
        ),
        value,
        app.fonts.semibold,
        color,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
}

fn tab_power(c: &mut Canvas, app: &App, p: &Palette, area: RECT, s: impl Fn(i32) -> i32 + Copy) {
    let pad = s(PAD);
    let x = area.left + pad;
    let w = area.width() - pad * 2;
    let mut y = area.top + s(14);
    let power = &app.metrics.power;

    section(c, app, p, x, y, w, "POWER", s);
    y += s(18) + s(10);

    let card = rect(x, y, w, s(108));
    c.surface(card, s(14), p.card, p.border);

    let accent = if power.charging {
        p.green
    } else if power.has_battery && power.percent <= 20 {
        p.danger
    } else {
        p.accent_ink
    };
    c.text(
        rect(card.left + s(14), card.top + s(14), s(32), s(32)),
        "\u{E83F}",
        app.fonts.icon,
        accent,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let percent = if power.has_battery {
        format!("{}%", power.percent)
    } else {
        "Desktop".to_string()
    };
    c.text(
        rect(
            card.left + s(52),
            card.top + s(8),
            card.width() - s(120),
            s(36),
        ),
        &percent,
        app.fonts.big,
        p.text,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let status = if !power.has_battery {
        "No battery detected".to_string()
    } else if power.charging {
        "Charging".to_string()
    } else if power.on_ac {
        "Plugged in".to_string()
    } else {
        "On battery".to_string()
    };
    c.text(
        rect(
            card.left + s(52),
            card.top + s(40),
            card.width() - s(66),
            s(18),
        ),
        &status,
        app.fonts.small,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    if power.has_battery
        && let Some(seconds) = power.seconds_left
    {
        c.text(
            rect(card.right - s(140), card.top + s(16), s(126), s(24)),
            &format!("{} left", metrics::format_duration_short(seconds)),
            app.fonts.small,
            p.muted,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    if power.has_battery {
        c.bar(
            rect(
                card.left + s(14),
                card.top + s(76),
                card.width() - s(28),
                s(8),
            ),
            power.percent as f32 / 100.0,
            if power.charging { p.green } else { p.accent },
            p.track,
        );
    } else if power.on_ac {
        c.text(
            rect(
                card.left + s(52),
                card.top + s(70),
                card.width() - s(66),
                s(18),
            ),
            "Running on wall power",
            app.fonts.tiny,
            p.muted,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
    y += s(108) + s(14);

    let row_h = s(44);
    let row_gap = s(8);
    power_row(
        c,
        app,
        p,
        rect(x, y, w, row_h),
        "Power mode",
        if power.plan.is_empty() {
            "\u{2014}"
        } else {
            power.plan.as_str()
        },
        p.text,
        s,
    );
    y += row_h + row_gap;
    power_row(
        c,
        app,
        p,
        rect(x, y, w, row_h),
        "Battery saver",
        if power.saver { "On" } else { "Off" },
        if power.saver { p.green } else { p.text },
        s,
    );
    y += row_h + row_gap;
    power_row(
        c,
        app,
        p,
        rect(x, y, w, row_h),
        "AC power",
        if power.on_ac {
            "Connected"
        } else {
            "On battery"
        },
        if power.on_ac { p.green } else { p.muted },
        s,
    );
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

fn tab_tools(c: &mut Canvas, app: &App, p: &Palette, area: RECT, s: impl Fn(i32) -> i32 + Copy) {
    let pad = s(PAD);
    let x = area.left + pad;
    let w = area.width() - pad * 2;
    let mut y = area.top + s(14);

    section(c, app, p, x, y, w, "QUICK TOOLS", s);
    y += s(18) + s(10);

    let gap = s(8);
    let tool_w = (w - gap) / 2;
    let tools = [
        ("Empty bin", "\u{E74D}", Action::EmptyBin),
        ("Lock", "\u{E72E}", Action::Lock),
    ];
    for (index, (label, glyph, action)) in tools.iter().enumerate() {
        let button_rc = rect(x + index as i32 * (tool_w + gap), y, tool_w, s(42));
        let background = if c.is_hovered(*action) {
            p.chip_hover
        } else {
            p.chip
        };
        c.round(button_rc, s(9), background);
        let label_w = c.measure(label, app.fonts.small);
        let icon_w = s(18);
        let total = icon_w + s(5) + label_w;
        let start = button_rc.left + (button_rc.width() - total) / 2;
        c.centered(
            rect(start, button_rc.top, icon_w, button_rc.height()),
            glyph,
            app.fonts.icon_small,
            p.accent_ink,
        );
        c.text(
            rect(
                start + icon_w + s(5),
                button_rc.top,
                label_w + 2,
                button_rc.height(),
            ),
            label,
            app.fonts.small,
            p.text,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        c.hit(button_rc, *action);
    }
    y += s(42) + s(16);

    c.text(
        rect(x, y, w - s(50), s(18)),
        "CLIPBOARD",
        app.fonts.small,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    if !app.clipboard.items.is_empty() {
        let clear = rect(x + w - s(44), y, s(44), s(18));
        c.text(
            clear,
            "Clear",
            app.fonts.small,
            if c.is_hovered(Action::ClearClipboard) {
                p.danger
            } else {
                p.accent_ink
            },
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        c.hit(clear, Action::ClearClipboard);
    }
    y += s(18) + s(6);

    let row_h = s(30);
    let rows_top = y;
    if app.clipboard.items.is_empty() {
        c.text(
            rect(x + s(4), y, w - s(8), s(30)),
            "Copy text and it will appear here",
            app.fonts.small,
            p.muted,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
    }
    for index in 0..4 {
        let Some(item) = app.clipboard.items.get(index) else {
            break;
        };
        let row = rect(x, y, w, row_h);
        let action = Action::Copy(index);
        if c.is_hovered(action) {
            c.round(row, s(7), p.card_hover);
        }
        c.text(
            rect(row.left + s(10), row.top, row.width() - s(20), row_h),
            item,
            app.fonts.body,
            p.text,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        c.hit(row, action);
        y += row_h;
    }
    y = rows_top + row_h * 4 + s(14);

    c.text(
        rect(x, y, w, s(18)),
        "LINK CLEANER",
        app.fonts.small,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    y += s(18) + s(6);

    let link = rect(x, y, w, s(40));
    let hovered = c.is_hovered(Action::CleanLink);
    c.round(link, s(9), if hovered { p.accent } else { p.accent_soft });
    c.centered(
        link,
        "Clean link in clipboard",
        app.fonts.semibold,
        if hovered { p.accent_text } else { p.accent_ink },
    );
    c.hit(link, Action::CleanLink);
}

// ---------------------------------------------------------------------------
// Theme
// ---------------------------------------------------------------------------

fn theme_name(path: &Option<String>) -> String {
    path.as_ref()
        .and_then(|value| std::path::Path::new(value).file_stem())
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Windows default".to_string())
}

fn theme_row(
    c: &mut Canvas,
    app: &App,
    p: &Palette,
    rc: RECT,
    label: &str,
    path: &Option<String>,
    pick: Action,
    clear: Action,
    s: impl Fn(i32) -> i32 + Copy,
) {
    c.surface(rc, s(12), p.card, p.border);

    let choose = rect(rc.right - s(12) - s(62), rc.top + s(12), s(62), s(28));
    let text_right = if path.is_some() {
        choose.left - s(34)
    } else {
        choose.left - s(8)
    };
    let text_width = (text_right - rc.left - s(12)).max(0);

    c.text(
        rect(rc.left + s(12), rc.top + s(7), text_width, s(14)),
        label,
        app.fonts.tiny,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    c.text(
        rect(rc.left + s(12), rc.top + s(23), text_width, s(20)),
        &theme_name(path),
        app.fonts.small,
        if path.is_some() { p.text } else { p.muted },
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    let hovered = c.is_hovered(pick);
    c.round(choose, s(7), if hovered { p.chip_hover } else { p.chip });
    c.centered(
        choose,
        if path.is_some() { "Change" } else { "Choose" },
        app.fonts.small,
        p.text,
    );
    c.hit(choose, pick);

    if path.is_some() {
        let reset = rect(choose.left - s(26), rc.top + s(14), s(24), s(24));
        let hovered = c.is_hovered(clear);
        if hovered {
            c.round(reset, s(6), p.card_hover);
        }
        c.centered(
            reset,
            "\u{E711}",
            app.fonts.icon_small,
            if hovered { p.danger } else { p.muted },
        );
        c.hit(reset, clear);
    }
}

fn theme_mode_selector(
    c: &mut Canvas,
    app: &App,
    p: &Palette,
    rc: RECT,
    s: impl Fn(i32) -> i32 + Copy,
) {
    let gap = s(6);
    let cell = (rc.width() - gap * 2) / 3;
    for (index, mode) in [ThemeMode::Auto, ThemeMode::Light, ThemeMode::Dark]
        .iter()
        .enumerate()
    {
        let cell_rc = rect(
            rc.left + index as i32 * (cell + gap),
            rc.top,
            cell,
            rc.height(),
        );
        let action = Action::SetThemeMode(*mode);
        let selected = app.settings.theme.mode == *mode;
        let background = if selected {
            p.accent
        } else if c.is_hovered(action) {
            p.chip_hover
        } else {
            p.chip
        };
        c.round(cell_rc, s(8), background);
        c.centered(
            cell_rc,
            mode.label(),
            app.fonts.semibold,
            if selected { p.accent_text } else { p.text },
        );
        c.hit(cell_rc, action);
    }
}

fn theme_schedule(c: &mut Canvas, app: &App, p: &Palette, rc: RECT, s: impl Fn(i32) -> i32 + Copy) {
    c.surface(rc, s(14), p.card, p.border);
    let pad = s(12);
    let left = rc.left + pad;
    let right = rc.right - pad;
    let width = right - left;

    let change = rect(right - s(58), rc.top + s(7), s(58), s(24));
    c.text(
        rect(left, rc.top + s(7), s(64), s(24)),
        "Location",
        app.fonts.small,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let city = if app.settings.theme.city.is_empty() {
        "Not set".to_string()
    } else {
        app.settings.theme.city.clone()
    };
    c.text(
        rect(
            left + s(68),
            rc.top + s(7),
            (change.left - left - s(74)).max(0),
            s(24),
        ),
        &city,
        app.fonts.small,
        if app.settings.theme.location_set() {
            p.text
        } else {
            p.danger
        },
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
    let hovered = c.is_hovered(Action::OpenLocation);
    c.round(change, s(6), if hovered { p.chip_hover } else { p.chip });
    c.centered(change, "Change", app.fonts.tiny, p.text);
    c.hit(change, Action::OpenLocation);

    if let Some((sunrise, sunset)) = app.sunrise_sunset_today() {
        c.text(
            rect(left, rc.top + s(34), width / 2, s(18)),
            &format!("Sunrise {}", solar::format_clock(sunrise)),
            app.fonts.small,
            p.muted,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        c.text(
            rect(left + width / 2, rc.top + s(34), width / 2, s(18)),
            &format!("Sunset {}", solar::format_clock(sunset)),
            app.fonts.small,
            p.muted,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        if let Some((to_dark, at)) = app.next_switch() {
            let now = solar::local_now().3 as f64;
            let mut difference = at - now;
            if difference < 0.0 {
                difference += 1440.0;
            }
            let minutes = difference.round() as i32;
            let in_text = if minutes >= 60 {
                format!("{}h {:02}m", minutes / 60, minutes % 60)
            } else {
                format!("{}m", minutes.max(0))
            };
            c.text(
                rect(left, rc.top + s(56), s(40), s(18)),
                "Next",
                app.fonts.small,
                p.muted,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            c.text(
                rect(left + s(40), rc.top + s(56), width - s(40), s(18)),
                &format!(
                    "{} at {} (in {})",
                    if to_dark { "Dark" } else { "Light" },
                    solar::format_clock(at),
                    in_text
                ),
                app.fonts.small,
                p.text,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
    } else {
        c.text(
            rect(left, rc.top + s(36), width, s(18)),
            "Choose a city to calculate sunrise and sunset",
            app.fonts.small,
            p.muted,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
    }

    c.text(
        rect(left, rc.top + s(78), s(40), s(18)),
        "Shift",
        app.fonts.small,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    c.text(
        rect(left + s(40), rc.top + s(78), s(62), s(18)),
        &format!("{:+} min", app.settings.theme.shift_minutes),
        app.fonts.small,
        p.text,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let plus = rect(right - s(22), rc.top + s(77), s(22), s(20));
    let minus = rect(plus.left - s(4) - s(22), rc.top + s(77), s(22), s(20));
    for (button, label, delta) in [(minus, "\u{2212}", -5), (plus, "+", 5)] {
        let action = Action::ShiftLocation(delta);
        let hovered = c.is_hovered(action);
        c.round(button, s(5), if hovered { p.chip_hover } else { p.chip });
        c.centered(button, label, app.fonts.small, p.text);
        c.hit(button, action);
    }
}

fn tab_theme(c: &mut Canvas, app: &App, p: &Palette, area: RECT, s: impl Fn(i32) -> i32 + Copy) {
    match app.theme_view {
        ThemeView::Main => theme_main(c, app, p, area, s),
        ThemeView::Location => theme_location(c, app, p, area, s),
        ThemeView::ThemeList => theme_file_list(c, app, p, area, s),
    }
}

fn theme_main(c: &mut Canvas, app: &App, p: &Palette, area: RECT, s: impl Fn(i32) -> i32 + Copy) {
    let pad = s(PAD);
    let x = area.left + pad;
    let w = area.width() - pad * 2;
    let mut y = area.top + s(14);

    section(c, app, p, x, y, w, "APPEARANCE", s);
    y += s(18) + s(10);

    theme_mode_selector(c, app, p, rect(x, y, w, s(40)), s);
    y += s(40) + s(14);

    theme_row(
        c,
        app,
        p,
        rect(x, y, w, s(52)),
        "LIGHT THEME",
        &app.settings.theme.light_theme,
        Action::OpenThemeList(false),
        Action::ClearLightTheme,
        s,
    );
    y += s(52) + s(8);

    theme_row(
        c,
        app,
        p,
        rect(x, y, w, s(52)),
        "DARK THEME",
        &app.settings.theme.dark_theme,
        Action::OpenThemeList(true),
        Action::ClearDarkTheme,
        s,
    );
    y += s(52) + s(16);

    section(c, app, p, x, y, w, "AUTO SCHEDULE", s);
    y += s(18) + s(10);

    theme_schedule(c, app, p, rect(x, y, w, s(104)), s);
    y += s(104) + s(12);

    let (note, color) = if app.competitor {
        (
            "Auto Dark Mode is running. Disable its automatic switching so two schedulers do not fight.",
            p.danger,
        )
    } else {
        (
            "Sunrise and sunset are calculated on this PC from the chosen city. No location service, network request or telemetry is used.",
            p.muted,
        )
    };
    c.text(
        rect(x, y, w, s(32)),
        note,
        app.fonts.tiny,
        color,
        DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
    );
}

fn theme_location(
    c: &mut Canvas,
    app: &App,
    p: &Palette,
    area: RECT,
    s: impl Fn(i32) -> i32 + Copy,
) {
    let pad = s(PAD);
    let x = area.left + pad;
    let w = area.width() - pad * 2;
    let mut y = area.top + s(14);

    let back = rect(x, y, s(64), s(28));
    let hovered = c.is_hovered(Action::CloseLocation);
    c.round(back, s(7), if hovered { p.chip_hover } else { p.chip });
    c.centered(back, "Back", app.fonts.small, p.text);
    c.hit(back, Action::CloseLocation);
    c.text(
        rect(x + s(76), y, w - s(76), s(28)),
        "CHOOSE A LOCATION",
        app.fonts.small,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    y += s(28) + s(8);

    let selected = solar::CITIES.iter().position(|city| {
        app.settings
            .theme
            .latitude
            .is_some_and(|lat| (city.lat - lat).abs() < 1e-6)
            && app
                .settings
                .theme
                .longitude
                .is_some_and(|lon| (city.lon - lon).abs() < 1e-6)
    });

    let row_h = s(46);
    let start = app.location_scroll.max(0) as usize;
    for (index, city) in solar::CITIES.iter().enumerate().skip(start).take(7) {
        let row = rect(x, y, w, row_h - s(2));
        let action = Action::PickCity(index);
        let is_selected = selected == Some(index);
        if is_selected {
            c.round(row, s(8), p.accent_soft);
        } else if c.is_hovered(action) {
            c.round(row, s(8), p.card_hover);
        }
        c.text(
            rect(row.left + s(12), row.top + s(4), w - s(50), s(20)),
            city.name,
            app.fonts.semibold,
            if is_selected { p.accent_ink } else { p.text },
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        c.text(
            rect(row.left + s(12), row.top + s(22), w - s(50), s(16)),
            city.country,
            app.fonts.tiny,
            p.muted,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        if is_selected {
            c.text(
                rect(row.right - s(32), row.top, s(20), row.height()),
                "\u{E73E}",
                app.fonts.icon_small,
                p.accent_ink,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        c.hit(row, action);
        y += row_h;
    }

    let hint_y = area.top + s(14) + s(28) + s(8) + row_h * 7;
    c.text(
        rect(x, hint_y + s(2), w, s(16)),
        "Scroll to browse \u{00b7} locations stay on this PC",
        app.fonts.tiny,
        p.muted,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}

fn theme_file_list(
    c: &mut Canvas,
    app: &App,
    p: &Palette,
    area: RECT,
    s: impl Fn(i32) -> i32 + Copy,
) {
    let pad = s(PAD);
    let x = area.left + pad;
    let w = area.width() - pad * 2;
    let mut y = area.top + s(14);

    let back = rect(x, y, s(64), s(28));
    let hovered = c.is_hovered(Action::CloseThemeList);
    c.round(back, s(7), if hovered { p.chip_hover } else { p.chip });
    c.centered(back, "Back", app.fonts.small, p.text);
    c.hit(back, Action::CloseThemeList);
    c.text(
        rect(x + s(76), y, w - s(76), s(28)),
        if app.theme_list_dark {
            "DARK THEME"
        } else {
            "LIGHT THEME"
        },
        app.fonts.small,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    y += s(28) + s(8);

    let selected_path = if app.theme_list_dark {
        &app.settings.theme.dark_theme
    } else {
        &app.settings.theme.light_theme
    };
    let total = app.theme_files.len() + 1;
    let row_h = s(46);
    let start = app.theme_list_scroll.max(0) as usize;

    for index in start..(start + 7).min(total) {
        let row = rect(x, y, w, row_h - s(2));
        let action = Action::PickThemeFile(index);
        let (name, subtitle, selected) = if index == 0 {
            (
                "Windows default".to_string(),
                "Only switch light and dark mode".to_string(),
                selected_path.is_none(),
            )
        } else {
            let file = &app.theme_files[index - 1];
            (
                file.name.clone(),
                if file.system {
                    "System theme".to_string()
                } else {
                    "Personal theme".to_string()
                },
                selected_path
                    .as_ref()
                    .is_some_and(|path| path.eq_ignore_ascii_case(&file.path)),
            )
        };

        if selected {
            c.round(row, s(8), p.accent_soft);
        } else if c.is_hovered(action) {
            c.round(row, s(8), p.card_hover);
        }
        c.text(
            rect(row.left + s(12), row.top + s(4), w - s(50), s(20)),
            &name,
            app.fonts.semibold,
            if selected { p.accent_ink } else { p.text },
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        c.text(
            rect(row.left + s(12), row.top + s(22), w - s(50), s(16)),
            &subtitle,
            app.fonts.tiny,
            p.muted,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        if selected {
            c.text(
                rect(row.right - s(32), row.top, s(20), row.height()),
                "\u{E73E}",
                app.fonts.icon_small,
                p.accent_ink,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        c.hit(row, action);
        y += row_h;
    }

    let hint_y = area.top + s(14) + s(28) + s(8) + row_h * 7;
    c.text(
        rect(x, hint_y + s(2), w, s(16)),
        if total > 7 {
            "Scroll to browse \u{00b7} applied when this mode is active"
        } else {
            "Applied when this mode is active"
        },
        app.fonts.tiny,
        p.muted,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}

// ---------------------------------------------------------------------------

trait RectExt {
    fn width(&self) -> i32;
    fn height(&self) -> i32;
}

impl RectExt for RECT {
    fn width(&self) -> i32 {
        self.right - self.left
    }
    fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::KeepAwakeMode;
    use crate::storage::{DiskKind, Health};

    fn round_trip_ok(a: Rgb, b: Rgb) -> bool {
        (a.0 as i16 - b.0 as i16).abs() <= 1
            && (a.1 as i16 - b.1 as i16).abs() <= 1
            && (a.2 as i16 - b.2 as i16).abs() <= 1
    }

    #[test]
    fn hsl_round_trips() {
        for sample in [(142, 58, 167), (255, 255, 255), (0, 0, 0), (12, 200, 99)] {
            let (h, s, l) = rgb_to_hsl(sample);
            assert!(round_trip_ok(sample, hsl_to_rgb(h, s, l)), "{sample:?}");
        }
    }

    #[test]
    fn accent_text_is_readable_for_any_accent() {
        let samples = [
            (142, 58, 167),
            (255, 185, 0),
            (0, 120, 215),
            (20, 20, 20),
            (240, 240, 240),
            (0, 255, 0),
            (227, 0, 140),
        ];
        for base in samples {
            for dark in [true, false] {
                let accent = adjusted_accent(base, dark);
                let ratio = contrast(text_on(accent), accent);
                assert!(
                    ratio >= 4.4,
                    "base={base:?} dark={dark} accent={accent:?} ratio={ratio:.2}"
                );
            }
        }
    }

    #[test]
    fn accent_ink_is_readable_on_each_panel() {
        for base in [
            (142, 58, 167),
            (255, 185, 0),
            (0, 120, 215),
            (240, 240, 240),
        ] {
            for dark in [true, false] {
                let background = if dark { (15, 16, 19) } else { (245, 246, 248) };
                let ratio = contrast(accent_ink(base, dark), background);
                assert!(ratio >= 4.5, "base={base:?} dark={dark} ratio={ratio:.2}");
            }
        }
    }

    #[test]
    fn panel_colours_stay_readable_in_both_modes() {
        fn unpack(value: COLORREF) -> Rgb {
            (
                (value.0 & 0xff) as u8,
                ((value.0 >> 8) & 0xff) as u8,
                ((value.0 >> 16) & 0xff) as u8,
            )
        }

        for base in [(142, 58, 167), (255, 185, 0), (0, 120, 215)] {
            for dark in [true, false] {
                let p = palette(dark, base);
                let card = unpack(p.card);
                assert!(
                    contrast(unpack(p.text), card) >= 7.0,
                    "body text, dark={dark}"
                );
                assert!(
                    contrast(unpack(p.muted), card) >= 4.5,
                    "muted text, dark={dark}"
                );
                assert!(
                    contrast(unpack(p.danger), card) >= 4.5,
                    "danger text, dark={dark}"
                );
                assert!(
                    contrast(unpack(p.green), card) >= 3.0,
                    "healthy text, dark={dark}"
                );
                assert!(
                    contrast(unpack(p.accent_ink), unpack(p.bg)) >= 4.5,
                    "accent ink, dark={dark}"
                );
            }
        }
    }

    // -- layout, hit-testing and GDI -------------------------------------------------

    fn with_surface<R>(width: i32, height: i32, draw: impl FnOnce(HDC) -> R) -> R {
        // SAFETY: GDI call on the memory DC owned by the paint surface.
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            let bitmap = CreateCompatibleBitmap(screen, width.max(1), height.max(1));
            let old = SelectObject(dc, HGDIOBJ(bitmap.0));
            let result = draw(dc);
            SelectObject(dc, old);
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(dc);
            ReleaseDC(None, screen);
            result
        }
    }

    fn render_current(app: &mut App) -> (i32, i32, Vec<Hit>) {
        let w = width(app);
        let h = panel_height(app);
        let hits = with_surface(w, h, |dc| render(app, Some(dc), w, h));
        (w, h, hits)
    }

    fn disk(letter: char, model: &str, health: Health) -> metrics::DiskInfo {
        metrics::DiskInfo {
            letter,
            label: format!("{letter}: drive"),
            free: 400_000_000_000,
            total: 1_000_000_000_000,
            model: model.to_string(),
            kind: DiskKind::Nvme,
            temperature: Some(41.0),
            health: Some(health),
            lifetime_read: Some(1 << 40),
            lifetime_written: Some(2 << 40),
            boot_read: Some(1 << 20),
            boot_written: Some(2 << 20),
        }
    }

    fn rich_app() -> App {
        let mut app = App::test_fixture();
        app.metrics.disks = vec![
            disk('C', "Test NVMe", Health::Wear(8)),
            disk('D', "Backup SSD", Health::Ok),
            disk('E', "Archive SSD", Health::Ok),
        ];
        app.metrics.gpu = Some(17.0);
        app.metrics.top_cpu = vec![("Editor".into(), 4.5), ("Browser".into(), 1.5)];
        app.metrics.top_ram = vec![("Browser".into(), 1_500_000_000)];
        app.metrics.rx_rate = 2048.0;
        app.metrics.tx_rate = 512.0;
        app.metrics.rx_total = 10_000;
        app.metrics.tx_total = 5_000;
        app
    }

    fn has_action(hits: &[Hit], action: Action) -> bool {
        hits.iter().any(|hit| hit.action == action)
    }

    #[test]
    fn every_tab_renders_with_gdi_in_both_themes() {
        let mut app = rich_app();
        for dark in [true, false] {
            app.settings.dark = dark;
            for tab in Tab::ALL {
                app.tab = tab;
                app.theme_view = ThemeView::Main;
                app.system_apps_expanded = tab == Tab::System;
                let (w, h, hits) = render_current(&mut app);
                assert!(!hits.is_empty(), "{tab:?} dark={dark} produced no hits");
                for hit in &hits {
                    assert!(
                        hit.rect.right > hit.rect.left && hit.rect.bottom > hit.rect.top,
                        "{tab:?} dark={dark} has an empty hit rect: {:?}",
                        hit.action
                    );
                }
                assert!(
                    has_action(&hits, Action::SelectTab(tab)),
                    "{tab:?} is missing its own tab hit"
                );
                assert!(w > 0 && h > 0);
            }
        }
    }

    #[test]
    fn tabs_expose_their_primary_actions() {
        let mut app = rich_app();
        app.tab = Tab::Sleep;
        let (_, _, sleep) = render_current(&mut app);
        for action in [
            Action::Keep(KeepAwakeMode::M30),
            Action::Keep(KeepAwakeMode::H1),
            Action::Keep(KeepAwakeMode::H2),
            Action::Keep(KeepAwakeMode::Forever),
            Action::Suspend,
            Action::Lock,
            Action::SettingsFolder,
            Action::Quit,
        ] {
            assert!(has_action(&sleep, action), "Sleep is missing {action:?}");
        }

        app.tab = Tab::System;
        let (_, _, system) = render_current(&mut app);
        for action in [
            Action::ToggleSystemApps,
            Action::SetProcessMetric(ProcessMetric::Cpu),
            Action::SetProcessMetric(ProcessMetric::Ram),
        ] {
            assert!(has_action(&system, action), "System is missing {action:?}");
        }

        app.tab = Tab::Network;
        let (_, _, network) = render_current(&mut app);
        assert!(has_action(&network, Action::SelectTab(Tab::Network)));

        app.tab = Tab::Disks;
        let (_, _, disks) = render_current(&mut app);
        assert!(has_action(&disks, Action::DiskHealth(0)));

        app.tab = Tab::Power;
        let (_, _, power) = render_current(&mut app);
        assert!(has_action(&power, Action::SelectTab(Tab::Power)));

        app.tab = Tab::Theme;
        app.theme_view = ThemeView::Main;
        let (_, _, theme) = render_current(&mut app);
        for action in [
            Action::SetThemeMode(ThemeMode::Auto),
            Action::SetThemeMode(ThemeMode::Light),
            Action::SetThemeMode(ThemeMode::Dark),
            Action::OpenThemeList(false),
            Action::OpenThemeList(true),
            Action::OpenLocation,
        ] {
            assert!(has_action(&theme, action), "Theme is missing {action:?}");
        }

        app.tab = Tab::Tools;
        let (_, _, tools) = render_current(&mut app);
        assert!(has_action(&tools, Action::EmptyBin));
        assert!(has_action(&tools, Action::Lock));
    }

    #[test]
    fn hit_testing_resolves_tab_cells_and_header_buttons() {
        let mut app = App::test_fixture();
        let (_, _, hits) = render_current(&mut app);
        app.hits = hits;

        for tab in Tab::ALL {
            let hit = app
                .hits
                .iter()
                .find(|hit| hit.action == Action::SelectTab(tab))
                .unwrap_or_else(|| panic!("no hit for {tab:?}"));
            let x = (hit.rect.left + hit.rect.right) / 2;
            let y = (hit.rect.top + hit.rect.bottom) / 2;
            assert_eq!(app.hit_at(x, y), Some(Action::SelectTab(tab)));
        }

        for action in [Action::SettingsFolder, Action::Quit] {
            let hit = app
                .hits
                .iter()
                .find(|hit| hit.action == action)
                .unwrap_or_else(|| panic!("no hit for {action:?}"));
            let x = (hit.rect.left + hit.rect.right) / 2;
            let y = (hit.rect.top + hit.rect.bottom) / 2;
            assert_eq!(app.hit_at(x, y), Some(action));
        }
    }

    #[test]
    fn disk_panel_height_tracks_the_disk_count() {
        let mut app = App::test_fixture();
        app.tab = Tab::Disks;
        app.metrics.disks.clear();
        let empty = panel_height(&app);

        app.metrics.disks = vec![disk('C', "Test", Health::Ok)];
        assert_eq!(
            panel_height(&app),
            empty,
            "the panel clamps to one disk card"
        );
        let mut previous = panel_height(&app);

        for count in 2..=3 {
            app.metrics.disks = (0..count)
                .map(|index| {
                    let letter = (b'C' + index as u8) as char;
                    disk(letter, "Test", Health::Ok)
                })
                .collect();
            let height = panel_height(&app);
            assert!(height > previous, "{count} disks should be taller");
            previous = height;
        }

        app.metrics.disks = (0..3)
            .map(|index| disk((b'C' + index as u8) as char, "Test", Health::Ok))
            .collect();
        assert_eq!(panel_height(&app), 644);

        app.metrics.disks.push(disk('F', "Extra", Health::Ok));
        assert_eq!(
            panel_height(&app),
            644,
            "more than three disks must not grow the panel further"
        );

        let (_, _, hits) = render_current(&mut app);
        for index in 0..3 {
            assert!(
                has_action(&hits, Action::DiskHealth(index)),
                "disk {index} has no health hit"
            );
        }
    }

    #[test]
    fn tab_rail_moves_with_the_taskbar_edge() {
        let mut app = App::test_fixture();

        app.taskbar_edge = crate::win32::TaskbarEdge::Bottom;
        let (_, bottom_h, bottom_hits) = render_current(&mut app);
        let bottom = bottom_hits
            .iter()
            .find(|hit| hit.action == Action::SelectTab(Tab::Sleep))
            .expect("bottom tab hit");
        assert!(bottom.rect.top > bottom_h / 2);

        app.taskbar_edge = crate::win32::TaskbarEdge::Top;
        let (_, top_h, top_hits) = render_current(&mut app);
        let top = top_hits
            .iter()
            .find(|hit| hit.action == Action::SelectTab(Tab::Sleep))
            .expect("top tab hit");
        assert!(top.rect.top < top_h / 2);
    }

    #[test]
    fn theme_subviews_render_and_keep_their_actions() {
        let mut app = App::test_fixture();
        app.tab = Tab::Theme;
        app.theme_view = ThemeView::Location;
        let (_, _, location) = render_current(&mut app);
        assert!(has_action(&location, Action::CloseLocation));
        assert!(has_action(&location, Action::PickCity(0)));

        app.settings.theme.city = "Amman".into();
        app.settings.theme.latitude = Some(31.95);
        app.settings.theme.longitude = Some(35.91);
        app.theme_view = ThemeView::Main;
        let (_, _, shift) = render_current(&mut app);
        assert!(has_action(&shift, Action::ShiftLocation(-5)));
        assert!(has_action(&shift, Action::ShiftLocation(5)));

        app.theme_view = ThemeView::ThemeList;
        app.theme_files = vec![crate::app::ThemeFile {
            name: "Test theme".into(),
            path: "test.theme".into(),
            system: false,
        }];
        let (_, _, list) = render_current(&mut app);
        assert!(has_action(&list, Action::CloseThemeList));
        assert!(has_action(&list, Action::PickThemeFile(0)));
        assert!(has_action(&list, Action::PickThemeFile(1)));
    }
}
