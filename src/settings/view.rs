mod history;
mod plan;
mod record;
mod studio;

use super::{
    Activity, Boundary, DspFlag, EDITORS, FieldId, Filter, Form, HotkeySlot, PALETTE_EDIT,
    PresetFlag, SliderId, TextRole, ThemePalette, canvas::*, editor_context, editor_slot,
};
use crate::config::{
    AccentColor, AudioSourceMode, DeliveryStrategy, MatchKind, SoundEvent, ThemeMode,
};
use crate::model::{AudioFormat, CodexMode, TalkMode};
use plan::{ModalKind, Widget, build_plan};

pub(in crate::settings) use plan::{
    FOOT, LEFT, ROW, TOP, palette_input_rect, palette_panel_rect, search_w_for,
};

pub(super) const DAYS: [u32; 7] = [1, 3, 7, 14, 30, 90, 0];

const LABEL_X: f32 = LEFT + 50.;
const APPS_IDX: usize = super::APPS;
const FOLDER_IDX: usize = super::FOLDER;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Page {
    #[default]
    Record,
    Delivery,
    History,
    Preferences,
    Diagnostics,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::Record => "录音台",
            Self::Delivery => "发送与存储",
            Self::History => "录音库",
            Self::Preferences => "偏好设置",
            Self::Diagnostics => "诊断",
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
    // v2.0 新增控件
    SourceMode(AudioSourceMode),
    Slider(SliderId),
    Dsp(DspFlag),
    ApplyAudioNumbers,
    PrefAddCurrent,
    PrefUp(usize),
    PrefDown(usize),
    PrefRemove(usize),
    ImportAudio,
    RuleNew,
    RuleBuiltinMenu,
    RuleSelect(usize),
    RuleToggleEnabled(usize),
    RuleApply,
    RuleApplySave,
    RuleDelete,
    RuleMatchKind(MatchKind),
    RuleFormat(Option<AudioFormat>),
    RuleMode(Option<CodexMode>),
    RuleStrategy(DeliveryStrategy),
    RuleEnabledToggle,
    RuleHotkeyToggle,
    MigrateStorage,
    CleanupTrash,
    TrashKeepDays(u32),
    ApplyNaming,
    ShowTrash,
    ToggleTrash,
    FilterFormat,
    FilterApp,
    FilterDuration,
    FilterDate,
    FilterSort,
    ToggleTagFilter(usize),
    SelectRow(usize),
    ClearSelection,
    BatchFav(bool),
    BatchTagApply,
    BatchExport,
    BatchFormatCycle,
    BatchPresetCycle,
    BatchMerge,
    BatchTrash,
    RestoreBatch,
    PurgeBatch,
    EmptyTrash,
    OpenMeta(usize),
    MetaSaveAll,
    MetaClose,
    KeepSelectionDoc,
    DeleteSelectionDoc,
    ResetToOriginalDoc,
    SaveEditDoc,
    DocSpeed(u32),
    PreviewSpeed(u32),
    AbMode(bool),
    LoopToggle,
    AutoFollowToggle,
    FadeToggle,
    ClearVoiceToggle,
    DocBoostToggle,
    Bitrate(u32),
    SilenceApply,
    SilenceRestore,
    SilencePreviewToggle,
    GainReset,
    StudioApplyNumbers,
    AddMarker,
    RenameMarker,
    DeleteMarker,
    PrevMarker,
    NextMarker,
    JumpMarker(usize),
    DeleteMarkerAt(usize),
    SelectMarker(usize),
    MarkerPrevPage,
    MarkerNextPage,
    SplitMarkers,
    ApplyPreset(usize),
    StudioPresetMenu,
    SaveEditAsNew,
    DeliverStudio,
    Theme(ThemeMode),
    Accent(AccentColor),
    BindHotkey(HotkeySlot),
    ClearHotkey(HotkeySlot),
    CheckHotkeys,
    SaveSettingsNow,
    SoundEnabled,
    SoundEventToggle(SoundEvent),
    SoundPreview(SoundEvent),
    SoundCustom(SoundEvent),
    SoundReset(SoundEvent),
    PresetSelect(usize),
    PresetFormat(AudioFormat),
    PresetBitrate(u32),
    PresetFlagToggle(PresetFlag),
    PresetApply,
    PresetApplySave,
    PresetNew,
    PresetDelete,
    PresetResetBuiltin,
    ExportConfig,
    ImportConfig,
    OpenOnboarding,
    OpenPalette,
    RunDiagnostics,
    SimulateDelivery,
    RetryQueue,
    Field(FieldId),
    PaletteItem(usize),
    OnbNext,
    OnbPrev,
    OnbSkip,
    OnbFinish,
    OnbDevice(usize),
    OnbDefaultDevice,
    OnbTest,
    OnbRecheckConflict,
    OnbMode(CodexMode),
    OnbSkipTestNext,
}
use Control::*;

impl Control {
    pub fn is_row(self) -> bool {
        self.row_index().is_some()
    }

    pub fn row_index(self) -> Option<usize> {
        match self {
            Play(i) | Seek(i) | More(i) | Copy(i) | Favorite(i) | Trim(i) | Details(i)
            | SelectRow(i) | OpenMeta(i) => Some(i),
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
    pub editor_fields: [Option<FieldId>; EDITORS],
    pub studio: bool,
    pub pal: ThemePalette,
}

impl Layout {
    pub fn row_y(self, index: usize) -> f32 {
        self.page.y + index as f32 * ROW - self.offset
    }

    pub fn visible(self, index: usize) -> bool {
        let y = self.row_y(index);
        y + ROW - 8. > self.page.y && y < self.page.y + self.page.h
    }

    pub fn row_slots(self, count: usize) -> std::ops::Range<usize> {
        let first = (self.offset / ROW).floor().max(0.) as usize;
        first..count.min(((self.offset + self.page.h) / ROW).ceil().max(0.) as usize + 1)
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

    pub(super) fn switch_rect(self) -> Rect {
        rect(116., self.height - 50., 42., 24.)
    }

    pub(super) fn segment_rect(self, center: f32) -> Rect {
        let w = self.segment_width();
        rect(self.width - 49. - w, center - 20., w, 40.)
    }

    pub fn motion_area(self, control: Control) -> Option<(Rect, u32)> {
        let pal = self.pal;
        match control {
            Nav(_) => Some((rect(12., 80., 152., 220.), pal.sidebar)),
            Startup => Some((self.switch_rect().inset(-2.), pal.sidebar)),
            Codex(_) if self.offset <= 4. => {
                let mut r = self.segment_rect(TOP + 31.).inset(-5.);
                let aligned = (r.x / 4.).floor() * 4.;
                r.w += r.x - aligned;
                r.x = aligned;
                Some((r, pal.bg))
            }
            MeterArea if self.offset == 0. => {
                let r = self.hero();
                Some((rect(r.x, r.y - 2., r.w, r.h + 4.), pal.root_bg))
            }
            Wave if self.studio => {
                let y = ((self.wave().y - 32.) / 4.).floor() * 4.;
                let bottom = self.wave().y + self.wave().h + 35.;
                (y >= self.page.y && bottom <= self.page.y + self.page.h)
                    .then_some((rect(LEFT, y, self.page.w, bottom - y), pal.root_bg))
            }
            Seek(index) => {
                let area = self.detail_area(index);
                let top = (area.y / 4.).floor() * 4.;
                let bottom = ((area.y + area.h) / 4.).ceil() * 4.;
                (top >= self.page.y + 1. && bottom <= self.page.y + self.page.h - 1.)
                    .then_some((rect(area.x, top, area.w, bottom - top), pal.bg))
            }
            _ => None,
        }
    }

    pub(super) fn details_width(self) -> f32 {
        (((self.page.w - self.actions_width() - 92.).max(50.)) / 4.).floor() * 4.
    }

    pub(super) fn detail_area(self, index: usize) -> Rect {
        rect(
            LEFT + 80.,
            self.row_y(index) + 3.,
            self.details_width(),
            ROW - 14.,
        )
    }

    pub fn new(width: f32, height: f32, f: &Form) -> Self {
        let pal = ThemePalette::resolve(f.settings.theme, f.settings.accent);
        let studio = f.studio.is_some();
        let p0 = build_plan(f, width, height, 0.);
        let page_y = p0.page_y;
        let page_h = (height - page_y - FOOT).max(1.);
        let limit = (p0.content_h - page_h).max(0.);
        let offset = f.scroll.clamp(0., limit);
        let plan = if (offset - 0.).abs() < f32::EPSILON {
            p0
        } else {
            build_plan(f, width, height, offset)
        };
        let page = rect(LEFT, page_y, (width - LEFT - 28.).max(1.), page_h);
        let mut editors = [None; EDITORS];
        let mut editor_fields = [None; EDITORS];
        for (i, slot) in editor_fields.iter_mut().enumerate().take(6) {
            *slot = fixed_field_slot(i);
        }
        editor_fields[PALETTE_EDIT] = Some(FieldId::PaletteQuery);
        let page_bottom = page.y + page.h;
        for w in plan.fixed.iter().chain(plan.body.iter()) {
            if let Widget::Field { field, r, .. } = w {
                let slot = editor_slot(*field, editor_context(f));
                put_field(
                    &mut editors,
                    &mut editor_fields,
                    slot,
                    *field,
                    *r,
                    page_bottom,
                );
            }
        }
        if f.page == Page::Delivery && f.studio.is_none() {
            let y = TOP - offset;
            let compact = height < 590.;
            if f.settings.restricted {
                put_field(
                    &mut editors,
                    &mut editor_fields,
                    APPS_IDX,
                    FieldId::Apps,
                    rect(
                        229.,
                        y + if compact { 146. } else { 176. },
                        page.w - 42.,
                        38.,
                    ),
                    page_bottom,
                );
            }
            put_field(
                &mut editors,
                &mut editor_fields,
                FOLDER_IDX,
                FieldId::Folder,
                rect(
                    229.,
                    y + if compact { 208. } else { 254. }
                        + if f.settings.restricted { 52. } else { 0. },
                    page.w - 109.,
                    38.,
                ),
                page_bottom,
            );
        } else if let Some(s) = &f.studio {
            let y = TOP - offset;
            if let Some(i) = s.editing {
                if i == super::TITLE {
                    put_field(
                        &mut editors,
                        &mut editor_fields,
                        i,
                        FieldId::Title,
                        rect(LEFT, y + 4., page.w - 92., 38.),
                        page_bottom,
                    );
                } else if i == super::START || i == super::END {
                    let w = (page.w - 32.) / 3.;
                    let r = rect(
                        LEFT + if i == super::START { 0. } else { w + 16. },
                        (y + 99. + if height < 590. { 86. } else { 132. } + 38.) + 2.,
                        w,
                        38.,
                    );
                    let field = if i == super::START {
                        FieldId::Start
                    } else {
                        FieldId::End
                    };
                    put_field(&mut editors, &mut editor_fields, i, field, r, page_bottom);
                }
            }
        }
        if let Some(mp) = &plan.modal {
            editors = [None; EDITORS];
            editor_fields = [None; EDITORS];
            editor_fields[PALETTE_EDIT] = Some(FieldId::PaletteQuery);
            for w in &mp.widgets {
                if let Widget::Field { field, r, .. } = w {
                    let slot = editor_slot(*field, editor_context(f));
                    put_field(
                        &mut editors,
                        &mut editor_fields,
                        slot,
                        *field,
                        *r,
                        page_bottom,
                    );
                }
            }
        }
        Self {
            width,
            height,
            page,
            limit,
            offset,
            studio,
            editors,
            editor_fields,
            pal,
        }
    }

    pub fn search(self) -> Rect {
        let sw = search_w_for(self.page.w);
        rect(self.width - 28. - sw, TOP, sw, 38.)
    }

    pub fn actions_width(self) -> f32 {
        if self.page.w < 495. { 210. } else { 236. }
    }

    pub fn thumb(self) -> Rect {
        let h = self.page.h;
        let len = (h * h / (self.limit + h)).max(24.);
        let top = self.page.y + (h - len) * self.offset / self.limit.max(1.);
        rect(self.width - 13., top, 6., len)
    }
}

fn put_field(
    editors: &mut [Option<Rect>; EDITORS],
    editor_fields: &mut [Option<FieldId>; EDITORS],
    slot: usize,
    field: FieldId,
    r: Rect,
    page_bottom: f32,
) {
    if slot >= EDITORS {
        return;
    }
    editor_fields[slot] = Some(field);
    if r.w >= 36. && r.h >= 30. && r.y >= TOP - 0.5 && r.y + r.h <= page_bottom + 0.5 {
        editors[slot] = Some(r);
    }
}

fn fixed_field_slot(slot: usize) -> Option<FieldId> {
    match slot {
        super::APPS => Some(FieldId::Apps),
        super::FOLDER => Some(FieldId::Folder),
        super::SEARCH => Some(FieldId::Search),
        super::TITLE => Some(FieldId::Title),
        super::START => Some(FieldId::Start),
        super::END => Some(FieldId::End),
        _ => None,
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
    pub in_page: bool,
    pub pal: ThemePalette,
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
        if self.in_page {
            let bottom = (area.y + area.h).min(self.layout.page.y + self.layout.page.h);
            area.y = area.y.max(self.layout.page.y);
            area.h = bottom - area.y;
        }
        let right = (area.x + area.w).min(self.layout.width);
        area.x = area.x.clamp(0., self.layout.width);
        area.w = right - area.x;
        if !self.in_page {
            let bottom = (area.y + area.h).min(self.layout.height);
            area.y = area.y.clamp(0., self.layout.height);
            area.h = bottom - area.y;
        }
        if area.w > 0.5 && area.h > 0.5 {
            self.hits.push(Hit {
                control,
                area,
                hint: hint.into(),
            });
        }
    }

    fn label(&self, y: f32, icon: &str, title: &str) {
        let pal = self.pal;
        match icon {
            "wave" => {
                for (i, h) in [4., 9., 15., 8., 4.].into_iter().enumerate() {
                    self.c.fill(
                        rect(229.5 + i as f32 * 4., y - h / 2., 1.4, h),
                        0.7,
                        pal.sub,
                    );
                }
            }
            "folder" => {
                self.c.fill(rect(230., y - 6.5, 8., 7.), 2., pal.sub);
                self.c
                    .panel(rect(230., y - 4., 16.5, 11.), 2., pal.bg, pal.sub);
                self.c.fill(rect(231., y - 5.5, 6., 5.), 1., pal.bg);
            }
            _ => self
                .c
                .text(rect(228., y - 14., 20., 28.), icon, Font::Icon, pal.sub),
        }
        self.c.text(
            rect(LABEL_X, y - 11., self.layout.width - LABEL_X - 49., 22.),
            title,
            Font::Body,
            pal.ink,
        );
    }

    fn setting(&self, center: f32, icon: &str, title: &str, note: &str, right: f32, color: u32) {
        if note.is_empty() {
            self.label(center, icon, title);
            return;
        }
        self.label(center - 10., icon, title);
        self.c.text(
            rect(LABEL_X, center + 1., (right - LABEL_X - 12.).max(10.), 20.),
            note,
            Font::Detail,
            color,
        );
    }

    fn border(&self, id: Control) -> u32 {
        if self.focus == Some(id) {
            self.pal.accent
        } else if self.hover == Some(id) {
            self.pal.sub
        } else {
            self.pal.edge
        }
    }

    fn button(&mut self, id: Control, r: Rect, label: &str, hint: impl Into<String>, warn: bool) {
        self.item(id, r, hint);
        let primary = matches!(id, Export | ApplyValue) || (id == Save && self.form.dirty());
        let pal = self.pal;
        let (bg, fg, font) = if primary {
            (
                if self.pressed == Some(id) {
                    super::theme::mix(pal.accent, 0x000000, 0.14)
                } else if self.hover == Some(id) {
                    super::theme::mix(pal.accent, 0xffffff, 0.08)
                } else {
                    pal.accent
                },
                pal.accent_text,
                Font::Primary,
            )
        } else {
            (
                if self.pressed == Some(id) {
                    pal.selected_bg
                } else if self.hover == Some(id) {
                    pal.hover
                } else {
                    pal.button_bg
                },
                if warn { pal.warn } else { pal.ink },
                Font::Button,
            )
        };
        let edge = if primary && self.focus != Some(id) && self.hover != Some(id) {
            bg
        } else if primary {
            pal.ink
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
            self.c.fill(r, 8., self.pal.hover);
        }
        self.c.text(
            r,
            glyph,
            Font::Tool,
            if selected { self.pal.ink } else { self.pal.sub },
        );
    }

    pub(super) fn startup(&mut self) {
        let r = self.layout.switch_rect();
        let value = self.form.value(Startup);
        self.item(Startup, r, "登录 Windows 时在后台启动");
        let channel = |shift: u32| {
            let start = if self.pal.dark {
                (0x54545bu32 >> shift) & 255
            } else {
                (0xd0d5e0u32 >> shift) & 255
            };
            let end = ((self.pal.accent >> shift) & 255) as f32;
            ((start as f32 + (end - start as f32) * value).round() as u32) << shift
        };
        let bg = channel(16) | channel(8) | channel(0);
        if self.focus == Some(Startup) || self.hover == Some(Startup) {
            self.c.fill(r.inset(-1.), 13., self.pal.sub);
        }
        self.c.fill(r, 12., bg);
        self.c.fill(
            rect(r.x + 3. + 18. * value, r.y + 3., 18., 18.),
            9.,
            0xffffff,
        );
    }

    pub(super) fn segment(
        &mut self,
        center: f32,
        selected: Control,
        options: &[(Control, &str, &str)],
    ) {
        let panel = self.layout.segment_rect(center);
        self.segment_at(panel, selected, options);
    }

    fn segment_at(&mut self, panel: Rect, selected: Control, options: &[(Control, &str, &str)]) {
        if options.is_empty() {
            return;
        }
        let pal = self.pal;
        self.c.fill(panel, 11., pal.well);
        let w = (panel.w - 6.) / options.len() as f32;
        let area = |i: f32| rect(panel.x + 3. + w * i, panel.y + 3., w, panel.h - 6.);
        for (i, &(id, _, _)) in options.iter().enumerate() {
            let r = area(i as f32);
            if self.focus == Some(id) {
                self.c.panel(r.inset(-1.), 8., pal.well, pal.accent);
            } else if self.hover == Some(id) && selected != id {
                self.c.fill(r, 7., pal.hover);
            }
        }
        let position = match selected {
            Codex(_) => self.form.value(selected),
            _ => options.iter().position(|o| o.0 == selected).unwrap_or(0) as f32,
        };
        self.c.fill(area(position), 7., pal.selected_bg);
        for (i, &(id, label, hint)) in options.iter().enumerate() {
            let r = area(i as f32);
            self.item(id, r, hint);
            let (fg, font) = if selected == id {
                (pal.ink, Font::Primary)
            } else if self.hover == Some(id) {
                (pal.ink, Font::Button)
            } else {
                (pal.sub, Font::Button)
            };
            self.c.text(r, label, font, fg);
        }
    }

    pub(super) fn picker(&mut self, id: Control, r: Rect, label: &str, hint: &str) {
        self.item(id, r, hint);
        let pal = self.pal;
        self.c.panel(r, 9., pal.well, self.border(id));
        let font = if id == Device && r.w < 290. {
            Font::Detail
        } else {
            Font::Field
        };
        self.c.text(
            rect(r.x + 10., r.y, (r.w - 40.).max(10.), r.h),
            label,
            font,
            pal.ink,
        );
        self.c.text(
            rect(r.x + r.w - 31., r.y, 22., r.h),
            "\u{e70d}",
            Font::Tool,
            pal.sub,
        );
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

    /// 「发送与存储」页上方两张基础卡片，保留原位置与动效局部重绘区域。
    fn delivery_base(&mut self) -> windows::core::Result<()> {
        let s = &self.form.settings;
        let y = TOP - self.layout.offset;
        let w = self.layout.page.w;
        let right = LEFT + w - 21.;
        let extra = if s.restricted { 52. } else { 0. };
        let compact = self.layout.compact();
        let card = if compact { 152. } else { 184. };
        self.c.panel(
            rect(LEFT, y, w, card + extra),
            15.,
            self.pal.bg,
            self.pal.edge,
        );
        self.label(y + 31., "\u{e724}", "快捷键录音后");
        self.codex();
        let (hint, color) = match s.codex_mode() {
            CodexMode::Local => ("只存到录音库，不改变剪贴板。", self.pal.sub),
            CodexMode::CopyOnly => (
                "复制录音文件，按 Ctrl + V 粘贴到任意支持附件的应用。",
                self.pal.sub,
            ),
            CodexMode::Attach => (
                "在 Codex 原输入框附加文件，由你发送。其他应用只复制。",
                self.pal.sub,
            ),
            CodexMode::Send => (
                "仅在 Codex 空白草稿中尝试发送。其他应用只复制。",
                self.pal.warn,
            ),
        };
        self.c.text(
            rect(LABEL_X, y + 57., (right - LABEL_X).max(10.), 20.),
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
        let storage = y + card + extra + if compact { 12. } else { 16. };
        self.c.panel(
            rect(LEFT, storage, w, if compact { 160. } else { 196. }),
            15.,
            self.pal.bg,
            self.pal.edge,
        );
        self.label(
            storage + if compact { 24. } else { 30. },
            "folder",
            "录音文件夹",
        );
        for (i, hint) in [
            (super::APPS, "多个程序名用逗号分隔，例如 Codex, notepad.exe"),
            (super::FOLDER, "录音文件夹"),
        ] {
            if let Some(r) = self.layout.editors[i] {
                self.c.panel(r, 8., self.pal.well, self.border(Edit(i)));
                self.item(Edit(i), r, hint);
            }
        }
        let folder_y = y + if compact { 208. } else { 254. } + extra;
        self.button(
            Browse,
            rect(right - 59., folder_y, 59., 38.),
            "浏览",
            "选择录音保存位置",
            false,
        );
        let retention = folder_y + if compact { 82. } else { 97. };
        let note = "收藏、待处理和正在使用的录音会保留";
        let days_width =
            (right - LABEL_X - self.c.width(note, Font::Detail)?.ceil() - 12.).clamp(118., 148.);
        let days = rect(right - days_width, retention - 19., days_width, 38.);
        self.setting(
            retention,
            "\u{e823}",
            "保留时间",
            note,
            days.x,
            self.pal.sub,
        );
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
        let pal = self.pal;
        c.fill(
            rect(13., TOP + 42. * f.value(Nav(f.page)), 154., 38.),
            10.,
            pal.nav_active,
        );
        for (index, (id, glyph)) in [
            (Page::Record, "\u{e720}"),
            (Page::Delivery, "\u{e724}"),
            (Page::History, "\u{e81c}"),
            (Page::Preferences, "\u{e713}"),
            (Page::Diagnostics, "\u{e90f}"),
        ]
        .iter()
        .enumerate()
        {
            let r = rect(13., TOP + 42. * index as f32, 154., 38.);
            self.item(Nav(*id), r, id.title());
            let active = f.page == *id;
            if !active && self.hover == Some(Nav(*id)) {
                c.fill(r, 10., pal.hover);
            }
            if active || self.focus == Some(Nav(*id)) {
                c.fill(rect(19., r.y + 11., 2., 16.), 1., pal.accent);
            }
            let color = if active { pal.accent_ink } else { pal.sub };
            c.text(rect(25., r.y, 19., r.h), glyph, Font::Icon, color);
            c.text(
                rect(56., r.y, 109., r.h),
                id.title(),
                if active { Font::Emphasis } else { Font::Body },
                if active { pal.ink } else { pal.sub },
            );
        }
    }

    pub fn draw(mut self) -> windows::core::Result<Vec<Hit>> {
        let f = self.form;
        let w = self.layout.width;
        let h = self.layout.height;
        let c = self.c;
        let pal = self.pal;
        c.fill(rect(0., 0., w, h), 0., pal.root_bg);
        c.fill(rect(0., 0., 180., h), 0., pal.sidebar);
        c.fill(rect(179., 0., 1., h), 0., pal.edge);
        c.text(rect(62., 0., 116., 78.), "VoiceDrop", Font::Brand, pal.ink);
        self.navigation();
        c.text(
            rect(22., h - FOOT, 90., FOOT),
            "开机自启",
            Font::Field,
            pal.ink,
        );
        self.startup();

        let status = rect(13., h - 103., 154., 34.);
        let available = f.available && matches!(f.meter.state, Activity::Idle | Activity::Testing);
        let (label, color) = if f.meter.state == Activity::Paused {
            ("录音已暂停", pal.warn)
        } else if f.meter.state.capturing() {
            ("正在录音", pal.accent)
        } else if !f.available {
            ("快捷键不可用", pal.warn)
        } else if f.paused {
            ("快捷键已暂停", pal.warn)
        } else if !available {
            ("正在处理", pal.sub)
        } else {
            ("快捷键已启用", pal.green)
        };
        if available {
            self.item(TogglePause, status, "点击暂停或恢复全局录音快捷键");
            if self.hover == Some(TogglePause) || self.focus == Some(TogglePause) {
                c.fill(status, 9., pal.hover);
            }
            c.text(
                rect(132., status.y, 27., status.h),
                if f.paused { "\u{e768}" } else { "\u{e769}" },
                Font::Tool,
                pal.sub,
            );
        }
        c.fill(rect(23., status.y + 14., 7., 7.), 3.5, color);
        c.text(
            rect(39., status.y, 96., status.h),
            label,
            Font::Detail,
            pal.ink,
        );

        let plan = build_plan(f, w, h, self.layout.offset);
        if f.studio.is_some() {
            self.tool(
                Back,
                rect(LEFT - 4., 23., 34., 36.),
                "\u{e72b}",
                "返回录音库",
            );
            c.text(
                rect(LEFT + 41., 0., (w - LEFT - 200.).max(100.), TOP),
                "剪辑台 Studio 2.0",
                Font::Heading,
                pal.ink,
            );
        } else {
            let title_w = if f.page == Page::Record {
                86.
            } else {
                (w - LEFT - 120.).max(100.)
            };
            c.text(
                rect(LEFT, 0., title_w, TOP),
                f.page.title(),
                Font::Heading,
                pal.ink,
            );
            if f.page == Page::Record {
                let active = f.saved.as_ref().map_or(&f.settings, |s| &s.0);
                let (mode, color) = match active.codex_mode() {
                    CodexMode::Local => ("快捷键 · 仅保存", pal.sub),
                    CodexMode::CopyOnly => ("快捷键 · 仅复制", pal.sub),
                    CodexMode::Attach => ("快捷键 · 仅附加", pal.sub),
                    CodexMode::Send => ("快捷键 · 自动发送", pal.warn),
                };
                let area = rect(LEFT + 84., 26., 152., 32.);
                self.item(
                    HotkeyPolicy,
                    area,
                    "当前生效的快捷键行为，点击更改发送与存储",
                );
                if self.focus == Some(HotkeyPolicy) || self.hover == Some(HotkeyPolicy) {
                    c.fill(area, 8., pal.hover);
                }
                c.text(
                    rect(area.x + 6., area.y, 124., area.h),
                    mode,
                    Font::Detail,
                    color,
                );
            } else if f.page == Page::Preferences {
                c.text(
                    rect(LEFT + 104., 6., (w - LEFT - 220.).max(100.), 60.),
                    "主题、快捷键、提示音、预设与配置备份",
                    Font::Detail,
                    pal.sub,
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

        match f.page {
            Page::History if !self.layout.studio => {
                self.in_page = false;
                self.draw_widgets(&plan.fixed);
                c.clip(self.layout.page);
                self.in_page = true;
                self.history_rows()?;
                c.unclip();
                self.in_page = false;
            }
            _ => {
                c.clip(self.layout.page);
                self.in_page = true;
                match f.page {
                    Page::Record => {
                        self.recorder()?;
                        self.record_base_card()?;
                    }
                    Page::Delivery => {
                        self.delivery_base()?;
                    }
                    Page::History if self.layout.studio => {
                        self.studio_top()?;
                    }
                    _ => {}
                }
                self.draw_widgets(&plan.body);
                c.unclip();
                self.in_page = false;
            }
        }

        if self.layout.limit > 0. {
            let r = self.layout.thumb();
            self.item(Scroll, r.inset(-4.), "拖动滚动页面");
            c.fill(
                r,
                3.,
                if self.hover == Some(Scroll) {
                    pal.sub
                } else {
                    pal.edge
                },
            );
        }

        c.fill(rect(LEFT, h - FOOT, self.layout.page.w, 1.), 0., pal.edge);
        self.footer();
        self.queue_banner();

        if let Some(mp) = &plan.modal {
            c.fill_alpha(
                rect(0., 0., w, h),
                0.,
                0x000000,
                if pal.dark { 0.62 } else { 0.4 },
            );
            c.panel(mp.panel, 16., pal.bg, pal.edge);
            self.hits.clear();
            if mp.kind == ModalKind::Onboarding {
                c.text(
                    rect(mp.panel.x + 24., mp.panel.y + 10., mp.panel.w - 160., 34.),
                    "欢迎使用 VoiceDrop 2.0",
                    Font::Title,
                    pal.ink,
                );
            }
            self.in_page = false;
            self.draw_widgets(&mp.widgets);
        }

        Ok(self.hits)
    }

    fn queue_banner(&mut self) {
        let q = &self.form.queue;
        if q.active == 0 && q.queued == 0 && q.failed == 0 {
            return;
        }
        let pal = self.pal;
        let w = (self.layout.width - LEFT - 56.).clamp(260., 440.);
        let r = rect(
            self.layout.width - 28. - w,
            self.layout.height - FOOT - 50.,
            w,
            42.,
        );
        let edge = if q.failed > 0 { pal.warn } else { pal.accent };
        self.c.panel(r, 11., pal.bg, edge);
        let text_w = if q.failed > 0 { r.w - 92. } else { r.w - 24. };
        let summary = if q.failed > 0 {
            format!("{} 个任务失败 · 点击重试", q.failed)
        } else if q.active > 0 {
            format!("后台处理 {} · 排队 {}：{}", q.active, q.queued, q.detail)
        } else {
            format!("排队 {} 个任务：{}", q.queued, q.detail)
        };
        self.c.text(
            rect(r.x + 12., r.y, text_w.max(60.), r.h),
            &summary,
            Font::Detail,
            if q.failed > 0 { pal.warn } else { pal.ink },
        );
        if q.failed > 0 {
            self.button(
                RetryQueue,
                rect(r.x + r.w - 74., r.y + 5., 66., 32.),
                "重试",
                "重试所有失败的队列任务",
                true,
            );
        }
    }

    fn draw_widgets(&mut self, widgets: &[Widget]) {
        for w in widgets {
            self.draw_widget(w);
        }
    }

    fn draw_widget(&mut self, w: &Widget) {
        let pal = self.pal;
        match w {
            Widget::Card(r) => self.c.panel(*r, 14., pal.bg, pal.edge),
            Widget::SubCard(r) => self.c.fill(*r, 8., pal.well),
            Widget::Text {
                r,
                text,
                font,
                role,
            } => {
                self.c.text(*r, text, *font, pal.text(*role));
            }
            Widget::Button {
                id,
                r,
                label,
                hint,
                style,
                active,
            } => self.draw_button(*id, *r, label, hint, *style, *active),
            Widget::Field { field, r, hint } => self.draw_field(*field, *r, hint),
            Widget::Slider {
                id,
                r,
                track,
                label,
                value,
                frac,
            } => {
                self.item(
                    Control::Slider(*id),
                    *r,
                    format!("{label}：拖动或使用左右方向键调整"),
                );
                let value_w = self.c.width(value, Font::Detail).unwrap_or(60.).ceil() + 8.;
                self.c.text(
                    rect(r.x, r.y, (r.w - value_w).max(30.), 24.),
                    label,
                    Font::Detail,
                    pal.sub,
                );
                self.c.text(
                    rect(r.x + r.w - value_w, r.y, value_w, 24.),
                    value,
                    Font::Detail,
                    pal.accent_ink,
                );
                self.c.fill(*track, 4., pal.well);
                let fw = (track.w * frac.clamp(0., 1.)).max(if *frac > 0. { 2. } else { 0. });
                if fw > 0. {
                    self.c
                        .fill(rect(track.x, track.y, fw, track.h), 4., pal.accent);
                }
                let tx = track.x + track.w * frac.clamp(0., 1.);
                self.c.fill(
                    rect(tx - 5., track.y - 4., 10., track.h + 8.),
                    5.,
                    pal.accent,
                );
            }
            Widget::Segment { r, items } => {
                if items.is_empty() {
                    return;
                }
                self.c.fill(*r, 9., pal.well);
                let cw = ((r.w - 6.) / items.len() as f32).max(8.);
                for (i, (id, label, active, hint)) in items.iter().enumerate() {
                    let area = rect(
                        r.x + 3. + i as f32 * cw,
                        r.y + 3.,
                        (cw - 1.).max(6.),
                        r.h - 6.,
                    );
                    self.item(*id, area, hint.clone());
                    if self.focus == Some(*id) {
                        self.c
                            .panel(area.inset(-1.), 7., pal.selected_bg, pal.accent);
                    } else if *active {
                        self.c.fill(area, 7., pal.selected_bg);
                    } else if self.hover == Some(*id) {
                        self.c.fill(area, 7., pal.hover);
                    }
                    let font = if area.w < 78. {
                        Font::Detail
                    } else if *active {
                        Font::Primary
                    } else {
                        Font::Button
                    };
                    let color = if *active || self.hover == Some(*id) {
                        pal.ink
                    } else {
                        pal.sub
                    };
                    self.c.text(area, label, font, color);
                }
            }
            Widget::Bar { r, frac, rgb } => {
                self.c.fill(*r, 4., pal.well);
                let fw = (r.w * frac.clamp(0., 1.)).max(0.);
                if fw > 0.5 {
                    self.c.fill(rect(r.x, r.y, fw, r.h), 4., *rgb);
                }
            }
            Widget::Swatch {
                id,
                r,
                rgb,
                label,
                selected,
            } => {
                self.item(*id, *r, format!("强调色：{label}"));
                let edge = if *selected {
                    pal.accent
                } else {
                    self.border(*id)
                };
                self.c.panel(
                    *r,
                    9.,
                    if *selected { pal.accent_soft } else { pal.well },
                    edge,
                );
                self.c
                    .fill(rect(r.x + 7., r.y + 7., 26., r.h - 14.), 6., *rgb);
                self.c.text(
                    rect(r.x + 38., r.y, (r.w - 42.).max(10.), r.h),
                    label,
                    Font::Detail,
                    pal.ink,
                );
            }
            Widget::RowItem {
                id,
                r,
                title,
                subtitle,
                right,
                active,
                hint,
            } => {
                self.item(*id, *r, hint.clone());
                let bg = if *active {
                    pal.accent_soft
                } else if self.hover == Some(*id) {
                    pal.hover
                } else {
                    pal.well
                };
                self.c.fill(*r, 8., bg);
                if *active {
                    self.c.fill(
                        rect(r.x, r.y + 5., 3., (r.h - 10.).max(2.)),
                        1.5,
                        pal.accent,
                    );
                }
                if self.focus == Some(*id) {
                    self.c.panel(*r, 8., bg, pal.accent);
                }
                let rw = if right.is_empty() {
                    0.
                } else {
                    (self.c.width(right, Font::Detail).unwrap_or(40.).ceil() + 8.).min(r.w * 0.42)
                };
                if rw > 0. {
                    self.c.text(
                        rect(r.x + r.w - rw - 10., r.y, rw, r.h),
                        right,
                        Font::Detail,
                        if *active { pal.accent_ink } else { pal.sub },
                    );
                }
                let tw = (r.w - rw - 28.).max(24.);
                if r.h >= 42. {
                    self.c.text(
                        rect(r.x + 12., r.y + 2., tw, 22.),
                        title,
                        Font::Emphasis,
                        pal.ink,
                    );
                    self.c.text(
                        rect(r.x + 12., r.y + 24., tw, 20.),
                        subtitle,
                        Font::Detail,
                        pal.sub,
                    );
                } else {
                    self.c
                        .text(rect(r.x + 12., r.y, tw, r.h), title, Font::Body, pal.ink);
                }
            }
        }
    }

    fn draw_button(
        &mut self,
        id: Control,
        r: Rect,
        label: &str,
        hint: &str,
        style: plan::BtnStyle,
        active: bool,
    ) {
        use plan::BtnStyle::*;
        self.item(id, r, hint);
        let pal = self.pal;
        let hot = self.hover == Some(id) || self.focus == Some(id);
        let pressed = self.pressed == Some(id);
        let (bg, fg, edge) = match style {
            Primary => (
                if pressed {
                    super::theme::mix(pal.accent, 0, 0.15)
                } else {
                    pal.accent
                },
                pal.accent_text,
                if hot { pal.ink } else { pal.accent },
            ),
            Active => (
                if pressed { pal.accent } else { pal.accent_soft },
                pal.accent_ink,
                if active { pal.accent } else { self.border(id) },
            ),
            Danger => (
                if hot { pal.hover } else { pal.button_bg },
                pal.error,
                if hot { pal.error } else { pal.edge },
            ),
            Menu => (
                if hot { pal.hover } else { pal.well },
                pal.ink,
                self.border(id),
            ),
            Row => (
                if active {
                    pal.accent_soft
                } else if hot {
                    pal.hover
                } else {
                    pal.well
                },
                pal.ink,
                if active { pal.accent } else { self.border(id) },
            ),
            _ => (
                if active {
                    pal.accent_soft
                } else if pressed {
                    pal.selected_bg
                } else if hot {
                    pal.hover
                } else {
                    pal.button_bg
                },
                if active { pal.accent_ink } else { pal.ink },
                if active { pal.accent } else { self.border(id) },
            ),
        };
        self.c.panel(r, 9., bg, edge);
        if style == Menu {
            self.c.text(
                rect(r.x + 10., r.y, (r.w - 34.).max(10.), r.h),
                label,
                if r.w < 100. {
                    Font::Detail
                } else {
                    Font::Field
                },
                fg,
            );
            self.c.text(
                rect(r.x + r.w - 26., r.y, 20., r.h),
                "\u{e70d}",
                Font::Tool,
                pal.sub,
            );
        } else if style == Row {
            self.c.text(
                rect(r.x + 12., r.y, (r.w - 22.).max(10.), r.h),
                label,
                if r.w < 120. { Font::Detail } else { Font::Body },
                fg,
            );
        } else {
            self.c.text(
                r,
                label,
                if style == Primary {
                    Font::Primary
                } else {
                    Font::Button
                },
                fg,
            );
        }
    }

    fn draw_field(&mut self, field: FieldId, r: Rect, hint: &str) {
        let pal = self.pal;
        if field == FieldId::Search {
            let outer = self.layout.search();
            self.c
                .panel(outer, 9., pal.well, self.border(Edit(super::SEARCH)));
            self.c.text(
                rect(outer.x + 8., outer.y, 20., outer.h),
                "\u{e721}",
                Font::Tool,
                pal.sub,
            );
            let clear_w = if self.form.list.query.is_empty() {
                0.
            } else {
                30.
            };
            self.item(
                Edit(super::SEARCH),
                rect(
                    outer.x + 28.,
                    outer.y,
                    (outer.w - 30. - clear_w).max(40.),
                    outer.h,
                ),
                hint,
            );
            if self.form.list.query.is_empty() && self.focus != Some(Edit(super::SEARCH)) {
                self.c.text(
                    rect(outer.x + 34., outer.y, (outer.w - 40.).max(20.), outer.h),
                    "搜索录音、标签或备注",
                    Font::Detail,
                    pal.sub,
                );
            } else if !self.form.list.query.is_empty() {
                self.tool(
                    ClearSearch,
                    rect(outer.x + outer.w - 30., outer.y + 4., 26., outer.h - 8.),
                    "\u{e894}",
                    "清空搜索",
                );
            }
            return;
        }
        let ctx = editor_context(self.form);
        let slot = self
            .layout
            .editor_fields
            .iter()
            .position(|&f| f == Some(field))
            .unwrap_or_else(|| editor_slot(field, ctx));
        let border = if self.focus == Some(Edit(slot)) || self.focus == Some(Field(field)) {
            pal.accent
        } else {
            self.border(if slot < 6 { Edit(slot) } else { Field(field) })
        };
        self.c.panel(r, 8., pal.input_bg, border);
        let id = if slot < 6 { Edit(slot) } else { Field(field) };
        self.item(id, r, hint);
    }

    fn footer(&mut self) {
        let f = self.form;
        let h = self.layout.height;
        let right = self.layout.width - 28.;
        let pal = self.pal;
        let mut start = LEFT;
        let mut end = right;
        let mut help = String::new();
        let mut tint = pal.sub;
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
                help = if s.editing == Some(super::TITLE) {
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
                    "复制当前剪辑结果文件（非破坏性渲染）",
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
                    "按当前 EditDoc 与格式导出为新文件，不改动原录音",
                    false,
                );
                end -= 232.;
                help = "空格试听 · M 打标记 · Ctrl+Z/Y 撤销重做 · 滚轮缩放".into();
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
                    rect(LEFT + 110., h - 54., 34., 34.),
                    "\u{e72c}",
                    "刷新录音库",
                );
                start += 152.;
                if f.unavailable {
                    help = "部分文件已改动或无法读取，记录已保留。".into();
                    tint = pal.warn;
                } else {
                    help = format!(
                        "当前筛选 {} 条 · {}",
                        f.list.rows.len(),
                        crate::settings::view::history::file_size(f.list.bytes)
                    );
                }
            }
            if f.page != Page::History || f.dirty() {
                let dirty = f.dirty();
                let cancel_label = if dirty { "取消" } else { "收起到托盘" };
                let cancel_w = if dirty { 70. } else { 106. };
                self.button(
                    Cancel,
                    rect(right - cancel_w, h - 57., cancel_w, 38.),
                    cancel_label,
                    if dirty {
                        "放弃未保存更改并关闭"
                    } else {
                        "后台运行，托盘可重新打开"
                    },
                    false,
                );
                self.button(
                    Save,
                    rect(right - cancel_w - 109., h - 57., 99., 38.),
                    "保存设置",
                    "校验并保存设置到 settings.json",
                    false,
                );
                end -= cancel_w + 121.;
                if dirty {
                    help = "设置尚未保存".into();
                    tint = pal.warn;
                } else if f.page == Page::Record {
                    if f.meter.state == Activity::Testing {
                        help = "对着麦克风说话测试电平，不保存音频".into();
                    } else if f.paused {
                        help = "快捷键已暂停，仍可手动录音".into();
                    } else if f.available {
                        let mode = if f.settings.mode == TalkMode::Hold {
                            "按住"
                        } else {
                            "轻按"
                        };
                        help =
                            format!("{mode} {} 录音，Esc 取消", f.settings.hotkey.display_name());
                    }
                }
            }
        }
        let hint = self
            .hits
            .iter()
            .rev()
            .find(|hit| Some(hit.control) == self.hover.or(self.focus))
            .map(|h| h.hint.as_str())
            .filter(|text| !text.is_empty());
        let (text, color) = if !f.message.is_empty() {
            (
                f.message.as_str(),
                if f.warning { pal.warn } else { pal.green },
            )
        } else if f.page == Page::Record
            && f.studio.is_none()
            && !f.loading
            && !f.input_ready()
            && !f.meter.state.capturing()
        {
            ("未找到所选麦克风，请连接设备或重新选择。", pal.warn)
        } else if f.meter.tested && f.page == Page::Record && f.studio.is_none() {
            (
                f.meter.summary(),
                if (0.016..0.99).contains(&f.meter.maximum) {
                    pal.green
                } else {
                    pal.warn
                },
            )
        } else if let Some(hint) = hint {
            (hint, pal.sub)
        } else {
            (help.as_str(), tint)
        };
        self.c.text(
            rect(start, h - 68., (end - start).max(20.), 60.),
            text,
            Font::Status,
            color,
        );
    }
}
