use std::ops::Range;

use super::*;
use crate::config::{AppProfile, ExportPreset, builtin_presets, clean_tags};
use crate::library2::{DateFilter, DurationFilter, SortBy};

pub(super) fn filter_audio_paths(paths: Vec<PathBuf>) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut ok = Vec::new();
    let mut bad = Vec::new();
    for p in paths {
        let valid = p.extension().and_then(|s| s.to_str()).is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "wav" | "m4a" | "mp3" | "ogg"
            )
        });
        if valid { ok.push(p) } else { bad.push(p) }
    }
    (ok, bad)
}

pub(super) fn parse_tags_input(text: &str) -> Result<Vec<String>> {
    let parts: Vec<&str> = text
        .split([',', '，', '、', ';', '；', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    clean_tags(parts)
}

pub(super) fn field_default_text(f: &Form, field: FieldId) -> String {
    use FieldId::*;
    if let Some(v) = f.texts.get(&field) {
        return v.clone();
    }
    match field {
        Apps => f.settings.allowed_apps.join(", "),
        Folder => f.settings.folder.to_string_lossy().into_owned(),
        Search => f.list.query.clone(),
        GateDb => format!("{:.0}", f.settings.audio.gate_threshold_db),
        MaxSecs => f.settings.audio.max_duration_secs.to_string(),
        SegmentSecs => f.settings.audio.auto_segment_secs.to_string(),
        SilenceWarnSecs => f.settings.audio.silence_warn_secs.to_string(),
        RuleName | RulePattern | RuleMaxSecs | RuleMaxMb => {
            let idx = selected_rule_index(f);
            match (field, idx.and_then(|i| f.settings.profiles.get(i))) {
                (RuleName, Some(p)) => p.name.clone(),
                (RulePattern, Some(p)) => p.pattern.clone(),
                (RuleMaxSecs, Some(p)) => p.max_seconds.to_string(),
                (RuleMaxMb, Some(p)) => format!("{:.2}", p.max_bytes as f64 / 1_048_576.)
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_string(),
                _ => String::new(),
            }
        }
        NamingTemplate => f.settings.library_prefs.naming_template.clone(),
        SimTarget => String::new(),
        GainDb => f
            .studio
            .as_ref()
            .map_or("0.0".into(), |s| format!("{:.1}", s.doc.gain_db)),
        Speed => f
            .studio
            .as_ref()
            .map_or("1.00".into(), |s| format!("{:.2}", s.doc.speed)),
        SilenceDb => "-45".into(),
        SilenceMinMs => "800".into(),
        SilenceTargetMs => "250".into(),
        BatchTags | RowTags | RowNote | MarkerName | PaletteQuery => String::new(),
        PresetName | PresetDb | PresetMinMs | PresetTargetMs | PresetSpeed => selected_preset(f)
            .map(|p| match field {
                PresetName => p.name.clone(),
                PresetDb => format!("{:.0}", p.silence_threshold_db),
                PresetMinMs => p.silence_min_ms.to_string(),
                PresetTargetMs => p.silence_target_ms.to_string(),
                PresetSpeed => format!("{:.2}", p.speed),
                _ => String::new(),
            })
            .unwrap_or_default(),
        Title | Start | End => String::new(),
    }
}

pub(super) fn selected_rule_index(f: &Form) -> Option<usize> {
    if f.settings.profiles.is_empty() {
        return None;
    }
    if let Some(id) = &f.selected_rule_id
        && let Some(i) = f.settings.profiles.iter().position(|p| &p.id == id)
    {
        return Some(i);
    }
    f.selected_rule
        .filter(|&i| i < f.settings.profiles.len())
        .or(Some(0))
}

pub(super) fn selected_preset(f: &Form) -> Option<&ExportPreset> {
    let list = &f.settings.export_presets;
    if list.is_empty() {
        return None;
    }
    if let Some(id) = &f.selected_preset_id
        && let Some(p) = list.iter().find(|p| &p.id == id)
    {
        return Some(p);
    }
    list.first()
}

fn selected_preset_index(f: &Form) -> Option<usize> {
    let p = selected_preset(f)?;
    f.settings.export_presets.iter().position(|x| x.id == p.id)
}

pub(super) fn load_rule_texts(f: &mut Form) {
    let Some(i) = selected_rule_index(f) else {
        return;
    };
    let p = &f.settings.profiles[i];
    f.selected_rule_id = Some(p.id.clone());
    f.selected_rule = Some(i);
    f.texts.insert(FieldId::RuleName, p.name.clone());
    f.texts.insert(FieldId::RulePattern, p.pattern.clone());
    f.texts
        .insert(FieldId::RuleMaxSecs, p.max_seconds.to_string());
    f.texts.insert(
        FieldId::RuleMaxMb,
        format!("{:.2}", p.max_bytes as f64 / 1_048_576.)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string(),
    );
}

pub(super) fn load_preset_texts(f: &mut Form) {
    let Some(i) = selected_preset_index(f) else {
        f.selected_preset_id = None;
        return;
    };
    let p = &f.settings.export_presets[i];
    f.selected_preset_id = Some(p.id.clone());
    f.selected_preset = Some(i);
    f.texts.insert(FieldId::PresetName, p.name.clone());
    f.texts
        .insert(FieldId::PresetDb, format!("{:.0}", p.silence_threshold_db));
    f.texts
        .insert(FieldId::PresetMinMs, p.silence_min_ms.to_string());
    f.texts
        .insert(FieldId::PresetTargetMs, p.silence_target_ms.to_string());
    f.texts
        .insert(FieldId::PresetSpeed, format!("{:.2}", p.speed));
}

pub(super) fn load_row_meta_texts(f: &mut Form, id: &str) {
    if let Some(row) = f.history.iter().find(|r| r.id == id) {
        f.meta_edit_id = Some(id.to_string());
        f.texts.insert(FieldId::RowTags, row.tags.join(", "));
        f.texts.insert(FieldId::RowNote, row.note.clone());
    }
}

impl Ui {
    pub(super) fn set_native_text_guarded(&self, hwnd: HWND, text: &str) {
        self.suppress_change.set(true);
        native::set_text(hwnd, text);
        self.suppress_change.set(false);
    }

    pub fn is_palette_open(&self) -> bool {
        self.form.borrow().palette.is_some()
    }

    pub(super) fn modal_blocks_base(&self) -> bool {
        let f = self.form.borrow();
        f.palette.is_some() || f.onboarding.is_some()
    }

    pub fn handle_editor_change(&self, slot: usize) {
        if self.suppress_change.get() {
            return;
        }
        let Some(&hwnd) = self.editors.get(slot) else {
            return;
        };
        let field = self
            .layout()
            .editor_fields
            .get(slot)
            .copied()
            .flatten()
            .or_else(|| self.bound_fields.borrow()[slot])
            .or_else(|| fixed_field(slot));
        let text = native::text(hwnd);
        match field {
            Some(FieldId::Search) => {
                let filter = self.form.borrow().list.filter;
                self.refilter(filter, text);
            }
            Some(FieldId::Apps) | Some(FieldId::Folder) => {
                let apps = Settings::parse_apps(&native::text(self.editors[APPS]));
                let folder = native::text(self.editors[FOLDER]);
                let mut f = self.form.borrow_mut();
                f.text_dirty = apps != f.settings.allowed_apps
                    || folder.trim() != f.settings.folder.to_string_lossy();
                drop(f);
                self.invalidate();
            }
            Some(FieldId::PaletteQuery) => {
                let mut f = self.form.borrow_mut();
                if let Some(p) = &mut f.palette {
                    p.set_query(&text);
                    f.texts.insert(FieldId::PaletteQuery, text);
                    drop(f);
                    self.invalidate();
                }
            }
            Some(field) => {
                self.form.borrow_mut().texts.insert(field, text);
            }
            None => {}
        }
    }

    pub fn handle_editor_focus(&self, slot: usize, focused: bool) {
        if focused {
            let field = self.layout().editor_fields.get(slot).copied().flatten();
            self.active_field.set(field);
            self.focus.set(Some(Control::Edit(slot)));
            self.bind(false);
        } else {
            if self.active_field.get().is_some()
                && self
                    .bound_fields
                    .borrow()
                    .get(slot)
                    .and_then(|f| *f)
                    .is_some_and(|field| {
                        !matches!(
                            field,
                            FieldId::Apps
                                | FieldId::Folder
                                | FieldId::Search
                                | FieldId::Title
                                | FieldId::Start
                                | FieldId::End
                                | FieldId::PaletteQuery
                        )
                    })
                && self.active_field.get() == self.bound_fields.borrow()[slot]
            {
                let field = self.active_field.get().unwrap();
                let text = native::text(self.editors[slot]);
                self.form.borrow_mut().texts.insert(field, text);
            }
            if self.active_field.get().is_some_and(|f| {
                self.layout().editor_fields.get(slot).copied().flatten() == Some(f)
            }) {
                self.active_field.set(None);
            }
            if self.focus.get() == Some(Control::Edit(slot)) {
                self.focus.set(None);
            }
        }
        self.invalidate();
    }

    pub fn refresh_editor_hwnd_texts(&self) {
        let f = self.form.borrow();
        for slot in 0..EDITORS {
            let Some(hwnd) = self.editors.get(slot).copied() else {
                continue;
            };
            let field = self.layout().editor_fields.get(slot).copied().flatten();
            let Some(field) = field else { continue };
            let value = field_default_text(&f, field);
            let is_free_pool = slot >= 6 && slot != PALETTE_EDIT;
            unsafe {
                if is_free_pool || GetFocus() != hwnd {
                    let current = native::text(hwnd);
                    if current != value {
                        self.suppress_change.set(true);
                        native::set_text(hwnd, &value);
                        self.suppress_change.set(false);
                    }
                }
            }
        }
    }

    pub fn focus_field(&self, field: FieldId) {
        let slot = {
            let lay = self.layout();
            lay.editor_fields
                .iter()
                .position(|&f| f == Some(field))
                .unwrap_or_else(|| editor_slot(field, editor_context(&self.form.borrow())))
        };
        if slot < self.editors.len() {
            self.focus_editor(slot);
            self.active_field.set(Some(field));
        }
    }

    pub fn commit_field(&self, field: FieldId) -> bool {
        use FieldId::*;
        if let Some(slot) = self
            .layout()
            .editor_fields
            .iter()
            .position(|&f| f == Some(field))
            && let Some(field_id) = self.layout().editor_fields[slot]
        {
            let text = native::text(self.editors[slot]);
            self.form.borrow_mut().texts.insert(field_id, text);
        }
        match field {
            Apps | Folder | Search | Title | Start | End => true,
            RuleName | RulePattern | RuleMaxSecs | RuleMaxMb => self.apply_rule(false),
            GateDb | MaxSecs | SegmentSecs | SilenceWarnSecs => self.commit_audio_numbers(),
            NamingTemplate => {
                let value = field_default_text(&self.form.borrow(), NamingTemplate);
                let mut next = self.form.borrow().settings.clone();
                next.library_prefs.naming_template = value.trim().to_string();
                match next.library_prefs.validate() {
                    Ok(()) => {
                        self.form
                            .borrow_mut()
                            .settings
                            .library_prefs
                            .naming_template = next.library_prefs.naming_template;
                        self.notice("命名模板已应用，点击「保存设置」持久化。", false);
                        true
                    }
                    Err(e) => {
                        self.notice(&e.to_string(), true);
                        false
                    }
                }
            }
            BatchTags => self.apply_batch_tags(),
            RowTags => self.save_row_tags(),
            RowNote => self.save_row_note(),
            GainDb | Speed | SilenceDb | SilenceMinMs | SilenceTargetMs => {
                self.apply_studio_numbers()
            }
            MarkerName => {
                let text = field_default_text(&self.form.borrow(), MarkerName);
                self.commit_marker_name(&text)
            }
            PresetName | PresetDb | PresetMinMs | PresetTargetMs | PresetSpeed => {
                self.apply_preset_fields(false)
            }
            SimTarget => {
                self.simulate_delivery();
                true
            }
            PaletteQuery => {
                self.execute_palette_selected();
                true
            }
        }
    }

    pub fn edit_escape(&self, field: FieldId) {
        // 丢弃未提交草稿并回读模型中的原值，再把焦点还给主窗口。
        let mut f = self.form.borrow_mut();
        f.texts.remove(&field);
        drop(f);
        unsafe { SetFocus(self.hwnd) };
        self.refresh_editor_hwnd_texts();
        self.invalidate();
    }

    pub fn set_slider_from_x(&self, id: SliderId, x: f32) {
        let Some(r) = self
            .hits
            .borrow()
            .iter()
            .find(|h| h.control == Control::Slider(id))
            .map(|h| h.area)
        else {
            return;
        };
        let frac = ((x - r.x) / r.w.max(1.)).clamp(0., 1.);
        self.apply_slider(id, frac, true);
    }

    pub fn apply_slider(&self, id: SliderId, frac: f32, from_drag: bool) {
        let (min, max, step) = slider_bounds(id);
        let raw = min + frac.clamp(0., 1.) * (max - min);
        let value = ((raw / step).round() * step * 100.).round() / 100.;
        let mut f = self.form.borrow_mut();
        match id {
            SliderId::MicGain => f.settings.audio.mic_gain = value,
            SliderId::SystemGain => f.settings.audio.system_gain = value,
            SliderId::GateDb => {
                f.settings.audio.gate_threshold_db = value;
                if self.active_field.get() != Some(FieldId::GateDb) {
                    f.texts.insert(FieldId::GateDb, format!("{value:.0}"));
                }
            }
            SliderId::SoundVolume => {
                f.settings.sound.volume = (value * 100.).round() / 100.;
            }
            SliderId::DocGain => {
                if let Some(s) = &mut f.studio {
                    if !from_drag {
                        s.set_gain_db(value);
                    } else if !self.slider_undo_active.get() {
                        s.set_gain_db(value);
                        self.slider_undo_active.set(true);
                    } else {
                        s.doc.gain_db = value.clamp(-12., 18.);
                    }
                    let txt = format!("{:.1}", s.doc.gain_db);
                    if self.active_field.get() != Some(FieldId::GainDb) {
                        f.texts.insert(FieldId::GainDb, txt);
                    }
                }
            }
        }
        drop(f);
        self.refresh_editor_hwnd_texts();
        self.invalidate();
    }

    pub fn end_slider_drag(&self) {
        self.slider_undo_active.set(false);
    }

    pub fn commit_audio_numbers(&self) -> bool {
        let f = self.form.borrow();
        let parse_u32 = |field: FieldId, current: u32| -> std::result::Result<u32, String> {
            let text = field_default_text(&f, field);
            text.trim()
                .parse::<u32>()
                .map_err(|_| format!("「{text}」不是有效的整数秒数。"))
                .map(|v| if text.trim().is_empty() { current } else { v })
        };
        let gate_text = field_default_text(&f, FieldId::GateDb);
        let gate = gate_text
            .trim()
            .parse::<f32>()
            .map_err(|_| format!("门限阈值「{gate_text}」无效。"));
        let mut audio = f.settings.audio.clone();
        let (Ok(max_s), Ok(seg_s), Ok(warn_s), Ok(gate)) = (
            parse_u32(FieldId::MaxSecs, audio.max_duration_secs),
            parse_u32(FieldId::SegmentSecs, audio.auto_segment_secs),
            parse_u32(FieldId::SilenceWarnSecs, audio.silence_warn_secs),
            gate,
        ) else {
            drop(f);
            self.notice("时长、分段或门限输入格式不正确，请输入数字。", true);
            return false;
        };
        audio.max_duration_secs = max_s;
        audio.auto_segment_secs = seg_s;
        audio.silence_warn_secs = warn_s;
        audio.gate_threshold_db = gate;
        if let Err(e) = audio.validate() {
            drop(f);
            self.notice(&e.to_string(), true);
            return false;
        }
        drop(f);
        let mut form = self.form.borrow_mut();
        form.settings.audio = audio;
        form.texts.insert(FieldId::GateDb, format!("{gate:.0}"));
        form.texts.insert(FieldId::MaxSecs, max_s.to_string());
        form.texts.insert(FieldId::SegmentSecs, seg_s.to_string());
        form.texts
            .insert(FieldId::SilenceWarnSecs, warn_s.to_string());
        drop(form);
        self.refresh_editor_hwnd_texts();
        self.notice("音频与时长参数已应用，点击「保存设置」持久化。", false);
        true
    }

    pub fn try_assign_hotkey(&self, slot: HotkeySlot, key: Shortcut) -> bool {
        let mut settings = self.form.borrow().settings.clone();
        slot.set(&mut settings.hotkeys, &mut settings.hotkey, Some(key));
        if let Err(e) = settings.hotkeys.validate(&settings.hotkey) {
            self.notice(&format!("快捷键冲突或无效：{e:#}"), true);
            self.invalidate();
            return false;
        }
        let mut f = self.form.borrow_mut();
        {
            let settings: &mut Settings = &mut f.settings;
            slot.set(&mut settings.hotkeys, &mut settings.hotkey, Some(key));
        }
        drop(f);
        self.notice(
            &format!(
                "{} 已设为 {}，点击「保存设置」生效。",
                slot.name(),
                key.display_name()
            ),
            false,
        );
        self.update();
        true
    }

    pub fn clear_hotkey(&self, slot: HotkeySlot) {
        if slot == HotkeySlot::Main {
            self.notice("主录音热键不能清空，请点击后改绑其他按键。", true);
            return;
        }
        let mut f = self.form.borrow_mut();
        {
            let settings: &mut Settings = &mut f.settings;
            slot.set(&mut settings.hotkeys, &mut settings.hotkey, None);
        }
        drop(f);
        self.notice(
            &format!("已清除「{}」快捷键，保存后生效。", slot.name()),
            false,
        );
        self.update();
    }

    pub fn save_settings_now(&self) {
        let mut settings = self.form.borrow().settings.clone();
        settings.folder = native::text(self.editors[FOLDER]).trim().into();
        settings.allowed_apps = Settings::parse_apps(&native::text(self.editors[APPS]));
        match settings.validate() {
            Ok(()) => {
                let mut f = self.form.borrow_mut();
                f.settings.folder = settings.folder.clone();
                f.settings.allowed_apps = settings.allowed_apps.clone();
                f.saved = Some((settings.clone(), f.startup));
                drop(f);
                (self.callback)(Action::Save(settings, false));
                self.notice("设置已保存并立即生效。", false);
            }
            Err(e) => self.notice(&e.to_string(), true),
        }
    }

    // ---- 投递规则 ----

    pub fn select_rule(&self, index: usize) {
        {
            let mut f = self.form.borrow_mut();
            if let Some(p) = f.settings.profiles.get(index) {
                f.selected_rule_id = Some(p.id.clone());
                f.selected_rule = Some(index);
                load_rule_texts(&mut f);
            } else {
                return;
            }
        }
        self.refresh_editor_hwnd_texts();
        self.update();
    }

    pub fn new_rule(&self) {
        let id = format!("rule-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let mut profile = AppProfile {
            id: id.clone(),
            name: format!(
                "自定义应用规则 {}",
                self.form.borrow().settings.profiles.len() + 1
            ),
            pattern: "app.exe".into(),
            ..AppProfile::default()
        };
        profile.builtin = false;
        let mut f = self.form.borrow_mut();
        f.settings.profiles.push(profile);
        f.selected_rule_id = Some(id);
        load_rule_texts(&mut f);
        drop(f);
        self.refresh_editor_hwnd_texts();
        self.update();
        self.notice(
            "已新增规则草稿，编辑匹配内容与投递方式后点击「应用规则」。",
            false,
        );
    }

    pub fn add_builtin_rule_at(&self, builtin_idx: usize) {
        let builtins = crate::delivery::profiles::builtin_profiles();
        let Some(b) = builtins.get(builtin_idx).cloned() else {
            return;
        };
        let mut f = self.form.borrow_mut();
        let mut id = b.id.clone();
        let mut n = 2;
        while f.settings.profiles.iter().any(|p| p.id == id) {
            id = format!("{}-{n}", b.id);
            n += 1;
        }
        let mut p = b;
        p.id = id.clone();
        p.builtin = false;
        f.settings.profiles.push(p);
        f.selected_rule_id = Some(id);
        load_rule_texts(&mut f);
        drop(f);
        self.refresh_editor_hwnd_texts();
        self.update();
        self.notice(
            "已添加内置规则模板，点击「应用规则并保存」或底部「保存设置」生效。",
            false,
        );
    }

    pub fn apply_rule(&self, save_now: bool) -> bool {
        let mut form = self.form.borrow_mut();
        let Some(idx) = selected_rule_index(&form) else {
            drop(form);
            self.notice("请先选择一条投递规则。", true);
            return false;
        };
        let mut candidate = form.settings.profiles[idx].clone();
        candidate.name = field_default_text(&form, FieldId::RuleName)
            .trim()
            .to_string();
        candidate.pattern = field_default_text(&form, FieldId::RulePattern)
            .trim()
            .to_string();
        let secs_text = field_default_text(&form, FieldId::RuleMaxSecs);
        let mb_text = field_default_text(&form, FieldId::RuleMaxMb);
        let secs = secs_text.trim().parse::<u32>();
        let mb = mb_text.trim().parse::<f64>();
        let (Ok(secs), Ok(mb)) = (secs, mb) else {
            drop(form);
            self.notice("规则时长或体积上限必须是数字（0 表示不限）。", true);
            return false;
        };
        if !mb.is_finite() || mb < 0. {
            drop(form);
            self.notice("规则体积上限不能为负数。", true);
            return false;
        }
        candidate.max_seconds = secs;
        candidate.max_bytes = (mb * 1_048_576.).round() as u64;
        if let Err(e) = candidate.validate() {
            drop(form);
            self.notice(&e.to_string(), true);
            return false;
        }
        let mut next_settings = form.settings.clone();
        next_settings.profiles[idx] = candidate.clone();
        if let Err(e) = next_settings.validate() {
            drop(form);
            self.notice(&format!("规则校验未通过：{e:#}"), true);
            return false;
        }
        form.settings.profiles[idx] = candidate;
        load_rule_texts(&mut form);
        form.saved = if save_now {
            Some((next_settings.clone(), form.startup))
        } else {
            form.saved.clone()
        };
        drop(form);
        self.refresh_editor_hwnd_texts();
        if save_now {
            (self.callback)(Action::Save(next_settings, false));
            self.notice("投递规则已保存并生效。", false);
        } else {
            self.notice(
                "规则已应用到列表，点击底部「保存设置」写入配置文件。",
                false,
            );
        }
        self.update();
        true
    }

    pub fn delete_selected_rule(&self) {
        let mut f = self.form.borrow_mut();
        let Some(idx) = selected_rule_index(&f) else {
            drop(f);
            self.notice("请先选择要删除的投递规则。", true);
            return;
        };
        f.settings.profiles.remove(idx);
        f.selected_rule_id = None;
        let next = idx.min(f.settings.profiles.len().saturating_sub(1));
        if !f.settings.profiles.is_empty() {
            f.selected_rule_id = Some(f.settings.profiles[next].id.clone());
        }
        load_rule_texts(&mut f);
        drop(f);
        self.refresh_editor_hwnd_texts();
        self.update();
        self.notice("已从自定义规则列表移除，点击「保存设置」持久化。", false);
    }

    // ---- 导出预设 ----

    pub fn select_preset(&self, index: usize) {
        {
            let mut f = self.form.borrow_mut();
            if let Some(p) = f.settings.export_presets.get(index) {
                f.selected_preset_id = Some(p.id.clone());
                f.selected_preset = Some(index);
                load_preset_texts(&mut f);
            } else {
                return;
            }
        }
        self.refresh_editor_hwnd_texts();
        self.update();
    }

    pub fn new_preset(&self) {
        let n = self.form.borrow().settings.export_presets.len() + 1;
        let id = format!("custom-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let preset = ExportPreset {
            id: id.clone(),
            name: format!("自定义预设 {n}"),
            ..ExportPreset::default()
        };
        {
            let mut f = self.form.borrow_mut();
            f.settings.export_presets.push(preset);
            f.selected_preset_id = Some(id);
            load_preset_texts(&mut f);
        }
        self.refresh_editor_hwnd_texts();
        self.update();
        self.notice("已新建自定义预设，修改参数后点击「应用预设参数」。", false);
    }

    pub fn delete_preset(&self) {
        {
            let mut f = self.form.borrow_mut();
            let Some(idx) = selected_preset_index(&f) else {
                drop(f);
                self.notice("当前没有可删除的预设。", true);
                return;
            };
            f.settings.export_presets.remove(idx);
            f.selected_preset_id = None;
            load_preset_texts(&mut f);
        }
        self.refresh_editor_hwnd_texts();
        self.update();
        self.notice("已删除预设，点击「保存设置」持久化。", false);
    }

    pub fn restore_builtin_presets(&self) {
        {
            let mut f = self.form.borrow_mut();
            f.settings.export_presets = builtin_presets();
            f.selected_preset_id = f.settings.export_presets.first().map(|p| p.id.clone());
            load_preset_texts(&mut f);
        }
        self.refresh_editor_hwnd_texts();
        self.update();
        self.notice("已恢复内置导出预设，点击「保存设置」持久化。", false);
    }

    pub fn apply_preset_fields(&self, save_now: bool) -> bool {
        let mut form = self.form.borrow_mut();
        let Some(idx) = selected_preset_index(&form) else {
            drop(form);
            self.notice("请先选择或新建一套导出预设。", true);
            return false;
        };
        let base = form.settings.export_presets[idx].clone();
        let name = field_default_text(&form, FieldId::PresetName);
        let db_text = field_default_text(&form, FieldId::PresetDb);
        let min_text = field_default_text(&form, FieldId::PresetMinMs);
        let target_text = field_default_text(&form, FieldId::PresetTargetMs);
        let speed_text = field_default_text(&form, FieldId::PresetSpeed);
        let (Ok(db), Ok(min_ms), Ok(target_ms), Ok(speed)) = (
            db_text.trim().parse::<f32>(),
            min_text.trim().parse::<u32>(),
            target_text.trim().parse::<u32>(),
            speed_text.trim().parse::<f32>(),
        ) else {
            drop(form);
            self.notice("预设的阈值、毫秒或倍速输入格式不正确。", true);
            return false;
        };
        let candidate = ExportPreset {
            id: base.id,
            name: name.trim().to_string(),
            format: base.format,
            bitrate_kbps: base.bitrate_kbps,
            clear_voice: base.clear_voice,
            remove_silence: base.remove_silence,
            silence_threshold_db: db,
            silence_min_ms: min_ms,
            silence_target_ms: target_ms,
            speed,
            boost: base.boost,
            fade: base.fade,
        };
        if let Err(e) = candidate.validate() {
            drop(form);
            self.notice(&e.to_string(), true);
            return false;
        }
        let mut next_settings = form.settings.clone();
        next_settings.export_presets[idx] = candidate.clone();
        if let Err(e) = next_settings.validate() {
            drop(form);
            self.notice(&format!("预设参数无效：{e:#}"), true);
            return false;
        }
        form.settings.export_presets[idx] = candidate;
        load_preset_texts(&mut form);
        if save_now {
            form.saved = Some((next_settings.clone(), form.startup));
        }
        drop(form);
        self.refresh_editor_hwnd_texts();
        if save_now {
            (self.callback)(Action::Save(next_settings, false));
            self.notice("导出预设已保存并生效。", false);
        } else {
            self.notice("预设参数已更新，点击「保存设置」持久化。", false);
        }
        self.update();
        true
    }

    // ---- 录音库筛选、多选与批量操作 ----

    pub fn rebuild_library(&self) {
        let mut f = self.form.borrow_mut();
        f.rebuild();
        f.scroll = 0.;
        drop(f);
        self.after_listing_change();
    }

    pub fn toggle_trash_view(&self) {
        {
            let mut f = self.form.borrow_mut();
            f.library_query.in_trash = !f.library_query.in_trash;
            if f.library_query.in_trash {
                f.list.filter = Filter::All;
            }
            f.selected_ids.clear();
            f.selection_anchor = None;
        }
        self.rebuild_library();
    }

    pub fn toggle_tag_filter(&self, tag: &str) {
        {
            let mut f = self.form.borrow_mut();
            let existing = f
                .library_query
                .tags
                .iter()
                .find(|t| t.eq_ignore_ascii_case(tag))
                .cloned();
            if let Some(t) = existing {
                f.library_query.tags.remove(&t);
            } else {
                f.library_query.tags.insert(tag.to_string());
            }
        }
        self.rebuild_library();
    }

    pub fn cycle_filter_format(&self) {
        {
            let mut f = self.form.borrow_mut();
            f.library_query.format = match f.library_query.format {
                None => Some(AudioFormat::M4a),
                Some(AudioFormat::M4a) => Some(AudioFormat::Ogg),
                Some(AudioFormat::Ogg) => Some(AudioFormat::Mp3),
                Some(AudioFormat::Mp3) => Some(AudioFormat::Wav),
                Some(AudioFormat::Wav) => None,
            };
        }
        self.rebuild_library();
    }

    pub fn cycle_filter_app(&self) {
        {
            let mut f = self.form.borrow_mut();
            let options = f.target_app_options();
            let next = match &f.library_query.target_app {
                None => options.first().cloned(),
                Some(cur) => {
                    let pos = options.iter().position(|a| a == cur);
                    pos.and_then(|i| options.get(i + 1)).cloned()
                }
            };
            f.library_query.target_app = next;
        }
        self.rebuild_library();
    }

    pub fn cycle_filter_duration(&self) {
        {
            let mut f = self.form.borrow_mut();
            f.library_query.duration = match f.library_query.duration {
                DurationFilter::Any => DurationFilter::Under30s,
                DurationFilter::Under30s => DurationFilter::S30to120s,
                DurationFilter::S30to120s => DurationFilter::Over120s,
                DurationFilter::Over120s => DurationFilter::Any,
            };
        }
        self.rebuild_library();
    }

    pub fn cycle_filter_date(&self) {
        {
            let mut f = self.form.borrow_mut();
            f.library_query.date = match f.library_query.date {
                DateFilter::All => DateFilter::Today,
                DateFilter::Today => DateFilter::Last7Days,
                DateFilter::Last7Days => DateFilter::Last30Days,
                DateFilter::Last30Days => DateFilter::All,
            };
        }
        self.rebuild_library();
    }

    pub fn set_sort_by(&self, sort: SortBy) {
        {
            let mut f = self.form.borrow_mut();
            f.library_query.sort = sort;
        }
        self.rebuild_library();
    }

    pub fn select_row(&self, slot: usize, ctrl: bool, shift: bool) {
        {
            let mut f = self.form.borrow_mut();
            let count = f.list.rows.len();
            if slot >= count {
                return;
            }
            let id = f.history[f.list.rows[slot]].id.clone();
            if shift && let Some(anchor) = f.selection_anchor {
                let (lo, hi) = if anchor <= slot {
                    (anchor, slot)
                } else {
                    (slot, anchor)
                };
                if !ctrl {
                    f.selected_ids.clear();
                }
                for s in lo..=hi.min(count.saturating_sub(1)) {
                    let sid = f.history[f.list.rows[s]].id.clone();
                    f.selected_ids.insert(sid);
                }
            } else {
                if f.selected_ids.contains(&id) {
                    f.selected_ids.remove(&id);
                } else {
                    f.selected_ids.insert(id.clone());
                }
                if !ctrl {
                    f.selection_anchor = Some(slot);
                }
            }
            let single_id = f
                .row(slot)
                .map(|r| r.id.clone())
                .unwrap_or_else(|| id.clone());
            load_row_meta_texts(&mut f, &single_id);
        }
        self.refresh_editor_hwnd_texts();
        self.update();
    }

    pub fn clear_selection(&self) {
        {
            let mut f = self.form.borrow_mut();
            f.selected_ids.clear();
            f.selection_anchor = None;
        }
        self.update();
    }

    pub fn batch_favorite(&self, fav: bool) -> bool {
        let ids = self.form.borrow().selected_ids_vec();
        if ids.is_empty() {
            self.notice("请先用复选框或 Ctrl/Shift 点击选择录音。", true);
            return false;
        }
        (self.callback)(Action::BatchFavorite(ids, fav));
        true
    }

    pub fn apply_batch_tags(&self) -> bool {
        let ids = self.form.borrow().selected_ids_vec();
        if ids.is_empty() {
            self.notice("请先选择要批量打标签的录音。", true);
            return false;
        }
        let text = field_default_text(&self.form.borrow(), FieldId::BatchTags);
        let tags = match parse_tags_input(&text) {
            Ok(t) if !t.is_empty() => t,
            Ok(_) => {
                self.notice("请先在标签框输入至少一个标签。", true);
                return false;
            }
            Err(e) => {
                self.notice(&e.to_string(), true);
                return false;
            }
        };
        (self.callback)(Action::BatchAddTags(ids, tags));
        {
            let mut f = self.form.borrow_mut();
            f.texts.insert(FieldId::BatchTags, String::new());
        }
        if let Some(slot) = self
            .layout()
            .editor_fields
            .iter()
            .position(|&f| f == Some(FieldId::BatchTags))
        {
            self.set_native_text_guarded(self.editors[slot], "");
        }
        self.notice("已为选中录音添加标签。", false);
        true
    }

    pub fn batch_export(&self) {
        let f = self.form.borrow();
        let ids = f.selected_ids_vec();
        if ids.is_empty() {
            drop(f);
            self.notice("请先选择要批量导出的录音。", true);
            return;
        }
        let preset_id = f
            .batch_preset
            .as_ref()
            .filter(|id| f.settings.export_presets.iter().any(|p| &p.id == *id))
            .cloned();
        let format = f.batch_format;
        drop(f);
        (self.callback)(Action::Choose(Picker::BatchExportFolder(
            ids, format, preset_id,
        )));
    }

    pub fn batch_merge(&self) -> bool {
        let ids = self.form.borrow().selected_ids_vec();
        if ids.len() < 2 {
            self.notice("批量合并请至少选择 2 条录音（按列表顺序合并）。", true);
            return false;
        }
        (self.callback)(Action::BatchMerge(ids));
        true
    }

    pub fn batch_trash(&self) -> bool {
        let ids = self.form.borrow().selected_ids_vec();
        if ids.is_empty() {
            self.notice("请先选择要移入回收站的录音。", true);
            return false;
        }
        (self.callback)(Action::BatchTrash(ids));
        self.clear_selection();
        true
    }

    pub fn restore_batch(&self) -> bool {
        let ids = self.form.borrow().selected_ids_vec();
        if ids.is_empty() {
            self.notice("请在「最近删除」中勾选要还原的录音。", true);
            return false;
        }
        (self.callback)(Action::RestoreBatch(ids));
        self.clear_selection();
        true
    }

    pub fn confirm_twice(&self, key: &str, prompt: &str) -> bool {
        let mut f = self.form.borrow_mut();
        if let Some((ref armed, at)) = f.confirm_arm
            && armed == key
            && at.elapsed() < Duration::from_secs(6)
        {
            f.confirm_arm = None;
            drop(f);
            return true;
        }
        f.confirm_arm = Some((key.to_string(), Instant::now()));
        drop(f);
        self.notice(prompt, true);
        self.invalidate();
        false
    }

    pub fn purge_batch(&self) -> bool {
        let ids = self.form.borrow().selected_ids_vec();
        if ids.is_empty() {
            self.notice("请先勾选要彻底删除的录音。", true);
            return false;
        }
        if !self.confirm_twice(
            "purge_batch",
            "彻底删除不可恢复！请再次点击「确认彻底删除」。",
        ) {
            return false;
        }
        (self.callback)(Action::PurgeBatch(ids));
        self.clear_selection();
        true
    }

    pub fn empty_trash(&self) -> bool {
        let has = self
            .form
            .borrow()
            .history
            .iter()
            .any(|r| r.deleted_at.is_some());
        if !has {
            self.notice("回收站当前为空。", false);
            return false;
        }
        if !self.confirm_twice(
            "empty_trash",
            "清空回收站将永久删除全部已删除录音，再次点击确认执行。",
        ) {
            return false;
        }
        (self.callback)(Action::EmptyTrash);
        self.clear_selection();
        true
    }

    pub fn save_row_tags(&self) -> bool {
        let f = self.form.borrow();
        let id = f.meta_edit_id.clone().or_else(|| {
            f.list
                .rows
                .first()
                .and_then(|&i| f.history.get(i))
                .map(|r| r.id.clone())
        });
        let text = field_default_text(&f, FieldId::RowTags);
        drop(f);
        let Some(id) = id else {
            self.notice("请先在列表中选择一条录音。", true);
            return false;
        };
        let tags = match parse_tags_input(&text) {
            Ok(t) => t,
            Err(e) => {
                self.notice(&e.to_string(), true);
                return false;
            }
        };
        if let Some(row) = self
            .form
            .borrow_mut()
            .history
            .iter_mut()
            .find(|r| r.id == id)
        {
            row.tags = tags.clone();
        }
        (self.callback)(Action::SetTags(id, tags));
        self.notice("标签已保存。", false);
        true
    }

    pub fn save_row_note(&self) -> bool {
        let f = self.form.borrow();
        let id = f.meta_edit_id.clone().or_else(|| {
            f.list
                .rows
                .first()
                .and_then(|&i| f.history.get(i))
                .map(|r| r.id.clone())
        });
        let text = field_default_text(&f, FieldId::RowNote);
        drop(f);
        let Some(id) = id else {
            self.notice("请先在列表中选择一条录音。", true);
            return false;
        };
        if text.chars().count() > 2000 || text.contains('\0') {
            self.notice("备注最长 2000 字且不能包含特殊控制符。", true);
            return false;
        }
        if let Some(row) = self
            .form
            .borrow_mut()
            .history
            .iter_mut()
            .find(|r| r.id == id)
        {
            row.note = text.clone();
        }
        (self.callback)(Action::SetNote(id, text));
        self.notice("备注已保存。", false);
        true
    }

    pub fn open_meta_modal(&self, id: String) {
        if !self.form.borrow().history.iter().any(|r| r.id == id) {
            return;
        }
        {
            let mut f = self.form.borrow_mut();
            load_row_meta_texts(&mut f, &id);
            f.meta_modal = Some(id);
        }
        self.update();
        self.refresh_editor_hwnd_texts();
        self.focus_field(FieldId::RowTags);
    }

    pub fn close_meta_modal(&self) {
        {
            let mut f = self.form.borrow_mut();
            f.meta_modal = None;
            f.texts.remove(&FieldId::RowTags);
            f.texts.remove(&FieldId::RowNote);
        }
        self.active_field.set(None);
        unsafe { SetFocus(self.hwnd) };
        self.update();
        self.invalidate();
    }

    pub fn meta_save_all(&self) -> bool {
        let tags_ok = self.save_row_tags();
        if !tags_ok {
            return false;
        }
        let note_ok = self.save_row_note();
        if note_ok {
            self.close_meta_modal();
            self.notice("标签与备注已保存。", false);
        }
        note_ok
    }

    // ---- Studio 2.0 操作 ----

    pub fn studio_edit_doc(&self, op: &str) {
        let (success_text, fail_text) = match op {
            "delete" => (
                "已挖除当前选区（非破坏性，可 Ctrl+Z 撤销）。",
                "选区太小或不在当前保留片段内，未执行挖除。",
            ),
            "keep" => (
                "已仅保留当前选区（可 Ctrl+Z 撤销）。",
                "请先选择要保留的片段（不能等于完整时间线）。",
            ),
            "reset" => (
                "已重置为原始录音（可 Ctrl+Z 撤销，标记已保留）。",
                "当前已经是原始录音状态。",
            ),
            _ => return,
        };
        let mut f = self.form.borrow_mut();
        let Some(s) = f
            .studio
            .as_mut()
            .filter(|s| s.ready() && s.editing.is_none())
        else {
            drop(f);
            self.notice("请先打开录音并等待波形加载完成。", true);
            return;
        };
        let changed = match op {
            "delete" => s.delete_selection_doc(),
            "keep" => s.keep_selection_doc(),
            "reset" => s.reset_to_original(),
            _ => false,
        };
        let pair = changed.then(|| (s.id.clone(), s.doc.clone()));
        drop(f);
        if let Some((id, doc)) = pair {
            self.persist_studio_doc(&id, &doc, true);
        }
        if changed {
            self.sync_studio_numeric_texts();
            self.notice(success_text, false);
        } else {
            self.notice(fail_text, op != "reset");
        }
        self.update();
    }

    pub fn apply_studio_numbers(&self) -> bool {
        let mut f = self.form.borrow_mut();
        let gain_s = field_default_text(&f, FieldId::GainDb);
        let speed_s = field_default_text(&f, FieldId::Speed);
        let db_s = field_default_text(&f, FieldId::SilenceDb);
        let min_s = field_default_text(&f, FieldId::SilenceMinMs);
        let target_s = field_default_text(&f, FieldId::SilenceTargetMs);
        if f.studio.is_none() {
            drop(f);
            return false;
        }
        let s = f.studio.as_mut().unwrap();
        let (Ok(gain), Ok(speed), Ok(db), Ok(min_ms), Ok(target_ms)) = (
            gain_s.trim().parse::<f32>(),
            speed_s.trim().parse::<f32>(),
            db_s.trim().parse::<f32>(),
            min_s.trim().parse::<u32>(),
            target_s.trim().parse::<u32>(),
        ) else {
            drop(f);
            self.notice("增益、倍速或静音参数格式不正确，请输入数字。", true);
            return false;
        };
        if !gain.is_finite()
            || !(-12. ..=18.).contains(&gain)
            || !speed.is_finite()
            || !(0.5..=2.0).contains(&speed)
            || !db.is_finite()
            || !(-65. ..=-20.).contains(&db)
            || min_ms > 30_000
            || target_ms == 0
            || target_ms > 10_000
            || target_ms > min_ms
        {
            drop(f);
            self.notice(
                "参数超范围：增益 -12~18 dB、倍速 0.5~2.0、阈值 -65~-20 dB、目标停顿 1~最短静音 ms。",
                true,
            );
            return false;
        }
        let mut next = s.doc.clone();
        next.gain_db = gain;
        next.speed = speed;
        s.commit_doc(next);
        let id = s.id.clone();
        let doc = s.doc.clone();
        f.texts.insert(FieldId::GainDb, format!("{gain:.1}"));
        f.texts.insert(FieldId::Speed, format!("{speed:.2}"));
        f.texts.insert(FieldId::SilenceDb, format!("{db:.0}"));
        f.texts.insert(FieldId::SilenceMinMs, min_ms.to_string());
        f.texts
            .insert(FieldId::SilenceTargetMs, target_ms.to_string());
        if let Some(row) = f.history.iter_mut().find(|r| r.id == id) {
            row.edit_doc = Some(doc.clone());
            row.markers = doc.markers.clone();
        }
        drop(f);
        (self.callback)(Action::SetEditDoc(id.clone(), Some(doc.clone())));
        (self.callback)(Action::SetMarkers(id, doc.markers.clone()));
        self.refresh_editor_hwnd_texts();
        self.notice(
            "剪辑参数已应用（Ctrl+Z 可撤销），并同步保存剪辑方案。",
            false,
        );
        self.update();
        true
    }

    pub fn apply_silence_action(&self) {
        let mut f = self.form.borrow_mut();
        let db_text = field_default_text(&f, FieldId::SilenceDb);
        let min_text = field_default_text(&f, FieldId::SilenceMinMs);
        let target_text = field_default_text(&f, FieldId::SilenceTargetMs);
        let (Ok(db), Ok(min_ms), Ok(target_ms)) = (
            db_text.trim().parse::<f32>(),
            min_text.trim().parse::<u32>(),
            target_text.trim().parse::<u32>(),
        ) else {
            drop(f);
            self.notice("请输入有效的静音阈值与毫秒数。", true);
            return;
        };
        let Some(s) = f.studio.as_mut() else { return };
        let count = s.apply_silence_shorten(db, min_ms, target_ms);
        if count > 0 {
            let (id, doc) = (s.id.clone(), s.doc.clone());
            drop(f);
            self.persist_studio_doc(&id, &doc, true);
            self.notice(
                &format!("已压缩 {count} 处中间停顿（琥珀色区间，可一键还原）。"),
                false,
            );
            self.update();
        } else {
            drop(f);
            self.notice(
                "未发现符合阈值与时长的中间停顿，或参数超出允许范围。",
                false,
            );
        }
    }

    pub fn commit_marker_name(&self, text: &str) -> bool {
        let mut f = self.form.borrow_mut();
        let Some(s) = f.studio.as_mut() else {
            drop(f);
            return false;
        };
        if let Some(id) = s.selected_marker_id.clone() {
            if text.trim().is_empty() {
                drop(f);
                self.notice("标记名称不能为空；如需新建标记请先取消选中标记。", true);
                return false;
            }
            if s.rename_marker(&id, text).is_ok() {
                let (sid, sdoc) = (s.id.clone(), s.doc.clone());
                drop(f);
                self.persist_studio_doc(&sid, &sdoc, true);
                self.notice("标记名称已更新。", false);
                self.update();
                return true;
            }
        }
        match s.add_marker(text) {
            Ok(_) => {
                let (sid, sdoc) = (s.id.clone(), s.doc.clone());
                f.texts.insert(FieldId::MarkerName, String::new());
                drop(f);
                self.persist_studio_doc(&sid, &sdoc, true);
                self.refresh_editor_hwnd_texts();
                self.notice("已在当前光标处打标记（M 键可快速添加）。", false);
                self.update();
                true
            }
            Err(e) => {
                drop(f);
                self.notice(&e.to_string(), true);
                false
            }
        }
    }

    pub fn studio_marker_op(&self, op: &str) {
        match op {
            "add" => {
                let mut f = self.form.borrow_mut();
                let label = field_default_text(&f, FieldId::MarkerName);
                let Some(s) = f.studio.as_mut() else {
                    drop(f);
                    return;
                };
                match s.add_marker(&label) {
                    Ok(_) => {
                        let (sid, sdoc) = (s.id.clone(), s.doc.clone());
                        f.texts.insert(FieldId::MarkerName, String::new());
                        drop(f);
                        self.persist_studio_doc(&sid, &sdoc, true);
                        self.refresh_editor_hwnd_texts();
                        self.notice("已添加标记。", false);
                    }
                    Err(e) => {
                        drop(f);
                        self.notice(&e.to_string(), true);
                    }
                }
            }
            "prev" | "next" => {
                let mut f = self.form.borrow_mut();
                let playing = f.preview.is_some();
                let Some(s) = f.studio.as_mut() else { return };
                s.step_marker(op == "next");
                let seek = s.seek_fraction_for_cursor();
                let id = s.id.clone();
                drop(f);
                if playing {
                    (self.callback)(Action::Seek(id, seek));
                }
                self.invalidate();
            }
            "split" => {
                let f = self.form.borrow_mut();
                let Some(s) = f.studio.as_ref() else { return };
                let ranges: Vec<Range<f32>> = s.split_marker_ranges();
                let id = s.id.clone();
                drop(f);
                if ranges.len() < 2 {
                    self.notice(
                        "请先在非边界位置添加至少 1 个间隔 ≥0.05 秒的标记再拆分。",
                        true,
                    );
                    return;
                }
                (self.callback)(Action::SplitByMarkers(id, ranges));
                self.notice("已请求按标记拆分录音，完成后会生成多条新录音。", false);
            }
            _ => {}
        }
        self.update();
    }

    pub fn jump_marker_index(&self, index: usize) {
        let mut f = self.form.borrow_mut();
        let playing = f.preview.is_some();
        let mut seek_info = None;
        let mut clip_id = String::new();
        if let Some(s) = f.studio.as_mut() {
            clip_id = s.id.clone();
            let list = s.sorted_markers();
            if let Some(m) = list.get(index)
                && s.jump_to_marker(&m.id).is_some()
            {
                seek_info = Some(s.seek_fraction_for_cursor());
            }
        }
        drop(f);
        if playing && let Some(frac) = seek_info {
            (self.callback)(Action::Seek(clip_id, frac));
        }
        self.update();
    }

    pub fn delete_marker_at(&self, index: usize) {
        let mut f = self.form.borrow_mut();
        let mut pair = None;
        if let Some(s) = f.studio.as_mut() {
            let list = s.sorted_markers();
            if let Some(m) = list.get(index).cloned()
                && s.delete_marker(&m.id)
            {
                pair = Some((s.id.clone(), s.doc.clone()));
            }
        }
        drop(f);
        if let Some((id, doc)) = pair {
            self.persist_studio_doc(&id, &doc, true);
        }
        self.update();
    }

    pub fn select_marker_at(&self, index: usize) {
        let mut f = self.form.borrow_mut();
        let mut label = None;
        if let Some(s) = f.studio.as_mut() {
            let list = s.sorted_markers();
            if let Some(m) = list.get(index) {
                s.selected_marker_id = Some(m.id.clone());
                label = Some(m.label.clone());
            }
        }
        if let Some(l) = label {
            f.texts.insert(FieldId::MarkerName, l);
        }
        drop(f);
        self.refresh_editor_hwnd_texts();
        self.focus_field(FieldId::MarkerName);
        self.update();
    }

    pub fn apply_studio_preset_index(&self, index: usize) {
        let mut f = self.form.borrow_mut();
        let Some(preset) = f.settings.export_presets.get(index).cloned() else {
            drop(f);
            self.notice("未找到该导出预设。", true);
            return;
        };
        let Some(s) = f.studio.as_mut() else {
            drop(f);
            return;
        };
        s.apply_export_preset(&preset);
        let id = s.id.clone();
        let doc = s.doc.clone();
        let gain_txt = format!("{:.1}", s.doc.gain_db);
        let speed_txt = format!("{:.2}", s.doc.speed);
        f.texts.insert(FieldId::GainDb, gain_txt);
        f.texts.insert(FieldId::Speed, speed_txt);
        f.texts.insert(
            FieldId::SilenceDb,
            format!("{:.0}", preset.silence_threshold_db),
        );
        f.texts
            .insert(FieldId::SilenceMinMs, preset.silence_min_ms.to_string());
        f.texts.insert(
            FieldId::SilenceTargetMs,
            preset.silence_target_ms.to_string(),
        );
        drop(f);
        self.persist_studio_doc(&id, &doc, true);
        self.refresh_editor_hwnd_texts();
        self.notice(&format!("已套用预设「{}」（可撤销）。", preset.name), false);
        self.update();
    }

    pub fn apply_studio_preset_by_id(&self, preset_id: &str) {
        let idx = self
            .form
            .borrow()
            .settings
            .export_presets
            .iter()
            .position(|p| p.id == preset_id);
        if let Some(i) = idx {
            self.apply_studio_preset_index(i);
        }
    }

    // ---- 诊断与投递模拟 ----

    pub fn simulate_delivery(&self) {
        let target = field_default_text(&self.form.borrow(), FieldId::SimTarget)
            .trim()
            .to_string();
        (self.callback)(Action::SimulateDelivery(target));
        self.notice("正在模拟投递路径（不会写入剪贴板或真实发送）…", false);
    }

    // ---- 命令面板 ----

    pub fn toggle_palette(&self) {
        if self.is_palette_open() {
            self.close_palette();
            return;
        }
        self.bind(false);
        self.palette_prev_hwnd.set(unsafe { GetFocus() });
        self.palette_prev_focus.set(self.focus.get());
        {
            let mut f = self.form.borrow_mut();
            let devices: Vec<(String, String)> = f
                .devices
                .iter()
                .map(|d| (d.id.clone(), d.name.clone()))
                .collect();
            let recordings: Vec<(String, String)> = f
                .history
                .iter()
                .filter(|r| r.deleted_at.is_none())
                .take(50)
                .map(|r| (r.id.clone(), r.name().to_string()))
                .collect();
            let items = crate::palette::build_items(&f.settings, &devices, &recordings);
            f.palette = Some(crate::palette::Palette::new(items));
            f.texts.insert(FieldId::PaletteQuery, String::new());
        }
        self.set_native_text_guarded(self.editors[PALETTE_EDIT], "");
        self.update();
        unsafe { SetFocus(self.editors[PALETTE_EDIT]) };
        self.focus.set(Some(Control::Edit(PALETTE_EDIT)));
        self.active_field.set(Some(FieldId::PaletteQuery));
        self.invalidate();
    }

    pub fn close_palette(&self) {
        if !self.is_palette_open() {
            return;
        }
        {
            let mut f = self.form.borrow_mut();
            f.palette = None;
            f.texts.insert(FieldId::PaletteQuery, String::new());
        }
        self.active_field.set(None);
        self.set_native_text_guarded(self.editors[PALETTE_EDIT], "");
        self.update();
        let prev = self.palette_prev_hwnd.replace(null_mut());
        unsafe {
            if !prev.is_null() && prev != self.editors[PALETTE_EDIT] && IsWindow(prev) != 0 {
                SetFocus(prev);
            } else {
                SetFocus(self.hwnd);
            }
        }
        if let Some(focus) = self.palette_prev_focus.take()
            && self.hits.borrow().iter().any(|h| h.control == focus)
        {
            self.focus.set(Some(focus));
        } else if unsafe { GetFocus() } == self.hwnd {
            self.focus.set(None);
        }
        self.invalidate();
    }

    pub fn palette_key(&self, vk: u16) -> bool {
        if !self.is_palette_open() {
            return false;
        }
        {
            let mut f = self.form.borrow_mut();
            let Some(p) = &mut f.palette else {
                return false;
            };
            match vk {
                VK_UP => p.move_up(),
                VK_DOWN => p.move_down(),
                VK_PRIOR => p.page_up(),
                VK_NEXT => p.page_down(),
                VK_HOME => {
                    for _ in 0..p.selected_index() {
                        p.move_up();
                    }
                }
                VK_END => {
                    for _ in 0..p.len() {
                        p.move_down();
                    }
                }
                _ => {
                    drop(f);
                    match vk {
                        VK_RETURN => self.execute_palette_selected(),
                        VK_ESCAPE => self.close_palette(),
                        VK_TAB => unsafe {
                            SetFocus(self.editors[PALETTE_EDIT]);
                        },
                        _ => return false,
                    }
                    return true;
                }
            }
        }
        self.invalidate();
        true
    }

    pub fn palette_click(&self, index: usize) {
        {
            let mut f = self.form.borrow_mut();
            let Some(p) = &mut f.palette else { return };
            if index >= p.len() {
                return;
            }
            let cur = p.selected_index();
            if index > cur {
                for _ in 0..(index - cur) {
                    p.move_down();
                }
            } else {
                for _ in 0..(cur - index) {
                    p.move_up();
                }
            }
        }
        self.execute_palette_selected();
    }

    pub fn set_palette_query(&self, query: &str) {
        {
            let mut f = self.form.borrow_mut();
            if let Some(p) = &mut f.palette {
                p.set_query(query);
                f.texts.insert(FieldId::PaletteQuery, query.to_string());
            }
        }
        self.set_native_text_guarded(self.editors[PALETTE_EDIT], query);
        self.invalidate();
    }

    pub fn execute_palette_selected(&self) {
        let action = self
            .form
            .borrow()
            .palette
            .as_ref()
            .and_then(|p| p.selected().map(|item| item.action.clone()));
        if let Some(action) = action {
            self.close_palette();
            (self.callback)(Action::PaletteCommand(action));
        }
    }

    // ---- 首次引导 ----

    pub fn start_onboarding(&self) {
        self.close_palette();
        if self.form.borrow().studio.is_some() {
            self.close_studio();
        }
        {
            let mut f = self.form.borrow_mut();
            f.onboarding = Some(OnboardingState::default());
            f.page = Page::Record;
            f.scroll = 0.;
        }
        (self.callback)(Action::Editing(true));
        self.update();
        self.invalidate();
    }

    pub fn enter_onboarding_step(&self, step: usize) {
        if step != 0 {
            self.end_test();
        }
        let mut f = self.form.borrow_mut();
        let hotkey = f.settings.hotkey;
        let Some(onb) = f.onboarding.as_mut() else {
            return;
        };
        onb.step = step.min(2);
        if onb.step == 1 && !onb.checked_hotkey {
            onb.conflict_note = match hotkey.check_conflict() {
                Ok(()) => "系统热键占用检查通过，请直接按下当前热键测试。".to_string(),
                Err(e) => {
                    format!("热键占用提示：{e:#} 如被其它软件占用，可换键或点击「跳过测试」。")
                }
            };
            onb.checked_hotkey = true;
        }
        drop(f);
        self.update();
        self.invalidate();
    }

    pub fn finish_onboarding(&self, completed: bool) {
        self.end_test();
        let settings = {
            let mut f = self.form.borrow_mut();
            f.settings.onboarded = true;
            f.onboarding = None;
            f.page = Page::Record;
            f.saved = Some((f.settings.clone(), f.startup));
            f.settings.clone()
        };
        (self.callback)(Action::Editing(false));
        (self.callback)(Action::Save(settings, false));
        self.notice(
            if completed {
                "首次引导完成，已开始使用 VoiceDrop！"
            } else {
                "已跳过首次引导，设置已保存。"
            },
            false,
        );
        self.update();
    }

    pub fn onboarding_key(&self, vk: u16) -> bool {
        if self.form.borrow().onboarding.is_none() {
            return false;
        }
        let step = self
            .form
            .borrow()
            .onboarding
            .as_ref()
            .map(|o| o.step)
            .unwrap_or(0);
        if step != 1 {
            return vk == VK_ESCAPE;
        }
        if matches!(vk as u32, 0x10..=0x12 | 0x5b | 0x5c | 0xa0..=0xa5) {
            return true;
        }
        let mut modifiers = 0u32;
        unsafe {
            if GetKeyState(VK_MENU as i32) < 0 {
                modifiers |= 1;
            }
            if GetKeyState(VK_CONTROL as i32) < 0 {
                modifiers |= 2;
            }
            if GetKeyState(VK_SHIFT as i32) < 0 {
                modifiers |= 4;
            }
            if GetKeyState(VK_LWIN as i32) < 0 || GetKeyState(VK_RWIN as i32) < 0 {
                modifiers |= 8;
            }
        }
        let candidate = Shortcut {
            key: vk as u32,
            modifiers,
        };
        let expected = self.form.borrow().settings.hotkey;
        if candidate.key == expected.key
            && candidate.modifiers == expected.modifiers
            && candidate.validate().is_ok()
        {
            if let Some(onb) = self.form.borrow_mut().onboarding.as_mut() {
                onb.hotkey_verified = true;
            }
            self.notice("✓ 热键响应正常！点击「下一步」继续。", false);
            self.update();
        }
        true
    }
}
