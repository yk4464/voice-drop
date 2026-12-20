#![windows_subsystem = "windows"]

#[cfg(test)]
mod desktop_test;
mod history;
mod monitor;
mod recording;
mod system;
mod tray;

use std::{
    cell::RefCell,
    path::PathBuf,
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use chrono::Utc;
use voice_drop::{
    audio::{self, Device},
    delivery::{self, Guard},
    input::{Listener, Signal},
    model::{AudioFormat, CodexMode, TalkMode},
    overlay::{Overlay, Phase},
    settings::{Action, Activity, Selection, SettingsWindow},
    storage::{self, Clip, Library, Settings},
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};

use history::History;
use monitor::Monitor;
use recording::{Capture, Control, Feedback};
use system::{Instance, Startup};
use tray::{Command, Tray};

fn main() -> std::process::ExitCode {
    match start() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            system::alert(&format!("VoiceDrop 无法继续运行。\n{e:#}"));
            std::process::ExitCode::FAILURE
        }
    }
}

fn start() -> Result<()> {
    let background = std::env::args_os().any(|s| s == "--background");
    let Some(instance) = Instance::claim(background)? else {
        return Ok(());
    };
    let root = storage::data_dir()?;
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let result = Desktop::create(root).and_then(|(mut app, receiver)| {
        app.initialize(background);
        app.pump(&instance, receiver)
    });
    unsafe {
        CoUninitialize();
    }
    result
}

enum Event {
    Input(Signal),
    RecordingChanged,
    Settings(Action),
    Command(Command),
    Menu,
    Interrupt,
    Taskbar,
    Devices(u64, Result<Vec<Device>>),
    MonitorDone(Arc<AtomicBool>, Result<()>),
    History(history::Update),
    Progress(Phase),
    Done(Library, Result<Feedback>),
}

#[derive(Clone)]
struct Queue {
    sender: Sender<Event>,
    hwnd: isize,
}

impl Queue {
    fn post(&self, event: Event) {
        if self.sender.send(event).is_ok() {
            unsafe {
                PostMessageW(self.hwnd as HWND, tray::WAKE, 0, 0);
            }
        }
    }
}

enum Operation {
    Record,
    Local(Option<String>, AudioFormat),
    Retry(Clip, u32),
    SaveCopy(Clip, PathBuf),
    Export(Clip, Selection, Option<PathBuf>, u32),
}

struct Job {
    anchor: isize,
    capture: Option<Rc<Capture>>,
    control: Arc<Control>,
    local: bool,
    exporting: bool,
    // 必须在消息线程持有焦点钩子，直至附件操作完全结束。
    _guard: Option<Guard>,
}

impl Job {
    fn recording(&self) -> bool {
        self.capture.as_deref().is_some_and(Capture::recording)
    }
}

struct Desktop {
    root: PathBuf,
    settings: Settings,
    library: Option<Library>,
    queue: Queue,
    keys: Listener,
    active_capture: Rc<RefCell<Weak<Capture>>>,
    window: SettingsWindow,
    history: History,
    overlay: Overlay,
    peak: Arc<AtomicU32>,
    tray: Tray,
    job: Option<Job>,
    monitor: Option<Monitor>,
    configured: bool,
    paused: bool,
    binding: bool,
    editing: bool,
    exiting: bool,
    devices_request: u64,
    last_error: Option<String>,
}

impl Desktop {
    fn create(root: PathBuf) -> Result<(Self, Receiver<Event>)> {
        let (sender, receiver) = mpsc::channel();
        let tray = Tray::new(sender.clone())?;
        let queue = Queue {
            sender,
            hwnd: tray.hwnd() as isize,
        };
        let peak = Arc::new(AtomicU32::new(0));
        let input = queue.clone();
        let settings = queue.clone();
        let cancel = queue.clone();
        let finish = queue.clone();
        let active_capture = Rc::new(RefCell::new(Weak::<Capture>::new()));
        let active = active_capture.clone();
        let mut keys = Listener::new(move |key| {
            // 移动或缩放窗口时 Windows 会接管消息循环。按键回调只更新停止标志，
            // 采集线程也检查尾音截止时间，无需等待外层消息循环恢复。
            let consumed = active.borrow().upgrade().is_some_and(|c| c.handle(key));
            input.post(if consumed {
                Event::RecordingChanged
            } else {
                Event::Input(key)
            });
        })?;
        keys.set_enabled(false);
        let app = Self {
            settings: Settings::default(),
            library: None,
            window: SettingsWindow::new(move |a| settings.post(Event::Settings(a)))?,
            history: History::default(),
            overlay: Overlay::new(
                peak.clone(),
                move || cancel.post(Event::Command(Command::Cancel)),
                move || finish.post(Event::Command(Command::Finish)),
            )?,
            root,
            queue,
            keys,
            active_capture,
            peak,
            tray,
            job: None,
            monitor: None,
            configured: false,
            paused: false,
            binding: false,
            editing: false,
            exiting: false,
            devices_request: 0,
            last_error: None,
        };
        Ok((app, receiver))
    }

    fn initialize(&mut self, background: bool) {
        let mut errors = vec![];
        if !self.tray.watches_sessions {
            errors.push("未能监听锁屏和会话切换，快捷键已暂停。".to_owned());
        }
        match Library::load(&self.root) {
            Ok(library) => self.library = Some(library),
            Err(e) => errors.push(format!("录音列表无法加载，已暂停录音和清理。\n{e:#}")),
        }
        let configured = Settings::load(&self.root).and_then(|settings| {
            self.settings = settings;
            self.settings.hotkey.check_conflict()?;
            configure(&mut self.keys, &self.settings)
        });
        match configured {
            Ok(()) => self.configured = true,
            Err(e) => errors.push(format!("快捷键已暂停，请检查设置。\n{e:#}")),
        }
        if let Err(e) = self.cleanup() {
            errors.push(format!("{e:#}"));
        }
        self.sync_input();
        if !background {
            self.show();
        }
        if !errors.is_empty() {
            self.report(errors.join("\n"));
        }
    }

    fn pump(&mut self, instance: &Instance, receiver: Receiver<Event>) -> Result<()> {
        let mut next_tick = Instant::now() + Duration::from_secs(1);
        let mut next_meter = Instant::now();
        let mut cleanup = Instant::now() + Duration::from_hours(6);
        loop {
            let now = Instant::now();
            if now >= next_meter && (self.recording() || self.monitor.is_some()) {
                self.sample_meter(now);
                next_meter = now + Duration::from_millis(40);
            }
            if now >= next_tick {
                self.keys.tick();
                if self.tray.retry_session_watch() {
                    self.sync_input();
                }
                if let Some(e) = self.overlay.take_error() {
                    self.report(format!("{e:#}"));
                }
                next_tick = now + Duration::from_secs(1);
            }
            if now >= cleanup
                && self.job.is_none()
                && !self.exiting
                && !self.history.playing()
                && !self.window.in_studio()
            {
                if let Err(e) = self.cleanup() {
                    self.report(format!("{e:#}"));
                }
                cleanup = now + Duration::from_hours(6);
            }
            if let Some(capture) = self.capture() {
                if capture.tick(now) {
                    self.present(Phase::Starting, "正在打开麦克风");
                } else if !capture.recording() {
                    self.sync_input();
                }
            }
            let mut msg = MSG::default();
            // 让原生窗口及钩子先完成回调，再处理业务事件，避免嵌套调用时重借界面状态。
            for _ in 0..64 {
                if unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } == 0 {
                    break;
                }
                if msg.message == WM_QUIT {
                    self.exit();
                    break;
                }
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            while let Ok(event) = receiver.try_recv() {
                if let Err(e) = self.handle(event) {
                    self.report(format!("{e:#}"));
                }
            }
            if self.exiting && self.job.is_none() {
                return Ok(());
            }
            let delay = next_tick
                .saturating_duration_since(Instant::now())
                .as_millis() as u32;
            if instance.wait(if self.recording() {
                delay.min(16)
            } else if self.monitor.is_some() {
                delay.min(40)
            } else {
                delay
            })? && !self.exiting
            {
                self.show();
            }
        }
    }

    fn handle(&mut self, event: Event) -> Result<()> {
        if self.exiting && !matches!(event, Event::Done(..)) {
            return Ok(());
        }
        match event {
            Event::Input(key) => self.input(key)?,
            Event::RecordingChanged => {}
            Event::Settings(action) => self.action(action)?,
            Event::Command(cmd) => self.command(cmd)?,
            Event::Menu => self.menu()?,
            Event::Taskbar => self.tray.add()?,
            Event::Interrupt => {
                self.stop_test();
                self.history.stop(&mut self.window);
                if let Some(job) = &self.job {
                    job.control.interrupt();
                }
                self.keys.reset();
            }
            Event::History(update) => return self.history.update(update, &mut self.window),
            Event::MonitorDone(token, result) => {
                if self
                    .monitor
                    .as_ref()
                    .is_some_and(|m| Arc::ptr_eq(&token, &m.stop))
                {
                    self.sample_meter(Instant::now());
                    self.stop_test();
                    result.context("麦克风测试失败。")?;
                }
            }
            Event::Devices(id, result) => {
                if id == self.devices_request && self.window.is_visible() {
                    match result {
                        Ok(devices) => self.window.set_devices(devices),
                        Err(e) => {
                            self.window.set_devices(vec![]);
                            return Err(e.context("输入设备枚举失败。"));
                        }
                    }
                }
            }
            Event::Progress(Phase::Recording) => {
                if self.capture().is_some_and(Capture::first_packet) {
                    self.present(Phase::Recording, "正在录音");
                }
            }
            Event::Progress(_) => {
                if let Some(job) = &mut self.job {
                    job.capture = None;
                }
                self.present(Phase::Processing, "正在整理录音");
            }
            Event::Done(library, outcome) => {
                self.library = Some(library);
                let mut review = None;
                match outcome {
                    Ok(feedback) => {
                        if self.job.as_ref().is_some_and(|j| j.local) {
                            review = feedback.review;
                        }
                        self.present(feedback.phase, &feedback.message);
                        if self.window.is_visible() && feedback.phase != Phase::Attached {
                            self.window
                                .feedback(&feedback.message, feedback.phase == Phase::Warning);
                        }
                        if let Some(detail) = feedback.detail {
                            if self.window.is_visible() {
                                self.window.notice(&detail);
                            }
                            self.last_error = Some(detail);
                        }
                    }
                    Err(e) => {
                        self.present(Phase::Error, "处理失败，请在托盘查看详情");
                        let message = format!("{e:#}");
                        if self.window.is_visible() {
                            self.window.notice(&message);
                        }
                        self.last_error = Some(message);
                    }
                }
                self.job = None;
                if let Some(id) = review
                    && !self.exiting
                    && self.window.on_screen()
                    && self.window.showing_record()
                {
                    self.window.show_new_recording(id);
                } else {
                    self.refresh_history();
                }
            }
        }
        self.sync_input();
        Ok(())
    }

    fn capture(&self) -> Option<&Capture> {
        self.job.as_ref()?.capture.as_deref()
    }

    fn recording(&self) -> bool {
        self.job.as_ref().is_some_and(Job::recording)
    }

    fn sample_meter(&self, now: Instant) {
        if !self.window.showing_record() {
            return;
        }
        let (elapsed, level) = if let Some(test) = &self.monitor {
            (now.saturating_duration_since(test.start), &*test.peak)
        } else if let Some(capture) = self.capture()
            && capture.control.started.get().is_some()
        {
            (capture.control.clock.elapsed(), &capture.control.level)
        } else {
            return;
        };
        self.window
            .level(elapsed, f32::from_bits(level.swap(0, Ordering::Relaxed)));
    }

    fn stop_test(&mut self) {
        if let Some(test) = self.monitor.take() {
            self.window.set_activity(Activity::Idle, false);
            drop(test.cancel());
        }
    }

    fn update_status(&self) {
        if !self.window.is_visible() {
            return;
        }
        self.window
            .set_shortcut_state(self.available(), self.paused);
        let (state, local) = match &self.job {
            Some(job) if job.exporting => (Activity::Exporting, false),
            Some(job) if job.recording() => {
                let state = if job.control.clock.paused() {
                    Activity::Paused
                } else if job.control.started.get().is_some() {
                    Activity::Recording
                } else {
                    Activity::Opening
                };
                (state, job.local || self.settings.local_only)
            }
            Some(_) => (Activity::Processing, false),
            None if self.monitor.is_some() => (Activity::Testing, false),
            None => (Activity::Idle, false),
        };
        self.window.set_activity(state, local);
        if state == Activity::Paused
            && let Some(job) = &self.job
        {
            self.window.paused_at(job.control.clock.elapsed());
        }
    }

    fn available(&self) -> bool {
        self.configured && self.library.is_some() && self.tray.watches_sessions && !self.exiting
    }

    fn sync_input(&mut self) {
        self.update_status();
        let recording = self.recording();
        let enabled = (recording && self.job.as_ref().is_some_and(|j| !j.local))
            || (self.available()
                && !self.paused
                && !self.binding
                && !self.editing
                && self.job.is_none());
        self.keys.set_recording(recording);
        self.keys.set_enabled(enabled);
        let tip = if recording && self.capture().is_some_and(|c| c.control.clock.paused()) {
            "VoiceDrop  ·  录音已暂停".to_owned()
        } else if recording {
            "VoiceDrop  ·  录音中，Esc 取消".to_owned()
        } else if self.job.is_some() {
            "VoiceDrop  ·  正在处理录音".to_owned()
        } else if !enabled {
            "VoiceDrop  ·  快捷键已暂停".to_owned()
        } else {
            let mode = if self.settings.mode == TalkMode::Hold {
                "按住说话"
            } else {
                "单击切换"
            };
            format!(
                "VoiceDrop  ·  {}  ·  {mode}",
                self.settings.hotkey.display_name()
            )
        };
        self.tray.tooltip(&tip);
    }

    fn input(&mut self, key: Signal) -> Result<()> {
        // 短按时按下与松开可能在开始采集之前就已同时入队。
        if self.capture().is_some_and(|capture| capture.handle(key)) {
            return Ok(());
        }
        match key {
            Signal::Pressed(hwnd) if self.job.is_none() => {
                if self.available() && !self.paused && !self.editing && !self.binding {
                    self.begin(hwnd, Operation::Record)?;
                }
            }
            Signal::Interrupted => {
                if let Some(job) = &self.job {
                    job.control.interrupt();
                }
            }
            Signal::Bound(shortcut) if self.binding => {
                self.binding = false;
                self.keys.set_binding(false)?;
                if let Some(key) = shortcut
                    && let Err(e) = key.check_conflict()
                {
                    self.window.bound(None);
                    self.sync_input();
                    return Err(e);
                }
                self.window.bound(shortcut);
            }
            _ => {}
        }
        Ok(())
    }

    fn action(&mut self, action: Action) -> Result<()> {
        match action {
            Action::Save(settings, startup) => self.save(settings, startup)?,
            Action::Binding(active) => {
                self.stop_test();
                if active && self.job.is_some() {
                    self.window.bound(None);
                    bail!("请先结束当前录音或处理。");
                }
                if let Err(e) = self.keys.set_binding(active) {
                    self.window.bound(None);
                    return Err(e);
                }
                self.binding = active;
            }
            Action::Editing(active) => self.editing = active,
            Action::Choose(picker) => {
                // 系统菜单和目录对话框会接管消息循环，期间主线程无法响应松键和取消。
                ensure!(self.job.is_none(), "请先结束录音，再打开选择窗口。");
                self.stop_test();
                self.history.stop(&mut self.window);
                self.keys.set_enabled(false);
                let result = self.window.choose(picker);
                self.sync_input();
                result?;
            }
            Action::History(true) => self.refresh_history(),
            Action::History(false) => self.history.leave(&mut self.window),
            Action::Test(device) => {
                ensure!(
                    self.job.is_none() && self.monitor.is_none(),
                    "请先结束当前录音或处理。"
                );
                ensure!(
                    self.tray.watches_sessions,
                    "无法监听锁屏，已暂停麦克风测试。"
                );
                if self.window.showing_record() {
                    self.monitor = Some(Monitor::start(device, self.queue.clone())?);
                }
            }
            Action::EndTest => self.stop_test(),
            Action::Record(device, format) => {
                ensure!(self.job.is_none(), "请先结束当前录音或处理。");
                ensure!(self.tray.watches_sessions, "无法监听锁屏，已暂停录音。");
                if self.window.showing_record() {
                    self.begin(
                        unsafe { GetForegroundWindow() } as isize,
                        Operation::Local(device, format),
                    )?;
                }
            }
            Action::Finish => self.finish(),
            Action::PauseRecording => {
                if let Some(capture) = self.capture() {
                    capture.toggle_pause();
                }
            }
            Action::CancelRecording => self.cancel(),
            Action::CancelExport => {
                if let Some(job) = &self.job
                    && job.exporting
                {
                    job.control.interrupt();
                }
            }
            Action::PauseHotkey(paused) if self.job.is_none() => self.paused = paused,
            Action::PauseHotkey(_) => {}
            Action::Inspect(indices) => self.history.inspect(indices),
            Action::Waveform(id) => {
                if let Some(library) = &self.library
                    && self.job.is_none()
                {
                    let target = id.clone();
                    if let Err(error) = self.history.waveform(id, library, &self.queue)
                        && let Some(target) = target
                    {
                        self.window.set_waveform(&target, Err(error));
                    }
                }
            }
            Action::Favorite(ref id, _) | Action::Rename(ref id, _) => {
                ensure!(self.job.is_none(), "请在录音处理结束后编辑。");
                let library = self.library.as_mut().context("录音列表无法加载。")?;
                match &action {
                    Action::Favorite(_, value) => library.set_favorite(id, *value)?,
                    Action::Rename(_, title) => {
                        library.set_title(id, title)?;
                        self.window.title_saved(id);
                    }
                    _ => unreachable!(),
                }
                let clip = history::find(library, id)?;
                self.history.edited(clip);
                self.window.set_metadata(id, &clip.title, clip.favorite);
            }
            Action::PlayRange(id, range) if self.window.editing_clip(&id) => {
                ensure!(self.job.is_none(), "请先结束录音，再试听。");
                let library = self.library.as_ref().context("录音列表无法加载。")?;
                self.history
                    .play_range(id, range, library, &mut self.window, &self.queue)?;
            }
            Action::PlayRange(..) => {}
            Action::Play(id) if self.window.viewing_history() => {
                ensure!(self.job.is_none(), "请先结束录音，再试听。");
                let library = self.library.as_ref().context("录音列表无法加载。")?;
                self.history
                    .play(id, library, &mut self.window, &self.queue)?;
            }
            Action::Play(_) => {}
            Action::Seek(id, fraction) => self.history.seek(&id, fraction),
            Action::Stop => self.history.stop(&mut self.window),
            Action::Reveal(id) => {
                let library = self.library.as_ref().context("录音列表无法加载。")?;
                let file = library.preview_path(history::find(library, &id)?)?;
                system::reveal(&file)?;
            }
            Action::Drag(id) if self.window.viewing_history() && !self.window.in_studio() => {
                ensure!(self.job.is_none(), "请先结束录音，再拖出文件。");
                let library = self.library.as_ref().context("录音列表无法加载。")?;
                let file = library.open_recording(history::find(library, &id)?)?;
                ensure!(!file.original, "请先恢复原始录音。");
                self.history.stop(&mut self.window);
                self.keys.set_enabled(false);
                let result = system::drag(&file.path);
                self.sync_input();
                result.context("拖出录音失败。")?;
            }
            Action::Drag(_) => {}
            Action::SaveCopy(id, destination) => {
                ensure!(self.job.is_none(), "请先结束当前录音或处理。");
                let library = self.library.as_ref().context("录音列表无法加载。")?;
                let clip = history::find(library, &id)?.clone();
                self.begin(
                    unsafe { GetForegroundWindow() } as isize,
                    Operation::SaveCopy(clip, destination),
                )?;
            }
            Action::Export(selection, destination) => self.export(selection, Some(destination))?,
            Action::CopySelection(selection) => self.export(selection, None)?,
            Action::Refresh => {
                self.devices_request += 1;
                let id = self.devices_request;
                let queue = self.queue.clone();
                if let Err(e) = std::thread::Builder::new().spawn(move || {
                    queue.post(Event::Devices(id, audio::devices()));
                }) {
                    self.window.set_devices(vec![]);
                    return Err(e.into());
                }
            }
            Action::Copy(id) => self.retry(Some(&id))?,
            Action::OpenFolder => system::open_folder(&self.settings.folder)?,
        }
        Ok(())
    }

    fn command(&mut self, command: Command) -> Result<()> {
        match command {
            Command::Settings => self.show(),
            Command::History => {
                self.show();
                self.window.show_history();
            }
            Command::Pause | Command::Resume if self.job.is_none() => {
                self.paused = command == Command::Pause
            }
            Command::Finish => self.finish(),
            Command::Hold | Command::Continue => {
                if let Some(capture) = self.capture()
                    && capture.control.clock.paused() == (command == Command::Continue)
                {
                    capture.toggle_pause();
                }
            }
            Command::Cancel => self.cancel(),
            Command::Copy | Command::Retry => self.retry(None)?,
            Command::Folder => system::open_folder(&self.settings.folder)?,
            Command::Error if self.job.is_none() => {
                if let Some(text) = &self.last_error {
                    self.history.stop(&mut self.window);
                    self.keys.set_enabled(false);
                    system::alert(text);
                    self.sync_input();
                }
            }
            Command::Exit => self.exit(),
            _ => {}
        }
        Ok(())
    }

    fn menu(&mut self) -> Result<()> {
        use Command::*;
        let idle = self.job.is_none();
        let mut items = vec![(Settings, true), (History, self.library.is_some())];
        if self.recording() {
            if let Some(capture) = self.capture() {
                items.push((
                    if capture.control.clock.paused() {
                        Continue
                    } else {
                        Hold
                    },
                    capture.control.started.get().is_some(),
                ));
            }
            items.extend([(Finish, true), (Cancel, true)]);
        } else {
            items.push((
                if self.paused { Resume } else { Pause },
                idle && self.available(),
            ));
        }
        let last = self
            .library
            .as_ref()
            .filter(|_| idle)
            .and_then(Library::latest);
        items.push((
            if last.is_some_and(|c| c.pending) {
                Retry
            } else {
                Copy
            },
            last.is_some(),
        ));
        items.push((Folder, true));
        if self.last_error.is_some() {
            items.push((Error, idle));
        }
        items.push((Exit, true));
        self.tray.menu(&items)
    }

    fn show(&mut self) {
        let startup = Startup::read();
        self.window
            .show(&self.settings, startup.as_ref().is_ok_and(Startup::enabled));
        self.update_status();
        if let Err(e) = startup {
            self.report(format!("{e:#}"));
        }
    }

    fn save(&mut self, mut settings: Settings, startup: bool) -> Result<()> {
        self.stop_test();
        ensure!(self.job.is_none(), "请在录音处理结束后保存。");
        settings.folder = system::expand_folder(&settings.folder)?;
        settings.validate()?;
        settings.hotkey.check_conflict()?;
        std::fs::create_dir_all(&settings.folder)?;
        ensure!(
            !std::fs::canonicalize(&settings.folder)?
                .as_os_str()
                .eq_ignore_ascii_case(
                    std::fs::canonicalize(self.root.join("Pending"))?.as_os_str()
                ),
            "请选择与临时目录不同的录音文件夹。"
        );
        let login = Startup::read()?;
        configure(&mut self.keys, &settings)?;
        if let Err(e) = login.update(startup, || settings.save(&self.root)) {
            if let Err(revert) = configure(&mut self.keys, &self.settings) {
                self.configured = false;
                self.sync_input();
                bail!("设置未保存，快捷键还原失败。\n{e:#}\n{revert:#}");
            }
            return Err(e);
        }
        self.settings = settings;
        self.configured = true;
        self.window.hide();
        Ok(())
    }

    fn retry(&mut self, id: Option<&str>) -> Result<()> {
        ensure!(self.job.is_none(), "请先结束当前录音或处理。");
        let sequence = delivery::clipboard_sequence();
        let library = self.library.as_ref().context("录音列表无法加载。")?;
        let clip = match id {
            Some(id) => library.items().iter().find(|clip| id == clip.id),
            None => library.latest(),
        }
        .context("未找到可用录音。")?
        .clone();
        self.begin(
            unsafe { GetForegroundWindow() } as isize,
            Operation::Retry(clip, sequence),
        )
    }

    fn export(&mut self, selection: Selection, destination: Option<PathBuf>) -> Result<()> {
        ensure!(self.job.is_none(), "请先结束当前录音或处理。");
        if !self.window.editing_clip(&selection.id) {
            return Ok(());
        }
        let sequence = if destination.is_none() {
            delivery::clipboard_sequence()
        } else {
            0
        };
        let library = self.library.as_ref().context("录音列表无法加载。")?;
        let clip = history::find(library, &selection.id)?.clone();
        self.begin(
            unsafe { GetForegroundWindow() } as isize,
            Operation::Export(clip, selection, destination, sequence),
        )
    }

    fn begin(&mut self, anchor: isize, operation: Operation) -> Result<()> {
        let mut library = self.library.clone().context("录音列表无法加载。")?;
        let mut settings = self.settings.clone();
        let local = matches!(operation, Operation::Local(..));
        let exporting = matches!(operation, Operation::Export(..));
        if let Operation::Local(device, format) = &operation {
            settings.device_id = device.clone();
            settings.format = *format;
            settings.mode = TalkMode::Toggle;
            settings.set_codex_mode(CodexMode::Local);
        }
        let capture = (local || matches!(operation, Operation::Record))
            .then(|| Rc::new(Capture::new(settings.mode)));
        if let Some(active) = &capture {
            *self.active_capture.borrow_mut() = Rc::downgrade(active);
            let weak = Rc::downgrade(active);
            let queue = self.queue.clone();
            self.overlay
                .set_clock(active.control.clock.clone(), move || {
                    if let Some(active) = weak.upgrade() {
                        active.toggle_pause();
                        queue.post(Event::RecordingChanged);
                    }
                });
        }
        let control = match (&capture, &operation) {
            (Some(c), _) => c.control.clone(),
            (_, Operation::Retry(_, sequence) | Operation::Export(_, _, _, sequence)) => {
                Arc::new(Control::for_retry(*sequence))
            }
            _ => Arc::default(),
        };
        let mut preview = if capture.is_some() {
            self.history.before_record(&mut self.window)
        } else {
            self.history.before_job(&mut self.window)
        };
        if let Some(test) = self.monitor.take() {
            preview.extend(test.cancel());
        }
        let guard = (capture.is_some()
            && matches!(settings.codex_mode(), CodexMode::Attach | CodexMode::Send))
        .then(|| Guard::start(anchor));
        let session = guard.as_ref().map(Guard::session);
        let worker = control.clone();
        tray::interrupt_on_lock(&control.interrupted);
        let peak = self.peak.clone();
        peak.store(0, Ordering::Relaxed);
        let queue = self.queue.clone();
        std::thread::Builder::new()
            .name("VoiceDrop.Audio".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    history::finish(preview)?;
                    match operation {
                        Operation::Retry(clip, _) => recording::retry(&mut library, clip, &worker),
                        Operation::SaveCopy(clip, destination) => {
                            library
                                .save_copy(&clip, &destination)
                                .context("录音另存失败。")?;
                            Ok(Feedback::new(Phase::Success, "录音副本已保存"))
                        }
                        Operation::Export(clip, selection, path, _) => recording::export(
                            &mut library,
                            &settings,
                            &clip,
                            selection,
                            path.as_deref(),
                            &worker,
                        ),
                        Operation::Record | Operation::Local(..) => recording::record(
                            &mut library,
                            &settings,
                            &worker,
                            &peak,
                            session,
                            |p| queue.post(Event::Progress(p)),
                        ),
                    }
                }))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("音频处理线程异常退出，请检查录音文件。")));
                queue.post(Event::Done(library, result));
            })?;
        self.last_error = None;
        self.job = Some(Job {
            anchor,
            capture,
            control,
            local,
            exporting,
            _guard: guard,
        });
        if !self.recording() {
            self.present(Phase::Processing, "正在准备文件");
        }
        Ok(())
    }

    fn present(&mut self, phase: Phase, text: &str) {
        if !self.exiting
            && let Some(job) = &self.job
            && !(job.exporting && (phase == Phase::Processing || self.window.on_screen()))
            && let Err(e) = self.overlay.present(phase, text, job.anchor)
        {
            self.report(format!("{e:#}"));
        }
    }

    fn finish(&mut self) {
        if let Some(capture) = self.capture() {
            capture.finish(Instant::now());
        }
    }

    fn cancel(&mut self) {
        if let Some(capture) = self.capture() {
            capture.cancel();
        }
    }

    fn exit(&mut self) {
        self.exiting = true;
        self.stop_test();
        self.history.leave(&mut self.window);
        self.keys.set_enabled(false);
        if let Some(job) = &self.job {
            job.control.interrupt();
        }
    }

    fn refresh_history(&mut self) {
        if self.window.viewing_history() && !self.exiting && self.job.is_none() {
            if let Some(id) = self.window.pending_wave()
                && let Some(library) = &self.library
                && let Err(error) = self
                    .history
                    .waveform(Some(id.clone()), library, &self.queue)
            {
                self.window.set_waveform(&id, Err(error));
            }
            let result = self
                .library
                .as_ref()
                .context("录音列表无法加载。")
                .and_then(|library| self.history.refresh(library, &self.queue));
            if let Err(e) = result {
                self.window.set_history(Vec::new(), true);
                self.report(format!("{e:#}"));
            }
        }
    }

    fn cleanup(&mut self) -> Result<()> {
        if self.configured
            && let Some(library) = &mut self.library
        {
            // 剪贴板持续被占用时整批推迟，避免每个文件都在消息线程等待。
            let busy = std::cell::Cell::new(false);
            let result = library.cleanup(self.settings.keep_days, Utc::now(), |path| {
                if busy.get() {
                    return Ok(true);
                }
                delivery::contains(path).inspect_err(|_| busy.set(true))
            });
            self.refresh_history();
            result?;
        }
        Ok(())
    }

    fn report(&mut self, text: String) {
        if self.window.is_visible() {
            self.window.notice(&text);
        } else {
            self.tray.notice(&text);
        }
        self.last_error = Some(text);
    }
}

fn configure(listener: &mut Listener, settings: &Settings) -> Result<()> {
    let scope = settings.clone();
    listener.configure(settings.hotkey, move |hwnd| scope.allows(hwnd))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_interrupts_capture_before_the_event_loop_resumes() {
        let capture = Capture::new(TalkMode::Toggle);
        tray::interrupt_on_lock(&capture.control.interrupted);
        assert!(capture.recording());
        tray::simulate_lock();
        assert!(!capture.recording());
    }

    #[test]
    fn activation_event_only_fires_for_foreground_launch() -> Result<()> {
        let name = format!(r"Local\VoiceDrop.Test.{}", uuid::Uuid::new_v4());
        let first = Instance::named(&name, true)?.unwrap();
        assert!(Instance::named(&name, true)?.is_none());
        assert!(!first.wait(0)?);
        assert!(Instance::named(&name, false)?.is_none());
        assert!(first.wait(0)?);
        assert!(!first.wait(0)?);
        drop(first);
        assert!(Instance::named(&name, false)?.is_some());
        Ok(())
    }

    #[test]
    #[ignore = "需要交互式 Windows 桌面，短暂注册测试托盘和快捷键监听"]
    fn background_lifecycle() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let scope = format!("{}.exe", uuid::Uuid::new_v4());
        let mut settings = Settings::load(root)?;
        settings.restricted = true;
        settings.allowed_apps = vec![scope];
        settings.keep_days = 0;
        settings.save(root)?;
        let name = format!(r"Local\VoiceDrop.Test.{}", uuid::Uuid::new_v4());
        let instance = Instance::named(&name, true)?.unwrap();
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        {
            let (mut app, events) = Desktop::create(root.to_owned())?;
            app.initialize(true);
            assert!(app.available(), "{:?}", app.last_error);
            assert!(!app.window.is_visible() && app.job.is_none());
            assert_eq!(app.settings, settings);
            let hwnd = app.tray.hwnd();
            unsafe {
                assert_ne!(
                    PostMessageW(hwnd, WM_COMMAND, Command::Pause as usize, 0),
                    0
                );
                assert_ne!(PostMessageW(hwnd, WM_CLOSE, 0, 0), 0);
            }
            app.pump(&instance, events)?;
            assert!(app.paused && app.exiting && app.job.is_none());
            drop(app);
            assert_eq!(unsafe { IsWindow(hwnd) }, 0);
        }
        unsafe {
            CoUninitialize();
        }
        Ok(())
    }
}
