//! 主窗口 `Ctrl+K` 全局命令面板的纯模型：构建候选命令、模糊匹配排序与选择状态维护。
//! 不依赖 Win32，不修改设置或录音库，只产出 [`PaletteAction`] 供主循环执行。

use std::collections::HashSet;

use crate::config::{AccentColor, AudioSourceMode, EndBehavior, ThemeMode, builtin_presets};
use crate::input::Shortcut;
use crate::model::{AudioFormat, CodexMode};
use crate::storage::Settings;

const PAGE_STEP: usize = 8;
const MAX_RECORDING_ITEMS: usize = 50;

// 匹配层级基础分：标题子串 > 关键词子串 > 标题子序列 > 关键词子序列。
const TIER_TITLE_SUBSTR: i32 = 10_000;
const TIER_KEYWORDS_SUBSTR: i32 = 5_000;
const TIER_TITLE_SUBSEQ: i32 = 2_000;
const TIER_KEYWORDS_SUBSEQ: i32 = 1_000;
// 层内加分上限，保证任意长度查询都不会跨层级反超。
const BONUS_MAX: i32 = 4_000;

#[derive(Clone, Debug, PartialEq)]
pub enum PaletteAction {
    StartRecord,
    StartStudioRecord,
    StartMixRecord,
    TogglePauseRecording,
    FinishRecording,
    CancelRecording,
    TogglePauseAllHotkeys,
    CopyLastRecording,
    SetCodexMode(CodexMode),
    SetAudioFormat(AudioFormat),
    SetSourceMode(AudioSourceMode),
    SelectDevice(String),
    SelectDefaultDevice,
    ToggleDenoise,
    ToggleHighpass,
    ToggleAgc,
    ToggleGate,
    ToggleClearVoice,
    SetTheme(ThemeMode),
    SetAccent(AccentColor),
    CycleOverlayStyle,
    ToggleOverlayEndBehavior,
    ApplyExportPreset(String),
    OpenPage(PalettePage),
    OpenRecording(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PalettePage {
    Record,
    Delivery,
    History,
    Diagnostics,
    Onboarding,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PaletteItem {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub keywords: String,
    pub shortcut: String,
    pub action: PaletteAction,
}

fn shortcut_hint(sc: Option<&Shortcut>) -> String {
    sc.map(Shortcut::display_name).unwrap_or_default()
}

fn toggle_subtitle(on: bool) -> String {
    if on {
        "当前已开启"
    } else {
        "当前已关闭"
    }
    .to_string()
}

fn current_hint(current: &str, is_current: bool) -> String {
    if is_current {
        format!("当前：{current}")
    } else {
        format!("当前为{current}，点击切换")
    }
}

fn push_item(
    items: &mut Vec<PaletteItem>,
    id: impl Into<String>,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    keywords: impl Into<String>,
    shortcut: impl Into<String>,
    action: PaletteAction,
) {
    items.push(PaletteItem {
        id: id.into(),
        title: title.into(),
        subtitle: subtitle.into(),
        keywords: keywords.into(),
        shortcut: shortcut.into(),
        action,
    });
}

/// 按常用命令在前的优先级构建全部候选条目；同一份输入产出的 `id` 全局唯一且顺序稳定。
pub fn build_items(
    settings: &Settings,
    devices: &[(String, String)],
    recordings: &[(String, String)],
) -> Vec<PaletteItem> {
    let mut items = Vec::new();

    // 1. 录音与投递常用命令
    push_item(
        &mut items,
        "cmd.start_record",
        "开始录音",
        format!(
            "当前音源：{} · {}",
            settings.audio.source.name(),
            settings.format.name()
        ),
        "record start luyin kaishi",
        settings.hotkey.display_name(),
        PaletteAction::StartRecord,
    );
    push_item(
        &mut items,
        "cmd.finish_record",
        "完成录音并投递",
        "结束当前录音并投递到目标应用",
        "finish stop done wancheng tingzhi",
        "",
        PaletteAction::FinishRecording,
    );
    push_item(
        &mut items,
        "cmd.cancel_record",
        "取消录音（放弃本次）",
        "丢弃正在进行的录音，不保存文件",
        "cancel abort quxiao fangqi",
        "",
        PaletteAction::CancelRecording,
    );
    push_item(
        &mut items,
        "cmd.toggle_pause",
        "暂停 / 继续录音",
        "切换当前录音的暂停状态",
        "pause resume zanting jixu",
        "",
        PaletteAction::TogglePauseRecording,
    );
    push_item(
        &mut items,
        "cmd.start_studio_record",
        "开始录音并打开剪辑台",
        "录音结束后自动进入剪辑台编辑",
        "studio edit jianjitai luyin",
        shortcut_hint(settings.hotkeys.studio.as_ref()),
        PaletteAction::StartStudioRecord,
    );
    push_item(
        &mut items,
        "cmd.start_mix_record",
        "混音快捷录音",
        "同时录制麦克风与系统声音",
        "mix system hunyin shengka",
        shortcut_hint(settings.hotkeys.mix.as_ref()),
        PaletteAction::StartMixRecord,
    );
    push_item(
        &mut items,
        "cmd.pause_all_hotkeys",
        "暂停 / 恢复全局热键",
        "临时禁用或恢复所有全局录音快捷键",
        "hotkey pause all hotkeys rejian zanting",
        shortcut_hint(settings.hotkeys.pause_all.as_ref()),
        PaletteAction::TogglePauseAllHotkeys,
    );
    push_item(
        &mut items,
        "cmd.copy_last",
        "复制上一条录音",
        "把最近一次录音文件复制到剪贴板",
        "copy last fuzhi shangyitiao clipboard",
        shortcut_hint(settings.hotkeys.copy_last.as_ref()),
        PaletteAction::CopyLastRecording,
    );

    let current_mode = settings.codex_mode();
    for mode in CodexMode::ALL {
        let (key, keywords) = match mode {
            CodexMode::Local => ("local", "local save codex mode jinbaocun baocun"),
            CodexMode::CopyOnly => ("copy_only", "copy only codex mode jinfuzhi fuzhi"),
            CodexMode::Attach => ("attach", "attach codex mode jinfujian fujian"),
            CodexMode::Send => ("send", "send auto codex mode zidongfasong fasong"),
        };
        push_item(
            &mut items,
            format!("codex.{key}"),
            format!("投递模式：{}", mode.label()),
            current_hint(current_mode.label(), current_mode == mode),
            keywords,
            "",
            PaletteAction::SetCodexMode(mode),
        );
    }

    for fmt in AudioFormat::ALL {
        let keywords = match fmt {
            AudioFormat::M4a => "format m4a aac geshi",
            AudioFormat::Ogg => "format ogg opus geshi yuyin",
            AudioFormat::Mp3 => "format mp3 geshi",
            AudioFormat::Wav => "format wav lossless wusun geshi",
        };
        let subtitle = if settings.format == fmt {
            format!("当前格式 · {}", fmt.description())
        } else {
            fmt.description().to_string()
        };
        push_item(
            &mut items,
            format!("format.{}", fmt.extension()),
            format!("录音格式：{}", fmt.name()),
            subtitle,
            keywords,
            "",
            PaletteAction::SetAudioFormat(fmt),
        );
    }

    // 2. 音频源与输入设备
    for mode in [
        AudioSourceMode::Mic,
        AudioSourceMode::System,
        AudioSourceMode::Mix,
    ] {
        let (key, keywords) = match mode {
            AudioSourceMode::Mic => ("mic", "mic source yinyuan jinmaikefeng maikefeng"),
            AudioSourceMode::System => ("system", "system source audio xitong shengyin"),
            AudioSourceMode::Mix => ("mix", "mix source hunyin maikefeng system"),
        };
        push_item(
            &mut items,
            format!("source.{key}"),
            format!("音源：{}", mode.name()),
            current_hint(mode.name(), settings.audio.source == mode),
            keywords,
            "",
            PaletteAction::SetSourceMode(mode),
        );
    }

    let default_subtitle = if settings.device_id.is_none() {
        "当前：系统默认麦克风"
    } else {
        "自动使用系统默认输入设备"
    };
    push_item(
        &mut items,
        "device.default",
        "使用系统默认麦克风",
        default_subtitle,
        "default mic device moren maikefeng system",
        "",
        PaletteAction::SelectDefaultDevice,
    );
    for (index, (device_id, name)) in devices.iter().enumerate() {
        let is_current = settings.device_id.as_deref() == Some(device_id.as_str());
        let subtitle = if is_current {
            "当前设备（已选中）"
        } else {
            "点击切换到此麦克风设备"
        };
        push_item(
            &mut items,
            format!("device.select.{index}"),
            format!("切换麦克风：{name}"),
            subtitle,
            format!(
                "mic microphone qiehuan maikefeng shebei device {}",
                device_id.to_lowercase()
            ),
            "",
            PaletteAction::SelectDevice(device_id.clone()),
        );
    }

    // 3. DSP 开关（clear_voice 不在 AudioSettings 上，单独提示其作用范围）
    push_item(
        &mut items,
        "dsp.denoise",
        "切换降噪",
        toggle_subtitle(settings.audio.denoise),
        "denoise dsp jiangzao",
        "",
        PaletteAction::ToggleDenoise,
    );
    push_item(
        &mut items,
        "dsp.highpass",
        "切换高通滤波",
        toggle_subtitle(settings.audio.highpass),
        "highpass hpf dsp gaotong filter",
        "",
        PaletteAction::ToggleHighpass,
    );
    push_item(
        &mut items,
        "dsp.agc",
        "切换自动增益（AGC）",
        toggle_subtitle(settings.audio.agc),
        "agc auto gain zidong zengyi dsp",
        "",
        PaletteAction::ToggleAgc,
    );
    let gate_subtitle = if settings.audio.gate {
        format!(
            "当前已开启（阈值 {:.0} dB）",
            settings.audio.gate_threshold_db
        )
    } else {
        toggle_subtitle(false)
    };
    push_item(
        &mut items,
        "dsp.gate",
        "切换噪声门限",
        gate_subtitle,
        "gate noise threshold menxian dsp",
        "",
        PaletteAction::ToggleGate,
    );
    push_item(
        &mut items,
        "dsp.clear_voice",
        "切换清晰人声",
        "人声增强处理（作用于导出预设 / 剪辑参数）",
        "clear voice qingxi rensheng dsp",
        "",
        PaletteAction::ToggleClearVoice,
    );

    // 4. 外观
    for theme in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::System] {
        let (key, keywords) = match theme {
            ThemeMode::Dark => ("dark", "theme dark darkmode shense zhuti"),
            ThemeMode::Light => ("light", "theme light lightmode qianse zhuti"),
            ThemeMode::System => ("system", "theme system auto follow xitong zhuti"),
        };
        push_item(
            &mut items,
            format!("theme.{key}"),
            format!("主题：{}", theme.name()),
            current_hint(theme.name(), settings.theme == theme),
            keywords,
            "",
            PaletteAction::SetTheme(theme),
        );
    }

    for accent in AccentColor::ALL {
        let (key, keywords) = match accent {
            AccentColor::Coral => ("coral", "accent color coral orange qiangdiaose shanhu"),
            AccentColor::Sage => ("sage", "accent color sage green qiangdiaose lv"),
            AccentColor::Blue => ("blue", "accent color blue qiangdiaose lan wulan"),
            AccentColor::Violet => ("violet", "accent color violet purple qiangdiaose zi"),
            AccentColor::Amber => ("amber", "accent color amber yellow qiangdiaose hupo"),
        };
        push_item(
            &mut items,
            format!("accent.{key}"),
            format!("强调色：{}", accent.name()),
            current_hint(accent.name(), settings.accent == accent),
            keywords,
            "",
            PaletteAction::SetAccent(accent),
        );
    }

    push_item(
        &mut items,
        "overlay.style",
        "切换悬浮条样式",
        format!(
            "当前：{}，点击切换为{}",
            settings.overlay.style.name(),
            settings.overlay.style.next().name()
        ),
        "overlay style xuanfutiao yangshi",
        "",
        PaletteAction::CycleOverlayStyle,
    );
    let end_subtitle = match settings.overlay.end_behavior {
        EndBehavior::Dismiss => "当前：结束后自动收起",
        EndBehavior::Popover => "当前：结束后弹出操作气泡",
    };
    push_item(
        &mut items,
        "overlay.end",
        "切换悬浮条结束行为",
        end_subtitle,
        "overlay end behavior popover dismiss xuanfutiao jieshu",
        "",
        PaletteAction::ToggleOverlayEndBehavior,
    );

    // 5. 页面导航
    for (key, title, subtitle, keywords, page) in [
        (
            "record",
            "打开录音页面",
            "前往主窗口录音页",
            "page open record luyin yemian dakai",
            PalettePage::Record,
        ),
        (
            "delivery",
            "打开投递设置页面",
            "前往投递规则与投递方式设置",
            "page open delivery settings tousong shezhi yemian",
            PalettePage::Delivery,
        ),
        (
            "history",
            "打开历史记录页面",
            "查看历史录音与录音库",
            "page open history library lishi yemian",
            PalettePage::History,
        ),
        (
            "diagnostics",
            "打开诊断页面",
            "查看运行状态与诊断信息",
            "page open diagnostics diag zhenduan yemian",
            PalettePage::Diagnostics,
        ),
        (
            "onboarding",
            "打开新手引导",
            "重新查看首次使用引导",
            "page open onboarding guide xinshou yindao yemian",
            PalettePage::Onboarding,
        ),
    ] {
        push_item(
            &mut items,
            format!("page.{key}"),
            title,
            subtitle,
            keywords,
            "",
            PaletteAction::OpenPage(page),
        );
    }

    // 6. 导出预设：用户设置中的预设优先，再补未包含的内置预设，按预设 id 去重。
    let mut seen_presets = HashSet::new();
    let builtins = builtin_presets();
    let presets = settings
        .export_presets
        .iter()
        .chain(builtins.iter())
        .filter(|p| seen_presets.insert(p.id.clone()));
    for (preset_index, p) in presets.enumerate() {
        let mut parts = vec![p.format.name().to_string()];
        if p.clear_voice {
            parts.push("清晰人声".to_string());
        }
        if p.remove_silence {
            parts.push("去静音".to_string());
        }
        if (p.speed - 1.0).abs() > f32::EPSILON {
            parts.push(format!("{:.1}x 变速", p.speed));
        }
        push_item(
            &mut items,
            format!("preset.apply.{preset_index}"),
            format!("应用导出预设：{}", p.name),
            parts.join(" · "),
            format!(
                "preset export yushe daochu {} {} {}",
                p.id.to_lowercase(),
                p.format.extension(),
                p.format.name().to_lowercase()
            ),
            "",
            PaletteAction::ApplyExportPreset(p.id.clone()),
        );
    }

    // 7. 最近录音（最多 50 条，保持传入顺序）
    for (index, (clip_id, title)) in recordings.iter().take(MAX_RECORDING_ITEMS).enumerate() {
        let title_text = if title.trim().is_empty() {
            "打开录音（未命名）".to_string()
        } else {
            format!("打开录音：{title}")
        };
        push_item(
            &mut items,
            format!("recording.open.{index}"),
            title_text,
            "最近录音 · 在剪辑台中打开",
            format!("open recording clip luyin daka {}", clip_id.to_lowercase()),
            "",
            PaletteAction::OpenRecording(clip_id.clone()),
        );
    }

    items
}

/// 计算查询与候选条目的模糊匹配分数；`None` 表示未命中，分数越高排名越靠前。
/// 查询忽略首尾空白与大小写、按空白分词（全部词命中才返回 `Some`，分数累加）；
/// 中文等非 ASCII 词只按连续子串匹配，ASCII 字母数字词额外支持子序列匹配。
pub fn score_match(query: &str, title: &str, keywords: &str) -> Option<i32> {
    let query_lower = query.trim().to_lowercase();
    let mut terms = query_lower.split_whitespace().peekable();
    if terms.peek().is_none() {
        return Some(0);
    }

    let title_lower = title.to_lowercase();
    let keywords_lower = keywords.to_lowercase();
    let mut total = 0i32;
    for term in terms {
        // 只对纯 ASCII 字母数字词启用子序列，避免中文或标点被散乱字符误命中。
        let allow_subseq = term.chars().all(|c| c.is_ascii_alphanumeric());
        let t_score = match_in_text(term, &title_lower, true, allow_subseq);
        let k_score = match_in_text(term, &keywords_lower, false, allow_subseq);
        match (t_score, k_score) {
            (Some(t), Some(k)) => total = total.saturating_add(t.max(k)),
            (Some(t), None) => total = total.saturating_add(t),
            (None, Some(k)) => total = total.saturating_add(k),
            (None, None) => return None,
        }
    }
    Some(total)
}

fn match_in_text(term: &str, text_lower: &str, is_title: bool, allow_subseq: bool) -> Option<i32> {
    let term_chars = term.chars().count();
    let mut best_substr: Option<i32> = None;
    for (byte_pos, _) in text_lower.match_indices(term) {
        let bonus = substring_bonus(text_lower, byte_pos, term.len(), term_chars);
        best_substr = Some(best_substr.map_or(bonus, |prev| prev.max(bonus)));
    }
    if let Some(bonus) = best_substr {
        let base = if is_title {
            TIER_TITLE_SUBSTR
        } else {
            TIER_KEYWORDS_SUBSTR
        };
        return Some(base + bonus.clamp(0, BONUS_MAX));
    }

    if !allow_subseq {
        return None;
    }
    let bonus = subsequence_bonus(term, text_lower)?;
    let base = if is_title {
        TIER_TITLE_SUBSEQ
    } else {
        TIER_KEYWORDS_SUBSEQ
    };
    Some(base + bonus.clamp(0, BONUS_MAX))
}

fn substring_bonus(
    text_lower: &str,
    byte_pos: usize,
    term_len_bytes: usize,
    term_chars: usize,
) -> i32 {
    let mut bonus = term_chars as i32 * 15; // 连续字符匹配加分
    if byte_pos == 0 {
        bonus += 1000; // 字段前缀命中额外加分
    } else if let Some(prev) = text_lower[..byte_pos].chars().next_back()
        && !prev.is_alphanumeric()
    {
        bonus += 400; // 词首命中额外加分
    }
    if byte_pos == 0 && byte_pos + term_len_bytes == text_lower.len() {
        bonus += 500; // 整字段完全一致
    }
    bonus
}

fn subsequence_bonus(term: &str, text_lower: &str) -> Option<i32> {
    let term_chars: Vec<char> = term.chars().collect();
    let text_chars: Vec<char> = text_lower.chars().collect();
    let mut positions = Vec::with_capacity(term_chars.len());
    let mut matched = 0usize;

    for (idx, &ch) in text_chars.iter().enumerate() {
        if matched < term_chars.len() && ch == term_chars[matched] {
            positions.push(idx);
            matched += 1;
            if matched == term_chars.len() {
                break;
            }
        }
    }
    if matched < term_chars.len() {
        return None;
    }

    // 限制单个间隔的最大跨度，防止短缩写隔着多个拼音词乱序误命中。
    let max_gap = term_chars.len() * 2 + 2;
    let mut bonus = 0i32;
    if positions[0] == 0 {
        bonus += 300;
    } else if !text_chars[positions[0] - 1].is_alphanumeric() {
        bonus += 150;
    }
    for (i, &pos) in positions.iter().enumerate() {
        bonus += 4; // 子序列每字符基础分
        if i > 0 {
            let gap = pos - positions[i - 1] - 1;
            if gap > max_gap {
                return None;
            }
            if gap == 0 {
                bonus += 15; // 相邻连续命中加分
            } else {
                bonus -= 2 * gap as i32; // 间隔扣分
            }
        }
    }
    Some(bonus)
}

#[derive(Clone, Debug)]
pub struct Palette {
    source: Vec<PaletteItem>,
    query: String,
    filtered: Vec<usize>,
    selected: usize,
}

impl Palette {
    pub fn new(items: Vec<PaletteItem>) -> Self {
        let filtered = (0..items.len()).collect();
        Self {
            source: items,
            query: String::new(),
            filtered,
            selected: 0,
        }
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = query.into();
        self.refilter();
    }

    pub fn push_char(&mut self, c: char) {
        if c.is_control() {
            return;
        }
        self.query.push(c);
        self.refilter();
    }

    pub fn backspace(&mut self) {
        self.query.pop();
        self.refilter();
    }

    pub fn clear_query(&mut self) {
        self.query.clear();
        self.refilter();
    }

    pub fn move_up(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    pub fn move_down(&mut self) {
        if self.selected + 1 < self.filtered.len() {
            self.selected += 1;
        }
    }

    pub fn page_up(&mut self) {
        self.selected = self.selected.saturating_sub(PAGE_STEP);
    }

    pub fn page_down(&mut self) {
        if let Some(last) = self.filtered.len().checked_sub(1) {
            self.selected = (self.selected + PAGE_STEP).min(last);
        }
    }

    pub fn selected_index(&self) -> usize {
        if self.filtered.is_empty() {
            0
        } else {
            self.selected
        }
    }

    pub fn selected(&self) -> Option<&PaletteItem> {
        self.at(self.selected_index())
    }

    pub fn len(&self) -> usize {
        self.filtered.len()
    }

    pub fn is_empty(&self) -> bool {
        self.filtered.is_empty()
    }

    pub fn items(&self) -> impl Iterator<Item = &PaletteItem> + '_ {
        self.filtered.iter().map(|&i| &self.source[i])
    }

    pub fn filtered(&self) -> Vec<&PaletteItem> {
        self.items().collect()
    }

    pub fn at(&self, index: usize) -> Option<&PaletteItem> {
        self.filtered.get(index).map(|&i| &self.source[i])
    }

    fn refilter(&mut self) {
        self.selected = 0;
        if self.query.trim().is_empty() {
            self.filtered = (0..self.source.len()).collect();
            return;
        }
        let mut scored: Vec<(usize, i32)> = self
            .source
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| {
                score_match(&self.query, &item.title, &item.keywords).map(|score| (idx, score))
            })
            .collect();
        // 分数降序，同分时按原始下标升序保持稳定顺序。
        scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        self.filtered = scored.into_iter().map(|(idx, _)| idx).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn sample_devices() -> Vec<(String, String)> {
        vec![
            ("usb-mic-id".to_string(), "USB Microphone".to_string()),
            ("bt-headset-id".to_string(), "蓝牙耳机".to_string()),
        ]
    }

    fn sample_items(settings: &Settings) -> Vec<PaletteItem> {
        let recordings = vec![
            ("clip-1".to_string(), "产品讨论".to_string()),
            ("clip-2".to_string(), "灵感速记".to_string()),
        ];
        build_items(settings, &sample_devices(), &recordings)
    }

    #[test]
    fn empty_query_keeps_all_items_in_original_order() {
        let settings = Settings::default();
        let items = sample_items(&settings);
        assert!(!items.is_empty());

        let palette = Palette::new(items.clone());
        assert_eq!(palette.query(), "");
        assert_eq!(palette.len(), items.len());
        assert!(!palette.is_empty());
        assert_eq!(palette.selected_index(), 0);
        assert_eq!(palette.at(0), items.first());
        assert_eq!(palette.selected(), items.first());
        assert_eq!(palette.at(items.len()), None);
        assert_eq!(palette.items().count(), items.len());
        assert_eq!(palette.filtered(), items.iter().collect::<Vec<_>>());
    }

    #[test]
    fn chinese_microphone_query_hits_device_and_mic_source() {
        let settings = Settings::default();
        let mut palette = Palette::new(sample_items(&settings));
        palette.set_query("麦克风");

        let actions: Vec<&PaletteAction> = palette.items().map(|i| &i.action).collect();
        assert!(
            actions.contains(&&PaletteAction::SelectDevice("usb-mic-id".to_string())),
            "麦克风搜索应命中 USB 麦克风设备"
        );
        assert!(
            actions.contains(&&PaletteAction::SetSourceMode(AudioSourceMode::Mic)),
            "麦克风搜索应命中仅麦克风声源命令"
        );

        let title_hit = score_match("麦克风", "切换麦克风：USB Microphone", "").unwrap();
        let mid_hit = score_match("麦克风", "音源：仅麦克风", "").unwrap();
        let kw_hit = score_match("麦克风", "音源切换", "maikefeng 麦克风").unwrap();
        assert!(title_hit > kw_hit && mid_hit > kw_hit);
        // 中文要求连续子串，散乱字序不命中。
        assert_eq!(score_match("麦克风", "麦与风之间隔着克", ""), None);
    }

    #[test]
    fn english_alias_search_is_case_insensitive() {
        let settings = Settings::default();
        let items = sample_items(&settings);
        for (q_lower, q_upper) in [("mic", "MIC"), ("theme", "ThEmE"), ("copy", "CoPy")] {
            let mut p_lower = Palette::new(items.clone());
            p_lower.set_query(q_lower);
            let mut p_upper = Palette::new(items.clone());
            p_upper.set_query(q_upper);

            assert!(!p_lower.is_empty(), "查询 {q_lower} 应有命中");
            assert_eq!(p_lower.len(), p_upper.len());
            let ids_lower: Vec<&str> = p_lower.items().map(|i| i.id.as_str()).collect();
            let ids_upper: Vec<&str> = p_upper.items().map(|i| i.id.as_str()).collect();
            assert_eq!(ids_lower, ids_upper, "大小写查询结果应一致");
        }

        let mut mic = Palette::new(items.clone());
        mic.set_query("mic");
        assert!(
            mic.items()
                .any(|i| i.action == PaletteAction::SetSourceMode(AudioSourceMode::Mic))
        );

        let mut theme = Palette::new(items.clone());
        theme.set_query("theme");
        assert!(
            theme
                .items()
                .any(|i| i.action == PaletteAction::SetTheme(ThemeMode::Dark))
        );

        let mut copy = Palette::new(items);
        copy.set_query("copy");
        assert!(
            copy.items()
                .any(|i| i.action == PaletteAction::CopyLastRecording)
        );
        assert!(
            copy.items()
                .any(|i| i.action == PaletteAction::SetCodexMode(CodexMode::CopyOnly))
        );
    }

    #[test]
    fn subsequence_match_hits_non_contiguous_targets_and_ranks_contiguous_higher() {
        // `sr` 不连续出现在 "system record" 中，但可按子序列命中。
        let scattered = score_match("sr", "system record", "");
        assert!(scattered.is_some(), "sr 应子序列命中 system record");
        let contiguous = score_match("sr", "sr record", "").unwrap();
        assert!(
            contiguous > scattered.unwrap(),
            "连续子串分数应高于散乱子序列"
        );

        // 同为子序列时，紧凑匹配分数高于大间隔匹配。
        let tight = score_match("cp", "xx cp tail", "").unwrap();
        let loose = score_match("cp", "c___p tail", "").unwrap();
        assert!(tight > loose);

        // 真实条目验证：cpl 可通过子序列命中 copy last。
        let settings = Settings::default();
        let mut palette = Palette::new(sample_items(&settings));
        palette.set_query("cpl");
        assert!(
            palette
                .items()
                .any(|i| i.action == PaletteAction::CopyLastRecording)
        );

        // 跨多个拼音词的超长跨度不应误命中。
        assert_eq!(
            score_match(
                "usb",
                "切换麦克风：蓝牙耳机",
                "mic qiehuan maikefeng shebei"
            ),
            None
        );
    }

    #[test]
    fn multi_word_query_requires_every_term_to_match() {
        let settings = Settings::default();
        let items = sample_items(&settings);
        let mut palette = Palette::new(items);

        palette.set_query("主题 深色");
        assert!(
            palette
                .items()
                .any(|i| i.action == PaletteAction::SetTheme(ThemeMode::Dark))
        );
        assert!(
            !palette
                .items()
                .any(|i| i.action == PaletteAction::SetTheme(ThemeMode::Light))
        );
        assert!(
            !palette
                .items()
                .any(|i| i.action == PaletteAction::SetTheme(ThemeMode::System))
        );

        palette.set_query("mic usb");
        assert!(
            palette
                .items()
                .any(|i| i.action == PaletteAction::SelectDevice("usb-mic-id".to_string()))
        );
        assert!(
            !palette
                .items()
                .any(|i| i.action == PaletteAction::SelectDevice("bt-headset-id".to_string()))
        );
        assert!(
            !palette
                .items()
                .any(|i| i.action == PaletteAction::SetSourceMode(AudioSourceMode::Mic)),
            "仅麦克风音源不含 usb，多词查询应将其排除"
        );

        palette.set_query("主题 不存在的词xyz");
        assert!(palette.is_empty());
        assert_eq!(score_match("主题 深色", "主题：浅色", "theme light"), None);
    }

    #[test]
    fn push_char_and_backspace_preserve_utf8_chinese_boundaries() {
        let settings = Settings::default();
        let mut palette = Palette::new(sample_items(&settings));
        palette.push_char('麦');
        palette.push_char('克');
        palette.push_char('风');
        assert_eq!(palette.query(), "麦克风");
        assert!(
            palette
                .items()
                .any(|i| { i.action == PaletteAction::SetSourceMode(AudioSourceMode::Mic) })
        );

        palette.backspace();
        assert_eq!(palette.query(), "麦克");
        palette.backspace();
        assert_eq!(palette.query(), "麦");
        palette.backspace();
        assert_eq!(palette.query(), "");

        // 控制字符被过滤，不进入查询也不打乱选中位置。
        palette.move_down();
        palette.move_down();
        let before = palette.selected_index();
        palette.push_char('\n');
        palette.push_char('\t');
        palette.push_char('\0');
        assert_eq!(palette.query(), "");
        assert_eq!(palette.selected_index(), before);
    }

    #[test]
    fn selection_navigation_clamps_without_wrapping() {
        let items = sample_items(&Settings::default());
        let mut palette = Palette::new(items);

        palette.move_up();
        assert_eq!(palette.selected_index(), 0);
        palette.page_up();
        assert_eq!(palette.selected_index(), 0);

        for _ in 0..20 {
            palette.move_down();
        }
        assert_eq!(palette.selected_index(), 20);

        palette.page_up();
        assert_eq!(palette.selected_index(), 12);
        palette.page_down();
        assert_eq!(palette.selected_index(), 20);
        palette.page_down();
        assert_eq!(palette.selected_index(), 28);

        palette.set_query("mic");
        assert!(!palette.is_empty());
        for _ in 0..(palette.len() + 5) {
            palette.move_down();
        }
        assert_eq!(palette.selected_index(), palette.len() - 1);
        assert!(palette.selected().is_some());
        palette.page_up();
        assert_eq!(
            palette.selected_index(),
            palette.len().saturating_sub(1 + PAGE_STEP)
        );
        palette.page_down();
        assert_eq!(palette.selected_index(), palette.len() - 1);

        // 空结果边界
        palette.set_query("zzz绝不存在zzz");
        assert!(palette.is_empty());
        assert_eq!(palette.len(), 0);
        assert_eq!(palette.selected(), None);
        assert_eq!(palette.at(0), None);
        assert_eq!(palette.selected_index(), 0);
        palette.move_down();
        palette.move_up();
        palette.page_down();
        palette.page_up();
        assert_eq!(palette.selected_index(), 0);
        assert_eq!(palette.selected(), None);

        palette.clear_query();
        assert_eq!(palette.query(), "");
        assert!(palette.selected().is_some());
        assert_eq!(palette.selected_index(), 0);
    }

    #[test]
    fn empty_query_preserves_source_priority_and_ties_are_stable() {
        let mut items = sample_items(&Settings::default());
        items[0].title = "普通命令".to_string();
        items[0].keywords = "shared".to_string();
        items[1].title = "普通命令二".to_string();
        items[1].keywords = "shared".to_string();
        items[2].title = "shared 开头".to_string();
        items[2].keywords = "".to_string();

        let prefix_id = items[2].id.clone();
        let total = items.len();
        let mut palette = Palette::new(items);
        assert_eq!(palette.at(0).unwrap().id, "cmd.start_record");
        palette.set_query("   ");
        assert_eq!(palette.len(), total);

        palette.set_query("shared");
        assert_eq!(palette.at(0).unwrap().id, prefix_id);
        // 同分的前两项保持原始相对顺序
        let ids: Vec<&str> = palette.items().map(|i| i.id.as_str()).collect();
        let pos0 = ids.iter().position(|id| *id == "cmd.start_record").unwrap();
        let pos1 = ids
            .iter()
            .position(|id| *id == "cmd.finish_record")
            .unwrap();
        assert!(pos0 < pos1);

        palette.clear_query();
        assert_eq!(palette.at(0).unwrap().id, "cmd.start_record");
    }

    #[test]
    fn build_items_ids_are_unique_and_reflect_settings_state() {
        let mut settings = Settings::default();
        settings.audio.denoise = true;
        settings.audio.highpass = false;

        let items = sample_items(&settings);
        let mut ids = HashSet::new();
        for item in &items {
            assert!(ids.insert(&item.id), "重复 id: {}", item.id);
        }

        let denoise = items
            .iter()
            .find(|i| i.action == PaletteAction::ToggleDenoise)
            .expect("应有降噪开关项");
        assert!(denoise.subtitle.contains("开启") || denoise.subtitle.contains("已开启"));
        let highpass = items
            .iter()
            .find(|i| i.action == PaletteAction::ToggleHighpass)
            .expect("应有高通滤波开关项");
        assert!(highpass.subtitle.contains("关闭"));

        let default_devices = items
            .iter()
            .filter(|i| matches!(i.action, PaletteAction::SelectDefaultDevice))
            .count();
        let select_devices: Vec<&PaletteItem> = items
            .iter()
            .filter(|i| matches!(i.action, PaletteAction::SelectDevice(_)))
            .collect();
        assert_eq!(default_devices, 1);
        assert_eq!(select_devices.len(), 2);

        assert!(
            items
                .iter()
                .any(|i| { i.action == PaletteAction::OpenRecording("clip-1".to_string()) })
        );
        assert!(
            items
                .iter()
                .any(|i| { i.action == PaletteAction::OpenRecording("clip-2".to_string()) })
        );
    }

    #[test]
    fn build_items_merges_presets_and_caps_recordings() {
        // 自定义预设 + 与内置预设同 id 的覆盖项
        let settings = Settings {
            export_presets: vec![
                crate::config::ExportPreset {
                    id: "my-custom".to_string(),
                    name: "我的自定义".to_string(),
                    ..Default::default()
                },
                crate::config::ExportPreset {
                    id: "ai-fast".to_string(),
                    name: "自定义极速覆盖".to_string(),
                    ..Default::default()
                },
                // 重复 id 也不应生成重复项或重复条目 id
                crate::config::ExportPreset {
                    id: "my-custom".to_string(),
                    name: "重复自定义".to_string(),
                    ..Default::default()
                },
            ],
            ..Settings::default()
        };
        let recordings: Vec<(String, String)> = (0..60)
            .map(|i| (format!("clip-{i}"), format!("录音 {i}")))
            .collect();
        let items = build_items(&settings, &[], &recordings);

        let mut ids = HashSet::new();
        for item in &items {
            assert!(ids.insert(&item.id), "重复 id: {}", item.id);
        }

        let preset_actions: Vec<&PaletteAction> = items
            .iter()
            .map(|i| &i.action)
            .filter(|a| matches!(a, PaletteAction::ApplyExportPreset(_)))
            .collect();
        assert_eq!(
            preset_actions.len(),
            4,
            "2 个唯一自定义/覆盖 id + 2 个其余内置预设"
        );
        assert!(
            preset_actions.contains(&&PaletteAction::ApplyExportPreset("my-custom".to_string()))
        );
        assert!(preset_actions.contains(&&PaletteAction::ApplyExportPreset(
            "hifi-archive".to_string()
        )));
        assert!(items.iter().any(|i| {
            i.title == "应用导出预设：自定义极速覆盖"
                && i.action == PaletteAction::ApplyExportPreset("ai-fast".to_string())
        }));

        let open_recordings: Vec<&PaletteItem> = items
            .iter()
            .filter(|i| matches!(i.action, PaletteAction::OpenRecording(_)))
            .collect();
        assert_eq!(open_recordings.len(), 50, "录音条目最多截取前 50 条");
        assert_eq!(
            open_recordings[0].action,
            PaletteAction::OpenRecording("clip-0".to_string())
        );
        assert_eq!(
            open_recordings[49].action,
            PaletteAction::OpenRecording("clip-49".to_string())
        );
    }

    #[test]
    fn every_palette_page_and_core_variant_can_be_built() {
        let settings = Settings::default();
        let items = build_items(&settings, &sample_devices(), &[]);
        for page in [
            PalettePage::Record,
            PalettePage::Delivery,
            PalettePage::History,
            PalettePage::Diagnostics,
            PalettePage::Onboarding,
        ] {
            assert!(
                items
                    .iter()
                    .any(|i| i.action == PaletteAction::OpenPage(page)),
                "缺少页面入口 {page:?}"
            );
        }
        for action in [
            PaletteAction::ToggleClearVoice,
            PaletteAction::CycleOverlayStyle,
            PaletteAction::ToggleOverlayEndBehavior,
        ] {
            assert!(
                items.iter().any(|i| i.action == action),
                "缺少动作 {action:?}"
            );
        }
    }
}
