use std::cell::Cell;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use voice_drop::{
    audio,
    delivery::{self, DeliveryStatus, Session},
    input::Signal,
    model::{CodexMode, TalkMode},
    overlay::Phase,
    storage::{Clip, Library, Settings, remove_if_present},
};

const MIN_PRESS: Duration = Duration::from_millis(350);
const MIN_AUDIO: Duration = Duration::from_millis(300);
const TAIL: Duration = Duration::from_millis(200);

#[derive(Default)]
pub struct Control {
    stop: AtomicBool,
    stop_at: OnceLock<Instant>,
    cancelled: AtomicBool,
    short: AtomicBool,
    interrupted: AtomicBool,
    expected_clipboard: AtomicU32,
}

impl Control {
    pub fn for_retry() -> Self {
        Self {
            expected_clipboard: AtomicU32::new(delivery::clipboard_sequence()),
            ..Self::default()
        }
    }

    pub fn interrupt(&self) {
        self.interrupted.store(true, Ordering::Release);
        self.stop.store(true, Ordering::Release);
    }

    fn stopped_at(&self, now: Instant) -> bool {
        if self.stop.load(Ordering::Acquire) {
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
    waiting: Cell<bool>,
}

impl Capture {
    pub fn new(mode: TalkMode) -> Self {
        Self {
            control: Arc::default(),
            start: Instant::now(),
            mode,
            waiting: Cell::new(true),
        }
    }

    pub fn recording(&self) -> bool {
        !self.control.stopped_at(Instant::now())
    }

    pub fn handle(&self, signal: Signal) -> bool {
        match signal {
            Signal::Pressed(_) if self.mode == TalkMode::Toggle => self.finish(Instant::now()),
            Signal::Released if self.mode == TalkMode::Hold => self.finish(Instant::now()),
            Signal::Cancelled => self.cancel(),
            _ => return false,
        }
        true
    }

    pub fn finish(&self, now: Instant) {
        self.finish_with_sequence(now, delivery::clipboard_sequence());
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
            self.control.stop_at.get_or_init(|| now + TAIL);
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

pub type Feedback = (Phase, String);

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
    let mut max = 0.0f32;
    let mut first = true;
    let result = audio::record(
        settings.device_id.as_deref(),
        &source,
        || control.stopped_at(Instant::now()),
        |level| {
            if first {
                first = false;
                notify(Phase::Recording);
            }
            peak.fetch_max(level.to_bits(), Ordering::Relaxed);
            max = max.max(level);
        },
    );

    if control.cancelled.load(Ordering::Acquire) {
        remove_if_present(&source).context("已取消，临时文件清理失败。")?;
        return Ok((Phase::Cancel, "录音已取消".into()));
    }
    let duration = match result {
        Ok(duration) => duration,
        Err(error) => {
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
        remove_if_present(&source)?;
        return Ok((Phase::Cancel, "录音太短，已忽略".into()));
    }
    notify(Phase::Processing);
    library.track(clip.clone())?;
    let ready = library.prepare(clip)?;
    if control.interrupted.load(Ordering::Acquire) {
        return Ok((Phase::Warning, "录音已保留，可从托盘复制".into()));
    }
    if max < 0.0001 {
        return Ok((Phase::Warning, "没有检测到声音，已保留录音".into()));
    }
    match settings.codex_mode() {
        CodexMode::CopyOnly => deliver(library, ready, None, false, control),
        mode => deliver(library, ready, session, mode == CodexMode::Send, control),
    }
}

pub fn retry(library: &mut Library, clip: Clip, control: &Control) -> Result<Feedback> {
    let ready = library.prepare(clip)?;
    deliver(library, ready, None, false, control)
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
    use DeliveryStatus::*;
    if matches!(outcome.status, Copied | Attached | Submitted) {
        library.complete(&ready)?;
    }
    let phase = match outcome.status {
        Copied => Phase::Success,
        Attached if auto_send => Phase::Warning,
        Attached | Submitted => Phase::Attached,
        _ => Phase::Warning,
    };
    Ok((phase, outcome.message))
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
