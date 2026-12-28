use std::mem::size_of;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, HBITMAP, HDC,
};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

pub struct D2DContext {
    pub d2d: ID2D1Factory,
    pub dwrite: IDWriteFactory,
    pub target: ID2D1DCRenderTarget,
}

impl D2DContext {
    pub fn new() -> Result<Self, String> {
        unsafe {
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
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let target = d2d
                .CreateDCRenderTarget(&props)
                .map_err(|e| format!("CreateDCRenderTarget: {e}"))?;
            Ok(Self {
                d2d,
                dwrite,
                target,
            })
        }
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
        if width <= 0 || height <= 0 {
            return;
        }
        unsafe {
            let screen_dc = GetDC(HWND::default());
            let mem_dc: HDC = CreateCompatibleDC(screen_dc);

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp: HBITMAP = match CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) => b,
                Err(_) => {
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(HWND::default(), screen_dc);
                    return;
                }
            };
            let old = SelectObject(mem_dc, bmp);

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
                draw(&self.target);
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
                SourceConstantAlpha: 255,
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

            SelectObject(mem_dc, old);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(HWND::default(), screen_dc);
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

pub fn draw_toggle_switch(rt: &ID2D1DCRenderTarget, x: f32, y: f32, checked: bool) {
    let w = 34.0;
    let h = 18.0;
    let rect = D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    if checked {
        draw_rounded_box(rt, rect, 9.0, rgba(245, 247, 250, 0.92), None);
        draw_circle(rt, x + w - 9.0, y + 9.0, 6.5, rgba(20, 22, 30, 1.0));
    } else {
        draw_rounded_box(
            rt,
            rect,
            9.0,
            rgba(255, 255, 255, 0.14),
            Some((rgba(255, 255, 255, 0.25), 1.0)),
        );
        draw_circle(rt, x + 9.0, y + 9.0, 6.5, rgba(245, 247, 250, 0.85));
    }
}

pub fn rect_contains(r: D2D_RECT_F, px: f32, py: f32) -> bool {
    px >= r.left && px <= r.right && py >= r.top && py <= r.bottom
}
