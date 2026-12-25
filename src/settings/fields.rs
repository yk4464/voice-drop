use super::*;
use crate::config::HotkeySettings;

pub(super) const EDITORS: usize = 16;
pub(super) const PALETTE_EDIT: usize = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum FieldId {
    Apps,
    Folder,
    Search,
    Title,
    Start,
    End,
    GateDb,
    MaxSecs,
    SegmentSecs,
    SilenceWarnSecs,
    RuleName,
    RulePattern,
    RuleMaxSecs,
    RuleMaxMb,
    NamingTemplate,
    BatchTags,
    RowTags,
    RowNote,
    GainDb,
    Speed,
    SilenceDb,
    SilenceMinMs,
    SilenceTargetMs,
    MarkerName,
    PresetName,
    PresetDb,
    PresetMinMs,
    PresetTargetMs,
    PresetSpeed,
    SimTarget,
    PaletteQuery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EditorContext {
    Record,
    Delivery,
    History,
    Studio,
    Preferences,
    Diagnostics,
    Meta,
}

pub(super) fn editor_context(f: &Form) -> EditorContext {
    if f.meta_modal.is_some() {
        return EditorContext::Meta;
    }
    if f.page == Page::History && f.studio.is_some() {
        EditorContext::Studio
    } else {
        match f.page {
            Page::Record => EditorContext::Record,
            Page::Delivery => EditorContext::Delivery,
            Page::History => EditorContext::History,
            Page::Preferences => EditorContext::Preferences,
            Page::Diagnostics => EditorContext::Diagnostics,
        }
    }
}

/// 固定编辑器占用 0..=5，动态池复用 6..=14，命令面板输入独占 15。
pub(super) fn editor_slot(field: FieldId, ctx: EditorContext) -> usize {
    use EditorContext::*;
    use FieldId::*;
    match field {
        Apps => APPS,
        Folder => FOLDER,
        Search => SEARCH,
        Title => TITLE,
        Start => START,
        End => END,
        PaletteQuery => PALETTE_EDIT,
        GateDb if ctx == Record => 6,
        MaxSecs if ctx == Record => 7,
        SegmentSecs if ctx == Record => 8,
        SilenceWarnSecs if ctx == Record => 9,
        RuleName if ctx == Delivery => 6,
        RulePattern if ctx == Delivery => 7,
        RuleMaxSecs if ctx == Delivery => 8,
        RuleMaxMb if ctx == Delivery => 9,
        NamingTemplate if ctx == Delivery => 10,
        BatchTags if ctx == History => 6,
        RowTags if ctx == Meta => 6,
        RowNote if ctx == Meta => 7,
        GainDb if ctx == Studio => 6,
        Speed if ctx == Studio => 7,
        SilenceDb if ctx == Studio => 8,
        SilenceMinMs if ctx == Studio => 9,
        SilenceTargetMs if ctx == Studio => 10,
        MarkerName if ctx == Studio => 11,
        PresetName if ctx == Preferences => 6,
        PresetDb if ctx == Preferences => 7,
        PresetMinMs if ctx == Preferences => 8,
        PresetTargetMs if ctx == Preferences => 9,
        PresetSpeed if ctx == Preferences => 10,
        SimTarget if ctx == Diagnostics => 6,
        // 非当前上下文字段回退到池首槽，正常流程不会用到（仅防御越界）。
        _ => 6,
    }
}

pub(super) fn fixed_field(slot: usize) -> Option<FieldId> {
    match slot {
        APPS => Some(FieldId::Apps),
        FOLDER => Some(FieldId::Folder),
        SEARCH => Some(FieldId::Search),
        TITLE => Some(FieldId::Title),
        START => Some(FieldId::Start),
        END => Some(FieldId::End),
        PALETTE_EDIT => Some(FieldId::PaletteQuery),
        _ => None,
    }
}

pub(super) fn field_cue(field: FieldId) -> &'static str {
    use FieldId::*;
    match field {
        Apps => "指定应用",
        Folder => "录音文件夹",
        Search => "搜索录音",
        Title => "录音标题",
        Start => "选区起点",
        End => "选区终点",
        GateDb => "门限 dB",
        MaxSecs => "秒，0 不限",
        SegmentSecs => "秒，0 不分段",
        SilenceWarnSecs => "秒，0 关闭",
        RuleName => "规则名称",
        RulePattern => "如 WeChat.exe 或窗口关键词",
        RuleMaxSecs => "秒，0 不限",
        RuleMaxMb => "MB，0 不限",
        NamingTemplate => "{YYYYMMDD}-{HHmm}-{app}",
        BatchTags => "标签，逗号分隔",
        RowTags => "该行标签，逗号分隔",
        RowNote => "该行文字备注",
        GainDb => "dB",
        Speed => "倍速",
        SilenceDb => "阈值 dB",
        SilenceMinMs => "最短 ms",
        SilenceTargetMs => "目标 ms",
        MarkerName => "标记名称（可选）",
        PresetName => "预设名称",
        PresetDb => "阈值 dB",
        PresetMinMs => "最短 ms",
        PresetTargetMs => "目标 ms",
        PresetSpeed => "倍速 0.5-2",
        SimTarget => "进程名或窗口关键词，留空模拟前台",
        PaletteQuery => "输入命令、页面、预设或录音名称…",
    }
}

pub(super) fn field_limit(field: FieldId) -> isize {
    use FieldId::*;
    match field {
        Folder => 32767,
        Apps | SimTarget => 1000,
        Search | RowNote => 2000,
        Title | RulePattern | NamingTemplate => 200,
        RuleName | PresetName | MarkerName => 60,
        PaletteQuery => 120,
        _ => 32,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HotkeySlot {
    Main,
    Studio,
    Mix,
    CopyLast,
    PauseAll,
    Marker,
    Restart,
    Reroute,
}

impl HotkeySlot {
    pub const ALL: [Self; 8] = [
        Self::Main,
        Self::Studio,
        Self::Mix,
        Self::CopyLast,
        Self::PauseAll,
        Self::Marker,
        Self::Restart,
        Self::Reroute,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Main => "常规录音（主热键）",
            Self::Studio => "录音后打开剪辑台",
            Self::Mix => "混音快捷录音",
            Self::CopyLast => "复制上一条录音",
            Self::PauseAll => "暂停/恢复热键",
            Self::Marker => "录音中打标记",
            Self::Restart => "录音中重录",
            Self::Reroute => "录音中临时改道",
        }
    }

    pub fn short_name(self) -> &'static str {
        match self {
            Self::Main => "主录音",
            Self::Studio => "录音+剪辑",
            Self::Mix => "混音录音",
            Self::CopyLast => "复制上条",
            Self::PauseAll => "暂停热键",
            Self::Marker => "录音标记",
            Self::Restart => "录音重录",
            Self::Reroute => "临时改道",
        }
    }

    pub fn get(self, hotkeys: &HotkeySettings, main: &Shortcut) -> Option<Shortcut> {
        match self {
            Self::Main => Some(*main),
            Self::Studio => hotkeys.studio,
            Self::Mix => hotkeys.mix,
            Self::CopyLast => hotkeys.copy_last,
            Self::PauseAll => hotkeys.pause_all,
            Self::Marker => hotkeys.marker,
            Self::Restart => hotkeys.restart,
            Self::Reroute => hotkeys.reroute,
        }
    }

    pub fn set(
        self,
        hotkeys: &mut HotkeySettings,
        main: &mut Shortcut,
        value: Option<Shortcut>,
    ) {
        match self {
            Self::Main => {
                if let Some(v) = value {
                    *main = v;
                }
            }
            Self::Studio => hotkeys.studio = value,
            Self::Mix => hotkeys.mix = value,
            Self::CopyLast => hotkeys.copy_last = value,
            Self::PauseAll => hotkeys.pause_all = value,
            Self::Marker => hotkeys.marker = value,
            Self::Restart => hotkeys.restart = value,
            Self::Reroute => hotkeys.reroute = value,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SliderId {
    MicGain,
    SystemGain,
    GateDb,
    DocGain,
    SoundVolume,
}

pub(super) fn slider_bounds(id: SliderId) -> (f32, f32, f32) {
    match id {
        SliderId::MicGain | SliderId::SystemGain => (0.1, 3.0, 0.05),
        SliderId::GateDb => (-70., -15., 1.),
        SliderId::DocGain => (-12., 18., 0.5),
        SliderId::SoundVolume => (0., 1., 0.05),
    }
}

pub(super) fn slider_fraction(id: SliderId, value: f32) -> f32 {
    let (min, max, _) = slider_bounds(id);
    ((value - min) / (max - min)).clamp(0., 1.)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DspFlag {
    Denoise,
    Highpass,
    Agc,
    Gate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PresetFlag {
    RemoveSilence,
    ClearVoice,
    Boost,
    Fade,
}

#[derive(Default, Clone, Debug)]
pub(super) struct QueueStatus {
    pub active: usize,
    pub queued: usize,
    pub failed: usize,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub(super) struct OnboardingState {
    pub step: usize,
    pub hotkey_verified: bool,
    pub conflict_note: String,
    pub checked_hotkey: bool,
}

impl Default for OnboardingState {
    fn default() -> Self {
        Self {
            step: 0,
            hotkey_verified: false,
            conflict_note: String::new(),
            checked_hotkey: false,
        }
    }
}
