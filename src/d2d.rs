use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::size_of;
use windows::core::PCWSTR;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
    D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_BITMAP_PROPERTIES, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, HBITMAP, HDC,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, DrawIconEx, UpdateLayeredWindow, DI_NORMAL, HICON, ULW_ALPHA,
};

#[derive(Clone)]
pub struct BgraImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>, // premultiplied BGRA
}

struct CachedSurface {
    mem_dc: HDC,
    bmp: HBITMAP,
    width: i32,
    height: i32,
}

impl Drop for CachedSurface {
    fn drop(&mut self) {
        unsafe {
            if !self.bmp.0.is_null() {
                let _ = DeleteObject(self.bmp);
            }
            if !self.mem_dc.0.is_null() {
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}

pub struct D2DContext {
    #[allow(dead_code)]
    pub d2d: ID2D1Factory,
    pub dwrite: IDWriteFactory,
    pub target: ID2D1DCRenderTarget,
    pub scale: f32,
    surfaces: RefCell<HashMap<isize, CachedSurface>>,
}

impl D2DContext {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let dpi = (GetDpiForSystem() as f32).max(96.0);
            let scale = dpi / 96.0;
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                .map_err(|e| format!("D2D1CreateFactory: {e}"))?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory: {e}"))?;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                ..Default::default()
            };
            let target = d2d
                .CreateDCRenderTarget(&props)
                .map_err(|e| format!("CreateDCRenderTarget: {e}"))?;
            Ok(Self {
                d2d,
                dwrite,
                target,
                scale,
                surfaces: RefCell::new(HashMap::new()),
            })
        }
    }

    pub fn px(&self, dip: i32) -> i32 {
        (dip as f32 * self.scale).round() as i32
    }

    pub fn make_format(
        &self,
        font: &str,
        size: f32,
        weight: FontWeight,
        align: TextAlign,
        wrap: bool,
    ) -> IDWriteTextFormat {
        let wide_font: Vec<u16> = font.encode_utf16().chain(std::iter::once(0)).collect();
        let locale: Vec<u16> = "zh-CN".encode_utf16().chain(std::iter::once(0)).collect();
        let w = match weight {
            FontWeight::Normal => DWRITE_FONT_WEIGHT_NORMAL,
            FontWeight::Medium => DWRITE_FONT_WEIGHT_MEDIUM,
            FontWeight::SemiBold => DWRITE_FONT_WEIGHT_SEMI_BOLD,
            FontWeight::Bold => DWRITE_FONT_WEIGHT_BOLD,
        };
        unsafe {
            let fmt = self
                .dwrite
                .CreateTextFormat(
                    PCWSTR(wide_font.as_ptr()),
                    None,
                    w,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    PCWSTR(locale.as_ptr()),
                )
                .expect("CreateTextFormat");
            let _ = fmt.SetTextAlignment(match align {
                TextAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                TextAlign::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = fmt.SetParagraphAlignment(if wrap {
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR
            } else {
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            });
            let _ = fmt.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });
            fmt
        }
    }

    pub fn measure_text(&self, text: &str, fmt: &IDWriteTextFormat, max_w: f32) -> (f32, f32) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            if let Ok(layout) = self.dwrite.CreateTextLayout(&wide, fmt, max_w, 100.0) {
                let mut m = Default::default();
                if layout.GetMetrics(&mut m).is_ok() {
                    return (m.widthIncludingTrailingWhitespace, m.height);
                }
            }
        }
        (text.chars().count() as f32 * 8.0, 16.0)
    }

    /// Render via offscreen premultiplied 32-bit DIB and commit with UpdateLayeredWindow.
    pub fn render_layered<F>(&self, hwnd: HWND, x: i32, y: i32, width: i32, height: i32, draw: F)
    where
        F: FnOnce(&ID2D1DCRenderTarget),
    {
        self.render_layered_alpha(hwnd, x, y, width, height, 255, draw);
    }

    /// Render via cached offscreen premultiplied 32-bit DIB with hardware master alpha (0..=255).
    pub fn render_layered_alpha<F>(
        &self,
        hwnd: HWND,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        master_alpha: u8,
        draw: F,
    ) where
        F: FnOnce(&ID2D1DCRenderTarget),
    {
        self.render_layered_fx(hwnd, x, y, width, height, master_alpha, 1.0, draw);
    }

    pub fn render_layered_fx<F>(
        &self,
        hwnd: HWND,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        master_alpha: u8,
        scale_factor: f32,
        draw: F,
    ) where
        F: FnOnce(&ID2D1DCRenderTarget),
    {
        if width <= 0 || height <= 0 {
            return;
        }
        unsafe {
            let screen_dc = GetDC(HWND::default());
            let key = hwnd.0 as isize;
            let mut cache = self.surfaces.borrow_mut();
            if cache.len() > 24 && !cache.contains_key(&key) {
                cache.clear();
            }

            let need_recreate = cache
                .get(&key)
                .map(|s| s.width != width || s.height != height)
                .unwrap_or(true);

            if need_recreate {
                let mem_dc: HDC = CreateCompatibleDC(screen_dc);
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: width,
                        biHeight: -height,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
                let bmp: HBITMAP =
                    match CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                        Ok(b) => b,
                        Err(_) => {
                            let _ = DeleteDC(mem_dc);
                            let _ = ReleaseDC(HWND::default(), screen_dc);
                            return;
                        }
                    };
                SelectObject(mem_dc, bmp);
                cache.insert(
                    key,
                    CachedSurface {
                        mem_dc,
                        bmp,
                        width,
                        height,
                    },
                );
            }

            let mem_dc = cache.get(&key).unwrap().mem_dc;

            let rect = RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            };
            if self.target.BindDC(mem_dc, &rect).is_ok() {
                self.target.BeginDraw();
                self.target.Clear(Some(&D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                }));
                if (scale_factor - 1.0).abs() > 0.001 {
                    let cx = (width as f32 / self.scale) * 0.5;
                    let cy = 0.0f32;
                    let m = Matrix3x2 {
                        M11: scale_factor,
                        M12: 0.0,
                        M21: 0.0,
                        M22: scale_factor,
                        M31: cx * (1.0 - scale_factor),
                        M32: cy * (1.0 - scale_factor),
                    };
                    self.target.SetTransform(&m);
                } else {
                    self.target.SetTransform(&Matrix3x2::identity());
                }
                draw(&self.target);
                self.target.SetTransform(&Matrix3x2::identity());
                let _ = self.target.EndDraw(None, None);
            }

            let dst_pt = POINT { x, y };
            let src_pt = POINT { x: 0, y: 0 };
            let sz = SIZE {
                cx: width,
                cy: height,
            };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: master_alpha,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                screen_dc,
                Some(&dst_pt),
                Some(&sz),
                mem_dc,
                Some(&src_pt),
                windows::Win32::Foundation::COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );

            let _ = ReleaseDC(HWND::default(), screen_dc);
        }
    }
}

/// Convert an HICON into premultiplied 32-bit BGRA pixels (32x32).
pub fn hicon_to_bgra(hicon: HICON, size: i32) -> Option<BgraImage> {
    if hicon.0.is_null() || size <= 0 {
        return None;
    }
    unsafe {
        let screen_dc = GetDC(HWND::default());
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(bmp) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(HWND::default(), screen_dc);
            return None;
        };
        let old = SelectObject(mem_dc, bmp);
        let total = (size * size * 4) as usize;
        std::ptr::write_bytes(bits as *mut u8, 0, total);
        let _ = DrawIconEx(mem_dc, 0, 0, hicon, size, size, 0, None, DI_NORMAL);

        let mut pixels = vec![0u8; total];
        std::ptr::copy_nonoverlapping(bits as *const u8, pixels.as_mut_ptr(), total);

        // Premultiply alpha (and handle legacy icons whose alpha channel is all 0)
        let any_alpha = pixels.chunks_exact(4).any(|p| p[3] != 0);
        for px in pixels.chunks_exact_mut(4) {
            if !any_alpha {
                if px[0] != 0 || px[1] != 0 || px[2] != 0 {
                    px[3] = 255;
                }
            } else {
                let a = px[3] as u16;
                px[0] = ((px[0] as u16 * a) / 255) as u8;
                px[1] = ((px[1] as u16 * a) / 255) as u8;
                px[2] = ((px[2] as u16 * a) / 255) as u8;
            }
        }

        SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(HWND::default(), screen_dc);

        Some(BgraImage {
            width: size as u32,
            height: size as u32,
            pixels,
        })
    }
}

/// Extract high-res shell icon for any file path (.exe / .dll / .ico / .lnk):
/// prefers `PrivateExtractIconsW` at the requested `size` (e.g. 48/64/96) and falls back to `SHGetFileInfoW`.
pub fn file_path_icon_bgra(path: &str, size: i32) -> Option<BgraImage> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        if wide.len() <= 260 {
            let mut path_arr = [0u16; 260];
            path_arr[..wide.len()].copy_from_slice(&wide);
            let mut hicon = HICON::default();
            let mut icon_id = 0u32;
            let n = windows::Win32::UI::WindowsAndMessaging::PrivateExtractIconsW(
                &path_arr,
                0,
                size,
                size,
                Some(std::slice::from_mut(&mut hicon)),
                Some(&mut icon_id),
                0,
            );
            if n > 0 && !hicon.0.is_null() {
                let img = hicon_to_bgra(hicon, size);
                let _ = DestroyIcon(hicon);
                if img.is_some() {
                    return img;
                }
            }
        }
        let mut sfi = SHFILEINFOW::default();
        let res = SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut sfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if res != 0 && !sfi.hIcon.0.is_null() {
            let img = hicon_to_bgra(sfi.hIcon, size);
            let _ = DestroyIcon(sfi.hIcon);
            return img;
        }
    }
    None
}

/// Decode encoded JPEG/PNG bytes (e.g. SMTC album cover) to premultiplied BGRA via Windows WIC.
pub fn decode_image_bytes_bgra(bytes: &[u8]) -> Option<BgraImage> {
    if bytes.is_empty() {
        return None;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = factory.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
        let mut w = 0u32;
        let mut h = 0u32;
        converter.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let stride = w * 4;
        let mut pixels = vec![0u8; (stride * h) as usize];
        converter.CopyPixels(std::ptr::null(), stride, &mut pixels).ok()?;
        Some(BgraImage {
            width: w,
            height: h,
            pixels,
        })
    }
}

pub fn draw_bgra_image(rt: &ID2D1DCRenderTarget, img: &BgraImage, rect: D2D_RECT_F) {
    if img.width == 0 || img.height == 0 || img.pixels.is_empty() {
        return;
    }
    unsafe {
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let sz = D2D_SIZE_U {
            width: img.width,
            height: img.height,
        };
        if let Ok(bmp) = rt.CreateBitmap(sz, Some(img.pixels.as_ptr() as *const _), img.width * 4, &props) {
            rt.DrawBitmap(
                &bmp,
                Some(&rect),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    }
}

#[derive(Clone, Copy)]
pub enum FontWeight {
    Normal,
    Medium,
    SemiBold,
    Bold,
}

#[derive(Clone, Copy)]
#[allow(dead_code)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

pub fn draw_rounded_box(
    rt: &ID2D1DCRenderTarget,
    rect: D2D_RECT_F,
    radius: f32,
    fill: D2D1_COLOR_F,
    border: Option<(D2D1_COLOR_F, f32)>,
) {
    unsafe {
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: radius,
            radiusY: radius,
        };
        if let Ok(brush) = rt.CreateSolidColorBrush(&fill, None) {
            rt.FillRoundedRectangle(&rr, &brush);
        }
        if let Some((bc, bw)) = border {
            if let Ok(brush) = rt.CreateSolidColorBrush(&bc, None) {
                rt.DrawRoundedRectangle(&rr, &brush, bw, None);
            }
        }
    }
}

pub fn draw_text(
    rt: &ID2D1DCRenderTarget,
    text: &str,
    fmt: &IDWriteTextFormat,
    rect: D2D_RECT_F,
    color: D2D1_COLOR_F,
) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        if let Ok(brush) = rt.CreateSolidColorBrush(&color, None) {
            rt.DrawText(
                &wide,
                fmt,
                &rect,
                &brush,
                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}

pub fn draw_circle(
    rt: &ID2D1DCRenderTarget,
    cx: f32,
    cy: f32,
    radius: f32,
    color: D2D1_COLOR_F,
) {
    unsafe {
        if let Ok(brush) = rt.CreateSolidColorBrush(&color, None) {
            let ellipse = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: radius,
                radiusY: radius,
            };
            rt.FillEllipse(&ellipse, &brush);
        }
    }
}

#[allow(dead_code)]
pub fn draw_toggle_switch(rt: &ID2D1DCRenderTarget, x: f32, y: f32, checked: bool) {
    draw_toggle_switch_t(rt, x, y, if checked { 1.0 } else { 0.0 });
}

pub fn draw_toggle_switch_t(rt: &ID2D1DCRenderTarget, x: f32, y: f32, t: f32) {
    let t = t.clamp(0.0, 1.0);
    let w = 34.0;
    let h = 18.0;
    let rect = D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    let track_alpha = 0.14 + (0.92 - 0.14) * t;
    let track_r = (255.0 + (245.0 - 255.0) * t) as u8;
    let track_g = (255.0 + (247.0 - 255.0) * t) as u8;
    let track_b = (255.0 + (250.0 - 255.0) * t) as u8;
    let border = if t < 0.95 {
        Some((rgba(255, 255, 255, 0.25 * (1.0 - t)), 1.0))
    } else {
        None
    };
    draw_rounded_box(rt, rect, 9.0, rgba(track_r, track_g, track_b, track_alpha), border);

    let knob_x = x + 9.0 + (w - 18.0) * t;
    let kr = (245.0 + (20.0 - 245.0) * t) as u8;
    let kg = (247.0 + (22.0 - 247.0) * t) as u8;
    let kb = (250.0 + (30.0 - 250.0) * t) as u8;
    let ka = 0.85 + 0.15 * t;
    draw_circle(rt, knob_x, y + 9.0, 6.5, rgba(kr, kg, kb, ka));
}

pub fn rect_contains(r: D2D_RECT_F, px: f32, py: f32) -> bool {
    px >= r.left && px <= r.right && py >= r.top && py <= r.bottom
}
