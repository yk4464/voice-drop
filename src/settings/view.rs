mod history;
mod record;
mod studio;

use super::{
    APPS, Activity, Boundary, EDITORS, FOLDER, Filter, Form, SEARCH, START, TITLE, canvas::*,
};
use crate::model::{AudioFormat, CodexMode, TalkMode};

pub(super) const DAYS: [u32; 7] = [1, 3, 7, 14, 30, 90, 0];
pub(super) const TOP: f32 = 82.;
const LEFT: f32 = 208.;
const LABEL_X: f32 = LEFT + 50.;
const FOOT: f32 = 76.;
const SIDEBAR: u32 = 0x131315;
const BG: u32 = 0x242426;
const EDGE: u32 = 0x343436;
const WELL: u32 = 0x171719;
const INK: u32 = 0xf5f5f5;
const SUB: u32 = 0xb0b0b4;
const ACCENT: u32 = 0xff8067;
const WARN: u32 = 0xffce8c;
const GREEN: u32 = 0x86d9b3;
const HOVER: u32 = 0x39393e;
const ROW: f32 = 74.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Page {
    #[default]
    Record,
    Delivery,
    History,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::Record => "录音台",
            Self::Delivery => "发送与存储",
            Self::History => "录音库",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Control {
    Nav(Page),
    Close,
    Cancel,
    Minimize,
    Startup,
    TogglePause,
    Test,
    StopTest,
    StartRecording,
    ReturnToRecorder,
    HotkeyPolicy,
    CancelRecording,
    PauseRecording,
    CancelExport,
    MeterArea,
    Bind,
    Mode(TalkMode),
    Refresh,
    Device,
    Format(AudioFormat),
    Codex(CodexMode),
    Restricted(bool),
    Edit(usize),
    Browse,
    Days,
    Play(usize),
    Seek(usize),
    More(usize),
    Copy(usize),
    Favorite(usize),
    Trim(usize),
    Details(usize),
    Show(Filter),
    ClearSearch,
    ReloadHistory,
    Back,
    Rename,
    ApplyValue,
    CancelValue,
    SetTime(Boundary),
    PlayRange,
    ResetRange,
    TrimSilence,
    Boost,
    Undo,
    Redo,
    ZoomIn,
    ZoomOut,
    FitWave,
    Pan,
    Wave,
    Handle(Boundary),
    StarSelection,
    ExportFormat(AudioFormat),
    CopySelection,
    Export,
    OpenFolder,
    Save,
    Scroll,
}
use Control::*;

impl Control {
    pub fn is_row(self) -> bool {
        self.row_index().is_some()
    }
    pub fn row_index(self) -> Option<usize> {
        match self {
            Play(i) | Seek(i) | More(i) | Copy(i) | Favorite(i) | Trim(i) | Details(i) => Some(i),
            _ => None,
        }
    }
    pub fn is_session(self) -> bool {
        matches!(
            self,
            StartRecording
                | ReturnToRecorder
                | HotkeyPolicy
                | Test
                | StopTest
                | CancelRecording
                | PauseRecording
                | CancelExport
        )
    }
}

pub(super) struct Hit {
    pub control: Control,
    pub area: Rect,
    pub hint: String,
}

pub(super) fn day_label(days: u32) -> String {
    if days == 0 {
        "不自动清理".to_owned()
    } else {
        format!("{days} 天")
    }
}

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub width: f32,
    pub height: f32,
    pub page: Rect,
    pub limit: f32,
    pub offset: f32,
    pub editors: [Option<Rect>; EDITORS],
    pub studio: bool,
}

impl Layout {
    pub fn row_y(self, index: usize) -> f32 {
        self.page.y + index as f32 * ROW - self.offset
    }

    pub fn visible(self, index: usize) -> bool {
        let y = self.row_y(index);
        y + 66. > self.page.y && y < self.page.y + self.page.h
    }

    pub fn row_slots(self, count: usize) -> std::ops::Range<usize> {
        let first = (self.offset / ROW).floor() as usize;
        first..count.min(((self.offset + self.page.h) / ROW).ceil() as usize)
    }
    pub fn compact(self) -> bool {
        self.height < 590.
    }
    pub fn hero(self) -> Rect {
        rect(
            LEFT,
            TOP - self.offset,
            self.page.w,
            if self.compact() { 106. } else { 136. },
        )
    }
    pub fn wave(self) -> Rect {
        rect(
            LEFT + 28.,
            TOP + 99. - self.offset,
            self.page.w - 56.,
            if self.compact() { 86. } else { 132. },
        )
    }
    pub fn times_y(self) -> f32 {
        let wave = self.wave();
        wave.y + wave.h + 38.
    }
    pub fn overview(self) -> Rect {
        let r = self.wave();
        rect(r.x, r.y + r.h + 6., r.w - 110., 22.)
    }
    pub fn times_width(self) -> f32 {
        (self.page.w - 32.) / 3.
    }
    pub fn segment_width(self) -> f32 {
        (self.page.w * 0.53).clamp(244., 375.)
    }
    fn switch_rect(self) -> Rect {
        rect(116., self.height - 50., 42., 24.)
    }

    fn segment_rect(self, center: f32) -> Rect {
        let w = self.segment_width();
        rect(self.width - 49. - w, center - 20., w, 40.)
    }

    pub fn motion_area(self, control: Control) -> Option<(Rect, u32)> {
        match control {
            Nav(_) => Some((rect(13., TOP, 154., 138.).inset(-2.), SIDEBAR)),
            Startup => Some((self.switch_rect().inset(-2.), SIDEBAR)),
            Codex(_) if self.offset <= 4. => {
                // 局部 DC 的原点按 4 个逻辑像素对齐，使 125%～175% 下的文字基线与整页一致。
                // 滚动超过预留边距时改用整页裁剪。
                let mut r = self.segment_rect(TOP + 31.).inset(-5.);
                let aligned = (r.x / 4.).floor() * 4.;
                r.w += r.x - aligned;
                r.x = aligned;
                Some((r, BG))
            }
            MeterArea if self.offset == 0. => {
                let r = self.hero();
                Some((rect(r.x, r.y - 2., r.w, r.h + 4.), 0x1b1b1d))
            }
            Wave if self.studio => {
                let y = ((self.wave().y - 32.) / 4.).floor() * 4.;
                let bottom = self.wave().y + self.wave().h + 35.;
                (y >= self.page.y && bottom <= self.page.y + self.page.h)
                    .then_some((rect(LEFT, y, self.page.w, bottom - y), 0x1b1b1d))
            }
            Seek(index) => {
                let y = self.row_y(index);
                let top = ((y + 6.) / 4.).floor() * 4.;
                let bottom = y + 61.;
                (top >= self.page.y && bottom <= self.page.y + self.page.h).then_some((
                    rect(
                        LEFT + 56.,
                        top,
                        self.page.w - self.actions_width() - 60.,
                        bottom - top,
                    ),
                    BG,
                ))
            }
            _ => None,
        }
    }

    pub fn new(width: f32, height: f32, f: &Form) -> Self {
        let studio = f.studio.is_some();
        let top = if f.page == Page::History && !studio {
            TOP + 54.
        } else {
            TOP
        };
        let page = rect(LEFT, top, width - LEFT - 28., (height - top - FOOT).max(1.));
        let compact = height < 590.;
        let extra = if f.settings.restricted { 52. } else { 0. };
        let content = match f.page {
            Page::Record => {
                if compact {
                    366.
                } else {
                    448.
                }
            }
            Page::Delivery => {
                if compact {
                    324. + extra
                } else {
                    396. + extra
                }
            }
            Page::History if studio => {
                if compact {
                    400.
                } else {
                    446.
                }
            }
            Page::History => (f.list.rows.len() as f32 * ROW - 8.).max(0.),
        };
        let limit = (content - page.h).max(0.);
        let offset = f.scroll.clamp(0., limit);
        let mut layout = Self {
            width,
            height,
            page,
            limit,
            offset,
            studio,
            editors: [None; EDITORS],
        };
        let y = TOP - offset;
        if f.page == Page::Delivery {
            if f.settings.restricted {
                layout.editors[APPS] = Some(rect(
                    229.,
                    y + if compact { 146. } else { 176. },
                    page.w - 42.,
                    38.,
                ));
            }
            layout.editors[FOLDER] = Some(rect(
                229.,
                y + if compact { 208. } else { 254. } + extra,
                page.w - 109.,
                38.,
            ));
        } else if let Some(s) = &f.studio {
            if let Some(i) = s.editing {
                if i == TITLE {
                    layout.editors[TITLE] = Some(rect(LEFT, y + 4., page.w - 92., 38.));
                } else {
                    let w = layout.times_width();
                    layout.editors[i] = Some(rect(
                        LEFT + if i == START { 0. } else { w + 16. },
                        layout.times_y() + 2.,
                        w,
                        38.,
                    ));
                }
            }
        } else if f.page == Page::History {
            let search = layout.search();
            layout.editors[SEARCH] = Some(rect(search.x + 25., TOP, search.w - 52., 38.));
        }
        layout
    }

    fn search(self) -> Rect {
        let w = (self.page.w - 249.).clamp(160., 310.);
        rect(self.width - 28. - w, TOP, w, 38.)
    }

    fn actions_width(self) -> f32 {
        if self.page.w < 495. { 158. } else { 209. }
    }

    pub fn thumb(self) -> Rect {
        let h = self.page.h;
        let len = (h * h / (self.limit + h)).max(24.);
        let top = self.page.y + (h - len) * self.offset / self.limit.max(1.);
        rect(self.width - 13., top, 6., len)
    }
}

pub(super) struct View<'a> {
    pub c: &'a Canvas,
    pub form: &'a Form,
    pub layout: Layout,
    pub hover: Option<Control>,
    pub pressed: Option<Control>,
    pub focus: Option<Control>,
    pub hits: Vec<Hit>,
}

impl View<'_> {
    fn item(&mut self, control: Control, mut area: Rect, hint: impl Into<String>) {
        if self
            .form
            .studio
            .as_ref()
            .is_some_and(|s| s.editing.is_some())
            && !matches!(
                control,
                ApplyValue | CancelValue | Edit(_) | Close | Minimize | Scroll | Back | Nav(_)
            )
        {
            return;
        }
        if !matches!(
            control,
            Nav(_)
                | Minimize
                | Close
                | Cancel
                | Save
                | Startup
                | OpenFolder
                | TogglePause
                | ReloadHistory
                | Back
                | CopySelection
                | Export
                | CancelExport
                | ReturnToRecorder
                | ApplyValue
                | CancelValue
        ) {
            let bottom = (area.y + area.h).min(self.layout.height - FOOT);
            area.y = area.y.max(if control.is_row() || control == Scroll {
                self.layout.page.y
            } else {
                TOP
            });
            area.h = bottom - area.y;
        }
        if area.h > 0. {
            self.hits.push(Hit {
                control,
                area,
                hint: hint.into(),
            });
        }
    }

    fn label(&self, y: f32, icon: &str, title: &str) {
        match icon {
            "wave" => {
                for (i, h) in [4., 9., 15., 8., 4.].into_iter().enumerate() {
                    self.c
                        .fill(rect(229.5 + i as f32 * 4., y - h / 2., 1.4, h), 0.7, SUB);
                }
            }
            "folder" => {
                self.c.fill(rect(230., y - 6.5, 8., 7.), 2., SUB);
                self.c.panel(rect(230., y - 4., 16.5, 11.), 2., BG, SUB);
                self.c.fill(rect(231., y - 5.5, 6., 5.), 1., BG);
            }
            _ => self
                .c
                .text(rect(228., y - 14., 20., 28.), icon, Font::Icon, SUB),
        }
        self.c.text(
            rect(LABEL_X, y - 11., self.layout.width - LABEL_X - 49., 22.),
            title,
            Font::Body,
            INK,
        );
    }

    fn setting(&self, center: f32, icon: &str, title: &str, note: &str, right: f32, color: u32) {
        if note.is_empty() {
            self.label(center, icon, title);
            return;
        }
        self.label(center - 10., icon, title);
        self.c.text(
            rect(LABEL_X, center + 1., right - LABEL_X - 12., 20.),
            note,
            Font::Detail,
            color,
        );
    }

    fn border(&self, id: Control) -> u32 {
        if self.focus == Some(id) {
            ACCENT
        } else if self.hover == Some(id) {
            0xb6b5bb
        } else {
            0x46464b
        }
    }

    fn button(&mut self, id: Control, r: Rect, label: &str, hint: impl Into<String>, warn: bool) {
        self.item(id, r, hint);
        let primary = matches!(id, Export | ApplyValue) || (id == Save && self.form.dirty());
        let (bg, fg, font) = if primary {
            (
                if self.pressed == Some(id) {
                    0xe36b55
                } else {
                    ACCENT
                },
                0x291611,
                Font::Primary,
            )
        } else {
            (
                if self.pressed == Some(id) {
                    0x29292d
                } else {
                    0x353539
                },
                if warn { WARN } else { INK },
                Font::Button,
            )
        };
        let edge = if primary && self.focus != Some(id) && self.hover != Some(id) {
            bg
        } else if primary {
            INK
        } else {
            self.border(id)
        };
        self.c.panel(r, 9., bg, edge);
        self.c.text(r, label, font, fg);
    }

    fn tool(&mut self, id: Control, r: Rect, glyph: &str, hint: &str) {
        self.item(id, r, hint);
        let selected = self.hover == Some(id) || self.focus == Some(id);
        if selected {
            self.c.fill(r, 8., 0x343437);
        }
        self.c
            .text(r, glyph, Font::Tool, if selected { INK } else { SUB });
    }

    fn startup(&mut self) {
        let r = self.layout.switch_rect();
        let value = self.form.value(Startup);
        self.item(Startup, r, "登录 Windows 时在后台启动");
        let channel = |shift: u32| {
            let start = ((0x54545bu32 >> shift) & 255) as f32;
            let end = ((ACCENT >> shift) & 255) as f32;
            ((start + (end - start) * value).round() as u32) << shift
        };
        let bg = channel(16) | channel(8) | channel(0);
        if self.focus == Some(Startup) || self.hover == Some(Startup) {
            self.c.fill(r.inset(-1.), 13., SUB);
        }
        self.c.fill(r, 12., bg);
        self.c.fill(
            rect(r.x + 3. + 18. * value, r.y + 3., 18., 18.),
            9.,
            0xffffff,
        );
    }

    fn segment(&mut self, center: f32, selected: Control, options: &[(Control, &str, &str)]) {
        let panel = self.layout.segment_rect(center);
        self.c.fill(panel, 11., WELL);
        let w = (panel.w - 6.) / options.len() as f32;
        let area = |i: f32| rect(panel.x + 3. + w * i, center - 17., w, 34.);
        for (i, &(id, _, _)) in options.iter().enumerate() {
            let r = area(i as f32);
            let bg = if self.hover == Some(id) {
                0x303034
            } else {
                WELL
            };
            if self.focus == Some(id) {
                self.c.panel(r.inset(-1.), 8., bg, ACCENT);
            } else if self.hover == Some(id) {
                self.c.fill(r, 7., bg);
            }
        }
        let position = match selected {
            Codex(_) => self.form.value(selected),
            _ => options.iter().position(|o| o.0 == selected).unwrap_or(0) as f32,
        };
        self.c.fill(area(position), 7., 0x3f3f44);
        for (i, &(id, label, hint)) in options.iter().enumerate() {
            let r = area(i as f32);
            self.item(id, r, hint);
            let (fg, font) = if selected == id {
                (INK, Font::Primary)
            } else if self.hover == Some(id) {
                (INK, Font::Button)
            } else {
                (SUB, Font::Button)
            };
            self.c.text(r, label, font, fg);
        }
    }

    fn codex(&mut self) {
        self.segment(
            TOP - self.layout.offset + 31.,
            Codex(self.form.settings.codex_mode()),
            &[
                (
                    Codex(CodexMode::Local),
                    "仅保存",
                    "保留在录音库，不更改剪贴板",
                ),
                (
                    Codex(CodexMode::CopyOnly),
                    "仅复制",
                    "只复制录音文件，按 Ctrl + V 手动附加。",
                ),
                (
                    Codex(CodexMode::Attach),
                    "仅附加",
                    "将录音附加到原输入框，由你确认发送。",
                ),
                (
                    Codex(CodexMode::Send),
                    "自动发送",
                    "仅在原草稿为空且没有其他附件时尝试发送。",
                ),
            ],
        );
    }

    fn picker(&mut self, id: Control, r: Rect, label: &str, hint: &str) {
        self.item(id, r, hint);
        self.c.panel(r, 9., WELL, self.border(id));
        let font = if id == Device && r.w < 290. {
            Font::Detail
        } else {
            Font::Field
        };
        self.c
            .text(rect(r.x + 10., r.y, r.w - 40., r.h), label, font, INK);
        self.c.text(
            rect(r.x + r.w - 31., r.y, 22., r.h),
            "\u{e70d}",
            Font::Tool,
            SUB,
        );
    }

    fn delivery(&mut self) -> windows::core::Result<()> {
        let s = &self.form.settings;
        let y = TOP - self.layout.offset;
        let w = self.layout.page.w;
        let right = LEFT + w - 21.;
        let extra = if s.restricted { 52. } else { 0. };
        let compact = self.layout.compact();
        let gap = if compact { 12. } else { 16. };
        let card = if compact { 152. } else { 184. };
        self.c.panel(rect(LEFT, y, w, card + extra), 15., BG, EDGE);
        self.label(y + 31., "\u{e724}", "快捷键录音后");
        self.codex();
        let (hint, color) = match s.codex_mode() {
            CodexMode::Local => ("只存到录音库，不改变剪贴板。", SUB),
            CodexMode::CopyOnly => ("复制录音文件，按 Ctrl + V 粘贴到任意支持附件的应用。", SUB),
            CodexMode::Attach => ("在 Codex 原输入框附加文件，由你发送。其他应用只复制。", SUB),
            CodexMode::Send => ("仅在 Codex 空白草稿中尝试发送。其他应用只复制。", WARN),
        };
        self.c.text(
            rect(LABEL_X, y + 57., right - LABEL_X, 20.),
            hint,
            Font::Detail,
            color,
        );
        let scope = y + if compact { 118. } else { 139. };
        self.label(scope, "\u{e81d}", "快捷键范围");
        self.segment(
            scope,
            Restricted(s.restricted),
            &[
                (Restricted(false), "全局", "在所有应用中启用录音快捷键"),
                (
                    Restricted(true),
                    "指定应用",
                    "多个程序名用逗号分隔，例如 Codex, notepad.exe",
                ),
            ],
        );
        let storage = y + card + extra + gap;
        self.c.panel(
            rect(LEFT, storage, w, if compact { 160. } else { 196. }),
            15.,
            BG,
            EDGE,
        );
        self.label(
            storage + if compact { 24. } else { 30. },
            "folder",
            "录音文件夹",
        );
        for (i, hint) in [
            (APPS, "多个程序名用逗号分隔，例如 Codex, notepad.exe"),
            (FOLDER, "录音文件夹"),
        ] {
            if let Some(r) = self.layout.editors[i] {
                self.c.panel(r, 8., WELL, self.border(Edit(i)));
                self.item(Edit(i), r, hint);
            }
        }
        let field = self.layout.editors[FOLDER].unwrap();
        self.button(
            Browse,
            rect(right - 59., field.y, 59., 38.),
            "浏览",
            "选择录音保存位置",
            false,
        );
        let retention = field.y + if compact { 82. } else { 97. };
        let note = "收藏、待处理和正在使用的录音会保留";
        let days_width =
            (right - LABEL_X - self.c.width(note, Font::Detail)?.ceil() - 12.).clamp(118., 148.);
        let days = rect(right - days_width, retention - 19., days_width, 38.);
        self.setting(retention, "\u{e823}", "保留时间", note, days.x, SUB);
        self.picker(
            Days,
            days,
            &day_label(s.keep_days),
            "收藏、待处理或剪贴板仍在使用的录音会保留",
        );
        Ok(())
    }

    pub fn draw_motion(&mut self, target: Control) -> windows::core::Result<()> {
        match target {
            MeterArea => return self.recorder(),
            Seek(index) => return self.history_details(index),
            Wave => self.draw_wave(),
            Startup => self.startup(),
            Codex(_) => self.codex(),
            _ => self.navigation(),
        }
        Ok(())
    }

    fn navigation(&mut self) {
        let f = self.form;
        let c = self.c;
        c.fill(
            rect(13., TOP + 48. * f.value(Nav(f.page)), 154., 42.),
            10.,
            0x402a27,
        );
        for (index, (id, glyph)) in [
            (Page::Record, "\u{e720}"),
            (Page::Delivery, "\u{e724}"),
            (Page::History, "\u{e81c}"),
        ]
        .iter()
        .enumerate()
        {
            let r = rect(13., TOP + 48. * index as f32, 154., 42.);
            self.item(Nav(*id), r, "");
            let active = f.page == *id;
            if !active && self.hover == Some(Nav(*id)) {
                c.fill(r, 10., BG);
            }
            if active || self.focus == Some(Nav(*id)) {
                c.fill(rect(19., r.y + 13., 2., 16.), 1., ACCENT);
            }
            let color = if active { 0xff9a82 } else { 0xb6b6ba };
            c.text(rect(25., r.y, 19., r.h), glyph, Font::Icon, color);
            c.text(
                rect(56., r.y, 109., r.h),
                id.title(),
                if active { Font::Emphasis } else { Font::Body },
                color,
            );
        }
    }

    pub fn draw(mut self) -> windows::core::Result<Vec<Hit>> {
        let f = self.form;
        let w = self.layout.width;
        let h = self.layout.height;
        let c = self.c;
        c.fill(rect(0., 0., 180., h), 0., SIDEBAR);
        c.fill(rect(179., 0., 1., h), 0., 0x28282a);
        c.text(rect(62., 0., 116., 78.), "VoiceDrop", Font::Brand, INK);
        self.navigation();
        c.text(
            rect(22., h - FOOT, 90., FOOT),
            "开机自启",
            Font::Field,
            0xd5d4d8,
        );
        self.startup();
        let status = rect(13., h - 109., 154., 40.);
        let available = f.available && matches!(f.meter.state, Activity::Idle | Activity::Testing);
        let (label, color) = if f.meter.state == Activity::Paused {
            ("录音已暂停", WARN)
        } else if f.meter.state.capturing() {
            ("正在录音", ACCENT)
        } else if !f.available {
            ("快捷键不可用", WARN)
        } else if f.paused {
            ("快捷键已暂停", WARN)
        } else if !available {
            ("正在处理", SUB)
        } else {
            ("快捷键已启用", GREEN)
        };
        if available {
            self.item(
                TogglePause,
                status,
                if f.paused {
                    "恢复全局录音快捷键"
                } else {
                    "临时暂停全局录音快捷键"
                },
            );
            if self.hover == Some(TogglePause) || self.focus == Some(TogglePause) {
                c.fill(status, 9., BG);
            }
            c.text(
                rect(132., status.y, 27., status.h),
                if f.paused { "\u{e768}" } else { "\u{e769}" },
                Font::Tool,
                SUB,
            );
        }
        c.fill(rect(23., status.y + 16.5, 7., 7.), 3.5, color);
        c.text(
            rect(39., status.y, 96., status.h),
            label,
            Font::Detail,
            0xd5d4d8,
        );
        c.fill(rect(22., h - 63., 136., 1.), 0., 0x29292e);
        if f.studio.is_some() {
            self.tool(
                Back,
                rect(LEFT - 4., 23., 34., 36.),
                "\u{e72b}",
                "返回录音库",
            );
            c.text(
                rect(LEFT + 41., 0., w - LEFT - 148., TOP),
                "剪辑录音",
                Font::Heading,
                INK,
            );
        } else {
            c.text(
                rect(LEFT, 0., w - LEFT - 100., TOP),
                f.page.title(),
                Font::Heading,
                INK,
            );
            let note_x = LEFT + 76.;
            if f.page == Page::History {
                c.text(
                    rect(note_x, 2., 105., TOP - 2.),
                    &format!("{} 条", f.list.rows.len()),
                    Font::Detail,
                    SUB,
                );
                self.library_tools();
            } else if f.page == Page::Record {
                let active = f.saved.as_ref().map_or(&f.settings, |s| &s.0);
                let (mode, color) = match active.codex_mode() {
                    CodexMode::Local => ("快捷键 · 仅保存", SUB),
                    CodexMode::CopyOnly => ("快捷键 · 仅复制", SUB),
                    CodexMode::Attach => ("快捷键 · 仅附加", SUB),
                    CodexMode::Send => ("快捷键 · 自动发送", WARN),
                };
                let area = rect(note_x - 8., 26., 144., 32.);
                self.item(
                    HotkeyPolicy,
                    area,
                    "当前生效的快捷键行为，点击更改发送与存储",
                );
                if self.focus == Some(HotkeyPolicy) || self.hover == Some(HotkeyPolicy) {
                    c.fill(area, 8., HOVER);
                }
                c.text(
                    rect(area.x + 8., area.y, 115., area.h),
                    mode,
                    Font::Detail,
                    color,
                );
                c.text(
                    rect(area.x + 115., area.y, 22., area.h),
                    "\u{e76c}",
                    Font::Tool,
                    color,
                );
            }
        }
        self.tool(Minimize, rect(w - 81., 12., 35., 35.), "\u{e921}", "最小化");
        self.tool(
            Close,
            rect(w - 46., 12., 35., 35.),
            "\u{e8bb}",
            "关闭设置，保留托盘运行",
        );
        c.clip(self.layout.page);
        let result = match f.page {
            Page::Record => self.record(),
            Page::Delivery => self.delivery(),
            Page::History if self.layout.studio => self.studio(),
            Page::History => self.history(),
        };
        c.unclip();
        result?;
        if self.layout.limit > 0. {
            let r = self.layout.thumb();
            self.item(Scroll, r.inset(-4.), "");
            c.fill(
                r,
                3.,
                if self.hover == Some(Scroll) {
                    SUB
                } else {
                    0x515156
                },
            );
        }
        c.fill(rect(LEFT, h - FOOT, self.layout.page.w, 1.), 0., EDGE);
        self.footer();
        Ok(self.hits)
    }

    fn footer(&mut self) {
        let f = self.form;
        let h = self.layout.height;
        let right = self.layout.width - 28.;
        let mut start = LEFT;
        let mut end = right;
        let mut help = String::new();
        let mut tint = SUB;
        if f.meter.state == Activity::Exporting {
            self.button(
                CancelExport,
                rect(right - 98., h - 57., 98., 38.),
                "取消导出",
                "停止导出并清理临时文件",
                false,
            );
            end -= 112.;
            help = "正在准备音频…".into();
        } else if f.meter.state.capturing() {
            help = if f.meter.state == Activity::Paused {
                "录音已暂停，继续后将接在原录音末尾".into()
            } else {
                "Esc 取消录音".into()
            };
            if f.page != Page::Record {
                self.button(
                    ReturnToRecorder,
                    rect(right - 116., h - 57., 116., 38.),
                    "返回录音台",
                    "暂停、完成或取消录音",
                    false,
                );
                end -= 130.;
            }
        } else if let Some(s) = &f.studio {
            if s.editing.is_some() {
                self.button(
                    CancelValue,
                    rect(right - 163., h - 57., 73., 38.),
                    "取消",
                    "Esc 取消编辑",
                    false,
                );
                self.button(
                    ApplyValue,
                    rect(right - 80., h - 57., 80., 38.),
                    "确认",
                    "Enter 确认编辑",
                    false,
                );
                end -= 177.;
                help = if s.editing == Some(TITLE) {
                    "标题留空时显示录制时间"
                } else {
                    "输入秒数，或输入 分:秒.毫秒"
                }
                .into();
            } else if s.ready() {
                let whole = s.range == (0.0..1.0);
                self.button(
                    CopySelection,
                    rect(right - 218., h - 57., 98., 38.),
                    if whole {
                        "复制文件"
                    } else {
                        "复制选区"
                    },
                    "Ctrl + C 复制文件，剪辑副本保存在录音库，不自动发送",
                    false,
                );
                self.button(
                    Export,
                    rect(right - 110., h - 57., 110., 38.),
                    if whole {
                        "导出录音…"
                    } else {
                        "导出选区…"
                    },
                    "Ctrl + S 另存为新文件，不改动原录音",
                    false,
                );
                end -= 232.;
                help = "拖动两端选择片段，空格试听".into();
            }
        } else {
            if f.page == Page::History {
                self.button(
                    OpenFolder,
                    rect(LEFT, h - 57., 104., 38.),
                    "打开文件夹",
                    "打开录音文件夹",
                    false,
                );
                self.tool(
                    ReloadHistory,
                    rect(LEFT + 111., h - 55., 34., 34.),
                    "\u{e72c}",
                    "刷新录音库",
                );
                start += 155.;
                if f.unavailable {
                    help = "部分文件已改动或无法读取，记录已保留。".into();
                    tint = WARN;
                } else if !f.list.rows.is_empty() {
                    help = format!(
                        "{}  ·  拖动标题可直接使用文件",
                        history::file_size(f.list.bytes)
                    );
                }
            }
            if f.page != Page::History || f.dirty() {
                if f.dirty() {
                    self.button(
                        Cancel,
                        rect(right - 179., h - 57., 70., 38.),
                        "取消",
                        "放弃设置更改并关闭窗口",
                        false,
                    );
                    self.button(
                        Save,
                        rect(right - 99., h - 57., 99., 38.),
                        "保存设置",
                        "保存后应用设置并返回托盘",
                        false,
                    );
                    end -= 192.;
                    help = "设置尚未保存".into();
                    tint = WARN;
                } else {
                    self.button(
                        Cancel,
                        rect(right - 106., h - 57., 106., 38.),
                        "收起到托盘",
                        "后台运行，点击托盘图标可重新打开",
                        false,
                    );
                    end -= 120.;
                    if f.page == Page::Record {
                        if f.meter.state == Activity::Testing {
                            help = "对着麦克风说话，10 秒后自动停止，不保存音频".into();
                        } else if f.paused {
                            help = "快捷键已暂停，仍可手动录音".into();
                        } else if f.available {
                            let mode = if f.settings.mode == TalkMode::Hold {
                                "按住"
                            } else {
                                "轻按"
                            };
                            help = format!(
                                "{mode} {} 录音，Esc 取消",
                                f.settings.hotkey.display_name()
                            );
                        }
                    }
                }
            }
        }
        let hint = self
            .hits
            .iter()
            .find(|hit| Some(hit.control) == self.hover.or(self.focus))
            .map(|h| h.hint.as_str())
            .filter(|text| !text.is_empty());
        let (text, color) = if !f.message.is_empty() {
            (f.message.as_str(), if f.warning { WARN } else { GREEN })
        } else if f.page == Page::Record
            && !f.loading
            && !f.input_ready()
            && !f.meter.state.capturing()
        {
            ("未找到所选麦克风，请连接设备或重新选择。", WARN)
        } else if f.meter.tested && f.page == Page::Record {
            (
                f.meter.summary(),
                if (0.016..0.99).contains(&f.meter.maximum) {
                    GREEN
                } else {
                    WARN
                },
            )
        } else if let Some(hint) = hint {
            (hint, SUB)
        } else {
            (help.as_str(), tint)
        };
        self.c.text(
            rect(start, h - 68., end - start, 60.),
            text,
            Font::Status,
            color,
        );
    }
}
