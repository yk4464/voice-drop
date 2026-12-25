//! 后台单消费者 FIFO 任务队列：独占持有可写的 `Library`，串行处理编码、投递、导出、
//! 批量任务、导入、元数据持久化、回收站与存储迁移，避免多线程同时改写 `recordings.json`。
//! 主线程只保留 `Library::snapshot()` 只读快照，通过事件接收最新快照与执行结果。

use std::{
    collections::VecDeque,
    fs,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use chrono::Utc;
use voice_drop::{
    audio::{self, LiveOpus},
    config::{ExportPreset, Marker},
    delivery::{
        self, Session,
        profiles::{self, DeliveryPlan},
    },
    library2,
    model::{AudioFormat, CodexMode},
    overlay::Phase,
    settings::Selection,
    storage::{Clip, Library, Settings, remove_if_present},
};

use crate::{
    Event, Queue,
    recording::{DeliverySpec, Feedback, apply_naming, deliver_with_spec, delivery_feedback},
};

#[derive(Clone)]
pub struct SegmentSpec {
    pub job_id: u64,
    pub guard_token: u64,
    pub last: bool,
    pub clip: Clip,
    pub duration: Duration,
    pub peak: f32,
    pub deliver: bool,
    pub open_studio: bool,
    pub popover: bool,
    pub plan: DeliveryPlan,
    pub preset: Option<ExportPreset>,
    pub session: Option<Session>,
    pub interrupted: Arc<AtomicBool>,
    pub expected_clipboard: u32,
}

pub struct SegmentJob {
    pub spec: SegmentSpec,
    pub opus: Option<LiveOpus>,
}

#[derive(Clone, Debug)]
pub enum MetaOp {
    Favorite(String, bool),
    Rename(String, String),
    Tags(String, Vec<String>),
    BatchTags(Vec<String>, Vec<String>),
    Note(String, String),
    Markers(String, Vec<Marker>),
    EditDoc(String, Option<audio::render::EditDoc>),
    BatchFavorite(Vec<String>, bool),
    Trash(String),
    BatchTrash(Vec<String>),
    Restore(Vec<String>),
    Purge(Vec<String>),
    EmptyTrash,
    CleanupTrash(u32),
    Complete(String),
}

pub enum Task {
    Segment(Box<SegmentJob>),
    CopyOrDeliver {
        id: String,
        deliver: bool,
        mode: CodexMode,
        session: Option<Session>,
        guard_token: u64,
        interrupted: Arc<AtomicBool>,
        expected_clipboard: u32,
    },
    Export {
        selection: Selection,
        destination: Option<PathBuf>,
        preset: Option<ExportPreset>,
        deliver: bool,
        mode: CodexMode,
        session: Option<Session>,
        guard_token: u64,
        interrupted: Arc<AtomicBool>,
        expected_clipboard: u32,
    },
    SaveCopy {
        id: String,
        destination: PathBuf,
    },
    SaveEditAsNew {
        id: String,
        doc: audio::render::EditDoc,
        format: AudioFormat,
    },
    BatchExport {
        ids: Vec<String>,
        format: AudioFormat,
        preset_id: Option<String>,
        folder: PathBuf,
    },
    BatchMerge {
        ids: Vec<String>,
        format: AudioFormat,
    },
    SplitByMarkers {
        id: String,
        ranges: Vec<Range<f32>>,
        format: AudioFormat,
    },
    ImportAudio {
        files: Vec<PathBuf>,
        format: AudioFormat,
    },
    Meta(MetaOp),
    Cleanup {
        keep_days: u32,
        trash_keep_days: u32,
    },
    MigrateStorage {
        new_folder: PathBuf,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskTag {
    Segment {
        job_id: u64,
        clip_id: String,
        last: bool,
        open_studio: bool,
        popover: bool,
    },
    CopyOrDeliver {
        clip_id: String,
    },
    Export {
        clip_id: String,
        to_file: bool,
    },
    SaveCopy,
    SaveEditAsNew {
        clip_id: String,
    },
    BatchExport,
    BatchMerge,
    Split,
    Import,
    Meta,
    Cleanup,
    Migrate,
}

pub enum TaskResult {
    Feedback(Feedback),
    Quiet,
    Batch {
        message: String,
        folder: Option<PathBuf>,
    },
    Imported {
        ids: Vec<String>,
    },
    Merged {
        id: String,
    },
    Split {
        ids: Vec<String>,
    },
    Migrated {
        new_folder: PathBuf,
        moved: usize,
        leftovers: usize,
    },
}

pub struct WorkerDone {
    pub tag: TaskTag,
    pub guard_token: u64,
    pub library: Library,
    pub outcome: Result<TaskResult>,
}

enum Command {
    Run(Box<Task>),
    RetryFailed,
    SyncSettings(Box<Settings>),
    ReplaceLibrary(Box<Library>),
    Barrier(Sender<()>),
    Shutdown,
}

enum WorkItem {
    Task(Queued),
    RetryFailed,
    SyncSettings(Settings),
    ReplaceLibrary(Library),
    Barrier(Sender<()>),
}

pub struct Worker {
    tx: Sender<Command>,
    pending: Arc<AtomicUsize>,
    failed: Arc<AtomicUsize>,
    label: Arc<Mutex<String>>,
    handle: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn spawn(library: Library, settings: Settings, queue: Queue) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let pending = Arc::new(AtomicUsize::new(0));
        let failed = Arc::new(AtomicUsize::new(0));
        let label = Arc::new(Mutex::new(String::new()));
        let worker_pending = pending.clone();
        let worker_failed = failed.clone();
        let worker_label = label.clone();
        let handle = thread::Builder::new()
            .name("VoiceDrop.Worker".into())
            .spawn(move || {
                let mut runner = Runner {
                    library,
                    settings,
                    queue,
                    failed_jobs: VecDeque::new(),
                    pending: worker_pending,
                    failed_count: worker_failed,
                    label: worker_label,
                };
                runner.run(rx);
            })?;
        Ok(Self {
            tx,
            pending,
            failed,
            label,
            handle: Some(handle),
        })
    }

    pub fn submit(&self, task: Task) {
        self.pending.fetch_add(1, Ordering::Relaxed);
        if self.tx.send(Command::Run(Box::new(task))).is_err() {
            self.pending.fetch_sub(1, Ordering::Relaxed);
        }
    }

    pub fn sync_settings(&self, settings: &Settings) {
        let _ = self
            .tx
            .send(Command::SyncSettings(Box::new(settings.clone())));
    }

    #[allow(dead_code)]
    pub fn replace_library(&self, library: &Library) {
        let _ = self
            .tx
            .send(Command::ReplaceLibrary(Box::new(library.snapshot())));
    }

    /// FIFO 屏障：阻塞调用方直到此前投递给 worker 的全部命令与任务均已执行完毕。
    #[allow(dead_code)]
    pub fn barrier(&self) {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(Command::Barrier(tx)).is_ok() {
            let _ = rx.recv_timeout(Duration::from_secs(15));
        }
    }

    pub fn retry_failed(&self) {
        let _ = self.tx.send(Command::RetryFailed);
    }

    pub fn pending_count(&self) -> usize {
        self.pending.load(Ordering::Acquire)
    }

    pub fn failed_count(&self) -> usize {
        self.failed.load(Ordering::Acquire)
    }

    pub fn label(&self) -> String {
        self.label.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn is_idle(&self) -> bool {
        self.pending.load(Ordering::Acquire) == 0
    }

    pub fn shutdown(&mut self) {
        let _ = self.tx.send(Command::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Queued {
    task: Task,
}

fn push_command(cmd: Command, local: &mut VecDeque<WorkItem>, shutdown: &mut bool) {
    match cmd {
        Command::Run(task) => local.push_back(WorkItem::Task(Queued { task: *task })),
        Command::RetryFailed => local.push_back(WorkItem::RetryFailed),
        Command::SyncSettings(s) => {
            local.push_back(WorkItem::SyncSettings(*s));
        }
        Command::ReplaceLibrary(lib) => {
            local.push_back(WorkItem::ReplaceLibrary(*lib));
        }
        Command::Barrier(tx) => local.push_back(WorkItem::Barrier(tx)),
        Command::Shutdown => *shutdown = true,
    }
}

struct Runner {
    library: Library,
    settings: Settings,
    queue: Queue,
    failed_jobs: VecDeque<Queued>,
    pending: Arc<AtomicUsize>,
    failed_count: Arc<AtomicUsize>,
    label: Arc<Mutex<String>>,
}

impl Runner {
    fn run(&mut self, rx: Receiver<Command>) {
        let mut local: VecDeque<WorkItem> = VecDeque::new();
        let mut shutdown = false;
        loop {
            if local.is_empty() {
                match rx.recv() {
                    Ok(cmd) => push_command(cmd, &mut local, &mut shutdown),
                    Err(_) => break,
                }
            }
            while let Ok(cmd) = rx.try_recv() {
                push_command(cmd, &mut local, &mut shutdown);
            }
            if shutdown {
                break;
            }
            let Some(work) = local.pop_front() else {
                continue;
            };
            match work {
                WorkItem::Barrier(tx) => {
                    let _ = tx.send(());
                }
                WorkItem::SyncSettings(s) => self.settings = s,
                WorkItem::ReplaceLibrary(lib) => self.library = lib,
                WorkItem::RetryFailed => {
                    while let Some(item) = self.failed_jobs.pop_front() {
                        local.push_back(WorkItem::Task(item));
                    }
                    self.failed_count.store(0, Ordering::Release);
                }
                WorkItem::Task(mut item) => {
                    let label = task_label(&item.task);
                    if let Ok(mut slot) = self.label.lock() {
                        *slot = label.clone();
                    }
                    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        self.execute(&mut item.task)
                    }))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("后台任务线程处理异常：{label}")));

                    let tag = task_tag(&item.task);
                    let guard_token = task_guard_token(&item.task);
                    let was_cancelled = outcome
                        .as_ref()
                        .err()
                        .is_some_and(|e| e.chain().any(|c| c.is::<audio::ExportCancelled>()));
                    if !was_cancelled
                        && outcome.is_err()
                        && let Some(retry_task) = retry_task(&item.task)
                        && self.failed_jobs.len() < 64
                    {
                        self.failed_jobs.push_back(Queued { task: retry_task });
                    }
                    self.failed_count
                        .store(self.failed_jobs.len(), Ordering::Release);
                    self.pending.fetch_sub(1, Ordering::Release);
                    self.queue.post(Event::Worker(Box::new(WorkerDone {
                        tag,
                        guard_token,
                        library: self.library.snapshot(),
                        outcome,
                    })));
                    if let Ok(mut slot) = self.label.lock() {
                        slot.clear();
                    }
                }
            }
        }
        self.pending.store(0, Ordering::Release);
    }

    fn set_progress_label(&self, text: String) {
        if let Ok(mut slot) = self.label.lock() {
            *slot = text.clone();
        }
        self.queue.post(Event::QueueStatus {
            running: 1,
            pending: self.pending.load(Ordering::Acquire).saturating_sub(1),
            failed: self.failed_count.load(Ordering::Acquire),
            text,
        });
    }

    fn find(&self, id: &str) -> Result<Clip> {
        self.library
            .items()
            .iter()
            .find(|c| c.id == id)
            .cloned()
            .context("找不到这条录音。")
    }

    fn execute(&mut self, task: &mut Task) -> Result<TaskResult> {
        match task {
            Task::Segment(job) => self.execute_segment(job.as_mut()),
            Task::CopyOrDeliver {
                id,
                deliver,
                mode,
                session,
                interrupted,
                expected_clipboard,
                ..
            } => {
                let clip = self.find(id)?;
                let ready = self.library.prepare(clip)?;
                if *mode == CodexMode::Local {
                    self.library.complete(&ready)?;
                    return Ok(TaskResult::Feedback(Feedback {
                        phase: Phase::Success,
                        message: "已保存到录音库".into(),
                        detail: None,
                        review: Some(ready.id.clone()),
                    }));
                }
                if !*deliver {
                    let outcome = delivery::strategy::copy_only(
                        &ready.file(),
                        interrupted,
                        *expected_clipboard,
                        "已复制到剪贴板",
                    )?;
                    let copied_ok = matches!(outcome.status, delivery::DeliveryStatus::Copied);
                    if copied_ok {
                        self.library.complete(&ready)?;
                    }
                    return Ok(TaskResult::Feedback(delivery_feedback(
                        outcome,
                        false,
                        || Ok(()),
                    )));
                }
                let target = target_hwnd(session.as_ref());
                let info = profiles::TargetInfo::from_hwnd(target);
                let plan =
                    profiles::resolve_delivery(&info, &self.settings.profiles, ready.format, *mode);
                let fb = deliver_with_spec(
                    &mut self.library,
                    &ready,
                    session.clone(),
                    &DeliverySpec {
                        mode: *mode,
                        strategy: plan.strategy,
                    },
                    interrupted,
                    *expected_clipboard,
                )?;
                Ok(TaskResult::Feedback(fb))
            }
            Task::Export {
                selection,
                destination,
                preset,
                deliver,
                mode,
                session,
                interrupted,
                expected_clipboard,
                ..
            } => {
                let clip = self.find(&selection.id)?;
                if let Some(dest) = destination {
                    let cancelled = || interrupted.load(Ordering::Acquire);
                    self.export_to_file(&clip, selection, preset.as_ref(), dest, &cancelled)?;
                    return Ok(TaskResult::Feedback(Feedback::new(
                        Phase::Success,
                        "录音副本已保存",
                    )));
                }
                let ready = self.prepare_export(&clip, selection, preset.as_ref(), interrupted)?;
                if *mode == CodexMode::Local {
                    self.library.complete(&ready)?;
                    return Ok(TaskResult::Feedback(Feedback {
                        phase: Phase::Success,
                        message: "已保存到录音库".into(),
                        detail: None,
                        review: Some(ready.id.clone()),
                    }));
                }
                if !*deliver {
                    let outcome = delivery::strategy::copy_only(
                        &ready.file(),
                        interrupted,
                        *expected_clipboard,
                        "已复制到剪贴板",
                    )?;
                    let copied_ok = matches!(outcome.status, delivery::DeliveryStatus::Copied);
                    if copied_ok {
                        self.library.complete(&ready)?;
                    }
                    return Ok(TaskResult::Feedback(delivery_feedback(
                        outcome,
                        false,
                        || Ok(()),
                    )));
                }
                let target = target_hwnd(session.as_ref());
                let info = profiles::TargetInfo::from_hwnd(target);
                let plan =
                    profiles::resolve_delivery(&info, &self.settings.profiles, ready.format, *mode);
                let fb = deliver_with_spec(
                    &mut self.library,
                    &ready,
                    session.clone(),
                    &DeliverySpec {
                        mode: *mode,
                        strategy: plan.strategy,
                    },
                    interrupted,
                    *expected_clipboard,
                )?;
                Ok(TaskResult::Feedback(fb))
            }
            Task::SaveCopy { id, destination } => {
                let clip = self.find(id)?;
                self.library
                    .save_copy(&clip, destination)
                    .context("录音另存失败。")?;
                Ok(TaskResult::Feedback(Feedback::new(
                    Phase::Success,
                    "录音副本已保存",
                )))
            }
            Task::SaveEditAsNew { id, doc, format } => {
                let clip = self.find(id)?;
                let recording = self.library.open_recording(&clip)?;
                let pcm = audio::render::render_selection_pcm(
                    &recording.path,
                    recording.original,
                    doc,
                    None,
                    &|| false,
                )?;
                drop(recording);
                let base_title = if clip.title.is_empty() {
                    clip.label()
                } else {
                    clip.title.clone()
                };
                let mut fresh = Clip::new(&self.settings);
                fresh.format = *format;
                fresh.title = format!("{} · 剪辑", base_title.chars().take(70).collect::<String>());
                let wav = self.library.source(&fresh);
                audio::render::write_pcm_wav(&pcm, &wav)?;
                self.library.track(fresh.clone())?;
                let ready = self.library.prepare(fresh)?;
                self.library.complete(&ready)?;
                apply_naming(
                    &mut self.library,
                    &ready.id,
                    &self.settings,
                    &clip.target_app,
                )?;
                Ok(TaskResult::Merged {
                    id: ready.id.clone(),
                })
            }
            Task::BatchExport {
                ids,
                format,
                preset_id,
                folder,
            } => {
                let folder_path: PathBuf = folder.clone();
                ensure!(folder_path.is_absolute(), "请选择导出保存文件夹。");
                fs::create_dir_all(&folder_path)?;
                let preset = preset_id.as_ref().and_then(|pid| {
                    self.settings
                        .export_presets
                        .iter()
                        .find(|p| &p.id == pid)
                        .cloned()
                        .or_else(|| {
                            voice_drop::config::builtin_presets()
                                .into_iter()
                                .find(|p| &p.id == pid)
                        })
                });
                let mut exported = 0usize;
                let mut failed = 0usize;
                let mut errors = Vec::new();
                for (index, id) in ids.iter().enumerate() {
                    self.set_progress_label(format!("正在批量导出 ({}/{})", index + 1, ids.len()));
                    let result = (|| -> Result<PathBuf> {
                        let clip = self.find(id)?;
                        let effective_format = preset.as_ref().map(|p| p.format).unwrap_or(*format);
                        let stem = library2::render_name(
                            &self.settings.library_prefs.naming_template,
                            &clip.created_utc,
                            &clip.target_app,
                            effective_format,
                            &clip.label(),
                            &clip.id,
                        );
                        let dest = unique_path(&folder_path, &stem, effective_format.extension());
                        self.export_to_file(
                            &clip,
                            &Selection {
                                id: clip.id.clone(),
                                format: effective_format,
                                audio: clip
                                    .edit_doc
                                    .clone()
                                    .map(|d| audio::Excerpt::with_edit(d, None))
                                    .unwrap_or_else(|| (0.0..1.0).into()),
                            },
                            preset.as_ref(),
                            &dest,
                            &|| false,
                        )?;
                        Ok(dest)
                    })();
                    match result {
                        Ok(_) => exported += 1,
                        Err(e) => {
                            failed += 1;
                            if errors.len() < 5 {
                                errors.push(format!("{e:#}"));
                            }
                        }
                    }
                }
                let mut message = format!("批量导出完成：成功 {exported} 个");
                if failed > 0 {
                    message.push_str(&format!("，失败 {failed} 个"));
                }
                if !errors.is_empty() {
                    message.push_str(&format!("\n{}", errors.join("\n")));
                }
                if exported == 0 && failed > 0 {
                    return Err(anyhow::anyhow!(message));
                }
                Ok(TaskResult::Batch {
                    message,
                    folder: (exported > 0).then_some(folder_path),
                })
            }
            Task::BatchMerge { ids, format } => {
                ensure!(ids.len() >= 2, "合并至少需要选择两条录音。");
                let mut sources = Vec::new();
                for id in ids.iter() {
                    let clip = self.find(id)?;
                    let recording = self.library.open_recording(&clip)?;
                    sources.push((recording.path.clone(), recording.original));
                }
                let mut fresh = Clip::new(&self.settings);
                fresh.format = *format;
                fresh.title = format!("合并录音 · {} 条", ids.len());
                let wav = self.library.source(&fresh);
                audio::render::merge_files(&sources, &wav, AudioFormat::Wav, 0, || false)?;
                self.library.track(fresh.clone())?;
                let ready = self.library.prepare(fresh)?;
                self.library.complete(&ready)?;
                Ok(TaskResult::Merged {
                    id: ready.id.clone(),
                })
            }
            Task::SplitByMarkers { id, ranges, format } => {
                let clip = self.find(id)?;
                ensure!(!ranges.is_empty(), "没有可切片的区间。");
                let mut new_ids = Vec::new();
                let mut errors = Vec::new();
                for range in ranges {
                    if range.end - range.start < 0.0005 {
                        continue;
                    }
                    match self.library.create_fragment(
                        &clip,
                        &self.settings,
                        *format,
                        range.clone().into(),
                        || false,
                    ) {
                        Ok(frag) => {
                            self.library.complete(&frag)?;
                            new_ids.push(frag.id);
                        }
                        Err(e) => errors.push(format!("{e:#}")),
                    }
                }
                if new_ids.is_empty() && !errors.is_empty() {
                    return Err(anyhow::anyhow!("切片失败：{}", errors.join("；")));
                }
                Ok(TaskResult::Split { ids: new_ids })
            }
            Task::ImportAudio { files, format } => {
                let mut ids = Vec::new();
                let mut errors = Vec::new();
                for (index, path) in files.iter().enumerate() {
                    self.set_progress_label(format!(
                        "正在导入音频 ({}/{})",
                        index + 1,
                        files.len()
                    ));
                    let result = (|| -> Result<Clip> {
                        let ext_ok = path.extension().and_then(|s| s.to_str()).is_some_and(|s| {
                            matches!(
                                s.to_ascii_lowercase().as_str(),
                                "wav" | "m4a" | "mp3" | "ogg"
                            )
                        });
                        ensure!(
                            ext_ok,
                            "仅支持导入 WAV / M4A / MP3 / OGG 音频（{}）。",
                            path.display()
                        );
                        let pcm = audio::render::decode_pcm(path, false, &|| false)
                            .context("无法解码该音频文件。")?;
                        ensure!(!pcm.is_empty(), "音频文件没有可导入的采样。");
                        let mut clip = Clip::new(&self.settings);
                        clip.format = *format;
                        clip.title = path
                            .file_stem()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_default()
                            .chars()
                            .take(80)
                            .collect();
                        let wav = self.library.source(&clip);
                        audio::render::write_pcm_wav(&pcm, &wav)?;
                        self.library.track(clip.clone())?;
                        let ready = self.library.prepare(clip)?;
                        self.library.complete(&ready)?;
                        Ok(ready)
                    })();
                    match result {
                        Ok(clip) => ids.push(clip.id),
                        Err(e) => errors.push(format!("{}\n{e:#}", path.display())),
                    }
                }
                if ids.is_empty() && !errors.is_empty() {
                    return Err(anyhow::anyhow!("导入失败：\n{}", errors.join("\n")));
                }
                if !errors.is_empty() {
                    self.queue.post(Event::WorkerNotice(format!(
                        "部分文件未导入：\n{}",
                        errors.join("\n")
                    )));
                }
                Ok(TaskResult::Imported { ids })
            }
            Task::Meta(op) => {
                self.apply_meta(op)?;
                Ok(TaskResult::Quiet)
            }
            Task::Cleanup {
                keep_days,
                trash_keep_days,
            } => {
                let busy = std::cell::Cell::new(false);
                let contains = |path: &Path| -> Result<bool> {
                    if busy.get() {
                        return Ok(true);
                    }
                    delivery::contains(path).inspect_err(|_| busy.set(true))
                };
                self.library.cleanup(*keep_days, Utc::now(), contains)?;
                self.library.cleanup_trash(*trash_keep_days, Utc::now())?;
                Ok(TaskResult::Quiet)
            }
            Task::MigrateStorage { new_folder } => {
                self.set_progress_label("正在准备迁移存储目录…".to_string());
                let queue = self.queue.clone();
                let label_arc = self.label.clone();
                let (moved, leftovers) = self.library.migrate_storage(
                    new_folder,
                    move |done, total| {
                        let text = format!("正在迁移存储目录 ({done}/{total})");
                        if let Ok(mut s) = label_arc.lock() {
                            *s = text.clone();
                        }
                        queue.post(Event::QueueStatus {
                            running: 1,
                            pending: 0,
                            failed: 0,
                            text,
                        });
                    },
                    || false,
                )?;
                self.settings.folder = new_folder.clone();
                Ok(TaskResult::Migrated {
                    new_folder: new_folder.clone(),
                    moved,
                    leftovers,
                })
            }
        }
    }

    fn execute_segment(&mut self, job: &mut SegmentJob) -> Result<TaskResult> {
        let spec = &mut job.spec;
        let mut clip = spec.clip.clone();
        clip.format = spec
            .preset
            .as_ref()
            .map(|p| p.format)
            .unwrap_or(spec.plan.format);
        if clip.target_app.is_empty() && !spec.plan.target_name.is_empty() {
            clip.target_app = spec.plan.target_name.clone();
        }
        let source = self.library.source(&clip);
        // 先登记原始 WAV，保证编码失败也能在录音库重试，绝不丢音频。
        self.library.track(clip.clone())?;

        let (doc, bitrate) = if let Some(preset) = &spec.preset {
            let src_secs = audio::duration(&source, true)
                .map(|d| d.as_secs_f64())
                .unwrap_or_else(|_| spec.duration.as_secs_f64());
            let peaks = if preset.remove_silence {
                audio::waveform(&source, true, 2048, || false).unwrap_or_default()
            } else {
                Vec::new()
            };
            let mut doc = audio::render::EditDoc::full();
            doc.apply_preset(preset, &peaks, src_secs);
            (Some(doc), preset.bitrate_kbps)
        } else {
            (None, 0)
        };
        if let Some(doc) = &doc {
            clip.edit_doc = Some(doc.clone());
            self.library.set_edit_doc(&clip.id, Some(doc.clone()))?;
        }
        let opus = if doc.is_some() { None } else { job.opus.take() };
        let ready = match self
            .library
            .prepare_encoded(clip.clone(), opus, doc, bitrate)
        {
            Ok(ready) => ready,
            Err(e) => {
                if spec.deliver || spec.popover || spec.open_studio {
                    return Err(e.context("原始录音已保留在录音库，可稍后重试。"));
                }
                return Err(e);
            }
        };
        apply_naming(
            &mut self.library,
            &ready.id,
            &self.settings,
            &spec.plan.target_name,
        )?;

        let seconds = spec.duration.as_secs_f64();
        let out_bytes = fs::metadata(ready.file()).map(|m| m.len()).unwrap_or(0);
        let warn = profiles::limit_warning(seconds, out_bytes, &spec.plan);

        let mut feedback = if spec.deliver
            && spec.plan.mode != CodexMode::Local
            && !spec.popover
            && !spec.open_studio
            && !spec.interrupted.load(Ordering::Acquire)
        {
            deliver_with_spec(
                &mut self.library,
                &ready,
                spec.session.clone(),
                &DeliverySpec {
                    mode: spec.plan.mode,
                    strategy: spec.plan.strategy,
                },
                &spec.interrupted,
                spec.expected_clipboard,
            )?
        } else {
            if !spec.popover {
                self.library.complete(&ready)?;
            }
            let phase = if spec.peak < 0.0001 && !spec.open_studio && !spec.popover {
                Phase::Warning
            } else {
                Phase::Success
            };
            let message = if spec.popover {
                "录音已就绪，请选择操作"
            } else if spec.open_studio {
                "已保存，正在打开剪辑台"
            } else if phase == Phase::Warning {
                "已保存，未检测到声音"
            } else {
                "已保存到录音库"
            };
            Feedback {
                phase,
                message: message.into(),
                detail: None,
                review: Some(ready.id.clone()),
            }
        };

        if let Some(w) = warn {
            match &mut feedback.detail {
                Some(d) => d.push_str(&format!("\n{w}")),
                None => feedback.detail = Some(w.clone()),
            }
            if feedback.phase == Phase::Success || feedback.phase == Phase::Attached {
                feedback.message = w;
                feedback.phase = Phase::Warning;
            }
        }
        Ok(TaskResult::Feedback(feedback))
    }

    fn export_to_file(
        &self,
        clip: &Clip,
        selection: &Selection,
        preset: Option<&ExportPreset>,
        dest: &Path,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        let recording = self.library.open_recording(clip)?;
        let path = recording.path.clone();
        let original = recording.original;
        drop(recording);
        if let Some(preset) = preset {
            let mut doc = clip
                .edit_doc
                .clone()
                .filter(|_| selection.audio.unchanged())
                .unwrap_or_else(audio::render::EditDoc::full);
            let src_secs = audio::duration(&path, original)?.as_secs_f64();
            let peaks = if preset.remove_silence {
                audio::waveform(&path, original, 2048, cancelled).unwrap_or_default()
            } else {
                Vec::new()
            };
            if selection.audio.unchanged() {
                doc.apply_preset(preset, &peaks, src_secs);
            } else {
                doc.bitrate_kbps = preset.bitrate_kbps;
                doc.boost = preset.boost;
                doc.fade = preset.fade;
                doc.clear_voice = preset.clear_voice;
                doc.speed = preset.speed;
            }
            let range = if selection.audio.unchanged() {
                None
            } else {
                Some(selection.audio.range.clone())
            };
            return audio::render::export_doc(
                &path,
                original,
                dest,
                preset.format,
                &doc,
                range,
                cancelled,
            );
        }
        self.library.export_range(
            clip,
            dest,
            selection.format,
            selection.audio.clone(),
            cancelled,
        )
    }

    fn prepare_export(
        &mut self,
        clip: &Clip,
        selection: &Selection,
        preset: Option<&ExportPreset>,
        interrupted: &Arc<AtomicBool>,
    ) -> Result<Clip> {
        let format = preset.map(|p| p.format).unwrap_or(selection.format);
        if preset.is_none() && selection.audio.unchanged() && clip.format == format {
            return self.library.prepare(clip.clone());
        }
        let cancelled = || interrupted.load(Ordering::Acquire);
        let recording = self.library.open_recording(clip)?;
        let src_path = recording.path.clone();
        let src_original = recording.original;
        drop(recording);
        let src_secs = audio::duration(&src_path, src_original)?.as_secs_f64();

        let mut fragment = Clip::new(&self.settings);
        fragment.format = format;
        fragment.title = if clip.title.is_empty() {
            format!("{} · 片段", clip.label())
        } else {
            format!("{} · 片段", clip.title.chars().take(70).collect::<String>())
        };

        // 统一用源区间生成中间 PCM，再按预设或剪辑文档渲染到最终格式。
        let source_range = selection.audio.range.clone();
        let has_edit = selection.audio.edit().is_some();
        let final_doc = if let Some(preset) = preset {
            let peaks = if preset.remove_silence {
                audio::waveform(&src_path, src_original, 2048, cancelled).unwrap_or_default()
            } else {
                Vec::new()
            };
            let mut d = if let Some(edit) = selection.audio.edit() {
                edit.clone()
            } else {
                audio::render::EditDoc::from_range(source_range.clone())
            };
            d.apply_preset(preset, &peaks, src_secs);
            d
        } else {
            match selection.audio.edit() {
                Some(edit) => edit.clone(),
                None => audio::render::EditDoc::from_range(source_range.clone()),
            }
        };
        let bitrate = final_doc.bitrate_kbps;
        let slice_sel = if has_edit && (source_range.start > 0.0 || source_range.end < 1.0) {
            Some(source_range.clone())
        } else {
            None
        };
        let pcm = audio::render::render_selection_pcm(
            &src_path,
            src_original,
            &final_doc,
            slice_sel,
            &cancelled,
        )?;
        ensure!(!cancelled(), audio::ExportCancelled);
        ensure!(!pcm.is_empty(), "所选片段没有可导出的音频。");
        let wav = self.library.source(&fragment);
        audio::render::write_pcm_wav(&pcm, &wav)?;
        if cancelled() {
            let _ = remove_if_present(&wav);
            return Err(audio::ExportCancelled.into());
        }
        self.library.track(fragment.clone())?;
        let ready = self
            .library
            .prepare_encoded(fragment, None, None, bitrate)?;
        if cancelled() {
            let _ = remove_if_present(&ready.file());
            let _ = remove_if_present(&self.library.source(&ready));
            self.library.trash(&ready.id)?;
            self.library.purge_ids(std::slice::from_ref(&ready.id))?;
            return Err(audio::ExportCancelled.into());
        }
        apply_naming(
            &mut self.library,
            &ready.id,
            &self.settings,
            &clip.target_app,
        )?;
        Ok(ready)
    }

    fn apply_meta(&mut self, op: &MetaOp) -> Result<()> {
        match op {
            MetaOp::Favorite(id, v) => self.library.set_favorite(id, *v)?,
            MetaOp::Rename(id, t) => self.library.set_title(id, t)?,
            MetaOp::Tags(id, tags) => self.library.set_tags(id, tags.clone())?,
            MetaOp::BatchTags(ids, tags) => {
                self.library.add_tags_many(ids, tags)?;
            }
            MetaOp::Note(id, note) => self.library.set_note(id, note)?,
            MetaOp::Markers(id, markers) => self.library.set_markers(id, markers.clone())?,
            MetaOp::EditDoc(id, doc) => {
                self.library.set_edit_doc(id, doc.clone())?;
                if let Some(doc) = doc {
                    self.library.set_markers(id, doc.markers.clone())?;
                }
            }
            MetaOp::BatchFavorite(ids, v) => {
                self.library.set_favorite_many(ids, *v)?;
            }
            MetaOp::Trash(id) => self.library.trash(id)?,
            MetaOp::BatchTrash(ids) => {
                self.library.trash_many(ids)?;
            }
            MetaOp::Restore(ids) => {
                self.library.restore_many(ids)?;
            }
            MetaOp::Purge(ids) => {
                let (_, failed) = self.library.purge_ids(ids)?;
                ensure!(
                    failed.is_empty(),
                    "部分文件删除失败：\n{}",
                    failed.join("\n")
                );
            }
            MetaOp::EmptyTrash => {
                let ids: Vec<String> = self
                    .library
                    .items()
                    .iter()
                    .filter(|c| c.deleted_at.is_some())
                    .map(|c| c.id.clone())
                    .collect();
                let (_, failed) = self.library.purge_ids(&ids)?;
                ensure!(
                    failed.is_empty(),
                    "部分文件删除失败：\n{}",
                    failed.join("\n")
                );
            }
            MetaOp::CleanupTrash(days) => {
                self.library.cleanup_trash(*days, Utc::now())?;
            }
            MetaOp::Complete(id) => {
                let clip = self.find(id)?;
                self.library.complete(&clip)?;
            }
        }
        Ok(())
    }
}

fn target_hwnd(session: Option<&Session>) -> isize {
    session
        .map(|s| s.target().hwnd())
        .filter(|h| *h != 0)
        .unwrap_or_else(|| unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() as isize
        })
}

fn task_label(task: &Task) -> String {
    match task {
        Task::Segment(_) => "正在整理录音".into(),
        Task::CopyOrDeliver { deliver, .. } => {
            if *deliver {
                "正在投递录音".into()
            } else {
                "正在复制录音".into()
            }
        }
        Task::Export { destination, .. } => {
            if destination.is_some() {
                "正在导出录音".into()
            } else {
                "正在处理选区".into()
            }
        }
        Task::SaveCopy { .. } => "正在另存副本".into(),
        Task::SaveEditAsNew { .. } => "正在保存剪辑为新录音".into(),
        Task::BatchExport { .. } => "正在批量导出".into(),
        Task::BatchMerge { .. } => "正在合并录音".into(),
        Task::SplitByMarkers { .. } => "正在按标记切片".into(),
        Task::ImportAudio { .. } => "正在导入外部音频".into(),
        Task::Meta(_) => "正在保存更改".into(),
        Task::Cleanup { .. } => "正在清理过期录音".into(),
        Task::MigrateStorage { .. } => "正在迁移存储目录".into(),
    }
}

fn task_guard_token(task: &Task) -> u64 {
    match task {
        Task::Segment(job) => job.spec.guard_token,
        Task::CopyOrDeliver { guard_token, .. } | Task::Export { guard_token, .. } => *guard_token,
        _ => 0,
    }
}

fn task_tag(task: &Task) -> TaskTag {
    match task {
        Task::Segment(job) => TaskTag::Segment {
            job_id: job.spec.job_id,
            clip_id: job.spec.clip.id.clone(),
            last: job.spec.last,
            open_studio: job.spec.open_studio,
            popover: job.spec.popover,
        },
        Task::CopyOrDeliver { id, .. } => TaskTag::CopyOrDeliver {
            clip_id: id.clone(),
        },
        Task::Export {
            selection,
            destination,
            ..
        } => TaskTag::Export {
            clip_id: selection.id.clone(),
            to_file: destination.is_some(),
        },
        Task::SaveCopy { .. } => TaskTag::SaveCopy,
        Task::SaveEditAsNew { id, .. } => TaskTag::SaveEditAsNew {
            clip_id: id.clone(),
        },
        Task::BatchExport { .. } => TaskTag::BatchExport,
        Task::BatchMerge { .. } => TaskTag::BatchMerge,
        Task::SplitByMarkers { .. } => TaskTag::Split,
        Task::ImportAudio { .. } => TaskTag::Import,
        Task::Meta(_) => TaskTag::Meta,
        Task::Cleanup { .. } => TaskTag::Cleanup,
        Task::MigrateStorage { .. } => TaskTag::Migrate,
    }
}

fn retry_task(task: &Task) -> Option<Task> {
    match task {
        Task::Segment(job) => Some(Task::CopyOrDeliver {
            id: job.spec.clip.id.clone(),
            deliver: job.spec.deliver,
            mode: job.spec.plan.mode,
            session: job.spec.session.clone(),
            guard_token: 0,
            interrupted: job.spec.interrupted.clone(),
            expected_clipboard: job.spec.expected_clipboard,
        }),
        Task::CopyOrDeliver {
            id,
            deliver,
            mode,
            session,
            interrupted,
            expected_clipboard,
            ..
        } => Some(Task::CopyOrDeliver {
            id: id.clone(),
            deliver: *deliver,
            mode: *mode,
            session: session.clone(),
            guard_token: 0,
            interrupted: interrupted.clone(),
            expected_clipboard: *expected_clipboard,
        }),
        Task::Export {
            selection,
            destination,
            preset,
            deliver,
            mode,
            session,
            expected_clipboard,
            ..
        } => Some(Task::Export {
            selection: selection.clone(),
            destination: destination.clone(),
            preset: preset.clone(),
            deliver: *deliver,
            mode: *mode,
            session: session.clone(),
            guard_token: 0,
            interrupted: Arc::new(AtomicBool::new(false)),
            expected_clipboard: *expected_clipboard,
        }),
        Task::SaveCopy { id, destination } => Some(Task::SaveCopy {
            id: id.clone(),
            destination: destination.clone(),
        }),
        Task::SaveEditAsNew { id, doc, format } => Some(Task::SaveEditAsNew {
            id: id.clone(),
            doc: doc.clone(),
            format: *format,
        }),
        Task::BatchExport {
            ids,
            format,
            preset_id,
            folder,
        } => Some(Task::BatchExport {
            ids: ids.clone(),
            format: *format,
            preset_id: preset_id.clone(),
            folder: folder.clone(),
        }),
        Task::BatchMerge { ids, format } => Some(Task::BatchMerge {
            ids: ids.clone(),
            format: *format,
        }),
        Task::SplitByMarkers { id, ranges, format } => Some(Task::SplitByMarkers {
            id: id.clone(),
            ranges: ranges.clone(),
            format: *format,
        }),
        Task::ImportAudio { files, format } => Some(Task::ImportAudio {
            files: files.clone(),
            format: *format,
        }),
        Task::Meta(_) | Task::Cleanup { .. } | Task::MigrateStorage { .. } => None,
    }
}

fn unique_path(folder: &Path, stem: &str, ext: &str) -> PathBuf {
    for i in 1..1000u32 {
        let name = if i == 1 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem}-{i}.{ext}")
        };
        let candidate = folder.join(name);
        if !candidate.try_exists().unwrap_or(false) {
            return candidate;
        }
    }
    folder.join(format!("{stem}-{}.{}", uuid::Uuid::new_v4().simple(), ext))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn runner(dir: &Path) -> (Runner, Receiver<Event>, Settings) {
        let mut settings = Settings {
            folder: dir.join("Recordings"),
            format: AudioFormat::Wav,
            ..Settings::default()
        };
        settings.onboarded = true;
        settings.keep_days = 0;
        settings.library_prefs.trash_keep_days = 7;
        fs::create_dir_all(&settings.folder).unwrap();
        let library = Library::load(dir).unwrap();
        let (tx, rx) = mpsc::channel();
        let queue = Queue {
            sender: tx,
            hwnd: 0,
        };
        let runner = Runner {
            library,
            settings: settings.clone(),
            queue,
            failed_jobs: VecDeque::new(),
            pending: Arc::new(AtomicUsize::new(0)),
            failed_count: Arc::new(AtomicUsize::new(0)),
            label: Arc::new(Mutex::new(String::new())),
        };
        (runner, rx, settings)
    }

    fn add_tone(runner: &mut Runner, seconds: f32, freq: f32) -> Clip {
        let rate = 48_000usize;
        let count = (seconds * rate as f32) as usize;
        let pcm: Vec<i16> = (0..count)
            .map(|i| {
                let t = i as f32 / rate as f32;
                ((t * freq * std::f32::consts::TAU).sin() * 0.4 * 32767.0) as i16
            })
            .collect();
        let mut clip = Clip::new(&runner.settings);
        clip.format = AudioFormat::Wav;
        let wav = runner.library.source(&clip);
        audio::render::write_pcm_wav(&pcm, &wav).unwrap();
        runner.library.track(clip.clone()).unwrap();
        clip
    }

    #[test]
    fn metadata_trash_restore_and_purge_flow() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut r, _rx, _s) = runner(tmp.path());
        let clip = add_tone(&mut r, 1.0, 440.0);
        r.execute(&mut Task::Meta(MetaOp::Favorite(clip.id.clone(), true)))
            .unwrap();
        r.execute(&mut Task::Meta(MetaOp::Rename(
            clip.id.clone(),
            "需求评审".into(),
        )))
        .unwrap();
        r.execute(&mut Task::Meta(MetaOp::Tags(
            clip.id.clone(),
            vec!["工作".into(), "评审".into()],
        )))
        .unwrap();
        r.execute(&mut Task::Meta(MetaOp::Note(
            clip.id.clone(),
            "重点跟进".into(),
        )))
        .unwrap();
        r.execute(&mut Task::Meta(MetaOp::Markers(
            clip.id.clone(),
            vec![Marker {
                id: "a1".into(),
                position: 0.5,
                label: "重点".into(),
            }],
        )))
        .unwrap();
        assert!(
            r.execute(&mut Task::Meta(MetaOp::Tags(
                clip.id.clone(),
                vec!["坏,标签".into()]
            )))
            .is_err()
        );

        let stored = r.find(&clip.id).unwrap();
        assert!(stored.favorite);
        assert_eq!(stored.title, "需求评审");
        assert_eq!(stored.tags, vec!["工作", "评审"]);
        assert_eq!(stored.markers.len(), 1);

        r.execute(&mut Task::Meta(MetaOp::Trash(clip.id.clone())))
            .unwrap();
        assert!(r.find(&clip.id).unwrap().deleted_at.is_some());
        r.execute(&mut Task::Meta(MetaOp::Restore(vec![clip.id.clone()])))
            .unwrap();
        assert!(r.find(&clip.id).unwrap().deleted_at.is_none());

        r.execute(&mut Task::Meta(MetaOp::Trash(clip.id.clone())))
            .unwrap();
        r.execute(&mut Task::Meta(MetaOp::Purge(vec![clip.id.clone()])))
            .unwrap();
        assert!(r.library.items().iter().all(|c| c.id != clip.id));
    }

    #[test]
    fn split_merge_import_and_export_guard() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut r, _rx, _s) = runner(tmp.path());
        let a = add_tone(&mut r, 2.0, 300.0);
        let b = add_tone(&mut r, 2.0, 600.0);
        r.library.prepare(a.clone()).unwrap();
        r.library.complete(&a).unwrap();
        r.library.prepare(b.clone()).unwrap();
        r.library.complete(&b).unwrap();

        let split = r
            .execute(&mut Task::SplitByMarkers {
                id: a.id.clone(),
                ranges: vec![0.0..0.5, 0.5..1.0],
                format: AudioFormat::Wav,
            })
            .unwrap();
        let TaskResult::Split { ids } = split else {
            panic!("应为 Split 结果")
        };
        assert_eq!(ids.len(), 2);
        for id in &ids {
            let f = r.library.preview_path(&r.find(id).unwrap()).unwrap();
            let dur = audio::duration(&f, false).unwrap();
            assert!(
                dur.as_secs_f32() > 0.9 && dur.as_secs_f32() < 1.1,
                "片段时长异常: {dur:?}"
            );
        }

        let merged = r
            .execute(&mut Task::BatchMerge {
                ids: vec![a.id.clone(), b.id.clone()],
                format: AudioFormat::Wav,
            })
            .unwrap();
        let TaskResult::Merged { id: mid } = merged else {
            panic!("应为 Merged")
        };
        let mpath = r.library.preview_path(&r.find(&mid).unwrap()).unwrap();
        let mdur = audio::duration(&mpath, false).unwrap();
        assert!(
            mdur.as_secs_f32() > 3.8 && mdur.as_secs_f32() < 4.2,
            "合并时长异常: {mdur:?}"
        );
        assert!(mpath.try_exists().unwrap());
        assert!(r.library.items().iter().any(|c| c.id == mid));

        let external = tmp.path().join("外部音频.wav");
        audio::render::write_pcm_wav(&vec![100i16; 48_000], &external).unwrap();
        let txt = tmp.path().join("说明.txt");
        fs::write(&txt, b"not audio").unwrap();
        let imported = r
            .execute(&mut Task::ImportAudio {
                files: vec![external.clone(), txt.clone()],
                format: AudioFormat::Wav,
            })
            .unwrap();
        let TaskResult::Imported { ids } = imported else {
            panic!("应为 Imported")
        };
        assert_eq!(ids.len(), 1);
        assert!(
            r.execute(&mut Task::ImportAudio {
                files: vec![txt],
                format: AudioFormat::Wav,
            })
            .is_err()
        );

        let out = tmp.path().join("导出副本.wav");
        r.execute(&mut Task::Export {
            selection: Selection {
                id: a.id.clone(),
                format: AudioFormat::Wav,
                audio: (0.25..0.75).into(),
            },
            destination: Some(out.clone()),
            preset: None,
            deliver: false,
            mode: CodexMode::Local,
            session: None,
            guard_token: 0,
            interrupted: Arc::new(AtomicBool::new(false)),
            expected_clipboard: 0,
        })
        .unwrap();
        assert!(out.try_exists().unwrap());
        assert!(
            r.execute(&mut Task::Export {
                selection: Selection {
                    id: a.id.clone(),
                    format: AudioFormat::Wav,
                    audio: (0.0..1.0).into(),
                },
                destination: Some(out.clone()),
                preset: None,
                deliver: false,
                mode: CodexMode::Local,
                session: None,
                guard_token: 0,
                interrupted: Arc::new(AtomicBool::new(false)),
                expected_clipboard: 0,
            })
            .is_err(),
            "目标文件已存在时绝不能覆盖"
        );
    }
}
