use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use std::time::{Duration, Instant};

use anyhow::Result;
use voice_drop::{
    audio::{self, LiveOpus, mixer},
    config::{DeliveryStrategy, ExportPreset, Marker},
    delivery::{self, Session, profiles::DeliveryPlan},
    input::{HotkeyAction, Signal},
    model::{CodexMode, TalkMode},
    overlay::Phase,
    storage::{Clip, Library, Settings},
};

pub const MIN_PRESS: Duration = Duration::from_millis(350);
pub const MIN_AUDIO: Duration = Duration::from_millis(300);
const TAIL: Duration = Duration::from_millis(200);

pub struct Control {
    pub stop: AtomicBool,
    pub stop_at: OnceLock<Instant>,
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

    /// 临时改道仅在本次录音有效：从当前生效模式出发依次切换另外三种模式，转完一圈回到默认模式。
    pub fn cycle_reroute(&self, base: CodexMode) -> CodexMode {
        let order = [
            CodexMode::Local,
            CodexMode::CopyOnly,
            CodexMode::Attach,
            CodexMode::Send,
        ];
        match self.reroute() {
            None => {
                let idx = order.iter().position(|m| *m == base).unwrap_or(0);
                let next = order[(idx + 1) % order.len()];
                self.set_reroute(Some(next));
                next
            }
            Some(cur) => {
                let idx = order.iter().position(|m| *m == cur).unwrap_or(0);
                let next = order[(idx + 1) % order.len()];
                if next == base {
                    self.set_reroute(None);
                    base
                } else {
                    self.set_reroute(Some(next));
                    next
                }
            }
        }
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

    pub fn mode(&self) -> TalkMode {
        self.mode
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

pub struct SegmentPiece {
    pub clip: Clip,
    pub opus: Option<LiveOpus>,
    pub duration: Duration,
    pub peak: f32,
    pub index: u32,
}

pub struct CaptureDone {
    pub job_id: u64,
    pub cancelled: bool,
    pub short: bool,
    pub interrupted: bool,
    pub limit_reached: bool,
    pub had_device_outage: bool,
    pub max_peak: f32,
    pub emitted_early: usize,
    pub final_segments: Vec<SegmentPiece>,
    pub open_studio: bool,
    pub local: bool,
    pub mode: CodexMode,
    pub plan: DeliveryPlan,
    pub session: Option<Session>,
    pub expected_clipboard: u32,
    pub preset: Option<ExportPreset>,
}

/// 在独立采集线程运行多音源采集：不触碰 `Library` 索引，只写 `Pending` 原始 WAV 并实时交接分段。
/// 正常结束时中间段已通过 `Event::CaptureSegment` 发出，最后一段在 `CaptureDone::final_segments` 返回；
/// 异常中断时剩余段同样通过 `Event::CaptureSegment` 兜底发出并返回 Err 供主线程提示，保证不丢音频。
pub fn run_capture(
    job_id: u64,
    pending_dir: &Path,
    settings: Settings,
    control: Arc<Control>,
    options: mixer::RecordOptions,
    plan: DeliveryPlan,
    session: Option<Session>,
    open_studio: bool,
    local: bool,
    preset: Option<ExportPreset>,
    peak: &Arc<AtomicU32>,
    queue: &crate::Queue,
) -> Result<CaptureDone> {
    let clips: Rc<RefCell<HashMap<u32, Clip>>> = Rc::new(RefCell::new(HashMap::new()));
    let timeline_ms = Rc::new(RefCell::new(0u32));
    let early_count = Rc::new(RefCell::new(0usize));
    let max_peak = Rc::new(RefCell::new(0.0f32));

    let clips_paths = clips.clone();
    let settings_paths = settings.clone();
    let plan_paths = plan.clone();
    let mut paths = move |index: u32| -> Result<PathBuf> {
        let mut clip = Clip::new(&settings_paths);
        clip.format = plan_paths.format;
        if !plan_paths.target_name.trim().is_empty() {
            clip.target_app = plan_paths.target_name.clone();
        }
        let path = pending_dir.join(format!("{}.wav", clip.id));
        clips_paths.borrow_mut().insert(index, clip);
        Ok(path)
    };

    let queue_seg = queue.clone();
    let control_seg = control.clone();
    let clips_seg = clips.clone();
    let timeline_seg = timeline_ms.clone();
    let early_seg = early_count.clone();
    let mut on_segment = move |seg: mixer::SegmentFile| -> Result<()> {
        let Some(clip) = clips_seg.borrow_mut().remove(&seg.index) else {
            return Ok(());
        };
        let start_ms = *timeline_seg.borrow();
        let dur_ms = seg.duration.as_millis() as u32;
        let end_ms = start_ms + dur_ms;
        *timeline_seg.borrow_mut() = end_ms;
        *early_seg.borrow_mut() += 1;
        let clip = attach_markers(clip, &control_seg, start_ms, end_ms, dur_ms);
        queue_seg.post(crate::Event::CaptureSegment {
            job_id,
            piece: SegmentPiece {
                clip,
                opus: seg.opus,
                duration: seg.duration,
                peak: seg.peak,
                index: seg.index,
            },
        });
        Ok(())
    };

    let queue_ev = queue.clone();
    let control_ev = control.clone();
    let timeline_ev = timeline_ms.clone();
    let max_ev = max_peak.clone();
    let mut on_event = move |ev: mixer::MixEvent| {
        match ev {
            mixer::MixEvent::Started => {
                control_ev.started.get_or_init(Instant::now);
                queue_ev.post(crate::Event::Progress(Phase::Recording));
            }
            mixer::MixEvent::Levels {
                mic_peak,
                system_peak,
                mixed_peak,
                silent,
                mic_online,
            } => {
                control_ev
                    .mic_level
                    .store(mic_peak.to_bits(), Ordering::Relaxed);
                control_ev
                    .sys_level
                    .store(system_peak.to_bits(), Ordering::Relaxed);
                control_ev
                    .level
                    .store(mixed_peak.to_bits(), Ordering::Relaxed);
                control_ev.silent.store(silent, Ordering::Release);
                control_ev.mic_online.store(mic_online, Ordering::Release);
                peak.fetch_max(mixed_peak.to_bits(), Ordering::Relaxed);
                let mut max = max_ev.borrow_mut();
                *max = max.max(mixed_peak);
            }
            mixer::MixEvent::DeviceInterrupted(msg) => {
                if let Ok(mut slot) = control_ev.device_notice.lock() {
                    *slot = Some(msg.clone());
                }
                control_ev.mic_online.store(false, Ordering::Release);
            }
            mixer::MixEvent::DeviceRestored(msg) => {
                if let Ok(mut slot) = control_ev.device_notice.lock() {
                    *slot = Some(msg.clone());
                }
                control_ev.mic_online.store(true, Ordering::Release);
            }
            mixer::MixEvent::LimitReached => {
                control_ev.limit_notice.store(true, Ordering::Release);
            }
            mixer::MixEvent::Restarted => {
                if let Ok(mut list) = control_ev.markers.lock() {
                    list.clear();
                }
                *timeline_ev.borrow_mut() = 0;
            }
        }
    };

    let result = mixer::record_sources(
        &mut paths,
        &options,
        &control.clock,
        || control.stopped_at(Instant::now()),
        &mut on_segment,
        &mut on_event,
    );

    let cancelled = control.cancelled.load(Ordering::Acquire);
    let interrupted = control.interrupted.load(Ordering::Acquire);
    if control.expected_clipboard.load(Ordering::Acquire) == 0 {
        control
            .expected_clipboard
            .store(delivery::clipboard_sequence(), Ordering::Release);
    }
    let expected_clipboard = control.expected_clipboard.load(Ordering::Acquire);

    let mut plan = plan;
    plan.mode = control.effective_mode(plan.mode);

    let mut final_segments = Vec::new();
    let had_device_outage;
    let mut limit_reached = control.limit_notice.load(Ordering::Acquire);
    match result {
        Ok(summary) => {
            had_device_outage = summary.had_device_outage;
            limit_reached |= summary.limit_reached;
            let total_final = summary.segments.len();
            let mut cursor_ms = *timeline_ms.borrow();
            let marks: Vec<u32> = control
                .markers
                .lock()
                .map(|l| l.clone())
                .unwrap_or_default();
            for (i, seg) in summary.segments.into_iter().enumerate() {
                let mut clip = clips
                    .borrow_mut()
                    .remove(&seg.index)
                    .unwrap_or_else(|| Clip::new(&settings));
                let dur_ms = seg.duration.as_millis() as u32;
                let end_ms = cursor_ms + dur_ms;
                clip.markers = markers_in_range(&marks, cursor_ms, end_ms, dur_ms, i + 1 == total_final);
                cursor_ms = end_ms;
                final_segments.push(SegmentPiece {
                    clip,
                    opus: seg.opus,
                    duration: seg.duration,
                    peak: seg.peak,
                    index: seg.index,
                });
            }
        }
        Err(e) => {
            // 异常路径 mixer 已把未封口段通过 on_segment 发出；此处清理残留的无效草稿。
            for (_, c) in clips.borrow().iter() {
                let p = pending_dir.join(format!("{}.wav", c.id));
                let _ = voice_drop::storage::remove_if_present(&p);
            }
            if cancelled || interrupted || early_count_for(&early_count) > 0 || control.clock.elapsed() >= MIN_AUDIO {
                return Ok(CaptureDone {
                    job_id,
                    cancelled: cancelled || interrupted,
                    short: false,
                    interrupted,
                    limit_reached,
                    had_device_outage: true,
                    max_peak: *max_peak.borrow(),
                    emitted_early: early_count_for(&early_count),
                    final_segments: Vec::new(),
                    open_studio,
                    local,
                    mode: plan.mode,
                    plan,
                    session,
                    expected_clipboard,
                    preset,
                });
            }
            return Err(e.context("录音采集中断，未能写入音频数据。"));
        }
    }

    Ok(CaptureDone {
        job_id,
        cancelled,
        short: control.short.load(Ordering::Acquire)
            || (early_count_for(&early_count) == 0
                && final_segments.iter().map(|s| s.duration).sum::<Duration>() < MIN_AUDIO),
        interrupted,
        limit_reached,
        had_device_outage,
        max_peak: *max_peak.borrow(),
        emitted_early: early_count_for(&early_count),
        final_segments,
        open_studio,
        local,
        mode: plan.mode,
        plan,
        session,
        expected_clipboard,
        preset,
    })
}

fn early_count_for(cell: &RefCell<usize>) -> usize {    *cell.borrow()
}

fn markers_in_range(
    marks_ms: &[u32],
    start_ms: u32,
    end_ms: u32,
    dur_ms: u32,
    include_tail: bool,
) -> Vec<Marker> {
    let dur_secs = (dur_ms as f64 / 1000.0).max(0.001);
    marks_ms
        .iter()
        .filter(|&&ms| {
            if include_tail {
                ms >= start_ms
            } else {
                ms >= start_ms && ms < end_ms
            }
        })
        .enumerate()
        .map(|(i, &ms)| {
            let rel = (ms.saturating_sub(start_ms) as f64 / 1000.0).min(dur_secs);
            Marker {
                id: format!("m{}_{}", start_ms + ms, i),
                position: rel,
                label: format!("标记 {}", i + 1),
            }
        })
        .collect()
}

fn attach_markers(
    mut clip: Clip,
    control: &Control,
    start_ms: u32,
    end_ms: u32,
    dur_ms: u32,
) -> Clip {
    let marks: Vec<u32> = control.markers.lock().map(|l| l.clone()).unwrap_or_default();
    clip.markers = markers_in_range(&marks, start_ms, end_ms, dur_ms, false);
    clip
}

pub fn retry(
    library: &mut Library,
    clip: Clip,
    mode: CodexMode,
    strategy: DeliveryStrategy,
    session: Option<Session>,
    interrupted: &Arc<AtomicBool>,
    sequence: u32,
) -> Result<Feedback> {
    let ready = library.prepare(clip)?;
    deliver_with_spec(
        library,
        &ready,
        session,
        &DeliverySpec { mode, strategy },
        interrupted,
        sequence,
    )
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

pub fn delivery_feedback(
    outcome: delivery::DeliveryResult,
    auto_send: bool,
    complete: impl FnOnce() -> Result<()>,
) -> Feedback {
    use voice_drop::delivery::DeliveryStatus::*;
    if matches!(outcome.status, Copied | Attached | Submitted)
        && let Err(error) = complete()
    {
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

    fn aged(mut c: Capture, ms: u64) -> Capture {
        c.start = Instant::now() - Duration::from_millis(ms);
        c
    }

    #[test]
    fn reroute_cycles_all_modes_and_returns_to_default() {
        for base in CodexMode::ALL {
            let c = Control::default();
            assert_eq!(c.effective_mode(base), base);
            let mut seen = Vec::new();
            for _ in 0..3 {
                seen.push(c.cycle_reroute(base));
            }
            for (i, m) in seen.iter().enumerate() {
                assert!(!seen[..i].contains(m), "改道模式不应重复: {seen:?}");
            }
            assert!(!seen.contains(&base));
            let back = c.cycle_reroute(base);
            assert_eq!(back, base);
            assert_eq!(c.reroute(), None);
            assert_eq!(c.effective_mode(base), base);
        }
    }

    #[test]
    fn marker_throttling_and_reroute_reset() {
        let c = Control::default();
        assert_eq!(c.add_marker(), 1);
        assert_eq!(c.add_marker(), 1, "150ms 内重复打标记被防抖忽略");
        c.set_reroute(Some(CodexMode::CopyOnly));
        assert_eq!(c.effective_mode(CodexMode::Attach), CodexMode::CopyOnly);
    }

    #[test]
    fn capture_short_press_vs_normal_finish_and_cancel() {
        let short = Capture::new(TalkMode::Hold);
        assert!(short.handle(Signal::Released));
        assert!(short.control.short.load(Ordering::Acquire));
        assert!(!short.recording());

        let normal = aged(Capture::new(TalkMode::Toggle), 600);
        assert!(normal.handle(Signal::Pressed(123)));
        assert!(!normal.control.short.load(Ordering::Acquire));
        assert!(normal.control.stop_at.get().is_some());

        let cancel = aged(Capture::new(TalkMode::Toggle), 600);
        cancel.cancel();
        assert!(!cancel.recording());
        assert!(cancel.control.cancelled.load(Ordering::Acquire));
    }

    #[test]
    fn studio_origin_action_handles_hold_release_and_toggle_press() {
        let hold = aged(
            Capture::with_origin(TalkMode::Hold, Some(HotkeyAction::RecordStudio)),
            500,
        );
        assert!(hold.handle(Signal::Action {
            action: HotkeyAction::RecordStudio,
            pressed: false,
            window: 0,
        }));
        assert!(hold.control.stop_at.get().is_some());

        let toggle = aged(
            Capture::with_origin(TalkMode::Toggle, Some(HotkeyAction::RecordMix)),
            500,
        );
        assert!(toggle.handle(Signal::Action {
            action: HotkeyAction::RecordMix,
            pressed: true,
            window: 0,
        }));
        assert!(toggle.control.stop_at.get().is_some());
    }
}
