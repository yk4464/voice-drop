use std::collections::HashSet;

use crate::config::{AppProfile, DeliveryStrategy, MatchKind};
use crate::delivery::profiles::{
    TargetInfo, builtin_profiles, is_hotkey_disabled, limit_warning, profile_matches,
    resolve_delivery, resolve_profile,
};
use crate::model::{AudioFormat, CodexMode};

// 直接构造纯数据 TargetInfo，hwnd 固定为 0，绝不调用 from_hwnd 触碰真实窗口。
fn target(exe: &str, title: &str, is_codex: bool) -> TargetInfo {
    TargetInfo {
        exe: exe.to_string(),
        title: title.to_string(),
        family: String::new(),
        is_codex,
        hwnd: 0,
    }
}

fn custom_rule(id: &str, pattern: &str) -> AppProfile {
    AppProfile {
        id: id.to_string(),
        name: format!("规则-{id}"),
        pattern: pattern.to_string(),
        ..AppProfile::default()
    }
}

#[test]
fn builtin_profiles_are_valid_and_have_unique_ids() {
    let builtins = builtin_profiles();
    assert_eq!(builtins.len(), 30);
    assert!(
        builtins
            .iter()
            .all(|p| p.builtin && p.enabled && p.validate().is_ok())
    );
    let ids: HashSet<_> = builtins.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids.len(), builtins.len());
}

#[test]
fn codex_uses_default_mode_and_ui_attach_pipeline() {
    let codex = target("Codex.exe", "Codex", true);
    for mode in [
        CodexMode::Local,
        CodexMode::CopyOnly,
        CodexMode::Attach,
        CodexMode::Send,
    ] {
        let plan = resolve_delivery(&codex, &[], AudioFormat::M4a, mode);
        assert_eq!(plan.matched_profile.as_deref(), Some("codex"));
        assert_eq!(
            plan.mode, mode,
            "p.id == codex 且 is_codex 时应采用传入 default_mode"
        );
        assert_eq!(plan.strategy, DeliveryStrategy::UiAttach);
        assert_eq!(plan.format, AudioFormat::M4a);
        assert!(plan.is_codex);
        assert!(!is_hotkey_disabled(&codex, &[]));
    }

    // is_codex 为 true 但未匹配内置 codex 规则时，回退策略仍为 UiAttach
    let unknown_codex = target("UnknownCodexHost.exe", "Codex 其他窗口", true);
    let plan = resolve_delivery(&unknown_codex, &[], AudioFormat::Ogg, CodexMode::Send);
    assert_eq!(plan.matched_profile, None);
    assert_eq!(plan.strategy, DeliveryStrategy::UiAttach);
    assert_eq!(plan.mode, CodexMode::Send);
    assert_eq!(plan.format, AudioFormat::Ogg);
    assert_eq!(plan.target_name, "UnknownCodexHost");
    assert!(plan.is_codex);
}

#[test]
fn wechat_feishu_slack_telegram_strategies_and_modes() {
    let default_mode = CodexMode::Send;

    for (exe, id, name) in [
        ("WeChat.exe", "wechat", "微信"),
        ("weixin.exe", "weixin", "微信（新版）"),
    ] {
        let t = target(exe, "微信", false);
        let plan = resolve_delivery(&t, &[], AudioFormat::Mp3, default_mode);
        assert_eq!(plan.matched_profile.as_deref(), Some(id));
        assert_eq!(plan.strategy, DeliveryStrategy::ClipboardPaste);
        // 内置微信 mode 为 None，回落到传入 default_mode
        assert_eq!(plan.mode, default_mode);
        assert_eq!(plan.target_name, name);
        assert_eq!(plan.format, AudioFormat::Mp3);
        assert!(!is_hotkey_disabled(&t, &[]));
    }

    for exe in ["Feishu.exe", "Lark.exe", "Slack.exe", "Telegram.exe"] {
        let t = target(exe, "聊天窗口", false);
        let plan = resolve_delivery(&t, &[], AudioFormat::M4a, default_mode);
        assert_eq!(plan.strategy, DeliveryStrategy::ClipboardPaste, "exe={exe}");
        assert_eq!(
            plan.mode,
            CodexMode::CopyOnly,
            "exe={exe} 内置 mode 固定为 CopyOnly"
        );
        assert!(!is_hotkey_disabled(&t, &[]));
    }
}

#[test]
fn meeting_apps_disable_hotkeys_and_copy_only() {
    for (exe, title, id) in [
        ("Zoom.exe", "Zoom Meeting", "meeting-zoom"),
        ("wemeetapp.exe", "腾讯会议", "meeting-wemeet"),
        ("Teams.exe", "Microsoft Teams", "meeting-teams-classic"),
    ] {
        let t = target(exe, title, false);
        assert!(is_hotkey_disabled(&t, &[]), "{exe} 应默认禁用热键");
        let plan = resolve_delivery(&t, &[], AudioFormat::M4a, CodexMode::Attach);
        assert_eq!(plan.matched_profile.as_deref(), Some(id));
        assert_eq!(plan.strategy, DeliveryStrategy::CopyOnly);
    }

    // ms-teams.exe（新版 Teams）命中的是 ClipboardPaste 规则且不禁热键
    let new_teams = target("ms-teams.exe", "Chat | Microsoft Teams", false);
    assert!(!is_hotkey_disabled(&new_teams, &[]));
    assert_eq!(
        resolve_profile(&new_teams, &[]).unwrap().strategy,
        DeliveryStrategy::ClipboardPaste
    );
}

#[test]
fn web_ai_titles_match_before_browser_fallback() {
    let chatgpt_web = target("chrome.exe", "ChatGPT - 新对话 - Google Chrome", false);
    let plan = resolve_delivery(&chatgpt_web, &[], AudioFormat::M4a, CodexMode::CopyOnly);
    assert_eq!(plan.matched_profile.as_deref(), Some("web-chatgpt"));
    assert_eq!(plan.strategy, DeliveryStrategy::ClipboardPaste);
    assert_eq!(plan.mode, CodexMode::Attach);
    assert_eq!(plan.format, AudioFormat::M4a);

    let doubao = target("msedge.exe", "豆包 - 字节跳动 AI 助手", false);
    assert_eq!(resolve_profile(&doubao, &[]).unwrap().id, "web-doubao");

    // 普通网页标题不匹配 AI 关键词，回落到浏览器进程规则
    let plain_chrome = target("chrome.exe", "GitHub - 代码托管 - Google Chrome", false);
    let fallback = resolve_delivery(&plain_chrome, &[], AudioFormat::M4a, CodexMode::CopyOnly);
    assert_eq!(fallback.matched_profile.as_deref(), Some("browser-chrome"));
    assert_eq!(fallback.strategy, DeliveryStrategy::ClipboardPaste);
    assert_eq!(fallback.mode, CodexMode::CopyOnly);
    assert!(!is_hotkey_disabled(&plain_chrome, &[]));
}

#[test]
fn profile_matches_supports_exe_title_and_process_or_title() {
    let t = target("WeChat.exe", "微信 - 项目周报 讨论群", false);

    let exe_rule = custom_rule("exe-r", "wechat");
    assert!(profile_matches(&exe_rule, &t));
    assert!(profile_matches(
        &exe_rule,
        &target("WECHAT", "任意标题", false)
    ));
    assert!(!profile_matches(
        &exe_rule,
        &target("wechat2.exe", "", false)
    ));
    // normalize_exe 只做 trim + 补 .exe，不解析完整路径
    assert!(!profile_matches(
        &exe_rule,
        &target(r"C:\Tools\WeChat.exe", "", false)
    ));

    let title_rule = AppProfile {
        match_kind: MatchKind::TitleContains,
        pattern: "项目周报".to_string(),
        ..custom_rule("title-r", "ignored")
    };
    assert!(profile_matches(&title_rule, &t));
    assert!(!profile_matches(
        &title_rule,
        &target("wechat.exe", "闲聊", false)
    ));

    let ascii_title = AppProfile {
        match_kind: MatchKind::TitleContains,
        pattern: "report".to_string(),
        ..title_rule.clone()
    };
    assert!(profile_matches(
        &ascii_title,
        &target("x.exe", "Weekly REPORT 2026", false)
    ));

    let both_rule = AppProfile {
        match_kind: MatchKind::ProcessOrTitle,
        pattern: "周报".to_string(),
        ..title_rule.clone()
    };
    assert!(profile_matches(&both_rule, &t));
    // 进程名匹配规则（exe 相等判定）也命中 ProcessOrTitle
    let exe_both = AppProfile {
        match_kind: MatchKind::ProcessOrTitle,
        pattern: "wechat".to_string(),
        ..title_rule.clone()
    };
    assert!(profile_matches(
        &exe_both,
        &target("wechat.exe", "完全无关", false)
    ));
    assert!(!profile_matches(
        &exe_both,
        &target("other.exe", "完全无关", false)
    ));

    // 禁用规则或空白 pattern 一律不匹配
    assert!(!profile_matches(
        &AppProfile {
            enabled: false,
            ..title_rule
        },
        &t
    ));
    assert!(!profile_matches(
        &AppProfile {
            pattern: "  ".to_string(),
            ..custom_rule("blank", "wechat.exe")
        },
        &t
    ));
}

#[test]
fn resolve_profile_custom_priorities_and_disable_semantics() {
    let wechat = target("WeChat.exe", "微信", false);

    // 非内置自定义规则覆盖同 id 内置规则
    let mut non_builtin = custom_rule("wechat", "wechat.exe");
    non_builtin.strategy = DeliveryStrategy::CopyOnly;
    let resolved = resolve_profile(&wechat, &[non_builtin]).unwrap();
    assert_eq!(resolved.id, "wechat");
    assert_eq!(resolved.strategy, DeliveryStrategy::CopyOnly);
    assert!(!resolved.builtin);

    // builtin: true 的用户规则优先于默认内置，但低于非内置自定义（与 custom 数组顺序无关）
    let mut user_builtin = custom_rule("user-builtin-wechat", "wechat.exe");
    user_builtin.builtin = true;
    let mut user_custom = custom_rule("user-custom-wechat", "wechat.exe");
    user_custom.name = "纯自定义".to_string();
    assert_eq!(
        resolve_profile(&wechat, std::slice::from_ref(&user_builtin))
            .unwrap()
            .id,
        "user-builtin-wechat"
    );
    assert_eq!(
        resolve_profile(&wechat, &[user_builtin, user_custom.clone()])
            .unwrap()
            .id,
        "user-custom-wechat"
    );
    assert_eq!(
        resolve_profile(&wechat, &[user_custom, custom_rule("x", "other.exe")])
            .unwrap()
            .id,
        "user-custom-wechat"
    );

    // 非内置 enabled: false 且同 id 的规则会屏蔽默认内置规则
    let disabled_wechat = AppProfile {
        id: "wechat".to_string(),
        enabled: false,
        ..custom_rule("wechat", "wechat.exe")
    };
    assert!(resolve_profile(&wechat, std::slice::from_ref(&disabled_wechat)).is_none());
    let plan = resolve_delivery(
        &wechat,
        std::slice::from_ref(&disabled_wechat),
        AudioFormat::M4a,
        CodexMode::Attach,
    );
    assert_eq!(plan.matched_profile, None);
    assert_eq!(plan.strategy, DeliveryStrategy::Auto);
    assert_eq!(plan.target_name, "WeChat");

    // builtin: true 且 enabled: false 的条目不会屏蔽默认内置规则（代码仅检查 !c.builtin）
    let disabled_builtin_flag = AppProfile {
        id: "wechat".to_string(),
        enabled: false,
        builtin: true,
        ..custom_rule("wechat", "wechat.exe")
    };
    assert_eq!(
        resolve_profile(&wechat, &[disabled_builtin_flag])
            .unwrap()
            .id,
        "wechat"
    );

    // 非内置 enabled: false 的条目本身也不参与 is_hotkey_disabled 匹配
    assert!(!is_hotkey_disabled(&wechat, &[disabled_wechat]));
}

#[test]
fn is_hotkey_disabled_custom_overrides_and_builtin_disable() {
    let zoom = target("Zoom.exe", "Zoom Meeting", false);
    let allow_in_zoom = custom_rule("zoom-custom-hotkey", "Zoom.exe");
    assert!(!is_hotkey_disabled(
        &zoom,
        std::slice::from_ref(&allow_in_zoom)
    ));

    // 通过禁用 meeting-zoom 内置规则让内置循环跳过它
    let disable_builtin = AppProfile {
        enabled: false,
        ..custom_rule("meeting-zoom", "Zoom.exe")
    };
    assert!(!is_hotkey_disabled(&zoom, &[disable_builtin]));

    // 显式自定义禁热键规则对普通应用生效
    let disable_wechat_hk = AppProfile {
        hotkey_disabled: true,
        ..custom_rule("wechat-no-hk", "WeChat.exe")
    };
    assert!(is_hotkey_disabled(
        &target("WeChat.exe", "微信", false),
        &[disable_wechat_hk]
    ));
}

#[test]
fn limit_warning_boundaries_and_zero_unlimited() {
    let wechat = target("WeChat.exe", "微信", false);
    let mut plan = resolve_delivery(&wechat, &[], AudioFormat::M4a, CodexMode::CopyOnly);

    // 默认 max_seconds/max_bytes 均为 0，表示不限制
    assert_eq!(plan.max_seconds, 0);
    assert_eq!(plan.max_bytes, 0);
    assert!(limit_warning(100_000.0, u64::MAX, &plan).is_none());

    plan.max_seconds = 60;
    plan.max_bytes = 10 * 1024 * 1024;
    assert!(limit_warning(60.0, 10 * 1024 * 1024, &plan).is_none());

    let time_warn = limit_warning(65.0, 1024, &plan).expect("超时应给出警告");
    assert!(
        time_warn.contains("时长") && time_warn.contains("60s"),
        "{time_warn}"
    );
    assert!(time_warn.contains(&plan.target_name));

    let size_warn = limit_warning(10.0, 11 * 1024 * 1024, &plan).expect("超体积应给出警告");
    assert!(
        size_warn.contains("MB") && size_warn.contains("10.0MB"),
        "{size_warn}"
    );
    assert!(!size_warn.contains("时长"));

    let both = limit_warning(70.0, 12 * 1024 * 1024, &plan).unwrap();
    assert!(both.contains("时长") && both.contains("MB") && both.contains('，'));

    // max_seconds = 0 只放开时长限制，体积超限依然提醒
    plan.max_seconds = 0;
    assert!(limit_warning(999.0, 1024, &plan).is_none());
    assert!(limit_warning(999.0, 11 * 1024 * 1024, &plan).is_some());
}
