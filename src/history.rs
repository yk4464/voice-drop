use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Sender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use anyhow::{Context, Result};
use voice_drop::{
    audio::{self, PlaybackCommand, Progress},
    settings::{HistoryRow, SettingsWindow},
    storage::{Clip, Library},
};

use crate::{Event, Queue};

const LIMIT: usize = 80;

pub enum Update {
    Rows(u64, Vec<HistoryRow>, bool),
    Length(u64, usize, Result<Duration>),
    Position(u64, Progress),
    Ended(u64, Result<()>),
}

struct Playing {
    id: String,
    commands: Sender<PlaybackCommand>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Playing {
    fn drop(&mut self) {
        // 通道断开后接收端还会读到已经排队的定位命令，停止试听必须优先于这些命令。
        self.cancelled.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub struct History {
    scan: Arc<AtomicU64>,
    serial: u64,
    playing: Option<Playing>,
    worker: Option<JoinHandle<()>>,
}

impl History {
    pub fn refresh(&self, library: &Library, queue: &Queue) -> Result<()> {
        let scan = self.scan.clone();
        let generation = scan.fetch_add(1, Ordering::Relaxed) + 1;
        let library = library.clone();
        let queue = queue.clone();
        thread::Builder::new()
            .name("VoiceDrop.History".into())
            .spawn(move || {
                let current = || scan.load(Ordering::Relaxed) == generation;
                let (rows, unavailable) = rows(&library, current);
                if !current() {
                    return;
                }
                let files: Vec<_> = rows.iter().map(|r| (r.path.clone(), r.original)).collect();
                queue.post(Event::History(Update::Rows(generation, rows, unavailable)));
                for (index, (path, original)) in files.into_iter().enumerate() {
                    if !current() {
                        return;
                    }
                    let length = audio::duration(&path, original);
                    queue.post(Event::History(Update::Length(generation, index, length)));
                }
            })?;
        Ok(())
    }

    pub fn update(&mut self, event: Update, window: &mut SettingsWindow) -> Result<()> {
        let generation = self.scan.load(Ordering::Relaxed);
        match event {
            Update::Rows(serial, rows, unavailable) if serial == generation => {
                window.set_history(rows, unavailable);
            }
            Update::Length(serial, index, result) if serial == generation => {
                window.set_duration(index, result);
            }
            Update::Position(serial, progress) if serial == self.serial => {
                if let Some(active) = &self.playing {
                    window.set_progress(&active.id, progress);
                }
            }
            Update::Ended(serial, result) if serial == self.serial => {
                self.stop(window);
                result.context("试听失败。")?;
            }
            _ => {}
        }
        Ok(())
    }

    pub fn playing(&self) -> bool {
        self.playing.is_some()
    }

    pub fn stop(&mut self, window: &mut SettingsWindow) {
        if self.playing.take().is_some() {
            self.serial += 1;
            window.stop_preview();
        }
    }

    pub fn leave(&mut self, window: &mut SettingsWindow) {
        self.scan.fetch_add(1, Ordering::Relaxed);
        self.stop(window);
    }

    // 等待旧设备释放的工作留在音频线程，设置窗口和快捷键仍可响应。
    pub fn before_job(&mut self, window: &mut SettingsWindow) -> Option<JoinHandle<()>> {
        self.leave(window);
        self.worker.take()
    }

    pub fn play(
        &mut self,
        id: String,
        library: &Library,
        window: &mut SettingsWindow,
        queue: &Queue,
    ) -> Result<()> {
        if let Some(active) = &self.playing
            && active.id == id
            && active.commands.send(PlaybackCommand::Toggle).is_ok()
        {
            return Ok(());
        }
        self.stop(window);
        let file = library.open_recording(find(library, &id)?)?;
        let old = self.worker.take();
        self.serial += 1;
        let serial = self.serial;
        let queue = queue.clone();
        let (commands, receiver) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        crate::tray::interrupt_on_lock(&cancelled);
        let stop = cancelled.clone();
        self.worker = Some(
            thread::Builder::new()
                .name("VoiceDrop.Preview".into())
                .spawn(move || {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        finish(old)?;
                        audio::play(&file.path, file.original, &receiver, &stop, |progress| {
                            queue.post(Event::History(Update::Position(serial, progress)));
                        })
                    }))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("播放线程异常退出。")));
                    drop(file);
                    queue.post(Event::History(Update::Ended(serial, result)));
                })?,
        );
        window.set_progress(&id, Progress::default());
        self.playing = Some(Playing {
            id,
            commands,
            cancelled,
        });
        Ok(())
    }

    pub fn seek(&self, id: &str, fraction: f32) {
        if let Some(active) = &self.playing
            && active.id == id
        {
            let _ = active.commands.send(PlaybackCommand::Seek(fraction));
        }
    }
}

impl Drop for History {
    fn drop(&mut self) {
        self.scan.fetch_add(1, Ordering::Relaxed);
        self.playing = None;
        let _ = finish(self.worker.take());
    }
}

pub fn finish(worker: Option<JoinHandle<()>>) -> Result<()> {
    if let Some(worker) = worker {
        worker
            .join()
            .map_err(|_| anyhow::anyhow!("等待试听结束时播放线程异常退出。"))?;
    }
    Ok(())
}

pub fn find<'a>(library: &'a Library, id: &str) -> Result<&'a Clip> {
    library
        .items()
        .iter()
        .find(|clip| clip.id == id)
        .context("找不到这条录音。")
}

fn rows(library: &Library, current: impl Fn() -> bool) -> (Vec<HistoryRow>, bool) {
    // 索引已按录制时间排序，分两遍读取使待重试的录音始终靠前。
    let mut unavailable = false;
    let rows = [true, false]
        .into_iter()
        .flat_map(|pending| {
            library
                .items()
                .iter()
                .filter(move |clip| clip.pending == pending)
        })
        .take_while(|_| current())
        .filter_map(|clip| {
            let Ok(file) = library.open_recording(clip) else {
                unavailable = true;
                return None;
            };
            Some(HistoryRow {
                id: clip.id.clone(),
                label: clip.label(),
                path: file.path,
                original: file.original,
                pending: clip.pending,
                bytes: file.bytes,
                duration: None,
            })
        })
        .take(LIMIT)
        .collect();
    (rows, unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::windows::fs::OpenOptionsExt, sync::mpsc::Receiver};
    use voice_drop::{model::AudioFormat, storage::Settings};

    fn silence(library: &mut Library, settings: &Settings) -> Result<Clip> {
        let clip = Clip::new(settings);
        let mut data = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data\0\0\0\0".to_vec();
        let bytes = 192_000u32;
        data[4..8].copy_from_slice(&(bytes + 36).to_le_bytes());
        data[40..44].copy_from_slice(&bytes.to_le_bytes());
        data.resize(44 + bytes as usize, 0);
        fs::write(library.source(&clip), data)?;
        library.track(clip.clone())?;
        Ok(clip)
    }

    fn updates() -> (Queue, Receiver<Event>) {
        let (sender, events) = mpsc::channel();
        (Queue { sender, hwnd: 0 }, events)
    }

    fn receive(events: &Receiver<Event>) -> Result<Update> {
        let Event::History(update) = events.recv_timeout(Duration::from_secs(5))? else {
            panic!("收到与录音列表无关的事件");
        };
        Ok(update)
    }

    #[test]
    fn history_scans_prioritize_pending_and_report_unavailable_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut library = Library::load(dir.path())?;
        let mut settings = Settings::load(dir.path())?;
        settings.format = AudioFormat::Ogg;
        let pending = silence(&mut library, &settings)?;
        let clip = silence(&mut library, &settings)?;
        let ready = library.prepare(clip)?;
        library.complete(&ready)?;
        let changed = silence(&mut library, &settings)?;
        fs::write(library.source(&changed), b"changed")?;
        let (queue, events) = updates();
        let history = History::default();
        history.refresh(&library, &queue)?;
        let Update::Rows(scan, rows, true) = receive(&events)? else {
            panic!("未提示被替换的录音");
        };
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, pending.id);
        assert!(rows[0].pending && rows[0].original);
        assert_eq!(rows[0].bytes, 192_044);
        assert_eq!(rows[1].id, ready.id);
        assert!(!rows[1].pending && !rows[1].original);
        for index in 0..2 {
            let Update::Length(current, row, duration) = receive(&events)? else {
                panic!("没有读到时长");
            };
            assert_eq!((current, row), (scan, index));
            assert_eq!(duration?, Duration::from_secs(2));
        }
        Ok(())
    }

    #[test]
    #[ignore = "需要 Windows 默认播放设备，依次试听两条全静音录音"]
    fn replacing_playback_and_starting_a_job_release_all_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut library = Library::load(dir.path())?;
        let mut settings = Settings::load(dir.path())?;
        settings.format = AudioFormat::M4a;
        let pending = silence(&mut library, &settings)?;
        let other = silence(&mut library, &settings)?;
        let ready = library.prepare(other)?;
        let mut history = History::default();
        let (queue, events) = updates();
        let mut window = SettingsWindow::new(|_| {})?;
        let (listing, unavailable) = rows(&library, || true);
        window.set_history(listing, unavailable);
        history.play(pending.id.clone(), &library, &mut window, &queue)?;
        let first = history.serial;
        loop {
            let event = receive(&events)?;
            let started = matches!(&event, Update::Position(_, p) if !p.position.is_zero());
            history.update(event, &mut window)?;
            assert!(history.playing());
            if started {
                break;
            }
        }
        history.play(ready.id.clone(), &library, &mut window, &queue)?;
        let second = history.serial;
        assert_ne!(first, second);
        let mut first_ended = false;
        loop {
            let event = receive(&events)?;
            first_ended |= matches!(&event, Update::Ended(serial, Ok(())) if *serial == first);
            let started = matches!(&event, Update::Position(serial, p) if *serial == second && !p.position.is_zero());
            history.update(event, &mut window)?;
            assert!(history.playing());
            if first_ended && started {
                break;
            }
        }
        history.play(ready.id.clone(), &library, &mut window, &queue)?;
        history.seek(&ready.id, 0.5);
        loop {
            let event = receive(&events)?;
            let sought = matches!(&event, Update::Position(_, p) if p.paused && p.position >= Duration::from_millis(900));
            history.update(event, &mut window)?;
            assert!(history.playing());
            if sought {
                break;
            }
        }
        finish(history.before_job(&mut window))?;
        assert!(!history.playing());
        for path in [library.source(&pending), ready.file()] {
            fs::File::options().read(true).share_mode(0).open(path)?;
        }
        Ok(())
    }
}
