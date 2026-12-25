use std::collections::BTreeSet;

use crate::config::HotkeySettings;
use crate::input::{HotkeyAction, Shortcut, Signal};

// 说明：多热键状态机 MultiState 在 src/input/multi.rs 中声明为 pub(super)，
// 且 mod multi 未对 crate 公开；公开的 Listener 会安装全局键盘/鼠标钩子（属于硬件/系统监听副作用）。
// 在严格边界（不改非测试源文件、不装全局钩子）下，这里覆盖公开的 Shortcut 校验/序列化/显示、
// HotkeyAction/Signal 语义以及 HotkeySettings 多绑定防串键配置约束。

fn sc(key: u32, modifiers: u32) -> Shortcut {
    Shortcut { key, modifiers }
}

#[test]
fn shortcut_validate_rejects_reserved_and_invalid_keys() {
    assert!(Shortcut::default().validate().is_ok());
    assert!(sc(0x1b, 0).validate().is_err(), "Esc 保留给取消录音");
    for key in [0x10, 0x11, 0x12] {
        assert!(
            sc(key, 0).validate().is_err(),
            "通用修饰键码 {key:#x} 应要求明确左右"
        );
    }
    for key in [0x00, 0x07, 0x0a, 0x1a, 0x3a, 0xff] {
        assert!(sc(key, 0).validate().is_err(), "未分配键码 {key:#x} 应拒绝");
    }
    assert!(sc(0x41, 16).validate().is_err(), "未知修饰键位 16 应拒绝");
    assert!(sc(0x41, 0x20).validate().is_err());

    // Ctrl+V 被禁止，但 Ctrl+Shift+V 允许
    assert!(sc(0x56, 2).validate().is_err());
    assert!(sc(0x56, 6).validate().is_ok());

    // 主键与自身修饰键冲突
    assert!(
        sc(0xa0, 4).validate().is_err(),
        "左 Shift 不能再搭配 Shift 修饰位"
    );
    assert!(
        sc(0xa2, 2).validate().is_err(),
        "左 Ctrl 不能再搭配 Control 修饰位"
    );
    assert!(sc(0xa0, 0).validate().is_ok());
    assert!(sc(0xa2, 4).validate().is_ok());

    // 系统保留组合：Tab 的 Alt / Alt+Shift / Win 组合、Alt+F4、Win+L、Ctrl+Alt+Del
    for mods in [1, 5, 8] {
        assert!(
            sc(9, mods).validate().is_err(),
            "Tab + mods={mods} 为系统切换快捷键"
        );
    }
    assert!(sc(9, 2).validate().is_ok());
    assert!(sc(0x73, 1).validate().is_err(), "Alt+F4 应拒绝");
    assert!(sc(0x73, 2).validate().is_ok());
    assert!(sc(0x4c, 8).validate().is_err(), "Win+L 锁屏应拒绝");
    assert!(sc(0x2e, 3).validate().is_err(), "Ctrl+Alt+Del 应拒绝");

    // 鼠标侧键 5 / 6 是合法绑定键
    assert!(sc(5, 0).validate().is_ok());
    assert!(sc(6, 0).validate().is_ok());
}

#[test]
fn shortcut_display_name_is_deterministic_for_known_keys() {
    assert_eq!(sc(0x41, 3).display_name(), "Ctrl + Alt + A");
    assert_eq!(sc(0x41, 7).display_name(), "Ctrl + Alt + Shift + A");
    assert_eq!(sc(0x41, 15).display_name(), "Ctrl + Alt + Shift + Win + A");
    assert_eq!(sc(0x5d, 0).display_name(), "菜单键");
    assert_eq!(sc(0x20, 0).display_name(), "空格");
    assert_eq!(sc(0x77, 0).display_name(), "F8");
    assert_eq!(sc(0x70, 0).display_name(), "F1");
    assert_eq!(sc(0x60, 0).display_name(), "小键盘 0");
    assert_eq!(sc(5, 0).display_name(), "鼠标侧键 1");
    assert_eq!(sc(6, 0).display_name(), "鼠标侧键 2");
    assert_eq!(sc(0xa2, 0).display_name(), "左 Ctrl");
}

#[test]
fn shortcut_affects_typing_rules() {
    assert!(sc(0x41, 0).affects_typing(), "无修饰字母键会影响打字");
    assert!(sc(0x20, 0).affects_typing(), "空格影响打字");
    assert!(sc(0x08, 0).affects_typing(), "Backspace 影响打字");
    assert!(sc(0xa0, 0).affects_typing(), "单独 Shift 键本身是修饰键");

    assert!(!sc(0x41, 2).affects_typing(), "Ctrl+A 不影响普通打字");
    assert!(!sc(0x41, 1).affects_typing(), "Alt+A 不影响普通打字");
    assert!(!sc(0x41, 8).affects_typing(), "Win+A 不影响普通打字");
    assert!(
        sc(0x41, 4).affects_typing(),
        "仅 Shift+A 仍会输入字符，属于影响打字"
    );

    assert!(!sc(0x70, 0).affects_typing(), "F1 不影响打字");
    assert!(!sc(0x5d, 0).affects_typing(), "菜单键不影响打字");
    assert!(!sc(5, 0).affects_typing(), "鼠标侧键不影响打字");
}

#[test]
fn shortcut_serde_matches_dotnet_flags_format() {
    for modifiers in 0u32..=15 {
        let s = sc(0x41, modifiers);
        let json = serde_json::to_string(&s).unwrap();
        let back: Shortcut = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
        if modifiers == 0 {
            assert!(json.contains("\"Modifiers\":\"None\""), "{json}");
        }
    }

    let json = serde_json::to_string(&sc(0x43, 3)).unwrap();
    assert_eq!(json, r#"{"Key":67,"Modifiers":"Alt, Control"}"#);
    assert_eq!(
        serde_json::from_str::<Shortcut>(r#"{"Key":67,"Modifiers":"Control, Shift"}"#).unwrap(),
        sc(0x43, 6)
    );
    assert_eq!(
        serde_json::from_str::<Shortcut>(r#"{"Key":67,"Modifiers":"none"}"#).unwrap(),
        sc(0x43, 0)
    );
    assert_eq!(
        serde_json::from_str::<Shortcut>(r#"{"Key":67,"Modifiers":5}"#).unwrap(),
        sc(0x43, 5)
    );
    assert_eq!(
        serde_json::from_str::<Shortcut>(r#"{"Key":67,"Modifiers":"12"}"#).unwrap(),
        sc(0x43, 12)
    );

    assert!(serde_json::from_str::<Shortcut>(r#"{"Key":67,"Modifiers":"Hyper"}"#).is_err());
    assert!(
        serde_json::to_string(&sc(0x43, 16)).is_err(),
        "非法修饰位序列化应报错"
    );
}

#[test]
fn hotkey_actions_signals_and_multi_binding_no_cross_trigger_config() {
    let actions = [
        HotkeyAction::RecordStudio,
        HotkeyAction::RecordMix,
        HotkeyAction::CopyLast,
        HotkeyAction::PauseAll,
        HotkeyAction::Marker,
        HotkeyAction::Restart,
        HotkeyAction::Reroute,
    ];
    let unique: BTreeSet<_> = actions.into_iter().collect();
    assert_eq!(unique.len(), 7);
    for action in actions {
        assert!(!format!("{action:?}").is_empty());
    }

    let sig_studio = Signal::Action {
        action: HotkeyAction::RecordStudio,
        pressed: true,
        window: 42,
    };
    let sig_mix = Signal::Action {
        action: HotkeyAction::RecordMix,
        pressed: true,
        window: 42,
    };
    let sig_studio_up = Signal::Action {
        action: HotkeyAction::RecordStudio,
        pressed: false,
        window: 0,
    };
    assert_ne!(sig_studio, sig_mix);
    assert_ne!(sig_studio, sig_studio_up);

    // 覆盖全部 7 个多热键槽位 + 主热键，包含鼠标侧键：全部合法且两两不同，避免运行时串键
    let main = sc(0x5d, 0);
    let keys = HotkeySettings {
        studio: Some(sc(0x71, 2)),
        mix: Some(sc(5, 0)),
        copy_last: Some(sc(0x43, 2)),
        pause_all: Some(sc(0x74, 1)),
        marker: Some(sc(6, 0)),
        restart: Some(sc(0x78, 0)),
        reroute: Some(sc(0x76, 0)),
    };
    assert!(keys.validate(&main).is_ok());
    let all = keys.all(&main);
    assert_eq!(all.len(), 8);
    for i in 0..all.len() {
        for j in (i + 1)..all.len() {
            assert_ne!(
                (all[i].1.key, all[i].1.modifiers),
                (all[j].1.key, all[j].1.modifiers)
            );
        }
    }
}
