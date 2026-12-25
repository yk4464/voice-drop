use std::{
    cell::RefCell,
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use super::*;
use crate::config::{
    AccentColor, DeliveryStrategy, MatchKind, SoundEvent, ThemeMode, builtin_presets,
};
use crate::diag::{DiagItem, DiagReport, DiagStatus};
use crate::library2::{DateFilter, DurationFilter, SortBy};
use crate::model::{AudioFormat, CodexMode};

type Events = Rc<RefCell<Vec<Action>>>;

fn make_window() -> Result<(SettingsWindow, Events)> {
    let events: Events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let mut win = SettingsWindow::new(move |a| sink.borrow_mut().push(a))?;
    unsafe {
        SetWindowLongPtrW(
            win.ui.hwnd,
            GWL_EXSTYLE,
            (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as isize,
        );
        SetWindowPos(
            win.ui.hwnd,
            null_mut(),
            -15000,
            -15000,
            960,
            640,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
    let s = Settings {
        onboarded: true,
        ..Settings::default()
    };
    win.ui.populate(&s, false, sample_rows());
    win.set_devices(vec![
        Device {
            id: "mic-a".into(),
            name: "USB 电容麦克风".into(),
            is_default: true,
        },
        Device {
            id: "mic-b".into(),
            name: "耳机麦克风".into(),
            is_default: false,
        },
    ]);
    win.set_shortcut_state(true, false);
    events.borrow_mut().clear();
    Ok((win, events))
}

fn sample_rows() -> Vec<HistoryRow> {
    let base = chrono::DateTime::from_timestamp(1_765_000_000, 0).unwrap();
    (0..10)
        .map(|i: u32| {
            let trashed = i >= 8;
            HistoryRow {
                id: format!("clip-{i}"),
                label: format!("12-20 10:{:02}:00", 30 - i),
                title: match i {
                    1 => "产品需求评审".into(),
                    2 => "微信语音备忘".into(),
                    3 => "代码发布复盘".into(),
                    _ => String::new(),
                },
                favorite: i == 1 || i == 4,
                format: AudioFormat::ALL[(i as usize) % 4],
                path: PathBuf::from(format!("clip-{i}.m4a")),
                pending: i == 5,
                original: i == 0,
                bytes: 100_000 + u64::from(i) * 250_000,
                duration: Some(Ok(Duration::from_secs(15 + u64::from(i) * 25))),
                tags: match i {
                    0 | 1 => vec!["需求".into(), "会议".into()],
                    2 => vec!["微信".into()],
                    3 => vec!["发布".into()],
                    8 => vec!["废弃".into()],
                    _ => vec!["日常".into()],
                },
                note: if i == 1 {
                    "重点记录交互细节".into()
                } else {
                    String::new()
                },
                target_app: if i.is_multiple_of(2) {
                    "Codex.exe".into()
                } else {
                    "WeChat.exe".into()
                },
                deleted_at: trashed.then(|| base + chrono::TimeDelta::hours(i as i64)),
                created_utc: base + chrono::TimeDelta::minutes((10 - i) as i64 * 5),
                edit_doc: None,
                markers: Vec::new(),
            }
        })
        .collect()
}

fn take_events(ev: &Events) -> Vec<Action> {
    std::mem::take(&mut *ev.borrow_mut())
}

fn studio_row(id: &str) -> HistoryRow {
    HistoryRow {
        id: id.to_string(),
        label: "12-20 11:00:00".into(),
        title: "剪辑演示".into(),
        favorite: false,
        format: AudioFormat::M4a,
        path: PathBuf::from(format!("{id}.m4a")),
        pending: false,
        original: false,
        bytes: 1_200_000,
        duration: Some(Ok(Duration::from_secs(20))),
        tags: vec!["灵感".into()],
        note: String::new(),
        target_app: "Codex.exe".into(),
        deleted_at: None,
        created_utc: chrono::Utc::now(),
        edit_doc: None,
        markers: Vec::new(),
    }
}

fn setup_studio(win: &SettingsWindow, events: &Events) {
    let mut rows = sample_rows();
    rows.push(studio_row("clip-s"));
    win.ui.form.borrow_mut().history = rows;
    win.ui.form.borrow_mut().rebuild();
    win.show_history();
    win.ui.open_studio("clip-s".to_string());
    let mut peaks = vec![0.5f32; 2000];
    for p in &mut peaks[300..700] {
        *p = 0.0005;
    }
    for p in &mut peaks[1200..1400] {
        *p = 0.0004;
    }
    win.set_waveform("clip-s", Ok((Duration::from_secs(20), peaks)));
    take_events(events);
}

#[test]
fn theme_modes_and_accents_resolve_real_colors() {
    let dark = ThemePalette::resolve(ThemeMode::Dark, AccentColor::Coral);
    let light = ThemePalette::resolve(ThemeMode::Light, AccentColor::Coral);
    assert!(dark.dark && !light.dark);
    assert_ne!(dark.bg, light.bg);
    assert_ne!(dark.ink, light.ink);
    assert_eq!(dark.accent, 0xff8067);
    let sys = ThemePalette::resolve(ThemeMode::System, AccentColor::Blue);
    assert_eq!(
        sys.dark,
        crate::settings::theme::is_dark_mode(ThemeMode::System)
    );

    let mut accents = std::collections::HashSet::new();
    for ac in AccentColor::ALL {
        accents.insert(ThemePalette::resolve(ThemeMode::Dark, ac).accent);
        assert_ne!(ac.name(), "");
    }
    assert_eq!(accents.len(), 5);
}

#[test]
fn studio_edit_doc_consecutive_cuts_multistep_undo_redo_and_reset() -> Result<()> {
    let (win, events) = make_window()?;
    setup_studio(&win, &events);
    let ui = &win.ui;

    // 连续两次挖除不同的源选区。
    {
        let mut f = ui.form.borrow_mut();
        let s = f.studio.as_mut().unwrap();
        s.range = 0.1..0.2;
    }
    ui.click(Control::DeleteSelectionDoc);
    assert_eq!(ui.form.borrow().studio.as_ref().unwrap().doc.spans.len(), 2);

    {
        let mut f = ui.form.borrow_mut();
        let s = f.studio.as_mut().unwrap();
        s.range = 0.5..0.65;
    }
    ui.click(Control::DeleteSelectionDoc);
    {
        let f = ui.form.borrow();
        let s = f.studio.as_ref().unwrap();
        assert_eq!(s.doc.spans.len(), 3, "两次挖除后应拆成 3 段保留片段");
        assert!(s.doc.base_seconds(20.) < 20. - 4.8);
        assert_eq!(s.undo_docs.len(), 2);
    }

    // 多步撤销/重做基于 EditDoc 快照。
    ui.click(Control::Undo);
    assert_eq!(ui.form.borrow().studio.as_ref().unwrap().doc.spans.len(), 2);
    ui.click(Control::Undo);
    assert_eq!(ui.form.borrow().studio.as_ref().unwrap().doc.spans.len(), 1);
    ui.click(Control::Redo);
    assert_eq!(ui.form.borrow().studio.as_ref().unwrap().doc.spans.len(), 2);

    // 增益、倍速、淡入淡出、清晰人声、提音量与码率快照进同一 undo 栈。
    {
        let mut f = ui.form.borrow_mut();
        f.texts.insert(FieldId::GainDb, "6.5".into());
        f.texts.insert(FieldId::Speed, "1.25".into());
        f.texts.insert(FieldId::SilenceDb, "-45".into());
        f.texts.insert(FieldId::SilenceMinMs, "800".into());
        f.texts.insert(FieldId::SilenceTargetMs, "250".into());
    }
    assert!(ui.apply_studio_numbers());
    ui.click(Control::FadeToggle);
    ui.click(Control::ClearVoiceToggle);
    ui.click(Control::DocBoostToggle);
    ui.click(Control::Bitrate(96));
    {
        let f = ui.form.borrow();
        let d = &f.studio.as_ref().unwrap().doc;
        assert_eq!(d.gain_db, 6.5);
        assert!((d.speed - 1.25).abs() < 1e-6);
        assert!(d.fade && d.clear_voice && d.boost);
        assert_eq!(d.bitrate_kbps, 96);
    }
    // 非法增益不写入、不推入撤销栈。
    {
        ui.form
            .borrow_mut()
            .texts
            .insert(FieldId::GainDb, "30".into());
        assert!(!ui.apply_studio_numbers());
        assert_eq!(ui.form.borrow().studio.as_ref().unwrap().doc.gain_db, 6.5);
    }

    // 重置为原始录音保留标记，且本身可撤销。
    ui.click(Control::AddMarker);
    let undo_before_reset = ui.form.borrow().studio.as_ref().unwrap().undo_docs.len();
    ui.click(Control::ResetToOriginalDoc);
    {
        let f = ui.form.borrow();
        let s = f.studio.as_ref().unwrap();
        assert!(s.doc.is_identity(), "重置后文档应恢复完整原始片段");
        assert_eq!(s.doc.markers.len(), 1, "重置保留标记");
        assert!(s.undo_docs.len() >= undo_before_reset);
    }
    ui.click(Control::Undo);
    assert!(!ui.form.borrow().studio.as_ref().unwrap().doc.is_identity());

    // 导出 Excerpt 始终带显式渲染比例选区；A/B 原始预览不带 edit。
    let sel = ui.form.borrow().studio.as_ref().unwrap().selection();
    assert_eq!(sel.audio.range, 0.0..1.0);
    assert!(
        sel.audio.edit().is_some(),
        "非 identity 剪辑导出必须携带 EditDoc"
    );
    ui.click(Control::AbMode(true));
    {
        let f = ui.form.borrow();
        let s = f.studio.as_ref().unwrap();
        assert!(s.preview_excerpt().edit().is_none());
    }
    take_events(&events);
    // 关闭 Studio 持久化非 identity 的 EditDoc 与标记。
    ui.close_studio();
    let closed = take_events(&events);
    assert!(
        closed
            .iter()
            .any(|a| matches!(a, Action::SetEditDoc(id, Some(_)) if id == "clip-s"))
    );
    Ok(())
}

#[test]
fn studio_silence_shortener_preview_apply_undo_and_wheel_follow() -> Result<()> {
    let (win, events) = make_window()?;
    setup_studio(&win, &events);
    let ui = &win.ui;

    {
        let mut f = ui.form.borrow_mut();
        f.texts.insert(FieldId::SilenceDb, "-45".into());
        f.texts.insert(FieldId::SilenceMinMs, "800".into());
        f.texts.insert(FieldId::SilenceTargetMs, "250".into());
    }
    // 预览模式只画高亮不改文档。
    ui.click(Control::SilencePreviewToggle);
    assert!(ui.form.borrow().studio.as_ref().unwrap().silence_preview);
    assert!(ui.form.borrow().studio.as_ref().unwrap().doc.is_identity());

    ui.click(Control::SilenceApply);
    let before_undo_count;
    {
        let f = ui.form.borrow();
        let s = f.studio.as_ref().unwrap();
        assert!(!s.silence_preview);
        assert!(
            s.doc.spans.iter().any(|sp| sp.silence),
            "应产生 silence=true 的压缩 span"
        );
        assert!(s.doc.output_seconds(20.) < 19.);
        before_undo_count = s.undo_docs.len();
        assert!(before_undo_count >= 1);
    }
    ui.click(Control::SilenceRestore);
    assert!(ui.form.borrow().studio.as_ref().unwrap().doc.is_identity());

    // 滚轮以鼠标指针为锚点：指针下的源时间比例缩放前后不变。
    let track = ui.layout().wave();
    let px = track.x + track.w * 0.63;
    {
        let s = ui.form.borrow().studio.as_ref().unwrap().viewport.clone();
        assert_eq!(s, 0.0..1.0);
    }
    assert!(ui.wheel_wave(px, track.y + 30., 1.5, false, false));
    {
        let f = ui.form.borrow();
        let s = f.studio.as_ref().unwrap();
        let under_ptr = s.fraction((px - track.x) / track.w);
        assert!(
            (under_ptr - 0.63).abs() < 0.0005,
            "指针下时间未保持锚定：{under_ptr}"
        );
    }
    // Shift+滚轮平移。
    assert!(ui.wheel_wave(px, track.y + 30., -1., false, true));

    // 播放光标超出 viewport 时 auto_follow 自动滚屏。
    {
        let mut f = ui.form.borrow_mut();
        let s = f.studio.as_mut().unwrap();
        s.auto_follow = true;
        s.viewport = 0.0..0.2;
        s.ab_original = false;
        s.mark_playback();
    }
    win.set_progress(
        "clip-s",
        Progress {
            position: Duration::from_secs(12),
            duration: Duration::from_secs(24),
            paused: false,
        },
    );
    {
        let f = ui.form.borrow();
        let s = f.studio.as_ref().unwrap();
        assert!(s.cursor >= s.viewport.start && s.cursor <= s.viewport.end);
        assert!(s.viewport.start > 0.);
    }
    Ok(())
}

#[test]
fn studio_markers_crud_navigation_split_and_set_progress() -> Result<()> {
    let (win, events) = make_window()?;
    setup_studio(&win, &events);
    let ui = &win.ui;

    // 光标放到 4 秒处打第一个标记，再改名。
    ui.form.borrow_mut().studio.as_mut().unwrap().cursor = 0.2;
    ui.click(Control::AddMarker);
    let first_id = ui
        .form
        .borrow()
        .studio
        .as_ref()
        .unwrap()
        .selected_marker_id
        .clone()
        .unwrap();
    assert!(ui.commit_marker_name("开场结论"));
    assert_eq!(
        ui.form.borrow().studio.as_ref().unwrap().doc.markers[0].label,
        "开场结论"
    );

    ui.form.borrow_mut().studio.as_mut().unwrap().cursor = 0.4;
    ui.studio_marker_op("add");
    ui.form.borrow_mut().studio.as_mut().unwrap().cursor = 0.8;
    ui.studio_marker_op("add");
    assert_eq!(
        ui.form.borrow().studio.as_ref().unwrap().doc.markers.len(),
        3
    );

    // 上一/下一标记边界不越界。
    ui.form.borrow_mut().studio.as_mut().unwrap().cursor = 0.0;
    ui.studio_marker_op("prev");
    {
        let f = ui.form.borrow();
        let s = f.studio.as_ref().unwrap();
        assert!((s.cursor - 0.2).abs() < 1e-4, "无更早标记时应落在首个标记");
    }
    ui.studio_marker_op("next");
    assert!((ui.form.borrow().studio.as_ref().unwrap().cursor - 0.4).abs() < 1e-4);

    // M 键打标记（直接走 studio_key 分支）。
    ui.form.borrow_mut().studio.as_mut().unwrap().cursor = 0.6;
    assert!(ui.studio_key(VK_M));
    assert_eq!(
        ui.form.borrow().studio.as_ref().unwrap().doc.markers.len(),
        4
    );

    take_events(&events);
    ui.studio_marker_op("split");
    let evs = take_events(&events);
    let split = evs
        .iter()
        .find_map(|a| match a {
            Action::SplitByMarkers(id, ranges) if id == "clip-s" => Some(ranges.clone()),
            _ => None,
        })
        .expect("按标记拆分应发出 Action::SplitByMarkers");
    assert!(split.len() >= 2);
    assert!(split[0].start >= 0.0 && split.last().unwrap().end <= 1.0 + 1e-6);

    // 删除标记与列表点击定位。
    let count_before = ui.form.borrow().studio.as_ref().unwrap().doc.markers.len();
    ui.delete_marker_at(0);
    assert_eq!(
        ui.form.borrow().studio.as_ref().unwrap().doc.markers.len(),
        count_before - 1
    );
    ui.jump_marker_index(0);
    ui.form
        .borrow_mut()
        .studio
        .as_mut()
        .unwrap()
        .selected_marker_id = None;
    let _ = first_id;
    win.set_progress(
        "clip-s",
        Progress {
            position: Duration::from_secs(10),
            duration: Duration::from_secs(20),
            paused: false,
        },
    );
    Ok(())
}

#[test]
fn studio_selection_export_carries_editdoc_and_preserves_old_range_api() -> Result<()> {
    let (win, events) = make_window()?;
    setup_studio(&win, &events);
    let ui = &win.ui;
    {
        let mut f = ui.form.borrow_mut();
        f.studio.as_mut().unwrap().range = 0.2..0.8;
    }
    // 未做 doc 剪辑时选区直接按源区间，兼容老逻辑。
    let s0 = ui.form.borrow().studio.as_ref().unwrap().selection();
    assert_eq!(s0.audio.range, 0.2..0.8);
    assert!(s0.audio.edit().is_none());

    ui.click(Control::DeleteSelectionDoc);
    {
        let f = ui.form.borrow();
        let s = f.studio.as_ref().unwrap();
        assert!(!s.doc.is_identity());
        let sel = s.selection();
        assert!(sel.audio.edit().is_some());
        assert_eq!(sel.audio.range.start, 0.0);
        assert_eq!(sel.audio.range.end, 1.0);
    }
    ui.click(Control::ExportFormat(AudioFormat::Mp3));
    ui.click(Control::CopySelection);
    assert!(take_events(&events)
        .iter()
        .any(|a| matches!(a, Action::CopySelection(sel) if sel.format == AudioFormat::Mp3 && sel.audio.edit().is_some())));
    Ok(())
}

#[test]
fn library_filters_multiselect_and_batch_actions_contract() -> Result<()> {
    let (win, events) = make_window()?;
    let ui = &win.ui;
    ui.click(Control::Nav(Page::History));
    take_events(&events);

    // 多维筛选：标签 + 目标应用 + 格式 + 时长 + 日期 + 排序。
    ui.toggle_tag_filter("需求");
    assert_eq!(ui.form.borrow().list.rows, vec![0, 1]);
    ui.toggle_tag_filter("会议");
    assert_eq!(ui.form.borrow().list.rows, vec![0, 1]);
    ui.toggle_tag_filter("需求");
    assert_eq!(
        ui.form.borrow().list.rows,
        vec![0, 1],
        "移除需求后仍选中会议标签，两行都带会议标签"
    );

    {
        let mut f = ui.form.borrow_mut();
        f.library_query.tags.clear();
        f.library_query.format = Some(AudioFormat::Ogg);
    }
    ui.rebuild_library();
    assert!(
        ui.form
            .borrow()
            .list
            .rows
            .iter()
            .all(|&i| ui.form.borrow().history[i].format == AudioFormat::Ogg)
    );
    {
        let mut f = ui.form.borrow_mut();
        f.library_query.format = None;
        f.library_query.duration = DurationFilter::Under30s;
        f.library_query.sort = SortBy::SizeAsc;
    }
    ui.rebuild_library();
    {
        let f = ui.form.borrow();
        assert!(!f.list.rows.is_empty());
        assert!(
            f.list
                .rows
                .iter()
                .all(|&i| f.history[i].duration_secs().unwrap() < 30.)
        );
        let sizes: Vec<u64> = f.list.rows.iter().map(|&i| f.history[i].bytes).collect();
        let mut sorted = sizes.clone();
        sorted.sort();
        assert_eq!(sizes, sorted);
    }
    {
        let mut f = ui.form.borrow_mut();
        f.library_query.duration = DurationFilter::Any;
        f.library_query.date = DateFilter::Last30Days;
        f.library_query.sort = SortBy::TimeDesc;
    }
    ui.rebuild_library();
    // 清除日期限制以便固定时间戳样本稳定断言。
    {
        let mut f = ui.form.borrow_mut();
        f.library_query.date = DateFilter::All;
    }
    ui.rebuild_library();
    take_events(&events);

    // 多选状态机：普通切换、Ctrl 追加、Shift 范围连选。
    ui.clear_selection();
    ui.select_row(0, false, false);
    assert_eq!(ui.form.borrow().selected_ids.len(), 1);
    ui.select_row(2, true, false);
    assert_eq!(ui.form.borrow().selected_ids.len(), 2);
    ui.select_row(5, false, true);
    {
        let f = ui.form.borrow();
        let expected: BTreeSet<String> = f.list.rows[0..=5]
            .iter()
            .map(|&i| f.history[i].id.clone())
            .collect();
        assert_eq!(
            f.selected_ids, expected,
            "Shift 范围连选应选中锚点到当前行之间所有行"
        );
    }

    let ids = ui.form.borrow().selected_ids_vec();
    ui.click(Control::BatchFav(true));
    ui.click(Control::BatchFav(false));
    {
        let mut f = ui.form.borrow_mut();
        f.texts.insert(FieldId::BatchTags, "重点, 复盘".into());
    }
    assert!(ui.apply_batch_tags());
    ui.click(Control::BatchExport);
    assert!(ui.batch_merge());
    ui.click(Control::BatchTrash);
    let evs = take_events(&events);
    assert!(
        evs.iter()
            .any(|a| matches!(a, Action::BatchFavorite(b, true) if b == &ids))
    );
    assert!(
        evs.iter()
            .any(|a| matches!(a, Action::BatchFavorite(b, false) if b == &ids))
    );
    assert!(evs.iter().any(|a| matches!(a, Action::BatchAddTags(b, tags) if b == &ids && tags == &vec!["重点".to_string(), "复盘".to_string()])));
    assert!(
        evs.iter()
            .any(|a| matches!(a, Action::Choose(Picker::BatchExportFolder(b, _, _)) if b == &ids))
    );
    assert!(
        evs.iter()
            .any(|a| matches!(a, Action::BatchMerge(b) if b == &ids))
    );
    assert!(
        evs.iter()
            .any(|a| matches!(a, Action::BatchTrash(b) if b == &ids))
    );

    // 非法标签不发出批量打标签动作。
    {
        ui.form
            .borrow_mut()
            .texts
            .insert(FieldId::BatchTags, "含,分隔,重复,超额".to_string());
        // 标签本身不含逗号可成功，改成单个标签超长验证失败分支。
        ui.form.borrow_mut().texts.insert(
            FieldId::BatchTags,
            "这是一个超过二十个字符限制的标签名称一二三四五".to_string(),
        );
    }
    assert!(!ui.apply_batch_tags());
    assert!(
        !take_events(&events)
            .iter()
            .any(|a| matches!(a, Action::BatchAddTags(..)))
    );

    // 最近删除视图与二次确认彻底删除/清空。
    ui.click(Control::ToggleTrash);
    assert!(ui.form.borrow().library_query.in_trash);
    assert_eq!(ui.form.borrow().list.rows.len(), 2);
    assert!(
        ui.form
            .borrow()
            .list
            .rows
            .iter()
            .all(|&i| ui.form.borrow().history[i].deleted_at.is_some())
    );
    take_events(&events);
    ui.select_row(0, false, false);
    assert!(ui.restore_batch());
    assert!(matches!(
        take_events(&events).as_slice(),
        [Action::RestoreBatch(_)]
    ));
    ui.select_row(1, false, false);
    assert!(!ui.purge_batch());
    assert!(take_events(&events).is_empty());
    assert!(ui.purge_batch());
    assert!(matches!(
        take_events(&events).as_slice(),
        [Action::PurgeBatch(_)]
    ));
    assert!(!ui.empty_trash());
    assert!(ui.empty_trash());
    assert!(matches!(
        take_events(&events).as_slice(),
        [Action::EmptyTrash]
    ));

    // 单条标签/备注原生编辑模态保存。
    ui.open_meta_modal("clip-1".to_string());
    assert!(ui.form.borrow().meta_modal.is_some());
    ui.form
        .borrow_mut()
        .texts
        .insert(FieldId::RowTags, "中文标签, 测试".into());
    ui.form
        .borrow_mut()
        .texts
        .insert(FieldId::RowNote, "中文备注内容".into());
    assert!(ui.meta_save_all());
    assert!(ui.form.borrow().meta_modal.is_none());
    let meta_ev = take_events(&events);
    assert!(meta_ev.iter().any(|a| matches!(a, Action::SetTags(id, t) if id == "clip-1" && t.contains(&"中文标签".to_string()))));
    assert!(
        meta_ev
            .iter()
            .any(|a| matches!(a, Action::SetNote(id, n) if id == "clip-1" && n == "中文备注内容"))
    );
    Ok(())
}

#[test]
fn native_editor_pool_reuses_hwnds_without_cross_field_bleed_and_chinese_text() -> Result<()> {
    let (win, events) = make_window()?;
    let ui = &win.ui;
    win.show_history();
    take_events(&events);

    // History 批量标签字段输入中文 -> EN_CHANGE 实时写入对应 FieldId。
    let slot_batch = ui
        .layout()
        .editor_fields
        .iter()
        .position(|&f| f == Some(FieldId::BatchTags))
        .expect("History 应有批量标签编辑器");
    let hwnd_batch = ui.editors[slot_batch];
    native::set_text(hwnd_batch, "中文标签A, 标签B");
    assert_eq!(
        ui.form
            .borrow()
            .texts
            .get(&FieldId::BatchTags)
            .map(String::as_str),
        Some("中文标签A, 标签B")
    );
    assert_eq!(ui.form.borrow().list.query, "");

    // 切到 Delivery 规则页，池槽位重新绑定到规则字段，批量标签草稿不被覆盖成规则值。
    ui.click(Control::Nav(Page::Delivery));
    ui.new_rule();
    let slot_name = ui
        .layout()
        .editor_fields
        .iter()
        .position(|&f| f == Some(FieldId::RuleName))
        .expect("Delivery 应有规则名称编辑器");
    native::set_text(ui.editors[slot_name], "微信专属规则");
    assert_eq!(
        ui.form
            .borrow()
            .texts
            .get(&FieldId::RuleName)
            .map(String::as_str),
        Some("微信专属规则")
    );
    // 切回 History，批量标签草稿仍为原值（池复用不串字段）。
    ui.click(Control::Nav(Page::History));
    let text_now = field_default_text_of(ui, FieldId::BatchTags);
    assert_eq!(text_now, "中文标签A, 标签B");
    assert_eq!(
        ui.form
            .borrow()
            .texts
            .get(&FieldId::RuleName)
            .map(String::as_str),
        Some("微信专属规则")
    );
    take_events(&events);
    Ok(())
}

fn field_default_text_of(ui: &Ui, field: FieldId) -> String {
    crate::settings::actions_v2::field_default_text(&ui.form.borrow(), field)
}

#[test]
fn profiles_crud_validation_and_delivery_overrides() -> Result<()> {
    let (win, events) = make_window()?;
    let ui = &win.ui;
    ui.click(Control::Nav(Page::Delivery));

    ui.click(Control::RuleNew);
    let count_after_new = ui.form.borrow().settings.profiles.len();
    assert_eq!(count_after_new, 1);

    // 非法 pattern（空匹配内容）报错且不写入 profiles。
    let original_pattern = ui.form.borrow().settings.profiles[0].pattern.clone();
    ui.form
        .borrow_mut()
        .texts
        .insert(FieldId::RulePattern, "   ".into());
    assert!(!ui.apply_rule(false));
    assert_eq!(
        ui.form.borrow().settings.profiles[0].pattern,
        original_pattern
    );
    assert!(ui.form.borrow().warning);
    assert!(
        !take_events(&events)
            .iter()
            .any(|a| matches!(a, Action::Save(..)))
    );

    // 合法字段与覆盖策略写入内存 profiles。
    {
        let mut f = ui.form.borrow_mut();
        f.texts.insert(FieldId::RuleName, "微信规则".into());
        f.texts.insert(FieldId::RulePattern, "WeChat.exe".into());
        f.texts.insert(FieldId::RuleMaxSecs, "120".into());
        f.texts.insert(FieldId::RuleMaxMb, "25".into());
    }
    ui.click(Control::RuleMatchKind(MatchKind::Exe));
    ui.click(Control::RuleStrategy(DeliveryStrategy::ClipboardPaste));
    ui.click(Control::RuleFormat(Some(AudioFormat::Mp3)));
    ui.click(Control::RuleMode(Some(CodexMode::CopyOnly)));
    ui.click(Control::RuleHotkeyToggle);
    assert!(ui.apply_rule(true));
    {
        let f = ui.form.borrow();
        let p = &f.settings.profiles[0];
        assert_eq!(p.name, "微信规则");
        assert_eq!(p.pattern, "WeChat.exe");
        assert_eq!(p.max_seconds, 120);
        assert_eq!(p.max_bytes, 25 * 1_048_576);
        assert_eq!(p.format, Some(AudioFormat::Mp3));
        assert_eq!(p.mode, Some(CodexMode::CopyOnly));
        assert!(p.hotkey_disabled);
        assert!(f.settings.validate().is_ok());
    }
    assert!(
        take_events(&events)
            .iter()
            .any(|a| matches!(a, Action::Save(s, false) if s.profiles.len() == 1))
    );

    ui.click(Control::RuleBuiltinMenu); // 无命中菜单锚点时安全忽略，不崩溃
    ui.add_builtin_rule_at(0);
    assert_eq!(ui.form.borrow().settings.profiles.len(), 2);
    assert!(
        ui.form.borrow().settings.validate().is_ok(),
        "内置模板重复 id 自动去重"
    );
    ui.click(Control::RuleDelete);
    assert_eq!(ui.form.borrow().settings.profiles.len(), 1);
    Ok(())
}

#[test]
fn presets_hotkeys_and_theme_settings_validation() -> Result<()> {
    let (win, events) = make_window()?;
    let ui = &win.ui;
    ui.click(Control::Nav(Page::Preferences));

    // 主题与强调色立即反映在布局调色板。
    ui.click(Control::Theme(ThemeMode::Light));
    ui.click(Control::Accent(AccentColor::Blue));
    assert!(!ui.layout().pal.dark);
    assert_eq!(ui.layout().pal.accent, AccentColor::Blue.rgb());
    ui.click(Control::Theme(ThemeMode::Dark));
    assert!(ui.layout().pal.dark);

    // 导出预设新增、编辑校验、删除、恢复内置。
    let base_presets = ui.form.borrow().settings.export_presets.len();
    ui.click(Control::PresetNew);
    assert_eq!(
        ui.form.borrow().settings.export_presets.len(),
        base_presets + 1
    );
    ui.form
        .borrow_mut()
        .texts
        .insert(FieldId::PresetSpeed, "5.0".into());
    assert!(!ui.apply_preset_fields(false));
    {
        let mut f = ui.form.borrow_mut();
        f.texts.insert(FieldId::PresetName, "团队快速语音".into());
        f.texts.insert(FieldId::PresetSpeed, "1.15".into());
        f.texts.insert(FieldId::PresetDb, "-48".into());
        f.texts.insert(FieldId::PresetMinMs, "900".into());
        f.texts.insert(FieldId::PresetTargetMs, "300".into());
    }
    assert!(ui.apply_preset_fields(true));
    assert!(take_events(&events).iter().any(|a| matches!(a, Action::Save(s, false) if s.export_presets.iter().any(|p| p.name == "团队快速语音" && (p.speed - 1.15).abs() < 1e-6))));
    ui.click(Control::PresetDelete);
    assert_eq!(ui.form.borrow().settings.export_presets.len(), base_presets);
    ui.click(Control::PresetResetBuiltin);
    assert_eq!(ui.form.borrow().settings.export_presets, builtin_presets());

    // 快捷键冲突不写入：把 Mix 绑成与主热键相同。
    let main_key = ui.form.borrow().settings.hotkey;
    assert!(!ui.try_assign_hotkey(HotkeySlot::Mix, main_key));
    assert!(ui.form.borrow().settings.hotkeys.mix != Some(main_key));
    assert_eq!(ui.form.borrow().settings.hotkey, main_key);
    assert!(ui.form.borrow().message.contains("冲突") || ui.form.borrow().message.contains("相同"));

    // 7 个可选快捷键均可清空为 None，主热键不可清空。
    ui.clear_hotkey(HotkeySlot::Marker);
    assert_eq!(ui.form.borrow().settings.hotkeys.marker, None);
    ui.clear_hotkey(HotkeySlot::Main);
    assert_eq!(ui.form.borrow().settings.hotkey, main_key);

    // 可选项绑新键成功，随后 footer 保存 emit Action::Save；人为制造冲突后保存拦截。
    assert!(ui.try_assign_hotkey(
        HotkeySlot::Studio,
        Shortcut {
            key: 0x70,
            modifiers: 2
        }
    ));
    assert!(ui.form.borrow().settings.hotkeys.studio.is_some());
    ui.save();
    assert!(
        take_events(&events)
            .iter()
            .any(|a| matches!(a, Action::Save(..)))
    );
    ui.form.borrow_mut().settings.hotkeys.pause_all = Some(main_key);
    take_events(&events);
    ui.save();
    assert!(
        !take_events(&events)
            .iter()
            .any(|a| matches!(a, Action::Save(..)))
    );
    assert!(ui.form.borrow().warning);
    Ok(())
}

#[test]
fn sound_settings_toggles_preview_and_queue_diagnostics_contract() -> Result<()> {
    let (mut win, events) = make_window()?;
    {
        let ui = &win.ui;
        ui.click(Control::Nav(Page::Preferences));
        ui.click(Control::SoundEnabled);
        assert!(ui.form.borrow().settings.sound.enabled);
        ui.click(Control::SoundEventToggle(SoundEvent::Alert));
        assert_eq!(
            ui.form.borrow().settings.sound.events.get("alert"),
            Some(&false)
        );
        ui.click(Control::SoundPreview(SoundEvent::Start));
        assert!(take_events(&events).is_empty());
    }
    win.set_queue_status(0, 0, 0, "");
    draw_frame_only(&win.ui, 96, 960, 640)?;
    assert!(win.ui.control_area(Control::RetryQueue).is_none());
    win.set_queue_status(1, 2, 3, "转码中");
    draw_frame_only(&win.ui, 96, 960, 640)?;
    assert!(win.ui.control_area(Control::RetryQueue).is_some());
    win.ui.click(Control::RetryQueue);
    assert!(matches!(
        take_events(&events).as_slice(),
        [Action::RetryFailedJobs]
    ));
    win.set_queue_status(0, 0, 0, "");
    draw_frame_only(&win.ui, 96, 960, 640)?;
    assert!(win.ui.control_area(Control::RetryQueue).is_none());

    // 诊断报告与模拟投递。
    let report = DiagReport {
        items: vec![
            DiagItem {
                id: "mic",
                name: "麦克风权限与设备".into(),
                status: DiagStatus::Ok,
                detail: "检测到 2 个可用麦克风设备。".into(),
                fix: "无需处理。".into(),
            },
            DiagItem {
                id: "disk",
                name: "磁盘剩余空间".into(),
                status: DiagStatus::Warn,
                detail: "剩余空间约 800 MB，低于建议阈值。".into(),
                fix: "建议清理「最近删除」或迁移录音目录。".into(),
            },
            DiagItem {
                id: "hk",
                name: "全局快捷键冲突".into(),
                status: DiagStatus::Error,
                detail: "快捷键 Ctrl+Alt+M 已被其他软件注册。".into(),
                fix: "请在偏好设置中更换主热键。".into(),
            },
        ],
        elapsed_ms: 42,
    };
    win.set_diagnostics(&report);
    assert_eq!(win.ui.form.borrow().page, Page::Diagnostics);
    assert!(win.ui.form.borrow().diag_report.is_some());
    win.ui
        .form
        .borrow_mut()
        .texts
        .insert(FieldId::SimTarget, "WeChat.exe".into());
    win.ui.click(Control::SimulateDelivery);
    assert!(
        take_events(&events)
            .iter()
            .any(|a| matches!(a, Action::SimulateDelivery(t) if t == "WeChat.exe"))
    );
    win.set_diag_text("目标：微信\n投递策略：文件剪贴板粘贴\n热键：允许");
    assert!(win.ui.form.borrow().diag_text.contains("剪贴板"));
    take_events(&events);
    win.ui.click(Control::RunDiagnostics);
    assert!(
        take_events(&events)
            .iter()
            .any(|a| matches!(a, Action::RunDiagnostics))
    );

    let (ok, bad) = crate::settings::actions_v2::filter_audio_paths(vec![
        PathBuf::from("a.WAV"),
        PathBuf::from("b.M4A"),
        PathBuf::from("c.mp3"),
        PathBuf::from("d.OGG"),
        PathBuf::from("e.flac"),
        PathBuf::from("f.txt"),
    ]);
    assert_eq!(ok.len(), 4);
    assert_eq!(bad.len(), 2);

    let history_len_before = win.ui.form.borrow().history.len();
    let mut imported = win.ui.form.borrow().settings.clone();
    imported.format = AudioFormat::Wav;
    imported.accent = AccentColor::Violet;
    win.apply_imported_settings(&imported);
    assert_eq!(win.ui.form.borrow().settings.format, AudioFormat::Wav);
    assert_eq!(
        win.ui.form.borrow().history.len(),
        history_len_before,
        "导入配置不能清空录音列表"
    );
    Ok(())
}

#[test]
fn palette_keyboard_mouse_actions_and_modal_isolation() -> Result<()> {
    let (win, events) = make_window()?;
    let ui = &win.ui;

    win.toggle_palette();
    assert!(win.is_palette_open() && ui.is_palette_open());
    assert_eq!(ui.form.borrow().palette.as_ref().unwrap().query(), "");
    // 原生输入框获得焦点并同步查询词。
    assert_eq!(unsafe { GetFocus() }, ui.editors[PALETTE_EDIT]);
    win.set_palette_query("主题");
    assert!(ui.form.borrow().palette.as_ref().unwrap().query() == "主题");

    // 重绘后模态下只存在面板条目的命中区域，底层按钮无法穿透点击。
    draw_frame_only(ui, 96, 900, 640)?;
    {
        let hits = ui.hits.borrow();
        assert!(!hits.is_empty());
        assert!(hits.iter().all(|h| matches!(
            h.control,
            Control::PaletteItem(_) | Control::Field(FieldId::PaletteQuery)
        )));
    }

    // 清空查询保证候选充足，键盘导航选择后发 PaletteCommand 并关闭面板。
    win.set_palette_query("");
    let first_action_len = ui.form.borrow().palette.as_ref().unwrap().len();
    assert!(first_action_len > 5);
    let selected_before = ui.form.borrow().palette.as_ref().unwrap().selected_index();
    ui.palette_key(VK_DOWN);
    assert_eq!(
        ui.form.borrow().palette.as_ref().unwrap().selected_index(),
        selected_before + 1
    );
    ui.palette_key(VK_PRIOR);
    ui.palette_key(VK_NEXT);
    take_events(&events);
    ui.palette_key(VK_RETURN);
    assert!(!win.is_palette_open());
    let evs = take_events(&events);
    assert_eq!(
        evs.iter()
            .filter(|a| matches!(a, Action::PaletteCommand(_)))
            .count(),
        1,
        "执行一次命令应恰好透传一个 PaletteCommand：{evs:?}"
    );

    // Esc 与再次 toggle 关闭，关闭不改动本地 settings。
    let settings_before = ui.form.borrow().settings.clone();
    win.toggle_palette();
    assert!(win.is_palette_open());
    win.set_palette_query("深色");
    ui.palette_key(VK_ESCAPE);
    assert!(!win.is_palette_open());
    assert_eq!(ui.form.borrow().settings, settings_before);

    // 鼠标点击第 2 条执行。
    win.toggle_palette();
    win.set_palette_query("");
    ui.click(Control::PaletteItem(1));
    assert!(!win.is_palette_open());
    assert!(
        take_events(&events)
            .iter()
            .any(|a| matches!(a, Action::PaletteCommand(_)))
    );

    // 全局 open_palette_page 辅助方法覆盖 5 个页面枚举。
    win.open_palette_page(crate::palette::PalettePage::Diagnostics);
    assert_eq!(ui.form.borrow().page, Page::Diagnostics);
    win.open_palette_page(crate::palette::PalettePage::Record);
    assert_eq!(ui.form.borrow().page, Page::Record);
    Ok(())
}

#[test]
fn onboarding_three_steps_skip_finish_and_open_studio_clip() -> Result<()> {
    let (win, events) = make_window()?;
    let ui = &win.ui;

    ui.start_onboarding();
    assert!(ui.form.borrow().onboarding.is_some());
    assert_eq!(ui.form.borrow().page, Page::Record);
    ui.click(Control::OnbDevice(1));
    assert_eq!(
        ui.form.borrow().settings.device_id.as_deref(),
        Some("mic-b")
    );
    ui.click(Control::OnbTest);
    assert!(
        take_events(&events)
            .iter()
            .any(|a| matches!(a, Action::Test(_)))
    );
    win.set_activity(Activity::Testing, false);
    win.level(Duration::from_secs(1), 0.5);
    ui.click(Control::OnbTest); // 再次点击停止测试
    assert!(
        take_events(&events)
            .iter()
            .any(|a| matches!(a, Action::EndTest))
    );
    win.set_activity(Activity::Idle, false);

    ui.click(Control::OnbNext); // 第 2 步
    assert_eq!(ui.form.borrow().onboarding.as_ref().unwrap().step, 1);
    assert!(ui.form.borrow().onboarding.as_ref().unwrap().checked_hotkey);
    ui.click(Control::OnbSkipTestNext); // 第 3 步
    assert_eq!(ui.form.borrow().onboarding.as_ref().unwrap().step, 2);
    ui.click(Control::OnbMode(CodexMode::CopyOnly));
    assert_eq!(ui.form.borrow().settings.codex_mode(), CodexMode::CopyOnly);
    ui.click(Control::OnbFinish);
    assert!(ui.form.borrow().onboarding.is_none());
    assert!(ui.form.borrow().settings.onboarded);
    assert!(
        take_events(&events)
            .iter()
            .any(|a| matches!(a, Action::Save(s, false) if s.onboarded && s.copy_only))
    );

    // 跳过引导同样持久化 onboarded=true。
    win.show_onboarding();
    assert!(ui.form.borrow().onboarding.is_some());
    ui.click(Control::OnbSkip);
    assert!(ui.form.borrow().settings.onboarded && ui.form.borrow().onboarding.is_none());
    assert!(
        take_events(&events)
            .iter()
            .any(|a| matches!(a, Action::Save(s, false) if s.onboarded))
    );

    // 外部 open_studio_clip 直接打开指定录音并确保窗口显示。
    win.open_studio_clip("clip-1");
    assert!(win.is_visible());
    assert!(win.in_studio());
    assert_eq!(ui.form.borrow().studio.as_ref().unwrap().id, "clip-1");
    Ok(())
}

// ---- 离屏位图渲染与 PNG 预览导出 ----

fn draw_frame_only(ui: &Ui, dpi: u32, width: i32, height: i32) -> Result<(Vec<u8>, i32, i32, f64)> {
    ui.dpi(dpi);
    let w = ui.px(width as f32);
    let h = ui.px(height as f32);
    {
        let mut f = ui.form.borrow_mut();
        f.motion = None;
        f.message.clear();
    }
    unsafe {
        SetWindowLongPtrW(
            ui.hwnd,
            GWL_EXSTYLE,
            (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as isize,
        );
        assert_ne!(
            SetWindowPos(
                ui.hwnd,
                null_mut(),
                -15000,
                -15000,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            ),
            0
        );
        ui.update();
        let dc = CreateCompatibleDC(null_mut());
        assert!(!dc.is_null());
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        assert!(!bitmap.is_null() && !bits.is_null());
        let old = SelectObject(dc, bitmap);
        let full = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        ui.paint(dc, w, h, full)?;
        // 合成原生 EDIT 客户区文字（GDI 在 32 位 DIB 上会把 alpha 写成 0，因此下面导出时忽略 alpha）。
        let pal = ThemePalette::resolve(
            ui.form.borrow().settings.theme,
            ui.form.borrow().settings.accent,
        );
        let brush = CreateSolidBrush(crate::settings::theme::to_colorref(pal.input_bg));
        for edit in ui.editors {
            if IsWindowVisible(edit) != 0 {
                let mut p = POINT::default();
                ClientToScreen(edit, &mut p);
                ScreenToClient(ui.hwnd, &mut p);
                let mut cr = RECT::default();
                GetClientRect(edit, &mut cr);
                let rc = RECT {
                    left: p.x,
                    top: p.y,
                    right: p.x + cr.right,
                    bottom: p.y + cr.bottom,
                };
                FillRect(dc, &rc, brush);
                let mut s = native::text(edit);
                let mut fg = pal.ink;
                if s.is_empty() {
                    let slot = ui.editors.iter().position(|&e| e == edit).unwrap_or(0);
                    let field = ui.layout().editor_fields[slot].or_else(|| fixed_field(slot));
                    if let Some(f) = field {
                        s = field_cue(f).to_string();
                        fg = pal.sub;
                    }
                }
                if !s.is_empty() {
                    let mut wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
                    SetBkMode(dc, TRANSPARENT as i32);
                    SetTextColor(dc, crate::settings::theme::to_colorref(fg));
                    SelectObject(dc, ui.font.get());
                    let mut tr = RECT {
                        left: rc.left + 2,
                        top: rc.top,
                        right: (rc.right - 2).max(rc.left + 4),
                        bottom: rc.bottom,
                    };
                    DrawTextW(
                        dc,
                        wide.as_mut_ptr(),
                        -1,
                        &mut tr,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                    );
                }
            }
        }
        DeleteObject(brush);
        GdiFlush();
        let pix = std::slice::from_raw_parts(bits.cast::<u8>(), (w * h * 4) as usize).to_vec();
        SelectObject(dc, old);
        DeleteObject(bitmap);
        DeleteDC(dc);
        ShowWindow(ui.hwnd, SW_HIDE);

        // 汇总平均亮度（BGRA 字节序转 RGB，忽略 GDI 清零的 alpha 通道）。
        let mut sum = 0f64;
        for px in pix.as_chunks::<4>().0.iter() {
            let (b, g, r) = (px[0] as f64, px[1] as f64, px[2] as f64);
            sum += 0.299 * r + 0.587 * g + 0.114 * b;
        }
        let avg = sum / ((w * h) as f64);

        // 所有可见 hit 区域必须在逻辑客户区范围内且尺寸合法。
        let logical_w = width as f32;
        let logical_h = height as f32;
        for hit in ui.hits.borrow().iter() {
            let r = hit.area;
            assert!(
                r.w > 0. && r.h > 0.,
                "{:?} 命中区域尺寸非法：{:?}",
                hit.control,
                r
            );
            assert!(
                r.x >= -0.01
                    && r.y >= -0.01
                    && r.x + r.w <= logical_w + 0.5
                    && r.y + r.h <= logical_h + 0.5,
                "控件 {:?} 超出客户区（{logical_w}×{logical_h}）：{:?}",
                hit.control,
                r
            );
        }
        Ok((pix, w, h, avg))
    }
}

fn save_png(dir: &Path, name: &str, w: i32, h: i32, bgra: &[u8]) -> Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let path = dir.join(format!("{name}.png"));
    let file = fs::File::create(&path)?;
    let mut enc = png::Encoder::new(file, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgb);
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for px in bgra.as_chunks::<4>().0.iter() {
        rgb.extend_from_slice(&[px[2], px[1], px[0]]);
    }
    enc.write_header()?.write_image_data(&rgb)?;
    Ok(path)
}

#[test]
fn offscreen_png_previews_dark_light_dpi_and_hit_bounds() -> Result<()> {
    let (win, events) = make_window()?;
    let ui = &win.ui;
    let dir = std::env::temp_dir().join("vd-settings-previews");
    let mut saved = Vec::new();

    let mut snap = |name: &str, dpi: u32, w: i32, h: i32, dark: bool| -> Result<()> {
        let (pix, pw, ph, avg) = draw_frame_only(ui, dpi, w, h)?;
        if dark {
            assert!(avg < 90., "{name} 深色平均亮度应 <90，实际 {avg:.1}");
        } else {
            assert!(avg > 170., "{name} 浅色平均亮度应 >170，实际 {avg:.1}");
        }
        // 非纯色检查：采样颜色桶至少 20 种。
        let mut buckets = std::collections::HashSet::new();
        for px in pix.as_chunks::<4>().0.iter().step_by(97) {
            buckets.insert((px[0] >> 4, px[1] >> 4, px[2] >> 4));
        }
        assert!(buckets.len() > 20, "{name} 画面接近纯色");
        let p = save_png(&dir, name, pw, ph, &pix)?;
        saved.push(p);
        Ok(())
    };

    let mut set_theme = |mode: ThemeMode, accent: AccentColor| {
        {
            let mut f = ui.form.borrow_mut();
            f.settings.theme = mode;
            f.settings.accent = accent;
            f.scroll = 0.;
        }
        ui.hover.set(None);
        ui.focus.set(None);
        ui.update();
    };
    let _ = &mut set_theme;

    // 1. 录音台 深色 Coral 与 浅色 Blue（含多音源/DSP 滚动区 150% DPI）。
    set_theme(ThemeMode::Dark, AccentColor::Coral);
    ui.click(Control::Nav(Page::Record));
    win.set_activity(Activity::Recording, true);
    for i in 0..60 {
        win.level(
            Duration::from_millis(40 * i),
            0.08 + 0.4 * ((i % 9) as f32 / 9.),
        );
    }
    win.dual_level(0.45, 0.28);
    snap("record_dark", 96, 960, 640, true)?;

    set_theme(ThemeMode::Light, AccentColor::Blue);
    win.set_activity(Activity::Idle, false);
    ui.form.borrow_mut().meter.tested = true;
    ui.form.borrow_mut().meter.maximum = 0.42;
    snap("record_light", 96, 960, 640, false)?;

    ui.form.borrow_mut().scroll = 390.;
    ui.update();
    snap("record_audio_dsp_150", 144, 960, 640, false)?;
    assert!(ui.control_area(Control::Dsp(DspFlag::Denoise)).is_some());

    // 2. 投递规则页 深色与浅色（滚动到规则 CRUD 编辑区）。
    set_theme(ThemeMode::Dark, AccentColor::Coral);
    ui.click(Control::Nav(Page::Delivery));
    for i in [6usize, 10, 12] {
        ui.add_builtin_rule_at(i);
    }
    // 滚动到规则列表/编辑区，查找能同时看到规则编辑按钮的偏移。
    let mut chosen = 0.;
    for candidate in (0..2400).step_by(40) {
        ui.form.borrow_mut().scroll = candidate as f32;
        ui.update();
        draw_frame_only(ui, 96, 960, 660)?;
        let name_visible =
            ui.layout().editors.iter().enumerate().any(|(i, r)| {
                r.is_some() && ui.layout().editor_fields[i] == Some(FieldId::RuleName)
            });
        if ui.control_area(Control::RuleApply).is_some() && name_visible {
            chosen = candidate as f32;
            break;
        }
    }
    ui.form.borrow_mut().scroll = chosen;
    ui.update();
    assert!(
        ui.control_area(Control::RuleApply).is_some(),
        "应能滚动到规则编辑按钮"
    );
    snap("delivery_rules_dark", 96, 960, 660, true)?;
    set_theme(ThemeMode::Light, AccentColor::Blue);
    ui.form.borrow_mut().scroll = chosen;
    ui.update();
    snap("delivery_rules_light", 96, 960, 660, false)?;

    // 3. 录音库 2.0 多维筛选/批量栏、浅色筛选态与回收站视图。
    set_theme(ThemeMode::Dark, AccentColor::Coral);
    ui.click(Control::Nav(Page::History));
    ui.form.borrow_mut().library_query.in_trash = false;
    ui.form.borrow_mut().library_query.tags.clear();
    ui.form.borrow_mut().rebuild();
    ui.select_row(0, false, false);
    ui.select_row(2, true, false);
    snap("library_dark", 96, 1000, 660, true)?;

    set_theme(ThemeMode::Light, AccentColor::Blue);
    ui.toggle_tag_filter("需求");
    ui.form.borrow_mut().rebuild();
    snap("library_light", 96, 1000, 660, false)?;
    ui.toggle_tag_filter("需求");

    set_theme(ThemeMode::Dark, AccentColor::Amber);
    ui.click(Control::ToggleTrash);
    assert!(ui.form.borrow().library_query.in_trash);
    snap("library_trash_dark", 96, 1000, 660, true)?;
    ui.click(Control::ToggleTrash);

    // 4. Studio 2.0 波形（挖除带 + 停顿琥珀高亮 + 标记旗标）、标记/预设区与浅色 150% DPI。
    setup_studio(&win, &events);
    {
        let mut f = ui.form.borrow_mut();
        let s = f.studio.as_mut().unwrap();
        s.range = 0.25..0.38;
        s.delete_selection_doc();
        s.apply_silence_shorten(-45., 800, 250);
        s.doc.gain_db = 3.0;
        s.cursor = 0.52;
        s.add_marker("开场").unwrap();
        s.cursor = 0.72;
        s.add_marker("重点结论").unwrap();
        s.cursor = 0.45;
        s.doc.speed = 1.15;
    }
    set_theme(ThemeMode::Dark, AccentColor::Coral);
    snap("studio_wave_dark", 96, 1000, 680, true)?;
    assert!(ui.control_area(Control::Wave).is_some());

    set_theme(ThemeMode::Light, AccentColor::Blue);
    snap("studio_light_150", 144, 1000, 680, false)?;

    // 滚到静音与标记卡片区，使「按标记拆分」与标记行可见。
    let mut marker_scroll = None;
    for candidate in (0..3000).step_by(30) {
        ui.form.borrow_mut().scroll = candidate as f32;
        ui.update();
        draw_frame_only(ui, 96, 1000, 680)?;
        if ui.control_area(Control::SplitMarkers).is_some()
            && ui
                .form
                .borrow()
                .studio
                .as_ref()
                .is_some_and(|s| s.marker_page == 0)
        {
            marker_scroll = Some(candidate as f32);
            break;
        }
    }
    let ms = marker_scroll.expect("应能滚动到标记区");
    set_theme(ThemeMode::Dark, AccentColor::Sage);
    ui.form.borrow_mut().scroll = ms;
    ui.update();
    snap("studio_markers_dark", 96, 1000, 680, true)?;
    assert!(ui.control_area(Control::SplitMarkers).is_some());

    // 滚到底部预设与另存/投递按钮区（直接贴底确保完整卡片可见）。
    ui.form.borrow_mut().scroll = 1e5;
    ui.update();
    let preset_scroll = ui.layout().offset;
    set_theme(ThemeMode::Light, AccentColor::Violet);
    ui.form.borrow_mut().scroll = preset_scroll;
    ui.update();
    snap("studio_presets_light", 96, 1000, 680, false)?;
    assert!(ui.control_area(Control::SaveEditAsNew).is_some());
    ui.close_studio();

    // 5. 偏好设置：多套快捷键、提示音与预设管理。
    set_theme(ThemeMode::Dark, AccentColor::Coral);
    ui.click(Control::Nav(Page::Preferences));
    snap("preferences_hotkeys_dark", 96, 960, 660, true)?;
    let mut pref_sound_scroll = 0.;
    for candidate in (0..2000).step_by(30) {
        ui.form.borrow_mut().scroll = candidate as f32;
        ui.update();
        draw_frame_only(ui, 96, 960, 660)?;
        if ui
            .control_area(Control::SoundPreview(SoundEvent::Success))
            .is_some()
        {
            pref_sound_scroll = candidate as f32;
            break;
        }
    }
    ui.form.borrow_mut().scroll = pref_sound_scroll;
    set_theme(ThemeMode::Light, AccentColor::Sage);
    ui.form.borrow_mut().scroll = pref_sound_scroll;
    ui.update();
    snap("preferences_sound_light", 96, 960, 660, false)?;

    // 6. 诊断页（Ok/Warn/Error 报告与模拟投递结果区）。
    let report = DiagReport {
        items: vec![
            DiagItem {
                id: "mic",
                name: "麦克风权限与设备".into(),
                status: DiagStatus::Ok,
                detail: "检测到 USB 电容麦克风与耳机麦克风，系统麦克风隐私权限已开启。".into(),
                fix: "无需处理。".into(),
            },
            DiagItem {
                id: "disk",
                name: "磁盘剩余空间".into(),
                status: DiagStatus::Warn,
                detail: "录音目录所在磁盘剩余空间约 780 MB，低于 1 GB 建议线。".into(),
                fix: "建议在「发送与存储」迁移录音目录，或进入录音库「最近删除」清理旧文件。"
                    .into(),
            },
            DiagItem {
                id: "hk",
                name: "全局快捷键冲突".into(),
                status: DiagStatus::Error,
                detail: "快捷键 Alt+F12 已被其他常驻软件注册，全局按下时可能无响应。".into(),
                fix: "前往「偏好设置 → 多套快捷键」改绑为 Ctrl+Shift+菜单键或其它空闲组合。".into(),
            },
        ],
        elapsed_ms: 186,
    };
    {
        let mut f = ui.form.borrow_mut();
        f.diag_report = Some(report.clone());
        f.page = Page::Diagnostics;
        f.scroll = 0.;
    }
    win.set_diag_text("目标：WeChat.exe（WeChat）\n格式：M4A\n投递动作：仅复制\n投递策略：文件剪贴板粘贴\n热键状态：允许使用\n安全回退：无法定位输入框时自动复制文件到剪贴板并保留录音。");
    set_theme(ThemeMode::Dark, AccentColor::Coral);
    ui.form.borrow_mut().page = Page::Diagnostics;
    ui.update();
    snap("diag_top_dark", 96, 1000, 680, true)?;
    ui.form.borrow_mut().scroll = 1e5;
    ui.update();
    let sim_scroll = ui.layout().offset;
    set_theme(ThemeMode::Light, AccentColor::Blue);
    ui.form.borrow_mut().scroll = sim_scroll;
    ui.update();
    snap("diag_sim_light", 96, 1000, 680, false)?;
    assert!(ui.control_area(Control::SimulateDelivery).is_some());

    // 7. 首次引导第 1 步（深色）、第 2 步热键验证、第 3 步投递方式（浅色）。
    set_theme(ThemeMode::Dark, AccentColor::Coral);
    ui.start_onboarding();
    win.set_activity(Activity::Testing, false);
    win.level(Duration::from_secs(1), 0.38);
    snap("onboarding_step1_dark", 96, 960, 640, true)?;
    ui.click(Control::OnbNext);
    ui.form
        .borrow_mut()
        .onboarding
        .as_mut()
        .unwrap()
        .hotkey_verified = true;
    snap("onboarding_hotkey_dark", 96, 960, 640, true)?;
    set_theme(ThemeMode::Light, AccentColor::Coral);
    ui.click(Control::OnbSkipTestNext);
    assert_eq!(ui.form.borrow().onboarding.as_ref().unwrap().step, 2);
    snap("onboarding_step3_light", 96, 960, 640, false)?;
    // 关闭引导（测试内直接持久化状态，不依赖主循环）。
    win.set_activity(Activity::Idle, false);
    ui.form.borrow_mut().onboarding = None;
    ui.form.borrow_mut().settings.onboarded = true;
    (ui.callback)(Action::Editing(false));
    ui.update();

    // 8. Ctrl+K 命令面板（深色与浅色 200% DPI）。
    set_theme(ThemeMode::Dark, AccentColor::Coral);
    win.toggle_palette();
    win.set_palette_query("主题");
    let (p1, pw, ph, avg1) = draw_frame_only(ui, 96, 960, 640)?;
    assert!(avg1 < 90.);
    saved.push(save_png(&dir, "palette_dark", pw, ph, &p1)?);
    win.set_palette_query("录音");

    set_theme(ThemeMode::Light, AccentColor::Blue);
    // 面板仍保持打开，设置浅色主题后重算。
    win.set_palette_query("录音");
    let (p2, pw2, ph2, avg2) = draw_frame_only(ui, 192, 960, 640)?;
    assert!(
        avg2 > 170.,
        "浅色命令面板 200% 平均亮度应 >170，实际 {avg2:.1}"
    );
    saved.push(save_png(&dir, "palette_light_200", pw2, ph2, &p2)?);
    win.close_palette();

    let mut paths: Vec<String> = saved
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    paths.sort();
    eprintln!(
        "=== VoiceDrop 设置/剪辑台离屏 PNG 预览目录: {} ===",
        dir.display()
    );
    for p in &paths {
        eprintln!("PNG: {p}");
    }
    assert!(paths.len() >= 20);
    Ok(())
}
