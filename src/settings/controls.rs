use super::*;
use crate::config::SoundEvent;
use crate::library2::SortBy;

impl Ui {
    pub(super) fn control_area(&self, control: Control) -> Option<Rect> {
        self.hits
            .borrow()
            .iter()
            .find(|h| h.control == control)
            .map(|h| h.area)
    }

    pub(super) fn handle_v2_click(&self, control: Control) {
        use Control::*;
        match control {
            Field(field) => self.focus_field(field),
            Slider(_) => {}
            SourceMode(mode) => {
                self.form.borrow_mut().settings.audio.source = mode;
                self.update();
            }
            Dsp(flag) => {
                {
                    let mut f = self.form.borrow_mut();
                    let a = &mut f.settings.audio;
                    match flag {
                        DspFlag::Denoise => a.denoise = !a.denoise,
                        DspFlag::Highpass => a.highpass = !a.highpass,
                        DspFlag::Agc => a.agc = !a.agc,
                        DspFlag::Gate => a.gate = !a.gate,
                    }
                }
                self.update();
            }
            ApplyAudioNumbers => {
                self.commit_audio_numbers();
            }
            PrefAddCurrent => {
                let mut f = self.form.borrow_mut();
                let id = f.settings.device_id.clone().or_else(|| {
                    f.devices
                        .iter()
                        .find(|d| d.is_default)
                        .map(|d| d.id.clone())
                });
                match id {
                    Some(id) if f.settings.audio.preferred_devices.iter().any(|d| d == &id) => {
                        drop(f);
                        self.notice("该麦克风已在优先级列表中。", false);
                    }
                    Some(id) if f.settings.audio.preferred_devices.len() < 16 => {
                        f.settings.audio.preferred_devices.push(id);
                        drop(f);
                        self.notice("已加入优先麦克风列表，保存设置后生效。", false);
                        self.update();
                    }
                    Some(_) => {
                        drop(f);
                        self.notice("麦克风优先级列表最多 16 项。", true);
                    }
                    None => {
                        drop(f);
                        self.notice("未找到可用麦克风，请先连接设备或刷新。", true);
                    }
                }
            }
            PrefUp(_) | PrefDown(_) | PrefRemove(_) => {
                let mut f = self.form.borrow_mut();
                let list = &mut f.settings.audio.preferred_devices;
                match control {
                    PrefUp(i) if i > 0 && i < list.len() => list.swap(i, i - 1),
                    PrefDown(i) if i + 1 < list.len() => list.swap(i, i + 1),
                    PrefRemove(i) if i < list.len() => {
                        list.remove(i);
                    }
                    _ => {}
                }
                drop(f);
                self.update();
            }
            ImportAudio => (self.callback)(Action::Choose(Picker::ImportAudio)),

            // ---- 投递规则 ----
            RuleNew => self.new_rule(),
            RuleSelect(i) => self.select_rule(i),
            RuleToggleEnabled(i) => {
                {
                    let mut f = self.form.borrow_mut();
                    if let Some(p) = f.settings.profiles.get_mut(i) {
                        p.enabled = !p.enabled;
                    }
                }
                self.update();
            }
            RuleApply => {
                self.apply_rule(false);
            }
            RuleApplySave => {
                self.apply_rule(true);
            }
            RuleDelete => self.delete_selected_rule(),
            RuleBuiltinMenu => {
                let builtins = crate::delivery::profiles::builtin_profiles();
                let names: Vec<String> = builtins
                    .iter()
                    .map(|b| format!("{}（{}）", b.name, b.pattern))
                    .collect();
                if let Some(anchor) = self.control_area(RuleBuiltinMenu)
                    && let Ok(Some(idx)) = native::menu(self, anchor, &names, None)
                {
                    self.add_builtin_rule_at(idx);
                }
            }
            RuleMatchKind(_) | RuleStrategy(_) | RuleFormat(_) | RuleMode(_) => {
                {
                    let mut f = self.form.borrow_mut();
                    if let Some(idx) = crate::settings::actions_v2::selected_rule_index(&f)
                        && let Some(p) = f.settings.profiles.get_mut(idx)
                    {
                        match control {
                            RuleMatchKind(k) => p.match_kind = k,
                            RuleStrategy(s) => p.strategy = s,
                            RuleFormat(fmt) => p.format = fmt,
                            RuleMode(m) => p.mode = m,
                            _ => {}
                        }
                    }
                }
                self.update();
            }
            RuleEnabledToggle | RuleHotkeyToggle => {
                {
                    let mut f = self.form.borrow_mut();
                    if let Some(idx) = crate::settings::actions_v2::selected_rule_index(&f)
                        && let Some(p) = f.settings.profiles.get_mut(idx)
                    {
                        if control == RuleEnabledToggle {
                            p.enabled = !p.enabled;
                        } else {
                            p.hotkey_disabled = !p.hotkey_disabled;
                        }
                    }
                }
                self.update();
            }

            // ---- 存储、命名与回收站保留 ----
            MigrateStorage => (self.callback)(Action::Choose(Picker::MigrateStorage)),
            CleanupTrash => (self.callback)(Action::CleanupTrash),
            TrashKeepDays(days) => {
                self.form
                    .borrow_mut()
                    .settings
                    .library_prefs
                    .trash_keep_days = days;
                self.update();
            }
            ApplyNaming => {
                self.commit_field(FieldId::NamingTemplate);
            }
            ShowTrash => self.toggle_trash_view(),

            // ---- 录音库 2.0 ----
            ToggleTrash => self.toggle_trash_view(),
            FilterFormat => self.cycle_filter_format(),
            FilterApp => self.cycle_filter_app(),
            FilterDuration => self.cycle_filter_duration(),
            FilterDate => self.cycle_filter_date(),
            FilterSort => {
                let items = [
                    (SortBy::TimeDesc, "时间 · 从新到旧"),
                    (SortBy::TimeAsc, "时间 · 从旧到新"),
                    (SortBy::DurationDesc, "时长 · 从长到短"),
                    (SortBy::DurationAsc, "时长 · 从短到长"),
                    (SortBy::SizeDesc, "体积 · 从大到小"),
                    (SortBy::SizeAsc, "体积 · 从小到大"),
                ];
                let labels: Vec<String> = items.iter().map(|(_, l)| l.to_string()).collect();
                let cur = {
                    let f = self.form.borrow();
                    items.iter().position(|(s, _)| *s == f.library_query.sort)
                };
                if let Some(anchor) = self.control_area(FilterSort)
                    && let Ok(Some(i)) = native::menu(self, anchor, &labels, cur)
                    && let Some((s, _)) = items.get(i)
                {
                    self.set_sort_by(*s);
                }
            }
            ToggleTagFilter(i) => {
                let tag = self
                    .form
                    .borrow()
                    .tag_options()
                    .get(i)
                    .map(|(t, _)| t.clone());
                if let Some(tag) = tag {
                    self.toggle_tag_filter(&tag);
                }
            }
            SelectRow(i) => {
                let shift = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
                self.select_row(i, false, shift);
            }
            ClearSelection => self.clear_selection(),
            BatchFav(v) => {
                self.batch_favorite(v);
            }
            BatchTagApply => {
                self.apply_batch_tags();
            }
            BatchExport => self.batch_export(),
            BatchFormatCycle => {
                {
                    let mut f = self.form.borrow_mut();
                    f.batch_format = match f.batch_format {
                        AudioFormat::M4a => AudioFormat::Ogg,
                        AudioFormat::Ogg => AudioFormat::Mp3,
                        AudioFormat::Mp3 => AudioFormat::Wav,
                        AudioFormat::Wav => AudioFormat::M4a,
                    };
                }
                self.update();
            }
            BatchPresetCycle => {
                {
                    let mut f = self.form.borrow_mut();
                    let ids: Vec<String> = f
                        .settings
                        .export_presets
                        .iter()
                        .map(|p| p.id.clone())
                        .collect();
                    let next = match f.batch_preset.as_ref() {
                        None => ids.first().cloned(),
                        Some(cur) => ids
                            .iter()
                            .position(|id| id == cur)
                            .and_then(|i| ids.get(i + 1))
                            .cloned(),
                    };
                    f.batch_preset = next;
                }
                self.update();
            }
            BatchMerge => {
                self.batch_merge();
            }
            BatchTrash => {
                self.batch_trash();
            }
            RestoreBatch => {
                self.restore_batch();
            }
            PurgeBatch => {
                self.purge_batch();
            }
            EmptyTrash => {
                self.empty_trash();
            }
            OpenMeta(i) => {
                let id = self.form.borrow().row(i).map(|r| r.id.clone());
                if let Some(id) = id {
                    self.open_meta_modal(id);
                }
            }
            MetaSaveAll => {
                self.meta_save_all();
            }
            MetaClose => self.close_meta_modal(),

            // ---- Studio 2.0 ----
            KeepSelectionDoc => self.studio_edit_doc("keep"),
            DeleteSelectionDoc => self.studio_edit_doc("delete"),
            ResetToOriginalDoc => self.studio_edit_doc("reset"),
            SaveEditDoc => {
                let mut f = self.form.borrow_mut();
                if let Some(s) = f.studio.as_mut() {
                    let doc = s.doc.clone();
                    s.initial_doc = doc.clone();
                    let id = s.id.clone();
                    if let Some(row) = f.history.iter_mut().find(|r| r.id == id) {
                        row.edit_doc = Some(doc.clone());
                        row.markers = doc.markers.clone();
                    }
                    drop(f);
                    (self.callback)(Action::SetEditDoc(id.clone(), Some(doc.clone())));
                    (self.callback)(Action::SetMarkers(id, doc.markers.clone()));
                    self.notice("剪辑方案与标记已保存（原录音文件不变）。", false);
                    self.update();
                }
            }
            DocSpeed(v) => {
                let mut f = self.form.borrow_mut();
                let mut pair = None;
                if let Some(s) = f.studio.as_mut()
                    && s.set_doc_speed(v as f32 / 100.)
                {
                    pair = Some((s.id.clone(), s.doc.clone()));
                }
                drop(f);
                if let Some((id, doc)) = pair {
                    self.persist_studio_doc(&id, &doc, true);
                    self.sync_studio_numeric_texts();
                    self.update();
                }
            }
            PreviewSpeed(v) => {
                {
                    let mut f = self.form.borrow_mut();
                    if let Some(s) = f.studio.as_mut() {
                        s.preview_speed = (v as f32 / 100.).clamp(0.75, 2.0);
                    }
                }
                self.replay_studio_if_active();
                self.update();
            }
            AbMode(orig) => {
                {
                    let mut f = self.form.borrow_mut();
                    if let Some(s) = f.studio.as_mut() {
                        s.ab_original = orig;
                    }
                }
                self.studio_play();
                self.update();
            }
            LoopToggle => {
                {
                    let mut f = self.form.borrow_mut();
                    if let Some(s) = f.studio.as_mut() {
                        s.loop_range = !s.loop_range;
                    }
                }
                self.replay_studio_if_active();
                self.update();
            }
            AutoFollowToggle => {
                {
                    let mut f = self.form.borrow_mut();
                    if let Some(s) = f.studio.as_mut() {
                        s.auto_follow = !s.auto_follow;
                    }
                }
                self.update();
            }
            FadeToggle | ClearVoiceToggle | DocBoostToggle => {
                let pair = {
                    let mut f = self.form.borrow_mut();
                    if let Some(s) = f.studio.as_mut() {
                        let mut next = s.doc.clone();
                        match control {
                            FadeToggle => next.fade = !next.fade,
                            ClearVoiceToggle => next.clear_voice = !next.clear_voice,
                            DocBoostToggle => next.boost = !next.boost,
                            _ => {}
                        }
                        s.commit_doc(next);
                        Some((s.id.clone(), s.doc.clone()))
                    } else {
                        None
                    }
                };
                if let Some((id, doc)) = pair {
                    self.persist_studio_doc(&id, &doc, true);
                }
                (self.callback)(Action::Stop);
                self.update();
            }
            Bitrate(kbps) => {
                let pair = {
                    let mut f = self.form.borrow_mut();
                    if let Some(s) = f.studio.as_mut() {
                        let mut next = s.doc.clone();
                        next.bitrate_kbps = kbps;
                        s.commit_doc(next);
                        Some((s.id.clone(), s.doc.clone()))
                    } else {
                        None
                    }
                };
                if let Some((id, doc)) = pair {
                    self.persist_studio_doc(&id, &doc, true);
                }
                self.notice("码率已记录到剪辑方案，导出压缩格式时生效。", false);
                self.update();
            }
            SilenceApply => self.apply_silence_action(),
            SilenceRestore => self.studio_command(Control::Undo),
            SilencePreviewToggle => {
                {
                    let mut f = self.form.borrow_mut();
                    if let Some(s) = f.studio.as_mut() {
                        s.silence_preview = !s.silence_preview;
                    }
                }
                self.invalidate();
            }
            GainReset => {
                let pair = {
                    let mut f = self.form.borrow_mut();
                    if let Some(s) = f.studio.as_mut() {
                        s.set_gain_db(0.);
                        Some((s.id.clone(), s.doc.clone()))
                    } else {
                        None
                    }
                };
                if let Some((id, doc)) = pair {
                    self.persist_studio_doc(&id, &doc, true);
                }
                self.sync_studio_numeric_texts();
                self.update();
            }
            StudioApplyNumbers => {
                self.apply_studio_numbers();
            }
            AddMarker => self.studio_marker_op("add"),
            RenameMarker => {
                let label = crate::settings::actions_v2::field_default_text(
                    &self.form.borrow(),
                    FieldId::MarkerName,
                );
                self.commit_marker_name(&label);
            }
            DeleteMarker => {
                let mut f = self.form.borrow_mut();
                let mut pair = None;
                if let Some(s) = f.studio.as_mut()
                    && let Some(id) = s.selected_marker_id.clone()
                    && s.delete_marker(&id)
                {
                    pair = Some((s.id.clone(), s.doc.clone()));
                    f.texts.insert(FieldId::MarkerName, String::new());
                }
                drop(f);
                if let Some((id, doc)) = pair {
                    self.persist_studio_doc(&id, &doc, true);
                    self.refresh_editor_hwnd_texts();
                }
                self.update();
            }
            PrevMarker => self.studio_marker_op("prev"),
            NextMarker => self.studio_marker_op("next"),
            JumpMarker(i) => self.jump_marker_index(i),
            DeleteMarkerAt(i) => self.delete_marker_at(i),
            SelectMarker(i) => self.select_marker_at(i),
            MarkerPrevPage => {
                if let Some(s) = self.form.borrow_mut().studio.as_mut() {
                    s.marker_page = s.marker_page.saturating_sub(1);
                }
                self.update();
            }
            MarkerNextPage => {
                if let Some(s) = self.form.borrow_mut().studio.as_mut() {
                    let pages = s.sorted_markers().len().div_ceil(5).max(1);
                    s.marker_page = (s.marker_page + 1).min(pages.saturating_sub(1));
                }
                self.update();
            }
            SplitMarkers => self.studio_marker_op("split"),
            ApplyPreset(i) => self.apply_studio_preset_index(i),
            StudioPresetMenu => {
                let names: Vec<String> = self
                    .form
                    .borrow()
                    .settings
                    .export_presets
                    .iter()
                    .map(|p| p.name.clone())
                    .collect();
                if names.is_empty() {
                    self.notice("暂无导出预设，可在「偏好设置」中新建。", true);
                    return;
                }
                if let Some(anchor) = self.control_area(StudioPresetMenu)
                    && let Ok(Some(i)) = native::menu(self, anchor, &names, None)
                {
                    self.apply_studio_preset_index(i);
                }
            }
            SaveEditAsNew => {
                let f = self.form.borrow();
                if let Some(s) = f.studio.as_ref().filter(|s| s.ready()) {
                    let args = (s.id.clone(), s.doc.clone(), s.format);
                    drop(f);
                    (self.callback)(Action::SaveEditAsNew(args.0, args.1, args.2));
                    self.notice("正在将当前剪辑渲染为一条新录音并保存到录音库…", false);
                } else {
                    drop(f);
                    self.notice("波形尚未加载完成，请稍候再另存。", true);
                }
            }
            DeliverStudio => {
                let f = self.form.borrow();
                if let Some(s) = f.studio.as_ref().filter(|s| s.ready()) {
                    let selection = s.selection();
                    let mode = f.settings.codex_mode();
                    drop(f);
                    (self.callback)(Action::DeliverSelection(selection, mode));
                }
            }

            // ---- 偏好设置 ----
            Theme(mode) => {
                self.form.borrow_mut().settings.theme = mode;
                self.update();
                self.apply_theme_to_window();
            }
            Accent(color) => {
                self.form.borrow_mut().settings.accent = color;
                self.update();
            }
            BindHotkey(slot) => {
                let same =
                    self.form.borrow().binding && self.form.borrow().binding_target == Some(slot);
                if same {
                    self.bind(false);
                } else {
                    self.form.borrow_mut().binding_target = Some(slot);
                    self.bind(true);
                    self.notice(
                        &format!("请按下「{}」的新快捷键（Esc 取消）…", slot.name()),
                        false,
                    );
                }
            }
            ClearHotkey(slot) => self.clear_hotkey(slot),
            CheckHotkeys => {
                let s = &self.form.borrow().settings;
                let mut errors = Vec::new();
                for slot in HotkeySlot::ALL {
                    if let Some(key) = slot.get(&s.hotkeys, &s.hotkey)
                        && let Err(e) = key.check_conflict()
                    {
                        errors.push(format!("{}：{e:#}", slot.short_name()));
                    }
                }
                if errors.is_empty() {
                    self.notice("8 组快捷键均无系统注册冲突。", false);
                } else {
                    self.notice(&errors.join("；"), true);
                }
            }
            SaveSettingsNow => self.save_settings_now(),
            SoundEnabled => {
                let mut f = self.form.borrow_mut();
                f.settings.sound.enabled = !f.settings.sound.enabled;
                let on = f.settings.sound.enabled;
                drop(f);
                if on {
                    let mut s = self.form.borrow().settings.sound.clone();
                    s.enabled = true;
                    crate::sound::play(&s, SoundEvent::Success);
                }
                self.update();
            }
            SoundEventToggle(ev) => {
                {
                    let mut f = self.form.borrow_mut();
                    let cur = f
                        .settings
                        .sound
                        .events
                        .get(ev.key())
                        .copied()
                        .unwrap_or(true);
                    f.settings.sound.events.insert(ev.key().to_string(), !cur);
                }
                self.update();
            }
            SoundPreview(ev) => {
                let mut s = self.form.borrow().settings.sound.clone();
                s.enabled = true;
                s.events.insert(ev.key().to_string(), true);
                crate::sound::play(&s, ev);
            }
            SoundCustom(ev) => (self.callback)(Action::Choose(Picker::CustomSound(ev))),
            SoundReset(ev) => {
                self.form
                    .borrow_mut()
                    .settings
                    .sound
                    .custom_files
                    .remove(ev.key());
                self.notice(
                    &format!("「{}」已恢复内置提示音，保存设置后生效。", ev.name()),
                    false,
                );
                self.update();
            }
            PresetSelect(i) => self.select_preset(i),
            PresetFormat(fmt) => {
                let sel = self.form.borrow().selected_preset_id.clone();
                if let Some(p) = self
                    .form
                    .borrow_mut()
                    .settings
                    .export_presets
                    .iter_mut()
                    .find(|p| Some(&p.id) == sel.as_ref())
                {
                    p.format = fmt;
                    self.update();
                }
            }
            PresetBitrate(kbps) => {
                let sel = self.form.borrow().selected_preset_id.clone();
                if let Some(p) = self
                    .form
                    .borrow_mut()
                    .settings
                    .export_presets
                    .iter_mut()
                    .find(|p| Some(&p.id) == sel.as_ref())
                {
                    p.bitrate_kbps = kbps;
                    self.update();
                }
            }
            PresetFlagToggle(flag) => {
                let sel = self.form.borrow().selected_preset_id.clone();
                if let Some(p) = self
                    .form
                    .borrow_mut()
                    .settings
                    .export_presets
                    .iter_mut()
                    .find(|p| Some(&p.id) == sel.as_ref())
                {
                    match flag {
                        PresetFlag::RemoveSilence => p.remove_silence = !p.remove_silence,
                        PresetFlag::ClearVoice => p.clear_voice = !p.clear_voice,
                        PresetFlag::Boost => p.boost = !p.boost,
                        PresetFlag::Fade => p.fade = !p.fade,
                    }
                    self.update();
                }
            }
            PresetApply => {
                self.apply_preset_fields(false);
            }
            PresetApplySave => {
                self.apply_preset_fields(true);
            }
            PresetNew => self.new_preset(),
            PresetDelete => self.delete_preset(),
            PresetResetBuiltin => self.restore_builtin_presets(),
            ExportConfig => (self.callback)(Action::Choose(Picker::ExportConfig)),
            ImportConfig => (self.callback)(Action::Choose(Picker::ImportConfig)),
            OpenOnboarding => self.start_onboarding(),
            OpenPalette => self.toggle_palette(),

            // ---- 诊断 ----
            RunDiagnostics => {
                (self.callback)(Action::RunDiagnostics);
                self.notice("正在后台执行环境自检，请稍候…", false);
            }
            SimulateDelivery => self.simulate_delivery(),

            // ---- 队列、面板与首次引导 ----
            RetryQueue => (self.callback)(Action::RetryFailedJobs),
            PaletteItem(i) => self.palette_click(i),
            OnbNext => {
                let step = self.form.borrow().onboarding.as_ref().map_or(0, |o| o.step);
                if step < 2 {
                    self.enter_onboarding_step(step + 1);
                }
            }
            OnbPrev => {
                let step = self.form.borrow().onboarding.as_ref().map_or(0, |o| o.step);
                self.enter_onboarding_step(step.saturating_sub(1));
            }
            OnbSkip => self.finish_onboarding(false),
            OnbFinish => self.finish_onboarding(true),
            OnbDevice(i) => {
                {
                    let mut f = self.form.borrow_mut();
                    if let Some(d) = f.devices.get(i) {
                        f.settings.device_id = Some(d.id.clone());
                        f.meter.tested = false;
                    }
                }
                self.update();
            }
            OnbDefaultDevice => {
                self.form.borrow_mut().settings.device_id = None;
                self.update();
            }
            OnbTest => {
                let f = self.form.borrow();
                if f.meter.state == Activity::Testing {
                    drop(f);
                    (self.callback)(Action::EndTest);
                } else if f.loading {
                    drop(f);
                    self.notice("正在读取输入设备，请稍候再测试。", true);
                } else {
                    let dev = f.settings.device_id.clone();
                    drop(f);
                    (self.callback)(Action::Test(dev));
                    self.notice("正在测试麦克风，请对着麦克风说话…", false);
                }
            }
            OnbRecheckConflict => {
                if let Some(o) = self.form.borrow_mut().onboarding.as_mut() {
                    o.checked_hotkey = false;
                }
                self.enter_onboarding_step(1);
            }
            OnbMode(mode) => {
                self.form.borrow_mut().settings.set_codex_mode(mode);
                self.update();
            }
            OnbSkipTestNext => self.enter_onboarding_step(2),
            _ => {}
        }
    }
}
