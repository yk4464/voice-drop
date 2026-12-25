use std::{
    collections::{HashMap, HashSet},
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

pub enum Update {
    Rows(u64, Vec<HistoryRow>, bool),
    Length(u64, usize, Result<Duration>),
    Position(u64, Progress),
    Ended(u64, Result<()>),
    Wave(u64, String, Result<(Duration, Vec<f32>)>),
}

struct Playing {
    id: String,
    range: audio::Excerpt,
    loop_range: bool,
    speed: u32,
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
    inspect: Option<Sender<Vec<usize>>>,
    edits: HashMap<String, (String, bool)>,
    wave: Arc<AtomicU64>,
    readers: Vec<JoinHandle<()>>,
    serial: u64,
    playing: Option<Playing>,
    worker: Option<JoinHandle<()>>,
}

impl History {
    pub fn refresh(&mut self, library: &Library, queue: &Queue) -> Result<()> {
        self.edits.clear();
        let scan = self.scan.clone();
        let generation = scan.fetch_add(1, Ordering::Relaxed) + 1;
        let library = library.clone();
        let queue = queue.clone();
        let (inspect, requests) = mpsc::channel::<Vec<usize>>();
        self.inspect = Some(inspect);
        self.readers.retain(|r| !r.is_finished());
        let worker = thread::Builder::new()
            .name("VoiceDrop.History".into())
            .spawn(move || {
                let current = || scan.load(Ordering::Relaxed) == generation;
                let (rows, unavailable) = rows(&library, current);
                if !current() {
                    return;
                }
                let files: Vec<_> = rows.iter().map(|r| r.id.clone()).collect();
                queue.post(Event::History(Update::Rows(generation, rows, unavailable)));
                // 只打开可见行附近的解码器，滚动时优先处理最新窗口。
                let mut visited = HashSet::new();
                let mut pending = (0..files.len().min(12)).rev().collect::<Vec<_>>();
                while current() {
                    if let Some(latest) = requests.try_iter().last() {
                        pending = latest.into_iter().rev().collect();
                    }
                    let Some(index) = pending.pop() else {
                        let Ok(next) = requests.recv() else { break };
                        pending = next.into_iter().rev().collect();
                        continue;
                    };
                    let Some(id) = files.get(index) else { continue };
                    if !visited.insert(index) {
                        continue;
                    }
                    let length = (|| {
                        let file = library.open_recording(find(&library, id)?)?;
                        audio::duration(&file.path, file.original)
                    })();
                    queue.post(Event::History(Update::Length(generation, index, length)));
                }
            })?;
        self.readers.push(worker);
        Ok(())
    }

    pub fn inspect(&self, indices: Vec<usize>) {
        if let Some(tx) = &self.inspect {
            let _ = tx.send(indices);
        }
    }

    pub fn edited(&mut self, clip: &Clip) {
        self.edits
            .insert(clip.id.clone(), (clip.title.clone(), clip.favorite));
    }

    pub fn waveform(&mut self, id: Option<String>, library: &Library, queue: &Queue) -> Result<()> {
        let token = self.wave.clone();
        let generation = token.fetch_add(1, Ordering::Relaxed) + 1;
        let Some(id) = id else { return Ok(()) };
        let file = library.open_recording(find(library, &id)?)?;
        let queue = queue.clone();
        self.readers.retain(|r| !r.is_finished());
        let worker = thread::Builder::new()
            .name("VoiceDrop.Waveform".into())
            .spawn(move || {
                let stopped = || token.load(Ordering::Relaxed) != generation;
                let result = (|| {
                    let duration = audio::duration(&file.path, file.original)?;
                    let peaks = audio::waveform(&file.path, file.original, 4096, stopped)?;
                    Ok((duration, peaks))
                })();
                drop(file);
                if !stopped() {
                    queue.post(Event::History(Update::Wave(generation, id, result)));
                }
            })?;
        self.readers.push(worker);
        Ok(())
    }

    pub fn update(&mut self, event: Update, window: &mut SettingsWindow) -> Result<()> {
        let generation = self.scan.load(Ordering::Relaxed);
        match event {
            Update::Rows(serial, mut rows, unavailable) if serial == generation => {
                // 扫描用的索引快照可能比用户刚保存的标题和收藏更旧。
                for row in &mut rows {
                    if let Some((title, favorite)) = self.edits.remove(&row.id) {
                        row.title = title;
                        row.favorite = favorite;
                    }
                }
                window.set_history(rows, unavailable);
            }
            Update::Length(serial, index, result) if serial == generation => {
                window.set_duration(index, result);
            }
            Update::Wave(serial, id, result) if serial == self.wave.load(Ordering::Relaxed) => {
                window.set_waveform(&id, result);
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
        self.edits.clear();
        self.scan.fetch_add(1, Ordering::Relaxed);
        self.wave.fetch_add(1, Ordering::Relaxed);
        self.inspect = None;
        self.stop(window);
    }

    // 等待旧设备释放的工作留在音频线程，设置窗口和快捷键仍可响应。
    pub fn before_record(&mut self, window: &mut SettingsWindow) -> Vec<JoinHandle<()>> {
        self.leave(window);
        // 新录音不会改动已登记的旧文件。只等待播放设备停止，避免慢盘扫描吃掉首字。
        self.readers.retain(|reader| !reader.is_finished());
        self.worker.take().into_iter().collect()
    }

    pub fn before_job(&mut self, window: &mut SettingsWindow) -> Vec<JoinHandle<()>> {
        self.leave(window);
        let mut workers = std::mem::take(&mut self.readers);
        workers.extend(self.worker.take());
        workers
    }

    pub fn play(
        &mut self,
        id: String,
        library: &Library,
        window: &mut SettingsWindow,
        queue: &Queue,
    ) -> Result<()> {
        self.play_range(id, (0.0..1.0).into(), library, window, queue)
    }

    pub fn play_range(
        &mut self,
        id: String,
        range: audio::Excerpt,
        library: &Library,
        window: &mut SettingsWindow,
        queue: &Queue,
    ) -> Result<()> {
        self.play_studio(id, range, false, 1.0, library, window, queue)
    }

    pub fn play_studio(
        &mut self,
        id: String,
        range: audio::Excerpt,
        loop_range: bool,
        speed: f32,
        library: &Library,
        window: &mut SettingsWindow,
        queue: &Queue,
    ) -> Result<()> {
        let speed = if speed.is_finite() { speed.clamp(0.5, 2.0) } else { 1.0 };
        if let Some(active) = &self.playing
            && active.id == id
            && active.range == range
            && active.loop_range == loop_range
            && active.speed == speed.to_bits()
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
        let selection = range.clone();
        self.worker = Some(
            thread::Builder::new()
                .name("VoiceDrop.Preview".into())
                .spawn(move || {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        finish(old)?;
                        audio::play_with_options(
                            &file.path,
                            file.original,
                            selection,
                            loop_range,
                            speed,
                            &receiver,
                            &stop,
                            |progress| {
                                queue.post(Event::History(Update::Position(serial, progress)));
                            },
                        )
                    }))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("播放线程异常退出。")));
                    drop(file);
                    queue.post(Event::History(Update::Ended(serial, result)));
                })?,
        );
        window.set_progress(&id, Progress::default());
        self.playing = Some(Playing {
            id,
            range,
            loop_range,
            speed: speed.to_bits(),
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
        self.wave.fetch_add(1, Ordering::Relaxed);
        self.inspect = None;
        self.playing = None;
        let _ = finish(self.worker.take());
        let _ = finish(self.readers.drain(..));
    }
}

pub fn finish(workers: impl IntoIterator<Item = JoinHandle<()>>) -> Result<()> {
    for worker in workers {
        worker
            .join()
            .map_err(|_| anyhow::anyhow!("等待音频设备或录音文件释放时线程异常退出。"))?;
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
    // 普通列表中待重试录音靠前；回收站条目排在最后并通过 deleted_at 交给界面筛选。
    let mut ordered: Vec<&Clip> = library.items().iter().collect();
    ordered.sort_by(|a, b| {
        let group = |c: &Clip| {
            if c.deleted_at.is_some() {
                2
            } else if c.pending {
                0
            } else {
                1
            }
        };
        group(a)
            .cmp(&group(b))
            .then_with(|| b.created_utc.cmp(&a.created_utc))
    });
    let mut unavailable = false;
    let rows = ordered
        .into_iter()
        .take_while(|_| current())
        .filter_map(|clip| {
            let Ok(file) = library.open_recording(clip) else {
                if clip.deleted_at.is_none() {
                    unavailable = true;
                }
                return None;
            };
            Some(HistoryRow {
                id: clip.id.clone(),
                label: clip.label(),
                title: clip.title.clone(),
                favorite: clip.favorite,
                format: if file.original {
                    voice_drop::model::AudioFormat::Wav
                } else {
                    clip.format
                },
                path: file.path,
                original: file.original,
                pending: clip.pending,
                bytes: file.bytes,
                duration: None,
                tags: clip.tags.clone(),
                note: clip.note.clone(),
                target_app: clip.target_app.clone(),
                deleted_at: clip.deleted_at,
                created_utc: clip.created_utc,
                edit_doc: clip.edit_doc.clone(),
                markers: clip.markers.clone(),
            })
        })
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
        let mut history = History::default();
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
    fn library_can_reach_older_rows_and_releases_files_before_retry() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let mut library = Library::load(root)?;
        let mut settings = Settings::load(root)?;
        settings.format = AudioFormat::Wav;
        let oldest = silence(&mut library, &settings)?;
        for _ in 0..85 {
            let candidate = Clip::new(&settings);
            fs::hard_link(library.source(&oldest), library.source(&candidate))?;
        }
        let mut library = Library::load(root)?;
        let mut window = SettingsWindow::new(|_| {})?;
        let mut history = History::default();
        let (queue, events) = updates();
        history.refresh(&library, &queue)?;
        let Update::Rows(_, rows, false) = receive(&events)? else {
            panic!("录音库读取失败")
        };
        assert_eq!(rows.len(), 86);
        let id = rows.last().unwrap().id.clone();
        history.inspect(vec![85]);
        loop {
            if let Update::Length(_, 85, result) = receive(&events)? {
                assert_eq!(result?, Duration::from_secs(2));
                break;
            }
        }
        history.waveform(Some(id.clone()), &library, &queue)?;
        loop {
            if let Update::Wave(_, current, result) = receive(&events)? {
                assert_eq!(current, id);
                let (duration, peaks) = result?;
                assert_eq!(duration, Duration::from_secs(2));
                assert_eq!(peaks, vec![0.0; 4096]);
                break;
            }
        }
        history.waveform(Some(id.clone()), &library, &queue)?;
        finish(history.before_job(&mut window))?;
        let clip = find(&library, &id)?.clone();
        assert!(library.prepare(clip)?.file().is_file());
        Ok(())
    }

    #[test]
    fn local_record_and_copy_selection_preserve_the_original_and_clipboard_guard() -> Result<()> {
        use voice_drop::delivery::{DeliveryStatus, strategy};
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let mut library = Library::load(root)?;
        let mut settings = Settings::load(root)?;
        settings.format = AudioFormat::Ogg;
        let source = silence(&mut library, &settings)?;
        let original = library.prepare(source)?;
        library.complete(&original)?;
        library.set_title(&original.id, "完整录音")?;
        library.set_favorite(&original.id, true)?;
        let clip = library.items()[0].clone();
        let data = fs::read(clip.file())?;
        let format = AudioFormat::Wav;
        let range: audio::Excerpt = (0.25..0.75).into();

        // 与后台导出任务一致：先把选区落成录音库中的片段再复制；零序号必定拒绝写剪贴板。
        let fragment_clip = library.create_fragment(&clip, &settings, format, range.clone(), || false)?;
        let outcome = strategy::copy_only(
            &fragment_clip.file(),
            &AtomicBool::new(false),
            0,
            "已复制到剪贴板",
        )?;
        assert_eq!(outcome.status, DeliveryStatus::Failed);
        let reopened = Library::load(root)?;
        assert_eq!(reopened.items().len(), 2);
        assert_eq!(reopened.items()[1], clip);
        let fragment = &reopened.items()[0];
        assert!(fragment.pending && !fragment.favorite);
        assert!(fragment.title.contains("完整录音") && fragment.title.contains("片段"));
        assert_eq!(
            audio::duration(&fragment.file(), false)?,
            Duration::from_secs(1)
        );
        assert_eq!(data, fs::read(clip.file())?);

        let destination = root.join("选区.wav");
        library.export_range(&clip, &destination, format, range.clone(), || false)?;
        assert_eq!(fs::read(destination)?, fs::read(fragment.file())?);

        let full_dest = root.join("原件.ogg");
        library.export_range(&clip, &full_dest, clip.format, 0.0..1.0, || false)?;
        assert_eq!(fs::read(full_dest)?, data);

        let cancelled = root.join("已取消.ogg");
        assert!(
            library
                .export_range(&clip, &cancelled, clip.format, 0.0..1.0, || true)
                .unwrap_err()
                .is::<audio::ExportCancelled>()
        );
        assert!(!cancelled.exists());
        assert_eq!(library.items(), reopened.items());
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
