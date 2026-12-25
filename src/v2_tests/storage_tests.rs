use std::fs;
use std::path::Path;

use crate::audio::render::{EditDoc, write_pcm_wav};
use crate::config::{AppProfile, Marker};
use crate::model::{AudioFormat, CodexMode, TalkMode};
use crate::storage::{Clip, Library, Settings};

fn write_test_wav(path: &Path, samples: usize) {
    let pcm: Vec<i16> = (0..samples)
        .map(|i| ((i as f64 * 0.05).sin() * 12_000.0) as i16)
        .collect();
    write_pcm_wav(&pcm, path).unwrap();
}

fn test_settings(root: &Path) -> Settings {
    Settings {
        folder: root.join("Recordings"),
        ..Settings::default()
    }
}

#[test]
fn settings_load_save_bom_and_legacy_onboarded_in_tempdir() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();

    let default_loaded = Settings::load(root).unwrap();
    assert_eq!(default_loaded.folder, root.join("Recordings"));
    assert!(!default_loaded.onboarded);
    assert_eq!(default_loaded.hotkey.key, 0x5d);
    assert_eq!(default_loaded.format, AudioFormat::M4a);
    assert!(
        !root.join("settings.json").exists(),
        "load 默认配置不应主动写盘"
    );

    let mut custom = default_loaded.clone();
    custom.format = AudioFormat::Ogg;
    custom.mode = TalkMode::Toggle;
    custom.folder = root.join("自定义录音目录");
    custom.save(root).unwrap();

    let reloaded = Settings::load(root).unwrap();
    assert_eq!(reloaded, custom);

    // 带 UTF-8 BOM 的 settings.json 可正常读取
    let raw = serde_json::to_vec(&custom).unwrap();
    let mut with_bom = b"\xef\xbb\xbf".to_vec();
    with_bom.extend_from_slice(&raw);
    fs::write(root.join("settings.json"), &with_bom).unwrap();
    assert_eq!(Settings::load(root).unwrap(), custom);

    // 旧版没有 Onboarded 字段的配置升级后视为已完成引导；显式 false 则保留
    let mut value: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    value.as_object_mut().unwrap().remove("Onboarded");
    fs::write(
        root.join("settings.json"),
        serde_json::to_vec(&value).unwrap(),
    )
    .unwrap();
    assert!(Settings::load(root).unwrap().onboarded);

    value["Onboarded"] = serde_json::json!(false);
    fs::write(
        root.join("settings.json"),
        serde_json::to_vec(&value).unwrap(),
    )
    .unwrap();
    assert!(!Settings::load(root).unwrap().onboarded);

    // 损坏 JSON 报错而非静默重置
    fs::write(root.join("settings.json"), b"{ broken json").unwrap();
    assert!(Settings::load(root).is_err());
}

#[test]
fn settings_validate_rules_and_codex_mode_precedence() {
    let tmp = tempfile::tempdir().unwrap();
    let mut s = test_settings(tmp.path());
    assert!(s.validate().is_ok());

    for days in [0, 1, 3, 7, 14, 30, 90] {
        s.keep_days = days;
        assert!(s.validate().is_ok(), "keep_days={days} 应合法");
    }
    for days in [2, 5, 60, 91] {
        s.keep_days = days;
        assert!(s.validate().is_err(), "keep_days={days} 应非法");
    }
    s = test_settings(tmp.path());

    s.restricted = true;
    s.allowed_apps.clear();
    assert!(s.validate().is_err(), "限定应用范围不能为空列表");
    s.restricted = false;
    assert!(s.validate().is_ok(), "非限定模式下空列表合法");

    for bad_app in [
        "foo.txt",
        ".exe",
        "bad/name.exe",
        r"bad\name.exe",
        "bad:name.exe",
        "a b.exe\0",
    ] {
        s.allowed_apps = vec![bad_app.to_string()];
        assert!(
            s.validate().is_err(),
            "allowed_apps 项 {bad_app:?} 应被拒绝"
        );
    }
    s.allowed_apps = vec![
        "Codex".to_string(),
        "codex".to_string(),
        "notepad.exe".to_string(),
        "a.exe".to_string(),
    ];
    assert!(s.validate().is_ok());

    s.device_id = Some("mic\0bad".to_string());
    assert!(s.validate().is_err());
    s = test_settings(tmp.path());

    // 重复 profile id / preset id 拒绝
    let p = AppProfile {
        id: "dup".to_string(),
        name: "规则".to_string(),
        pattern: "a.exe".to_string(),
        ..AppProfile::default()
    };
    s.profiles = vec![p.clone(), p];
    assert!(s.validate().is_err());
    s = test_settings(tmp.path());
    let mut presets = s.export_presets.clone();
    presets.push(presets[0].clone());
    s.export_presets = presets;
    assert!(s.validate().is_err());

    // codex_mode 旧字段优先级：local_only > copy_only > auto_send > Attach
    let mut m = test_settings(tmp.path());
    assert_eq!(m.codex_mode(), CodexMode::Attach);
    m.auto_send = true;
    assert_eq!(m.codex_mode(), CodexMode::Send);
    m.copy_only = true;
    assert_eq!(m.codex_mode(), CodexMode::CopyOnly);
    m.local_only = true;
    assert_eq!(m.codex_mode(), CodexMode::Local);

    for mode in [
        CodexMode::Local,
        CodexMode::CopyOnly,
        CodexMode::Attach,
        CodexMode::Send,
    ] {
        m.set_codex_mode(mode);
        assert_eq!(m.codex_mode(), mode);
    }
}

#[test]
fn settings_parse_apps_normalizes_separators_and_dedups() {
    assert_eq!(
        Settings::parse_apps("codex, A.exe，a.EXE、b.exe；c.EXE\nCodex  , ;"),
        vec!["Codex", "A.exe", "b.exe", "c.EXE"]
    );
    assert!(Settings::parse_apps(" , ， ； \n ").is_empty());
}

#[test]
fn library_metadata_trash_restore_and_reload_in_tempdir() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut lib = Library::load(root).unwrap();
    assert!(lib.items().is_empty());
    assert!(root.join("Pending").is_dir());

    let mut settings = test_settings(root);
    settings.format = AudioFormat::M4a;

    let c1 = Clip::new(&settings);
    let mut c2 = Clip::new(&settings);
    // 保证两条 created_utc 不同时最新判断确定
    c2.created_utc = c1.created_utc + chrono::TimeDelta::seconds(1);

    write_test_wav(&lib.source(&c1), 9_600);
    write_test_wav(&lib.source(&c2), 4_800);
    lib.track(c1.clone()).unwrap();
    lib.track(c2.clone()).unwrap();
    assert_eq!(lib.items().len(), 2);
    assert_eq!(lib.items()[0].id, c2.id, "items 按 created_utc 降序排列");

    let id1 = c1.id.clone();
    let id2 = c2.id.clone();

    // 各字段元数据修改与非法值拒绝（失败不改动原值）
    lib.set_title(&id1, "  季度总结  ").unwrap();
    assert_eq!(
        lib.items().iter().find(|c| c.id == id1).unwrap().title,
        "季度总结"
    );
    assert!(lib.set_title(&id1, "坏\n标题").is_err());
    assert!(lib.set_title(&id1, &"长".repeat(81)).is_err());
    assert_eq!(
        lib.items().iter().find(|c| c.id == id1).unwrap().title,
        "季度总结"
    );

    lib.set_favorite(&id1, true).unwrap();
    lib.set_tags(
        &id1,
        vec![" 需求 ".to_string(), "需求".to_string(), "Bug".to_string()],
    )
    .unwrap();
    assert_eq!(
        lib.items().iter().find(|c| c.id == id1).unwrap().tags,
        vec!["需求".to_string(), "Bug".to_string()]
    );
    assert!(lib.set_tags(&id1, vec!["a,b".to_string()]).is_err());
    assert_eq!(
        lib.items().iter().find(|c| c.id == id1).unwrap().tags.len(),
        2
    );

    lib.set_note(&id1, "  这是备注  ").unwrap();
    assert_eq!(
        lib.items().iter().find(|c| c.id == id1).unwrap().note,
        "这是备注"
    );
    assert!(lib.set_note(&id1, "含\n换行").is_err());
    assert!(lib.set_note(&id1, &"备".repeat(501)).is_err());

    lib.set_target_app(&id1, "  Codex  ").unwrap();
    assert_eq!(
        lib.items().iter().find(|c| c.id == id1).unwrap().target_app,
        "Codex"
    );
    assert!(lib.set_target_app(&id1, &"应".repeat(81)).is_err());

    let mk = |pos: f64| Marker {
        position: pos,
        ..Marker::default()
    };
    lib.set_markers(&id1, vec![mk(5.0), mk(1.0), mk(3.0)])
        .unwrap();
    let positions: Vec<f64> = lib
        .items()
        .iter()
        .find(|c| c.id == id1)
        .unwrap()
        .markers
        .iter()
        .map(|m| m.position)
        .collect();
    assert_eq!(positions, vec![1.0, 3.0, 5.0]);
    assert!(lib.set_markers(&id1, vec![mk(-0.5)]).is_err());
    assert!(lib.set_markers(&id1, vec![mk(1.0); 501]).is_err());

    let mut doc = EditDoc::full();
    doc.gain_db = 3.0;
    lib.set_edit_doc(&id1, Some(doc.clone())).unwrap();
    assert_eq!(
        lib.items().iter().find(|c| c.id == id1).unwrap().edit_doc,
        Some(doc.clone())
    );

    // 批量操作返回受影响条数
    assert_eq!(
        lib.add_tags_many(
            &[id1.clone(), id2.clone()],
            &["团队".to_string(), "需求".to_string()]
        )
        .unwrap(),
        2
    );
    assert_eq!(
        lib.items().iter().find(|c| c.id == id1).unwrap().tags,
        vec!["需求".to_string(), "Bug".to_string(), "团队".to_string()]
    );
    assert_eq!(
        lib.items().iter().find(|c| c.id == id2).unwrap().tags,
        vec!["团队".to_string(), "需求".to_string()]
    );
    assert!(
        lib.add_tags_many(std::slice::from_ref(&id1), &["坏,标签".to_string()])
            .is_err()
    );
    assert_eq!(
        lib.set_favorite_many(&[id1.clone(), id2.clone()], false)
            .unwrap(),
        2
    );
    assert_eq!(
        lib.set_favorite_many(&["不存在的ID".to_string()], true)
            .unwrap(),
        0
    );
    assert!(lib.items().iter().all(|c| !c.favorite));

    // 再次 track 旧快照不会覆盖用户后来做的元数据修改
    let mut stale = c1.clone();
    stale.title = "旧快照标题".to_string();
    lib.track(stale).unwrap();
    let item1 = lib.items().iter().find(|c| c.id == id1).unwrap();
    assert_eq!(item1.title, "季度总结");
    assert_eq!(
        item1.tags,
        vec!["需求".to_string(), "Bug".to_string(), "团队".to_string()]
    );
    assert_eq!(item1.edit_doc, Some(doc.clone()));

    // trash / restore 与持久化重载
    lib.trash(&id2).unwrap();
    assert!(
        lib.items()
            .iter()
            .find(|c| c.id == id2)
            .unwrap()
            .deleted_at
            .is_some()
    );
    assert_eq!(
        lib.latest().map(|c| c.id.as_str()),
        Some(id1.as_str()),
        "latest 应跳过已进回收站的较新条目 c2，返回未删除的 c1"
    );

    let reloaded = Library::load(root).unwrap();
    assert_eq!(reloaded.items().len(), 2);
    let r1 = reloaded.items().iter().find(|c| c.id == id1).unwrap();
    assert_eq!(r1.title, "季度总结");
    assert_eq!(
        r1.tags,
        vec!["需求".to_string(), "Bug".to_string(), "团队".to_string()]
    );
    assert_eq!(r1.markers.len(), 3);
    assert_eq!(r1.edit_doc, Some(doc));

    let mut reloaded = reloaded;
    reloaded.restore(&id2).unwrap();
    assert!(
        reloaded
            .items()
            .iter()
            .find(|c| c.id == id2)
            .unwrap()
            .deleted_at
            .is_none()
    );
    reloaded.trash(&id1).unwrap();
    reloaded.trash(&id2).unwrap();
    assert!(reloaded.latest().is_none(), "全部进回收站后 latest 为 None");
}

#[test]
fn library_load_recovers_orphan_pending_wav_and_ignores_invalid_names() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let _lib = Library::load(root).unwrap(); // 创建 Pending 目录

    let valid_id = "VoiceDrop-20261225-120000-0123456789";
    let wav_path = root.join("Pending").join(format!("{valid_id}.wav"));
    write_test_wav(&wav_path, 9_600);
    let expected_size = fs::metadata(&wav_path).unwrap().len();
    assert!(expected_size > 44);

    // 不符合命名规范的 WAV 不应被当作崩溃遗留录音回收
    write_test_wav(&root.join("Pending").join("notes.wav"), 4_800);

    let lib = Library::load(root).unwrap();
    assert_eq!(lib.items().len(), 1);
    let recovered = lib.items()[0].clone();
    assert_eq!(recovered.id, valid_id);
    assert_eq!(recovered.format, AudioFormat::Wav);
    assert!(recovered.pending);
    assert_eq!(recovered.size, 0);
    assert!(recovered.source_stamp.is_some());
    assert_eq!(recovered.directory, root.join("Recordings"));

    // 恢复出的条目可以直接 track 入库
    let mut lib = lib;
    lib.track(recovered).unwrap();
    assert_eq!(Library::load(root).unwrap().items().len(), 1);
}
