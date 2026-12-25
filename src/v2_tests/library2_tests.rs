use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local, TimeDelta, TimeZone, Utc};
use serde_json::json;

use crate::config::{
    AccentColor, AppProfile, ExportPreset, OverlayStyle, ThemeMode, builtin_presets,
};
use crate::input::Shortcut;
use crate::library2::{
    BUNDLE_KIND, BUNDLE_VERSION, ClipQuery, DateFilter, DurationFilter, SortBy,
    apply_config_bundle, build_storage_report, collect_tags, collect_target_apps, export_bundle,
    parse_bundle, render_name, storage_report, summarize_changes,
};
use crate::model::{AudioFormat, CodexMode};
use crate::storage::{Clip, Settings};

fn clip(id: &str, created_utc: DateTime<Utc>) -> Clip {
    Clip {
        id: id.to_string(),
        directory: PathBuf::from(r"C:\TestRecordings"),
        format: AudioFormat::M4a,
        created_utc,
        title: String::new(),
        favorite: false,
        pending: false,
        size: 1024,
        modified_ticks: 0,
        source_stamp: None,
        tags: Vec::new(),
        note: String::new(),
        target_app: String::new(),
        deleted_at: None,
        markers: Vec::new(),
        edit_doc: None,
    }
}

fn fixed_now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 25, 12, 0, 0)
        .single()
        .unwrap()
}

fn ids(list: &[&Clip]) -> Vec<String> {
    list.iter().map(|c| c.id.clone()).collect()
}

#[test]
fn clip_query_trash_favorite_tags_format_and_app_filters() {
    let now = fixed_now();
    let base = clip("c1", now);

    let normal = base.clone();
    let trash = Clip {
        deleted_at: Some(now - TimeDelta::minutes(5)),
        ..base.clone()
    };

    let q = ClipQuery::default();
    assert!(q.matches(&normal, None, now));
    assert!(!q.matches(&trash, None, now), "普通查询不返回回收站条目");

    let trash_q = ClipQuery {
        in_trash: true,
        ..ClipQuery::default()
    };
    assert!(!trash_q.matches(&normal, None, now));
    assert!(
        trash_q.matches(&trash, None, now),
        "回收站查询只返回已删除条目"
    );

    let fav_q = ClipQuery {
        favorites_only: true,
        ..ClipQuery::default()
    };
    assert!(!fav_q.matches(&normal, None, now));
    assert!(fav_q.matches(
        &Clip {
            favorite: true,
            ..base.clone()
        },
        None,
        now
    ));

    // 多标签 AND 且忽略 ASCII 大小写
    let tagged = Clip {
        tags: vec!["需求".to_string(), "Bug".to_string(), "灵感".to_string()],
        ..base.clone()
    };
    let tag_q = ClipQuery {
        tags: ["需求".to_string(), "bUG".to_string()]
            .into_iter()
            .collect::<BTreeSet<_>>(),
        ..ClipQuery::default()
    };
    assert!(tag_q.matches(&tagged, None, now));
    let missing_tag_q = ClipQuery {
        tags: ["需求".to_string(), "不存在的标签".to_string()]
            .into_iter()
            .collect::<BTreeSet<_>>(),
        ..ClipQuery::default()
    };
    assert!(!missing_tag_q.matches(&tagged, None, now));

    let format_q = ClipQuery {
        format: Some(AudioFormat::Ogg),
        ..ClipQuery::default()
    };
    assert!(!format_q.matches(&tagged, None, now));
    assert!(format_q.matches(
        &Clip {
            format: AudioFormat::Ogg,
            ..base.clone()
        },
        None,
        now
    ));

    // target_app 是忽略大小写的精确相等，不是子串匹配
    let app_clip = Clip {
        target_app: "Code".to_string(),
        ..base.clone()
    };
    assert!(
        ClipQuery {
            target_app: Some("cOdE".to_string()),
            ..ClipQuery::default()
        }
        .matches(&app_clip, None, now)
    );
    assert!(
        !ClipQuery {
            target_app: Some("Cod".to_string()),
            ..ClipQuery::default()
        }
        .matches(&app_clip, None, now)
    );
}

#[test]
fn clip_query_duration_filter_boundaries_and_unknown_duration() {
    let now = fixed_now();
    let c = clip("dur", now);
    let check = |filter: DurationFilter, d: Option<f64>| {
        ClipQuery {
            duration: filter,
            ..ClipQuery::default()
        }
        .matches(&c, d, now)
    };

    assert!(check(DurationFilter::Any, None));
    assert!(check(DurationFilter::Any, Some(500.0)));

    assert!(check(DurationFilter::Under30s, Some(0.0)));
    assert!(check(DurationFilter::Under30s, Some(29.99)));
    assert!(!check(DurationFilter::Under30s, Some(30.0)));
    assert!(!check(DurationFilter::Under30s, None));

    assert!(check(DurationFilter::S30to120s, Some(30.0)));
    assert!(check(DurationFilter::S30to120s, Some(119.999)));
    assert!(!check(DurationFilter::S30to120s, Some(120.0)));
    assert!(!check(DurationFilter::S30to120s, Some(29.999)));
    assert!(!check(DurationFilter::S30to120s, None));

    // 代码中 Over120s 的条件是 d < 120.0 排除，因此 120.0 归入 Over120s
    assert!(check(DurationFilter::Over120s, Some(120.0)));
    assert!(check(DurationFilter::Over120s, Some(600.0)));
    assert!(!check(DurationFilter::Over120s, Some(119.99)));
    assert!(!check(DurationFilter::Over120s, None));
}

#[test]
fn clip_query_date_filters_today_and_relative_windows() {
    let now = Utc
        .with_ymd_and_hms(2026, 12, 25, 12, 0, 0)
        .single()
        .unwrap();
    let today_q = ClipQuery {
        date: DateFilter::Today,
        ..ClipQuery::default()
    };

    // Today 按 Local 时区的自然日比较，用本地零点构造避免时区差异
    let local_today_start = Local
        .with_ymd_and_hms(2026, 12, 25, 0, 0, 0)
        .single()
        .unwrap()
        .with_timezone(&Utc);
    let local_yesterday_end = local_today_start - TimeDelta::seconds(1);
    let local_next_day_start = local_today_start + TimeDelta::days(1);

    assert!(today_q.matches(&clip("t0", local_today_start), None, now));
    assert!(today_q.matches(&clip("t1", now), None, now));
    assert!(!today_q.matches(&clip("t2", local_yesterday_end), None, now));
    assert!(!today_q.matches(&clip("t3", local_next_day_start), None, now));

    let d7 = ClipQuery {
        date: DateFilter::Last7Days,
        ..ClipQuery::default()
    };
    assert!(d7.matches(&clip("w1", now - TimeDelta::days(7)), None, now));
    assert!(!d7.matches(
        &clip("w2", now - TimeDelta::days(7) - TimeDelta::seconds(1)),
        None,
        now
    ));
    assert!(d7.matches(&clip("w3", now), None, now));
    // 代码不拒绝未来时间，只按 < now - days 过滤
    assert!(d7.matches(&clip("w4", now + TimeDelta::days(1)), None, now));

    let d30 = ClipQuery {
        date: DateFilter::Last30Days,
        ..ClipQuery::default()
    };
    assert!(d30.matches(&clip("m1", now - TimeDelta::days(30)), None, now));
    assert!(!d30.matches(
        &clip("m2", now - TimeDelta::days(30) - TimeDelta::seconds(1)),
        None,
        now
    ));
    assert!(
        d30.matches(&clip("m3", now - TimeDelta::days(8)), None, now),
        "8 天前在 30 天范围内"
    );
    assert!(
        !d7.matches(&clip("m3", now - TimeDelta::days(8)), None, now),
        "8 天前超出 7 天范围"
    );

    assert!(
        ClipQuery {
            date: DateFilter::All,
            ..ClipQuery::default()
        }
        .matches(&clip("all", now - TimeDelta::days(365 * 5)), None, now)
    );
}

#[test]
fn clip_query_text_token_and_and_haystack_fields() {
    let now = fixed_now();
    let c = Clip {
        id: "VoiceDrop-abc123".to_string(),
        format: AudioFormat::Ogg,
        title: "产品需求评审".to_string(),
        tags: vec!["重点".to_string()],
        note: "确认排期与预算".to_string(),
        target_app: "SecretApp.exe".to_string(),
        ..clip("placeholder", now)
    };

    let matches_text = |text: &str| {
        ClipQuery {
            text: text.to_string(),
            ..ClipQuery::default()
        }
        .matches(&c, None, now)
    };

    assert!(matches_text("需求 预算"));
    assert!(matches_text("产品 abc123 重点"));
    assert!(!matches_text("需求 不存在词"));
    assert!(matches_text("   ")); // 空分词无过滤条件
    assert!(matches_text("opus")); // format.name() == "Opus"
    assert!(matches_text("OGG")); // extension "ogg"，大小写不敏感
    assert!(!matches_text("m4a"));
    // target_app 不在 haystack（title/id/format/tags/note）内
    assert!(!matches_text("secretapp"));
    assert!(!matches_text("SecretApp.exe"));
}

#[test]
fn filter_and_sort_all_modes_tiebreak_and_unknown_duration_last() {
    let now = fixed_now();
    let t0 = now - TimeDelta::hours(4);
    let t1 = now - TimeDelta::hours(3);
    let t2 = now - TimeDelta::hours(2);
    let t3 = now - TimeDelta::hours(1);

    let a = clip("a", t0);
    let b = clip("b", t1);
    let c = clip("c", t2);
    let d = clip("d", t3);
    let trash = Clip {
        deleted_at: Some(now),
        ..clip("trash", t3 + TimeDelta::minutes(10))
    };
    let entries = [
        (&a, Some(20.0), 300u64),
        (&b, Some(20.0), 100u64),
        (&c, Some(10.0), 200u64),
        (&d, None, 400u64),
        (&trash, Some(1.0), 9999u64),
    ];

    let run = |sort: SortBy| {
        let q = ClipQuery {
            sort,
            ..ClipQuery::default()
        };
        ids(&q.filter_and_sort(&entries, now))
    };

    assert_eq!(run(SortBy::TimeDesc), vec!["d", "c", "b", "a"]);
    assert_eq!(run(SortBy::TimeAsc), vec!["a", "b", "c", "d"]);
    // DurationDesc 中 None 映射为 -1.0 排最后，同值按时间降序回退（b 比 a 新）
    assert_eq!(run(SortBy::DurationDesc), vec!["b", "a", "c", "d"]);
    // DurationAsc 中负值（含 None 映射的 -1.0）映射为 INFINITY 排最后
    assert_eq!(run(SortBy::DurationAsc), vec!["c", "b", "a", "d"]);
    assert_eq!(run(SortBy::SizeDesc), vec!["d", "a", "c", "b"]);
    assert_eq!(run(SortBy::SizeAsc), vec!["b", "c", "a", "d"]);

    // 体积相同时按创建时间降序回退
    let entries_tie_size = [(&a, Some(5.0), 200u64), (&c, Some(5.0), 200u64)];
    let q_desc = ClipQuery {
        sort: SortBy::SizeDesc,
        ..ClipQuery::default()
    };
    assert_eq!(
        ids(&q_desc.filter_and_sort(&entries_tie_size, now)),
        vec!["c", "a"]
    );

    // in_trash = true 时只看回收站条目
    let trash_q = ClipQuery {
        in_trash: true,
        sort: SortBy::TimeDesc,
        ..ClipQuery::default()
    };
    assert_eq!(ids(&trash_q.filter_and_sort(&entries, now)), vec!["trash"]);
}

#[test]
fn collect_tags_counts_sorts_and_includes_trash() {
    let now = fixed_now();
    let clips = vec![
        Clip {
            tags: vec!["需求".into(), "Bug".into()],
            ..clip("1", now)
        },
        Clip {
            tags: vec!["需求".into(), "bug".into()],
            ..clip("2", now)
        },
        Clip {
            tags: vec!["回收标签".into(), "Bug".into()],
            deleted_at: Some(now),
            ..clip("3", now)
        },
    ];
    // 标签键精确区分大小写，回收站标签也计入；同计数按字典序升序
    assert_eq!(
        collect_tags(&clips),
        vec![
            ("Bug".to_string(), 2),
            ("需求".to_string(), 2),
            ("bug".to_string(), 1),
            ("回收标签".to_string(), 1),
        ]
    );
    assert!(collect_tags(&[]).is_empty());
}

#[test]
fn collect_target_apps_excludes_trash_and_blank_dedups_sorts() {
    let now = fixed_now();
    let apps = |app: &str, deleted: bool| Clip {
        target_app: app.to_string(),
        deleted_at: if deleted { Some(now) } else { None },
        ..clip(app, now)
    };
    let clips = vec![
        apps("Codex", false),
        apps("chrome.exe", false),
        apps("codex", false),
        apps("Codex", false),
        apps("   ", false),
        apps("", false),
        apps("TrashApp", true),
    ];
    assert_eq!(
        collect_target_apps(&clips),
        vec![
            "Codex".to_string(),
            "chrome.exe".to_string(),
            "codex".to_string()
        ]
    );
    assert!(collect_target_apps(&[]).is_empty());
}

#[test]
fn render_name_placeholders_sanitization_truncation_and_fallback() {
    let created = Utc.with_ymd_and_hms(2026, 1, 5, 3, 4, 56).single().unwrap();
    let local = created.with_timezone(&Local);
    let ymd = local.format("%Y%m%d").to_string();
    let hm = local.format("%H%M").to_string();
    assert_eq!(ymd.len(), 8);
    assert_eq!(hm.len(), 4);

    assert_eq!(
        render_name(
            "{YYYYMMDD}_{HHmm}_{app}",
            &created,
            "Codex",
            AudioFormat::Ogg,
            "标签",
            "id1"
        ),
        format!("{ymd}_{hm}_Codex")
    );
    assert_eq!(
        render_name(
            "{app}_{format}_{label}_{id}",
            &created,
            "",
            AudioFormat::Ogg,
            "会议",
            "abc"
        ),
        "VoiceDrop_ogg_会议_abc"
    );
    assert_eq!(
        render_name("{app}", &created, "   ", AudioFormat::M4a, "标签", "id"),
        "VoiceDrop"
    );
    assert_eq!(
        render_name(
            "{app}",
            &created,
            "  Codex  ",
            AudioFormat::M4a,
            "标签",
            "id"
        ),
        "Codex"
    );
    // 音频格式替换使用扩展名（小写 m4a 等）
    assert_eq!(
        render_name("{format}", &created, "Codex", AudioFormat::Mp3, "l", "i"),
        "mp3"
    );

    assert_eq!(
        render_name(
            r#"a<b>c:d"e/f\g|h?i*j"#,
            &created,
            "Codex",
            AudioFormat::M4a,
            "l",
            "i"
        ),
        "a-b-c-d-e-f-g-h-i-j"
    );
    // label 里的非法字符在替换后同样被清洗
    assert_eq!(
        render_name(
            "{label}",
            &created,
            "Codex",
            AudioFormat::M4a,
            "需求/排期:2026",
            "i"
        ),
        "需求-排期-2026"
    );

    assert_eq!(
        render_name(
            "  我的录音.  ",
            &created,
            "Codex",
            AudioFormat::M4a,
            "回退",
            "i"
        ),
        "我的录音"
    );
    assert_eq!(
        render_name(
            "名字...",
            &created,
            "Codex",
            AudioFormat::M4a,
            "回退标签",
            "i"
        ),
        "名字"
    );
    assert_eq!(
        render_name(
            "  .  ",
            &created,
            "Codex",
            AudioFormat::M4a,
            "回退标签",
            "i"
        ),
        "回退标签"
    );
    assert_eq!(
        render_name("", &created, "Codex", AudioFormat::M4a, "默认回退", "i"),
        "默认回退"
    );

    let long_label = "字".repeat(100);
    let truncated = render_name(
        "{label}",
        &created,
        "Codex",
        AudioFormat::M4a,
        &long_label,
        "i",
    );
    assert_eq!(truncated.chars().count(), 80);
    assert_eq!(truncated, "字".repeat(80));
}

#[test]
fn storage_report_totals_formats_trash_pending_and_suggestions() {
    let folder = Path::new(r"C:\TestRecordings");
    let now = fixed_now();
    let clips = vec![
        Clip {
            format: AudioFormat::M4a,
            size: 100,
            pending: false,
            ..clip("a", now)
        },
        Clip {
            format: AudioFormat::Ogg,
            size: 200,
            pending: true,
            ..clip("b", now)
        },
        Clip {
            format: AudioFormat::Ogg,
            size: 300,
            pending: false,
            ..clip("c", now)
        },
        Clip {
            format: AudioFormat::Mp3,
            size: 400,
            pending: false,
            ..clip("d", now)
        },
        Clip {
            format: AudioFormat::Wav,
            size: 9999,
            pending: true,
            deleted_at: Some(now),
            ..clip("trash", now)
        },
    ];
    let two_gib = 2 * 1024 * 1024 * 1024u64;
    let report = build_storage_report(&clips, folder, Some(two_gib));
    assert_eq!(report.total_files, 4);
    assert_eq!(report.total_bytes, 1000);
    assert_eq!(report.trash_count, 1);
    assert_eq!(report.trash_bytes, 9999);
    assert_eq!(
        report.pending_count, 1,
        "回收站里的 pending 不计入 pending_count"
    );
    assert_eq!(report.pending_bytes, 200);
    assert_eq!(report.folder, folder);
    assert_eq!(report.free_bytes, Some(two_gib));

    assert_eq!(report.by_format.len(), 3);
    assert_eq!(
        report
            .by_format
            .iter()
            .map(|s| s.format)
            .collect::<Vec<_>>(),
        vec![AudioFormat::M4a, AudioFormat::Ogg, AudioFormat::Mp3]
    );
    assert_eq!(
        report.by_format.iter().map(|s| s.count).collect::<Vec<_>>(),
        vec![1, 2, 1]
    );
    assert_eq!(
        report.by_format.iter().map(|s| s.bytes).collect::<Vec<_>>(),
        vec![100, 500, 400]
    );
    let share_sum: f32 = report.by_format.iter().map(|s| s.share).sum();
    assert!((share_sum - 1.0).abs() < 1e-5);
    assert!((report.by_format[1].share - 0.5).abs() < 1e-6);

    assert_eq!(report.suggestions.len(), 2);
    assert!(
        report
            .suggestions
            .iter()
            .any(|s| s.contains("回收站有 1 条"))
    );
    assert!(
        report
            .suggestions
            .iter()
            .any(|s| s.contains("待处理原始 WAV"))
    );
    assert!(!report.suggestions.iter().any(|s| s.contains("不足 1 GB")));

    // 磁盘剩余空间阈值：严格小于 1 GiB 才提示
    let low = build_storage_report(&[], folder, Some(1024 * 1024 * 1024 - 1));
    assert_eq!(low.suggestions.len(), 1);
    assert!(low.suggestions[0].contains("剩余空间不足 1 GB"));

    let exact_one_gib = build_storage_report(&[], folder, Some(1024 * 1024 * 1024));
    assert_eq!(
        exact_one_gib.suggestions,
        vec!["存储状态健康，无需立即清理。".to_string()]
    );

    let empty = build_storage_report(&[], folder, None);
    assert_eq!(empty.total_files, 0);
    assert_eq!(empty.total_bytes, 0);
    assert!(empty.by_format.is_empty());
    assert_eq!(
        empty.suggestions,
        vec!["存储状态健康，无需立即清理。".to_string()]
    );

    // 真实目录的 storage_report 包装会查询磁盘剩余空间（只读系统调用，不写文件）
    let tmp = tempfile::tempdir().unwrap();
    let live = storage_report(&clips, tmp.path());
    assert_eq!(live.total_files, 4);
    assert_eq!(live.folder, tmp.path());
    assert!(live.free_bytes.is_some_and(|f| f > 0));
}

fn sample_settings(dir: &Path) -> Settings {
    let mut s = Settings {
        folder: dir.join("Recordings"),
        hotkey: Shortcut {
            key: 0x71,
            modifiers: 3,
        },
        onboarded: false,
        ..Settings::default()
    };
    s.hotkeys.studio = Some(Shortcut {
        key: 0x72,
        modifiers: 2,
    });
    s.profiles.push(AppProfile {
        id: "custom-ai".to_string(),
        name: "自定义 AI".to_string(),
        pattern: "my-ai.exe".to_string(),
        format: Some(AudioFormat::Ogg),
        mode: Some(CodexMode::Send),
        ..AppProfile::default()
    });
    s.export_presets = builtin_presets();
    s.theme = ThemeMode::Light;
    s.accent = AccentColor::Amber;
    s.sound.enabled = true;
    s.sound.volume = 0.8;
    s.overlay.style = OverlayStyle::Compact;
    s.overlay.opacity = 0.75;
    s.audio.mic_gain = 1.6;
    s.library_prefs.naming_template = "{YYYYMMDD}_{app}".to_string();
    s.validate().unwrap();
    s
}

#[test]
fn config_bundle_roundtrip_preserves_fields_and_forces_onboarded() {
    let tmp = tempfile::tempdir().unwrap();
    let mut s = sample_settings(tmp.path());
    assert!(!s.onboarded);

    let json = export_bundle(&s).unwrap();
    let parsed = parse_bundle(&json).unwrap();
    s.onboarded = true;
    assert_eq!(
        parsed, s,
        "导出再解析后除 onboarded 强制为 true 外所有字段应完全相等"
    );

    // 带 BOM 和首尾空白的 JSON 也可解析
    assert_eq!(parse_bundle(&format!("\u{feff}\r\n  {json}\n")).unwrap(), s);
}

#[test]
fn parse_bundle_rejects_bad_kind_version_json_and_invalid_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let s = sample_settings(tmp.path());
    let json = export_bundle(&s).unwrap();
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();

    assert!(parse_bundle("这不是 JSON").is_err());
    assert!(parse_bundle("{}").is_err());

    for kind in ["", "OtherApp", "voicedropconfig"] {
        let mut v = value.clone();
        v["Kind"] = json!(kind);
        assert!(parse_bundle(&v.to_string()).is_err(), "Kind={kind} 应拒绝");
    }

    for version in [0u64, 3, 999, u64::from(u32::MAX) + 1] {
        let mut v = value.clone();
        v["Version"] = json!(version);
        assert!(
            parse_bundle(&v.to_string()).is_err(),
            "Version={version} 应拒绝"
        );
    }
    assert_eq!(BUNDLE_KIND, "VoiceDropConfig");
    assert_eq!(BUNDLE_VERSION, 2);

    // Version 1 在支持范围内，可正常解析
    let mut v1 = value.clone();
    v1["Version"] = json!(1);
    assert!(parse_bundle(&v1.to_string()).is_ok());

    // 缺少 Settings 主体
    let mut missing = value.clone();
    missing.as_object_mut().unwrap().remove("Settings");
    assert!(parse_bundle(&missing.to_string()).is_err());

    // 篡改后 validate() 不合法的 settings 必须报错
    let mut bad_folder = value.clone();
    bad_folder["Settings"]["Folder"] = json!("relative/not_absolute");
    assert!(parse_bundle(&bad_folder.to_string()).is_err());

    let mut bad_hotkey = value.clone();
    bad_hotkey["Settings"]["Hotkey"] = json!({"Key": 27, "Modifiers": "None"});
    assert!(parse_bundle(&bad_hotkey.to_string()).is_err());

    let mut dup_presets = value.clone();
    let p0 = dup_presets["Settings"]["ExportPresets"][0].clone();
    dup_presets["Settings"]["ExportPresets"] = json!([p0.clone(), p0]);
    assert!(parse_bundle(&dup_presets.to_string()).is_err());
}

#[test]
fn apply_config_bundle_keeps_folder_and_fills_empty_presets() {
    let tmp = tempfile::tempdir().unwrap();
    let mut current = sample_settings(tmp.path());
    current.folder = tmp.path().join("CurrentFolder");
    let mut incoming = sample_settings(tmp.path());
    incoming.folder = tmp.path().join("IncomingOtherFolder");
    incoming.onboarded = false;
    incoming.export_presets = Vec::new();

    let merged = apply_config_bundle(&current, incoming).unwrap();
    assert_eq!(merged.folder, current.folder, "必须保留当前录音保存目录");
    assert!(merged.onboarded);
    assert_eq!(merged.export_presets, builtin_presets());

    // incoming 自带非空预设时保留 incoming 的
    let mut incoming_keep = sample_settings(tmp.path());
    incoming_keep.export_presets = vec![ExportPreset {
        id: "only-one".to_string(),
        name: "唯一预设".to_string(),
        ..ExportPreset::default()
    }];
    let merged_keep = apply_config_bundle(&current, incoming_keep).unwrap();
    assert_eq!(merged_keep.export_presets.len(), 1);
    assert_eq!(merged_keep.export_presets[0].id, "only-one");

    // 非法 incoming 配置报错
    let mut invalid = sample_settings(tmp.path());
    invalid.keep_days = 13;
    assert!(apply_config_bundle(&current, invalid).is_err());
}

#[test]
fn summarize_changes_reports_diff_lines_or_no_diff_message() {
    let tmp = tempfile::tempdir().unwrap();
    let old = sample_settings(tmp.path());

    let unchanged = summarize_changes(&old, &old);
    assert_eq!(unchanged.len(), 1);
    assert!(unchanged[0].contains("无差异"));

    // summarize_changes 不比较 folder，仅目录不同仍返回无差异提示
    let mut folder_only = old.clone();
    folder_only.folder = tmp.path().join("Other");
    assert!(summarize_changes(&old, &folder_only)[0].contains("无差异"));

    let mut new = old.clone();
    new.format = AudioFormat::Ogg;
    new.theme = ThemeMode::System;
    new.hotkey = Shortcut {
        key: 0x74,
        modifiers: 2,
    };
    new.profiles.push(AppProfile {
        id: "another".to_string(),
        name: "另一条".to_string(),
        pattern: "other.exe".to_string(),
        ..AppProfile::default()
    });
    let lines = summarize_changes(&old, &new);
    assert_eq!(lines.len(), 5, "4 条变更 + 1 条目录不变提示：{lines:?}");
    assert!(lines.iter().any(|l| l.contains("主热键")));
    assert!(
        lines
            .iter()
            .any(|l| l.contains("默认音频格式") && l.contains("M4A") && l.contains("Opus"))
    );
    assert!(lines.iter().any(|l| l.contains("主题外观")));
    assert!(
        lines
            .iter()
            .any(|l| l.contains("应用投递规则：1 条 → 2 条"))
    );
    assert!(lines.last().unwrap().contains("不会改变当前录音保存目录"));
}
