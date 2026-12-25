use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use crate::config::{
    AccentColor, AppProfile, AudioSettings, AudioSourceMode, DeliveryStrategy, DspConfig,
    ExportPreset, HotkeySettings, LibrarySettings, Marker, MatchKind, OverlaySettings,
    OverlayStyle, SoundEvent, SoundSettings, ThemeMode, builtin_presets, clean_tags,
};
use crate::input::Shortcut;
use crate::model::AudioFormat;

fn shortcut(key: u32, modifiers: u32) -> Shortcut {
    Shortcut { key, modifiers }
}

fn valid_profile() -> AppProfile {
    AppProfile {
        id: "my-app_1".to_string(),
        name: "自定义规则".to_string(),
        pattern: "myapp.exe".to_string(),
        ..AppProfile::default()
    }
}

fn valid_preset() -> ExportPreset {
    ExportPreset {
        id: "custom-preset".to_string(),
        name: "我的预设".to_string(),
        ..ExportPreset::default()
    }
}

#[test]
fn hotkey_settings_all_returns_eight_named_bindings_when_populated() {
    let main = shortcut(0x5d, 0);
    let keys = HotkeySettings {
        studio: Some(shortcut(0x71, 2)),
        mix: Some(shortcut(0x72, 2)),
        copy_last: Some(shortcut(0x43, 2)),
        pause_all: Some(shortcut(0x73, 2)),
        marker: Some(shortcut(0x77, 0)),
        restart: Some(shortcut(0x78, 0)),
        reroute: Some(shortcut(0x76, 0)),
    };
    let all = keys.all(&main);
    assert_eq!(all.len(), 8);
    assert!(all.iter().all(|(name, _)| !name.is_empty()));
    let unique_names: HashSet<_> = all.iter().map(|(name, _)| *name).collect();
    assert_eq!(unique_names.len(), 8);
    assert_eq!(all[0].1, main);
    assert!(keys.validate(&main).is_ok());
}

#[test]
fn hotkey_settings_validate_conflicts_and_optional_none() {
    let main = Shortcut::default();
    // Default 与 serde 默认值保持一致：默认带 F8/F9/F7
    let mut keys = HotkeySettings::default();
    assert!(keys.validate(&main).is_ok());
    assert_eq!(keys.all(&main).len(), 4);
    assert_eq!(keys.marker, Some(shortcut(0x77, 0)));

    // serde 反序列化空对象时填充 marker/restart/reroute 默认键，其余可选保持 None
    let from_json: HotkeySettings = serde_json::from_str("{}").unwrap();
    assert_eq!(from_json.marker, Some(shortcut(0x77, 0)));
    assert_eq!(from_json.restart, Some(shortcut(0x78, 0)));
    assert_eq!(from_json.reroute, Some(shortcut(0x76, 0)));
    assert_eq!(from_json.studio, None);
    assert_eq!(from_json.all(&main).len(), 4);
    assert!(from_json.validate(&main).is_ok());

    // 子热键与主热键完全相同应报冲突
    keys.pause_all = Some(main);
    let err = keys.validate(&main).unwrap_err().to_string();
    assert!(err.contains("相同快捷键"), "意外报错：{err}");

    // 两个子热键彼此冲突同样拒绝
    keys.pause_all = None;
    keys.studio = Some(shortcut(0x4b, 2));
    keys.mix = Some(shortcut(0x4b, 2));
    assert!(keys.validate(&main).is_err());

    // 键码相同但修饰键不同不算冲突
    keys.studio = Some(shortcut(main.key, 2));
    keys.mix = None;
    assert!(keys.validate(&main).is_ok());

    // 子热键本身不合法（如 Esc 或 Ctrl+V）也必须报错
    keys.studio = Some(shortcut(0x1b, 0));
    assert!(keys.validate(&main).is_err());
    keys.studio = Some(shortcut(0x56, 2));
    assert!(keys.validate(&main).is_err());

    // 全部可选绑定为 None 时不误报冲突
    let empty = HotkeySettings {
        studio: None,
        mix: None,
        copy_last: None,
        pause_all: None,
        marker: None,
        restart: None,
        reroute: None,
    };
    assert_eq!(empty.all(&main).len(), 1);
    assert!(empty.validate(&main).is_ok());
}

#[test]
fn app_profile_validate_enforces_id_name_pattern_and_limits() {
    assert!(valid_profile().validate().is_ok());

    for bad_id in ["", "   ", "has space", "中文标识", "dot.id", "a/b"] {
        let p = AppProfile {
            id: bad_id.to_string(),
            ..valid_profile()
        };
        assert!(p.validate().is_err(), "非法 id 应被拒绝：{bad_id:?}");
    }
    assert!(
        AppProfile {
            id: "a".repeat(64),
            ..valid_profile()
        }
        .validate()
        .is_ok()
    );
    assert!(
        AppProfile {
            id: "a".repeat(65),
            ..valid_profile()
        }
        .validate()
        .is_err()
    );
    assert!(
        AppProfile {
            id: "App-2_ok".to_string(),
            ..valid_profile()
        }
        .validate()
        .is_ok()
    );

    for bad_name in ["".to_string(), "  ".to_string(), "名".repeat(41)] {
        let p = AppProfile {
            name: bad_name,
            ..valid_profile()
        };
        assert!(p.validate().is_err());
    }
    assert!(
        AppProfile {
            name: "名".repeat(40),
            ..valid_profile()
        }
        .validate()
        .is_ok()
    );

    for bad_pattern in [
        "".to_string(),
        "  ".to_string(),
        "a".repeat(201),
        "foo\nbar".to_string(),
        "foo\0bar".to_string(),
    ] {
        let p = AppProfile {
            pattern: bad_pattern,
            ..valid_profile()
        };
        assert!(p.validate().is_err());
    }
    assert!(
        AppProfile {
            pattern: "a".repeat(200),
            ..valid_profile()
        }
        .validate()
        .is_ok()
    );

    assert!(
        AppProfile {
            max_seconds: 24 * 3600,
            max_bytes: 4 * 1024 * 1024 * 1024,
            ..valid_profile()
        }
        .validate()
        .is_ok()
    );
    assert!(
        AppProfile {
            max_seconds: 24 * 3600 + 1,
            ..valid_profile()
        }
        .validate()
        .is_err()
    );
    assert!(
        AppProfile {
            max_bytes: 4 * 1024 * 1024 * 1024 + 1,
            ..valid_profile()
        }
        .validate()
        .is_err()
    );
}

#[test]
fn export_preset_validate_speed_silence_and_bitrate_ranges() {
    assert!(valid_preset().validate().is_ok());

    for bad_speed in [0.2, 0.49, 2.01, 3.0, f32::NAN, f32::INFINITY] {
        let p = ExportPreset {
            speed: bad_speed,
            ..valid_preset()
        };
        assert!(p.validate().is_err(), "speed={bad_speed} 应被拒绝");
    }
    for ok_speed in [0.5, 1.0, 2.0] {
        assert!(
            ExportPreset {
                speed: ok_speed,
                ..valid_preset()
            }
            .validate()
            .is_ok()
        );
    }

    // target 大于 min 时拒绝
    assert!(
        ExportPreset {
            silence_min_ms: 500,
            silence_target_ms: 501,
            ..valid_preset()
        }
        .validate()
        .is_err()
    );
    // 即使 target <= min，target 自身也不能超过 10_000
    assert!(
        ExportPreset {
            silence_min_ms: 30_000,
            silence_target_ms: 10_001,
            ..valid_preset()
        }
        .validate()
        .is_err()
    );
    assert!(
        ExportPreset {
            silence_min_ms: 30_001,
            silence_target_ms: 30_001,
            ..valid_preset()
        }
        .validate()
        .is_err()
    );
    assert!(
        ExportPreset {
            silence_min_ms: 30_000,
            silence_target_ms: 10_000,
            ..valid_preset()
        }
        .validate()
        .is_ok()
    );

    for (db, ok) in [
        (-65.0, true),
        (-20.0, true),
        (-65.1, false),
        (-19.9, false),
        (f32::NAN, false),
    ] {
        assert_eq!(
            ExportPreset {
                silence_threshold_db: db,
                ..valid_preset()
            }
            .validate()
            .is_ok(),
            ok
        );
    }
    assert!(
        ExportPreset {
            bitrate_kbps: 513,
            ..valid_preset()
        }
        .validate()
        .is_err()
    );
    assert!(valid_preset().validate().is_ok());
}

#[test]
fn builtin_presets_have_three_valid_distinct_formats() {
    let presets = builtin_presets();
    assert_eq!(presets.len(), 3);
    let ids: HashSet<_> = presets.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids.len(), 3);
    assert!(
        presets
            .iter()
            .all(|p| p.validate().is_ok() && !p.name.trim().is_empty())
    );
    assert_eq!(
        presets.iter().map(|p| p.format).collect::<Vec<_>>(),
        vec![AudioFormat::Ogg, AudioFormat::M4a, AudioFormat::Mp3]
    );
    assert_eq!(AudioFormat::Ogg.name(), "Opus");
}

#[test]
fn audio_settings_validate_gains_segments_devices_and_dsp() {
    let mut audio = AudioSettings::default();
    assert!(audio.validate().is_ok());

    audio.mic_gain = 0.05;
    assert!(audio.validate().is_err());
    audio.mic_gain = 3.5;
    assert!(audio.validate().is_err());
    audio.mic_gain = f32::NAN;
    assert!(audio.validate().is_err());
    audio = AudioSettings::default();
    audio.system_gain = 0.01;
    assert!(audio.validate().is_err());
    audio.system_gain = 4.0;
    assert!(audio.validate().is_err());
    audio = AudioSettings::default();
    audio.mic_gain = 0.1;
    audio.system_gain = 3.0;
    assert!(audio.validate().is_ok());

    // auto_segment_secs 只允许 0 或 >= 30，且不超过 24 小时
    for (secs, ok) in [
        (0, true),
        (10, false),
        (29, false),
        (30, true),
        (86_400, true),
        (86_401, false),
    ] {
        audio.auto_segment_secs = secs;
        assert_eq!(audio.validate().is_ok(), ok, "auto_segment_secs={secs}");
    }
    audio = AudioSettings::default();
    audio.max_duration_secs = 86_401;
    assert!(audio.validate().is_err());
    audio = AudioSettings::default();
    audio.silence_warn_secs = 601;
    assert!(audio.validate().is_err());

    audio = AudioSettings::default();
    audio.preferred_devices = (0..16).map(|i| format!("mic-{i}")).collect();
    assert!(audio.validate().is_ok());
    audio.preferred_devices.push("mic-16".to_string());
    assert!(audio.validate().is_err());
    audio.preferred_devices = vec!["   ".to_string()];
    assert!(audio.validate().is_err());
    audio.preferred_devices = vec!["mic\0bad".to_string()];
    assert!(audio.validate().is_err());
    audio.preferred_devices = vec!["x".repeat(201)];
    assert!(audio.validate().is_err());

    audio = AudioSettings::default();
    audio.gate_threshold_db = -10.0;
    assert!(audio.validate().is_err());
    audio.gate_threshold_db = -80.0;
    assert!(audio.validate().is_err());

    audio.denoise = true;
    audio.highpass = true;
    audio.agc = true;
    audio.gate = true;
    audio.gate_threshold_db = -30.0;
    let dsp = audio.dsp();
    assert_eq!(
        dsp,
        DspConfig {
            denoise: true,
            highpass: true,
            agc: true,
            gate: true,
            gate_threshold_db: -30.0,
            clear_voice: false,
        }
    );
    assert!(dsp.active());
    assert!(!DspConfig::default().active());
    assert!(
        DspConfig {
            clear_voice: true,
            ..DspConfig::default()
        }
        .active()
    );

    assert!(AudioSourceMode::Mic.uses_mic() && !AudioSourceMode::Mic.uses_system());
    assert!(!AudioSourceMode::System.uses_mic() && AudioSourceMode::System.uses_system());
    assert!(AudioSourceMode::Mix.uses_mic() && AudioSourceMode::Mix.uses_system());
    assert!(AudioSourceMode::Mix.name().contains("系统"));
}

#[test]
fn overlay_settings_opacity_and_style_cycle() {
    let mut overlay = OverlaySettings::default();
    assert!(overlay.validate().is_ok());
    for (opacity, ok) in [
        (0.3, true),
        (1.0, true),
        (0.1, false),
        (0.29, false),
        (1.5, false),
        (f32::NAN, false),
    ] {
        overlay.opacity = opacity;
        assert_eq!(overlay.validate().is_ok(), ok, "opacity={opacity}");
    }
    overlay = OverlaySettings::default();
    overlay.popover_timeout_secs = 121;
    assert!(overlay.validate().is_err());

    assert_eq!(OverlayStyle::Standard.next(), OverlayStyle::Compact);
    assert_eq!(OverlayStyle::Compact.next(), OverlayStyle::Dot);
    assert_eq!(OverlayStyle::Dot.next(), OverlayStyle::Standard);
    for style in [
        OverlayStyle::Standard,
        OverlayStyle::Compact,
        OverlayStyle::Dot,
    ] {
        assert_eq!(style.next().next().next(), style);
        assert!(!style.name().is_empty());
    }
}

#[test]
fn theme_and_accent_cycles_names_and_colors() {
    assert_eq!(ThemeMode::Dark.next(), ThemeMode::Light);
    assert_eq!(ThemeMode::Light.next(), ThemeMode::System);
    assert_eq!(ThemeMode::System.next(), ThemeMode::Dark);
    assert_eq!(ThemeMode::Dark.next().next().next(), ThemeMode::Dark);
    assert_eq!(ThemeMode::Light.next().next().next(), ThemeMode::Light);
    assert_eq!(ThemeMode::System.next().next().next(), ThemeMode::System);
    for mode in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::System] {
        assert!(!mode.name().is_empty());
    }

    assert_eq!(AccentColor::ALL.len(), 5);
    let rgbs: HashSet<u32> = AccentColor::ALL.iter().map(|c| c.rgb()).collect();
    assert_eq!(rgbs.len(), 5);
    assert!(rgbs.iter().all(|&rgb| rgb != 0));
    let names: HashSet<&str> = AccentColor::ALL.iter().map(|c| c.name()).collect();
    assert_eq!(names.len(), 5);
    assert_eq!(AccentColor::Coral.rgb(), 0xff8067);
    assert!(!AccentColor::Sage.name().is_empty());
}

#[test]
fn sound_settings_event_enabled_and_validation() {
    let mut sound = SoundSettings::default();
    assert!(!sound.enabled);
    assert!(SoundEvent::ALL.iter().all(|&e| !sound.event_enabled(e)));

    sound.enabled = true;
    assert!(SoundEvent::ALL.iter().all(|&e| sound.event_enabled(e)));

    sound.events.insert("pause".to_string(), false);
    assert!(!sound.event_enabled(SoundEvent::Pause));
    assert!(sound.event_enabled(SoundEvent::Start));
    sound.events.insert("start".to_string(), true);
    assert!(sound.event_enabled(SoundEvent::Start));
    assert_eq!(SoundEvent::ALL.len(), 7);

    assert!(sound.validate().is_ok());
    sound.volume = 1.2;
    assert!(sound.validate().is_err());
    sound.volume = -0.1;
    assert!(sound.validate().is_err());
    sound.volume = f32::NAN;
    assert!(sound.validate().is_err());
    sound.volume = 0.5;

    sound.events.insert("bogus".to_string(), true);
    assert!(sound.validate().is_err());
    sound.events.clear();

    let mut files = BTreeMap::new();
    files.insert("start".to_string(), PathBuf::from(r"C:\sounds\ding.wav"));
    files.insert("pause".to_string(), PathBuf::from(r"C:\sounds\DING.WAV"));
    sound.custom_files = files;
    assert!(sound.validate().is_ok());

    sound
        .custom_files
        .insert("resume".to_string(), PathBuf::from(r"C:\s.mp3"));
    assert!(sound.validate().is_err());
    sound.custom_files.remove("resume");
    sound
        .custom_files
        .insert("badkey".to_string(), PathBuf::from(r"C:\ok.wav"));
    assert!(sound.validate().is_err());
}

#[test]
fn clean_tags_trims_dedups_case_insensitively_and_enforces_rules() {
    assert_eq!(
        clean_tags([" 需求 ", "Bug", "bug", "需求", "灵感"]).unwrap(),
        vec!["需求", "Bug", "灵感"]
    );
    assert_eq!(
        clean_tags(Vec::<String>::new()).unwrap(),
        Vec::<String>::new()
    );

    // 空白、超长（按字符数 20）、逗号、控制字符均拒绝
    assert!(clean_tags(["   "]).is_err());
    assert!(clean_tags(["字".repeat(21)]).is_err());
    assert!(clean_tags(["字".repeat(20)]).is_ok());
    assert!(clean_tags(["a,b"]).is_err());
    assert!(clean_tags(["甲，乙"]).is_err());
    assert!(clean_tags(["a\nb"]).is_err());
    assert!(clean_tags(["a\tb"]).is_err());

    // 上限按去重后的 12 个标签计算
    let twelve: Vec<String> = (0..12).map(|i| format!("标签{i}")).collect();
    assert_eq!(clean_tags(twelve.iter()).unwrap().len(), 12);
    let thirteen: Vec<String> = (0..13).map(|i| format!("标签{i}")).collect();
    assert!(clean_tags(thirteen.iter()).is_err());

    let mut dup_last = twelve.clone();
    dup_last.push("标签0".to_string());
    assert_eq!(clean_tags(dup_last).unwrap().len(), 12);
}

#[test]
fn marker_validate_bounds_and_default() {
    let default_marker = Marker::default();
    assert!(default_marker.validate().is_ok());
    assert_eq!(default_marker.id.len(), 8);
    assert_eq!(default_marker.position, 0.0);

    assert!(
        Marker {
            position: -0.001,
            ..Marker::default()
        }
        .validate()
        .is_err()
    );
    assert!(
        Marker {
            position: f64::NAN,
            ..Marker::default()
        }
        .validate()
        .is_err()
    );
    assert!(
        Marker {
            position: f64::INFINITY,
            ..Marker::default()
        }
        .validate()
        .is_err()
    );
    assert!(
        Marker {
            label: "标".repeat(60),
            ..Marker::default()
        }
        .validate()
        .is_ok()
    );
    assert!(
        Marker {
            label: "标".repeat(61),
            ..Marker::default()
        }
        .validate()
        .is_err()
    );
}

#[test]
fn library_settings_and_delivery_strategy_metadata() {
    let mut lib = LibrarySettings::default();
    assert!(lib.validate().is_ok());
    lib.naming_template = "模".repeat(80);
    assert!(lib.validate().is_ok());
    lib.naming_template = "模".repeat(81);
    assert!(lib.validate().is_err());
    lib.naming_template = "bad\ntemplate".to_string();
    assert!(lib.validate().is_err());

    for days in [0, 1, 3, 7, 14, 30] {
        lib = LibrarySettings {
            trash_keep_days: days,
            ..LibrarySettings::default()
        };
        assert!(lib.validate().is_ok());
    }
    lib.trash_keep_days = 2;
    assert!(lib.validate().is_err());
    lib.trash_keep_days = 90;
    assert!(lib.validate().is_err());

    for strategy in [
        DeliveryStrategy::Auto,
        DeliveryStrategy::UiAttach,
        DeliveryStrategy::ClipboardPaste,
        DeliveryStrategy::DragDrop,
        DeliveryStrategy::CopyOnly,
    ] {
        assert!(!strategy.name().is_empty());
    }
    for format in AudioFormat::ALL {
        assert!(
            !format.name().is_empty()
                && !format.extension().is_empty()
                && !format.description().is_empty()
        );
        assert_ne!(format.extension(), "opus", "Opus 容器扩展名应为 ogg");
    }
    assert_eq!(MatchKind::default(), MatchKind::Exe);
}
