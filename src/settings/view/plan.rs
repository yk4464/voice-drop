use super::*;
use crate::config::{
    AccentColor, AudioSourceMode, DeliveryStrategy, MatchKind, SoundEvent, ThemeMode,
};
use crate::library2::{DateFilter, DurationFilter, SortBy};
use crate::model::CodexMode;
use crate::settings::actions_v2::{selected_preset, selected_rule_index};
use crate::settings::{HistoryRow, field_cue, slider_fraction};

pub(in crate::settings) const LEFT: f32 = 208.;
pub(in crate::settings) const TOP: f32 = 82.;
pub(in crate::settings) const FOOT: f32 = 76.;
pub(super) const GAP: f32 = 12.;
pub(in crate::settings) const ROW: f32 = 80.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BtnStyle {
    Normal,
    Primary,
    Active,
    Danger,
    Row,
    Menu,
}

#[derive(Clone, Debug)]
pub(super) enum Widget {
    Card(Rect),
    SubCard(Rect),
    Text {
        r: Rect,
        text: String,
        font: Font,
        role: TextRole,
    },
    Button {
        id: Control,
        r: Rect,
        label: String,
        hint: String,
        style: BtnStyle,
        active: bool,
    },
    Field {
        field: FieldId,
        r: Rect,
        hint: String,
    },
    Slider {
        id: SliderId,
        r: Rect,
        track: Rect,
        label: String,
        value: String,
        frac: f32,
    },
    Segment {
        r: Rect,
        items: Vec<(Control, String, bool, String)>,
    },
    Bar {
        r: Rect,
        frac: f32,
        rgb: u32,
    },
    Swatch {
        id: Control,
        r: Rect,
        rgb: u32,
        label: String,
        selected: bool,
    },
    RowItem {
        id: Control,
        r: Rect,
        title: String,
        subtitle: String,
        right: String,
        active: bool,
        hint: String,
    },
}

pub(super) fn widget_rect(w: &Widget) -> Rect {
    match w {
        Widget::Card(r)
        | Widget::SubCard(r)
        | Widget::Text { r, .. }
        | Widget::Button { r, .. }
        | Widget::Field { r, .. }
        | Widget::Slider { r, .. }
        | Widget::Segment { r, .. }
        | Widget::Bar { r, .. }
        | Widget::Swatch { r, .. }
        | Widget::RowItem { r, .. } => *r,
    }
}

pub(super) struct Plan {
    pub page_y: f32,
    pub content_h: f32,
    pub fixed: Vec<Widget>,
    pub body: Vec<Widget>,
    pub modal: Option<ModalPlan>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ModalKind {
    Palette,
    Onboarding,
    Meta,
}

pub(super) struct ModalPlan {
    pub kind: ModalKind,
    pub panel: Rect,
    pub widgets: Vec<Widget>,
}

struct BSpec {
    id: Control,
    label: String,
    active: bool,
    style: BtnStyle,
    hint: String,
}

fn bn(id: Control, label: impl Into<String>) -> BSpec {
    BSpec {
        id,
        label: label.into(),
        active: false,
        style: BtnStyle::Normal,
        hint: String::new(),
    }
}

fn ba(id: Control, label: impl Into<String>, active: bool) -> BSpec {
    BSpec {
        active,
        ..bn(id, label)
    }
}

fn bprim(id: Control, label: impl Into<String>) -> BSpec {
    BSpec {
        style: BtnStyle::Primary,
        ..bn(id, label)
    }
}

fn bwith_hint(mut b: BSpec, hint: &str) -> BSpec {
    b.hint = hint.to_string();
    b
}

fn to_btn(spec: BSpec, r: Rect) -> Widget {
    let BSpec {
        id,
        label,
        active,
        style,
        hint,
    } = spec;
    let hint = if hint.is_empty() { label.clone() } else { hint };
    Widget::Button {
        id,
        r,
        label,
        hint,
        style,
        active,
    }
}

fn text(r: Rect, s: impl Into<String>, font: Font, role: TextRole) -> Widget {
    Widget::Text {
        r,
        text: s.into(),
        font,
        role,
    }
}

fn wrap_text(r: Rect, s: impl Into<String>, role: TextRole) -> Widget {
    Widget::Text {
        r,
        text: s.into(),
        font: Font::Status,
        role,
    }
}

fn field_at(field: FieldId, r: Rect, hint: &str) -> Widget {
    Widget::Field {
        field,
        r,
        hint: hint.to_string(),
    }
}

fn labeled_field(out: &mut Vec<Widget>, field: FieldId, x: f32, y: f32, w: f32, label: &str) {
    out.push(text(rect(x, y, w, 18.), label, Font::Detail, TextRole::Sub));
    out.push(field_at(field, rect(x, y + 20., w, 36.), field_cue(field)));
}

fn slider_w(id: SliderId, r: Rect, label: &str, value: String, frac: f32) -> Widget {
    let track = rect(r.x, r.y + r.h - 14., r.w, 8.);
    Widget::Slider {
        id,
        r,
        track,
        label: label.to_string(),
        value,
        frac: frac.clamp(0., 1.),
    }
}

fn segment<S: Into<String>>(r: Rect, items: Vec<(Control, String, bool, S)>) -> Widget {
    Widget::Segment {
        r,
        items: items
            .into_iter()
            .map(|(c, l, a, h)| (c, l, a, h.into()))
            .collect(),
    }
}

fn grid_b(x: f32, w: f32, y: f32, h: f32, cols: usize, gap: f32, items: Vec<BSpec>) -> Vec<Widget> {
    let cols = cols.max(1);
    let cw = ((w - gap * (cols as f32 - 1.)).max(20.)) / cols as f32;
    items
        .into_iter()
        .enumerate()
        .map(|(i, spec)| {
            let row = (i / cols) as f32;
            let col = (i % cols) as f32;
            to_btn(spec, rect(x + col * (cw + gap), y + row * (h + 6.), cw, h))
        })
        .collect()
}

/// 根据子元素实际底边自动收边卡片，返回 (卡片含子元素列表, 下一卡片起始 y)。
fn card_wrap(x: f32, y: f32, w: f32, mut children: Vec<Widget>) -> (Vec<Widget>, f32) {
    let bottom = children
        .iter()
        .map(|c| {
            let r = widget_rect(c);
            r.y + r.h
        })
        .fold(y + 42., f32::max);
    let h = (bottom - y + 14.).max(64.);
    let mut out = Vec::with_capacity(children.len() + 1);
    out.push(Widget::Card(rect(x, y, w, h)));
    out.append(&mut children);
    (out, y + h + GAP)
}

pub(super) fn delivery_base_height(compact: bool, restricted: bool) -> f32 {
    let card = if compact { 152. } else { 184. };
    let extra = if restricted { 52. } else { 0. };
    let gap = if compact { 12. } else { 16. };
    let storage = if compact { 160. } else { 196. };
    card + extra + gap + storage
}

pub(in crate::settings) fn search_w_for(page_w: f32) -> f32 {
    (page_w * 0.36).clamp(136., 240.).min(page_w - 160.)
}

pub(in crate::settings) fn palette_panel_rect(w: f32, h: f32) -> Rect {
    let pw = (w - 72.).min(660.).min(w - 32.).max(300.);
    let ph = (h - 110.).min(540.).min(h - 36.).max(220.);
    rect(((w - pw) / 2.).max(16.), ((h - ph) / 2.).max(20.), pw, ph)
}

pub(in crate::settings) fn palette_input_rect(w: f32, h: f32) -> Rect {
    let p = palette_panel_rect(w, h);
    rect(p.x + 16., p.y + 46., p.w - 32., 38.)
}

pub(super) fn meta_panel_rect(w: f32, h: f32) -> Rect {
    let pw = (w - 64.).min(540.).min(w - 32.).max(300.);
    let avail = (h - TOP - FOOT - 8.).max(200.);
    let ph = avail.min(290.);
    rect(((w - pw) / 2.).max(16.), TOP, pw, ph)
}

pub(super) fn onboarding_panel_rect(w: f32, h: f32) -> Rect {
    let pw = (w - 80.).min(680.).min(w - 32.).max(300.);
    let ph = (h - 76.).min(500.).min(h - 36.).max(260.);
    rect(((w - pw) / 2.).max(16.), ((h - ph) / 2.).max(18.), pw, ph)
}

pub(super) fn build_plan(f: &Form, width: f32, height: f32, offset: f32) -> Plan {
    let page_w = (width - LEFT - 28.).max(240.);
    let (page_y, content_h, fixed, body) = if f.page == Page::History && f.studio.is_some() {
        let wave_h = if height < 590. { 86. } else { 132. };
        let times_y = TOP + 99. - offset + wave_h + 38.;
        let (ch, body) = studio_body_impl(f, page_w, times_y + 76. + 36., offset);
        (TOP, ch, Vec::new(), body)
    } else {
        match f.page {
            Page::Record => {
                let compact = height < 590.;
                let hero_h = if compact { 106. } else { 136. };
                let row_h = if compact { 62. } else { 74. };
                let reserved = hero_h + if compact { 12. } else { 16. } + row_h * 4.;
                let (content_h, body) = record_body(f, page_w, TOP + reserved - offset, offset);
                (TOP, content_h, Vec::new(), body)
            }
            Page::Delivery => {
                let base_h = delivery_base_height(height < 590., f.settings.restricted);
                let (content_h, body) =
                    delivery_body(f, page_w, TOP + base_h + GAP - offset, offset);
                (TOP, content_h, Vec::new(), body)
            }
            Page::History => history_list_plan(f, page_w, width),
            Page::Preferences => {
                let (content_h, body) = preferences_body(f, page_w, TOP - offset, offset);
                (TOP, content_h, Vec::new(), body)
            }
            Page::Diagnostics => {
                let (content_h, body) = diagnostics_body(f, page_w, TOP - offset, offset);
                (TOP, content_h, Vec::new(), body)
            }
        }
    };
    Plan {
        page_y,
        content_h,
        fixed,
        body,
        modal: build_modal(f, width, height),
    }
}

fn content_from_end(end_screen: f32, offset: f32) -> f32 {
    (end_screen + offset - TOP).max(1.)
}

fn record_body(f: &Form, page_w: f32, start_y: f32, offset: f32) -> (f32, Vec<Widget>) {
    let x = LEFT;
    let right = x + page_w - 16.;
    let inner_w = page_w - 32.;
    let a = &f.settings.audio;
    let m = &f.meter;
    let mut body = Vec::new();
    let mut y = start_y;

    // 1. 多音源与双路电平
    let mut c = vec![
        text(
            rect(x + 16., y + 12., inner_w - 180., 24.),
            "多音源输入",
            Font::Emphasis,
            TextRole::Ink,
        ),
        text(
            rect(right - 210., y + 12., 210., 24.),
            "采集比例 0.1× ~ 3.0×",
            Font::Detail,
            TextRole::Sub,
        ),
        segment(
            rect(x + 16., y + 42., inner_w, 34.),
            vec![
                (
                    Control::SourceMode(AudioSourceMode::Mic),
                    "仅麦克风".into(),
                    a.source == AudioSourceMode::Mic,
                    "只采集麦克风输入",
                ),
                (
                    Control::SourceMode(AudioSourceMode::System),
                    "仅系统声音".into(),
                    a.source == AudioSourceMode::System,
                    "只采集电脑扬声器播放的声音",
                ),
                (
                    Control::SourceMode(AudioSourceMode::Mix),
                    "麦克风 + 系统声音".into(),
                    a.source == AudioSourceMode::Mix,
                    "同时采集麦克风与系统声音并混音",
                ),
            ],
        ),
    ];
    let bar_w = (inner_w - 180.).max(80.);
    let mic_lv = if m.mic_level > 0. {
        m.mic_level
    } else if a.source.uses_mic() {
        m.peak
    } else {
        0.
    };
    let sys_lv = if m.system_level > 0. {
        m.system_level
    } else if a.source.uses_system() {
        m.peak
    } else {
        0.
    };
    for (i, (label, lv)) in [("麦克风", mic_lv), ("系统声音", sys_lv)]
        .into_iter()
        .enumerate()
    {
        let ly = y + 86. + i as f32 * 26.;
        c.push(text(
            rect(x + 16., ly - 6., 76., 24.),
            label,
            Font::Detail,
            TextRole::Sub,
        ));
        c.push(Widget::Bar {
            r: rect(x + 94., ly + 1., bar_w, 10.),
            frac: lv.sqrt().clamp(0., 1.),
            rgb: if lv >= 0.98 {
                f.settings.accent.rgb()
            } else {
                ThemePalette::resolve(f.settings.theme, f.settings.accent).accent
            },
        });
        let db = if lv < 0.0001 {
            "−∞ dB".into()
        } else {
            format!("{:.0} dB", (20. * lv.log10()).round().min(0.))
        };
        c.push(text(
            rect(right - 76., ly - 6., 76., 24.),
            db,
            Font::Tick,
            TextRole::Sub,
        ));
    }
    c.push(slider_w(
        SliderId::MicGain,
        rect(x + 16., y + 140., inner_w, 44.),
        "麦克风音量比例",
        format!("{:.0}%", (a.mic_gain * 100.).round()),
        slider_fraction(SliderId::MicGain, a.mic_gain),
    ));
    c.push(slider_w(
        SliderId::SystemGain,
        rect(x + 16., y + 190., inner_w, 44.),
        "系统声音音量比例",
        format!("{:.0}%", (a.system_gain * 100.).round()),
        slider_fraction(SliderId::SystemGain, a.system_gain),
    ));
    let (w1, ny) = card_wrap(x, y, page_w, c);
    body.extend(w1);
    y = ny;

    // 2. 实时 DSP
    let mut c = vec![
        text(
            rect(x + 16., y + 12., inner_w - 200., 24.),
            "实时 DSP 音质",
            Font::Emphasis,
            TextRole::Ink,
        ),
        text(
            rect(right - 190., y + 12., 190., 24.),
            "保存后应用于新录音",
            Font::Detail,
            TextRole::Sub,
        ),
        segment(
            rect(x + 16., y + 42., inner_w, 34.),
            vec![
                (
                    Control::Dsp(DspFlag::Denoise),
                    "轻度降噪".into(),
                    a.denoise,
                    "轻度降噪，抑制环境底噪",
                ),
                (
                    Control::Dsp(DspFlag::Highpass),
                    "防喷麦高通".into(),
                    a.highpass,
                    "高通滤波减少喷麦低频冲击",
                ),
                (
                    Control::Dsp(DspFlag::Agc),
                    "AGC 防爆音".into(),
                    a.agc,
                    "自动增益控制，防止爆音与过小声音",
                ),
                (
                    Control::Dsp(DspFlag::Gate),
                    "人声门限".into(),
                    a.gate,
                    "低于门限的背景噪声不送入录音",
                ),
            ],
        ),
        slider_w(
            SliderId::GateDb,
            rect(x + 16., y + 86., inner_w - 120., 44.),
            "人声门限阈值（-70 ~ -15 dB）",
            format!("{:.0} dB", a.gate_threshold_db),
            slider_fraction(SliderId::GateDb, a.gate_threshold_db),
        ),
        field_at(
            FieldId::GateDb,
            rect(right - 96., y + 90., 96., 36.),
            "门限 dB，回车应用",
        ),
    ];
    c.push(text(
        rect(x + 16., y + 136., inner_w, 22.),
        "调整滑块或输入 dB 后按 Enter 应用；随底部「保存设置」写入配置文件。",
        Font::Detail,
        TextRole::Sub,
    ));
    let (w2, ny) = card_wrap(x, y, page_w, c);
    body.extend(w2);
    y = ny;

    // 3. 时长、分段与无声预警
    let col_w = (inner_w - 24.) / 3.;
    let mut c = Vec::new();
    labeled_field(
        &mut c,
        FieldId::MaxSecs,
        x + 16.,
        y + 12.,
        col_w,
        "最大录音时长（秒）",
    );
    labeled_field(
        &mut c,
        FieldId::SegmentSecs,
        x + 16. + col_w + 12.,
        y + 12.,
        col_w,
        "自动分段秒数",
    );
    labeled_field(
        &mut c,
        FieldId::SilenceWarnSecs,
        x + 16. + (col_w + 12.) * 2.,
        y + 12.,
        col_w,
        "无声预警（秒）",
    );
    c.push(wrap_text(
        rect(x + 16., y + 76., inner_w, 40.),
        "最大时长 0 表示不限（≤86400 秒）；自动分段填 0 关闭或 ≥30 秒；无声预警 0 关闭或 ≤600 秒。",
        TextRole::Sub,
    ));
    c.extend(grid_b(
        x + 16.,
        inner_w,
        y + 122.,
        34.,
        2,
        10.,
        vec![
            bwith_hint(
                bn(Control::ApplyAudioNumbers, "应用时长与门限"),
                "校验并应用本页音频数值设置",
            ),
            bwith_hint(
                bprim(Control::SaveSettingsNow, "立即保存音频设置"),
                "校验全部设置并立即写入配置文件",
            ),
        ],
    ));
    let (w3, ny) = card_wrap(x, y, page_w, c);
    body.extend(w3);
    y = ny;

    // 4. 优先级与外部导入
    let mut c = vec![
        text(
            rect(x + 16., y + 12., inner_w - 270., 24.),
            "麦克风优先级列表",
            Font::Emphasis,
            TextRole::Ink,
        ),
        to_btn(
            bwith_hint(
                bn(Control::ImportAudio, "导入外部音频"),
                "选择 WAV / M4A / MP3 / OGG 导入录音库，也可直接拖入窗口",
            ),
            rect(right - 112., y + 10., 112., 32.),
        ),
        to_btn(
            bwith_hint(
                bn(Control::PrefAddCurrent, "添加当前麦克风"),
                "把当前选择的麦克风加入优先级列表",
            ),
            rect(right - 252., y + 10., 132., 32.),
        ),
    ];
    if a.preferred_devices.is_empty() {
        c.push(text(
            rect(x + 16., y + 52., inner_w, 26.),
            "尚未设置优先级；未命中时按当前选择与系统默认设备采集。",
            Font::Detail,
            TextRole::Sub,
        ));
    } else {
        for (i, id) in a.preferred_devices.iter().enumerate() {
            let ry = y + 50. + i as f32 * 36.;
            let name = f
                .devices
                .iter()
                .find(|d| &d.id == id)
                .map(|d| d.name.as_str())
                .unwrap_or(id.as_str());
            c.push(Widget::RowItem {
                id: Control::PrefUp(i),
                r: rect(x + 16., ry, inner_w - 190., 30.),
                title: format!("{}. {}", i + 1, name),
                subtitle: String::new(),
                right: String::new(),
                active: false,
                hint: "点击将该设备上移一位（也可点右侧按钮调整）".into(),
            });
            let bx = right - 170.;
            for (j, (cid, lbl)) in [
                (Control::PrefUp(i), "上移"),
                (Control::PrefDown(i), "下移"),
                (Control::PrefRemove(i), "移除"),
            ]
            .into_iter()
            .enumerate()
            {
                c.push(to_btn(
                    bn(cid, lbl),
                    rect(bx + j as f32 * 58., ry - 1., 54., 32.),
                ));
            }
        }
    }
    let (w4, ny) = card_wrap(x, y, page_w, c);
    body.extend(w4);
    let _ = offset;
    (content_from_end(ny - GAP, offset), body)
}

fn delivery_body(f: &Form, page_w: f32, start_y: f32, offset: f32) -> (f32, Vec<Widget>) {
    let x = LEFT;
    let right = x + page_w - 16.;
    let inner_w = page_w - 32.;
    let mut body = Vec::new();
    let mut y = start_y;

    // 存储占用总览
    let active_rows: Vec<&HistoryRow> = f
        .history
        .iter()
        .filter(|r| r.deleted_at.is_none())
        .collect();
    let trash_rows: Vec<&HistoryRow> = f
        .history
        .iter()
        .filter(|r| r.deleted_at.is_some())
        .collect();
    let total_bytes: u64 = active_rows.iter().map(|r| r.bytes).sum();
    let trash_bytes: u64 = trash_rows.iter().map(|r| r.bytes).sum();
    let mut c = vec![
        text(
            rect(x + 16., y + 12., inner_w - 270., 24.),
            "存储占用总览",
            Font::Emphasis,
            TextRole::Ink,
        ),
        to_btn(
            bn(Control::CleanupTrash, "自动清理"),
            rect(right - 92., y + 10., 92., 32.),
        ),
        to_btn(
            bwith_hint(
                bn(Control::MigrateStorage, "迁移存储目录"),
                "选择新的录音保存目录并迁移现有录音文件",
            ),
            rect(right - 210., y + 10., 110., 32.),
        ),
        text(
            rect(x + 16., y + 42., inner_w, 22.),
            format!(
                "正常录音 {} 条 · {}    回收站 {} 条 · {}",
                active_rows.len(),
                crate::settings::view::history::file_size(total_bytes),
                trash_rows.len(),
                crate::settings::view::history::file_size(trash_bytes)
            ),
            Font::Detail,
            TextRole::Sub,
        ),
    ];
    let mut by = y + 72.;
    for fmt in AudioFormat::ALL {
        let sum: u64 = active_rows
            .iter()
            .filter(|r| r.format == fmt)
            .map(|r| r.bytes)
            .sum();
        let share = if total_bytes > 0 {
            sum as f32 / total_bytes as f32
        } else {
            0.
        };
        c.push(text(
            rect(x + 16., by - 4., 90., 22.),
            fmt.name(),
            Font::Detail,
            TextRole::Ink,
        ));
        c.push(Widget::Bar {
            r: rect(x + 96., by + 3., (inner_w - 210.).max(60.), 8.),
            frac: share,
            rgb: f.settings.accent.rgb(),
        });
        c.push(text(
            rect(right - 106., by - 4., 106., 22.),
            format!("{:.0}%", share * 100.),
            Font::Detail,
            TextRole::Sub,
        ));
        by += 24.;
    }
    let suggestion = if trash_rows.is_empty() {
        "存储状态健康；清理回收站或迁移目录可释放更多磁盘空间。".to_string()
    } else {
        format!(
            "建议：「最近删除」中有 {} 条录音，清空后可释放约 {}。",
            trash_rows.len(),
            crate::settings::view::history::file_size(trash_bytes)
        )
    };
    c.push(wrap_text(
        rect(x + 16., by + 2., inner_w, 38.),
        suggestion,
        TextRole::Sub,
    ));
    let (w1, ny) = card_wrap(x, y, page_w, c);
    body.extend(w1);
    y = ny;

    // 命名模板与回收站保留天数
    let mut c = vec![
        text(
            rect(x + 16., y + 12., inner_w - 120., 24.),
            "命名模板与回收站保留",
            Font::Emphasis,
            TextRole::Ink,
        ),
        to_btn(
            bn(Control::ApplyNaming, "应用模板"),
            rect(right - 92., y + 10., 92., 32.),
        ),
    ];
    labeled_field(
        &mut c,
        FieldId::NamingTemplate,
        x + 16.,
        y + 40.,
        inner_w,
        "命名模板（支持 {YYYYMMDD} {HHmm} {app} {format} {label} {id}）",
    );
    c.push(text(
        rect(x + 16., y + 104., 140., 30.),
        "回收站保留天数",
        Font::Detail,
        TextRole::Ink,
    ));
    let keep = f.settings.library_prefs.trash_keep_days;
    let keep_items: Vec<_> = [0u32, 1, 3, 7, 14, 30]
        .into_iter()
        .map(|d| {
            (
                Control::TrashKeepDays(d),
                if d == 0 {
                    "不清理".into()
                } else {
                    format!("{d} 天")
                },
                keep == d,
                if d == 0 {
                    "不自动清理回收站".to_string()
                } else {
                    format!("回收站保留 {d} 天")
                },
            )
        })
        .collect();
    c.push(segment(
        rect(x + 150., y + 102., (inner_w - 134.).max(120.), 32.),
        keep_items,
    ));
    let (w2, ny) = card_wrap(x, y, page_w, c);
    body.extend(w2);
    y = ny;

    // 规则列表
    let profiles = &f.settings.profiles;
    let sel_idx = selected_rule_index(f);
    let mut lc = vec![
        text(
            rect(x + 16., y + 12., inner_w - 230., 24.),
            format!("按应用自定义投递规则（{}）", profiles.len()),
            Font::Emphasis,
            TextRole::Ink,
        ),
        to_btn(
            bn(Control::RuleNew, "新增规则"),
            rect(right - 198., y + 10., 88., 32.),
        ),
        to_btn(
            bwith_hint(
                bn(Control::RuleBuiltinMenu, "内置模板…"),
                "从常见应用与网页预设中添加规则模板",
            ),
            rect(right - 104., y + 10., 104., 32.),
        ),
    ];
    if profiles.is_empty() {
        lc.push(text(
            rect(x + 16., y + 52., inner_w, 26.),
            "暂无自定义规则；内置规则仍在底层生效，可点击「内置模板…」添加覆盖项。",
            Font::Detail,
            TextRole::Sub,
        ));
    } else {
        for (i, p) in profiles.iter().enumerate() {
            let ry = y + 48. + i as f32 * 40.;
            let mode = p
                .mode
                .map_or("默认模式".to_string(), |m| m.label().to_string());
            let fmt = p
                .format
                .map_or("默认格式".to_string(), |fm| fm.name().to_string());
            let right_txt = format!(
                "{} · {}{}",
                p.strategy.name(),
                mode,
                if p.hotkey_disabled {
                    " · 热键禁用"
                } else {
                    ""
                }
            );
            lc.push(Widget::RowItem {
                id: Control::RuleSelect(i),
                r: rect(x + 66., ry, inner_w - 50., 34.),
                title: format!("{} · {}", p.name, p.pattern),
                subtitle: String::new(),
                right: if right_txt.chars().count() > 28 {
                    right_txt.chars().take(28).collect::<String>()
                } else {
                    right_txt
                },
                active: sel_idx == Some(i),
                hint: format!(
                    "选择编辑此规则 · 覆盖格式 {fmt} · 上限 {} 秒 / {} 字节",
                    p.max_seconds, p.max_bytes
                ),
            });
            lc.push(to_btn(
                ba(
                    Control::RuleToggleEnabled(i),
                    if p.enabled { "启用" } else { "停用" },
                    p.enabled,
                ),
                rect(x + 16., ry, 44., 34.),
            ));
        }
    }
    let (lw, ny) = card_wrap(x, y, page_w, lc);
    body.extend(lw);
    y = ny;

    // 选中规则编辑表单
    if let Some(idx) = sel_idx.filter(|&i| i < profiles.len()) {
        let p = &profiles[idx];
        let mut ec = vec![
            text(
                rect(x + 16., y + 12., 110., 24.),
                "规则编辑",
                Font::Emphasis,
                TextRole::Ink,
            ),
            to_btn(
                BSpec {
                    style: BtnStyle::Danger,
                    ..bn(Control::RuleDelete, "删除")
                },
                rect(right - 290., y + 10., 68., 32.),
            ),
            to_btn(
                bprim(Control::RuleApply, "应用规则"),
                rect(right - 214., y + 10., 92., 32.),
            ),
            to_btn(
                bprim(Control::RuleApplySave, "应用并保存"),
                rect(right - 114., y + 10., 114., 32.),
            ),
        ];
        let half = (inner_w - 12.) / 2.;
        labeled_field(
            &mut ec,
            FieldId::RuleName,
            x + 16.,
            y + 50.,
            half,
            "规则名称",
        );
        labeled_field(
            &mut ec,
            FieldId::RulePattern,
            x + 28. + half,
            y + 50.,
            half,
            "匹配内容（进程名或窗口关键词）",
        );
        labeled_field(
            &mut ec,
            FieldId::RuleMaxSecs,
            x + 16.,
            y + 112.,
            half,
            "单条时长上限秒数（0 不限，≤86400）",
        );
        labeled_field(
            &mut ec,
            FieldId::RuleMaxMb,
            x + 28. + half,
            y + 112.,
            half,
            "单条体积上限 MB（0 不限）",
        );

        let label_w = 72.;
        let seg_x = x + 16. + label_w + 8.;
        let seg_w = inner_w - label_w - 24.;
        ec.push(text(
            rect(x + 16., y + 178., label_w, 30.),
            "匹配方式",
            Font::Detail,
            TextRole::Sub,
        ));
        ec.push(segment(
            rect(seg_x, y + 176., seg_w, 32.),
            vec![
                (
                    Control::RuleMatchKind(MatchKind::Exe),
                    "进程名".into(),
                    p.match_kind == MatchKind::Exe,
                    "按应用程序 exe 名称匹配",
                ),
                (
                    Control::RuleMatchKind(MatchKind::TitleContains),
                    "标题包含".into(),
                    p.match_kind == MatchKind::TitleContains,
                    "按窗口标题关键词匹配",
                ),
                (
                    Control::RuleMatchKind(MatchKind::ProcessOrTitle),
                    "进程或标题".into(),
                    p.match_kind == MatchKind::ProcessOrTitle,
                    "进程名或窗口标题任一命中",
                ),
            ],
        ));
        ec.push(text(
            rect(x + 16., y + 218., label_w, 30.),
            "投递策略",
            Font::Detail,
            TextRole::Sub,
        ));
        ec.push(segment(
            rect(seg_x, y + 216., seg_w, 32.),
            vec![
                (
                    Control::RuleStrategy(DeliveryStrategy::Auto),
                    "智能适配".into(),
                    p.strategy == DeliveryStrategy::Auto,
                    "根据目标窗口自动选择最稳策略",
                ),
                (
                    Control::RuleStrategy(DeliveryStrategy::UiAttach),
                    "界面注入".into(),
                    p.strategy == DeliveryStrategy::UiAttach,
                    "尝试定位输入框附加文件",
                ),
                (
                    Control::RuleStrategy(DeliveryStrategy::ClipboardPaste),
                    "剪贴板".into(),
                    p.strategy == DeliveryStrategy::ClipboardPaste,
                    "复制文件并模拟 Ctrl+V",
                ),
                (
                    Control::RuleStrategy(DeliveryStrategy::DragDrop),
                    "模拟拖拽".into(),
                    p.strategy == DeliveryStrategy::DragDrop,
                    "模拟文件拖拽到目标窗口",
                ),
                (
                    Control::RuleStrategy(DeliveryStrategy::CopyOnly),
                    "仅复制".into(),
                    p.strategy == DeliveryStrategy::CopyOnly,
                    "只复制到剪贴板，不自动粘贴",
                ),
            ],
        ));
        ec.push(text(
            rect(x + 16., y + 258., label_w, 30.),
            "格式覆盖",
            Font::Detail,
            TextRole::Sub,
        ));
        let mut fmt_items = vec![(
            Control::RuleFormat(None),
            "默认".into(),
            p.format.is_none(),
            "跟随全局默认音频格式".to_string(),
        )];
        for fmt in AudioFormat::ALL {
            fmt_items.push((
                Control::RuleFormat(Some(fmt)),
                fmt.name().into(),
                p.format == Some(fmt),
                format!("投递此应用时优先转为 {}", fmt.description()),
            ));
        }
        ec.push(Widget::Segment {
            r: rect(seg_x, y + 256., seg_w, 32.),
            items: fmt_items,
        });

        ec.push(text(
            rect(x + 16., y + 298., label_w, 30.),
            "动作覆盖",
            Font::Detail,
            TextRole::Sub,
        ));
        let mut mode_items = vec![(
            Control::RuleMode(None),
            "默认".into(),
            p.mode.is_none(),
            "跟随全局默认投递方式".to_string(),
        )];
        for m in CodexMode::ALL {
            mode_items.push((
                Control::RuleMode(Some(m)),
                m.label().into(),
                p.mode == Some(m),
                format!("投递动作覆盖为{}", m.label()),
            ));
        }
        ec.push(Widget::Segment {
            r: rect(seg_x, y + 296., seg_w, 32.),
            items: mode_items,
        });

        ec.extend(grid_b(
            x + 16.,
            inner_w,
            y + 336.,
            34.,
            2,
            10.,
            vec![
                ba(
                    Control::RuleEnabledToggle,
                    if p.enabled {
                        "✓ 规则已启用"
                    } else {
                        "规则已停用"
                    },
                    p.enabled,
                ),
                ba(
                    Control::RuleHotkeyToggle,
                    if p.hotkey_disabled {
                        "✓ 已禁用此应用热键"
                    } else {
                        "允许此应用使用热键"
                    },
                    p.hotkey_disabled,
                ),
            ],
        ));
        let (ew, ny) = card_wrap(x, y, page_w, ec);
        body.extend(ew);
        y = ny;
    }
    (content_from_end(y - GAP, offset), body)
}

fn history_list_plan(f: &Form, page_w: f32, width: f32) -> (f32, f32, Vec<Widget>, Vec<Widget>) {
    let x = LEFT;
    let right = x + page_w;
    let in_trash = f.library_query.in_trash;
    let mut fixed = Vec::new();

    // 第一行：四个视图标签 + 搜索框（Search 使用内部输入框矩形，外框由 View 绘制）。
    let sw = search_w_for(page_w);
    let tabs_w = (page_w - sw - 10.).max(180.);
    fixed.push(segment(
        rect(x, TOP, tabs_w, 36.),
        vec![
            (
                Control::Show(Filter::All),
                "全部".into(),
                !in_trash && f.list.filter == Filter::All,
                "查看全部未删除录音",
            ),
            (
                Control::Show(Filter::Favorites),
                "收藏".into(),
                !in_trash && f.list.filter == Filter::Favorites,
                "只看星标收藏录音",
            ),
            (
                Control::Show(Filter::Pending),
                "待处理".into(),
                !in_trash && f.list.filter == Filter::Pending,
                "查看尚未成功投递的录音",
            ),
            (
                Control::ToggleTrash,
                "最近删除".into(),
                in_trash,
                "打开最近删除（回收站）视图",
            ),
        ],
    ));
    let search_outer_x = right - sw;
    fixed.push(field_at(
        FieldId::Search,
        rect(search_outer_x + 25., TOP, (sw - 52.).max(60.), 38.),
        "按标题、日期、标签或格式查找，Ctrl + F",
    ));

    let mut y = TOP + 44.;
    // 第二行：格式、目标应用、时长、日期、排序五个循环筛选按钮。
    let fmt_lbl = f
        .library_query
        .format
        .map_or("格式:全部".into(), |fm| format!("格式:{}", fm.name()));
    let app_lbl = f
        .library_query
        .target_app
        .as_ref()
        .map_or("应用:全部".into(), |a| {
            let short: String = a.chars().take(5).collect();
            format!("应用:{short}")
        });
    let dur_lbl = match f.library_query.duration {
        DurationFilter::Any => "时长:不限",
        DurationFilter::Under30s => "<30 秒",
        DurationFilter::S30to120s => "30-120 秒",
        DurationFilter::Over120s => ">120 秒",
    };
    let date_lbl = match f.library_query.date {
        DateFilter::All => "日期:全部",
        DateFilter::Today => "今天",
        DateFilter::Last7Days => "近 7 天",
        DateFilter::Last30Days => "近 30 天",
    };
    let sort_lbl = match f.library_query.sort {
        SortBy::TimeDesc => "时间 ↓",
        SortBy::TimeAsc => "时间 ↑",
        SortBy::DurationDesc => "时长 ↓",
        SortBy::DurationAsc => "时长 ↑",
        SortBy::SizeDesc => "体积 ↓",
        SortBy::SizeAsc => "体积 ↑",
    };
    fixed.extend(grid_b(
        x,
        page_w,
        y,
        32.,
        6,
        5.,
        vec![
            bwith_hint(
                bn(Control::FilterFormat, fmt_lbl),
                "点击切换音频格式筛选（全部 / M4A / Opus / MP3 / WAV）",
            ),
            bwith_hint(bn(Control::FilterApp, app_lbl), "点击切换目标应用筛选"),
            bwith_hint(bn(Control::FilterDuration, dur_lbl), "点击切换时长区间筛选"),
            bwith_hint(
                bn(Control::FilterDate, date_lbl),
                "点击切换创建日期范围筛选",
            ),
            bwith_hint(
                bn(Control::FilterSort, sort_lbl),
                "点击弹出时间/时长/体积升降序菜单",
            ),
            bwith_hint(
                bn(Control::ImportAudio, "导入"),
                "导入外部 WAV / M4A / MP3 / OGG 音频到录音库",
            ),
        ],
    ));
    y += 38.;

    // 第三行：标签多选 chips（单行自适应宽度，回收站视图同样显示以保证筛选条件可见可清除）。
    {
        let opts = f.tag_options();
        if !opts.is_empty() || !f.library_query.tags.is_empty() {
            let mut cx = x;
            let show = opts.len().min(10);
            for (i, (tag, count)) in opts.iter().enumerate().take(show) {
                let active = f
                    .library_query
                    .tags
                    .iter()
                    .any(|t| t.eq_ignore_ascii_case(tag));
                let lbl = format!("{}{}·{}", if active { "✓" } else { "" }, tag, count);
                let want = (lbl.chars().count() as f32 * 13.5 + 16.).clamp(54., 136.);
                if cx + want > x + page_w + 0.5 {
                    continue;
                }
                fixed.push(to_btn(
                    ba(Control::ToggleTagFilter(i), lbl, active),
                    rect(cx, y, want, 24.),
                ));
                cx += want + 6.;
            }
            y += 30.;
        }
    }

    // 批量操作栏：固定两行五列网格，卡片高度恒定为 86，窄屏绝不换行溢出。
    let card_top = y;
    fixed.push(Widget::Card(rect(x, card_top, page_w, 86.)));
    let bx = x + 12.;
    let bw = page_w - 24.;
    let cw5 = (bw - 4. * 6.) / 5.;
    let col_rect = |col: usize, row_y: f32| rect(bx + col as f32 * (cw5 + 6.), row_y, cw5, 30.);
    let r1 = card_top + 10.;
    let r2 = card_top + 46.;
    if !in_trash {
        let n = f.selected_ids.len();
        let preset_active = f
            .batch_preset
            .as_ref()
            .is_some_and(|id| f.settings.export_presets.iter().any(|p| &p.id == id));
        fixed.push(to_btn(
            bwith_hint(bn(Control::BatchFav(true), "收藏"), "批量收藏所选录音"),
            col_rect(0, r1),
        ));
        fixed.push(to_btn(
            bwith_hint(
                bn(Control::BatchFav(false), "取消收藏"),
                "批量取消所选录音的收藏",
            ),
            col_rect(1, r1),
        ));
        fixed.push(field_at(
            FieldId::BatchTags,
            col_rect(2, r1),
            "输入要批量添加的标签，多个用逗号分隔",
        ));
        fixed.push(to_btn(
            bn(Control::BatchTagApply, "打标签"),
            col_rect(3, r1),
        ));
        fixed.push(to_btn(
            bwith_hint(
                bn(
                    Control::ClearSelection,
                    if n > 0 {
                        format!("清空选择 ({n})")
                    } else {
                        "清空选择".to_string()
                    },
                ),
                "显示当前已选条数，点击清空多选",
            ),
            col_rect(4, r1),
        ));
        fixed.push(to_btn(
            bwith_hint(
                bn(Control::BatchFormatCycle, f.batch_format.name()),
                "点击切换批量导出的目标音频格式",
            ),
            col_rect(0, r2),
        ));
        fixed.push(to_btn(
            ba(
                Control::BatchPresetCycle,
                if preset_active {
                    "预设✓"
                } else {
                    "预设默认"
                },
                preset_active,
            ),
            col_rect(1, r2),
        ));
        fixed.push(to_btn(
            bn(Control::BatchExport, "批量导出"),
            col_rect(2, r2),
        ));
        fixed.push(to_btn(bn(Control::BatchMerge, "合并"), col_rect(3, r2)));
        fixed.push(to_btn(
            bn(Control::BatchTrash, "移入回收站"),
            col_rect(4, r2),
        ));
    } else {
        let armed = |key: &str| f.confirm_arm.as_ref().is_some_and(|(k, _)| k == key);
        let purge_lbl = if armed("purge_batch") {
            "再点确认"
        } else {
            "彻底删除"
        };
        let empty_lbl = if armed("empty_trash") {
            "再点清空"
        } else {
            "清空回收站"
        };
        let cur_days = f.settings.library_prefs.trash_keep_days;
        let next_days = match cur_days {
            0 => 1,
            1 => 3,
            3 => 7,
            7 => 14,
            14 => 30,
            _ => 0,
        };
        fixed.push(to_btn(
            bn(Control::RestoreBatch, "批量还原"),
            col_rect(0, r1),
        ));
        fixed.push(to_btn(
            BSpec {
                style: BtnStyle::Danger,
                ..bn(Control::PurgeBatch, purge_lbl)
            },
            col_rect(1, r1),
        ));
        fixed.push(to_btn(
            BSpec {
                style: BtnStyle::Danger,
                ..bn(Control::EmptyTrash, empty_lbl)
            },
            col_rect(2, r1),
        ));
        fixed.push(to_btn(
            bwith_hint(
                bn(
                    Control::TrashKeepDays(next_days),
                    format!("保留{cur_days}天"),
                ),
                "点击切换回收站自动清理保留天数",
            ),
            col_rect(3, r1),
        ));
        fixed.push(to_btn(
            bn(Control::CleanupTrash, "自动清理"),
            col_rect(4, r1),
        ));
        fixed.push(to_btn(bn(Control::ShowTrash, "返回列表"), col_rect(0, r2)));
        fixed.push(to_btn(
            bn(Control::ClearSelection, "取消勾选"),
            col_rect(1, r2),
        ));
    }
    let page_y = card_top + 86. + 8.;
    let content_h = (f.list.rows.len() as f32 * ROW + 8.).max(80.);
    let _ = (width, right);
    (page_y, content_h, fixed, Vec::new())
}

fn studio_body_impl(f: &Form, page_w: f32, start_y: f32, offset: f32) -> (f32, Vec<Widget>) {
    let Some(s) = &f.studio else {
        return (1., Vec::new());
    };
    let x = LEFT;
    let right = x + page_w - 16.;
    let inner_w = page_w - 32.;
    let mut body = Vec::new();
    let mut y = start_y;
    let doc = &s.doc;

    // 1. 非破坏性剪辑与变速/AB/循环
    let mut c = Vec::new();
    c.extend(grid_b(
        x + 16.,
        inner_w,
        y + 12.,
        34.,
        4,
        8.,
        vec![
            bn(Control::KeepSelectionDoc, "保留选区"),
            BSpec {
                style: BtnStyle::Primary,
                ..bn(Control::DeleteSelectionDoc, "删除选区（挖除）")
            },
            bn(Control::ResetToOriginalDoc, "重置为原始"),
            bn(Control::SaveEditDoc, "保存剪辑方案"),
        ],
    ));
    c.push(text(
        rect(x + 16., y + 56., 44., 30.),
        "变速",
        Font::Detail,
        TextRole::Sub,
    ));
    let speed_seg_w = ((inner_w - 140.) * 0.62).max(150.);
    c.push(segment(
        rect(x + 62., y + 54., speed_seg_w, 32.),
        [100u32, 115, 125, 150]
            .into_iter()
            .map(|v| {
                (
                    Control::DocSpeed(v),
                    format!(
                        "{}x",
                        if v == 100 {
                            "1.0".into()
                        } else {
                            format!("{:.2}", v as f32 / 100.)
                                .trim_end_matches('0')
                                .to_string()
                        }
                    ),
                    (doc.speed - v as f32 / 100.).abs() < 0.01,
                    format!("不变调变速导出/试听为 {}%", v),
                )
            })
            .collect(),
    ));
    c.push(field_at(
        FieldId::Speed,
        rect(
            x + 62. + speed_seg_w + 10.,
            y + 52.,
            (inner_w - 62. - speed_seg_w - 26.).max(70.),
            36.,
        ),
        "自定义倍速 0.5~2.0，回车应用",
    ));
    let ab_w = (inner_w * 0.36).clamp(110., 190.);
    c.push(segment(
        rect(x + 16., y + 96., ab_w, 32.),
        vec![
            (
                Control::AbMode(true),
                "A 原始".into(),
                s.ab_original,
                "试听未加剪辑方案的原始录音",
            ),
            (
                Control::AbMode(false),
                "B 处理后".into(),
                !s.ab_original,
                "试听当前 EditDoc 处理后的声音",
            ),
        ],
    ));
    let rest_w = inner_w - 16. - ab_w - 12.;
    c.extend(grid_b(
        x + 16. + ab_w + 12.,
        rest_w,
        y + 95.,
        34.,
        2,
        8.,
        vec![
            ba(Control::LoopToggle, "循环选区", s.loop_range),
            ba(Control::AutoFollowToggle, "自动跟随", s.auto_follow),
        ],
    ));
    c.push(text(
        rect(x + 16., y + 136., 64., 30.),
        "试听倍速",
        Font::Detail,
        TextRole::Sub,
    ));
    c.push(segment(
        rect(x + 84., y + 134., inner_w - 68., 32.),
        [
            (75u32, "0.75x"),
            (100, "1.0x"),
            (125, "1.25x"),
            (150, "1.5x"),
            (200, "2.0x"),
        ]
        .into_iter()
        .map(|(v, l)| {
            (
                Control::PreviewSpeed(v),
                l.to_string(),
                (s.preview_speed - v as f32 / 100.).abs() < 0.01,
                format!("试听播放倍速 {l}（只影响试听，不改导出 EditDoc.speed）"),
            )
        })
        .collect(),
    ));
    let (w1, ny) = card_wrap(x, y, page_w, c);
    body.extend(w1);
    y = ny;

    // 2. 增益、音效与码率
    let mut c = vec![
        slider_w(
            SliderId::DocGain,
            rect(x + 16., y + 8., inner_w - 144., 48.),
            "增益（-12 ~ +18 dB）",
            format!("{:+.1} dB", doc.gain_db),
            slider_fraction(SliderId::DocGain, doc.gain_db),
        ),
        field_at(
            FieldId::GainDb,
            rect(right - 128., y + 14., 76., 36.),
            "增益 dB，回车应用",
        ),
        to_btn(
            bn(Control::GainReset, "归零"),
            rect(right - 46., y + 14., 46., 36.),
        ),
        segment(
            rect(x + 16., y + 64., inner_w, 32.),
            vec![
                (
                    Control::FadeToggle,
                    "首尾微淡入淡出".into(),
                    doc.fade,
                    "15ms 首尾淡入淡出防爆音",
                ),
                (
                    Control::ClearVoiceToggle,
                    "清晰人声".into(),
                    doc.clear_voice,
                    "增强人声清晰度",
                ),
                (
                    Control::DocBoostToggle,
                    "一键提音量".into(),
                    doc.boost,
                    "按峰值自动提升音量最多 12 dB",
                ),
            ],
        ),
        text(
            rect(x + 16., y + 106., 40., 28.),
            "码率",
            Font::Detail,
            TextRole::Sub,
        ),
        segment(
            rect(x + 62., y + 104., inner_w - 46., 32.),
            [0u32, 64, 96, 128, 192]
                .into_iter()
                .map(|b| {
                    (
                        Control::Bitrate(b),
                        if b == 0 {
                            "自动".into()
                        } else {
                            format!("{b}")
                        },
                        doc.bitrate_kbps == b,
                        if b == 0 {
                            "默认编码码率".to_string()
                        } else {
                            format!("压缩导出码率 {b} kbps")
                        },
                    )
                })
                .collect(),
        ),
    ];

    c.extend(grid_b(
        x + 16.,
        inner_w,
        y + 144.,
        32.,
        2,
        8.,
        vec![
            bn(Control::StudioApplyNumbers, "应用增益与变速数值"),
            bwith_hint(
                bn(Control::SaveSettingsNow, "立即保存全局设置"),
                "保存设置页全部参数",
            ),
        ],
    ));
    let (w2, ny) = card_wrap(x, y, page_w, c);
    body.extend(w2);
    y = ny;

    // 3. 智能中间停顿压缩
    let col_w = (inner_w - 24.) / 3.;
    let mut c = Vec::new();
    labeled_field(
        &mut c,
        FieldId::SilenceDb,
        x + 16.,
        y + 12.,
        col_w,
        "阈值 dB（-65 ~ -20）",
    );
    labeled_field(
        &mut c,
        FieldId::SilenceMinMs,
        x + 16. + col_w + 12.,
        y + 12.,
        col_w,
        "最短静音判定 ms",
    );
    labeled_field(
        &mut c,
        FieldId::SilenceTargetMs,
        x + 16. + (col_w + 12.) * 2.,
        y + 12.,
        col_w,
        "目标停顿 ms",
    );
    c.extend(grid_b(
        x + 16.,
        inner_w,
        y + 78.,
        34.,
        3,
        8.,
        vec![
            ba(
                Control::SilencePreviewToggle,
                "预览静音高亮",
                s.silence_preview,
            ),
            BSpec {
                style: BtnStyle::Primary,
                ..bn(Control::SilenceApply, "一键应用压缩")
            },
            bn(Control::SilenceRestore, "一键还原"),
        ],
    ));
    c.push(wrap_text(
        rect(x + 16., y + 120., inner_w, 36.),
        "琥珀色带为已压缩的中间停顿；点击「预览静音高亮」可在应用前查看候选静音区间。",
        TextRole::Sub,
    ));
    let (w3, ny) = card_wrap(x, y, page_w, c);
    body.extend(w3);
    y = ny;

    // 4. 时间轴标记
    let markers = s.sorted_markers();
    let pages = markers.len().div_ceil(5).max(1);
    let page = s.marker_page.min(pages.saturating_sub(1));
    let mut c = vec![
        text(
            rect(x + 16., y + 12., inner_w - 180., 24.),
            format!("时间轴标记（共 {} 个）", markers.len()),
            Font::Emphasis,
            TextRole::Ink,
        ),
        to_btn(
            bn(Control::MarkerPrevPage, "‹"),
            rect(right - 104., y + 10., 28., 28.),
        ),
        text(
            rect(right - 74., y + 12., 42., 24.),
            format!("{}/{}", page + 1, pages),
            Font::Detail,
            TextRole::Sub,
        ),
        to_btn(
            bn(Control::MarkerNextPage, "›"),
            rect(right - 28., y + 10., 28., 28.),
        ),
    ];
    for row in 0..5 {
        let idx = page * 5 + row;
        let ry = y + 44. + row as f32 * 32.;
        if let Some(m) = markers.get(idx) {
            let secs = m.position.max(0.);
            let total_tenths = (secs * 10.).round() as u64;
            let right_txt = format!(
                "{:02}:{:02}.{:01}",
                total_tenths / 600,
                (total_tenths / 10) % 60,
                total_tenths % 10
            );
            c.push(Widget::RowItem {
                id: Control::JumpMarker(idx),
                r: rect(x + 16., ry, inner_w - 120., 28.),
                title: format!("{}.  {}", idx + 1, m.label),
                subtitle: String::new(),
                right: right_txt,
                active: s.selected_marker_id.as_deref() == Some(m.id.as_str()),
                hint: "点击定位光标到该标记（试听中会跳转播放位置）".into(),
            });
            c.push(to_btn(
                bn(Control::SelectMarker(idx), "改名"),
                rect(right - 100., ry, 54., 28.),
            ));
            c.push(to_btn(
                BSpec {
                    style: BtnStyle::Danger,
                    ..bn(Control::DeleteMarkerAt(idx), "删")
                },
                rect(right - 42., ry, 42., 28.),
            ));
        }
    }
    if markers.len() < 4 {
        c.push(text(
            rect(x + 20., y + 188., inner_w - 40., 20.),
            "提示：点击列表定位光标；在下方输入名称后点「打标记」或按 M 添加新标记。",
            Font::Detail,
            TextRole::Sub,
        ));
    }
    let field_w = (inner_w - 190.).max(110.);
    c.push(field_at(
        FieldId::MarkerName,
        rect(x + 16., y + 212., field_w, 36.),
        "标记名称（留空自动编号）",
    ));
    c.push(to_btn(
        bprim(Control::AddMarker, "打标记 M"),
        rect(x + 16. + field_w + 10., y + 212., 82., 36.),
    ));
    c.push(to_btn(
        bn(Control::RenameMarker, "重命名"),
        rect(
            x + 16. + field_w + 100.,
            y + 212.,
            (inner_w - field_w - 100.).max(54.),
            36.,
        ),
    ));
    c.extend(grid_b(
        x + 16.,
        inner_w,
        y + 256.,
        34.,
        4,
        8.,
        vec![
            bn(Control::PrevMarker, "上一标记 ["),
            bn(Control::NextMarker, "下一标记 ]"),
            bn(Control::DeleteMarker, "删除选中"),
            BSpec {
                style: BtnStyle::Primary,
                ..bn(Control::SplitMarkers, "按标记拆分")
            },
        ],
    ));
    let (w4, ny) = card_wrap(x, y, page_w, c);
    body.extend(w4);
    y = ny;

    // 5. 预设套用与另存/投递
    let presets = &f.settings.export_presets;
    let menu_w = 96.;
    let avail_w = inner_w - menu_w - 10.;
    let show_n = presets.len().min(4);
    let mut c = Vec::new();
    if show_n == 0 {
        c.push(text(
            rect(x + 16., y + 12., avail_w, 30.),
            "暂无导出预设",
            Font::Detail,
            TextRole::Sub,
        ));
    } else {
        let cw = ((avail_w - 8. * (show_n as f32 - 1.)).max(20.)) / show_n as f32;
        for (i, p) in presets.iter().enumerate().take(show_n) {
            c.push(to_btn(
                ba(
                    Control::ApplyPreset(i),
                    p.name.clone(),
                    s.preset_id.as_deref() == Some(p.id.as_str()),
                ),
                rect(x + 16. + i as f32 * (cw + 8.), y + 12., cw, 32.),
            ));
        }
    }
    c.push(to_btn(
        bn(Control::StudioPresetMenu, "更多预设…"),
        rect(right - menu_w, y + 12., menu_w, 32.),
    ));
    c.push(text(
        rect(x + 16., y + 56., 72., 28.),
        "导出格式",
        Font::Detail,
        TextRole::Sub,
    ));
    c.push(segment(
        rect(x + 92., y + 54., inner_w - 76., 32.),
        AudioFormat::ALL
            .into_iter()
            .map(|fm| {
                (
                    Control::ExportFormat(fm),
                    fm.name().into(),
                    s.format == fm,
                    fm.description(),
                )
            })
            .collect(),
    ));
    c.extend(grid_b(
        x + 16.,
        inner_w,
        y + 96.,
        36.,
        2,
        10.,
        vec![
            bwith_hint(
                bprim(Control::SaveEditAsNew, "另存为新录音到录音库"),
                "保留原录音，把当前 EditDoc 渲染成新录音入库",
            ),
            BSpec {
                style: BtnStyle::Primary,
                ..bn(Control::DeliverStudio, "投递当前剪辑结果")
            },
        ],
    ));
    let (w5, ny) = card_wrap(x, y, page_w, c);
    body.extend(w5);
    (content_from_end(ny - GAP, offset), body)
}

fn preferences_body(f: &Form, page_w: f32, start_y: f32, offset: f32) -> (f32, Vec<Widget>) {
    let x = LEFT;
    let right = x + page_w - 16.;
    let inner_w = page_w - 32.;
    let s = &f.settings;
    let mut body = Vec::new();
    let mut y = start_y;

    // 主题与强调色
    let mut c = vec![text(
        rect(x + 16., y + 12., 90., 30.),
        "主题模式",
        Font::Detail,
        TextRole::Sub,
    )];
    c.push(segment(
        rect(x + 100., y + 10., inner_w - 84., 34.),
        [
            (ThemeMode::Dark, "深色"),
            (ThemeMode::Light, "浅色"),
            (ThemeMode::System, "跟随系统"),
        ]
        .into_iter()
        .map(|(m, l)| {
            (
                Control::Theme(m),
                l.into(),
                s.theme == m,
                format!("{}主题", l),
            )
        })
        .collect(),
    ));
    for (i, ac) in AccentColor::ALL.into_iter().enumerate() {
        let sw = ((inner_w - 4. * 10.) / 5.).max(40.);
        c.push(Widget::Swatch {
            id: Control::Accent(ac),
            r: rect(x + 16. + i as f32 * (sw + 10.), y + 54., sw, 38.),
            rgb: ac.rgb(),
            label: ac.name().to_string(),
            selected: s.accent == ac,
        });
    }
    let (w, ny) = card_wrap(x, y, page_w, c);
    body.extend(w);
    y = ny;

    // 8 套快捷键
    let mut c = vec![
        text(
            rect(x + 16., y + 12., inner_w - 210., 24.),
            "多套快捷键方案（点击后按键录入）",
            Font::Emphasis,
            TextRole::Ink,
        ),
        to_btn(
            bn(Control::CheckHotkeys, "检测冲突"),
            rect(right - 92., y + 10., 92., 32.),
        ),
        to_btn(
            bn(Control::SaveSettingsNow, "立即保存"),
            rect(right - 196., y + 10., 96., 32.),
        ),
    ];
    let col_w = (inner_w - 14.) / 2.;
    for (i, slot) in HotkeySlot::ALL.into_iter().enumerate() {
        let cx = x + 16. + (i % 2) as f32 * (col_w + 14.);
        let cy = y + 46. + (i / 2) as f32 * 44.;
        let binding_here = f.binding && f.binding_target == Some(slot);
        let label = if binding_here {
            "请按键…".to_string()
        } else {
            slot.get(&s.hotkeys, &s.hotkey)
                .map(|k| k.display_name())
                .unwrap_or_else(|| "未设置".into())
        };
        c.push(text(
            rect(cx, cy + 4., 74., 28.),
            slot.short_name(),
            Font::Detail,
            TextRole::Ink,
        ));
        let clear_w = if slot == HotkeySlot::Main { 0. } else { 42. };
        let bw = (col_w - 74. - clear_w - 6.).max(60.);
        c.push(to_btn(
            ba(Control::BindHotkey(slot), label, binding_here),
            rect(cx + 74., cy, bw, 34.),
        ));
        if slot != HotkeySlot::Main {
            c.push(to_btn(
                bn(Control::ClearHotkey(slot), "×"),
                rect(cx + 74. + bw + 6., cy, 36., 34.),
            ));
        }
    }
    c.push(wrap_text(
        rect(x + 16., y + 226., inner_w, 36.),
        "可选快捷键可点 × 清空；保存时会用 HotkeySettings::validate 检查相互冲突与主热键冲突，冲突项不会写入。",
        TextRole::Sub,
    ));
    let (w, ny) = card_wrap(x, y, page_w, c);
    body.extend(w);
    y = ny;

    // 提示音
    let mut c = vec![
        to_btn(
            ba(
                Control::SoundEnabled,
                if s.sound.enabled {
                    "提示音总开关：开"
                } else {
                    "提示音总开关：关"
                },
                s.sound.enabled,
            ),
            rect(x + 16., y + 10., 150., 34.),
        ),
        slider_w(
            SliderId::SoundVolume,
            rect(x + 178., y + 6., inner_w - 194., 44.),
            "总音量",
            format!("{:.0}%", (s.sound.volume * 100.).round()),
            slider_fraction(SliderId::SoundVolume, s.sound.volume),
        ),
    ];
    for (i, ev) in SoundEvent::ALL.into_iter().enumerate() {
        let ry = y + 60. + i as f32 * 40.;
        let on = s.sound.events.get(ev.key()).copied().unwrap_or(true);
        let custom = s.sound.custom_files.contains_key(ev.key());
        let name = if custom {
            format!("{}（自定义）", ev.name())
        } else {
            ev.name().to_string()
        };
        c.push(text(
            rect(x + 16., ry, (inner_w - 270.).max(80.), 32.),
            name,
            Font::Detail,
            TextRole::Ink,
        ));
        let bx = right - 246.;
        c.push(to_btn(
            ba(
                Control::SoundEventToggle(ev),
                if on { "开" } else { "关" },
                on,
            ),
            rect(bx, ry, 38., 32.),
        ));
        c.push(to_btn(
            bn(Control::SoundPreview(ev), "试听"),
            rect(bx + 44., ry, 50., 32.),
        ));
        c.push(to_btn(
            ba(Control::SoundCustom(ev), "选 .wav", custom),
            rect(bx + 100., ry, 72., 32.),
        ));
        c.push(to_btn(
            bn(Control::SoundReset(ev), "默认"),
            rect(bx + 178., ry, 68., 32.),
        ));
    }
    let (w, ny) = card_wrap(x, y, page_w, c);
    body.extend(w);
    y = ny;

    // 导出预设管理
    let presets = &s.export_presets;
    let sel = selected_preset(f);
    let grid_rows = presets.len().div_ceil(4).max(1);
    let mut c = vec![
        text(
            rect(x + 16., y + 12., inner_w - 230., 24.),
            "导出预设管理",
            Font::Emphasis,
            TextRole::Ink,
        ),
        to_btn(
            bn(Control::PresetNew, "新建"),
            rect(right - 226., y + 10., 62., 32.),
        ),
        to_btn(
            bn(Control::PresetDelete, "删除"),
            rect(right - 158., y + 10., 62., 32.),
        ),
        to_btn(
            bn(Control::PresetResetBuiltin, "恢复内置"),
            rect(right - 90., y + 10., 90., 32.),
        ),
    ];
    for r in 0..grid_rows {
        for col in 0..4 {
            let idx = r * 4 + col;
            if let Some(p) = presets.get(idx) {
                let is_sel = sel.is_some_and(|sp| sp.id == p.id);
                let cw = (inner_w - 30.) / 4.;
                c.push(to_btn(
                    ba(Control::PresetSelect(idx), p.name.clone(), is_sel),
                    rect(
                        x + 16. + col as f32 * (cw + 10.),
                        y + 44. + r as f32 * 36.,
                        cw,
                        32.,
                    ),
                ));
            }
        }
    }
    let base_y = y + 48. + grid_rows as f32 * 36.;
    if let Some(p) = sel {
        labeled_field(
            &mut c,
            FieldId::PresetName,
            x + 16.,
            base_y,
            inner_w,
            "预设名称",
        );
        let label_w = 70.;
        let seg_x = x + 16. + label_w + 8.;
        let seg_w = inner_w - label_w - 24.;
        c.push(text(
            rect(x + 16., base_y + 64., label_w, 28.),
            "格式",
            Font::Detail,
            TextRole::Sub,
        ));
        c.push(segment(
            rect(seg_x, base_y + 62., seg_w, 32.),
            AudioFormat::ALL
                .into_iter()
                .map(|fm| {
                    (
                        Control::PresetFormat(fm),
                        fm.name().into(),
                        p.format == fm,
                        format!("导出格式 {}", fm.name()),
                    )
                })
                .collect(),
        ));
        c.push(text(
            rect(x + 16., base_y + 104., label_w, 28.),
            "码率",
            Font::Detail,
            TextRole::Sub,
        ));
        c.push(segment(
            rect(seg_x, base_y + 102., seg_w, 32.),
            [0u32, 16, 64, 96, 128, 192]
                .into_iter()
                .map(|b| {
                    (
                        Control::PresetBitrate(b),
                        if b == 0 {
                            "默认".into()
                        } else {
                            format!("{b}")
                        },
                        p.bitrate_kbps == b,
                        format!("码率 {b} kbps（0 为编码器默认）"),
                    )
                })
                .collect(),
        ));
        let cw4 = (inner_w - 30.) / 4.;
        labeled_field(
            &mut c,
            FieldId::PresetDb,
            x + 16.,
            base_y + 142.,
            cw4,
            "静音阈值 dB",
        );
        labeled_field(
            &mut c,
            FieldId::PresetMinMs,
            x + 16. + (cw4 + 10.),
            base_y + 142.,
            cw4,
            "最短静音 ms",
        );
        labeled_field(
            &mut c,
            FieldId::PresetTargetMs,
            x + 16. + (cw4 + 10.) * 2.,
            base_y + 142.,
            cw4,
            "目标停顿 ms",
        );
        labeled_field(
            &mut c,
            FieldId::PresetSpeed,
            x + 16. + (cw4 + 10.) * 3.,
            base_y + 142.,
            cw4,
            "变速 0.5~2",
        );
        c.push(segment(
            rect(x + 16., base_y + 204., inner_w, 32.),
            vec![
                (
                    Control::PresetFlagToggle(PresetFlag::RemoveSilence),
                    "去停顿".into(),
                    p.remove_silence,
                    "压缩中间长静音",
                ),
                (
                    Control::PresetFlagToggle(PresetFlag::ClearVoice),
                    "清晰人声".into(),
                    p.clear_voice,
                    "导出时增强人声清晰度",
                ),
                (
                    Control::PresetFlagToggle(PresetFlag::Boost),
                    "提音量".into(),
                    p.boost,
                    "导出时自动提升音量",
                ),
                (
                    Control::PresetFlagToggle(PresetFlag::Fade),
                    "淡入淡出".into(),
                    p.fade,
                    "首尾 15ms 淡入淡出",
                ),
            ],
        ));
        c.extend(grid_b(
            x + 16.,
            inner_w,
            base_y + 244.,
            34.,
            2,
            10.,
            vec![
                bn(Control::PresetApply, "应用预设参数"),
                BSpec {
                    style: BtnStyle::Primary,
                    ..bn(Control::PresetApplySave, "应用并立即保存预设")
                },
            ],
        ));
    } else {
        c.push(text(
            rect(x + 16., base_y, inner_w, 26.),
            "暂无预设，可点击右上角「新建」或「恢复内置」。",
            Font::Detail,
            TextRole::Sub,
        ));
    }
    let (w, ny) = card_wrap(x, y, page_w, c);
    body.extend(w);
    y = ny;

    // 配置导入导出与便携模式
    let portable = crate::storage::is_portable();
    let cfg_path = crate::storage::data_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "LOCALAPPDATA\\VoiceDrop".into());
    let status = if portable {
        "便携模式已启用：配置与录音保存在程序同级目录 VoiceDropData".to_string()
    } else {
        format!(
            "标准安装模式：配置文件保存在 {cfg_path}（同级放 portable 标记文件即可切换便携模式）"
        )
    };
    let mut c = vec![
        text(
            rect(x + 16., y + 12., inner_w, 24.),
            "配置备份与便携模式",
            Font::Emphasis,
            TextRole::Ink,
        ),
        wrap_text(
            rect(x + 16., y + 40., inner_w, 38.),
            status,
            if portable {
                TextRole::Green
            } else {
                TextRole::Sub
            },
        ),
    ];
    c.extend(grid_b(
        x + 16.,
        inner_w,
        y + 86.,
        34.,
        4,
        8.,
        vec![
            bn(Control::ExportConfig, "导出配置"),
            bn(Control::ImportConfig, "导入配置"),
            bn(Control::OpenOnboarding, "首次引导"),
            bn(Control::OpenPalette, "命令面板"),
        ],
    ));
    let (w, ny) = card_wrap(x, y, page_w, c);
    body.extend(w);
    (content_from_end(ny - GAP, offset), body)
}

fn text_lines(text: &str, width: f32) -> usize {
    let max_units = (width / 13.2).max(8.);
    let mut lines = 0usize;
    for para in text.split('\n') {
        let mut units = 0f32;
        for ch in para.chars() {
            units += if ch.is_ascii() { 0.56 } else { 1.0 };
        }
        lines += (units / max_units).ceil().max(1.) as usize;
    }
    lines.max(1)
}

fn diagnostics_body(f: &Form, page_w: f32, start_y: f32, offset: f32) -> (f32, Vec<Widget>) {
    let x = LEFT;
    let right = x + page_w - 16.;
    let inner_w = page_w - 32.;
    let mut body = Vec::new();
    let mut y = start_y;

    let mut c = vec![
        text(
            rect(x + 16., y + 12., inner_w - 150., 24.),
            "环境诊断中心",
            Font::Emphasis,
            TextRole::Ink,
        ),
        to_btn(
            bprim(Control::RunDiagnostics, "一键环境自检"),
            rect(right - 134., y + 10., 134., 34.),
        ),
    ];
    if let Some(report) = &f.diag_report {
        let healthy = report.healthy();
        c.push(Widget::Bar {
            r: rect(x + 16., y + 48., 6., 20.),
            frac: 1.,
            rgb: if healthy { 0x86d9b3 } else { 0xff8a80 },
        });
        c.push(text(
            rect(x + 30., y + 44., inner_w - 30., 28.),
            format!(
                "{}  ·  整体状态：{}",
                report.summary(),
                if healthy {
                    "可用（无致命异常）"
                } else {
                    "存在异常项，请按建议处理"
                }
            ),
            Font::Detail,
            if healthy {
                TextRole::Green
            } else {
                TextRole::Error
            },
        ));
    } else {
        c.push(text(
            rect(x + 16., y + 44., inner_w, 26.),
            "尚未运行自检。点击右上角「一键环境自检」检查麦克风、热键、编码器、磁盘与投递环境。",
            Font::Detail,
            TextRole::Sub,
        ));
    }
    let (w, ny) = card_wrap(x, y, page_w, c);
    body.extend(w);
    y = ny;

    if let Some(report) = &f.diag_report {
        for item in &report.items {
            let detail_h = (text_lines(&item.detail, inner_w - 20.) as f32 * 20. + 6.).max(24.);
            let fix_h = (text_lines(&item.fix, inner_w - 20.) as f32 * 20. + 6.).max(24.);
            let c = vec![
                Widget::SubCard(rect(x + 14., y + 40., 8., 8.)),
                text(
                    rect(x + 30., y + 10., inner_w - 60., 26.),
                    &item.name,
                    Font::Emphasis,
                    TextRole::Ink,
                ),
                text(
                    rect(right - 90., y + 10., 90., 26.),
                    match item.status {
                        crate::diag::DiagStatus::Ok => "● 正常",
                        crate::diag::DiagStatus::Warn => "● 提醒",
                        crate::diag::DiagStatus::Error => "● 异常",
                    },
                    Font::Detail,
                    match item.status {
                        crate::diag::DiagStatus::Ok => TextRole::Green,
                        crate::diag::DiagStatus::Warn => TextRole::Warn,
                        crate::diag::DiagStatus::Error => TextRole::Error,
                    },
                ),
                wrap_text(
                    rect(x + 16., y + 42., inner_w, detail_h),
                    item.detail.clone(),
                    TextRole::Sub,
                ),
                text(
                    rect(x + 16., y + 48. + detail_h, inner_w, 20.),
                    "修复建议：",
                    Font::Detail,
                    TextRole::Ink,
                ),
                wrap_text(
                    rect(x + 16., y + 68. + detail_h, inner_w, fix_h),
                    item.fix.clone(),
                    TextRole::Ink,
                ),
            ];
            let (w, ny) = card_wrap(x, y, page_w, c);
            body.extend(w);
            y = ny;
        }
    }

    // 投递模拟测试
    let mut c = Vec::new();
    labeled_field(
        &mut c,
        FieldId::SimTarget,
        x + 16.,
        y + 12.,
        inner_w,
        "目标进程名或窗口标题（如 WeChat.exe、ChatGPT；留空模拟当前前台应用）",
    );
    c.push(to_btn(
        bprim(Control::SimulateDelivery, "模拟测试"),
        rect(x + 16., y + 76., inner_w, 34.),
    ));
    c.push(text(
        rect(x + 16., y + 118., inner_w, 20.),
        "模拟结果（不会写入剪贴板或真实投递）：",
        Font::Detail,
        TextRole::Sub,
    ));
    c.push(Widget::SubCard(rect(x + 16., y + 142., inner_w, 130.)));
    c.push(wrap_text(
        rect(x + 24., y + 148., inner_w - 16., 118.),
        if f.diag_text.is_empty() {
            "（暂无模拟结果）"
        } else {
            &f.diag_text
        },
        TextRole::Ink,
    ));
    let (w, ny) = card_wrap(x, y, page_w, c);
    body.extend(w);
    (content_from_end(ny - GAP, offset), body)
}

fn build_modal(f: &Form, width: f32, height: f32) -> Option<ModalPlan> {
    if let Some(p) = &f.palette {
        let panel = palette_panel_rect(width, height);
        let mut widgets = Vec::new();
        widgets.push(text(
            rect(panel.x + 20., panel.y + 10., panel.w - 180., 28.),
            "命令面板",
            Font::Title,
            TextRole::Ink,
        ));
        widgets.push(text(
            rect(panel.x + panel.w - 170., panel.y + 12., 150., 26.),
            "Ctrl+K",
            Font::Detail,
            TextRole::Accent,
        ));
        widgets.push(field_at(
            FieldId::PaletteQuery,
            palette_input_rect(width, height),
            "输入命令、设置、页面、预设或录音名称…",
        ));
        let list_top = panel.y + 94.;
        let hint_top = panel.y + panel.h - 36.;
        let row_h = 48.;
        let pitch = row_h + 4.;
        let max_rows = (((hint_top - list_top - 4.).max(pitch)) / pitch).floor() as usize;
        let len = p.len();
        if len == 0 {
            widgets.push(text(
                rect(panel.x + 24., list_top + 18., panel.w - 48., 32.),
                "没有匹配的命令，换个关键词试试。",
                Font::Body,
                TextRole::Sub,
            ));
        } else {
            let selected = p.selected_index().min(len - 1);
            let start = selected
                .saturating_sub(max_rows.saturating_sub(1) / 2)
                .min(len.saturating_sub(max_rows.max(1)));
            let end = (start + max_rows.max(1)).min(len);
            for (row, idx) in (start..end).enumerate() {
                if let Some(item) = p.at(idx) {
                    widgets.push(Widget::RowItem {
                        id: Control::PaletteItem(idx),
                        r: rect(
                            panel.x + 14.,
                            list_top + row as f32 * (row_h + 4.),
                            panel.w - 28.,
                            row_h,
                        ),
                        title: item.title.clone(),
                        subtitle: item.subtitle.clone(),
                        right: item.shortcut.clone(),
                        active: idx == selected,
                        hint: "点击立即执行该命令".into(),
                    });
                }
            }
        }
        widgets.push(text(
            rect(panel.x + 20., hint_top + 4., panel.w - 40., 26.),
            "↑↓ 选择 · PgUp/PgDn 翻页 · Enter 执行 · 鼠标点击执行 · Esc / Ctrl+K 关闭",
            Font::Detail,
            TextRole::Sub,
        ));
        return Some(ModalPlan {
            kind: ModalKind::Palette,
            panel,
            widgets,
        });
    }

    if let Some(onb) = &f.onboarding {
        let panel = onboarding_panel_rect(width, height);
        let inner_x = panel.x + 24.;
        let inner_w = panel.w - 48.;
        let right = panel.x + panel.w - 24.;
        let mut widgets = Vec::new();
        // 顶部三步指示
        let titles = ["1 选麦测电平", "2 试按热键", "3 选投递方式"];
        let sw = (inner_w - 20.) / 3.;
        for (i, t) in titles.into_iter().enumerate() {
            let r = rect(inner_x + i as f32 * (sw + 10.), panel.y + 52., sw, 34.);
            widgets.push(Widget::Card(r));
            widgets.push(Widget::Text {
                r,
                text: format!("{} {}", if onb.step == i { "●" } else { "○" }, t),
                font: if onb.step == i {
                    Font::Primary
                } else {
                    Font::Detail
                },
                role: if onb.step == i {
                    TextRole::Accent
                } else {
                    TextRole::Sub
                },
            });
        }
        let btn_y = panel.y + panel.h - 56.;
        match onb.step {
            0 => {
                widgets.push(text(
                    rect(inner_x, panel.y + 100., inner_w, 26.),
                    "选择输入麦克风并测试电平（也可以稍后随时更换）",
                    Font::Emphasis,
                    TextRole::Ink,
                ));
                let left_w = (inner_w * 0.52).clamp(170., 300.);
                widgets.push(to_btn(
                    ba(
                        Control::OnbDefaultDevice,
                        "系统默认麦克风",
                        f.settings.device_id.is_none(),
                    ),
                    rect(inner_x, panel.y + 136., left_w, 32.),
                ));
                let show = f.devices.len().min(3);
                for i in 0..show {
                    let d = &f.devices[i];
                    let sel = f.settings.device_id.as_deref() == Some(d.id.as_str());
                    widgets.push(Widget::RowItem {
                        id: Control::OnbDevice(i),
                        r: rect(inner_x, panel.y + 174. + i as f32 * 38., left_w, 34.),
                        title: d.name.clone(),
                        subtitle: String::new(),
                        right: if sel { "已选".into() } else { String::new() },
                        active: sel,
                        hint: "选择此麦克风作为默认输入".into(),
                    });
                }
                if f.devices.is_empty() {
                    widgets.push(text(
                        rect(inner_x, panel.y + 180., left_w, 30.),
                        if f.loading {
                            "正在读取输入设备…"
                        } else {
                            "未检测到麦克风"
                        },
                        Font::Detail,
                        TextRole::Warn,
                    ));
                }
                let rx = inner_x + left_w + 18.;
                let rw = inner_w - left_w - 18.;
                widgets.push(text(
                    rect(rx, panel.y + 136., rw, 24.),
                    "实时电平（麦克风电平条）",
                    Font::Detail,
                    TextRole::Sub,
                ));
                widgets.push(Widget::SubCard(rect(rx, panel.y + 166., rw.max(80.), 44.)));
                widgets.push(Widget::Bar {
                    r: rect(
                        rx + 8.,
                        panel.y + 184.,
                        ((rw - 16.).max(20.)) * (f.meter.peak.sqrt().clamp(0., 1.)),
                        14.,
                    ),
                    frac: 1.,
                    rgb: if f.meter.peak >= 0.98 {
                        0xff8067
                    } else {
                        0x86d9b3
                    },
                });
                widgets.push(text(
                    rect(rx, panel.y + 214., rw, 26.),
                    format!("当前电平 {} · {}", f.meter.reading(), f.meter.summary()),
                    Font::Detail,
                    TextRole::Ink,
                ));
                widgets.push(to_btn(
                    bprim(
                        Control::OnbTest,
                        if f.meter.state == Activity::Testing {
                            "停止测试"
                        } else {
                            "测试麦克风"
                        },
                    ),
                    rect(rx, panel.y + 250., rw, 36.),
                ));
                // 把底部按钮放在向导底部固定行
                widgets.push(to_btn(
                    bn(Control::OnbSkip, "跳过引导"),
                    rect(inner_x, btn_y, 104., 38.),
                ));
                widgets.push(to_btn(
                    bprim(Control::OnbNext, "下一步"),
                    rect(right - 122., btn_y, 122., 38.),
                ));
            }
            1 => {
                widgets.push(text(
                    rect(inner_x, panel.y + 100., inner_w, 26.),
                    "请按下当前录音热键完成验证",
                    Font::Title,
                    TextRole::Ink,
                ));
                let cap = rect(inner_x, panel.y + 138., inner_w, 64.);
                widgets.push(Widget::SubCard(cap));
                widgets.push(text(
                    cap,
                    f.settings.hotkey.display_name(),
                    Font::Heading,
                    TextRole::Accent,
                ));
                let (status, role) = if onb.hotkey_verified {
                    (
                        "✓ 热键响应正常！点击「下一步」继续。".to_string(),
                        TextRole::Green,
                    )
                } else {
                    (
                        "等待按键中…按下与上方一致的组合键即可自动点亮验证。".to_string(),
                        TextRole::Sub,
                    )
                };
                widgets.push(text(
                    rect(inner_x, panel.y + 212., inner_w, 28.),
                    status,
                    Font::Body,
                    role,
                ));
                widgets.push(wrap_text(
                    rect(inner_x, panel.y + 246., inner_w, 42.),
                    if onb.conflict_note.is_empty() {
                        "可点击「重新检测冲突」检查系统热键占用。"
                    } else {
                        &onb.conflict_note
                    },
                    TextRole::Sub,
                ));
                widgets.push(to_btn(
                    bn(Control::OnbRecheckConflict, "重新检测冲突"),
                    rect(inner_x, panel.y + 292., 140., 34.),
                ));
                widgets.push(to_btn(
                    bn(Control::OnbSkipTestNext, "跳过测试，下一步"),
                    rect(inner_x + 150., panel.y + 292., 160., 34.),
                ));
                widgets.push(to_btn(
                    bn(Control::OnbSkip, "跳过引导"),
                    rect(inner_x, btn_y, 104., 38.),
                ));
                widgets.push(to_btn(
                    bn(Control::OnbPrev, "上一步"),
                    rect(right - 244., btn_y, 110., 38.),
                ));
                widgets.push(to_btn(
                    bprim(Control::OnbNext, "下一步"),
                    rect(right - 122., btn_y, 122., 38.),
                ));
            }
            _ => {
                widgets.push(text(
                    rect(inner_x, panel.y + 100., inner_w, 26.),
                    "选择默认投递方式（仅保存 / 仅复制 / 仅附加 / 自动发送）",
                    Font::Title,
                    TextRole::Ink,
                ));
                let mode = f.settings.codex_mode();
                widgets.push(segment(
                    rect(inner_x, panel.y + 140., inner_w, 44.),
                    CodexMode::ALL
                        .into_iter()
                        .map(|m| {
                            (
                                Control::OnbMode(m),
                                m.label().to_string(),
                                mode == m,
                                format!("默认投递方式：{}", m.label()),
                            )
                        })
                        .collect(),
                ));
                let desc = match mode {
                    CodexMode::Local => {
                        "仅保存：录音只保存到录音库，不修改剪贴板、不往目标窗口粘贴文件，最干净安全。"
                    }
                    CodexMode::CopyOnly => {
                        "仅复制：把录音文件复制到剪贴板，由你在目标应用按 Ctrl+V 手动附加。"
                    }
                    CodexMode::Attach => {
                        "仅附加：尝试把文件附加到目标输入框，由你确认后手动发送；其他应用安全回退为复制。"
                    }
                    CodexMode::Send => {
                        "自动发送：在支持的空白草稿中尝试自动发送（若草稿非空或定位失败会自动回退保护内容）。"
                    }
                };
                widgets.push(wrap_text(
                    rect(inner_x, panel.y + 204., inner_w, 70.),
                    desc,
                    TextRole::Ink,
                ));
                widgets.push(text(
                    rect(inner_x, panel.y + 282., inner_w, 28.),
                    "完成或跳过都会写入 onboarded 标记，下次启动不再自动弹出向导。",
                    Font::Detail,
                    TextRole::Sub,
                ));
                widgets.push(to_btn(
                    bn(Control::OnbSkip, "跳过引导"),
                    rect(inner_x, btn_y, 104., 38.),
                ));
                widgets.push(to_btn(
                    bn(Control::OnbPrev, "上一步"),
                    rect(right - 304., btn_y, 110., 38.),
                ));
                widgets.push(to_btn(
                    bprim(Control::OnbFinish, "完成并开始使用"),
                    rect(right - 186., btn_y, 186., 38.),
                ));
            }
        }
        return Some(ModalPlan {
            kind: ModalKind::Onboarding,
            panel,
            widgets,
        });
    }

    if let Some(id) = &f.meta_modal {
        let panel = meta_panel_rect(width, height);
        let inner_x = panel.x + 20.;
        let inner_w = panel.w - 40.;
        let right = panel.x + panel.w - 20.;
        let row_label = f
            .history
            .iter()
            .find(|r| &r.id == id)
            .map(|r| format!("{}  ·  {}", r.name(), r.target_app))
            .unwrap_or_default();
        let mut widgets = vec![
            text(
                rect(inner_x, panel.y + 12., inner_w, 26.),
                "编辑标签与备注（支持中文输入法）",
                Font::Title,
                TextRole::Ink,
            ),
            text(
                rect(inner_x, panel.y + 38., inner_w, 20.),
                row_label,
                Font::Detail,
                TextRole::Sub,
            ),
        ];
        labeled_field(
            &mut widgets,
            FieldId::RowTags,
            inner_x,
            panel.y + 62.,
            inner_w,
            "标签（多个标签用逗号分隔，最多 12 个，每个 ≤20 字）",
        );
        labeled_field(
            &mut widgets,
            FieldId::RowNote,
            inner_x,
            panel.y + 126.,
            inner_w,
            "文字备注（最多 2000 字）",
        );
        widgets.push(to_btn(
            bn(Control::MetaClose, "取消"),
            rect(right - 244., panel.y + panel.h - 50., 92., 36.),
        ));
        widgets.push(to_btn(
            bprim(Control::MetaSaveAll, "保存标签与备注"),
            rect(right - 144., panel.y + panel.h - 50., 144., 36.),
        ));
        return Some(ModalPlan {
            kind: ModalKind::Meta,
            panel,
            widgets,
        });
    }

    None
}
