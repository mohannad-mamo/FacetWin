// SPDX-License-Identifier: GPL-3.0-or-later
// DirectComposition presenter for true Windows 11 Acrylic.
//
// The UI is still drawn by GDI into a 32bpp DIB. This module uploads that DIB
// to a Direct2D bitmap and presents it through a DirectComposition surface with
// a global opacity, so the DWM Desktop Acrylic material shows through.

use std::ffi::c_void;

use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_U, D2D_SIZE_U, D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, D2D1CreateDevice, ID2D1Bitmap, ID2D1Bitmap1,
    ID2D1Device, ID2D1DeviceContext,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_SINGLETHREADED, D3D11_SDK_VERSION,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice3, IDCompositionDesktopDevice, IDCompositionSurface,
    IDCompositionTarget, IDCompositionVisual, IDCompositionVisual2, IDCompositionVisual3,
};
use windows::Win32::Graphics::Dwm::{
    DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmExtendFrameIntoClientArea,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGIDevice3};
use windows::Win32::UI::Controls::MARGINS;
use windows::core::{BOOL, Interface};

pub struct Presenter {
    _d3d: ID3D11Device,
    _d2d: ID2D1Device,
    context: ID2D1DeviceContext,
    dcomp: IDCompositionDesktopDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual2,
    visual_content: IDCompositionVisual,
    surface: IDCompositionSurface,
    bitmap: Option<ID2D1Bitmap1>,
    needs_full: bool,
    width: u32,
    height: u32,
}

impl Drop for Presenter {
    fn drop(&mut self) {
        // SAFETY: COM call on interfaces owned by Presenter for its whole lifetime.
        unsafe {
            if let Ok(dxgi) = self._d3d.cast::<IDXGIDevice3>() {
                dxgi.Trim();
            }
        }
    }
}

impl Presenter {
    /// Ask the D3D runtime to release unused allocations. Called when the panel
    /// is hidden, after the composition surface has been unpainted.
    pub fn trim(&mut self) {
        // SAFETY: COM call on interfaces owned by Presenter for its whole lifetime.
        unsafe {
            if let Ok(dxgi) = self._d3d.cast::<IDXGIDevice3>() {
                dxgi.Trim();
            }
        }
    }
    pub fn new(hwnd: HWND, width: i32, height: i32, dark: bool) -> Option<Self> {
        // SAFETY: COM call on interfaces owned by Presenter for its whole lifetime.
        unsafe {
            let mut d3d = None;
            let mut context = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_SINGLETHREADED,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                Some(&mut context),
            )
            .ok()?;
            let d3d: ID3D11Device = d3d?;
            let context: ID3D11DeviceContext = context?;
            let dxgi: IDXGIDevice = d3d.cast().ok()?;
            let d2d = D2D1CreateDevice(&dxgi, None).ok()?;
            let d2d_context = d2d
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .ok()?;
            drop(context);

            // The DirectComposition device must know the D2D device so that
            // BeginDraw can return a D2D device context for the surface.
            let dcomp: IDCompositionDesktopDevice = DCompositionCreateDevice3(&d2d).ok()?;
            let target = dcomp.CreateTargetForHwnd(hwnd, false).ok()?;
            let visual = dcomp.CreateVisual().ok()?;
            let visual_content: IDCompositionVisual = visual.cast().ok()?;
            target.SetRoot(&visual_content).ok()?;
            if let Ok(visual3) = visual.cast::<IDCompositionVisual3>() {
                let _ = visual3.SetOpacity2(0.82);
            }

            let surface = dcomp
                .CreateSurface(
                    width as u32,
                    height as u32,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_ALPHA_MODE_PREMULTIPLIED,
                )
                .ok()?;
            visual_content.SetContent(&surface).ok()?;
            dcomp.Commit().ok()?;

            let backdrop = DWMSBT_TRANSIENTWINDOW;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &backdrop as *const _ as *const c_void,
                std::mem::size_of_val(&backdrop) as u32,
            );
            let dark_mode = BOOL(dark as i32);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark_mode as *const _ as *const c_void,
                std::mem::size_of_val(&dark_mode) as u32,
            );
            let corners = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corners as *const _ as *const c_void,
                std::mem::size_of_val(&corners) as u32,
            );
            let margins = MARGINS {
                cxLeftWidth: -1,
                cxRightWidth: -1,
                cyTopHeight: -1,
                cyBottomHeight: -1,
            };
            let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);

            Some(Self {
                _d3d: d3d,
                _d2d: d2d,
                context: d2d_context,
                dcomp,
                _target: target,
                _visual: visual,
                visual_content,
                surface,
                bitmap: None,
                needs_full: true,
                width: width as u32,
                height: height as u32,
            })
        }
    }

    /// Update the DWM dark-mode flag when the theme changes without
    /// recreating the composition device.
    pub fn set_dark(&self, hwnd: HWND, dark: bool) {
        let dark_mode = BOOL(dark as i32);
        // SAFETY: COM call on interfaces owned by Presenter for its whole lifetime.
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark_mode as *const _ as *const c_void,
                std::mem::size_of_val(&dark_mode) as u32,
            );
        }
    }

    pub fn matches(&self, width: i32, height: i32) -> bool {
        self.width == width as u32 && self.height == height as u32
    }

    pub fn resize(&mut self, width: i32, height: i32) {
        if self.matches(width, height) {
            return;
        }
        // SAFETY: COM call on interfaces owned by Presenter for its whole lifetime.
        unsafe {
            let Ok(surface) = self.dcomp.CreateSurface(
                width as u32,
                height as u32,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_ALPHA_MODE_PREMULTIPLIED,
            ) else {
                return;
            };
            if self.visual_content.SetContent(&surface).is_err() {
                return;
            }
            self.surface = surface;
            self.width = width as u32;
            self.height = height as u32;
            self.bitmap = None;
            self.needs_full = true;
            let _ = self.dcomp.Commit();
        }
    }

    /// True when the cached bitmap does not contain the current frame yet.
    /// The paint code uses this to force a full GDI redraw after a resize.
    pub fn needs_full(&self) -> bool {
        self.needs_full
    }

    pub fn present(&mut self, pixels: &[u8], width: i32, height: i32, dirty: Option<RECT>) {
        if !self.matches(width, height) {
            self.resize(width, height);
        }
        if width <= 0 || height <= 0 || pixels.len() < width as usize * height as usize * 4 {
            return;
        }

        let full = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        let update = if self.needs_full {
            full
        } else {
            dirty.unwrap_or(full)
        };
        let update = RECT {
            left: update.left.clamp(0, width),
            top: update.top.clamp(0, height),
            right: update.right.clamp(0, width),
            bottom: update.bottom.clamp(0, height),
        };
        if update.right <= update.left || update.bottom <= update.top {
            return;
        }

        // SAFETY: COM call on interfaces owned by Presenter for its whole lifetime.
        unsafe {
            if self.bitmap.is_none() {
                let properties = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_IGNORE,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                    ..Default::default()
                };
                let Ok(bitmap) = self.context.CreateBitmap(
                    D2D_SIZE_U {
                        width: width as u32,
                        height: height as u32,
                    },
                    None,
                    0,
                    &properties,
                ) else {
                    return;
                };
                self.bitmap = Some(bitmap);
            }
            let Some(bitmap) = self.bitmap.as_ref() else {
                return;
            };

            let row_bytes = width as usize * 4;
            let source_offset = update.top as usize * row_bytes + update.left as usize * 4;
            let source = pixels.as_ptr().add(source_offset);
            let dst = D2D_RECT_U {
                left: update.left as u32,
                top: update.top as u32,
                right: update.right as u32,
                bottom: update.bottom as u32,
            };
            if bitmap
                .CopyFromMemory(Some(&dst), source as *const c_void, row_bytes as u32)
                .is_err()
            {
                return;
            }

            let mut offset = POINT::default();
            let update_arg = if update == full {
                None
            } else {
                Some(&update as *const RECT)
            };
            let draw: ID2D1DeviceContext = match self.surface.BeginDraw(update_arg, &mut offset) {
                Ok(draw) => draw,
                Err(_) => return,
            };
            let clear = D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            };
            draw.Clear(Some(&clear));
            let transform = Matrix3x2::translation(
                (offset.x - update.left) as f32,
                (offset.y - update.top) as f32,
            );
            draw.SetTransform(&transform);
            let Ok(source) = bitmap.cast::<ID2D1Bitmap>() else {
                return;
            };
            draw.DrawBitmap(
                &source,
                None,
                1.0,
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
                None,
            );
            let _ = self.surface.EndDraw();
            let _ = self.dcomp.Commit();
            self.needs_full = false;
        }
    }
}
