use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use voice_drop::{
    audio,
    delivery::{self, DeliveryStatus, Session},
    model::CodexMode,
    overlay::Phase,
    storage::{Clip, Library, Settings, remove_if_present},
};

const MIN_PRESS: Duration = Duration::from_millis(350);
const MIN_AUDIO: Duration = Duration::from_millis(300);
const TAIL: Duration = Duration::from_millis(200);

#[derive(Default)]
pub struct Control {
    stop: AtomicBool,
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

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
}

pub struct Capture {
    pub control: Arc<Control>,
    start: Instant,
    stop_at: Option<Instant>,
    waiting: bool,
}

impl Capture {
    pub fn new() -> Self {
        Self {
            control: Arc::default(),
            start: Instant::now(),
            stop_at: None,
            waiting: true,
        }
    }

    pub fn recording(&self) -> bool {
        !self.control.stopped()
    }

    pub fn finish(&mut self, now: Instant) {
        self.finish_with_sequence(now, delivery::clipboard_sequence());
    }

    fn finish_with_sequence(&mut self, now: Instant, sequence: u32) {
        if self.stop_at.is_some() || !self.recording() {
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
            self.stop_at = Some(now + TAIL);
        }
    }

    pub fn cancel(&mut self) {
        if self.recording() {
            self.control.cancelled.store(true, Ordering::Release);
            self.control.stop.store(true, Ordering::Release);
        }
    }

    pub fn first_packet(&mut self) -> bool {
        self.waiting = false;
        self.recording() && self.stop_at.is_none()
    }

    // 只有开设备慢时才提示；松键后保留短尾音，期间仍允许取消。
    pub fn tick(&mut self, now: Instant) -> bool {
        if let Some(deadline) = self.stop_at {
            if now >= deadline {
                self.control.stop.store(true, Ordering::Release);
            }
        } else if self.waiting
            && self.recording()
            && now.duration_since(self.start) >= Duration::from_millis(240)
        {
            self.waiting = false;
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
        &control.stop,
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
        let mut tap = Capture::new();
        tap.finish_with_sequence(tap.start + MIN_PRESS - Duration::from_millis(1), 42);
        assert!(!tap.recording() && tap.control.short.load(Ordering::Acquire));
        assert_eq!(tap.control.expected_clipboard.load(Ordering::Acquire), 0);
        let mut capture = Capture::new();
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
    fn slow_start_and_interrupt_are_distinct_from_cancellation() {
        let mut c = Capture::new();
        assert!(!c.tick(c.start + Duration::from_millis(239)));
        assert!(c.tick(c.start + Duration::from_millis(240)));
        assert!(!c.tick(c.start + Duration::from_millis(260)));
        assert!(c.first_packet());
        c.finish_with_sequence(c.start + MIN_PRESS, 42);
        c.cancel();
        assert!(!c.recording() && c.control.cancelled.load(Ordering::Acquire));
        let mut interrupted = Capture::new();
        interrupted.control.interrupt();
        assert!(!interrupted.first_packet());
        assert!(!interrupted.control.cancelled.load(Ordering::Acquire));
    }
}
