//! 录音库 2.0 纯逻辑：多维筛选/排序、命名模板、存储报告、配置导入导出与变更摘要。
//! 本文件只包含纯函数与数据结构（磁盘空间查询除外），由单元测试全面覆盖。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use chrono::{DateTime, Local, TimeDelta, Utc};
use serde::{Deserialize, Serialize};

use crate::model::AudioFormat;
use crate::storage::{Clip, Settings};

pub const BUNDLE_KIND: &str = "VoiceDropConfig";
pub const BUNDLE_VERSION: u32 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DurationFilter {
    #[default]
    Any,
    Under30s,
    S30to120s,
    Over120s,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DateFilter {
    #[default]
    All,
    Today,
    Last7Days,
    Last30Days,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortBy {
    #[default]
    TimeDesc,
    TimeAsc,
    DurationDesc,
    DurationAsc,
    SizeDesc,
    SizeAsc,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClipQuery {
    pub text: String,
    pub favorites_only: bool,
    pub tags: BTreeSet<String>,
    pub format: Option<AudioFormat>,
    pub target_app: Option<String>,
    pub duration: DurationFilter,
    pub date: DateFilter,
    pub sort: SortBy,
    pub in_trash: bool,
}

impl ClipQuery {
    pub fn matches(&self, clip: &Clip, duration_secs: Option<f64>, now: DateTime<Utc>) -> bool {
        if (clip.deleted_at.is_some()) != self.in_trash {
            return false;
        }
        if self.favorites_only && !clip.favorite {
            return false;
        }
        for tag in &self.tags {
            if !clip.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
                return false;
            }
        }
        if let Some(format) = self.format
            && clip.format != format
        {
            return false;
        }
        if let Some(app) = &self.target_app
            && !clip.target_app.eq_ignore_ascii_case(app)
        {
            return false;
        }
        if let Some(d) = duration_secs {
            match self.duration {
                DurationFilter::Any => {}
                DurationFilter::Under30s if d >= 30.0 => return false,
                DurationFilter::S30to120s if !(30.0..120.0).contains(&d) => return false,
                DurationFilter::Over120s if d < 120.0 => return false,
                _ => {}
            }
        } else if self.duration != DurationFilter::Any {
            return false;
        }
        match self.date {
            DateFilter::All => {}
            DateFilter::Today => {
                let local_now = now.with_timezone(&Local);
                let local_clip = clip.created_utc.with_timezone(&Local);
                if local_now.date_naive() != local_clip.date_naive() {
                    return false;
                }
            }
            DateFilter::Last7Days if clip.created_utc < now - TimeDelta::days(7) => return false,
            DateFilter::Last30Days if clip.created_utc < now - TimeDelta::days(30) => return false,
            _ => {}
        }
        for word in self.text.split_whitespace() {
            let w = word.to_lowercase();
            let hay = format!(
                "{} {} {} {} {} {}",
                clip.title,
                clip.id,
                clip.format.name(),
                clip.format.extension(),
                clip.tags.join(" "),
                clip.note
            )
            .to_lowercase();
            if !hay.contains(&w) {
                return false;
            }
        }
        true
    }

    pub fn filter_and_sort<'a>(
        &self,
        entries: &[(&'a Clip, Option<f64>, u64)],
        now: DateTime<Utc>,
    ) -> Vec<&'a Clip> {
        let mut out: Vec<(&Clip, f64, u64)> = entries
            .iter()
            .filter(|(c, d, _)| self.matches(c, *d, now))
            .map(|(c, d, bytes)| (*c, d.unwrap_or(-1.0), *bytes))
            .collect();
        out.sort_by(|a, b| match self.sort {
            SortBy::TimeDesc => b.0.created_utc.cmp(&a.0.created_utc),
            SortBy::TimeAsc => a.0.created_utc.cmp(&b.0.created_utc),
            SortBy::DurationDesc => {
                b.1.total_cmp(&a.1)
                    .then(b.0.created_utc.cmp(&a.0.created_utc))
            }
            SortBy::DurationAsc => {
                let sa = if a.1 < 0.0 { f64::INFINITY } else { a.1 };
                let sb = if b.1 < 0.0 { f64::INFINITY } else { b.1 };
                sa.total_cmp(&sb)
                    .then(b.0.created_utc.cmp(&a.0.created_utc))
            }
            SortBy::SizeDesc => b.2.cmp(&a.2).then(b.0.created_utc.cmp(&a.0.created_utc)),
            SortBy::SizeAsc => a.2.cmp(&b.2).then(b.0.created_utc.cmp(&a.0.created_utc)),
        });
        out.into_iter().map(|(c, _, _)| c).collect()
    }
}

pub fn collect_tags(clips: &[Clip]) -> Vec<(String, usize)> {
    let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
    for clip in clips {
        for tag in &clip.tags {
            *counts.entry(tag.clone()).or_default() += 1;
        }
    }
    let mut list: Vec<(String, usize)> = counts.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    list
}

pub fn collect_target_apps(clips: &[Clip]) -> Vec<String> {
    let mut set = BTreeSet::new();
    for c in clips {
        if !c.target_app.trim().is_empty() && c.deleted_at.is_none() {
            set.insert(c.target_app.clone());
        }
    }
    set.into_iter().collect()
}

pub fn render_name(
    template: &str,
    created_utc: &DateTime<Utc>,
    app: &str,
    format: AudioFormat,
    label: &str,
    id: &str,
) -> String {
    let local = created_utc.with_timezone(&Local);
    let app_safe = if app.trim().is_empty() {
        "VoiceDrop"
    } else {
        app.trim()
    };
    let mut out = template
        .replace("{YYYYMMDD}", &local.format("%Y%m%d").to_string())
        .replace("{HHmm}", &local.format("%H%M").to_string())
        .replace("{app}", app_safe)
        .replace("{format}", format.extension())
        .replace("{label}", label)
        .replace("{id}", id);
    for bad in ['<', '>', ':', '"', '/', '\\', '|', '?', '*'] {
        out = out.replace(bad, "-");
    }
    let out = out.trim().trim_end_matches('.').to_string();
    let short: String = out.chars().take(80).collect();
    if short.is_empty() {
        let cleaned: String = label
            .chars()
            .map(|c| if "<>:\"/\\|?*".contains(c) { '-' } else { c })
            .collect();
        let cleaned = cleaned.trim().trim_end_matches('.').to_string();
        let short: String = cleaned.chars().take(80).collect();
        if short.is_empty() {
            "录音".to_string()
        } else {
            short
        }
    } else {
        short
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FormatStat {
    pub format: AudioFormat,
    pub count: usize,
    pub bytes: u64,
    pub share: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StorageReport {
    pub total_files: usize,
    pub total_bytes: u64,
    pub trash_bytes: u64,
    pub trash_count: usize,
    pub pending_bytes: u64,
    pub pending_count: usize,
    pub by_format: Vec<FormatStat>,
    pub folder: PathBuf,
    pub free_bytes: Option<u64>,
    pub suggestions: Vec<String>,
}

pub fn free_space_bytes(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free as *mut u64,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok != 0 { Some(free) } else { None }
}

pub fn storage_report(clips: &[Clip], folder: &Path) -> StorageReport {
    let free = free_space_bytes(folder);
    build_storage_report(clips, folder, free)
}

pub fn build_storage_report(
    clips: &[Clip],
    folder: &Path,
    free_bytes: Option<u64>,
) -> StorageReport {
    let mut total_files = 0usize;
    let mut total_bytes = 0u64;
    let mut trash_bytes = 0u64;
    let mut trash_count = 0usize;
    let mut pending_bytes = 0u64;
    let mut pending_count = 0usize;
    let mut counts = [0usize; 4];
    let mut bytes = [0u64; 4];
    for c in clips {
        if c.deleted_at.is_some() {
            trash_count += 1;
            trash_bytes += c.size;
            continue;
        }
        if c.pending {
            pending_count += 1;
            pending_bytes += c.size;
        }
        total_files += 1;
        total_bytes += c.size;
        for (i, f) in AudioFormat::ALL.iter().enumerate() {
            if *f == c.format {
                counts[i] += 1;
                bytes[i] += c.size;
            }
        }
    }
    let by_format: Vec<FormatStat> = AudioFormat::ALL
        .iter()
        .enumerate()
        .filter(|(i, _)| counts[*i] > 0)
        .map(|(i, &format)| FormatStat {
            format,
            count: counts[i],
            bytes: bytes[i],
            share: if total_bytes > 0 {
                bytes[i] as f32 / total_bytes as f32
            } else {
                0.0
            },
        })
        .collect();
    let mut suggestions = Vec::new();
    if trash_count > 0 {
        suggestions.push(format!(
            "回收站有 {trash_count} 条录音，可释放约 {} MB；可在「录音库 → 最近删除」中清空。",
            trash_bytes / (1024 * 1024)
        ));
    }
    if pending_count > 0 {
        suggestions.push(format!(
            "有 {pending_count} 条待处理原始 WAV（约 {} MB），可在列表中重试导出为压缩格式。",
            pending_bytes / (1024 * 1024)
        ));
    }
    if let Some(free) = free_bytes
        && free < 1024 * 1024 * 1024
    {
        suggestions.push(format!(
            "当前磁盘剩余空间不足 1 GB（约 {} MB），建议立即清理或迁移存储目录。",
            free / (1024 * 1024)
        ));
    }
    if suggestions.is_empty() {
        suggestions.push("存储状态健康，无需立即清理。".to_string());
    }
    StorageReport {
        total_files,
        total_bytes,
        trash_bytes,
        trash_count,
        pending_bytes,
        pending_count,
        by_format,
        folder: folder.to_path_buf(),
        free_bytes,
        suggestions,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConfigBundle {
    #[serde(rename = "Kind")]
    pub kind: String,
    #[serde(rename = "Version")]
    pub version: u32,
    #[serde(rename = "ExportedAt")]
    pub exported_at: DateTime<Utc>,
    #[serde(rename = "Settings")]
    pub settings: Settings,
}

pub fn export_bundle(settings: &Settings) -> Result<String> {
    settings.validate()?;
    let bundle = ConfigBundle {
        kind: BUNDLE_KIND.to_string(),
        version: BUNDLE_VERSION,
        exported_at: Utc::now(),
        settings: settings.clone(),
    };
    Ok(serde_json::to_string_pretty(&bundle)?)
}

pub fn parse_bundle(text: &str) -> Result<Settings> {
    let clean = text.trim_start_matches('\u{feff}').trim();
    let value: serde_json::Value = serde_json::from_str(clean)?;
    let kind = value.get("Kind").and_then(|v| v.as_str()).unwrap_or("");
    ensure!(
        kind == BUNDLE_KIND,
        "这不是 VoiceDrop 配置导出文件（缺少 Kind 标识）。"
    );
    let version = value.get("Version").and_then(|v| v.as_u64()).unwrap_or(0);
    ensure!(
        version >= 1 && version <= u64::from(BUNDLE_VERSION),
        "不支持的配置版本（Version={version}）。"
    );
    let bundle: ConfigBundle = serde_json::from_value(value)?;
    let mut settings = bundle.settings;
    settings.onboarded = true;
    settings.validate()?;
    Ok(settings)
}

pub fn summarize_changes(old: &Settings, new: &Settings) -> Vec<String> {
    let mut list = Vec::new();
    if old.hotkey != new.hotkey {
        list.push(format!(
            "主热键：{} → {}",
            old.hotkey.display_name(),
            new.hotkey.display_name()
        ));
    }
    if old.hotkeys != new.hotkeys {
        list.push("多场景快捷键方案已更新".to_string());
    }
    if old.format != new.format {
        list.push(format!(
            "默认音频格式：{} → {}",
            old.format.name(),
            new.format.name()
        ));
    }
    if old.codex_mode() != new.codex_mode() {
        list.push(format!(
            "默认投递模式已调整（{} → {}）",
            old.codex_mode().label(),
            new.codex_mode().label()
        ));
    }
    if old.audio != new.audio {
        list.push("音频采集、多音源比例与实时音质开关已更新".to_string());
    }
    if old.profiles != new.profiles {
        list.push(format!(
            "应用投递规则：{} 条 → {} 条（自定义规则）",
            old.profiles.len(),
            new.profiles.len()
        ));
    }
    if old.export_presets != new.export_presets {
        list.push(format!(
            "导出预设：{} 套 → {} 套",
            old.export_presets.len(),
            new.export_presets.len()
        ));
    }
    if old.theme != new.theme || old.accent != new.accent {
        list.push("主题外观与强调色已更新".to_string());
    }
    if old.sound != new.sound {
        list.push("提示音设置已更新".to_string());
    }
    if old.overlay != new.overlay {
        list.push("悬浮条外观与结束行为设置已更新".to_string());
    }
    if old.restricted != new.restricted || old.allowed_apps != new.allowed_apps {
        list.push("快捷键生效范围（指定应用列表）已更新".to_string());
    }
    if old.library_prefs != new.library_prefs {
        list.push("录音命名模板与回收站保留策略已更新".to_string());
    }
    if list.is_empty() {
        list.push("配置内容无差异（录音保存目录保持不变）。".to_string());
    } else {
        list.push("提示：导入不会改变当前录音保存目录，录音文件索引不受影响。".to_string());
    }
    list
}

pub fn apply_config_bundle(current: &Settings, incoming: Settings) -> Result<Settings> {
    let mut merged = incoming;
    merged.folder = current.folder.clone();
    merged.onboarded = true;
    merged.validate()?;
    if merged.export_presets.is_empty() {
        merged.export_presets = crate::config::builtin_presets();
    }
    Ok(merged)
}
