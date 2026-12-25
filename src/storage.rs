use std::{
    collections::HashSet,
    fs::{self, Metadata},
    io::{ErrorKind, Read, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf, Prefix},
};

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Local, TimeDelta, Utc};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::ERROR_SHARING_VIOLATION,
    Storage::FileSystem::{
        DELETE, FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ, FileDispositionInfo, SetFileInformationByHandle,
    },
};

use crate::{
    audio,
    config::{
        AppProfile, AudioSettings, ExportPreset, HotkeySettings, LibrarySettings, Marker,
        OverlaySettings, SoundSettings, ThemeMode, AccentColor, clean_tags,
    },
    input::Shortcut,
    model::{AudioFormat, CodexMode, TalkMode},
};

/// 便携模式标记：程序同级存在 `portable` 文件或目录（Windows 标记文件/目录名不区分大小写）。
pub fn portable_marker_present(exe_dir: &Path) -> bool {
    if exe_dir.join("portable").symlink_metadata().is_ok() {
        return true;
    }
    // 兼容用户手建 `PORTABLE` 目录（非 Windows 大小写敏感卷）。
    exe_dir.join("PORTABLE").symlink_metadata().is_ok()
}

pub fn data_dir_for(exe_path: &Path, local_app_data: &Path) -> PathBuf {
    if let Some(dir) = exe_path.parent()
        && portable_marker_present(dir)
    {
        return dir.join("VoiceDropData");
    }
    local_app_data.join("VoiceDrop")
}

pub fn is_portable() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(portable_marker_present))
        .unwrap_or(false)
}

pub fn data_dir() -> Result<PathBuf> {
    let root =
        PathBuf::from(std::env::var_os("LOCALAPPDATA").context("无法确定本地应用数据目录。")?);
    ensure!(root.is_absolute(), "本地应用数据目录无效。");
    let exe = std::env::current_exe().context("无法确定程序路径，请检查便携目录权限。")?;
    Ok(data_dir_for(&exe, &root))
}

fn load<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let bytes = fs::read(path).with_context(|| format!("无法读取 {}", path.display()))?;
    serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
        .with_context(|| format!("文件内容无效 {}", path.display()))
}

fn save(path: &Path, value: &impl Serialize) -> Result<()> {
    let dir = path.parent().context("文件没有上级目录。")?;
    fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(&serde_json::to_vec_pretty(value)?)?;
    temp.as_file().sync_all()?;
    temp.persist(path)
        .with_context(|| format!("无法保存 {}", path.display()))?;
    Ok(())
}

fn local_folder(path: &Path) -> bool {
    matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        && path.is_absolute()
        && path.to_str().is_some_and(|s| {
            !s[2..].contains(['<', '>', '"', '|', '?', '*', ':'])
                && !s.chars().any(char::is_control)
        })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Settings {
    pub hotkey: Shortcut,
    pub mode: TalkMode,
    pub device_id: Option<String>,
    pub format: AudioFormat,
    pub auto_send: bool,
    pub copy_only: bool,
    pub local_only: bool,
    pub restricted: bool,
    pub allowed_apps: Vec<String>,
    pub folder: PathBuf,
    pub keep_days: u32,
    pub audio: AudioSettings,
    pub profiles: Vec<AppProfile>,
    pub hotkeys: HotkeySettings,
    pub overlay: OverlaySettings,
    pub library_prefs: LibrarySettings,
    pub export_presets: Vec<ExportPreset>,
    pub theme: ThemeMode,
    pub accent: AccentColor,
    pub sound: SoundSettings,
    pub onboarded: bool,
}

fn default_onboarded() -> bool {
    false
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hotkey: Shortcut::default(),
            mode: TalkMode::Hold,
            device_id: None,
            format: AudioFormat::M4a,
            auto_send: false,
            copy_only: false,
            local_only: false,
            restricted: false,
            allowed_apps: vec!["Codex".to_string()],
            folder: data_dir().unwrap_or_default().join("Recordings"),
            keep_days: 7,
            audio: AudioSettings::default(),
            profiles: Vec::new(),
            hotkeys: HotkeySettings::default(),
            overlay: OverlaySettings::default(),
            library_prefs: LibrarySettings::default(),
            export_presets: crate::config::builtin_presets(),
            theme: ThemeMode::default(),
            accent: AccentColor::default(),
            sound: SoundSettings::default(),
            onboarded: default_onboarded(),
        }
    }
}

impl Settings {
    // 保留旧版 AutoSend 字段，冲突时优先尊重仅保存和仅复制。
    pub fn codex_mode(&self) -> CodexMode {
        if self.local_only {
            CodexMode::Local
        } else if self.copy_only {
            CodexMode::CopyOnly
        } else if self.auto_send {
            CodexMode::Send
        } else {
            CodexMode::Attach
        }
    }

    pub fn set_codex_mode(&mut self, mode: CodexMode) {
        self.local_only = mode == CodexMode::Local;
        self.copy_only = matches!(mode, CodexMode::Local | CodexMode::CopyOnly);
        self.auto_send = mode == CodexMode::Send;
    }

    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join("settings.json");
        let settings: Self = if path.try_exists()? {
            let raw = fs::read(&path)?;
            let has_onboarded = serde_json::from_slice::<serde_json::Value>(
                raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw),
            )
            .ok()
            .is_some_and(|v| v.get("Onboarded").is_some());
            let mut parsed: Self = serde_json::from_slice(
                raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw),
            )
            .with_context(|| format!("文件内容无效 {}", path.display()))?;
            // 旧版升级用户已熟悉流程，不弹首次引导；全新安装才进入引导。
            if !has_onboarded {
                parsed.onboarded = true;
            }
            parsed
        } else {
            Self {
                folder: root.join("Recordings"),
                ..Self::default()
            }
        };
        settings.validate()?;
        Ok(settings)
    }

    pub fn save(&self, root: &Path) -> Result<()> {
        self.validate()?;
        save(&root.join("settings.json"), self)
    }

    pub fn validate(&self) -> Result<()> {
        self.hotkey.validate()?;
        ensure!(
            matches!(self.keep_days, 0 | 1 | 3 | 7 | 14 | 30 | 90),
            "请选择保留时间。"
        );
        ensure!(local_folder(&self.folder), "请选择本机的录音文件夹。");
        ensure!(
            !self.restricted || !self.allowed_apps.is_empty(),
            "请至少填写一个应用。"
        );
        for app in &self.allowed_apps {
            ensure!(
                app.eq_ignore_ascii_case("Codex")
                    || (app.len() > 4
                        && app.to_ascii_lowercase().ends_with(".exe")
                        && !app.contains(['<', '>', '"', ':', '/', '\\', '|', '?', '*'])
                        && !app.chars().any(char::is_control)),
                "请用应用程序名，例如 Codex、notepad.exe。"
            );
        }
        ensure!(
            self.device_id
                .as_deref()
                .is_none_or(|id| !id.contains('\0')),
            "麦克风设备标识无效。"
        );
        self.audio.validate()?;
        self.overlay.validate()?;
        self.library_prefs.validate()?;
        self.sound.validate()?;
        self.hotkeys.validate(&self.hotkey)?;
        let mut profile_ids = HashSet::new();
        for profile in &self.profiles {
            profile.validate()?;
            ensure!(
                profile_ids.insert(profile.id.clone()),
                "投递规则标识重复：{}",
                profile.id
            );
        }
        let mut preset_ids = HashSet::new();
        for preset in &self.export_presets {
            preset.validate()?;
            ensure!(
                preset_ids.insert(preset.id.clone()),
                "导出预设标识重复：{}",
                preset.id
            );
        }
        Ok(())
    }

    pub fn parse_apps(text: &str) -> Vec<String> {
        let mut seen = HashSet::new();
        text.split([',', '，', '、', ';', '；', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty() && seen.insert(s.to_lowercase()))
            .map(|s| {
                if s.eq_ignore_ascii_case("Codex") {
                    "Codex"
                } else {
                    s
                }
                .to_owned()
            })
            .collect()
    }

    pub fn allows(&self, hwnd: isize) -> bool {
        if !self.restricted {
            return true;
        }
        let target = crate::delivery::Target::read(hwnd);
        self.allowed_apps.iter().any(|app| {
            if app.eq_ignore_ascii_case("Codex") {
                target.is_codex
            } else {
                app.eq_ignore_ascii_case(&target.executable)
            }
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Clip {
    pub id: String,
    pub directory: PathBuf,
    pub format: AudioFormat,
    pub created_utc: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default = "pending")]
    pub pending: bool,
    #[serde(default)]
    pub(crate) size: u64,
    #[serde(default)]
    pub(crate) modified_ticks: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) source_stamp: Option<SourceStamp>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target_app: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<Marker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit_doc: Option<audio::render::EditDoc>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct SourceStamp {
    pub(crate) size: u64,
    pub(crate) modified_ticks: u64,
}

impl SourceStamp {
    fn from_info(info: &Metadata) -> Option<Self> {
        (regular(info) && info.len() > 44).then(|| Self {
            size: info.len(),
            modified_ticks: ticks(info),
        })
    }
}

fn pending() -> bool {
    true
}

fn normalized_title(text: &str) -> Result<&str> {
    ensure!(
        !text.chars().any(char::is_control),
        "录音标题不能包含换行或控制字符。"
    );
    let title = text.trim();
    ensure!(title.chars().count() <= 80, "录音标题最多 80 个字符。");
    Ok(title)
}

fn valid_id(id: &str) -> bool {
    let Some(s) = id.strip_prefix("VoiceDrop-") else {
        return false;
    };
    let mut parts = s.split('-');
    parts
        .next()
        .is_some_and(|v| v.len() == 8 && v.bytes().all(|b| b.is_ascii_digit()))
        && parts
            .next()
            .is_some_and(|v| v.len() == 6 && v.bytes().all(|b| b.is_ascii_digit()))
        && parts.next().is_some_and(|v| {
            v.len() == 10
                && v.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
        && parts.next().is_none()
}

fn ticks(info: &Metadata) -> u64 {
    // Windows FILETIME 从 1601 年起算，旧版 DateTime.Ticks 从公元 1 年起算，单位均为 100 ns。
    info.last_write_time() + 504_911_232_000_000_000
}

impl Clip {
    pub fn new(settings: &Settings) -> Self {
        let now = Utc::now();
        let suffix = Uuid::new_v4().simple().to_string();
        Self {
            id: format!(
                "VoiceDrop-{}-{}",
                now.with_timezone(&Local).format("%Y%m%d-%H%M%S"),
                &suffix[..10]
            ),
            directory: settings.folder.clone(),
            format: settings.format,
            created_utc: now,
            title: String::new(),
            favorite: false,
            pending: true,
            size: 0,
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

    pub fn file(&self) -> PathBuf {
        self.directory
            .join(format!("{}.{}", self.id, self.format.extension()))
    }

    pub fn label(&self) -> String {
        self.created_utc
            .with_timezone(&Local)
            .format("%m-%d  %H:%M:%S")
            .to_string()
    }

    fn valid(&self) -> bool {
        valid_id(&self.id) && local_folder(&self.directory)
    }

    fn matches(&self, info: &Metadata) -> bool {
        self.size != 0
            && regular(info)
            && self.size == info.len()
            && self.modified_ticks == ticks(info)
    }
}

#[derive(Clone)]
pub struct Library {
    root: PathBuf,
    items: Vec<Clip>,
}

// 试听和另存期间只允许其他读者打开同一个文件，避免核对后被替换。
pub struct RecordingFile {
    pub path: PathBuf,
    pub original: bool,
    pub bytes: u64,
    file: fs::File,
}

impl Library {
    pub fn load(root: &Path) -> Result<Self> {
        let staging = root.join("Pending");
        fs::create_dir_all(&staging)?;
        let ledger = root.join("recordings.json");
        let entries: Vec<Clip> = if ledger.try_exists()? {
            load(&ledger)?
        } else {
            Vec::new()
        };
        let mut library = Self {
            root: root.into(),
            items: Vec::new(),
        };
        let mut ids = HashSet::new();
        for mut entry in entries {
            ensure!(
                entry.valid() && ids.insert(entry.id.clone()),
                "录音列表包含无效或重复的条目，已停止自动清理。"
            );
            entry.title = normalized_title(&entry.title)?.to_owned();
            // 目录离线或无权访问时保留索引，不能把一次读取失败当成文件已删除。
            let file_missing = missing(&entry.file());
            if entry.size == 0 || file_missing {
                let source = library.source(&entry);
                match fs::symlink_metadata(&source) {
                    Ok(info) if entry.pending && entry.source_stamp.is_none() => {
                        // 旧版索引只登记成品的大小和时间，首次找到原件时补齐。
                        entry.source_stamp = SourceStamp::from_info(&info);
                    }
                    Err(e)
                        if e.kind() == ErrorKind::NotFound
                            && file_missing
                            && fs::read_dir(&entry.directory).is_ok() =>
                    {
                        continue;
                    }
                    _ => {}
                }
            }
            library.items.push(entry);
        }
        // 上次进程可能在写完 WAV、登记到录音列表之前退出。
        for item in fs::read_dir(staging)? {
            let entry = item?;
            let path = entry.path();
            let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if !valid_id(id)
                || ids.contains(id)
                || path
                    .extension()
                    .is_none_or(|s| !s.eq_ignore_ascii_case("wav"))
            {
                continue;
            }
            let info = entry.metadata()?;
            let Some(stamp) = SourceStamp::from_info(&info) else {
                continue;
            };
            library.items.push(Clip {
                id: id.into(),
                directory: root.join("Recordings"),
                format: AudioFormat::Wav,
                created_utc: info.created()?.into(),
                title: String::new(),
                favorite: false,
                pending: true,
                size: 0,
                modified_ticks: 0,
                source_stamp: Some(stamp),
                tags: Vec::new(),
                note: String::new(),
                target_app: String::new(),
                deleted_at: None,
                markers: Vec::new(),
                edit_doc: None,
            });
        }
        library
            .items
            .sort_by_key(|c| std::cmp::Reverse(c.created_utc));
        Ok(library)
    }

    pub fn items(&self) -> &[Clip] {
        &self.items
    }

    pub fn latest(&self) -> Option<&Clip> {
        self.items
            .iter()
            .find(|clip| clip.deleted_at.is_none() && self.available_path(clip).is_some())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 供只读查询使用的轻量快照（克隆索引条目，不共享写入句柄）。
    pub fn snapshot(&self) -> Self {
        Self {
            root: self.root.clone(),
            items: self.items.clone(),
        }
    }

    /// 为外部导入或新片段生成不冲突的 `Pending` 原始 WAV 路径与对应的 `Clip` 草稿。
    pub fn create_staged_clip(&self, settings: &Settings, format: AudioFormat) -> (Clip, PathBuf) {
        let mut clip = Clip::new(settings);
        clip.format = format;
        let source = self.source(&clip);
        (clip, source)
    }

    pub fn source(&self, clip: &Clip) -> PathBuf {
        self.root.join("Pending").join(format!("{}.wav", clip.id))
    }

    pub fn available_path(&self, clip: &Clip) -> Option<PathBuf> {
        self.preview_path(clip).ok()
    }

    pub fn preview_path(&self, clip: &Clip) -> Result<PathBuf> {
        Ok(self.open_recording(clip)?.path)
    }

    pub fn open_recording(&self, clip: &Clip) -> Result<RecordingFile> {
        ensure!(clip.valid(), "无效录音路径。");
        let output = clip.file();
        let original =
            clip.size == 0 || (clip.pending && clip.source_stamp.is_some() && missing(&output));
        let path = if original { self.source(clip) } else { output };
        let file =
            open_readonly(&path).with_context(|| format!("无法读取录音。\n{}", path.display()))?;
        let info = file.metadata()?;
        if original {
            self.check_stamp(clip, &info)?;
        } else {
            ensure!(clip.matches(&info), "原文件已变更，请在文件夹中检查。");
        }
        Ok(RecordingFile {
            path,
            original,
            bytes: info.len(),
            file,
        })
    }

    fn destination_folder<'a>(
        &self,
        clip: &Clip,
        destination: &'a Path,
        format: AudioFormat,
    ) -> Result<&'a Path> {
        ensure!(local_folder(destination), "请选择本机的保存位置。");
        ensure!(
            destination
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case(format.extension())),
            "请使用 .{} 扩展名。",
            format.extension()
        );
        let folder = destination.parent().context("没有选择保存文件夹。")?;
        let target = fs::canonicalize(folder)?;
        let staging = fs::canonicalize(self.root.join("Pending"))?;
        ensure!(
            !target
                .ancestors()
                .any(|dir| dir.as_os_str().eq_ignore_ascii_case(staging.as_os_str())),
            "请将副本保存在临时目录以外。"
        );
        // 导出时允许改名和转换格式，但不能占用另一条待重试录音的成品路径。
        if let Some(stem) = destination.file_stem()
            && let Some(reserved) = std::iter::once(clip).chain(&self.items).find(|item| {
                item.pending && item.format == format && stem.eq_ignore_ascii_case(item.id.as_str())
            })
            && let Ok(output) = fs::canonicalize(&reserved.directory)
        {
            ensure!(
                !target.as_os_str().eq_ignore_ascii_case(output.as_os_str()),
                "此文件名留给重试使用，请为副本换一个名字。"
            );
        }
        ensure!(
            !destination.try_exists()?,
            "同名文件已存在，请换一个文件名。"
        );
        Ok(folder)
    }

    pub fn save_copy(&self, clip: &Clip, destination: &Path) -> Result<()> {
        self.copy_checked(clip, destination, || false)
    }

    fn copy_checked(
        &self,
        clip: &Clip,
        destination: &Path,
        cancelled: impl Fn() -> bool,
    ) -> Result<()> {
        let mut recording = self.open_recording(clip)?;
        let format = if recording.original {
            AudioFormat::Wav
        } else {
            clip.format
        };
        let folder = self.destination_folder(clip, destination, format)?;
        if recording.original {
            audio::encode_pending(&recording.path, destination, AudioFormat::Wav)?;
        } else {
            let mut temp = tempfile::NamedTempFile::new_in(folder)?;
            let mut remaining = recording.bytes;
            while remaining > 0 {
                ensure!(!cancelled(), audio::ExportCancelled);
                let size = remaining.min(1024 * 1024);
                ensure!(
                    std::io::copy(&mut Read::by_ref(&mut recording.file).take(size), &mut temp)?
                        == size,
                    "录音复制不完整。"
                );
                remaining -= size;
            }
            temp.as_file().sync_all()?;
            ensure!(!cancelled(), audio::ExportCancelled);
            temp.persist_noclobber(destination)?;
        }
        Ok(())
    }

    pub fn export_range(
        &self,
        clip: &Clip,
        destination: &Path,
        format: AudioFormat,
        range: impl Into<audio::Excerpt>,
        cancelled: impl Fn() -> bool,
    ) -> Result<()> {
        let range = range.into();
        if range.unchanged() && clip.size > 0 && clip.format == format && !missing(&clip.file()) {
            return self.copy_checked(clip, destination, cancelled);
        }
        let recording = self.open_recording(clip)?;
        self.destination_folder(clip, destination, format)?;
        audio::export_range(
            &recording.path,
            recording.original,
            destination,
            format,
            range,
            cancelled,
        )
    }

    pub fn create_fragment(
        &mut self,
        original: &Clip,
        settings: &Settings,
        format: AudioFormat,
        range: audio::Excerpt,
        cancelled: impl Fn() -> bool,
    ) -> Result<Clip> {
        let mut fragment = Clip::new(settings);
        fragment.format = format;
        fragment.title = if original.title.is_empty() {
            format!("{} · 片段", original.label())
        } else {
            format!(
                "{} · 片段",
                original.title.chars().take(75).collect::<String>()
            )
        };
        fs::create_dir_all(&fragment.directory)?;
        let path = fragment.file();
        self.export_range(original, &path, format, range, cancelled)?;
        let info = fs::symlink_metadata(&path)?;
        ensure!(regular(&info) && info.len() > 0, "没有找到导出的片段。");
        fragment.size = info.len();
        fragment.modified_ticks = ticks(&info);
        self.track(fragment.clone())
            .with_context(|| format!("片段已保存在 {}，但未能写入录音库。", path.display()))?;
        Ok(fragment)
    }

    fn check_source(&self, clip: &Clip) -> Result<SourceStamp> {
        let source = self.source(clip);
        let info = open_readonly(&source)
            .and_then(|file| file.metadata())
            .with_context(|| format!("无法读取原始录音。\n{}", source.display()))?;
        self.check_stamp(clip, &info)
    }

    fn check_stamp(&self, clip: &Clip, info: &Metadata) -> Result<SourceStamp> {
        let actual = SourceStamp::from_info(info).context("原始录音不是有效的普通文件。")?;
        // 首次登记允许读取新录音，后续操作必须匹配登记时的原件。
        let stamp = if let Some(stamp) = clip.source_stamp {
            stamp
        } else if let Some(item) = self.items.iter().find(|item| item.id == clip.id) {
            item.source_stamp.context("未找到原始录音的登记信息。")?
        } else {
            return Ok(actual);
        };
        ensure!(stamp == actual, "原始录音已变更，请在文件夹中检查。");
        Ok(actual)
    }

    fn save(&self) -> Result<()> {
        save(&self.root.join("recordings.json"), &self.items)
    }

    pub fn track(&mut self, mut clip: Clip) -> Result<()> {
        ensure!(clip.valid(), "无效录音路径。");
        if clip.size == 0 {
            clip.source_stamp = Some(self.check_source(&clip)?);
        }
        if let Some(item) = self.items.iter_mut().find(|item| item.id == clip.id) {
            // 编码或重试持有的快照可能早于用户在界面上做的元数据修改。
            clip.title = std::mem::take(&mut item.title);
            clip.favorite = item.favorite;
            clip.tags = std::mem::take(&mut item.tags);
            clip.note = std::mem::take(&mut item.note);
            clip.target_app = std::mem::take(&mut item.target_app);
            clip.deleted_at = item.deleted_at;
            clip.markers = std::mem::take(&mut item.markers);
            clip.edit_doc = item.edit_doc.clone();
            *item = clip;
        } else {
            clip.title = normalized_title(&clip.title)?.to_owned();
            self.items.push(clip);
        }
        self.items
            .sort_by_key(|item| std::cmp::Reverse(item.created_utc));
        self.save()
    }

    pub fn prepare(&mut self, clip: Clip) -> Result<Clip> {
        self.prepare_recorded(clip, None)
    }

    pub fn prepare_recorded(&mut self, clip: Clip, opus: Option<audio::LiveOpus>) -> Result<Clip> {
        self.prepare_with(clip, opus, None)
    }

    pub fn prepare_with(
        &mut self,
        clip: Clip,
        opus: Option<audio::LiveOpus>,
        doc: Option<audio::render::EditDoc>,
    ) -> Result<Clip> {
        self.prepare_encoded(clip, opus, doc, 0)
    }

    pub fn prepare_encoded(
        &mut self,
        clip: Clip,
        opus: Option<audio::LiveOpus>,
        doc: Option<audio::render::EditDoc>,
        bitrate_kbps: u32,
    ) -> Result<Clip> {
        let mut clip = self
            .items
            .iter()
            .find(|item| item.id == clip.id)
            .cloned()
            .unwrap_or(clip);
        ensure!(clip.valid(), "无效录音路径。");
        ensure!(
            opus.is_none() || (clip.format == AudioFormat::Ogg && clip.size == 0),
            "后台编码结果与录音条目不匹配。"
        );
        let source = self.source(&clip);
        let file = clip.file();
        if file.try_exists()? {
            if clip.format == AudioFormat::Wav
                && source.try_exists()?
                && fs::canonicalize(&source)?
                    .as_os_str()
                    .eq_ignore_ascii_case(fs::canonicalize(&file)?.as_os_str())
            {
                bail!("请选择与临时目录不同的录音文件夹。");
            }
            if clip.size == 0 {
                self.check_source(&clip)
                    .context("无法核实同名文件，已停止复制。")?;
                bail!(
                    "原始录音已保留。请移走下列同名文件，再到「录音库」重试复制。\n{}",
                    file.display()
                );
            }
            ensure!(
                clip.matches(&open_readonly(&file)?.metadata()?),
                "原文件已变更，请在文件夹中检查。"
            );
            if clip.source_stamp.is_none() || !source.try_exists()? {
                return Ok(clip);
            }
        } else {
            ensure!(
                clip.size == 0 || (clip.pending && clip.source_stamp.is_some()),
                "找不到已保存的录音。"
            );
            clip.source_stamp = Some(self.check_source(&clip)?);
            fs::create_dir_all(&clip.directory)?;
            if let Some(doc) = doc {
                audio::render::export_doc(&source, true, &file, clip.format, &doc, None, || false)
                    .context("渲染预设导出失败，原始录音已保留，可从录音库重试。")?;
            } else if let Some(opus) = opus {
                opus.finish(&source, &file)
                    .context("Opus 编码失败，原始录音已保留，可从录音库重试。")?;
            } else if bitrate_kbps > 0 && clip.format != AudioFormat::Wav {
                audio::encode_with_bitrate(&source, &file, clip.format, bitrate_kbps)?;
            } else {
                audio::encode_pending(&source, &file, clip.format)?;
            }
            let info = fs::symlink_metadata(&file)?;
            ensure!(
                regular(&info) && info.len() != 0,
                "编码后未找到有效的录音文件。"
            );
            clip.size = info.len();
            clip.modified_ticks = ticks(&info);
        }
        // 只删除本次编码使用的原件，保留编码期间被替换的同名文件。
        let stamp = self.check_source(&clip)?;
        self.track(clip.clone())?;
        ensure!(
            remove_checked(&source, |info| SourceStamp::from_info(info) == Some(stamp))
                .context("成品已保存，但无法移除原始录音。请关闭占用文件的程序后重试。")?,
            "成品已保存，原始录音已变更，请在文件夹中检查。"
        );
        Ok(clip)
    }

    pub fn complete(&mut self, clip: &Clip) -> Result<()> {
        self.update(&clip.id, |item| {
            item.pending = false;
            item.source_stamp = None;
        })
    }

    pub fn set_title(&mut self, id: &str, title: &str) -> Result<()> {
        let title = normalized_title(title)?;
        self.update(id, |item| title.clone_into(&mut item.title))
    }

    pub fn set_favorite(&mut self, id: &str, value: bool) -> Result<()> {
        self.update(id, |item| item.favorite = value)
    }

    pub fn set_tags(&mut self, id: &str, tags: Vec<String>) -> Result<()> {
        let tags = clean_tags(tags.into_iter())?;
        self.update(id, |item| item.tags = tags)
    }

    pub fn add_tags_many(&mut self, ids: &[String], tags: &[String]) -> Result<usize> {
        clean_tags(tags.iter().cloned())?;
        self.update_many(ids, |item| {
            let mut merged = item.tags.clone();
            merged.extend(tags.iter().cloned());
            if let Ok(cleaned) = clean_tags(merged.into_iter()) {
                item.tags = cleaned;
            }
        })
    }

    pub fn set_favorite_many(&mut self, ids: &[String], value: bool) -> Result<usize> {
        self.update_many(ids, |item| item.favorite = value)
    }

    pub fn set_note(&mut self, id: &str, note: &str) -> Result<()> {
        ensure!(
            !note.chars().any(char::is_control) && note.chars().count() <= 500,
            "备注不能超过 500 字，且不能包含换行或控制字符。"
        );
        let note = note.trim().to_string();
        self.update(id, |item| item.note = note)
    }

    pub fn set_target_app(&mut self, id: &str, app: &str) -> Result<()> {
        ensure!(
            !app.chars().any(char::is_control) && app.chars().count() <= 80,
            "目标应用名称过长或包含非法字符。"
        );
        let app = app.trim().to_string();
        self.update(id, |item| item.target_app = app)
    }

    pub fn set_markers(&mut self, id: &str, mut markers: Vec<Marker>) -> Result<()> {
        ensure!(markers.len() <= 500, "标记数量不能超过 500 个。");
        for marker in &markers {
            marker.validate()?;
        }
        markers.sort_by(|a, b| a.position.total_cmp(&b.position));
        self.update(id, |item| item.markers = markers)
    }

    pub fn set_edit_doc(
        &mut self,
        id: &str,
        doc: Option<audio::render::EditDoc>,
    ) -> Result<()> {
        self.update(id, |item| item.edit_doc = doc)
    }

    pub fn trash(&mut self, id: &str) -> Result<()> {
        let now = Utc::now();
        self.update(id, |item| {
            if item.deleted_at.is_none() {
                item.deleted_at = Some(now);
            }
        })
    }

    pub fn trash_many(&mut self, ids: &[String]) -> Result<usize> {
        let now = Utc::now();
        self.update_many(ids, |item| {
            if item.deleted_at.is_none() {
                item.deleted_at = Some(now);
            }
        })
    }

    pub fn restore(&mut self, id: &str) -> Result<()> {
        self.update(id, |item| item.deleted_at = None)
    }

    pub fn restore_many(&mut self, ids: &[String]) -> Result<usize> {
        self.update_many(ids, |item| item.deleted_at = None)
    }

    /// 彻底删除回收站中指定条目（调用方须已确认用户手动操作，非自动清理路径）。
    pub fn purge_ids(&mut self, ids: &[String]) -> Result<(usize, Vec<String>)> {
        let mut removed = Vec::new();
        let mut failed = Vec::new();
        for id in ids {
            let Some(clip) = self.items.iter().find(|c| c.id == *id) else {
                continue;
            };
            if clip.deleted_at.is_none() {
                continue;
            }
            let clip = clip.clone();
            let mut ok = true;
            let output = clip.file();
            match remove_checked(&output, |info| regular(info)) {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    ok = false;
                    failed.push(format!("{}  {e}", output.display()));
                }
            }
            if !clip.pending {
                let source = self.source(&clip);
                if let Err(e) = remove_checked(&source, |info| regular(info))
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    failed.push(format!("{}  {e}", source.display()));
                }
            } else {
                let source = self.source(&clip);
                let _ = remove_checked(&source, |info| regular(info));
            }
            if ok {
                removed.push(clip.id);
            }
        }
        if !removed.is_empty() {
            let backup = self.items.clone();
            self.items.retain(|c| !removed.contains(&c.id));
            if let Err(e) = self.save() {
                self.items = backup;
                return Err(e);
            }
        }
        Ok((removed.len(), failed))
    }

    /// 回收站到期自动清理。keep_days == 0 表示不自动清理（手动清空仍可用）。
    pub fn cleanup_trash(&mut self, keep_days: u32, now: DateTime<Utc>) -> Result<usize> {
        if keep_days == 0 {
            return Ok(0);
        }
        let cutoff = now - TimeDelta::days(i64::from(keep_days));
        let ids: Vec<String> = self
            .items
            .iter()
            .filter(|c| c.deleted_at.is_some_and(|at| at < cutoff))
            .map(|c| c.id.clone())
            .collect();
        let (count, _) = self.purge_ids(&ids)?;
        Ok(count)
    }

    /// 安全迁移已完成编码的成品文件到新目录（Pending 中的原始 WAV 留在受保护暂存区不动）：
    /// 先复制并逐字节校验大小，再原子写索引，最后才删旧副本。
    /// 复制/写索引失败或取消时索引不变并清理已复制的目标；索引写成功后若旧文件被占用则保留旧副本并计数返回。
    pub fn migrate_storage(
        &mut self,
        new_folder: &Path,
        progress: impl Fn(usize, usize),
        cancelled: impl Fn() -> bool,
    ) -> Result<(usize, usize)> {
        ensure!(local_folder(new_folder), "录音存储目录无效。");
        fs::create_dir_all(new_folder)
            .with_context(|| format!("无法创建新存储目录 {}", new_folder.display()))?;
        let new_canon = new_folder.canonicalize()?;
        let staging = self.root.join("Pending").canonicalize()?;
        ensure!(
            new_canon != staging && !new_canon.starts_with(&staging),
            "新存储目录不能放在临时待处理目录内。"
        );
        let mut old_canons: Vec<PathBuf> = Vec::new();
        for clip in &self.items {
            if let Ok(canon) = clip.directory.canonicalize()
                && !old_canons.contains(&canon)
            {
                ensure!(
                    !canon.starts_with(&new_canon) && !new_canon.starts_with(&canon),
                    "新存储目录不能与现有录音目录互相嵌套（{}）。",
                    canon.display()
                );
                old_canons.push(canon);
            }
        }

        let indices: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.pending && c.size > 0)
            .map(|(i, _)| i)
            .collect();
        let total = indices.len();
        let mut copied: Vec<(usize, PathBuf, PathBuf)> = Vec::new();
        let cleanup_copies = |copied: &[(usize, PathBuf, PathBuf)]| {
            for (_, target, _) in copied {
                let _ = fs::remove_file(target);
            }
        };
        for (done, &index) in indices.iter().enumerate() {
            if cancelled() {
                cleanup_copies(&copied);
                return Err(anyhow::anyhow!("存储迁移已取消，原目录与索引未改动。"));
            }
            progress(done, total);
            let clip = &self.items[index];
            let from = clip.file();
            let to = new_canon.join(from.file_name().context("无法确定录音文件名。")?);
            if from == to {
                continue;
            }
            if to.try_exists()? {
                cleanup_copies(&copied);
                return Err(anyhow::anyhow!(
                    "新目录已存在同名文件 {}，为避免覆盖已停止迁移，索引未改动。",
                    file_name_display(&to)
                ));
            }
            let copy_result = copy_file_sync(&from, &to, &cancelled);
            if let Err(e) = copy_result {
                cleanup_copies(&copied);
                let _ = fs::remove_file(&to);
                return Err(e);
            }
            let src_info = fs::metadata(&from)?;
            let target_info = fs::metadata(&to)?;
            if !regular(&target_info) || target_info.len() != src_info.len() {
                cleanup_copies(&copied);
                let _ = fs::remove_file(&to);
                return Err(anyhow::anyhow!(
                    "复制校验失败：{}，已中止迁移并保留原文件。",
                    file_name_display(&to)
                ));
            }
            copied.push((index, to, from));
        }
        progress(total, total);

        let backup = self.items.clone();
        for (index, to, _) in &copied {
            if let Some(dir) = to.parent() {
                self.items[*index].directory = dir.to_path_buf();
            }
        }
        if let Err(e) = self.save() {
            self.items = backup;
            cleanup_copies(&copied);
            return Err(e).context("迁移索引保存失败，已还原原索引并清理副本。");
        }

        let mut leftover = 0usize;
        for (_, _, from) in &copied {
            let removed = remove_checked(from, regular).unwrap_or(false);
            if !removed {
                leftover += 1;
            }
        }
        Ok((copied.len(), leftover))
    }

    fn update_many(
        &mut self,
        ids: &[String],
        change: impl Fn(&mut Clip),
    ) -> Result<usize> {
        let backup = self.items.clone();
        let mut count = 0;
        for item in &mut self.items {
            if ids.contains(&item.id) {
                change(item);
                count += 1;
            }
        }
        if count > 0
            && let Err(e) = self.save()
        {
            self.items = backup;
            return Err(e);
        }
        Ok(count)
    }

    fn update(&mut self, id: &str, change: impl FnOnce(&mut Clip)) -> Result<()> {
        let index = self
            .items
            .iter()
            .position(|c| c.id == id)
            .context("找不到录音条目。")?;
        let old = self.items[index].clone();
        change(&mut self.items[index]);
        if let Err(error) = self.save() {
            self.items[index] = old;
            return Err(error);
        }
        Ok(())
    }

    pub fn cleanup(
        &mut self,
        keep_days: u32,
        now: DateTime<Utc>,
        contains: impl Fn(&Path) -> Result<bool>,
    ) -> Result<()> {
        if keep_days == 0 {
            return Ok(());
        }
        let cutoff = now - TimeDelta::days(i64::from(keep_days));
        let mut removed = HashSet::new();
        let mut errors = Vec::new();
        for clip in &self.items {
            if clip.favorite
                || clip.deleted_at.is_some()
                || clip.pending
                || clip.created_utc >= cutoff
                || clip.size == 0
                || !clip.valid()
            {
                continue;
            }
            let file = clip.file();
            let clean = || -> Result<bool> {
                let info = match fs::symlink_metadata(&file) {
                    Ok(info) => info,
                    Err(e) if e.kind() == ErrorKind::NotFound => {
                        return Ok(
                            fs::read_dir(&clip.directory).is_ok() && missing(&self.source(clip))
                        );
                    }
                    Err(e) => return Err(e.into()),
                };
                if !clip.matches(&info) || contains(&file)? {
                    return Ok(false);
                }
                match remove_checked(&file, |info| clip.matches(info)) {
                    // 试听、另存或其他应用仍在读取文件时推迟到下一轮。
                    Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => Ok(false),
                    result => Ok(result?),
                }
            };
            match clean() {
                Ok(true) => {
                    removed.insert(clip.id.clone());
                }
                Ok(false) => {}
                Err(e) => errors.push(format!("{}  {e:#}", file.display())),
            }
        }
        if !removed.is_empty() {
            self.items.retain(|c| !removed.contains(&c.id));
            self.save()?;
        }
        ensure!(errors.is_empty(), "部分录音未清理。\n{}", errors.join("\n"));
        Ok(())
    }
}

fn missing(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(e) if e.kind() == ErrorKind::NotFound)
}

fn open_readonly(path: &Path) -> std::io::Result<fs::File> {
    // 打开文件本身检查可读性，不跟随同名的符号链接。
    fs::File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

// 查询剪贴板、写索引等操作可能耗时。用同一个句柄复核并删除，避免误删其间被替换的文件。
fn remove_checked(path: &Path, matches: impl FnOnce(&Metadata) -> bool) -> std::io::Result<bool> {
    let file = fs::File::options()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if !matches(&file.metadata()?) {
        return Ok(false);
    }
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            std::ptr::from_ref(&disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(true)
}

fn file_name_display(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn copy_file_sync(from: &Path, to: &Path, cancelled: &dyn Fn() -> bool) -> Result<()> {
    let mut input = open_readonly(from)?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(FILE_SHARE_READ)
        .open(to)
        .with_context(|| format!("无法在新目录创建文件 {}", to.display()))?;
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        if cancelled() {
            drop(output);
            let _ = fs::remove_file(to);
            return Err(anyhow::anyhow!("存储迁移已取消。"));
        }
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        output.write_all(&buffer[..read])?;
    }
    output.sync_all()?;
    Ok(())
}

fn regular(info: &Metadata) -> bool {
    const REPARSE_POINT: u32 = 0x400;
    info.is_file() && info.file_attributes() & REPARSE_POINT == 0
}

pub fn remove_if_present(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests;
