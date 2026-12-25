//! Overlay Pill 2.0 的纯几何布局、命中区域与状态计算。
//! 这里不调用任何 Win32/Direct2D 接口，所有坐标都是窗口左上角的逻辑像素（DIP），
//! 绘制与命中共用同一份 `Layout`，保证任意 DPI 下按钮命中框与绘制位置一致。

use super::pill::{Pill, Spring, ease};
use super::{OverlayEvent, Phase, PopoverSpec};
use crate::config::{OverlaySettings, OverlayStyle};

/// 内部可交互控件。Cancel/Finish/Toggle 仍走原有回调，其余映射到 `OverlayEvent`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Control {
    Cancel,
    Finish,
    Toggle,
    Marker,
    Restart,
    Reroute,
    PopPlay,
    PopTrim,
    PopStudio,
    PopCopy,
    PopFavorite,
    PopDiscard,
    PopConfirm,
    PopClose,
}

impl Control {
    /// 新事件通过队列交给主线程处理；原有三个动作返回 None，避免重复处理。
    pub fn event(self) -> Option<OverlayEvent> {
        Some(match self {
            Self::Marker => OverlayEvent::Marker,
            Self::Restart => OverlayEvent::Restart,
            Self::Reroute => OverlayEvent::Reroute,
            Self::PopPlay => OverlayEvent::PopoverPlay,
            Self::PopTrim => OverlayEvent::PopoverTrim,
            Self::PopStudio => OverlayEvent::PopoverStudio,
            Self::PopCopy => OverlayEvent::PopoverCopy,
            Self::PopFavorite => OverlayEvent::PopoverFavorite,
            Self::PopDiscard => OverlayEvent::PopoverDiscard,
            Self::PopConfirm => OverlayEvent::PopoverConfirm,
            Self::PopClose => OverlayEvent::PopoverDismiss,
            Self::Cancel | Self::Finish | Self::Toggle => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn center_x(&self) -> f32 {
        self.x + self.w / 2.0
    }

    pub fn center_y(&self) -> f32 {
        self.y + self.h / 2.0
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }

    /// 标准圆角矩形包含测试（胶囊 radius = h/2 时即体育场形；正方形 radius = h/2 时即圆）。
    pub fn rounded_contains(&self, radius: f32, x: f32, y: f32) -> bool {
        if !self.contains(x, y) {
            return false;
        }
        let r = radius.clamp(0.0, (self.w.min(self.h)) / 2.0);
        if r <= 0.0 {
            return true;
        }
        let cx = x.clamp(self.x + r, self.right() - r);
        let cy = y.clamp(self.y + r, self.bottom() - r);
        let dx = x - cx;
        let dy = y - cy;
        dx * dx + dy * dy <= r * r
    }

    pub fn inflated(&self, pad_x: f32, pad_y: f32) -> Self {
        Self::new(
            self.x - pad_x,
            self.y - pad_y,
            self.w + 2.0 * pad_x,
            self.h + 2.0 * pad_y,
        )
    }

    #[cfg(test)]
    pub fn inside_of(&self, outer: &Rect) -> bool {
        self.x >= outer.x - 0.001
            && self.y >= outer.y - 0.001
            && self.right() <= outer.right() + 0.001
            && self.bottom() <= outer.bottom() + 0.001
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct HitBox {
    pub control: Control,
    pub rect: Rect,
    pub enabled: bool,
    pub active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tone {
    Muted,
    Silent,
    MicOff,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Subtitle {
    pub text: String,
    pub tone: Tone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LayoutKind {
    Pill(OverlayStyle),
    Dot,
    Popover,
}

/// 一帧完整的布局快照：窗口逻辑尺寸、胶囊外框、次级信息、提示气泡与所有命中框。
pub(super) struct Layout {
    pub kind: LayoutKind,
    pub win_w: f32,
    pub win_h: f32,
    pub capsule: Rect,
    pub radius: f32,
    /// 用于窗口尺寸变化时保持屏幕视觉位置不动的锚点（窗口逻辑坐标）。
    pub anchor: (f32, f32),
    pub meter_h: f32,
    pub extra_h: f32,
    pub reveal: f32,
    pub toolbar_btn_d: f32,
    pub meter_rect: Rect,
    pub bars_rect: Rect,
    pub dot_pos: (f32, f32),
    pub level_bars: Option<[(f32, f32); 2]>,
    pub timer_rect: Rect,
    pub badge: Option<Rect>,
    pub subtitle: Option<(Rect, Subtitle)>,
    pub panel: Rect,
    pub title_rect: Rect,
    pub hint_rect: Rect,
    pub tooltip: Option<(Rect, String)>,
    pub hits: Vec<HitBox>,
}

impl Layout {
    pub fn control_at(&self, x: f32, y: f32) -> Option<Control> {
        self.hits
            .iter()
            .rev()
            .find(|h| h.enabled && h.active && h.rect.contains(x, y))
            .map(|h| h.control)
    }

    pub fn hit_rect(&self, control: Control) -> Option<(Rect, bool)> {
        self.hits
            .iter()
            .find(|h| h.control == control)
            .map(|h| (h.rect, h.enabled))
    }

    /// 鼠标在该点是否算落在悬浮条实体上（决定 WM_NCHITTEST 与拖动起点，不含透明阴影和提示气泡）。
    pub fn body_contains(&self, x: f32, y: f32) -> bool {
        if self.kind == LayoutKind::Popover {
            self.panel.contains(x, y)
        } else {
            self.capsule.rounded_contains(self.radius, x, y)
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct View {
    pub style: OverlayStyle,
    pub opacity: f32,
    pub snap_edge: bool,
    pub dark: bool,
    pub accent: u32,
    pub target_name: String,
    pub target_action: String,
    pub mic_peak: f32,
    pub sys_peak: f32,
    pub silent: bool,
    pub mic_online: bool,
    pub audio_status_set: bool,
    pub marker_count: usize,
    pub marker_flash_until: f64,
    pub popover: Option<PopoverSpec>,
    pub dot_expanded: bool,
    pub hot: Option<Control>,
    pub pressed: Option<Control>,
    pub hovering_body: bool,
    pub hover_dot: bool,
    pub expansion: Spring,
    pub events: Vec<OverlayEvent>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            style: OverlayStyle::Standard,
            opacity: 1.0,
            snap_edge: true,
            dark: true,
            accent: 0xff8067,
            target_name: String::new(),
            target_action: String::new(),
            mic_peak: 0.0,
            sys_peak: 0.0,
            silent: false,
            mic_online: true,
            audio_status_set: false,
            marker_count: 0,
            marker_flash_until: 0.0,
            popover: None,
            dot_expanded: false,
            hot: None,
            pressed: None,
            hovering_body: false,
            hover_dot: false,
            expansion: Spring::default(),
            events: Vec::new(),
        }
    }
}

pub(super) fn clamp_opacity(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.3, 1.0)
    } else {
        1.0
    }
}

/// UpdateLayeredWindow 的 SourceConstantAlpha：整体不透明度与淡入淡出动画相乘。
pub(super) fn constant_alpha(opacity: f32, anim_alpha: f32) -> u8 {
    (clamp_opacity(opacity) * anim_alpha.clamp(0.0, 1.0) * 255.0)
        .round()
        .clamp(0.0, 255.0) as u8
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LevelHealth {
    Low,
    Normal,
    Overload,
}

pub(super) fn level_health(peak: f32) -> LevelHealth {
    let p = if peak.is_finite() { peak } else { 0.0 };
    if p >= 0.97 {
        LevelHealth::Overload
    } else if p >= 0.02 {
        LevelHealth::Normal
    } else {
        LevelHealth::Low
    }
}

impl View {
    pub fn apply_options(&mut self, opts: &OverlaySettings, dark: bool, accent_rgb: u32) {
        self.style = opts.style;
        self.opacity = clamp_opacity(opts.opacity);
        self.snap_edge = opts.snap_edge;
        self.dark = dark;
        self.accent = accent_rgb & 0x00ff_ffff;
        if self.style != OverlayStyle::Dot {
            self.dot_expanded = false;
        }
    }

    pub fn effective_style(&self) -> OverlayStyle {
        if self.style == OverlayStyle::Dot && self.dot_expanded {
            OverlayStyle::Compact
        } else {
            self.style
        }
    }
}

/// 纯文本宽度估算（含安全余量），实际绘制再用 DirectWrite 省略号裁切到盒子宽度。
pub(super) fn estimate_text_width(text: &str, font_size: f32) -> f32 {
    let mut w = 0.0;
    for ch in text.chars() {
        if ch.is_ascii() {
            w += if ch.is_ascii_whitespace() {
                0.34 * font_size
            } else {
                0.6 * font_size
            };
        } else {
            w += 1.06 * font_size;
        }
    }
    w
}

pub(super) fn compact_truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut s: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    s.push('…');
    s
}

pub(super) fn target_full_text(view: &View) -> String {
    let name = view.target_name.trim();
    let action = view.target_action.trim();
    if name.is_empty() {
        String::new()
    } else if action.is_empty() {
        name.to_owned()
    } else {
        format!("{name} · {action}")
    }
}

/// 次级行文案：设备断开优先于无声预警，再其次是录音目标信息。
pub(super) fn subtitle_for(view: &View, phase: Phase) -> Option<Subtitle> {
    if phase == Phase::Recording && !view.mic_online {
        return Some(Subtitle {
            text: "麦克风已断开，已保留录音".to_owned(),
            tone: Tone::MicOff,
        });
    }
    if phase == Phase::Recording && view.silent {
        return Some(Subtitle {
            text: "未检测到声音，请检查麦克风".to_owned(),
            tone: Tone::Silent,
        });
    }
    let target = target_full_text(view);
    if target.is_empty() || !matches!(phase, Phase::Recording | Phase::Processing) {
        return None;
    }
    if view.effective_style() == OverlayStyle::Compact {
        Some(Subtitle {
            text: compact_truncate(&target, 14),
            tone: Tone::Muted,
        })
    } else {
        let mut chars = target.chars();
        let s: String = chars.by_ref().take(120).collect();
        let text = if chars.next().is_some() {
            format!("{s}…")
        } else {
            s
        };
        Some(Subtitle {
            text,
            tone: Tone::Muted,
        })
    }
}

const POP_CONTROLS: [(Control, &str); 6] = [
    (Control::PopPlay, "试听"),
    (Control::PopTrim, "去静音"),
    (Control::PopStudio, "剪辑台"),
    (Control::PopCopy, "复制"),
    (Control::PopFavorite, "收藏"),
    (Control::PopDiscard, "丢弃"),
];

/// 供绘制层读取按钮短标签。
pub(super) fn pop_button_label(control: Control) -> &'static str {
    POP_CONTROLS
        .iter()
        .find(|(c, _)| *c == control)
        .map(|(_, l)| *l)
        .unwrap_or("")
}

pub(super) fn compute_layout(view: &View, pill: &Pill, phase: Phase, message: &str) -> Layout {
    if let Some(spec) = &view.popover {
        return popover_layout(view, spec);
    }
    let style = view.effective_style();
    if style == OverlayStyle::Dot {
        return dot_layout(view, message);
    }

    let is_standard = style == OverlayStyle::Standard;
    let meter_h: f32 = if is_standard { 40.0 } else { 32.0 };
    let base_w: f32 = if is_standard { 178.0 } else { 136.0 };
    let sub_h: f32 = if is_standard { 21.0 } else { 20.0 };
    let tool_h: f32 = if is_standard { 32.0 } else { 28.0 };
    let max_w: f32 = if is_standard { 440.0 } else { 360.0 };
    let win_min_w: f32 = if is_standard { 334.0 } else { 196.0 };
    let side_pad: f32 = if is_standard { 20.0 } else { 16.0 };
    let bottom_pad: f32 = if is_standard { 18.0 } else { 16.0 };
    let win_h = 30.0 + meter_h + tool_h.max(sub_h) + bottom_pad;

    let toolbar_allowed = pill.measuring() && view.popover.is_none();
    let reveal = if toolbar_allowed {
        if view.dot_expanded {
            1.0
        } else {
            view.expansion.value.clamp(0.0, 1.0)
        }
    } else {
        0.0
    };
    let sub = subtitle_for(view, phase);

    let badge_w = if view.marker_count > 0 && pill.meter {
        Some(if view.marker_count < 10 {
            26.0
        } else if view.marker_count < 100 {
            32.0
        } else {
            38.0
        })
    } else {
        None
    };
    let mut content_w = if pill.meter {
        base_w + badge_w.map_or(0.0, |b| b + 6.0)
    } else {
        (estimate_text_width(message, 12.5) + 60.0).max(base_w)
    };
    if let Some(s) = &sub {
        let need = estimate_text_width(&s.text, 11.0) + if is_standard { 42.0 } else { 38.0 };
        content_w = content_w.max(need);
    }
    let cap_w = content_w.clamp(base_w.min(max_w), max_w);
    let win_w = win_min_w.max(cap_w + 2.0 * side_pad);
    let cap_x = (win_w - cap_w) / 2.0;
    let cap_top = 30.0;

    let sub_extra = if sub.is_some() { sub_h } else { 0.0 };
    let extra_h = if toolbar_allowed {
        sub_extra + (tool_h - sub_extra) * ease(reveal)
    } else {
        sub_extra
    };
    let cap_h = meter_h + extra_h;
    let capsule = Rect::new(cap_x, cap_top, cap_w, cap_h);
    let cy = cap_top + meter_h / 2.0;

    let dot_x = cap_x + if is_standard { 16.0 } else { 15.0 };
    let level_bars = if is_standard {
        Some([(cap_x + 27.0, cy), (cap_x + 31.0, cy)])
    } else {
        None
    };
    let timer_w = if is_standard { 40.0 } else { 36.0 };
    let timer_rect = Rect::new(cap_x + cap_w - 12.0 - timer_w, cy - 11.0, timer_w, 22.0);
    let badge = badge_w.map(|bw| Rect::new(timer_rect.x - 8.0 - bw, cy - 9.0, bw, 18.0));
    let bars_x0 = cap_x + if is_standard { 39.0 } else { 27.0 };
    let bars_right = (badge.map_or(timer_rect.x, |b| b.x) - 8.0).max(bars_x0 + 20.0);
    let bars_rect = Rect::new(bars_x0, cap_top + 5.0, bars_right - bars_x0, meter_h - 10.0);

    let (toggle_l, toggle_r) = if is_standard {
        (34.0, 26.0)
    } else {
        (24.0, 22.0)
    };
    let meter_rect = Rect::new(
        cap_x + toggle_l,
        cap_top + 1.0,
        (cap_w - toggle_l - toggle_r).max(8.0),
        meter_h - 2.0,
    );

    let mut hits = Vec::with_capacity(8);
    hits.push(HitBox {
        control: Control::Toggle,
        rect: meter_rect,
        enabled: pill.can_pause && toolbar_allowed,
        active: toolbar_allowed,
    });

    if toolbar_allowed {
        // 工具条按钮位置固定，只做透明度和裁剪展开，悬停时按钮不在指针下移动。
        let spacing = if is_standard { 32.0 } else { 25.0 };
        let hit_w = if is_standard { 30.0 } else { 24.0 };
        let hit_h = if is_standard { 28.0 } else { 24.0 };
        let btn_cy = cap_top + meter_h + tool_h / 2.0;
        if toolbar_allowed {
            for (i, control) in [
                Control::Cancel,
                Control::Marker,
                Control::Restart,
                Control::Reroute,
                Control::Finish,
            ]
            .into_iter()
            .enumerate()
            {
                let bx = win_w / 2.0 + (i as f32 - 2.0) * spacing;
                hits.push(HitBox {
                    control,
                    rect: Rect::new(bx - hit_w / 2.0, btn_cy - hit_h / 2.0, hit_w, hit_h),
                    enabled: true,
                    active: reveal > 0.55,
                });
            }
        }
    }

    let subtitle_entry = sub.map(|s| {
        let r = Rect::new(
            cap_x + 25.0,
            cap_top + meter_h + (sub_h - 20.0) / 2.0,
            (cap_w - 37.0).max(1.0),
            20.0,
        );
        (r, s)
    });

    let mut layout = Layout {
        kind: LayoutKind::Pill(style),
        win_w,
        win_h,
        capsule,
        radius: meter_h / 2.0,
        anchor: (win_w / 2.0, cy),
        meter_h,
        extra_h,
        reveal,
        toolbar_btn_d: if is_standard { 24.0 } else { 20.0 },
        meter_rect,
        bars_rect,
        dot_pos: (dot_x, cy),
        level_bars,
        timer_rect,
        badge,
        subtitle: subtitle_entry,
        panel: capsule,
        title_rect: Rect::default(),
        hint_rect: Rect::default(),
        tooltip: None,
        hits,
    };

    let mut tooltip = None;
    if let Some(hot) = view.hot {
        let active_hot = layout
            .hits
            .iter()
            .any(|h| h.control == hot && h.active && h.enabled);
        if active_hot {
            let text = match hot {
                Control::Marker => "打标记 (F8)",
                Control::Restart => "一键重录 (F9)",
                Control::Reroute => "临时改道 (F7)",
                Control::Cancel => "取消录音",
                Control::Finish => "完成录音",
                Control::Toggle => {
                    if pill.paused {
                        "继续录音"
                    } else {
                        "暂停录音"
                    }
                }
                _ => "",
            };
            if !text.is_empty() {
                let bubble = bubble_rect(
                    text,
                    layout.capsule.center_x(),
                    layout.capsule.y - 5.0,
                    layout.win_w,
                );
                tooltip = Some((bubble, text.to_owned()));
            }
        }
    }
    layout.tooltip = tooltip;
    layout
}

fn bubble_rect(text: &str, center_x: f32, bottom_y: f32, win_w: f32) -> Rect {
    let bw = (estimate_text_width(text, 11.0) + 20.0).min(win_w - 12.0);
    let bh = 22.0;
    let bx = (center_x - bw / 2.0).clamp(6.0, win_w - 6.0 - bw);
    let by = (bottom_y - bh).max(2.0);
    Rect::new(bx, by, bw, bh)
}

fn dot_layout(view: &View, _message: &str) -> Layout {
    let win_w = 172.0;
    let win_h = 112.0;
    let capsule = Rect::new((win_w - 50.0) / 2.0, 42.0, 50.0, 50.0);
    let tooltip = if view.hover_dot && view.hot.is_none() {
        let text = "点击展开 · 可拖动";
        Some((
            bubble_rect(text, capsule.center_x(), capsule.y - 11.0, win_w),
            text.to_owned(),
        ))
    } else {
        None
    };
    Layout {
        kind: LayoutKind::Dot,
        win_w,
        win_h,
        capsule,
        radius: 25.0,
        anchor: (capsule.center_x(), capsule.center_y()),
        meter_h: 50.0,
        extra_h: 0.0,
        reveal: 0.0,
        toolbar_btn_d: 20.0,
        meter_rect: capsule,
        bars_rect: capsule,
        dot_pos: (capsule.center_x(), capsule.center_y()),
        level_bars: None,
        timer_rect: capsule,
        badge: None,
        subtitle: None,
        panel: capsule,
        title_rect: Rect::default(),
        hint_rect: Rect::default(),
        tooltip,
        hits: Vec::new(),
    }
}

fn popover_layout(_view: &View, spec: &PopoverSpec) -> Layout {
    let panel = Rect::new(16.0, 16.0, 320.0, 202.0);
    let win_w = panel.w + 32.0;
    let win_h = panel.h + 32.0;
    let close = Rect::new(panel.right() - 38.0, panel.y + 10.0, 24.0, 24.0);
    let title_rect = Rect::new(
        panel.x + 14.0,
        panel.y + 10.0,
        close.x - (panel.x + 14.0) - 8.0,
        24.0,
    );
    let hint_rect = Rect::new(panel.x + 25.0, panel.y + 38.0, panel.w - 50.0, 20.0);
    let mut hits = Vec::with_capacity(8);
    let gx = panel.x + 14.0;
    let bw = 92.0;
    let bh = 34.0;
    for (i, (control, _)) in POP_CONTROLS.iter().enumerate() {
        let col = (i % 3) as f32;
        let row = (i / 3) as f32;
        let x = gx + col * (bw + 8.0);
        let y = panel.y + 64.0 + row * (bh + 8.0);
        hits.push(HitBox {
            control: *control,
            rect: Rect::new(x, y, bw, bh),
            enabled: *control != Control::PopPlay || spec.can_preview,
            active: true,
        });
    }
    hits.push(HitBox {
        control: Control::PopConfirm,
        rect: Rect::new(panel.x + 14.0, panel.y + 152.0, panel.w - 28.0, 36.0),
        enabled: true,
        active: true,
    });
    hits.push(HitBox {
        control: Control::PopClose,
        rect: close,
        enabled: true,
        active: true,
    });
    Layout {
        kind: LayoutKind::Popover,
        win_w,
        win_h,
        capsule: panel,
        radius: 16.0,
        anchor: (win_w / 2.0, panel.bottom()),
        meter_h: 0.0,
        extra_h: 0.0,
        reveal: 0.0,
        toolbar_btn_d: 20.0,
        meter_rect: Rect::default(),
        bars_rect: Rect::default(),
        dot_pos: (0.0, 0.0),
        level_bars: None,
        timer_rect: Rect::default(),
        badge: None,
        subtitle: None,
        panel,
        title_rect,
        hint_rect,
        tooltip: None,
        hits,
    }
}
