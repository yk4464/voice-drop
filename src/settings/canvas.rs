use windows::{
    Win32::{
        Foundation::RECT,
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::HDC,
        },
    },
    core::{Result, w},
};

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub(super) fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

impl Rect {
    fn native(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.x + self.w,
            bottom: self.y + self.h,
        }
    }
    pub fn contains(self, x: f32, y: f32) -> bool {
        (self.x..self.x + self.w).contains(&x) && (self.y..self.y + self.h).contains(&y)
    }
    pub fn inset(self, d: f32) -> Self {
        rect(self.x + d, self.y + d, self.w - 2. * d, self.h - 2. * d)
    }
}

fn color(rgb: u32) -> D2D1_COLOR_F {
    let channel = |value: u32| (value & 255) as f32 / 255.;
    D2D1_COLOR_F {
        r: channel(rgb >> 16),
        g: channel(rgb >> 8),
        b: channel(rgb),
        a: 1.,
    }
}

#[derive(Clone, Copy)]
pub(super) enum Font {
    Heading,
    Brand,
    Body,
    Selected,
    Small,
    Button,
    Primary,
    Icon,
    Tool,
    Status,
    Detail,
    Time,
    Counter,
    Decimal,
    Mono,
    Tiny,
    Glyph,
    Value,
}

pub(super) struct Canvas {
    target: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    backdrop: ID2D1LinearGradientBrush,
    fonts: Vec<IDWriteTextFormat>,
}

impl Canvas {
    pub fn new() -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let target = factory.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                ..Default::default()
            })?;
            let brush = target.CreateSolidColorBrush(&color(0), None)?;
            let stops = target.CreateGradientStopCollection(
                &[
                    D2D1_GRADIENT_STOP {
                        position: 0.,
                        color: color(0x392726),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 0.55,
                        color: color(0x262124),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 1.,
                        color: color(0x222225),
                    },
                ],
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )?;
            let backdrop = target.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES::default(),
                None,
                &stops,
            )?;
            let writer: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut fonts = Vec::new();
            for (size, bold, centered, icon, wrap) in [
                (22., true, false, false, false),
                (19., true, false, false, false),
                (15., false, false, false, false),
                (15., true, false, false, false),
                (14., false, false, false, false),
                (14., false, true, false, false),
                (14., true, true, false, false),
                (17., false, true, true, false),
                (14., false, true, true, false),
                (13., false, false, false, true),
                (13., false, false, false, false),
                (13., false, false, false, false),
                (37., true, false, false, false),
                (23., false, false, false, false),
                (14., false, true, false, false),
                (12., false, true, false, false),
                (20., false, true, true, false),
                (17., true, false, false, false),
            ] {
                let font = writer.CreateTextFormat(
                    if icon {
                        w!("Segoe MDL2 Assets")
                    } else if fonts.len() == Font::Mono as usize {
                        w!("Consolas")
                    } else if matches!(size, 19. | 37. | 23.) {
                        w!("Segoe UI")
                    } else {
                        w!("Microsoft YaHei UI")
                    },
                    None,
                    if bold {
                        DWRITE_FONT_WEIGHT_SEMI_BOLD
                    } else {
                        DWRITE_FONT_WEIGHT_NORMAL
                    },
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("zh-CN"),
                )?;
                font.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                if centered {
                    font.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                } else if fonts.len() == Font::Time as usize {
                    font.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;
                }
                if !wrap {
                    font.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                }
                if !icon {
                    let ellipsis = writer.CreateEllipsisTrimmingSign(&font)?;
                    font.SetTrimming(
                        &DWRITE_TRIMMING {
                            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                            ..Default::default()
                        },
                        &ellipsis,
                    )?;
                }
                fonts.push(font);
            }
            Ok(Self {
                target,
                brush,
                backdrop,
                fonts,
            })
        }
    }

    pub fn begin(&self, dc: HDC, bounds: RECT, scale: f32, background: u32) -> Result<()> {
        unsafe {
            self.target.BindDC(dc, &bounds)?;
            self.target.SetDpi(scale * 96., scale * 96.);
            self.target
                .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            self.target.BeginDraw();
            // 绑定局部 DC 后仍按窗口的逻辑坐标绘制，边界对齐到物理像素。
            self.target
                .SetTransform(&windows_numerics::Matrix3x2::translation(
                    -(bounds.left as f32) / scale,
                    -(bounds.top as f32) / scale,
                ));
            self.target.Clear(Some(&color(background)));
        }
        Ok(())
    }

    pub fn end(&self) -> Result<()> {
        unsafe { self.target.EndDraw(None, None) }
    }

    pub fn clip(&self, area: Rect) {
        unsafe {
            self.target
                .PushAxisAlignedClip(&area.native(), D2D1_ANTIALIAS_MODE_ALIASED)
        }
    }

    pub fn unclip(&self) {
        unsafe { self.target.PopAxisAlignedClip() }
    }

    pub fn fill(&self, r: Rect, radius: f32, rgb: u32) {
        if r.w <= 0. || r.h <= 0. {
            return;
        }
        unsafe {
            self.brush.SetColor(&color(rgb));
            self.target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: r.native(),
                    radiusX: radius,
                    radiusY: radius,
                },
                &self.brush,
            );
        }
    }

    pub fn backdrop(&self, r: Rect) {
        unsafe {
            self.backdrop
                .SetStartPoint(windows_numerics::Vector2::new(r.x, r.y));
            self.backdrop
                .SetEndPoint(windows_numerics::Vector2::new(r.x + r.w, r.y + r.h));
            self.target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: r.native(),
                    radiusX: 15.,
                    radiusY: 15.,
                },
                &self.backdrop,
            );
        }
    }

    pub fn panel(&self, r: Rect, radius: f32, rgb: u32, edge: u32) {
        self.fill(r, radius, edge);
        self.fill(r.inset(1.), radius - 1., rgb);
    }

    pub fn text(&self, r: Rect, s: &str, font: Font, rgb: u32) {
        if s.is_empty() || r.w <= 0. || r.h <= 0. {
            return;
        }
        unsafe {
            self.brush.SetColor(&color(rgb));
            self.target.DrawText(
                &s.encode_utf16().collect::<Vec<_>>(),
                &self.fonts[font as usize],
                &r.native(),
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}
