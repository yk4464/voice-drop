//! 多目标应用投递预设与 App Delivery Profiles 匹配（纯规则逻辑，独立单测）。

use crate::config::{AppProfile, DeliveryStrategy, MatchKind};
use crate::model::{AudioFormat, CodexMode};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetInfo {
    pub exe: String,
    pub title: String,
    pub family: String,
    pub is_codex: bool,
    pub hwnd: isize,
}

impl TargetInfo {
    pub fn from_hwnd(hwnd: isize) -> Self {
        let target = crate::delivery::Target::read(hwnd);
        let title = window_title(hwnd);
        Self {
            exe: target.executable,
            title,
            family: target.family.clone(),
            is_codex: target.is_codex,
            hwnd,
        }
    }
}

pub fn window_title(hwnd: isize) -> String {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowTextLengthW, GetWindowTextW};
    if hwnd == 0 {
        return String::new();
    }
    let h = windows::Win32::Foundation::HWND(hwnd as *mut _);
    unsafe {
        let len = GetWindowTextLengthW(h);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let n = GetWindowTextW(h, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

pub fn builtin_profiles() -> Vec<AppProfile> {
    let mut list = Vec::new();
    let mut push = |id: &str,
                    name: &str,
                    kind: MatchKind,
                    pattern: &str,
                    mode: Option<CodexMode>,
                    strategy: DeliveryStrategy,
                    hotkey_disabled: bool| {
        list.push(AppProfile {
            id: id.to_string(),
            name: name.to_string(),
            enabled: true,
            match_kind: kind,
            pattern: pattern.to_string(),
            format: None,
            mode,
            strategy,
            hotkey_disabled,
            max_seconds: 0,
            max_bytes: 0,
            builtin: true,
        });
    };

    push(
        "codex",
        "Codex 桌面端",
        MatchKind::Exe,
        "Codex.exe",
        Some(CodexMode::Attach),
        DeliveryStrategy::UiAttach,
        false,
    );
    push(
        "chatgpt-exe",
        "ChatGPT 桌面端",
        MatchKind::Exe,
        "ChatGPT.exe",
        Some(CodexMode::Attach),
        DeliveryStrategy::Auto,
        false,
    );
    for (id, name, exe, mode, strategy) in [
        (
            "claude",
            "Claude",
            "claude.exe",
            Some(CodexMode::Attach),
            DeliveryStrategy::Auto,
        ),
        (
            "gemini",
            "Gemini",
            "gemini.exe",
            Some(CodexMode::Attach),
            DeliveryStrategy::Auto,
        ),
        (
            "wechat",
            "微信",
            "wechat.exe",
            None,
            DeliveryStrategy::ClipboardPaste,
        ),
        (
            "weixin",
            "微信（新版）",
            "weixin.exe",
            None,
            DeliveryStrategy::ClipboardPaste,
        ),
        (
            "feishu",
            "飞书",
            "feishu.exe",
            Some(CodexMode::CopyOnly),
            DeliveryStrategy::ClipboardPaste,
        ),
        (
            "lark",
            "Lark",
            "lark.exe",
            Some(CodexMode::CopyOnly),
            DeliveryStrategy::ClipboardPaste,
        ),
        (
            "slack",
            "Slack",
            "slack.exe",
            Some(CodexMode::CopyOnly),
            DeliveryStrategy::ClipboardPaste,
        ),
        (
            "discord",
            "Discord",
            "discord.exe",
            Some(CodexMode::CopyOnly),
            DeliveryStrategy::ClipboardPaste,
        ),
        (
            "telegram",
            "Telegram",
            "telegram.exe",
            Some(CodexMode::CopyOnly),
            DeliveryStrategy::ClipboardPaste,
        ),
        (
            "notion",
            "Notion",
            "notion.exe",
            None,
            DeliveryStrategy::ClipboardPaste,
        ),
        ("qq", "QQ", "qq.exe", None, DeliveryStrategy::ClipboardPaste),
        (
            "dingtalk",
            "钉钉",
            "dingtalk.exe",
            None,
            DeliveryStrategy::ClipboardPaste,
        ),
        (
            "teams",
            "Microsoft Teams",
            "ms-teams.exe",
            None,
            DeliveryStrategy::ClipboardPaste,
        ),
    ] {
        push(id, name, MatchKind::Exe, exe, mode, strategy, false);
    }
    // 常见网页 AI 对话页（标题匹配优先于浏览器进程通用规则）。
    for (id, name, kw, strategy) in [
        (
            "web-chatgpt",
            "网页版 ChatGPT",
            "ChatGPT -",
            DeliveryStrategy::ClipboardPaste,
        ),
        (
            "web-claude",
            "网页版 Claude",
            "Claude",
            DeliveryStrategy::ClipboardPaste,
        ),
        (
            "web-gemini",
            "网页版 Gemini",
            "Gemini",
            DeliveryStrategy::ClipboardPaste,
        ),
        (
            "web-deepseek",
            "网页版 DeepSeek",
            "DeepSeek",
            DeliveryStrategy::ClipboardPaste,
        ),
        (
            "web-kimi",
            "网页版 Kimi",
            "Kimi",
            DeliveryStrategy::ClipboardPaste,
        ),
        (
            "web-doubao",
            "网页版豆包",
            "豆包",
            DeliveryStrategy::ClipboardPaste,
        ),
        (
            "web-qwen",
            "网页版通义",
            "通义",
            DeliveryStrategy::ClipboardPaste,
        ),
    ] {
        push(
            id,
            name,
            MatchKind::TitleContains,
            kw,
            Some(CodexMode::Attach),
            strategy,
            false,
        );
    }
    // 常见浏览器进程兜底：无法精确定位输入框时安全复制到剪贴板并提示。
    for (id, exe) in [
        ("browser-chrome", "chrome.exe"),
        ("browser-edge", "msedge.exe"),
        ("browser-firefox", "firefox.exe"),
        ("browser-brave", "brave.exe"),
        ("browser-arc", "arc.exe"),
    ] {
        push(
            id,
            "浏览器",
            MatchKind::Exe,
            exe,
            None,
            DeliveryStrategy::ClipboardPaste,
            false,
        );
    }
    // 会议软件：默认禁用全局录音热键，避免抢占会议快捷键。
    push(
        "meeting-zoom",
        "Zoom 会议",
        MatchKind::Exe,
        "Zoom.exe",
        None,
        DeliveryStrategy::CopyOnly,
        true,
    );
    push(
        "meeting-wemeet",
        "腾讯会议",
        MatchKind::Exe,
        "wemeetapp.exe",
        None,
        DeliveryStrategy::CopyOnly,
        true,
    );
    push(
        "meeting-teams-classic",
        "Teams（经典版）",
        MatchKind::Exe,
        "Teams.exe",
        None,
        DeliveryStrategy::CopyOnly,
        true,
    );
    list
}

fn normalize_exe(s: &str) -> String {
    let t = s.trim().to_lowercase();
    if t.ends_with(".exe") {
        t
    } else {
        format!("{t}.exe")
    }
}

pub fn profile_matches(profile: &AppProfile, target: &TargetInfo) -> bool {
    if !profile.enabled || profile.pattern.trim().is_empty() {
        return false;
    }
    let pattern = profile.pattern.trim().to_lowercase();
    let exe_match = normalize_exe(&target.exe) == normalize_exe(&pattern);
    let title_match = target.title.to_lowercase().contains(&pattern);
    match profile.match_kind {
        MatchKind::Exe => exe_match,
        MatchKind::TitleContains => title_match,
        MatchKind::ProcessOrTitle => exe_match || title_match,
    }
}

/// 解析对当前目标生效的规则：自定义规则（按用户在设置中的顺序）优先于内置规则。
pub fn resolve_profile(target: &TargetInfo, custom: &[AppProfile]) -> Option<AppProfile> {
    for p in custom {
        if !p.builtin && profile_matches(p, target) {
            return Some(p.clone());
        }
    }
    for p in custom {
        if p.builtin && profile_matches(p, target) {
            return Some(p.clone());
        }
    }
    for p in builtin_profiles() {
        if custom
            .iter()
            .any(|c| !c.builtin && c.id == p.id && !c.enabled)
        {
            continue;
        }
        if profile_matches(&p, target) {
            return Some(p);
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliveryPlan {
    pub target_name: String,
    pub matched_profile: Option<String>,
    pub format: AudioFormat,
    pub mode: CodexMode,
    pub strategy: DeliveryStrategy,
    pub max_seconds: u32,
    pub max_bytes: u64,
    pub is_codex: bool,
    pub exe: String,
}

pub fn resolve_delivery(
    target: &TargetInfo,
    custom: &[AppProfile],
    default_format: AudioFormat,
    default_mode: CodexMode,
) -> DeliveryPlan {
    // Codex 官方包（含未识别标题场景）始终走已验证的 Codex 严格投递管线。
    let matched = resolve_profile(target, custom);
    let fallback_name = if target.exe.trim().is_empty() {
        "未知应用".to_string()
    } else {
        target
            .exe
            .strip_suffix(".exe")
            .or_else(|| target.exe.strip_suffix(".EXE"))
            .unwrap_or(&target.exe)
            .to_string()
    };
    match matched {
        Some(p) => {
            let mut mode = p.mode.unwrap_or(default_mode);
            if target.is_codex && p.id == "codex" {
                mode = default_mode;
            }
            DeliveryPlan {
                target_name: if p.name.is_empty() {
                    fallback_name
                } else {
                    p.name
                },
                matched_profile: Some(p.id),
                format: p.format.unwrap_or(default_format),
                mode,
                strategy: p.strategy,
                max_seconds: p.max_seconds,
                max_bytes: p.max_bytes,
                is_codex: target.is_codex,
                exe: target.exe.clone(),
            }
        }
        None => DeliveryPlan {
            target_name: fallback_name,
            matched_profile: None,
            format: default_format,
            mode: default_mode,
            strategy: if target.is_codex {
                DeliveryStrategy::UiAttach
            } else {
                DeliveryStrategy::Auto
            },
            max_seconds: 0,
            max_bytes: 0,
            is_codex: target.is_codex,
            exe: target.exe.clone(),
        },
    }
}

pub fn is_hotkey_disabled(target: &TargetInfo, custom: &[AppProfile]) -> bool {
    // 自定义显式规则优先，其次内置规则：任一匹配且 hotkey_disabled 则禁用。
    for p in custom {
        if profile_matches(p, target) {
            return p.hotkey_disabled;
        }
    }
    for p in builtin_profiles() {
        if custom
            .iter()
            .any(|c| !c.builtin && c.id == p.id && !c.enabled)
        {
            continue;
        }
        if profile_matches(&p, target) {
            return p.hotkey_disabled;
        }
    }
    false
}

pub fn limit_warning(seconds: f64, estimated_bytes: u64, plan: &DeliveryPlan) -> Option<String> {
    let mut parts = Vec::new();
    if plan.max_seconds > 0 && seconds > f64::from(plan.max_seconds) {
        parts.push(format!(
            "时长 {:.0}s 超过 {}s 上限",
            seconds, plan.max_seconds
        ));
    }
    if plan.max_bytes > 0 && estimated_bytes > plan.max_bytes {
        parts.push(format!(
            "体积约 {:.1}MB 超过 {:.1}MB 上限",
            estimated_bytes as f64 / (1024.0 * 1024.0),
            plan.max_bytes as f64 / (1024.0 * 1024.0)
        ));
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!("{}：{}", plan.target_name, parts.join("，")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(exe: &str, title: &str, codex: bool) -> TargetInfo {
        TargetInfo {
            exe: exe.to_string(),
            title: title.to_string(),
            family: String::new(),
            is_codex: codex,
            hwnd: 0,
        }
    }

    #[test]
    fn custom_rules_override_builtin_and_disable_hotkey_in_meetings() {
        let custom = vec![AppProfile {
            id: "my-wechat".into(),
            name: "微信特殊规则".into(),
            match_kind: MatchKind::Exe,
            pattern: "WeChat.exe".into(),
            format: Some(AudioFormat::Mp3),
            mode: Some(CodexMode::CopyOnly),
            ..AppProfile::default()
        }];
        let plan = resolve_delivery(
            &target("WeChat.exe", "微信", false),
            &custom,
            AudioFormat::M4a,
            CodexMode::Attach,
        );
        assert_eq!(plan.matched_profile.as_deref(), Some("my-wechat"));
        assert_eq!(plan.format, AudioFormat::Mp3);
        assert_eq!(plan.mode, CodexMode::CopyOnly);

        let zoom = target("Zoom.exe", "Zoom Meeting", false);
        assert!(is_hotkey_disabled(&zoom, &[]));
        let wechat = target("WeChat.exe", "微信", false);
        assert!(!is_hotkey_disabled(&wechat, &[]));
    }

    #[test]
    fn browser_ai_title_matches_before_generic_browser() {
        let t = target("chrome.exe", "ChatGPT - 对话记录 - Google Chrome", false);
        let plan = resolve_delivery(&t, &[], AudioFormat::M4a, CodexMode::Attach);
        assert_eq!(plan.matched_profile.as_deref(), Some("web-chatgpt"));
        assert_eq!(plan.format, AudioFormat::M4a);
    }

    #[test]
    fn limit_warning_reports_exceeded_thresholds() {
        let mut p = resolve_delivery(
            &target("WeChat.exe", "", false),
            &[],
            AudioFormat::Mp3,
            CodexMode::CopyOnly,
        );
        p.max_seconds = 60;
        p.max_bytes = 10 * 1024 * 1024;
        assert!(limit_warning(30.0, 1024, &p).is_none());
        assert!(limit_warning(75.0, 12 * 1024 * 1024, &p).is_some());
    }
}
