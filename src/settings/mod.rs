mod actions_v2;
mod canvas;
mod catalog;
mod controls;
mod fields;
mod native;
mod session;
mod studio;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_v2;
mod theme;
mod view;

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, HashMap},
    path::PathBuf,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};

use anyhow::Result;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

use crate::{
    audio::{Device, Excerpt, Progress},
    frame::{FRAME, FrameClock},
    input::Shortcut,
    library2::ClipQuery,
    model::AudioFormat,
    storage::Settings,
};
use canvas::{Canvas, Rect};
use catalog::{Filter, Listing};
use fields::{
    DspFlag, EDITORS, FieldId, HotkeySlot, OnboardingState, PALETTE_EDIT, PresetFlag, QueueStatus,
    SliderId, editor_context, editor_slot, field_cue, field_limit, fixed_field, slider_bounds,
    slider_fraction,
};
pub use session::Activity;
use session::Meter;
use studio::{Boundary, Studio};
use theme::{TextRole, ThemePalette};
use view::{Control, DAYS, Hit, Layout, Page, View, day_label};

const APPS: usize = 0;
const FOLDER: usize = 1;
const SEARCH: usize = 2;
const TITLE: usize = 3;
const START: usize = 4;
const END: usize = 5;

pub struct HistoryRow {
    pub id: String,
    pub label: String,
    pub title: String,
    pub favorite: bool,
    pub format: AudioFormat,
    pub path: PathBuf,
    pub pending: bool,
    pub original: bool,
    pub bytes: u64,
    pub duration: Option<Result<Duration, String>>,
    pub tags: Vec<String>,
    pub note: String,
    pub target_app: String,
    pub deleted_at: Option<chrono::DateTime<chrono::Utc>>,
    pub created_utc: chrono::DateTime<chrono::Utc>,
    pub edit_doc: Option<crate::audio::render::EditDoc>,
    pub markers: Vec<crate::config::Marker>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Picker {
    Device,
    Days,
    Folder,
    Recording(String),
    Export(String),
    ImportAudio,
    MigrateStorage,
    CustomSound(crate::config::SoundEvent),
    BatchExportFolder(Vec<String>, AudioFormat, Option<String>),
    ExportConfig,
    ImportConfig,
}

#[derive(Clone, Debug)]
pub struct Selection {
    pub id: String,
    pub format: AudioFormat,
    pub audio: Excerpt,
}

#[derive(Clone, Debug)]
pub struct StudioPlayRequest {
    pub id: String,
    pub excerpt: Excerpt,
    pub loop_range: bool,
    pub speed: f32,
}

#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum Action {
    Save(Settings, bool),
    Binding(bool),
    Editing(bool),
    Refresh,
    Choose(Picker),
    History(bool),
    Inspect(Vec<usize>),
    Waveform(Option<String>),
    Favorite(String, bool),
    Rename(String, String),
    Play(String),
    PlayRange(String, Excerpt),
    Seek(String, f32),
    Stop,
    Reveal(String),
    Drag(String),
    SaveCopy(String, PathBuf),
    Export(Selection, PathBuf),
    CopySelection(Selection),
    Copy(String),
    OpenFolder,
    Test(Option<String>),
    EndTest,
    Record(Option<String>, AudioFormat),
    Finish,
    PauseRecording,
    CancelRecording,
    CancelExport,
    PauseHotkey(bool),
    PlayStudio(StudioPlayRequest),
    SaveEditAsNew(String, crate::audio::render::EditDoc, AudioFormat),
    DeliverSelection(Selection, crate::model::CodexMode),
    DeliverClip(String, crate::model::CodexMode),
    SetEditDoc(String, Option<crate::audio::render::EditDoc>),
    SetMarkers(String, Vec<crate::config::Marker>),
    SetTags(String, Vec<String>),
    SetNote(String, String),
    SplitByMarkers(String, Vec<std::ops::Range<f32>>),
    BatchFavorite(Vec<String>, bool),
    BatchAddTags(Vec<String>, Vec<String>),
    BatchExportTo(Vec<String>, AudioFormat, Option<String>, PathBuf),
    BatchMerge(Vec<String>),
    Trash(String),
    BatchTrash(Vec<String>),
    RestoreBatch(Vec<String>),
    PurgeBatch(Vec<String>),
    EmptyTrash,
    CleanupTrash,
    ImportAudioFiles(Vec<PathBuf>),
    MigrateStorageTo(PathBuf),
    RunDiagnostics,
    SimulateDelivery(String),
    RetryFailedJobs,
    PaletteCommand(crate::palette::PaletteAction),
    ImportConfigBundle(Settings),
}

struct Motion {
    target: Control,
    from: f32,
    start: Instant,
}

#[derive(Default)]
struct Form {
    settings: Settings,
    startup: bool,
    saved: Option<(Settings, bool)>,
    text_dirty: bool,
    history: Vec<HistoryRow>,
    list: Listing,
    library_query: ClipQuery,
    selected_ids: BTreeSet<String>,
    selection_anchor: Option<usize>,
    meta_edit_id: Option<String>,
    meta_modal: Option<String>,
    texts: HashMap<FieldId, String>,
    selected_rule: Option<usize>,
    selected_rule_id: Option<String>,
    selected_preset: Option<usize>,
    selected_preset_id: Option<String>,
    batch_format: AudioFormat,
    batch_preset: Option<String>,
    confirm_arm: Option<(String, Instant)>,
    onboarding: Option<OnboardingState>,
    palette: Option<crate::palette::Palette>,
    diag_report: Option<crate::diag::DiagReport>,
    diag_text: String,
    queue: QueueStatus,
    studio: Option<Studio>,
    review: Option<String>,
    meter: Meter,
    available: bool,
    paused: bool,
    history_loading: bool,
    unavailable: bool,
    preview: Option<(String, Progress)>,
    seeking: Option<f32>,
    devices: Vec<Device>,
    loading: bool,
    page: Page,
    scroll: f32,
    binding: bool,
    binding_target: Option<HotkeySlot>,
    motion: Option<Motion>,
    message: String,
    warning: bool,
}

impl Form {
    fn dirty(&self) -> bool {
        self.text_dirty
            || self.saved.as_ref().is_some_and(|(settings, startup)| {
                *settings != self.settings || *startup != self.startup
            })
    }

    fn preview_index(&self) -> Option<usize> {
        let (id, _) = self.preview.as_ref()?;
        self.list
            .rows
            .iter()
            .position(|&i| self.history[i].id == *id)
    }

    fn progress(&self, index: usize) -> Option<Progress> {
        let (id, progress) = self.preview.as_ref()?;
        (self.row(index)?.id == *id).then_some(*progress)
    }

    fn value(&self, control: Control) -> f32 {
        let end = match control {
            Control::Startup => self.startup as u8 as f32,
            Control::Codex(_) => self.settings.codex_mode() as u8 as f32,
            _ => self.page as u8 as f32,
        };
        if let Some(m) = &self.motion
            && (m.target == control
                || matches!(
                    (m.target, control),
                    (Control::Nav(_), Control::Nav(_)) | (Control::Codex(_), Control::Codex(_))
                ))
        {
            let t = (m.start.elapsed().as_secs_f32() / 0.16).min(1.);
            return end + (m.from - end) * (1. - t).powi(3);
        }
        end
    }

    fn default_device(&self) -> String {
        self.devices.iter().find(|d| d.is_default).map_or_else(
            || "系统未设置默认麦克风".to_string(),
            |d| format!("系统默认 · {}", d.name),
        )
    }

    fn device_label(&self) -> String {
        if self.loading {
            return "正在读取输入设备…".to_string();
        }
        match &self.settings.device_id {
            None => self.default_device(),
            Some(id) => self
                .devices
                .iter()
                .find(|d| &d.id == id)
                .map_or_else(|| "原输入设备未连接".to_string(), |d| d.name.clone()),
        }
    }
}

struct Ui {
    hwnd: HWND,
    frames: FrameClock,
    editors: [HWND; EDITORS],
    font: Cell<HFONT>,
    icon: Cell<HICON>,
    scale: Cell<f32>,
    callback: Box<dyn Fn(Action)>,
    canvas: RefCell<Option<Canvas>>,
    form: RefCell<Form>,
    hits: RefCell<Vec<Hit>>,
    hover: Cell<Option<Control>>,
    pressed: Cell<Option<Control>>,
    focus: Cell<Option<Control>>,
    drag: Cell<f32>,
    file_press: Cell<(f32, f32)>,
    bound_fields: RefCell<[Option<FieldId>; EDITORS]>,
    suppress_change: Cell<bool>,
    active_field: Cell<Option<FieldId>>,
    slider_undo_active: Cell<bool>,
    palette_prev_hwnd: Cell<HWND>,
    palette_prev_focus: Cell<Option<Control>>,
    dwm_dark: Cell<bool>,
}

pub struct SettingsWindow {
    ui: Box<Ui>,
}

impl SettingsWindow {
    pub fn new(callback: impl Fn(Action) + 'static) -> Result<Self> {
        native::create(Box::new(callback))
    }

    pub fn is_visible(&self) -> bool {
        unsafe { IsWindowVisible(self.ui.hwnd) != 0 }
    }

    pub fn on_screen(&self) -> bool {
        self.is_visible() && unsafe { IsIconic(self.ui.hwnd) == 0 }
    }

    pub fn show(&mut self, settings: &Settings, startup: bool) {
        if !self.is_visible() {
            self.ui.populate(settings, startup, Vec::new());
            (self.ui.callback)(Action::Refresh);
        }
        unsafe {
            ShowWindow(
                self.ui.hwnd,
                if IsIconic(self.ui.hwnd) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
            SetForegroundWindow(self.ui.hwnd);
        }
        if !self.ui.form.borrow().settings.onboarded && self.ui.form.borrow().onboarding.is_none() {
            self.ui.start_onboarding();
        }
        self.ui.apply_theme_to_window();
        self.ui.update();
    }

    pub fn hide(&mut self) {
        self.ui.hide();
    }

    pub fn notice(&mut self, text: &str) {
        self.ui.notice(text, true);
    }

    pub fn feedback(&self, text: &str, warning: bool) {
        self.ui.notice(text, warning);
    }

    pub fn choose(&mut self, picker: Picker) -> Result<()> {
        if !self.is_visible() {
            return Ok(());
        }
        match picker {
            Picker::Device => self.ui.popup(Control::Device)?,
            Picker::Days => self.ui.popup(Control::Days)?,
            Picker::Folder => {
                let current = native::text(self.ui.editors[FOLDER]);
                if let Some(path) = native::choose_folder(self.ui.hwnd, &current)? {
                    self.ui
                        .set_native_text_guarded(self.ui.editors[FOLDER], &path);
                    self.ui.form.borrow_mut().settings.folder = PathBuf::from(&path);
                }
            }
            Picker::Recording(id) => self.ui.file_menu(id)?,
            Picker::Export(id) => self.ui.export_dialog(&id)?,
            Picker::ImportAudio => {
                let files = native::open_files(
                    self.ui.hwnd,
                    "导入外部音频",
                    "音频文件 (*.wav;*.m4a;*.mp3;*.ogg)",
                    "*.wav;*.m4a;*.mp3;*.ogg",
                    true,
                )?;
                let (ok, bad) = actions_v2::filter_audio_paths(files);
                if !bad.is_empty() {
                    self.ui.notice(
                        "仅支持 WAV / M4A / MP3 / OGG 音频，已忽略不支持的文件。",
                        true,
                    );
                }
                if !ok.is_empty() {
                    (self.ui.callback)(Action::ImportAudioFiles(ok));
                }
            }
            Picker::MigrateStorage => {
                let current = native::text(self.ui.editors[FOLDER]);
                if let Some(path) = native::choose_folder(self.ui.hwnd, &current)? {
                    let path = PathBuf::from(path);
                    if !path.as_os_str().is_empty() {
                        (self.ui.callback)(Action::MigrateStorageTo(path));
                    }
                }
            }
            Picker::CustomSound(ev) => {
                let files = native::open_files(
                    self.ui.hwnd,
                    &format!("选择「{}」提示音", ev.name()),
                    "WAV 音频 (*.wav)",
                    "*.wav",
                    false,
                )?;
                if let Some(path) = files.into_iter().next() {
                    match crate::sound::validate_custom_file(&path) {
                        Ok(()) => {
                            let mut s = {
                                let mut f = self.ui.form.borrow_mut();
                                f.settings
                                    .sound
                                    .custom_files
                                    .insert(ev.key().to_string(), path.clone());
                                f.settings.sound.clone()
                            };
                            s.enabled = true;
                            s.events.insert(ev.key().to_string(), true);
                            crate::sound::play(&s, ev);
                            self.ui.notice(
                                "自定义提示音已设置并试听，点击「保存设置」写入配置文件。",
                                false,
                            );
                            self.ui.update();
                        }
                        Err(e) => self.ui.notice(&e.to_string(), true),
                    }
                }
            }
            Picker::BatchExportFolder(ids, format, preset_id) => {
                let current = native::text(self.ui.editors[FOLDER]);
                if let Some(path) = native::choose_folder(self.ui.hwnd, &current)? {
                    let folder = PathBuf::from(path);
                    if !folder.as_os_str().is_empty() {
                        (self.ui.callback)(Action::BatchExportTo(ids, format, preset_id, folder));
                    }
                }
            }
            Picker::ExportConfig => {
                let mut settings = self.ui.form.borrow().settings.clone();
                settings.folder = native::text(self.ui.editors[FOLDER]).trim().into();
                settings.allowed_apps = Settings::parse_apps(&native::text(self.ui.editors[APPS]));
                match crate::library2::export_bundle(&settings) {
                    Ok(text) => {
                        if let Some(path) = native::save_json(self.ui.hwnd)? {
                            match std::fs::write(&path, text) {
                                Ok(()) => self.ui.notice("配置已导出到所选 JSON 文件。", false),
                                Err(e) => self.ui.notice(&format!("写入配置文件失败：{e}"), true),
                            }
                        }
                    }
                    Err(e) => self
                        .ui
                        .notice(&format!("当前表单配置无效，无法导出：{e:#}"), true),
                }
            }
            Picker::ImportConfig => {
                let files = native::open_files(
                    self.ui.hwnd,
                    "导入 VoiceDrop 配置",
                    "JSON 配置文件 (*.json)",
                    "*.json",
                    false,
                )?;
                if let Some(path) = files.into_iter().next() {
                    match std::fs::read_to_string(&path) {
                        Ok(text) => match crate::library2::parse_bundle(&text) {
                            Ok(settings) => {
                                (self.ui.callback)(Action::ImportConfigBundle(settings));
                                self.ui.notice("配置文件校验通过，正在合并并应用…", false);
                            }
                            Err(e) => self.ui.notice(&format!("导入配置失败：{e:#}"), true),
                        },
                        Err(e) => self.ui.notice(&format!("无法读取配置文件：{e}"), true),
                    }
                }
            }
        }
        self.ui.update();
        Ok(())
    }

    pub fn show_history(&self) {
        self.ui.close_studio();
        self.ui.clear_input(|_| true);
        self.ui.click(Control::Nav(Page::History));
    }

    pub fn show_new_recording(&self, id: String) {
        if self.showing_record() {
            let previous = {
                let mut f = self.ui.form.borrow_mut();
                f.list = Listing::default();
                f.rebuild();
                (std::mem::take(&mut f.message), f.warning)
            };
            self.ui.set_native_text_guarded(self.ui.editors[SEARCH], "");
            self.show_history();
            self.ui.form.borrow_mut().review = Some(id);
            if previous.1 {
                self.ui.notice(&previous.0, true);
            }
        }
    }

    pub fn viewing_history(&self) -> bool {
        self.is_visible() && self.ui.form.borrow().page == Page::History
    }

    pub fn set_history(&mut self, rows: Vec<HistoryRow>, unavailable: bool) {
        let (reordered, missing) = {
            let mut form = self.ui.form.borrow_mut();
            form.history_loading = false;
            form.unavailable = unavailable;
            let reordered = !form
                .history
                .iter()
                .map(|r| &r.id)
                .eq(rows.iter().map(|r| &r.id));
            if reordered {
                form.seeking = None;
            }
            form.history = rows;
            let ids: std::collections::HashSet<String> =
                form.history.iter().map(|r| r.id.clone()).collect();
            form.selected_ids.retain(|id| ids.contains(id));
            form.rebuild();
            (
                reordered,
                form.studio.is_some() && form.selected().is_none(),
            )
        };
        if missing {
            self.ui.close_studio();
            self.ui.notice("原文件已改变或不可用，请刷新录音库。", true);
        }
        if reordered {
            self.ui.after_listing_change();
        } else {
            self.ui.update();
            self.ui.request_visible();
        }
        let review = self.ui.form.borrow_mut().review.take();
        if let Some(id) = review
            && self.viewing_history()
            && self.ui.form.borrow().studio.is_none()
        {
            self.ui.open_studio(id);
        }
    }

    pub fn set_duration(&self, index: usize, result: Result<Duration>) {
        if let Some(row) = self.ui.form.borrow_mut().history.get_mut(index) {
            row.duration = Some(result.map_err(|e| format!("{e:#}")));
        }
        if self
            .ui
            .form
            .borrow()
            .list
            .rows
            .iter()
            .position(|&i| i == index)
            .is_some_and(|slot| self.ui.layout().visible(slot))
        {
            self.ui.invalidate();
        }
    }

    pub fn set_progress(&self, id: &str, progress: Progress) {
        let mut form = self.ui.form.borrow_mut();
        let mut followed = false;
        if let Some(s) = &mut form.studio
            && s.id == id
            && !progress.duration.is_zero()
            && !matches!(
                self.ui.pressed.get(),
                Some(Control::Wave | Control::Handle(_))
            )
        {
            let before = s.viewport.clone();
            let frac =
                (progress.position.as_secs_f32() / progress.duration.as_secs_f32()).clamp(0., 1.);
            s.update_play_cursor(frac);
            followed = s.viewport != before;
        }
        let position_only = match &mut form.preview {
            Some((active, current)) if active == id => {
                let same_controls = !current.duration.is_zero()
                    && !progress.duration.is_zero()
                    && current.paused == progress.paused;
                *current = progress;
                same_controls
            }
            _ => {
                form.preview = Some((id.to_owned(), progress));
                form.seeking = None;
                false
            }
        };
        if !position_only
            && !progress.duration.is_zero()
            && let Some(row) = form.history.iter_mut().find(|row| row.id == id)
        {
            row.duration = Some(Ok(progress.duration));
        }
        drop(form);
        if followed {
            self.ui.invalidate();
        } else if position_only {
            self.ui.invalidate_progress();
        } else {
            self.ui.invalidate();
        }
    }

    pub fn stop_preview(&self) {
        let mut form = self.ui.form.borrow_mut();
        form.preview = None;
        form.seeking = None;
        if let Some(s) = &mut form.studio {
            s.cursor = s.range.start;
        }
        drop(form);
        self.ui.invalidate();
    }

    pub fn set_devices(&mut self, devices: Vec<Device>) {
        let mut f = self.ui.form.borrow_mut();
        if f.settings.device_id.is_none()
            && f.devices.iter().find(|d| d.is_default).map(|d| &d.id)
                != devices.iter().find(|d| d.is_default).map(|d| &d.id)
        {
            f.meter.tested = false;
        }
        f.devices = devices;
        f.loading = false;
        drop(f);
        self.ui.invalidate();
    }

    pub fn bound(&mut self, key: Option<Shortcut>) {
        if !self.ui.form.borrow().binding {
            return;
        }
        let target = self
            .ui
            .form
            .borrow_mut()
            .binding_target
            .take()
            .unwrap_or(HotkeySlot::Main);
        self.ui.bind(false);
        if let Some(key) = key {
            self.ui.try_assign_hotkey(target, key);
        }
    }

    // ---- v2.0 主代理对接公开接口 ----

    pub fn set_diagnostics(&mut self, report: &crate::diag::DiagReport) {
        if self.ui.is_palette_open() {
            self.ui.close_palette();
        }
        self.ui.close_studio();
        let leaving_history = self.ui.form.borrow().page == Page::History;
        {
            let mut f = self.ui.form.borrow_mut();
            f.diag_report = Some(report.clone());
            f.page = Page::Diagnostics;
            f.scroll = 0.;
        }
        if leaving_history {
            (self.ui.callback)(Action::History(false));
        }
        self.ui.update();
        self.ui.invalidate();
    }

    pub fn set_diag_text(&self, text: &str) {
        self.ui.form.borrow_mut().diag_text = text.to_string();
        self.ui.invalidate();
    }

    pub fn apply_imported_settings(&mut self, settings: &Settings) {
        if self.ui.is_palette_open() {
            self.ui.close_palette();
        }
        self.ui.close_studio();
        let (history, startup, devices, meter, available, paused, loading, page, meta_id) = {
            let mut f = self.ui.form.borrow_mut();
            (
                std::mem::take(&mut f.history),
                f.startup,
                std::mem::take(&mut f.devices),
                std::mem::take(&mut f.meter),
                f.available,
                f.paused,
                f.loading,
                f.page,
                f.meta_edit_id.clone(),
            )
        };
        self.ui.populate(settings, startup, history);
        {
            let mut f = self.ui.form.borrow_mut();
            f.devices = devices;
            f.meter = meter;
            f.available = available;
            f.paused = paused;
            f.loading = loading;
            f.page = page;
            f.meta_edit_id = meta_id;
            f.rebuild();
        }
        self.ui.refresh_editor_hwnd_texts();
        self.ui.apply_theme_to_window();
        self.ui.update();
        self.ui
            .notice("配置已导入并生效（录音保存目录保持不变）。", false);
    }

    /// 命令面板等入口直接修改运行时配置后同步到表单，保留未保存的路径/文本草稿，不打断当前剪辑。
    pub fn sync_palette_settings(&self, settings: &Settings) {
        {
            let mut f = self.ui.form.borrow_mut();
            f.settings.format = settings.format;
            f.settings.device_id = settings.device_id.clone();
            f.settings.audio = settings.audio.clone();
            f.settings.set_codex_mode(settings.codex_mode());
            f.settings.theme = settings.theme;
            f.settings.accent = settings.accent;
            f.settings.overlay.style = settings.overlay.style;
            f.settings.overlay.end_behavior = settings.overlay.end_behavior;
            f.settings.overlay.popover_timeout_secs = settings.overlay.popover_timeout_secs;
            f.rebuild();
        }
        self.ui.apply_theme_to_window();
        self.ui.invalidate();
    }

    pub fn show_onboarding(&self) {
        self.ui.start_onboarding();
        unsafe {
            ShowWindow(self.ui.hwnd, SW_SHOW);
            SetForegroundWindow(self.ui.hwnd);
        }
    }

    pub fn show_diagnostics(&self) {
        self.switch_page_public(Page::Diagnostics);
    }

    pub fn show_record_page(&self) {
        self.ui.close_studio();
        self.switch_page_public(Page::Record);
    }

    pub fn show_delivery_page(&self) {
        self.switch_page_public(Page::Delivery);
    }

    pub fn show_preferences_page(&self) {
        self.switch_page_public(Page::Preferences);
    }

    pub fn open_palette_page(&self, page: crate::palette::PalettePage) {
        use crate::palette::PalettePage::*;
        match page {
            Record => self.show_record_page(),
            Delivery => self.show_delivery_page(),
            History => self.show_history(),
            Diagnostics => self.show_diagnostics(),
            Onboarding => self.show_onboarding(),
        }
    }

    fn switch_page_public(&self, page: Page) {
        self.ui.close_studio();
        if self.is_palette_open() {
            self.ui.close_palette();
        }
        self.ui.clear_input(|_| true);
        self.ui.click(Control::Nav(page));
    }

    pub fn open_studio_clip(&self, id: &str) {
        if self.is_palette_open() {
            self.ui.close_palette();
        }
        if !self.viewing_history() {
            self.ui.click(Control::Nav(Page::History));
        }
        if self.ui.form.borrow().studio.is_some() {
            self.ui.close_studio();
        }
        self.ui.open_studio(id.to_string());
        unsafe {
            if IsIconic(self.ui.hwnd) != 0 {
                ShowWindow(self.ui.hwnd, SW_RESTORE);
            } else {
                ShowWindow(self.ui.hwnd, SW_SHOW);
            }
            SetForegroundWindow(self.ui.hwnd);
        }
    }

    pub fn set_queue_status(
        &self,
        active_count: usize,
        queued_count: usize,
        failed_count: usize,
        detail: &str,
    ) {
        {
            let mut f = self.ui.form.borrow_mut();
            f.queue.active = active_count;
            f.queue.queued = queued_count;
            f.queue.failed = failed_count;
            f.queue.detail = detail.to_string();
        }
        self.ui.invalidate();
    }

    pub fn toggle_palette(&self) {
        self.ui.toggle_palette();
    }

    pub fn close_palette(&self) {
        self.ui.close_palette();
    }

    pub fn is_palette_open(&self) -> bool {
        self.ui.is_palette_open()
    }

    /// 供主循环或测试直接设置命令面板查询词（同步原生输入框）。
    pub fn set_palette_query(&self, query: &str) {
        self.ui.set_palette_query(query);
    }

    /// 按预设 id 将当前 Studio 的 EditDoc 套用导出预设（供外部快捷入口调用）。
    pub fn apply_preset_to_studio(&self, preset_id: &str) {
        self.ui.apply_studio_preset_by_id(preset_id);
    }

    #[doc(hidden)]
    pub fn test_clip_action_center(&self, id: &str, action: &str) -> Option<(f32, f32)> {
        let target = {
            let f = self.ui.form.borrow();
            let di = f
                .list
                .rows
                .iter()
                .position(|&hi| f.history.get(hi).is_some_and(|r| r.id == id))?;
            match action {
                "Trim" => Control::Trim(di),
                "Favorite" => Control::Favorite(di),
                _ => return None,
            }
        };
        self.ui
            .hits
            .borrow()
            .iter()
            .find(|h| h.control == target)
            .map(|h| (h.area.x + h.area.w / 2., h.area.y + h.area.h / 2.))
    }

    #[doc(hidden)]
    pub fn test_control_center(&self, action: &str) -> Option<(f32, f32)> {
        let target = match action {
            "ApplyValue" => Control::ApplyValue,
            "CopySelection" => Control::CopySelection,
            "SetTimeStart" => Control::SetTime(Boundary::Start),
            "SetTimeEnd" => Control::SetTime(Boundary::End),
            _ => return None,
        };
        self.ui
            .hits
            .borrow()
            .iter()
            .find(|h| h.control == target)
            .map(|h| (h.area.x + h.area.w / 2., h.area.y + h.area.h / 2.))
    }

    #[doc(hidden)]
    pub fn test_debug(&self) -> String {
        let f = self.ui.form.borrow();
        let hits = self.ui.hits.borrow();
        format!(
            "vis={} page={:?} studio_layout={} history={} list_rows={} hits={} trims={} ids={:?} msg={} loading={} unavail={}",
            self.is_visible(),
            f.page,
            self.ui.form.borrow().studio.is_some(),
            f.history.len(),
            f.list.rows.len(),
            hits.len(),
            hits.iter()
                .filter(|h| matches!(h.control, Control::Trim(_)))
                .count(),
            f.history.iter().map(|r| r.id.clone()).collect::<Vec<_>>(),
            f.message,
            f.history_loading,
            f.unavailable,
        )
    }

    #[doc(hidden)]
    pub fn test_editor(&self, name: &str) -> isize {
        let idx = match name {
            "title" => TITLE,
            "start" => START,
            "end" => END,
            _ => TITLE,
        };
        self.ui.editors[idx] as isize
    }
}

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        self.ui.frames.stop();
        unsafe {
            KillTimer(self.ui.hwnd, DEVICE_TIMER);
            KillTimer(self.ui.hwnd, BIND_TIMER);
            DestroyWindow(self.ui.hwnd);
            if !self.ui.font.get().is_null() {
                DeleteObject(self.ui.font.get());
            }
        }
    }
}

const BIND_TIMER: usize = 1;
const DEVICE_TIMER: usize = 2;

impl Ui {
    fn populate(&self, settings: &Settings, startup: bool, history: Vec<HistoryRow>) {
        *self.form.borrow_mut() = Form {
            settings: settings.clone(),
            startup,
            saved: Some((settings.clone(), startup)),
            history,
            loading: true,
            ..Form::default()
        };
        {
            let mut f = self.form.borrow_mut();
            actions_v2::load_rule_texts(&mut f);
            actions_v2::load_preset_texts(&mut f);
            if let Some(row) = f.history.iter().find(|r| r.deleted_at.is_none()) {
                let id = row.id.clone();
                actions_v2::load_row_meta_texts(&mut f, &id);
            }
            f.rebuild();
        }
        self.bound_fields.borrow_mut().fill(None);
        self.active_field.set(None);
        self.clear_input(|_| true);
        self.set_native_text_guarded(self.editors[APPS], &settings.allowed_apps.join(", "));
        self.set_native_text_guarded(self.editors[FOLDER], &settings.folder.to_string_lossy());
        self.set_native_text_guarded(self.editors[SEARCH], "");
        self.update();
    }

    fn notice(&self, text: &str, warning: bool) {
        {
            let mut f = self.form.borrow_mut();
            f.message = text.into();
            f.warning = warning;
        }
        self.invalidate();
    }

    fn hide(&self) {
        if self.is_palette_open() {
            self.close_palette();
        }
        self.form.borrow_mut().review = None;
        self.form.borrow_mut().meta_modal = None;
        self.bind(false);
        self.end_test();
        if self.form.borrow().page == Page::History {
            (self.callback)(Action::History(false));
        }
        (self.callback)(Action::Editing(false));
        self.finish_motion();
        unsafe {
            KillTimer(self.hwnd, DEVICE_TIMER);
            ShowWindow(self.hwnd, SW_HIDE);
        }
        self.canvas.borrow_mut().take();
    }

    fn end_test(&self) {
        if self.form.borrow().meter.state == Activity::Testing {
            (self.callback)(Action::EndTest);
        }
    }

    fn finish_motion(&self) {
        self.frames.stop();
        self.form.borrow_mut().motion = None;
    }

    fn bind(&self, enabled: bool) {
        if self.form.borrow().binding == enabled {
            return;
        }
        self.form.borrow_mut().binding = enabled;
        unsafe {
            if enabled {
                self.notice("", false);
                if SetTimer(self.hwnd, BIND_TIMER, 6000, None) == 0 {
                    self.form.borrow_mut().binding = false;
                    self.notice("无法启动按键录入计时器。", true);
                    return;
                }
            } else {
                KillTimer(self.hwnd, BIND_TIMER);
            }
        }
        (self.callback)(Action::Binding(enabled));
        self.invalidate();
    }

    fn save(&self) {
        let f = self.form.borrow();
        if f.loading {
            drop(f);
            self.notice("正在读取输入设备，请稍候。", true);
            return;
        }
        if let Some(id) = &f.settings.device_id
            && !f.devices.iter().any(|device| &device.id == id)
        {
            drop(f);
            self.notice("所选设备未连接，请重新选择。", true);
            return;
        }
        let mut settings = f.settings.clone();
        let startup = f.startup;
        drop(f);
        settings.folder = native::text(self.editors[FOLDER]).trim().into();
        settings.allowed_apps = Settings::parse_apps(&native::text(self.editors[APPS]));
        if let Err(e) = settings.validate() {
            self.notice(&format!("设置未通过校验，请修正后再保存：{e:#}"), true);
            return;
        }
        {
            let mut f = self.form.borrow_mut();
            f.settings.folder = settings.folder.clone();
            f.settings.allowed_apps = settings.allowed_apps.clone();
            f.saved = Some((settings.clone(), startup));
            f.text_dirty = false;
        }
        (self.callback)(Action::Save(settings, startup));
    }

    fn popup(&self, control: Control) -> Result<()> {
        let anchor = self
            .hits
            .borrow()
            .iter()
            .find(|h| h.control == control)
            .map(|h| h.area);
        let Some(anchor) = anchor else {
            return Ok(());
        };
        let (items, selected) = {
            let f = self.form.borrow();
            if control == Control::Device {
                if f.loading {
                    return Ok(());
                }
                let items: Vec<_> = std::iter::once(f.default_device())
                    .chain(f.devices.iter().map(|d| d.name.clone()))
                    .collect();
                let selected = f.settings.device_id.as_ref().map_or(Some(0), |id| {
                    f.devices.iter().position(|d| &d.id == id).map(|i| i + 1)
                });
                (items, selected)
            } else {
                (
                    DAYS.map(day_label).to_vec(),
                    DAYS.iter().position(|n| *n == f.settings.keep_days),
                )
            }
        };
        if let Some(index) = native::menu(self, anchor, &items, selected)? {
            let mut f = self.form.borrow_mut();
            if control == Control::Device {
                f.settings.device_id = index
                    .checked_sub(1)
                    .and_then(|i| f.devices.get(i))
                    .map(|d| d.id.clone());
                f.meter.tested = false;
            } else if let Some(days) = DAYS.get(index) {
                f.settings.keep_days = *days;
            }
        }
        Ok(())
    }

    fn file_menu(&self, id: String) -> Result<()> {
        let (index, path, original, mode, in_trash) = {
            let form = self.form.borrow();
            let Some((index, row)) = form
                .list
                .rows
                .iter()
                .map(|&i| &form.history[i])
                .enumerate()
                .find(|(_, row)| row.id == id)
            else {
                return Ok(());
            };
            (
                index,
                row.path.clone(),
                row.original,
                form.settings.codex_mode(),
                row.deleted_at.is_some(),
            )
        };
        let anchor = self
            .hits
            .borrow()
            .iter()
            .find(|hit| hit.control == Control::More(index))
            .map(|hit| hit.area);
        if let Some(anchor) = anchor {
            let actions = if in_trash {
                vec![
                    "还原这条录音".to_owned(),
                    "彻底删除（不可恢复）".to_owned(),
                    "编辑标签与备注".to_owned(),
                ]
            } else {
                vec![
                    "在文件夹中显示".to_owned(),
                    if original {
                        "另存为 WAV…"
                    } else {
                        "另存一份…"
                    }
                    .to_owned(),
                    "编辑标题".to_owned(),
                    "剪辑与导出…".to_owned(),
                    format!("按默认方式投递（{}）", mode.label()),
                    "移入回收站".to_owned(),
                    "编辑标签与备注".to_owned(),
                ]
            };
            match native::menu(self, anchor, &actions, None)? {
                Some(0) if in_trash => {
                    (self.callback)(Action::RestoreBatch(vec![id]));
                }
                Some(1) if in_trash => {
                    if self.confirm_twice(&format!("purge:{id}"), "彻底删除不可恢复，请再次确认。")
                    {
                        (self.callback)(Action::PurgeBatch(vec![id]));
                    }
                }
                Some(2) if in_trash => self.open_meta_modal(id),
                Some(0) => (self.callback)(Action::Reveal(id)),
                Some(1) => {
                    if let Some(destination) = native::save_as(self.hwnd, &path, false)? {
                        (self.callback)(Action::SaveCopy(id, destination));
                    }
                }
                Some(2) => {
                    self.open_studio(id);
                    self.edit_value(TITLE);
                }
                Some(3) => self.open_studio(id),
                Some(4) => (self.callback)(Action::DeliverClip(id, mode)),
                Some(5) => (self.callback)(Action::Trash(id)),
                Some(6) => self.open_meta_modal(id),
                _ => {}
            }
        }
        Ok(())
    }

    fn clear_input(&self, remove: impl Fn(Control) -> bool) {
        if self.pressed.get().is_some_and(&remove) && unsafe { GetCapture() } == self.hwnd {
            unsafe { ReleaseCapture() };
        }
        for state in [&self.pressed, &self.focus, &self.hover] {
            if state.get().is_some_and(&remove) {
                state.set(None);
            }
        }
        self.hits.borrow_mut().retain(|hit| !remove(hit.control));
    }

    fn click(&self, control: Control) {
        use Control::*;
        if self.is_palette_open() {
            if let PaletteItem(i) = control {
                self.palette_click(i);
            }
            return;
        }
        if self.form.borrow().onboarding.is_some() {
            let allowed = matches!(
                control,
                OnbNext
                    | OnbPrev
                    | OnbSkip
                    | OnbFinish
                    | OnbDevice(_)
                    | OnbDefaultDevice
                    | OnbTest
                    | OnbRecheckConflict
                    | OnbMode(_)
                    | OnbSkipTestNext
                    | Minimize
            );
            if !allowed {
                return;
            }
            if control == Minimize {
                unsafe { ShowWindow(self.hwnd, SW_MINIMIZE) };
                return;
            }
            self.notice("", false);
            self.handle_v2_click(control);
            return;
        }
        if self.form.borrow().meta_modal.is_some() {
            let allowed = matches!(
                control,
                Field(_) | Edit(_) | MetaSaveAll | MetaClose | Minimize
            );
            if !allowed {
                return;
            }
            if control == Minimize {
                unsafe { ShowWindow(self.hwnd, SW_MINIMIZE) };
                return;
            }
            self.handle_v2_click(control);
            return;
        }

        self.form.borrow_mut().review = None;
        let binding = self.form.borrow().binding;
        if control != Bind {
            self.bind(false);
        }
        self.notice("", false);
        if !matches!(
            control,
            Test | StopTest | Minimize | Close | Cancel | StartRecording | OnbTest
        ) {
            self.end_test();
        }
        if self
            .form
            .borrow()
            .studio
            .as_ref()
            .is_some_and(|s| s.editing.is_some())
            && !matches!(
                control,
                ApplyValue | Edit(_) | Back | Nav(_) | Close | Minimize | CancelValue
            )
        {
            self.notice("按 Enter 确认，或按 Esc 取消编辑。", true);
            return;
        }
        let changed = match control {
            Nav(page) => page != self.form.borrow().page,
            Codex(mode) => mode != self.form.borrow().settings.codex_mode(),
            Startup => true,
            _ => false,
        };
        if changed && native::animations_enabled() {
            let from = self.form.borrow().value(control);
            match self.frames.start(self.hwnd) {
                Ok(()) => {
                    self.form.borrow_mut().motion = Some(Motion {
                        target: control,
                        from,
                        start: Instant::now(),
                    })
                }
                Err(e) => self.notice(&format!("无法启动设置动画。{e}"), true),
            }
        }
        match control {
            Nav(page) => {
                self.close_studio();
                if changed {
                    self.clear_input(|control| !matches!(control, Nav(_)));
                }
                if self.form.borrow().page == Page::History && page != Page::History {
                    (self.callback)(Action::History(false));
                }
                let mut f = self.form.borrow_mut();
                f.page = page;
                f.scroll = 0.;
                if page == Page::History {
                    f.history_loading = f.history.is_empty();
                    (self.callback)(Action::History(true));
                }
            }
            Minimize => unsafe {
                ShowWindow(self.hwnd, SW_MINIMIZE);
            },
            Close | Cancel => return self.hide(),
            Save => self.save(),
            TogglePause => (self.callback)(Action::PauseHotkey(!self.form.borrow().paused)),
            StopTest => self.end_test(),
            ReturnToRecorder => return self.click(Nav(Page::Record)),
            HotkeyPolicy => return self.click(Nav(Page::Delivery)),
            Test | StartRecording => {
                let f = self.form.borrow();
                if control == Test && f.meter.state == Activity::Testing {
                    (self.callback)(Action::EndTest);
                } else if control == StartRecording && f.meter.state.capturing() {
                    (self.callback)(Action::Finish);
                } else if f.loading {
                    drop(f);
                    self.notice("正在读取输入设备，请稍候。", true);
                } else if !f.input_ready() {
                    drop(f);
                    self.notice("麦克风不可用，请检查连接后刷新。", true);
                } else if control == Test {
                    (self.callback)(Action::Test(f.settings.device_id.clone()));
                } else {
                    (self.callback)(Action::Record(
                        f.settings.device_id.clone(),
                        f.settings.format,
                    ));
                }
            }
            CancelRecording => (self.callback)(Action::CancelRecording),
            PauseRecording => (self.callback)(Action::PauseRecording),
            CancelExport => (self.callback)(Action::CancelExport),
            ReloadHistory => (self.callback)(Action::History(true)),
            Startup => {
                let mut f = self.form.borrow_mut();
                f.startup = !f.startup;
            }
            Bind => {
                self.form.borrow_mut().binding_target = Some(HotkeySlot::Main);
                self.bind(!binding);
            }
            Mode(m) => self.form.borrow_mut().settings.mode = m,
            Format(format) => self.form.borrow_mut().settings.format = format,
            Codex(mode) => self.form.borrow_mut().settings.set_codex_mode(mode),
            Restricted(yes) => self.form.borrow_mut().settings.restricted = yes,
            Refresh => {
                let mut f = self.form.borrow_mut();
                if !f.loading {
                    f.loading = true;
                    (self.callback)(Action::Refresh);
                }
            }
            Device => (self.callback)(Action::Choose(Picker::Device)),
            Days => (self.callback)(Action::Choose(Picker::Days)),
            Browse => (self.callback)(Action::Choose(Picker::Folder)),
            Edit(index) => self.focus_editor(index),
            OpenFolder => (self.callback)(Action::OpenFolder),
            Play(i) | Copy(i) | More(i) | Favorite(i) | Trim(i) | Details(i) => {
                self.catalog_action(control, i)
            }
            Show(filter) => self.refilter(filter, native::text(self.editors[SEARCH])),
            ClearSearch => self.clear_search(),
            Back => self.close_studio(),
            Rename => self.edit_value(TITLE),
            SetTime(which) => self.edit_value(if which == Boundary::Start { START } else { END }),
            ApplyValue => self.apply_value(),
            CancelValue => self.cancel_rename(),
            PlayRange => self.studio_play(),
            ResetRange | Undo | Redo | TrimSilence | ZoomIn | ZoomOut | FitWave | Boost => {
                self.studio_command(control)
            }
            ExportFormat(format) => {
                if let Some(s) = &mut self.form.borrow_mut().studio {
                    s.format = format;
                }
            }
            StarSelection => {
                if let Some(row) = self.form.borrow().selected() {
                    (self.callback)(Action::Favorite(row.id.clone(), !row.favorite));
                }
            }
            CopySelection | Export => {
                if let Some(s) = self.form.borrow().studio.as_ref().filter(|s| s.ready()) {
                    (self.callback)(if control == Export {
                        Action::Choose(Picker::Export(s.id.clone()))
                    } else {
                        Action::CopySelection(s.selection())
                    });
                }
            }
            Scroll | Seek(_) | Handle(_) | Wave | Pan | MeterArea | Slider(_) => {}
            Field(field) => self.focus_field(field),
            _ => self.handle_v2_click(control),
        }
        self.update();
    }

    fn invalidate(&self) {
        unsafe {
            InvalidateRect(self.hwnd, null(), 0);
        }
    }

    fn layout(&self) -> Layout {
        let mut r = RECT::default();
        unsafe {
            GetClientRect(self.hwnd, &mut r);
        }
        let scale = self.scale.get();
        Layout::new(
            r.right as f32 / scale,
            r.bottom as f32 / scale,
            &self.form.borrow(),
        )
    }

    fn update(&self) {
        let layout = self.layout();
        self.form.borrow_mut().scroll = layout.offset;
        self.apply_theme_to_window();
        self.position_editors(layout);
        self.invalidate();
    }

    fn hit(&self, x: f32, y: f32) -> Option<Control> {
        self.hits
            .borrow()
            .iter()
            .find(|h| h.area.contains(x, y))
            .map(|h| h.control)
    }

    fn scroll(&self, offset: f32) {
        if self.modal_blocks_base() {
            return;
        }
        self.form.borrow_mut().scroll = offset;
        self.hover.set(None);
        if self.focus.get().is_some_and(Control::is_row) {
            self.focus.set(None);
        }
        self.update();
        self.request_visible();
    }

    fn seek(&self, index: usize, x: f32, commit: bool) {
        let bounds = self
            .hits
            .borrow()
            .iter()
            .find(|hit| hit.control == Control::Seek(index))
            .map(|hit| hit.area);
        let Some(bounds) = bounds else { return };
        let mut form = self.form.borrow_mut();
        if form.progress(index).is_none() {
            return;
        }
        let fraction = ((x - bounds.x) / bounds.w).clamp(0., 1.);
        if commit {
            form.seeking = None;
            if let Some(row) = form.row(index) {
                (self.callback)(Action::Seek(row.id.clone(), fraction));
            }
        } else {
            form.seeking = Some(fraction);
        }
        drop(form);
        self.invalidate_progress();
    }

    fn key(&self, vk: u16) {
        if vk == VK_K && unsafe { GetKeyState(VK_CONTROL as i32) } < 0 {
            self.toggle_palette();
            return;
        }
        if self.is_palette_open() {
            self.palette_key(vk);
            return;
        }
        if self.form.borrow().onboarding.is_some() {
            self.onboarding_key(vk);
            return;
        }
        if self.form.borrow().meta_modal.is_some()
            && vk == VK_ESCAPE
            && self.active_field.get().is_none()
        {
            self.close_meta_modal();
            return;
        }
        if self.form.borrow().binding {
            if vk == VK_ESCAPE {
                self.bind(false);
            }
            return;
        }
        let pool_field = self.active_field.get().or_else(|| {
            if let Some(Control::Edit(slot)) = self.focus.get()
                && slot >= 6
            {
                return self.layout().editor_fields.get(slot).copied().flatten();
            }
            None
        });
        if let Some(field) = pool_field
            && !matches!(
                field,
                FieldId::Apps
                    | FieldId::Folder
                    | FieldId::Search
                    | FieldId::Title
                    | FieldId::Start
                    | FieldId::End
            )
        {
            match vk {
                VK_RETURN => {
                    self.commit_field(field);
                    return;
                }
                VK_ESCAPE => {
                    self.edit_escape(field);
                    return;
                }
                _ => {}
            }
        }
        if self.studio_key(vk) {
            return;
        }
        let page = self.form.borrow().page;
        if page == Page::History && self.form.borrow().studio.is_none() {
            if self.list_key(vk) {
                return;
            }
            if vk == VK_F && unsafe { GetKeyState(VK_CONTROL as i32) } < 0 {
                self.focus_editor(SEARCH);
                unsafe {
                    SendMessageW(
                        self.editors[SEARCH],
                        windows_sys::Win32::UI::Controls::EM_SETSEL,
                        0,
                        -1,
                    )
                };
                return;
            }
            if vk == VK_ESCAPE
                && self.form.borrow().preview.is_none()
                && !self.form.borrow().list.query.is_empty()
            {
                self.clear_search();
                return;
            }
            if vk == VK_F2
                && let Some(i) = self.focus.get().and_then(Control::row_index)
            {
                self.catalog_action(Control::Trim(i), i);
                self.edit_value(TITLE);
                return;
            }
        }
        let layout = self.layout();
        match vk {
            VK_ESCAPE if self.form.borrow().meter.state == Activity::Testing => self.end_test(),
            VK_ESCAPE if self.form.borrow().meter.state.capturing() => {
                (self.callback)(Action::CancelRecording)
            }
            VK_ESCAPE if self.form.borrow().preview.is_some() => (self.callback)(Action::Stop),
            VK_ESCAPE => self.hide(),
            VK_TAB => {
                let mut order: Vec<Control> = Vec::new();
                for h in self.hits.borrow().iter() {
                    let id = h.control;
                    if matches!(
                        id,
                        Control::Scroll
                            | Control::Minimize
                            | Control::Seek(_)
                            | Control::Wave
                            | Control::Details(_)
                    ) {
                        continue;
                    }
                    if !order.contains(&id) {
                        order.push(id);
                    }
                }
                if order.is_empty() {
                    return;
                }
                let back = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
                let next = match order.iter().position(|&c| self.focus.get() == Some(c)) {
                    Some(i) if back => (i + order.len() - 1) % order.len(),
                    Some(i) => (i + 1) % order.len(),
                    None if back => order.len() - 1,
                    None => 0,
                };
                let id = order[next];
                if let Control::Edit(index) = id {
                    self.focus_editor(index);
                } else if let Control::Field(field) = id {
                    self.focus_field(field);
                } else {
                    unsafe {
                        SetFocus(self.hwnd);
                    }
                    self.focus.set(Some(id));
                    self.invalidate();
                }
            }
            VK_SPACE | VK_RETURN => {
                let focused = self
                    .focus
                    .get()
                    .filter(|id| self.hits.borrow().iter().any(|hit| hit.control == *id));
                if let Some(Control::Play(i)) = self.focus.get() {
                    self.catalog_action(Control::Play(i), i);
                } else if let Some(Control::Slider(id)) = self.focus.get() {
                    if vk == VK_SPACE {
                        self.invalidate();
                    } else {
                        self.click(Control::Slider(id));
                    }
                } else if let Some(id) = focused {
                    self.click(id);
                } else if vk == VK_SPACE
                    && let Some((id, _)) = &self.form.borrow().preview
                {
                    (self.callback)(Action::Play(id.clone()));
                }
            }
            VK_LEFT | VK_RIGHT => {
                if let Some(Control::Slider(id)) = self.focus.get() {
                    let cur = slider_value(&self.form.borrow(), id);
                    let (min, max, step) = slider_bounds(id);
                    let delta = if vk == VK_LEFT { -step } else { step };
                    let next = (cur + delta).clamp(min, max);
                    self.apply_slider(id, slider_fraction(id, next), false);
                } else if let Some((id, p)) = &self.form.borrow().preview
                    && !p.duration.is_zero()
                {
                    let offset = if vk == VK_LEFT { -5. } else { 5. };
                    let target = (p.position.as_secs_f32() + offset) / p.duration.as_secs_f32();
                    (self.callback)(Action::Seek(id.clone(), target.clamp(0., 1.)));
                }
            }
            VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT | VK_HOME | VK_END => {
                self.scroll(match vk {
                    VK_UP => layout.offset - 38.,
                    VK_DOWN => layout.offset + 38.,
                    VK_PRIOR => layout.offset - layout.page.h,
                    VK_NEXT => layout.offset + layout.page.h,
                    VK_HOME => 0.,
                    _ => layout.limit,
                });
            }
            _ => {}
        }
    }
}

fn slider_value(f: &Form, id: SliderId) -> f32 {
    match id {
        SliderId::MicGain => f.settings.audio.mic_gain,
        SliderId::SystemGain => f.settings.audio.system_gain,
        SliderId::GateDb => f.settings.audio.gate_threshold_db,
        SliderId::DocGain => f.studio.as_ref().map_or(0., |s| s.doc.gain_db),
        SliderId::SoundVolume => f.settings.sound.volume,
    }
}
