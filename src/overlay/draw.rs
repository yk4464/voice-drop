use super::Phase;
use super::pill::{Button, HEIGHT, METER_WIDTH, Pill, WIDTH, ease};
use anyhow::{Result, ensure};
use std::ptr::null_mut;
use windows::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::{
    Direct2D::{Common::*, *},
    DirectWrite::*,
    Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
    Gdi::*,
};
use windows::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};
use windows::core::{Owned, w};
use windows_numerics::{Matrix3x2, Vector2};

const WHITE: u32 = 0xfff9f9f9;
const MUTED: u32 = 0xffa7a7a7;
const RED: u32 = 0xffff6650;

fn color(argb: u32) -> D2D1_COLOR_F {
    let [a, r, g, b] = argb.to_be_bytes();
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: a as f32 / 255.0,
    }
}

fn faded(argb: u32, opacity: f32) -> u32 {
    ((opacity * 255.0).round() as u32) << 24 | (argb & 0xffffff)
}

fn capsule(width: f32, height: f32, y: f32) -> D2D1_ROUNDED_RECT {
    let radius = height / 2.0;
    D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: -width / 2.0,
            right: width / 2.0,
            top: y - radius,
            bottom: y + radius,
        },
        radiusX: radius,
        radiusY: radius,
    }
}

// 分层窗口使用预乘 BGRA。顶行朝上的 DIB 由 Direct2D 和 UpdateLayeredWindow 直接共享。
struct Surface {
    dc: HDC,
    _bitmap: Owned<HBITMAP>,
    size: SIZE,
    #[cfg(test)]
    bits: *mut u8,
}

impl Surface {
    fn new(scale: f32) -> Result<Self> {
        let size = SIZE {
            cx: (WIDTH * scale).round() as i32,
            cy: (HEIGHT * scale).round() as i32,
        };
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size.cx,
                biHeight: -size.cy,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let mut bits = null_mut();
            let bitmap = Owned::new(CreateDIBSection(
                None,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                None,
                0,
            )?);
            let dc = CreateCompatibleDC(None);
            ensure!(!dc.is_invalid(), "无法创建录音条绘图环境。");
            let surface = Self {
                dc,
                _bitmap: bitmap,
                size,
                #[cfg(test)]
                bits: bits.cast(),
            };
            ensure!(
                !SelectObject(dc, (*surface._bitmap).into()).is_invalid(),
                "无法选入录音条位图。"
            );
            Ok(surface)
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // 必须先销毁选入位图的 DC，随后 Owned 才能释放位图。
        unsafe {
            let _ = DeleteDC(self.dc);
        }
    }
}

pub(super) struct Canvas {
    pub scale: f32,
    target: ID2D1DCRenderTarget,
    solid: ID2D1SolidColorBrush,
    gradient: ID2D1LinearGradientBrush,
    stroke: ID2D1StrokeStyle,
    writer: IDWriteFactory,
    clock: IDWriteTextFormat,
    message: IDWriteTextFormat,
    label: Option<IDWriteTextLayout>,
    label_width: f32,
    surface: Surface,
}

impl Canvas {
    pub fn new(scale: f32) -> Result<Self> {
        let surface = Surface::new(scale)?;
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let target = factory.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0 * scale,
                dpiY: 96.0 * scale,
                ..Default::default()
            })?;
            target.BindDC(
                surface.dc,
                &RECT {
                    right: surface.size.cx,
                    bottom: surface.size.cy,
                    ..Default::default()
                },
            )?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let solid = target.CreateSolidColorBrush(&color(WHITE), None)?;
            let stops = target.CreateGradientStopCollection(
                &[
                    D2D1_GRADIENT_STOP {
                        position: 0.0,
                        color: color(0xfb1c1c1f),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 1.0,
                        color: color(0xfb09090b),
                    },
                ],
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )?;
            let gradient = target.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: Vector2::new(0.0, -18.0),
                    endPoint: Vector2::new(0.0, 18.0),
                },
                None,
                &stops,
            )?;
            let stroke = factory.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    miterLimit: 10.0,
                    ..Default::default()
                },
                None,
            )?;
            let writer: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = |face: windows::core::PCWSTR, weight| -> Result<IDWriteTextFormat> {
                let font = writer.CreateTextFormat(
                    face,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    13.0,
                    w!("zh-CN"),
                )?;
                font.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                font.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                font.SetTrimming(
                    &DWRITE_TRIMMING {
                        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                        ..Default::default()
                    },
                    &writer.CreateEllipsisTrimmingSign(&font)?,
                )?;
                Ok(font)
            };
            let clock = format(w!("Segoe UI"), DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
            let message = format(w!("Microsoft YaHei UI"), DWRITE_FONT_WEIGHT_NORMAL)?;
            Ok(Self {
                scale,
                target,
                solid,
                gradient,
                stroke,
                writer,
                clock,
                message,
                label: None,
                label_width: 0.0,
                surface,
            })
        }
    }

    pub fn size(&self) -> SIZE {
        self.surface.size
    }

    #[cfg(test)]
    pub fn pixels(&self) -> Vec<u8> {
        let size = self.size();
        let mut pixels = unsafe {
            GdiFlush().ok().unwrap();
            std::slice::from_raw_parts(self.surface.bits, (size.cx * size.cy * 4) as usize).to_vec()
        };
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
            if let Some(alpha) = std::num::NonZeroU16::new(pixel[3] as u16) {
                for color in &mut pixel[..3] {
                    *color = ((*color as u16 * 255 + alpha.get() / 2) / alpha).min(255) as u8;
                }
            }
        }
        pixels
    }

    pub fn label(&mut self, text: &str, clock: bool) -> Result<f32> {
        let font = if clock { &self.clock } else { &self.message };
        let text: Vec<_> = text.encode_utf16().collect();
        unsafe {
            let layout = self.writer.CreateTextLayout(&text, font, 246.0, 32.0)?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics)?;
            self.label = Some(layout);
            self.label_width = metrics.width;
            Ok(metrics.width)
        }
    }

    pub fn clock(&mut self, second: u64) -> Result<()> {
        self.label(&format!("{:02}:{:02}", second / 60, second % 60), true)?;
        Ok(())
    }

    pub fn display(&self, hwnd: HWND, origin: POINT, alpha: f32) -> Result<()> {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (alpha * 255.0).round() as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&origin),
                Some(&self.surface.size),
                Some(self.surface.dc),
                Some(&POINT::default()),
                Default::default(),
                Some(&blend),
                ULW_ALPHA,
            )?;
        }
        Ok(())
    }

    fn paint(&self, argb: u32) -> &ID2D1SolidColorBrush {
        unsafe {
            self.solid.SetColor(&color(argb));
        }
        &self.solid
    }

    fn circle(&self, x: f32, y: f32, radius: f32, argb: u32) {
        let disc = D2D1_ELLIPSE {
            point: Vector2::new(x, y),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.target.FillEllipse(&disc, self.paint(argb));
        }
    }

    fn line(&self, start: (f32, f32), end: (f32, f32), argb: u32, width: f32) {
        unsafe {
            self.target.DrawLine(
                Vector2::new(start.0, start.1),
                Vector2::new(end.0, end.1),
                self.paint(argb),
                width,
                &self.stroke,
            );
        }
    }

    fn text(&self, x: f32, y: f32, opacity: f32) {
        if let Some(label) = &self.label {
            unsafe {
                self.target.DrawTextLayout(
                    Vector2::new(x, y - 16.0),
                    label,
                    self.paint(faded(WHITE, opacity)),
                    D2D1_DRAW_TEXT_OPTIONS_NO_SNAP,
                );
            }
        }
    }

    fn meter(&self, pill: &Pill, width: f32, x: f32) {
        let open = pill.open();
        if pill.measuring() {
            let hover = pill.highlight(Button::Toggle) * open;
            if hover > 0. {
                let press = pill.pressure(Button::Toggle);
                let bg = faded(WHITE, hover * (0.08 + press * 0.09));
                let cap = capsule(width.min(METER_WIDTH) - 3. - 4. * press, 32. - press, 0.);
                unsafe { self.target.FillRoundedRectangle(&cap, self.paint(bg)) };
            }
            let pause = pill.pause_icon.value.clamp(0., 1.);
            let recording = (1. - pause) * (1. - hover);
            if recording > 0. {
                let level = pill.bars[pill.bars.len() - 1].value;
                self.circle(x, 0., 5.2 + level * 1.8, faded(RED, 0.14 * recording));
                self.circle(x, 0., 3.15 + level * 0.7, faded(RED, recording));
            }
            // 暂停符号右侧的竖线从中点折出，连到左端形成继续图标。
            if recording < 1. {
                let play = pause * hover;
                let ink = faded(WHITE, 1. - recording);
                let left = x - 2. - 0.5 * play;
                let end = x + 2. - 4.5 * play;
                let tip = (x + 2. + 2. * play, 0.);
                let h = 3.5 + 0.5 * play;
                let stroke = 2. - 0.3 * play;
                self.line((left, -h), (left, h), ink, stroke);
                self.line((end, -h), tip, ink, stroke);
                self.line((end, h), tip, ink, stroke);
            }
        } else {
            self.circle(x, 0.0, 3.15, MUTED);
        }
        let last = pill.bars.len() - 1;
        let span = (width - 85.).max(0.);
        let gap = (span / last as f32).max(3.5);
        let middle = last as f32 / 2.;
        let fold = pill.folded();
        for (i, bar) in pill.bars.iter().enumerate() {
            // 两端先落下，中央最后收成九个圆点。即使没有声音，也能看到间距变化。
            let column = i as f32 - middle;
            let distance = column.abs();
            let settle = fold * fold + 2. * fold * (1. - fold) * distance / middle;
            let rest = column * 0.7 + column.clamp(-4., 4.) * 0.5;
            let offset = gap * (column + (rest - column) * fold);
            // 按离边缘的距离逐根隐去，完成录音时胶囊还会同时缩短。
            let visible = ease(1. + (span / 2. - offset.abs()) / gap);
            let dx = x + 13. + span / 2. + offset;
            let dy = 0.115 + 9.75 * bar.value.max(0.) * open * (1. - settle);
            let edge = i.min(last - i);
            let alpha = if edge < 3 {
                0.48 + 0.16 * edge as f32
            } else {
                1.0
            };
            let dim = if distance > 4. {
                ease((fold - edge as f32 * 0.09) / 0.56)
            } else {
                (0.22 + distance * 0.08) * settle
            };
            if dim >= 1. || visible <= 0. {
                continue;
            }
            let ink = faded(WHITE, alpha * open * visible * (1. - dim));
            self.line((dx, -dy), (dx, dy), ink, 2.12 + 0.5 * settle);
        }
        if width > 105.0 {
            self.text(
                width / 2.0 - 15.0 - self.label_width,
                -0.25,
                open * ease((width - 105.0) / 31.0),
            );
        }
    }

    fn status(&self, phase: Phase, x: f32) {
        match phase {
            Phase::Success => {
                self.line((x - 4.5, 0.0), (x - 1.3, 3.2), WHITE, 1.7);
                self.line((x - 1.3, 3.2), (x + 5.0, -3.3), WHITE, 1.7);
            }
            Phase::Cancel => {
                self.line((x - 3.0, -3.0), (x + 3.0, 3.0), MUTED, 1.55);
                self.line((x - 3.0, 3.0), (x + 3.0, -3.0), MUTED, 1.55);
            }
            Phase::Warning | Phase::Error => {
                let tint = if phase == Phase::Warning {
                    0xffffc079
                } else {
                    RED
                };
                self.line((x, -4.7), (x, 0.8), tint, 1.8);
                self.circle(x, 4.2, 1.0, tint);
            }
            _ => self.circle(x, 0.0, 3.1, MUTED),
        }
    }

    fn button(&self, pill: &Pill, button: Button) {
        let x = if button == Button::Finish {
            pill.offset()
        } else {
            -pill.offset()
        };
        let opacity = pill.reveal();
        let hover = pill.highlight(button);
        let press = pill.pressure(button);
        let brightness = (51. + 195. * hover - 58. * press).round() as u32;
        let fill = faded(brightness * 0x010101, opacity);
        // 底色渐变时在明暗交界切换图标，避免图标和底色一起过渡到相同的灰色。
        let ink = faded(if brightness >= 124 { 0xff131313 } else { WHITE }, opacity);
        self.circle(x, 0.0, 14. - 0.6 * press, fill);
        match button {
            Button::Finish => {
                self.line((x - 6.2, 0.0), (x - 1.9, 4.3), ink, 1.9);
                self.line((x - 1.9, 4.3), (x + 6.3, -4.2), ink, 1.9);
            }
            Button::Cancel => {
                self.line((x - 4.4, -4.4), (x + 4.4, 4.4), ink, 1.9);
                self.line((x - 4.4, 4.4), (x + 4.4, -4.4), ink, 1.9);
            }
            Button::Toggle => unreachable!("中段使用录音指示灯提示操作"),
        }
    }

    pub fn render(&self, pill: &Pill) -> Result<()> {
        let (width, height) = pill.outline();
        let pop = pill.pop.value;
        let target = &self.target;
        unsafe {
            target.BeginDraw();
            target.Clear(None);
            target.SetTransform(&Matrix3x2 {
                M11: pop,
                M22: pop,
                M31: WIDTH / 2.0,
                M32: HEIGHT / 2.0 + (1.0 - pop) * 24.0,
                ..Default::default()
            });
            for i in 0..7 {
                let extra = (i + 1) as f32 * 2.0;
                let shadow = capsule(width + extra, height + extra, 2.0 + i as f32 * 0.28);
                target.FillRoundedRectangle(&shadow, self.paint((19 - i * 3) << 24));
            }
            let body = capsule(width, height, 0.0);
            self.gradient
                .SetStartPoint(Vector2::new(0.0, -height / 2.0));
            self.gradient.SetEndPoint(Vector2::new(0.0, height / 2.0));
            target.FillRoundedRectangle(&body, &self.gradient);
            target.DrawRoundedRectangle(&body, self.paint(0x27ffffff), 0.75, None);
            let width = pill.width.value;
            let indicator = (17.0 - width / 2.0) * ease((width - 32.0) / 55.0);
            if pill.meter {
                self.meter(pill, width, indicator);
            } else {
                self.status(pill.phase, indicator + 1.0);
                if width > 58.0 {
                    let left = indicator + 12.0;
                    let clip = D2D_RECT_F {
                        left,
                        right: left + width - 41.0,
                        ..body.rect
                    };
                    target.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
                    self.text(
                        indicator + 14.0,
                        0.0,
                        ease((width - 58.0) / (self.label_width - 12.0).max(25.0)),
                    );
                    target.PopAxisAlignedClip();
                }
            }
            if pill.reveal() > 0.0 {
                self.button(pill, Button::Cancel);
                self.button(pill, Button::Finish);
            }
            target.EndDraw(None, None)?;
        }
        Ok(())
    }
}
