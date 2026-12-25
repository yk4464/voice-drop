use std::cell::Cell;
use std::path::Path;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use voice_drop::{
    audio,
    config::{Marker, DeliveryStrategy},
    delivery::{self, Session, profiles::DeliveryPlan},
    input::{HotkeyAction, Signal},
    model::{AudioFormat, CodexMode, TalkMode},
    overlay::Phase,
    settings::Selection,
    storage::{Clip, Library, Settings, remove_if_present},
};

const MIN_PRESS: Duration = Duration::from_millis(350);
const MIN_AUDIO: Duration = Duration::from_millis(300);
const TAIL: Duration = Duration::from_millis(200);

pub struct Control {
    stop: AtomicBool,
    stop_at: OnceLock<Instant>,
    pub cancelled: AtomicBool,
    pub short: AtomicBool,
    pub interrupted: Arc<AtomicBool>,
    pub level: AtomicU32,
    pub mic_level: AtomicU32,
    pub sys_level: AtomicU32,
    pub silent: AtomicBool,
    pub mic_online: AtomicBool,
    pub limit_notice: AtomicBool,
    pub clock: Arc<audio::CaptureClock>,
    pub started: OnceLock<Instant>,
    pub expected_clipboard: AtomicU32,
    pub markers: Arc<Mutex<Vec<u32>>>,
    pub restart: Arc<AtomicBool>,
    reroute: Mutex<Option<CodexMode>>,
    pub device_notice: Mutex<Option<String>>,
}

impl Default for Control {
    fn default() -> Self {
        Self {
            stop: AtomicBool::new(false),
            stop_at: OnceLock::new(),
            cancelled: AtomicBool::new(false),
            short: AtomicBool::new(false),
            interrupted: Arc::new(AtomicBool::new(false)),
            level: AtomicU32::new(0),
            mic_level: AtomicU32::new(0),
            sys_level: AtomicU32::new(0),
            silent: AtomicBool::new(false),
            mic_online: AtomicBool::new(true),
            limit_notice: AtomicBool::new(false),
            clock: Arc::new(audio::CaptureClock::default()),
            started: OnceLock::new(),
            expected_clipboard: AtomicU32::new(0),
            markers: Arc::new(Mutex::new(Vec::new())),
            restart: Arc::new(AtomicBool::new(false)),
            reroute: Mutex::new(None),
            device_notice: Mutex::new(None),
        }
    }
}

impl Control {
    pub fn for_retry(sequence: u32) -> Self {
        Self {
            expected_clipboard: AtomicU32::new(sequence),
            ..Self::default()
        }
    }

    pub fn interrupt(&self) {
        self.interrupted.store(true, Ordering::Release);
        self.stop.store(true, Ordering::Release);
    }

    pub fn set_reroute(&self, mode: Option<CodexMode>) {
        if let Ok(mut slot) = self.reroute.lock() {
            *slot = mode;
        }
    }

    pub fn reroute(&self) -> Option<CodexMode> {
        self.reroute.lock().ok().and_then(|v| *v)
    }

    pub fn effective_mode(&self, base: CodexMode) -> CodexMode {
        self.reroute().unwrap_or(base)
    }

    pub fn cycle_reroute(&self, base: CodexMode) -> CodexMode {
        let current = self.effective_mode(base);
        let next = match current {
            CodexMode::Local => CodexMode::CopyOnly,
            CodexMode::CopyOnly => CodexMode::Attach,
            CodexMode::Attach => CodexMode::Send,
            CodexMode::Send => CodexMode::Local,
        };
        let next = if next == base && next != CodexMode::Local {
            CodexMode::Local
        } else {
            next
        };
        self.set_reroute(Some(next));
        next
    }

    pub fn add_marker(&self) -> usize {
        let ms = self.clock.elapsed().as_millis() as u32;
        if let Ok(mut list) = self.markers.lock() {
            if list.last().is_none_or(|last| ms.saturating_sub(*last) >= 150) {
                list.push(ms);
            }
            list.len()
        } else {
            0
        }
    }

    pub fn take_device_notice(&self) -> Option<String> {
        self.device_notice
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    pub fn stopped_at_public(&self, now: Instant) -> bool {
        self.stopped_at(now)
    }

    fn stopped_at(&self, now: Instant) -> bool {
        if self.stop.load(Ordering::Acquire) || self.interrupted.load(Ordering::Acquire) {
            return true;
        }
        if self.stop_at.get().is_some_and(|&deadline| now >= deadline) {
            self.stop.store(true, Ordering::Release);
            return true;
        }
        false
    }
}

pub struct Capture {
    pub control: Arc<Control>,
    start: Instant,
    mode: TalkMode,
    origin_action: Cell<Option<HotkeyAction>>,
    waiting: Cell<bool>,
}

impl Capture {
    pub fn new(mode: TalkMode) -> Self {
        Self::with_origin(mode, None)
    }

    pub fn with_origin(mode: TalkMode, origin: Option<HotkeyAction>) -> Self {
        Self {
            control: Arc::default(),
            start: Instant::now(),
            mode,
            origin_action: Cell::new(origin),
            waiting: Cell::new(true),
        }
    }

    pub fn origin(&self) -> Option<HotkeyAction> {
        self.origin_action.get()
    }

    pub fn recording(&self) -> bool {
        !self.control.stopped_at(Instant::now())
    }

    pub fn handle(&self, signal: Signal) -> bool {
        match signal {
            Signal::Pressed(_) if self.mode == TalkMode::Toggle && self.origin_action.get().is_none() => {
                self.finish(Instant::now())
            }
            Signal::Released if self.mode == TalkMode::Hold && self.origin_action.get().is_none() => {
                self.finish(Instant::now())
            }
            Signal::Cancelled => self.cancel(),
            Signal::Action { action, pressed, .. }
                if self.origin_action.get() == Some(action)
                    && matches!(action, HotkeyAction::RecordStudio | HotkeyAction::RecordMix) =>
            {
                match (self.mode, pressed) {
                    (TalkMode::Hold, false) => self.finish(Instant::now()),
                    (TalkMode::Toggle, true) => self.finish(Instant::now()),
                    _ => return true,
                }
            }
            _ => return false,
        }
        true
    }

    pub fn finish(&self, now: Instant) {
        self.finish_with_sequence(now, delivery::clipboard_sequence());
    }

    pub fn toggle_pause(&self) {
        if self.recording()
            && self.control.started.get().is_some()
            && self.control.stop_at.get().is_none()
        {
            self.control.clock.toggle();
        }
    }

    fn finish_with_sequence(&self, now: Instant, sequence: u32) {
        if self.control.stop_at.get().is_some() || !self.recording() {
            return;
        }
        if now.duration_since(self.start) < MIN_PRESS {
            self.control.short.store(true, Ordering::Release);
            self.control.stop.store(true, Ordering::Release);
        } else {
            // 从松键起保护用户的新复制，覆盖尾音采集和编码的整个等待期。
            self.control
                .expected_clipboard
                .store(sequence, Ordering::Release);
            self.control.stop_at.get_or_init(|| {
                if self.control.clock.paused() {
                    now
                } else {
                    now + TAIL
                }
            });
        }
    }

    pub fn cancel(&self) {
        if self.recording() {
            self.control.cancelled.store(true, Ordering::Release);
            self.control.stop.store(true, Ordering::Release);
        }
    }

    pub fn first_packet(&self) -> bool {
        self.waiting.set(false);
        self.recording() && self.control.stop_at.get().is_none()
    }

    // 只有开设备慢时才提示；松键后保留短尾音，期间仍允许取消。
    pub fn tick(&self, now: Instant) -> bool {
        if !self.control.stopped_at(now)
            && self.control.stop_at.get().is_none()
            && self.waiting.get()
            && now.duration_since(self.start) >= Duration::from_millis(240)
        {
            self.waiting.set(false);
            return true;
        }
        false
    }
}

#[derive(Debug)]
pub struct Feedback {
    pub phase: Phase,
    pub message: String,
    pub detail: Option<String>,
    pub review: Option<String>,
}

impl Feedback {
    pub fn new(phase: Phase, message: impl Into<String>) -> Self {
        Self {
            phase,
            message: message.into(),
            detail: None,
            review: None,
        }
    }
}

pub fn record(
    library: &mut Library,
    settings: &Settings,
    control: &Control,
    peak: &AtomicU32,
    session: Option<Session>,
    notify: impl Fn(Phase),
) -> Result<Feedback> {
    let clip = Clip::new(settings);
    let source = library.source(&clip);
    // 即使后台编码器无法启动，也先把这次录音完整写进 WAV。
    let mut opus = (clip.format == AudioFormat::Ogg).then(|| audio::LiveOpus::start(&source));
    let mut max = 0.0f32;
    let mut first = true;
    let result = audio::record_controlled(
        settings.device_id.as_deref(),
        &source,
        &control.clock,
        || control.stopped_at(Instant::now()),
        |level| {
            if let Some(Ok(encoder)) = &mut opus {
                encoder.advance(control.clock.elapsed());
            }
            if first {
                first = false;
                control.started.get_or_init(Instant::now);
                notify(Phase::Recording);
            }
            peak.fetch_max(level.to_bits(), Ordering::Relaxed);
            control.level.fetch_max(level.to_bits(), Ordering::Relaxed);
            max = max.max(level);
        },
    );

    if control.cancelled.load(Ordering::Acquire) {
        drop(opus);
        remove_if_present(&source).context("已取消，临时文件清理失败。")?;
        return Ok(Feedback::new(Phase::Cancel, "录音已取消"));
    }
    let duration = match result {
        Ok(duration) => duration,
        Err(error) => {
            drop(opus);
            if source.metadata().is_ok_and(|m| m.len() > 44) {
                library
                    .track(clip)
                    .with_context(|| format!("录音中断且无法登记。{error:#}"))?;
                return Err(error.context("录音中断，已保留原始文件。"));
            }
            remove_if_present(&source)
                .with_context(|| format!("录音失败且无法清理临时文件。{error:#}"))?;
            return Err(error.context("请检查麦克风、目录权限和磁盘空间。"));
        }
    };
    if control.short.load(Ordering::Acquire) || duration < MIN_AUDIO {
        drop(opus);
        remove_if_present(&source)?;
        return Ok(Feedback::new(Phase::Cancel, "录音太短，已忽略"));
    }
    notify(Phase::Processing);
    library.track(clip.clone())?;
    let opus = opus
        .transpose()
        .context("无法启动 Opus 编码，原始录音已保留，可从录音库重试。")?;
    let ready = library.prepare_recorded(clip, opus)?;
    if settings.codex_mode() == CodexMode::Local {
        return local_feedback(library, &ready, max);
    }
    if control.interrupted.load(Ordering::Acquire) {
        return Ok(Feedback::new(Phase::Warning, "录音已保留，可从托盘复制"));
    }
    if max < 0.0001 {
        return Ok(Feedback::new(Phase::Warning, "没有检测到声音，已保留录音"));
    }
    let mode = settings.codex_mode();
    deliver(
        library,
        ready,
        session.filter(|_| mode != CodexMode::CopyOnly),
        mode == CodexMode::Send,
        control,
    )
}

fn local_feedback(library: &mut Library, clip: &Clip, max: f32) -> Result<Feedback> {
    library
        .complete(clip)
        .context("录音已保存，但无法更新录音列表。")?;
    let mut feedback = if max < 0.0001 {
        Feedback::new(Phase::Warning, "已保存，未检测到声音")
    } else {
        Feedback::new(Phase::Success, "已保存到录音库")
    };
    feedback.review = Some(clip.id.clone());
    Ok(feedback)
}

pub fn retry(library: &mut Library, clip: Clip, control: &Control) -> Result<Feedback> {
    let ready = library.prepare(clip)?;
    deliver(library, ready, None, false, control)
}

pub fn export(
    library: &mut Library,
    settings: &Settings,
    clip: &Clip,
    selection: Selection,
    destination: Option<&Path>,
    control: &Control,
) -> Result<Feedback> {
    let cancelled = || control.interrupted.load(Ordering::Acquire);
    let whole = selection.audio.unchanged();
    let format = selection.format;
    let unchanged = whole && !clip.pending && clip.format == format;
    let save = || -> Result<Feedback> {
        if cancelled() {
            return Ok(Feedback::new(Phase::Cancel, "导出已取消"));
        }
        if let Some(destination) = destination {
            library.export_range(clip, destination, format, selection.audio, cancelled)?;
            return Ok(Feedback::new(Phase::Success, "录音副本已保存"));
        }
        let ready = if unchanged {
            library.prepare(clip.clone())?
        } else {
            library.create_fragment(clip, settings, format, selection.audio, cancelled)?
        };
        deliver(library, ready, None, false, control)
    };
    match save() {
        Err(e) if e.is::<audio::ExportCancelled>() => {
            Ok(Feedback::new(Phase::Cancel, "导出已取消"))
        }
        other => other,
    }
}

fn deliver(
    library: &mut Library,
    ready: Clip,
    session: Option<Session>,
    auto_send: bool,
    control: &Control,
) -> Result<Feedback> {
    let outcome = delivery::deliver(
        &ready.file(),
        session,
        auto_send,
        &control.interrupted,
        control.expected_clipboard.load(Ordering::Acquire),
    )?;
    Ok(delivery_feedback(outcome, auto_send, || {
        library.complete(&ready)
    }))
}

#[derive(Clone, Debug)]
pub struct DeliverySpec {
    pub mode: CodexMode,
    pub strategy: DeliveryStrategy,
}

pub fn deliver_with_spec(
    library: &mut Library,
    ready: &Clip,
    session: Option<Session>,
    spec: &DeliverySpec,
    interrupted: &Arc<AtomicBool>,
    sequence: u32,
) -> Result<Feedback> {
    let outcome = delivery::deliver_routed(
        &ready.file(),
        session,
        spec.mode,
        spec.strategy,
        interrupted,
        sequence,
    )?;
    let auto_send = spec.mode == CodexMode::Send;
    Ok(delivery_feedback(outcome, auto_send, || {
        library.complete(ready)
    }))
}

pub fn apply_naming(library: &mut Library, clip_id: &str, settings: &Settings, app: &str) -> Result<()> {
    let template = settings.library_prefs.naming_template.trim();
    if template.is_empty() || template == "{label}" {
        return Ok(());
    }
    let Some(clip) = library.items().iter().find(|c| c.id == clip_id).cloned() else {
        return Ok(());
    };
    let label = clip.label();
    let rendered = voice_drop::library2::render_name(
        template,
        &clip.created_utc,
        app,
        clip.format,
        &label,
        &clip.id,
    );
    if !rendered.is_empty() && rendered != clip.title {
        library.set_title(clip_id, &rendered)?;
    }
    Ok(())
}

pub(crate) fn delivery_feedback(
    outcome: delivery::DeliveryResult,
    auto_send: bool,
    complete: impl FnOnce() -> Result<()>,
) -> Feedback {
    use voice_drop::delivery::DeliveryStatus::*;
    if matches!(outcome.status, Copied | Attached | Submitted)
        && let Err(error) = complete()
    {
        // 外部投递已经生效，索引写入失败不能引导用户重复提交。
        let label = match outcome.status {
            Submitted => "已提交，请勿重复发送",
            Attached => "已附加，请检查草稿",
            _ => "已复制，录音状态未保存",
        };
        return Feedback {
            phase: Phase::Warning,
            message: label.into(),
            detail: Some(format!("{label}。录音列表状态未更新。\n{error:#}")),
            review: None,
        };
    }
    let phase = match outcome.status {
        Copied => Phase::Success,
        Attached | Submitted if outcome.restore_error.is_some() => Phase::Warning,
        Attached if auto_send => Phase::Warning,
        Attached | Submitted => Phase::Attached,
        _ => Phase::Warning,
    };
    Feedback {
        phase,
        review: None,
        detail: outcome
            .restore_error
            .map(|error| format!("{}。\n{error}", outcome.message)),
        message: outcome.message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finishing_a_paused_recording_needs_no_tail_and_never_restarts_input() {
        let c = Capture::new(TalkMode::Toggle);
        c.toggle_pause();
        assert!(!c.control.clock.paused());
        c.control.started.get_or_init(Instant::now);
        c.toggle_pause();
        assert!(c.control.clock.paused() && c.recording());
        c.toggle_pause();
        assert!(!c.control.clock.paused());
        c.toggle_pause();
        let now = c.start + MIN_PRESS;
        c.finish_with_sequence(now, 42);
        c.toggle_pause();
        assert!(c.control.clock.paused());
        assert!(c.control.stopped_at(now));
        assert_eq!(c.control.expected_clipboard.load(Ordering::Acquire), 42);
    }

    #[test]
    fn tap_short_and_normal_release() {
        let tap = Capture::new(TalkMode::Hold);
        tap.finish_with_sequence(tap.start + MIN_PRESS - Duration::from_millis(1), 42);
        assert!(!tap.recording() && tap.control.short.load(Ordering::Acquire));
        assert_eq!(tap.control.expected_clipboard.load(Ordering::Acquire), 0);
        let capture = Capture::new(TalkMode::Hold);
        assert!(capture.first_packet());
        let end = capture.start + MIN_PRESS;
        capture.finish_with_sequence(end, 42);
        capture.finish_with_sequence(end + Duration::from_millis(80), 43);
        assert!(!capture.tick(end + TAIL - Duration::from_millis(1)));
        assert!(capture.recording());
        assert!(!capture.tick(end + TAIL));
        assert!(!capture.recording());
        assert!(!capture.control.short.load(Ordering::Acquire));
        assert_eq!(
            capture.control.expected_clipboard.load(Ordering::Acquire),
            42
        );
    }

    #[test]
    fn audio_thread_honours_release_without_a_window_tick() {
        for (mode, ignored, finish) in [
            (TalkMode::Hold, Signal::Pressed(1), Signal::Released),
            (TalkMode::Toggle, Signal::Released, Signal::Pressed(1)),
        ] {
            let mut capture = Capture::new(mode);
            capture.start = Instant::now() - MIN_PRESS;
            assert!(!capture.handle(ignored));
            assert!(capture.control.stop_at.get().is_none());
            assert!(capture.handle(finish));
            let control = capture.control.clone();
            std::thread::spawn(move || {
                let deadline = *control.stop_at.get().unwrap();
                assert!(!control.stopped_at(deadline - Duration::from_millis(1)));
                assert!(control.stopped_at(deadline));
            })
            .join()
            .unwrap();
            assert!(!capture.recording());
            assert!(!capture.control.cancelled.load(Ordering::Acquire));
        }
        let cancelled = Capture::new(TalkMode::Toggle);
        assert!(cancelled.handle(Signal::Cancelled));
        assert!(cancelled.control.cancelled.load(Ordering::Acquire));
        assert!(!cancelled.recording());
    }

    #[test]
    fn slow_start_and_interrupt_are_distinct_from_cancellation() {
        let c = Capture::new(TalkMode::Hold);
        assert!(!c.tick(c.start + Duration::from_millis(239)));
        assert!(c.tick(c.start + Duration::from_millis(240)));
        assert!(!c.tick(c.start + Duration::from_millis(260)));
        assert!(c.first_packet());
        c.finish_with_sequence(c.start + MIN_PRESS, 42);
        c.cancel();
        assert!(!c.recording() && c.control.cancelled.load(Ordering::Acquire));
        let interrupted = Capture::new(TalkMode::Hold);
        interrupted.control.interrupt();
        assert!(!interrupted.first_packet());
        assert!(!interrupted.control.cancelled.load(Ordering::Acquire));
    }

    #[test]
    fn delivery_is_not_repeated_or_reported_as_failed_when_the_ledger_is_busy() {
        use voice_drop::delivery::DeliveryStatus::*;
        for (status, expected) in [
            (Copied, "已复制"),
            (Attached, "已附加"),
            (Submitted, "勿重复发送"),
        ] {
            let result = delivery_feedback(
                delivery::DeliveryResult {
                    status,
                    message: expected.into(),
                    clipboard_restored: true,
                    restore_error: None,
                },
                true,
                || anyhow::bail!("索引被占用"),
            );
            assert_eq!(result.phase, Phase::Warning);
            assert!(result.message.contains(expected));
            assert!(result.detail.unwrap().contains("索引被占用"));
        }
        for status in [SubmitRequested, Unconfirmed, Failed] {
            let result = delivery_feedback(
                delivery::DeliveryResult {
                    status,
                    message: "请检查".into(),
                    clipboard_restored: false,
                    restore_error: None,
                },
                true,
                || panic!("状态不明时不能标记为已完成"),
            );
            assert_eq!(result.phase, Phase::Warning);
        }
    }
}
