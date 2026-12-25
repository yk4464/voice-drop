use super::Phase;
#[cfg(test)]
use super::pill::{Button, METER_WIDTH};
use super::pill::{HEIGHT, Pill, WIDTH, ease};
use super::view::{
    Control, Layout, LayoutKind, LevelHealth, Rect, Tone, View, constant_alpha, level_health,
    pop_button_label,
};
use crate::config::OverlayStyle;
use anyhow::{Result, ensure};
use std::cell::Cell;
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
#[cfg(test)]
const MUTED: u32 = 0xffa7a7a7;
#[cfg(test)]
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

#[cfg(test)]
fn faded(argb: u32, opacity: f32) -> u32 {
    ((opacity * 255.0).round() as u32) << 24 | (argb & 0xffffff)
}

#[cfg(test)]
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
    fn with_pixels(px_w: i32, px_h: i32) -> Result<Self> {
        let size = SIZE {
            cx: px_w.max(1),
            cy: px_h.max(1),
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
    pub opacity: f32,
    pub last_source_alpha: Cell<u8>,
    factory: ID2D1Factory,
    target: ID2D1DCRenderTarget,
    solid: ID2D1SolidColorBrush,
    gradient: ID2D1LinearGradientBrush,
    light_gradient: ID2D1LinearGradientBrush,
    stroke: ID2D1StrokeStyle,
    writer: IDWriteFactory,
    clock: IDWriteTextFormat,
    message: IDWriteTextFormat,
    sub_font: IDWriteTextFormat,
    timer_small: IDWriteTextFormat,
    badge_font: IDWriteTextFormat,
    pop_title: IDWriteTextFormat,
    pop_btn: IDWriteTextFormat,
    pop_label: IDWriteTextFormat,
    label: Option<IDWriteTextLayout>,
    label_width: f32,
    surface: Surface,
}

impl Canvas {
    pub fn new(scale: f32) -> Result<Self> {
        Self::build(
            scale,
            (WIDTH * scale).round() as i32,
            (HEIGHT * scale).round() as i32,
        )
    }

    fn build(scale: f32, px_w: i32, px_h: i32) -> Result<Self> {
        let surface = Surface::with_pixels(px_w, px_h)?;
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
            let light_stops = target.CreateGradientStopCollection(
                &[
                    D2D1_GRADIENT_STOP {
                        position: 0.0,
                        color: color(0xfbfafafc),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 1.0,
                        color: color(0xf8f6f6f8),
                    },
                ],
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )?;
            let light_gradient = target.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: Vector2::new(0.0, 0.0),
                    endPoint: Vector2::new(0.0, 40.0),
                },
                None,
                &light_stops,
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
            let format =
                |face: windows::core::PCWSTR, weight, size: f32| -> Result<IDWriteTextFormat> {
                    let font = writer.CreateTextFormat(
                        face,
                        None,
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size,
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
            let clock = format(w!("Segoe UI"), DWRITE_FONT_WEIGHT_SEMI_BOLD, 13.0)?;
            let message = format(w!("Microsoft YaHei UI"), DWRITE_FONT_WEIGHT_NORMAL, 13.0)?;
            let sub_font = format(w!("Microsoft YaHei UI"), DWRITE_FONT_WEIGHT_NORMAL, 11.0)?;
            let timer_small = format(w!("Segoe UI"), DWRITE_FONT_WEIGHT_SEMI_BOLD, 11.5)?;
            let badge_font = format(w!("Segoe UI"), DWRITE_FONT_WEIGHT_SEMI_BOLD, 11.0)?;
            let pop_title = format(w!("Microsoft YaHei UI"), DWRITE_FONT_WEIGHT_SEMI_BOLD, 13.0)?;
            let pop_btn = format(w!("Microsoft YaHei UI"), DWRITE_FONT_WEIGHT_MEDIUM, 11.5)?;
            let pop_label = format(w!("Microsoft YaHei UI"), DWRITE_FONT_WEIGHT_NORMAL, 11.0)?;
            Ok(Self {
                scale,
                opacity: 1.0,
                last_source_alpha: Cell::new(255),
                factory,
                target,
                solid,
                gradient,
                light_gradient,
                stroke,
                writer,
                clock,
                message,
                sub_font,
                timer_small,
                badge_font,
                pop_title,
                pop_btn,
                pop_label,
                label: None,
                label_width: 0.0,
                surface,
            })
        }
    }

    #[cfg(test)]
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

    pub fn ensure_size(&mut self, logical_w: f32, logical_h: f32, scale: f32) -> Result<()> {
        let px_w = (logical_w * scale).round().max(1.0) as i32;
        let px_h = (logical_h * scale).round().max(1.0) as i32;
        if (self.scale - scale).abs() > 0.0001 {
            let opacity = self.opacity;
            *self = Self::build(scale, px_w, px_h)?;
            self.opacity = opacity;
        } else if self.surface.size.cx != px_w || self.surface.size.cy != px_h {
            let surface = Surface::with_pixels(px_w, px_h)?;
            unsafe {
                self.target.BindDC(
                    surface.dc,
                    &RECT {
                        left: 0,
                        top: 0,
                        right: surface.size.cx,
                        bottom: surface.size.cy,
                    },
                )?;
            }
            self.surface = surface;
        }
        Ok(())
    }

    pub fn display(&self, hwnd: HWND, origin: POINT, alpha: f32) -> Result<()> {
        let source_alpha = constant_alpha(self.opacity, alpha);
        self.last_source_alpha.set(source_alpha);
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: source_alpha,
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

    #[cfg(test)]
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

    #[cfg(test)]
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

    #[cfg(test)]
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

    #[cfg(test)]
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

    #[cfg(test)]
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Align {
    Left,
    Center,
}

fn rgba(rgb: u32, a: f32) -> u32 {
    ((a.clamp(0.0, 1.0) * 255.0).round() as u32) << 24 | (rgb & 0x00ff_ffff)
}

fn shade(rgb: u32, factor: f32) -> u32 {
    let scale = |v: u32| {
        let v = v as f32;
        if factor <= 1.0 {
            (v * factor).round().clamp(0.0, 255.0) as u32
        } else {
            (v + (255.0 - v) * (factor - 1.0)).round().clamp(0.0, 255.0) as u32
        }
    };
    (scale((rgb >> 16) & 0xff) << 16) | (scale((rgb >> 8) & 0xff) << 8) | scale(rgb & 0xff)
}

fn luminance(rgb: u32) -> f32 {
    let r = ((rgb >> 16) & 0xff) as f32 / 255.0;
    let g = ((rgb >> 8) & 0xff) as f32 / 255.0;
    let b = (rgb & 0xff) as f32 / 255.0;
    0.299 * r + 0.587 * g + 0.114 * b
}

fn on_accent(accent: u32) -> u32 {
    if luminance(accent) > 0.58 {
        0x1e1e22
    } else {
        0xffffff
    }
}

fn rounded(rect: Rect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: rect.x,
            top: rect.y,
            right: rect.right(),
            bottom: rect.bottom(),
        },
        radiusX: radius.max(0.0),
        radiusY: radius.max(0.0),
    }
}

fn perceptual_level(peak: f32) -> f32 {
    let p = if peak.is_finite() { peak.max(0.0) } else { 0.0 };
    if p <= 0.0005 {
        return 0.0;
    }
    let db = 20.0 * p.max(0.00001).log10();
    ((db + 52.0) / 52.0).clamp(0.0, 1.0).powf(1.2)
}

struct Palette {
    dark: bool,
    accent: u32,
    ink_base: u32,
    ink: u32,
    muted: u32,
    red: u32,
    overload: u32,
    amber: u32,
    amber_text: u32,
    green: u32,
    low: u32,
    knob_bg: u32,
}

impl Palette {
    fn new(dark: bool, accent: u32) -> Self {
        if dark {
            Self {
                dark: true,
                accent,
                ink_base: 0xffffff,
                ink: 0xf5f5f7,
                muted: 0xa8a8b4,
                red: 0xff5c49,
                overload: 0xff3b30,
                amber: 0xffc069,
                amber_text: 0xffc069,
                green: 0x32d74b,
                low: 0x8d93a6,
                knob_bg: 0x1c1c22,
            }
        } else {
            Self {
                dark: false,
                accent,
                ink_base: 0x1e1e22,
                ink: 0x1e1e22,
                muted: 0x5d5d68,
                red: 0xe03528,
                overload: 0xd70015,
                amber: 0xe08a00,
                amber_text: 0xa86200,
                green: 0x1ea84a,
                low: 0x9aa0ae,
                knob_bg: 0xf6f6f8,
            }
        }
    }

    fn health_rgb(&self, health: LevelHealth) -> u32 {
        match health {
            LevelHealth::Low => self.low,
            LevelHealth::Normal => self.green,
            LevelHealth::Overload => self.overload,
        }
    }
}

impl Canvas {
    pub fn render_view(
        &mut self,
        view: &View,
        pill: &Pill,
        layout: &Layout,
        now: f64,
        message: &str,
    ) -> Result<()> {
        self.ensure_size(layout.win_w, layout.win_h, self.scale)?;
        let palette = Palette::new(view.dark, view.accent);
        unsafe {
            self.target.BeginDraw();
            self.target.Clear(None);
            self.target.SetTransform(&Matrix3x2 {
                M11: 1.0,
                M22: 1.0,
                ..Default::default()
            });
        }
        match layout.kind {
            LayoutKind::Popover => {
                if let Some(spec) = &view.popover {
                    self.paint_popover(view, layout, spec, &palette);
                }
            }
            LayoutKind::Dot => self.paint_dot(view, pill, layout, now, &palette),
            LayoutKind::Pill(style) => {
                self.paint_pill_view(view, pill, layout, style, now, message, &palette)
            }
        }
        unsafe {
            self.target.EndDraw(None, None)?;
        }
        Ok(())
    }

    fn fill_rr(&self, rect: Rect, radius: f32, argb: u32) {
        unsafe {
            self.target
                .FillRoundedRectangle(&rounded(rect, radius), self.paint(argb));
        }
    }

    fn stroke_rr(&self, rect: Rect, radius: f32, argb: u32, width: f32) {
        unsafe {
            self.target
                .DrawRoundedRectangle(&rounded(rect, radius), self.paint(argb), width, None);
        }
    }

    fn ring(&self, x: f32, y: f32, r: f32, argb: u32, width: f32) {
        unsafe {
            self.target.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: Vector2::new(x, y),
                    radiusX: r,
                    radiusY: r,
                },
                self.paint(argb),
                width,
                None,
            );
        }
    }

    /// 用一条连续路径描边圆弧（圆帽连接），避免多段直线拼接产生粗细接缝。
    #[allow(clippy::too_many_arguments)]
    fn arc(&self, cx: f32, cy: f32, r: f32, start_deg: f32, sweep_deg: f32, argb: u32, width: f32) {
        if sweep_deg.abs() < 0.05 || r <= 0.0 {
            return;
        }
        let sweep = sweep_deg.clamp(-359.4, 359.4);
        unsafe {
            let Ok(geom) = self.factory.CreatePathGeometry() else {
                return;
            };
            let Ok(sink) = geom.Open() else {
                return;
            };
            let pt_at = |deg: f32| {
                let rad = (deg as f64 * std::f64::consts::PI / 180.0) as f32;
                Vector2::new(cx + r * rad.cos(), cy + r * rad.sin())
            };
            sink.BeginFigure(pt_at(start_deg), D2D1_FIGURE_BEGIN_HOLLOW);
            let steps = ((sweep.abs() / 170.0).ceil() as usize).max(1);
            for i in 1..=steps {
                let a = start_deg + sweep * (i as f32 / steps as f32);
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: pt_at(a),
                    size: D2D_SIZE_F {
                        width: r,
                        height: r,
                    },
                    rotationAngle: 0.0,
                    sweepDirection: if sweep >= 0.0 {
                        D2D1_SWEEP_DIRECTION_CLOCKWISE
                    } else {
                        D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE
                    },
                    arcSize: if sweep.abs() / steps as f32 > 180.0 {
                        D2D1_ARC_SIZE_LARGE
                    } else {
                        D2D1_ARC_SIZE_SMALL
                    },
                });
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            if sink.Close().is_ok() {
                self.target
                    .DrawGeometry(&geom, self.paint(argb), width, &self.stroke);
            }
        }
    }

    fn fill_poly(&self, pts: &[(f32, f32)], argb: u32) {
        if pts.len() < 3 {
            return;
        }
        unsafe {
            let Ok(geom) = self.factory.CreatePathGeometry() else {
                return;
            };
            let Ok(sink) = geom.Open() else {
                return;
            };
            sink.BeginFigure(Vector2::new(pts[0].0, pts[0].1), D2D1_FIGURE_BEGIN_FILLED);
            let rest: Vec<Vector2> = pts[1..].iter().map(|&(x, y)| Vector2::new(x, y)).collect();
            sink.AddLines(&rest);
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_ok() {
                self.target.FillGeometry(&geom, self.paint(argb), None);
            }
        }
    }

    fn draw_text(
        &self,
        text: &str,
        format: &IDWriteTextFormat,
        box_rect: Rect,
        align: Align,
        rgb: u32,
        a: f32,
    ) {
        if box_rect.w < 2.0 || box_rect.h < 2.0 || text.is_empty() || a <= 0.001 {
            return;
        }
        unsafe {
            let ta = match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            };
            let _ = format.SetTextAlignment(ta);
            let wide: Vec<u16> = text.encode_utf16().collect();
            let h = box_rect.h.max(20.0);
            if let Ok(layout) = self.writer.CreateTextLayout(&wide, format, box_rect.w, h) {
                let clip = D2D_RECT_F {
                    left: box_rect.x,
                    top: box_rect.y,
                    right: box_rect.right(),
                    bottom: box_rect.bottom(),
                };
                self.target
                    .PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
                self.target.DrawTextLayout(
                    Vector2::new(box_rect.x, box_rect.center_y() - h / 2.0),
                    &layout,
                    self.paint(rgba(rgb, a)),
                    D2D1_DRAW_TEXT_OPTIONS_NO_SNAP,
                );
                self.target.PopAxisAlignedClip();
            }
        }
    }

    fn shadow_card(&self, rect: Rect, radius: f32, pal: &Palette) {
        for i in 0..6 {
            let extra = (i + 1) as f32 * 2.2;
            let spread = Rect::new(
                rect.x - extra / 2.0,
                rect.y - extra / 2.0 + 2.0 + i as f32 * 0.45,
                rect.w + extra,
                rect.h + extra,
            );
            let a = if pal.dark {
                0.07 - i as f32 * 0.01
            } else {
                0.045 - i as f32 * 0.006
            };
            self.fill_rr(spread, radius + extra / 2.0, rgba(0x000000, a));
        }
    }

    fn card_body(&self, rect: Rect, radius: f32, border: u32, pal: &Palette) {
        unsafe {
            let brush = if pal.dark {
                self.gradient.SetStartPoint(Vector2::new(0.0, rect.y));
                self.gradient.SetEndPoint(Vector2::new(0.0, rect.bottom()));
                &self.gradient
            } else {
                self.light_gradient.SetStartPoint(Vector2::new(0.0, rect.y));
                self.light_gradient
                    .SetEndPoint(Vector2::new(0.0, rect.bottom()));
                &self.light_gradient
            };
            self.target
                .FillRoundedRectangle(&rounded(rect, radius), brush);
        }
        self.stroke_rr(rect, radius, border, 1.0);
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_pill_view(
        &self,
        view: &View,
        pill: &Pill,
        layout: &Layout,
        style: OverlayStyle,
        now: f64,
        message: &str,
        pal: &Palette,
    ) {
        let is_standard = style == OverlayStyle::Standard;
        self.shadow_card(layout.capsule, layout.radius, pal);
        let peak_for_health = if view.audio_status_set {
            view.mic_peak.max(view.sys_peak)
        } else {
            view.mic_peak
        };
        let overload =
            view.audio_status_set && level_health(peak_for_health) == LevelHealth::Overload;
        let border = if overload {
            rgba(pal.overload, 0.7)
        } else if pal.dark {
            rgba(0xffffff, 0.16)
        } else {
            rgba(0x1e1e22, 0.15)
        };
        self.card_body(layout.capsule, layout.radius, border, pal);

        unsafe {
            self.target.PushAxisAlignedClip(
                &D2D_RECT_F {
                    left: layout.capsule.x,
                    top: layout.capsule.y,
                    right: layout.capsule.right(),
                    bottom: layout.capsule.bottom(),
                },
                D2D1_ANTIALIAS_MODE_ALIASED,
            );
        }

        if pill.meter {
            self.paint_meter_row(view, pill, layout, is_standard, now, pal);
        } else {
            self.paint_status_row(pill, layout, now, message, pal);
        }

        if let Some((srect, sub)) = &layout.subtitle {
            let fade = if matches!(layout.kind, LayoutKind::Pill(_)) && pill.measuring() {
                1.0 - ease(layout.reveal)
            } else {
                1.0
            };
            if fade > 0.01 && layout.extra_h > 3.0 {
                let now_f = now as f32;
                let breath: f32 = if sub.tone == Tone::Silent {
                    0.68 + 0.32 * (0.5 + 0.5 * (now_f * 2.6).sin())
                } else {
                    1.0
                };
                let a = fade * breath;
                let (dot_rgb, text_rgb) = match sub.tone {
                    Tone::Silent => (pal.amber, pal.amber_text),
                    Tone::MicOff => (pal.overload, pal.amber_text),
                    Tone::Muted => (pal.accent, pal.muted),
                };
                self.circle(srect.x - 7.5, srect.center_y(), 2.4, rgba(dot_rgb, fade));
                self.draw_text(&sub.text, &self.sub_font, *srect, Align::Left, text_rgb, a);
            }
        }

        if layout.reveal > 0.01 && pill.measuring() {
            let alpha = ease(layout.reveal);
            let on_accent_rgb = on_accent(pal.accent);
            for control in [
                Control::Cancel,
                Control::Marker,
                Control::Restart,
                Control::Reroute,
                Control::Finish,
            ] {
                if let Some((rect, _)) = layout.hit_rect(control) {
                    let hot = view.hot == Some(control) && layout.reveal > 0.55;
                    let press = view.pressed == Some(control) && hot;
                    let cx = rect.center_x();
                    let cy = rect.center_y();
                    let r = layout.toolbar_btn_d / 2.0 - if press { 1.2 } else { 0.0 };
                    let fill = if hot {
                        rgba(pal.accent, alpha)
                    } else {
                        rgba(pal.ink_base, (if pal.dark { 0.09 } else { 0.07 }) * alpha)
                    };
                    self.circle(cx, cy, r, fill);
                    let icon_rgb = if hot { on_accent_rgb } else { pal.ink };
                    let icon_scale = if is_standard { 1.0 } else { 0.86 };
                    self.draw_icon(
                        control,
                        cx,
                        cy,
                        icon_scale,
                        icon_rgb,
                        alpha,
                        if hot { pal.accent } else { pal.knob_bg },
                    );
                }
            }
        }

        unsafe {
            self.target.PopAxisAlignedClip();
        }

        if let Some((bubble, text)) = &layout.tooltip {
            self.fill_rr(*bubble, 8.0, rgba(0x24242c, 0.96));
            self.stroke_rr(*bubble, 8.0, rgba(0xffffff, 0.14), 0.75);
            self.draw_text(text, &self.sub_font, *bubble, Align::Center, 0xf7f7fa, 1.0);
        }
    }

    fn paint_meter_row(
        &self,
        view: &View,
        pill: &Pill,
        layout: &Layout,
        is_standard: bool,
        now: f64,
        pal: &Palette,
    ) {
        let (dx, dy) = layout.dot_pos;
        if pill.measuring() && pill.can_pause && view.hot == Some(Control::Toggle) {
            self.fill_rr(
                layout.meter_rect,
                layout.meter_h / 2.0 - 2.0,
                rgba(pal.ink_base, 0.08),
            );
        }

        let peak_mic = view.mic_peak.max(0.0);
        let peak_sys = view.sys_peak.max(0.0);
        let overall = if view.audio_status_set {
            peak_mic.max(peak_sys)
        } else {
            peak_mic
        };

        if !pill.measuring() {
            self.circle(dx, dy, 3.0, rgba(pal.muted, 0.9));
        } else if view.hot == Some(Control::Toggle) && pill.can_pause {
            // 悬停可暂停时给出明确的暂停/继续图标反馈，平时保持录音红点。
            if pill.paused {
                self.fill_poly(
                    &[(dx - 3.0, dy - 4.4), (dx + 4.6, dy), (dx - 3.0, dy + 4.4)],
                    rgba(pal.accent, 1.0),
                );
            } else {
                self.line(
                    (dx - 2.0, dy - 3.6),
                    (dx - 2.0, dy + 3.6),
                    rgba(pal.red, 1.0),
                    2.1,
                );
                self.line(
                    (dx + 2.0, dy - 3.6),
                    (dx + 2.0, dy + 3.6),
                    rgba(pal.red, 1.0),
                    2.1,
                );
            }
        } else if pill.paused {
            self.circle(dx, dy, 3.6, rgba(pal.accent, 1.0));
        } else {
            let dot_rgb = if level_health(overall) == LevelHealth::Overload {
                pal.overload
            } else {
                pal.red
            };
            let level = (pill.bars[pill.bars.len() / 2].value).clamp(0.0, 1.0);
            self.circle(dx, dy, 5.8 + level * 1.2, rgba(dot_rgb, 0.14));
            self.circle(dx, dy, 3.3 + level * 0.8, rgba(dot_rgb, 1.0));
        }

        if let Some(bars) = layout.level_bars {
            for (i, (lx, ly)) in bars.iter().enumerate() {
                let p = if i == 0 { peak_mic } else { peak_sys };
                let health = level_health(p);
                let rgb = if view.audio_status_set {
                    pal.health_rgb(health)
                } else {
                    pal.accent
                };
                self.line((*lx, ly - 7.0), (*lx, ly + 7.0), rgba(pal.muted, 0.2), 2.3);
                let half = 1.1 + 5.9 * perceptual_level(p);
                self.line((*lx, ly - half), (*lx, ly + half), rgba(rgb, 0.95), 2.3);
            }
        }

        // 波形柱
        let n = if is_standard { 19 } else { 9 };
        let span = layout.bars_rect.w.max(4.0);
        let gap = span / (n - 1) as f32;
        let bar_rgb = if !pill.measuring() {
            pal.muted
        } else if level_health(overall) == LevelHealth::Overload {
            pal.overload
        } else if view.audio_status_set {
            match level_health(overall) {
                LevelHealth::Low => pal.low,
                LevelHealth::Normal => pal.health_rgb(LevelHealth::Normal),
                LevelHealth::Overload => pal.overload,
            }
        } else {
            pal.ink
        };
        let fold_dim = if pill.measuring() {
            1.0
        } else {
            (1.0 - pill.folded()).max(0.15)
        };
        for i in 0..n {
            let idx = i * 18 / (n - 1);
            let value = pill.bars[idx].value.clamp(0.0, 1.0) * fold_dim;
            let half_h = (if is_standard { 11.5 } else { 8.5 }) * value + 1.05;
            let x = layout.bars_rect.x + i as f32 * gap;
            let mid = (n as f32 - 1.0) / 2.0;
            let dist = ((i as f32 - mid).abs() / mid).clamp(0.0, 1.0);
            let alpha = 1.0 - 0.48 * dist * dist;
            self.line(
                (x, layout.dot_pos.1 - half_h),
                (x, layout.dot_pos.1 + half_h),
                rgba(bar_rgb, alpha),
                if is_standard { 2.2 } else { 2.1 },
            );
        }

        if let Some(brect) = layout.badge {
            let flash = if now < view.marker_flash_until {
                ((view.marker_flash_until - now) / 0.6).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            self.paint_marker_badge(view, brect, flash, pal);
        }

        let timer_text = format!("{:02}:{:02}", pill.second / 60, pill.second % 60);
        let font = if is_standard {
            &self.clock
        } else {
            &self.timer_small
        };
        self.draw_text(
            &timer_text,
            font,
            layout.timer_rect,
            Align::Left,
            if pill.paused { pal.amber_text } else { pal.ink },
            1.0,
        );
    }

    fn paint_marker_badge(&self, view: &View, brect: Rect, flash: f32, pal: &Palette) {
        self.fill_rr(brect, brect.h / 2.0, rgba(pal.accent, 0.18 + 0.38 * flash));
        if flash > 0.01 {
            let grow = (1.0 - flash) * 5.0;
            self.stroke_rr(
                brect.inflated(grow, grow),
                brect.h / 2.0 + grow,
                rgba(pal.accent, 0.45 * flash),
                1.5,
            );
        }
        let pole_x = brect.x + 6.0;
        let cy = brect.center_y();
        let fg = pal.ink;
        self.line((pole_x, cy - 4.5), (pole_x, cy + 4.5), rgba(fg, 1.0), 1.4);
        self.fill_poly(
            &[
                (pole_x + 0.6, cy - 4.2),
                (pole_x + 5.6, cy - 2.4),
                (pole_x + 0.6, cy - 0.6),
            ],
            rgba(fg, 1.0),
        );
        let num_box = Rect::new(
            pole_x + 8.5,
            brect.y,
            (brect.right() - (pole_x + 8.5) - 3.0).max(4.0),
            brect.h,
        );
        self.draw_text(
            &view.marker_count.to_string(),
            &self.badge_font,
            num_box,
            Align::Left,
            fg,
            1.0,
        );
    }

    fn paint_status_row(
        &self,
        pill: &Pill,
        layout: &Layout,
        now: f64,
        message: &str,
        pal: &Palette,
    ) {
        let cy = layout.dot_pos.1;
        let cx = layout.capsule.x + if layout.meter_h > 35.0 { 20.0 } else { 19.0 };
        match pill.phase {
            Phase::Success => {
                self.circle(cx, cy, 9.5, rgba(pal.green, 0.2));
                self.line(
                    (cx - 4.0, cy),
                    (cx - 1.2, cy + 2.8),
                    rgba(pal.green, 1.0),
                    1.8,
                );
                self.line(
                    (cx - 1.2, cy + 2.8),
                    (cx + 4.5, cy - 3.0),
                    rgba(pal.green, 1.0),
                    1.8,
                );
            }
            Phase::Warning => {
                self.circle(cx, cy, 9.5, rgba(pal.amber, 0.2));
                self.line(
                    (cx, cy - 4.2),
                    (cx, cy + 0.8),
                    rgba(pal.amber_text, 1.0),
                    1.9,
                );
                self.circle(cx, cy + 3.8, 1.05, rgba(pal.amber_text, 1.0));
            }
            Phase::Error => {
                self.circle(cx, cy, 9.5, rgba(pal.overload, 0.2));
                self.line((cx, cy - 4.2), (cx, cy + 0.8), rgba(pal.overload, 1.0), 1.9);
                self.circle(cx, cy + 3.8, 1.05, rgba(pal.overload, 1.0));
            }
            Phase::Cancel => {
                self.circle(cx, cy, 9.5, rgba(pal.muted, 0.16));
                self.line(
                    (cx - 3.2, cy - 3.2),
                    (cx + 3.2, cy + 3.2),
                    rgba(pal.muted, 1.0),
                    1.6,
                );
                self.line(
                    (cx - 3.2, cy + 3.2),
                    (cx + 3.2, cy - 3.2),
                    rgba(pal.muted, 1.0),
                    1.6,
                );
            }
            _ => {
                self.arc(
                    cx,
                    cy,
                    5.8,
                    (now * 260.0) as f32 % 360.0,
                    250.0,
                    rgba(pal.accent, 1.0),
                    2.0,
                );
            }
        }
        self.draw_text(
            message,
            &self.message,
            Rect::new(
                layout.capsule.x + 36.0,
                cy - 11.0,
                layout.capsule.w - 50.0,
                22.0,
            ),
            Align::Left,
            pal.ink,
            1.0,
        );
    }

    fn paint_dot(&self, view: &View, pill: &Pill, layout: &Layout, now: f64, pal: &Palette) {
        let (cx, cy) = layout.dot_pos;
        let peak = if view.audio_status_set {
            view.mic_peak.max(view.sys_peak)
        } else {
            view.mic_peak
        };
        let health = level_health(peak);
        // 外圈实时电平圆弧（背景细轨 + 从正上方顺时针扫过的电平弧）。
        self.ring(cx, cy, 29.0, rgba(pal.ink_base, 0.13), 2.4);
        let level = perceptual_level(peak);
        let sweep = (level * 360.0).clamp(3.0, 360.0);
        let ring_rgb = if view.audio_status_set && health == LevelHealth::Overload {
            pal.overload
        } else {
            pal.accent
        };
        let ring_alpha = if health == LevelHealth::Low && view.audio_status_set {
            0.5
        } else {
            0.96
        };
        self.arc(cx, cy, 29.0, -90.0, sweep, rgba(ring_rgb, ring_alpha), 2.7);

        for i in 0..3 {
            let r = 26.5 + i as f32 * 2.4;
            self.circle(
                cx,
                cy,
                r,
                rgba(0x000000, if pal.dark { 0.08 } else { 0.05 }),
            );
        }
        self.circle(
            cx,
            cy,
            25.0,
            if pal.dark {
                rgba(0x232329, 0.98)
            } else {
                rgba(0xf6f6f8, 0.98)
            },
        );
        self.ring(
            cx,
            cy,
            24.8,
            if pal.dark {
                rgba(0xffffff, 0.16)
            } else {
                rgba(0x1e1e22, 0.16)
            },
            1.0,
        );

        if pill.phase == Phase::Recording && pill.measuring() {
            if pill.paused {
                self.circle(cx, cy, 10.5, rgba(pal.accent, 1.0));
                let ink = rgba(on_accent(pal.accent), 1.0);
                self.line((cx - 2.2, cy - 3.4), (cx - 2.2, cy + 3.4), ink, 2.2);
                self.line((cx + 2.2, cy - 3.4), (cx + 2.2, cy + 3.4), ink, 2.2);
            } else {
                let pulse = (now as f32 * 3.8).sin();
                self.circle(cx, cy, 14.0 + pulse, rgba(pal.red, 0.16 + 0.05 * pulse));
                self.circle(cx, cy, 10.2 + 1.1 * pulse, rgba(pal.red, 1.0));
            }
        } else {
            let rgb = match pill.phase {
                Phase::Success => pal.green,
                Phase::Warning => pal.amber,
                Phase::Error => pal.overload,
                Phase::Cancel => pal.muted,
                _ => pal.accent,
            };
            self.circle(cx, cy, 9.8, rgba(rgb, 1.0));
            if matches!(pill.phase, Phase::Processing | Phase::Starting) {
                self.arc(
                    cx,
                    cy,
                    15.5,
                    (now * 300.0) as f32 % 360.0,
                    120.0,
                    rgba(pal.accent, 0.9),
                    2.0,
                );
            }
        }
    }

    fn paint_popover(
        &self,
        view: &View,
        layout: &Layout,
        spec: &super::PopoverSpec,
        pal: &Palette,
    ) {
        let panel = layout.panel;
        self.shadow_card(panel, 16.0, pal);
        self.card_body(
            panel,
            16.0,
            if pal.dark {
                rgba(0xffffff, 0.17)
            } else {
                rgba(0x1e1e22, 0.15)
            },
            pal,
        );

        self.draw_text(
            &spec.title,
            &self.pop_title,
            layout.title_rect,
            Align::Left,
            pal.ink,
            1.0,
        );

        if let Some((close_rect, _)) = layout.hit_rect(Control::PopClose) {
            let hot = view.hot == Some(Control::PopClose);
            if hot {
                self.fill_rr(close_rect, 7.0, rgba(pal.ink_base, 0.12));
            }
            self.draw_icon(
                Control::PopClose,
                close_rect.center_x(),
                close_rect.center_y(),
                0.95,
                if hot { pal.ink } else { pal.muted },
                1.0,
                pal.knob_bg,
            );
        }

        // 倒计时小钟表 + 文案
        let clock_cy = layout.hint_rect.center_y();
        let clock_cx = panel.x + 19.0;
        self.ring(clock_cx, clock_cy, 5.2, rgba(pal.muted, 0.95), 1.3);
        self.line(
            (clock_cx, clock_cy),
            (clock_cx, clock_cy - 2.8),
            rgba(pal.muted, 0.95),
            1.3,
        );
        self.line(
            (clock_cx, clock_cy),
            (clock_cx + 2.2, clock_cy + 1.2),
            rgba(pal.muted, 0.95),
            1.3,
        );
        self.draw_text(
            &format!("{} 秒后自动执行", spec.remaining_secs),
            &self.sub_font,
            layout.hint_rect,
            Align::Left,
            pal.muted,
            1.0,
        );

        for control in [
            Control::PopPlay,
            Control::PopTrim,
            Control::PopStudio,
            Control::PopCopy,
            Control::PopFavorite,
            Control::PopDiscard,
        ] {
            let Some((rect, enabled)) = layout.hit_rect(control) else {
                continue;
            };
            let hot = enabled && view.hot == Some(control);
            let press = hot && view.pressed == Some(control);
            let is_danger = control == Control::PopDiscard;
            let accent_rgb = if is_danger { pal.red } else { pal.accent };
            let draw_rect = if press {
                Rect::new(rect.x + 1.0, rect.y + 1.0, rect.w - 2.0, rect.h - 2.0)
            } else {
                rect
            };
            let (fill, border, icon_rgb, text_rgb, icon_a, text_a) = if !enabled {
                (
                    rgba(pal.ink_base, 0.04),
                    rgba(pal.ink_base, 0.07),
                    pal.muted,
                    pal.muted,
                    0.42,
                    0.45,
                )
            } else if hot {
                (
                    rgba(accent_rgb, if is_danger { 0.16 } else { 0.22 }),
                    rgba(accent_rgb, 0.5),
                    accent_rgb,
                    accent_rgb,
                    1.0,
                    1.0,
                )
            } else {
                (
                    rgba(pal.ink_base, if pal.dark { 0.06 } else { 0.045 }),
                    rgba(pal.ink_base, if pal.dark { 0.12 } else { 0.13 }),
                    pal.ink,
                    pal.ink,
                    1.0,
                    1.0,
                )
            };
            self.fill_rr(draw_rect, 8.0, fill);
            self.stroke_rr(draw_rect, 8.0, border, 1.0);
            self.draw_icon(
                control,
                rect.x + 16.5,
                rect.center_y(),
                0.9,
                icon_rgb,
                icon_a,
                pal.knob_bg,
            );
            self.draw_text(
                pop_button_label(control),
                &self.pop_label,
                Rect::new(rect.x + 27.5, rect.y + 4.0, rect.w - 31.0, rect.h - 8.0),
                Align::Left,
                text_rgb,
                text_a,
            );
        }

        if let Some((rect, _)) = layout.hit_rect(Control::PopConfirm) {
            let hot = view.hot == Some(Control::PopConfirm);
            let press = hot && view.pressed == Some(Control::PopConfirm);
            let bg = if press {
                shade(pal.accent, 0.85)
            } else if hot {
                shade(pal.accent, 1.09)
            } else {
                pal.accent
            };
            self.fill_rr(rect, 10.0, rgba(bg, 1.0));
            self.stroke_rr(rect, 10.0, rgba(0xffffff, 0.22), 1.0);
            self.draw_text(
                &format!("{} ({}s)", spec.default_label, spec.remaining_secs),
                &self.pop_btn,
                Rect::new(rect.x + 10.0, rect.y + 6.0, rect.w - 20.0, rect.h - 12.0),
                Align::Center,
                on_accent(pal.accent),
                1.0,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_icon(
        &self,
        control: Control,
        cx: f32,
        cy: f32,
        s: f32,
        rgb: u32,
        a: f32,
        knockout: u32,
    ) {
        let ink = rgba(rgb, a);
        let w = 1.65 * s;
        let p = |dx: f32, dy: f32| (cx + dx * s, cy + dy * s);
        match control {
            Control::Cancel | Control::PopClose => {
                self.line(p(-3.8, -3.8), p(3.8, 3.8), ink, w);
                self.line(p(-3.8, 3.8), p(3.8, -3.8), ink, w);
            }
            Control::Finish => {
                self.line(p(-4.4, 0.2), p(-1.4, 3.2), ink, w + 0.2);
                self.line(p(-1.4, 3.2), p(4.6, -3.2), ink, w + 0.2);
            }
            Control::Marker => {
                self.line(p(-3.6, -5.0), p(-3.6, 5.0), ink, w);
                self.fill_poly(&[p(-2.4, -4.6), p(4.8, -2.6), p(-2.4, -0.6)], rgba(rgb, a));
            }
            Control::Restart => {
                // 逆时针圆弧箭头（重录）
                let r = 4.6 * s;
                let start = -25.0_f32;
                let sweep = -285.0_f32;
                self.arc(cx, cy, r, start, sweep, ink, w);
                let end_deg = (start + sweep) as f64 * std::f64::consts::PI / 180.0;
                let (sin_t, cos_t) = (end_deg.sin() as f32, end_deg.cos() as f32);
                // 角度减小时运动方向为 (sinθ, -cosθ)
                let dir = (sin_t, -cos_t);
                let tip = (cx + r * cos_t, cy + r * sin_t);
                let perp = (-dir.1, dir.0);
                let wing1 = (
                    tip.0 - dir.0 * 3.4 * s + perp.0 * 2.5 * s,
                    tip.1 - dir.1 * 3.4 * s + perp.1 * 2.5 * s,
                );
                let wing2 = (
                    tip.0 - dir.0 * 3.4 * s - perp.0 * 2.5 * s,
                    tip.1 - dir.1 * 3.4 * s - perp.1 * 2.5 * s,
                );
                self.line(tip, wing1, ink, w);
                self.line(tip, wing2, ink, w);
            }
            Control::Reroute => {
                self.line(p(-5.0, -2.5), p(4.0, -2.5), ink, w);
                self.line(p(1.6, -4.7), p(4.8, -2.5), ink, w);
                self.line(p(4.8, -2.5), p(1.6, -0.3), ink, w);
                self.line(p(5.0, 2.5), p(-4.0, 2.5), ink, w);
                self.line(p(-1.6, 0.3), p(-4.8, 2.5), ink, w);
                self.line(p(-4.8, 2.5), p(-1.6, 4.7), ink, w);
            }
            Control::PopPlay => {
                self.fill_poly(&[p(-2.8, -4.6), p(4.6, 0.0), p(-2.8, 4.6)], ink);
            }
            Control::PopTrim => {
                self.ring(cx - 3.0 * s, cy + 3.0 * s, 1.9 * s, ink, 1.4 * s);
                self.ring(cx + 3.0 * s, cy + 3.0 * s, 1.9 * s, ink, 1.4 * s);
                self.line(p(-2.3, 1.8), p(3.8, -4.6), ink, 1.5 * s);
                self.line(p(2.3, 1.8), p(-3.8, -4.6), ink, 1.5 * s);
            }
            Control::PopStudio => {
                self.line(p(-4.0, -5.0), p(-4.0, 5.0), ink, 1.4 * s);
                self.line(p(0.0, -5.0), p(0.0, 5.0), ink, 1.4 * s);
                self.line(p(4.0, -5.0), p(4.0, 5.0), ink, 1.4 * s);
                self.line(p(-5.8, 2.0), p(-2.2, 2.0), ink, 2.6 * s);
                self.line(p(-1.8, -2.0), p(1.8, -2.0), ink, 2.6 * s);
                self.line(p(2.2, 1.0), p(5.8, 1.0), ink, 2.6 * s);
            }
            Control::PopCopy => {
                self.stroke_rr(
                    Rect::new(cx - 4.8 * s, cy - 5.0 * s, 6.8 * s, 7.6 * s),
                    1.4 * s,
                    ink,
                    1.35 * s,
                );
                self.fill_rr(
                    Rect::new(cx - 1.8 * s, cy - 2.6 * s, 6.8 * s, 7.6 * s),
                    1.4 * s,
                    rgba(knockout, 1.0),
                );
                self.stroke_rr(
                    Rect::new(cx - 1.8 * s, cy - 2.6 * s, 6.8 * s, 7.6 * s),
                    1.4 * s,
                    ink,
                    1.35 * s,
                );
            }
            Control::PopFavorite => {
                let mut pts = Vec::with_capacity(10);
                for i in 0..10 {
                    let r = if i % 2 == 0 { 5.6 } else { 2.4 };
                    let deg = -90.0 + i as f64 * 36.0;
                    let rad = deg.to_radians();
                    pts.push((
                        cx + (r * rad.cos()) as f32 * s,
                        cy + (r * rad.sin()) as f32 * s,
                    ));
                }
                self.fill_poly(&pts, ink);
            }
            Control::PopDiscard => {
                self.line(p(-5.2, -3.6), p(5.2, -3.6), ink, w);
                self.line(p(-1.8, -5.0), p(1.8, -5.0), ink, w);
                self.line(p(-4.0, -2.4), p(-3.2, 4.8), ink, 1.5 * s);
                self.line(p(-3.2, 4.8), p(3.2, 4.8), ink, 1.5 * s);
                self.line(p(3.2, 4.8), p(4.0, -2.4), ink, 1.5 * s);
                self.line(p(-1.2, -0.6), p(-1.2, 2.8), ink, 1.2 * s);
                self.line(p(1.2, -0.6), p(1.2, 2.8), ink, 1.2 * s);
            }
            Control::Toggle | Control::PopConfirm => {}
        }
    }
}
