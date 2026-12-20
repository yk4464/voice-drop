use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::Result;
use voice_drop::audio;

use crate::{Event, Queue};

const LIMIT: Duration = Duration::from_secs(10);

pub struct Monitor {
    pub stop: Arc<AtomicBool>,
    pub peak: Arc<AtomicU32>,
    pub start: Instant,
    pub worker: Option<JoinHandle<()>>,
}

impl Monitor {
    pub fn start(device: Option<String>, queue: Queue) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let peak = Arc::new(AtomicU32::new(0));
        let flag = stop.clone();
        let sample = peak.clone();
        let start = Instant::now();
        let worker = thread::Builder::new()
            .name("VoiceDrop.Level".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| {
                    audio::monitor(
                        device.as_deref(),
                        || flag.load(Ordering::Acquire) || start.elapsed() >= LIMIT,
                        |level| {
                            sample.fetch_max(level.to_bits(), Ordering::Relaxed);
                        },
                    )
                })
                .unwrap_or_else(|_| Err(anyhow::anyhow!("麦克风测试线程异常退出。")));
                queue.post(Event::MonitorDone(flag, result));
            })?;
        crate::tray::interrupt_on_lock(&stop);
        Ok(Self {
            stop,
            peak,
            start,
            worker: Some(worker),
        })
    }

    pub fn cancel(mut self) -> Option<JoinHandle<()>> {
        self.stop.store(true, Ordering::Release);
        self.worker.take()
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
