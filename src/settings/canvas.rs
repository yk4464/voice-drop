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

#[derive(Clone, Copy, Debug)]
pub(super) enum Font {
    Heading,
    Brand,
    Title,
    Body,
    Emphasis,
    Field,
    Button,
    Primary,
    Detail,
    Status,
    Time,
    Counter,
    Decimal,
    Mono,
    Tick,
    Icon,
    Tool,
    Glyph,
}

pub(super) struct Canvas {
    target: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    backdrop: std::cell::RefCell<ID2D1LinearGradientBrush>,
    backdrop_key: std::cell::Cell<Option<(bool, u32)>>,
    writer: IDWriteFactory,
    tabular: IDWriteTypography,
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
            let ui = w!("Microsoft YaHei UI");
            let latin = w!("Segoe UI");
            let mono = w!("Consolas");
            let icons = w!("Segoe MDL2 Assets");
            let regular = DWRITE_FONT_WEIGHT_NORMAL;
            let strong = DWRITE_FONT_WEIGHT_SEMI_BOLD;
            let left = DWRITE_TEXT_ALIGNMENT_LEADING;
            let center = DWRITE_TEXT_ALIGNMENT_CENTER;
            let right = DWRITE_TEXT_ALIGNMENT_TRAILING;
            let mut fonts = Vec::new();
            for (role, family, size, weight, align) in [
                (Font::Heading, ui, 20., strong, left),
                (Font::Brand, latin, 18., strong, left),
                (Font::Title, ui, 16., strong, left),
                (Font::Body, ui, 15., regular, left),
                (Font::Emphasis, ui, 15., strong, left),
                (Font::Field, ui, 14., regular, left),
                (Font::Button, ui, 14., regular, center),
                (Font::Primary, ui, 14., strong, center),
                (Font::Detail, ui, 13., regular, left),
                (Font::Status, ui, 13., regular, left),
                (Font::Time, latin, 14., regular, right),
                // Segoe UI 半粗体的 7 在启用等宽数字后仍然偏窄。
                (Font::Counter, latin, 38., regular, left),
                (Font::Decimal, latin, 22., regular, left),
                (Font::Mono, mono, 15., regular, center),
                (Font::Tick, mono, 13., regular, center),
                (Font::Icon, icons, 17., regular, center),
                (Font::Tool, icons, 14., regular, center),
                (Font::Glyph, icons, 20., regular, center),
            ] {
                debug_assert_eq!(role as usize, fonts.len());
                let font = writer.CreateTextFormat(
                    family,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("zh-CN"),
                )?;
                font.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                font.SetTextAlignment(align)?;
                if matches!(role, Font::Status) {
                    font.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, 20., 15.)?;
                } else {
                    font.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                }
                if matches!(role, Font::Counter | Font::Decimal) {
                    // 分秒和十分之一秒共用基线，不按各自字号垂直居中。
                    font.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, 54., 40.)?;
                }
                if !matches!(role, Font::Icon | Font::Tool | Font::Glyph) {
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
            let tabular = writer.CreateTypography()?;
            tabular.AddFontFeature(DWRITE_FONT_FEATURE {
                nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                parameter: 1,
            })?;
            Ok(Self {
                target,
                brush,
                backdrop: std::cell::RefCell::new(backdrop),
                backdrop_key: std::cell::Cell::new(Some((true, 0xff8067))),
                writer,
                tabular,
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
        self.fill_alpha(r, radius, rgb, 1.);
    }

    pub fn fill_alpha(&self, r: Rect, radius: f32, rgb: u32, alpha: f32) {
        if r.w <= 0. || r.h <= 0. || alpha <= 0. {
            return;
        }
        unsafe {
            let mut c = color(rgb);
            c.a = alpha.clamp(0., 1.);
            self.brush.SetColor(&c);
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

    pub fn set_backdrop(&self, dark: bool, accent: u32) -> Result<()> {
        if self.backdrop_key.get() == Some((dark, accent)) {
            return Ok(());
        }
        let palette = super::theme::mix;
        let stops_rgb = if !dark {
            [
                palette(0xffffff, accent, 0.16),
                palette(0xffffff, accent, 0.07),
                palette(0xf5f6fb, accent, 0.04),
            ]
        } else if accent == 0xff8067 {
            [0x392726, 0x262124, 0x222225]
        } else {
            [
                palette(0x252326, accent, 0.2),
                palette(0x222226, accent, 0.1),
                palette(0x1f2024, accent, 0.05),
            ]
        };
        unsafe {
            let stops = self.target.CreateGradientStopCollection(
                &[
                    D2D1_GRADIENT_STOP {
                        position: 0.,
                        color: color(stops_rgb[0]),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 0.55,
                        color: color(stops_rgb[1]),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 1.,
                        color: color(stops_rgb[2]),
                    },
                ],
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )?;
            let brush = self.target.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES::default(),
                None,
                &stops,
            )?;
            *self.backdrop.borrow_mut() = brush;
            self.backdrop_key.set(Some((dark, accent)));
        }
        Ok(())
    }

    pub fn backdrop(&self, r: Rect) {
        let backdrop = self.backdrop.borrow();
        unsafe {
            backdrop
                .SetStartPoint(windows_numerics::Vector2::new(r.x, r.y));
            backdrop
                .SetEndPoint(windows_numerics::Vector2::new(r.x + r.w, r.y + r.h));
            self.target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: r.native(),
                    radiusX: 15.,
                    radiusY: 15.,
                },
                &*backdrop,
            );
        }
    }

    pub fn panel(&self, r: Rect, radius: f32, rgb: u32, edge: u32) {
        self.fill(r, radius, edge);
        self.fill(r.inset(1.), radius - 1., rgb);
    }

    // 动态数字用同一个布局测量和绘制，避免按字符数猜宽度或重复排版。
    pub fn text_with_width(&self, r: Rect, s: &str, font: Font, rgb: u32) -> Result<f32> {
        if s.is_empty() || r.w <= 0. || r.h <= 0. {
            return Ok(0.);
        }
        let (layout, width) = self.layout(r, s, font)?;
        unsafe {
            self.brush.SetColor(&color(rgb));
            self.target.DrawTextLayout(
                windows_numerics::Vector2::new(r.x, r.y),
                &layout,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }
        Ok(width)
    }

    pub fn width(&self, s: &str, font: Font) -> Result<f32> {
        let (_, width) = self.layout(rect(0., 0., 1024., 64.), s, font)?;
        Ok(width)
    }

    fn layout(&self, r: Rect, s: &str, font: Font) -> Result<(IDWriteTextLayout, f32)> {
        unsafe {
            let text: Vec<_> = s.encode_utf16().collect();
            let layout =
                self.writer
                    .CreateTextLayout(&text, &self.fonts[font as usize], r.w, r.h)?;
            if matches!(font, Font::Counter | Font::Decimal | Font::Time) {
                layout.SetTypography(
                    &self.tabular,
                    DWRITE_TEXT_RANGE {
                        startPosition: 0,
                        length: text.len() as u32,
                    },
                )?;
            }
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics)?;
            Ok((layout, metrics.width))
        }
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
