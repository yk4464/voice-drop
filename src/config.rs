use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::input::Shortcut;
use crate::model::{AudioFormat, CodexMode};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioSourceMode {
    #[default]
    Mic,
    System,
    Mix,
}

impl AudioSourceMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Mic => "仅麦克风",
            Self::System => "仅系统声音",
            Self::Mix => "麦克风 + 系统声音",
        }
    }

    pub fn uses_mic(self) -> bool {
        !matches!(self, Self::System)
    }

    pub fn uses_system(self) -> bool {
        matches!(self, Self::System | Self::Mix)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct DspConfig {
    pub denoise: bool,
    pub highpass: bool,
    pub agc: bool,
    pub gate: bool,
    pub gate_threshold_db: f32,
    pub clear_voice: bool,
}

impl Default for DspConfig {
    fn default() -> Self {
        Self {
            denoise: false,
            highpass: false,
            agc: false,
            gate: false,
            gate_threshold_db: -45.,
            clear_voice: false,
        }
    }
}

impl DspConfig {
    pub fn active(&self) -> bool {
        self.denoise || self.highpass || self.agc || self.gate || self.clear_voice
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            (-70. ..=-15.).contains(&self.gate_threshold_db) && self.gate_threshold_db.is_finite(),
            "人声门限应在 -70 dB 到 -15 dB 之间。"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct AudioSettings {
    pub source: AudioSourceMode,
    pub mic_gain: f32,
    pub system_gain: f32,
    pub denoise: bool,
    pub highpass: bool,
    pub agc: bool,
    pub gate: bool,
    #[serde(default)]
    pub clear_voice: bool,
    pub gate_threshold_db: f32,
    pub preferred_devices: Vec<String>,
    pub max_duration_secs: u32,
    pub auto_segment_secs: u32,
    pub silence_warn_secs: u32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            source: AudioSourceMode::Mic,
            mic_gain: 1.0,
            system_gain: 1.0,
            denoise: false,
            highpass: false,
            agc: false,
            gate: false,
            clear_voice: false,
            gate_threshold_db: -45.0,
            preferred_devices: Vec::new(),
            max_duration_secs: 0,
            auto_segment_secs: 0,
            silence_warn_secs: 3,
        }
    }
}

impl AudioSettings {
    pub fn dsp(&self) -> DspConfig {
        DspConfig {
            denoise: self.denoise,
            highpass: self.highpass,
            agc: self.agc,
            gate: self.gate,
            gate_threshold_db: self.gate_threshold_db,
            clear_voice: self.clear_voice,
        }
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            (0.1..=3.0).contains(&self.mic_gain)
                && (0.1..=3.0).contains(&self.system_gain)
                && self.mic_gain.is_finite()
                && self.system_gain.is_finite(),
            "音量比例应在 0.1 到 3.0 之间。"
        );
        self.dsp().validate()?;
        ensure!(
            self.preferred_devices.len() <= 16
                && self.preferred_devices.iter().all(|d| {
                    !d.trim().is_empty() && d.chars().count() <= 200 && !d.contains('\0')
                }),
            "麦克风优先级列表无效。"
        );
        ensure!(
            self.max_duration_secs <= 24 * 3600
                && self.auto_segment_secs <= 24 * 3600
                && (self.auto_segment_secs == 0 || self.auto_segment_secs >= 30)
                && self.silence_warn_secs <= 600,
            "录音时长或分段参数无效。"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeliveryStrategy {
    #[default]
    Auto,
    UiAttach,
    ClipboardPaste,
    DragDrop,
    CopyOnly,
}

impl DeliveryStrategy {
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "智能适配",
            Self::UiAttach => "界面附件注入",
            Self::ClipboardPaste => "文件剪贴板粘贴",
            Self::DragDrop => "模拟文件拖拽",
            Self::CopyOnly => "复制到剪贴板",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MatchKind {
    #[default]
    Exe,
    TitleContains,
    ProcessOrTitle,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct AppProfile {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub match_kind: MatchKind,
    pub pattern: String,
    pub format: Option<AudioFormat>,
    pub mode: Option<CodexMode>,
    pub strategy: DeliveryStrategy,
    pub hotkey_disabled: bool,
    pub max_seconds: u32,
    pub max_bytes: u64,
    pub builtin: bool,
}

impl Default for AppProfile {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            enabled: true,
            match_kind: MatchKind::Exe,
            pattern: String::new(),
            format: None,
            mode: None,
            strategy: DeliveryStrategy::Auto,
            hotkey_disabled: false,
            max_seconds: 0,
            max_bytes: 0,
            builtin: false,
        }
    }
}

impl AppProfile {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.id.trim().is_empty()
                && self.id.chars().count() <= 64
                && self
                    .id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')),
            "投递规则标识无效。"
        );
        ensure!(
            !self.name.trim().is_empty() && self.name.chars().count() <= 40,
            "投递规则名称无效（1–40 字）。"
        );
        ensure!(
            !self.pattern.trim().is_empty()
                && self.pattern.chars().count() <= 200
                && !self.pattern.chars().any(char::is_control),
            "投递规则的匹配内容不能为空。"
        );
        ensure!(
            self.max_seconds <= 24 * 3600 && self.max_bytes <= 4 * 1024 * 1024 * 1024,
            "投递规则的时长或体积上限无效。"
        );
        Ok(())
    }
}

fn default_marker_key() -> Option<Shortcut> {
    Some(Shortcut {
        key: 0x77,
        modifiers: 0,
    })
}

fn default_restart_key() -> Option<Shortcut> {
    Some(Shortcut {
        key: 0x78,
        modifiers: 0,
    })
}

fn default_reroute_key() -> Option<Shortcut> {
    Some(Shortcut {
        key: 0x76,
        modifiers: 0,
    })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct HotkeySettings {
    pub studio: Option<Shortcut>,
    pub mix: Option<Shortcut>,
    pub copy_last: Option<Shortcut>,
    pub pause_all: Option<Shortcut>,
    #[serde(default = "default_marker_key")]
    pub marker: Option<Shortcut>,
    #[serde(default = "default_restart_key")]
    pub restart: Option<Shortcut>,
    #[serde(default = "default_reroute_key")]
    pub reroute: Option<Shortcut>,
}

impl Default for HotkeySettings {
    fn default() -> Self {
        Self {
            studio: None,
            mix: None,
            copy_last: None,
            pause_all: None,
            marker: default_marker_key(),
            restart: default_restart_key(),
            reroute: default_reroute_key(),
        }
    }
}

impl HotkeySettings {
    pub fn all(&self, main: &Shortcut) -> Vec<(&'static str, Shortcut)> {
        let mut list = vec![("常规录音", *main)];
        for (name, key) in [
            ("录音后打开剪辑台", &self.studio),
            ("混音快捷录音", &self.mix),
            ("复制上一条录音", &self.copy_last),
            ("暂停/恢复热键", &self.pause_all),
            ("录音中打标记", &self.marker),
            ("录音中重录", &self.restart),
            ("录音中临时改道", &self.reroute),
        ] {
            if let Some(key) = key {
                list.push((name, *key));
            }
        }
        list
    }

    pub fn validate(&self, main: &Shortcut) -> Result<()> {
        let all = self.all(main);
        for (_name, key) in &all {
            key.validate()?;
        }
        for i in 0..all.len() {
            for j in (i + 1)..all.len() {
                ensure!(
                    !(all[i].1.key == all[j].1.key && all[i].1.modifiers == all[j].1.modifiers),
                    "{} 与 {} 使用了相同快捷键，请分别设置。",
                    all[i].0,
                    all[j].0
                );
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OverlayStyle {
    #[default]
    Standard,
    Compact,
    Dot,
}

impl OverlayStyle {
    pub fn name(self) -> &'static str {
        match self {
            Self::Standard => "标准波形条",
            Self::Compact => "紧凑胶囊",
            Self::Dot => "极简小圆点",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Standard => Self::Compact,
            Self::Compact => Self::Dot,
            Self::Dot => Self::Standard,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EndBehavior {
    #[default]
    Dismiss,
    Popover,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct OverlaySettings {
    pub style: OverlayStyle,
    pub opacity: f32,
    pub end_behavior: EndBehavior,
    pub popover_timeout_secs: u32,
    pub pos: Option<[i32; 2]>,
    pub snap_edge: bool,
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            style: OverlayStyle::Standard,
            opacity: 1.0,
            end_behavior: EndBehavior::Dismiss,
            popover_timeout_secs: 6,
            pos: None,
            snap_edge: true,
        }
    }
}

impl OverlaySettings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (0.3..=1.0).contains(&self.opacity) && self.opacity.is_finite(),
            "悬浮条透明度应在 0.3 到 1.0 之间。"
        );
        ensure!(
            self.popover_timeout_secs <= 120,
            "浮层自动执行等待时间应在 0 到 120 秒之间。"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct LibrarySettings {
    pub naming_template: String,
    pub trash_keep_days: u32,
}

impl Default for LibrarySettings {
    fn default() -> Self {
        Self {
            naming_template: "{label}".to_string(),
            trash_keep_days: 7,
        }
    }
}

impl LibrarySettings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.naming_template.chars().count() <= 80
                && !self.naming_template.chars().any(char::is_control),
            "命名模板最长 80 个字符，不能包含控制字符。"
        );
        ensure!(
            matches!(self.trash_keep_days, 0 | 1 | 3 | 7 | 14 | 30),
            "请选择回收站保留天数。"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct ExportPreset {
    pub id: String,
    pub name: String,
    pub format: AudioFormat,
    pub bitrate_kbps: u32,
    pub clear_voice: bool,
    pub remove_silence: bool,
    pub silence_threshold_db: f32,
    pub silence_min_ms: u32,
    pub silence_target_ms: u32,
    pub speed: f32,
    pub boost: bool,
    pub fade: bool,
}

impl Default for ExportPreset {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            format: AudioFormat::M4a,
            bitrate_kbps: 96,
            clear_voice: false,
            remove_silence: false,
            silence_threshold_db: -48.0,
            silence_min_ms: 800,
            silence_target_ms: 250,
            speed: 1.0,
            boost: false,
            fade: true,
        }
    }
}

impl ExportPreset {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.name.trim().is_empty() && self.name.chars().count() <= 40,
            "导出预设名称应为 1–40 个字符。"
        );
        ensure!(
            !self.id.trim().is_empty()
                && self.id.chars().count() <= 64
                && self
                    .id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')),
            "导出预设标识无效。"
        );
        ensure!(
            self.bitrate_kbps <= 512
                && (0.5..=2.0).contains(&self.speed)
                && self.speed.is_finite()
                && (-65. ..=-20.).contains(&self.silence_threshold_db)
                && self.silence_min_ms <= 30_000
                && self.silence_target_ms <= 10_000
                && self.silence_target_ms <= self.silence_min_ms,
            "导出预设参数超出允许范围。"
        );
        Ok(())
    }
}

pub fn builtin_presets() -> Vec<ExportPreset> {
    vec![
        ExportPreset {
            id: "ai-fast".to_string(),
            name: "发 AI 极速版".to_string(),
            format: AudioFormat::Ogg,
            bitrate_kbps: 16,
            clear_voice: true,
            remove_silence: true,
            silence_threshold_db: -48.0,
            silence_min_ms: 800,
            silence_target_ms: 250,
            speed: 1.2,
            boost: false,
            fade: true,
        },
        ExportPreset {
            id: "hifi-archive".to_string(),
            name: "高保真存档".to_string(),
            format: AudioFormat::M4a,
            bitrate_kbps: 128,
            clear_voice: false,
            remove_silence: false,
            silence_threshold_db: -48.0,
            silence_min_ms: 800,
            silence_target_ms: 250,
            speed: 1.0,
            boost: false,
            fade: false,
        },
        ExportPreset {
            id: "universal-mp3".to_string(),
            name: "通用兼容 MP3".to_string(),
            format: AudioFormat::Mp3,
            bitrate_kbps: 128,
            clear_voice: true,
            remove_silence: false,
            silence_threshold_db: -48.0,
            silence_min_ms: 800,
            silence_target_ms: 250,
            speed: 1.0,
            boost: true,
            fade: true,
        },
    ]
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
    System,
}

impl ThemeMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Dark => "深色",
            Self::Light => "浅色",
            Self::System => "跟随系统",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::System,
            Self::System => Self::Dark,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccentColor {
    #[default]
    Coral,
    Sage,
    Blue,
    Violet,
    Amber,
}

impl AccentColor {
    pub const ALL: [Self; 5] = [
        Self::Coral,
        Self::Sage,
        Self::Blue,
        Self::Violet,
        Self::Amber,
    ];

    pub fn rgb(self) -> u32 {
        match self {
            Self::Coral => 0xff8067,
            Self::Sage => 0x7ec8a2,
            Self::Blue => 0x7eb8f7,
            Self::Violet => 0xb8a1f2,
            Self::Amber => 0xf2c572,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Coral => "珊瑚橙",
            Self::Sage => "鼠尾草绿",
            Self::Blue => "雾蓝",
            Self::Violet => "柔紫",
            Self::Amber => "琥珀",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SoundEvent {
    Start,
    Pause,
    Resume,
    Success,
    Fallback,
    Cancel,
    Alert,
}

impl SoundEvent {
    pub const ALL: [Self; 7] = [
        Self::Start,
        Self::Pause,
        Self::Resume,
        Self::Success,
        Self::Fallback,
        Self::Cancel,
        Self::Alert,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Success => "success",
            Self::Fallback => "fallback",
            Self::Cancel => "cancel",
            Self::Alert => "alert",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Start => "开始录音",
            Self::Pause => "暂停",
            Self::Resume => "恢复",
            Self::Success => "投递成功",
            Self::Fallback => "回退到剪贴板",
            Self::Cancel => "放弃录音",
            Self::Alert => "无声或异常告警",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct SoundSettings {
    pub enabled: bool,
    pub volume: f32,
    pub events: BTreeMap<String, bool>,
    pub custom_files: BTreeMap<String, PathBuf>,
}

impl Default for SoundSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            volume: 0.5,
            events: BTreeMap::new(),
            custom_files: BTreeMap::new(),
        }
    }
}

impl SoundSettings {
    pub fn event_enabled(&self, event: SoundEvent) -> bool {
        self.enabled && self.events.get(event.key()).copied().unwrap_or(true)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            (0.0..=1.0).contains(&self.volume) && self.volume.is_finite(),
            "提示音音量应在 0 到 1 之间。"
        );
        for key in self.events.keys() {
            ensure!(
                SoundEvent::ALL.iter().any(|e| e.key() == key),
                "未知的提示音事件。"
            );
        }
        for (key, path) in &self.custom_files {
            ensure!(
                SoundEvent::ALL.iter().any(|e| e.key() == key),
                "未知的提示音事件。"
            );
            ensure!(
                path.to_str()
                    .is_some_and(|s| s.len() <= 260 && !s.contains('\0'))
                    && path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("wav")),
                "自定义提示音须为 WAV 文件路径。"
            );
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Marker {
    pub id: String,
    pub position: f64,
    pub label: String,
}

impl Default for Marker {
    fn default() -> Self {
        Self {
            id: uuid::Uuid::new_v4().simple().to_string()[..8].to_string(),
            position: 0.0,
            label: String::new(),
        }
    }
}

impl Marker {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.position.is_finite() && self.position >= 0.0 && self.label.chars().count() <= 60,
            "时间轴标记无效。"
        );
        Ok(())
    }
}

pub fn clean_tags(tags: impl IntoIterator<Item = impl AsRef<str>>) -> Result<Vec<String>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for tag in tags {
        let t = tag.as_ref().trim();
        ensure!(
            !t.is_empty()
                && t.chars().count() <= 20
                && !t.chars().any(char::is_control)
                && !t.contains(',')
                && !t.contains('，'),
            "单个标签应为 1–20 字且不含逗号或控制字符。"
        );
        if seen.insert(t.to_lowercase()) {
            out.push(t.to_string());
        }
    }
    ensure!(out.len() <= 12, "每条录音最多设置 12 个标签。");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_validation_cover_nested_settings() {
        assert!(AudioSettings::default().validate().is_ok());
        assert!(OverlaySettings::default().validate().is_ok());
        assert!(LibrarySettings::default().validate().is_ok());
        assert!(SoundSettings::default().validate().is_ok());
        for preset in builtin_presets() {
            preset.validate().unwrap();
        }
        let audio = AudioSettings {
            mic_gain: 9.0,
            ..AudioSettings::default()
        };
        assert!(audio.validate().is_err());
        let audio = AudioSettings {
            gate_threshold_db: -120.0,
            ..AudioSettings::default()
        };
        assert!(audio.validate().is_err());
    }

    #[test]
    fn hotkey_conflicts_are_rejected_and_distinct_keys_pass() {
        let main = Shortcut::default();
        let mut keys = HotkeySettings::default();
        assert!(keys.validate(&main).is_ok());
        keys.pause_all = Some(main);
        assert!(keys.validate(&main).is_err());
        keys.pause_all = Some(Shortcut {
            key: 0x70,
            modifiers: 2,
        });
        assert!(keys.validate(&main).is_ok());
    }

    #[test]
    fn tags_are_deduplicated_and_bounded() {
        assert_eq!(
            clean_tags(["需求", " Bug ", "需求", "灵感"]).unwrap(),
            vec!["需求", "Bug", "灵感"]
        );
        assert!(clean_tags(["含,逗号"]).is_err());
        assert!(clean_tags(Vec::<String>::new()).unwrap().is_empty());
    }
}
