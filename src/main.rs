#![windows_subsystem = "windows"]

#[cfg(test)]
mod desktop_test;
mod history;
mod monitor;
mod recording;
mod system;
mod tray;
mod worker;

use std::{
    cell::RefCell,
    collections::HashMap,
    path::PathBuf,
    rc::{Rc, Weak},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use voice_drop::{
    audio::{self, Device},
    config::{
        AccentColor, AudioSourceMode, EndBehavior, ExportPreset, OverlaySettings, SoundEvent,
        ThemeMode,
    },
    delivery::{self, Guard, Session, profiles},
    diag::{self, DiagReport},
    input::{HotkeyAction, Listener, Signal},
    library2,
    model::{AudioFormat, CodexMode, TalkMode},
    overlay::{Overlay, OverlayEvent, Phase, PopoverSpec},
    palette::PaletteAction,
    settings::{Action, Activity, Selection, SettingsWindow, StudioPlayRequest},
    sound,
    storage::{self, Library, Settings, remove_if_present},
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};

use history::History;
use monitor::Monitor;
use recording::{Capture, CaptureDone, SegmentPiece};
use system::{Instance, Startup};
use tray::{Command, Tray};
use worker::{MetaOp, Task, TaskResult, TaskTag, Worker, WorkerDone};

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
    std::fs::create_dir_all(&root).context("无法创建数据目录。")?;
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
    CaptureSegment {
        job_id: u64,
        piece: SegmentPiece,
    },
    CaptureDone(CaptureDone),
    CaptureFailed(u64, String),
    Worker(Box<WorkerDone>),
    WorkerNotice(String),
    QueueStatus {
        running: usize,
        pending: usize,
        failed: usize,
        text: String,
    },
    DiagDone(DiagReport),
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

struct GuardEntry {
    token: u64,
    refs: usize,
    _guard: Guard,
}

#[derive(Clone)]
struct JobTrack {
    guard_token: u64,
    base_mode: CodexMode,
    plan: voice_drop::delivery::profiles::DeliveryPlan,
    popover: bool,
    deliver: bool,
    session: Option<Session>,
    expected_clipboard: u32,
    preset: Option<ExportPreset>,
    interrupted: Arc<AtomicBool>,
}

struct ActiveCapture {
    job_id: u64,
    capture: Rc<Capture>,
    anchor: isize,
    target_name: String,
    was_silent: bool,
    last_paused: bool,
}

struct ActivePopover {
    clip_id: String,
    session: Option<Session>,
    mode: CodexMode,
    interrupted: Arc<AtomicBool>,
    expected: u32,
    guard_token: u64,
    started: Instant,
    timeout_secs: u32,
    default_label: String,
    last_shown_sec: u32,
}

struct Desktop {
    root: PathBuf,
    settings: Settings,
    library: Option<Library>,
    worker: Option<Worker>,
    queue: Queue,
    keys: Listener,
    active_capture: Rc<RefCell<Weak<Capture>>>,
    window: SettingsWindow,
    history: History,
    overlay: Overlay,
    peak: Arc<AtomicU32>,
    tray: Tray,
    capture: Option<ActiveCapture>,
    jobs: HashMap<u64, JobTrack>,
    guards: Vec<GuardEntry>,
    next_job_id: u64,
    next_guard_token: u64,
    monitor: Option<Monitor>,
    configured: bool,
    paused: bool,
    binding: bool,
    editing: bool,
    exiting: bool,
    devices_request: u64,
    last_error: Option<String>,
    last_external_hwnd: isize,
    last_anchor: isize,
    active_preset: Option<ExportPreset>,
    popover: Option<ActivePopover>,
    last_export_interrupt: Arc<AtomicBool>,
    pending_studio_open: Option<String>,
    position_handle: Arc<Mutex<Option<[i32; 2]>>>,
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
        let mut overlay = Overlay::new(
            peak.clone(),
            move || cancel.post(Event::Command(Command::Cancel)),
            move || finish.post(Event::Command(Command::Finish)),
        )?;
        let position_handle = overlay.position_handle();
        overlay.configure(
            &OverlaySettings::default(),
            true,
            AccentColor::default().rgb(),
        );
        Ok((
            Self {
                settings: Settings::default(),
                library: None,
                worker: None,
                window: SettingsWindow::new(move |a| settings.post(Event::Settings(a)))?,
                history: History::default(),
                overlay,
                position_handle,
                root,
                queue,
                keys,
                active_capture,
                peak,
                tray,
                capture: None,
                jobs: HashMap::new(),
                guards: Vec::new(),
                next_job_id: 1,
                next_guard_token: 1_000_000,
                monitor: None,
                configured: false,
                paused: false,
                binding: false,
                editing: false,
                exiting: false,
                devices_request: 0,
                last_error: None,
                last_external_hwnd: 0,
                last_anchor: 0,
                active_preset: None,
                popover: None,
                last_export_interrupt: Arc::new(AtomicBool::new(false)),
                pending_studio_open: None,
            },
            receiver,
        ))
    }

    fn initialize(&mut self, background: bool) {
        let mut errors = vec![];
        if !self.tray.watches_sessions {
            errors.push("未能监听锁屏和会话切换，快捷键已暂停。".to_owned());
        }
        let mut pending_onboarding = false;
        let mut initial_settings = Settings::default();
        match Settings::load(&self.root) {
            Ok(mut settings) => {
                if !settings.onboarded {
                    settings.onboarded = true;
                    if let Err(e) = settings.save(&self.root) {
                        errors.push(format!("保存引导状态失败：{e:#}"));
                    }
                    pending_onboarding = true;
                }
                initial_settings = settings.clone();
                self.settings = settings;
            }
            Err(e) => errors.push(format!("配置文件无法读取，已使用默认设置。\n{e:#}")),
        }

        match Library::load(&self.root) {
            Ok(library) => {
                self.library = Some(library.snapshot());
                match Worker::spawn(library, initial_settings.clone(), self.queue.clone()) {
                    Ok(worker) => self.worker = Some(worker),
                    Err(e) => errors.push(format!("后台任务队列启动失败：{e:#}")),
                }
            }
            Err(e) => errors.push(format!("录音列表无法加载，已暂停录音和清理。\n{e:#}")),
        }

        let configured = (|| -> Result<()> {
            initial_settings.hotkey.check_conflict()?;
            configure(&mut self.keys, &initial_settings)
        })();
        match configured {
            Ok(()) => self.configured = true,
            Err(e) => errors.push(format!("快捷键已暂停，请检查设置。\n{e:#}")),
        }
        if let Some(worker) = &self.worker {
            worker.sync_settings(&self.settings);
        }
        self.apply_overlay_theme();
        self.overlay
            .set_target("", self.settings.codex_mode().label());
        self.sync_input();
        if !background {
            self.show();
            if pending_onboarding {
                self.window.show_onboarding();
            }
        }
        self.submit_cleanup();
        if !errors.is_empty() {
            self.report(errors.join("\n"));
        }
    }

    fn pump(&mut self, instance: &Instance, receiver: Receiver<Event>) -> Result<()> {
        let mut next_tick = Instant::now() + Duration::from_secs(1);
        let mut next_meter = Instant::now();
        let mut next_status = Instant::now();
        let mut cleanup = Instant::now() + Duration::from_hours(6);
        while !self.exiting {
            let now = Instant::now();
            if now >= next_meter && (self.recording() || self.monitor.is_some()) {
                self.sample_meter(now);
                next_meter = now + Duration::from_millis(40);
            }
            if now >= next_status {
                self.update_queue_status();
                self.update_overlay_audio();
                self.tick_popover(now);
                self.tick_overlay_events();
                self.check_capture_transitions();
                if let Some(hwnd) = foreground_external() {
                    self.last_external_hwnd = hwnd;
                }
                next_status = now + Duration::from_millis(100);
            }
            if now >= next_tick {
                self.keys.tick();
                if self.tray.retry_session_watch() {
                    self.sync_input();
                }
                if let Some(e) = self.overlay.take_error() {
                    self.report(format!("{e:#}"));
                }
                self.check_overlay_pos();
                self.sync_input();
                next_tick = now + Duration::from_secs(1);
            }
            if now >= cleanup {
                self.submit_cleanup();
                cleanup = now + Duration::from_hours(6);
            }
            if let Some(active) = &self.capture
                && active.capture.tick(now)
            {
                self.present(Phase::Starting, "正在打开麦克风");
            }
            let mut msg = MSG::default();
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
            if self.exiting && self.capture.is_none() {
                break;
            }
            let delay = next_tick
                .saturating_duration_since(Instant::now())
                .as_millis() as u32;
            let interval = if self.recording() {
                delay.min(16)
            } else if self.monitor.is_some() || self.popover.is_some() {
                delay.min(40)
            } else {
                delay.min(250)
            };
            if instance.wait(interval)? && !self.exiting {
                self.show();
            }
        }
        self.shutdown_workers();
        Ok(())
    }

    fn shutdown_workers(&mut self) {
        self.close_popover(false);
        self.history.stop(&mut self.window);
        self.guards.clear();
        self.jobs.clear();
        if let Some(mut worker) = self.worker.take() {
            worker.shutdown();
        }
    }

    fn handle(&mut self, event: Event) -> Result<()> {
        if self.exiting
            && !matches!(
                event,
                Event::Worker(_)
                    | Event::CaptureDone(_)
                    | Event::CaptureSegment { .. }
                    | Event::CaptureFailed(..)
            )
        {
            return Ok(());
        }
        match event {
            Event::Input(key) => self.input(key)?,
            Event::RecordingChanged => {
                if let Some(active) = &self.capture {
                    let paused = active.capture.control.clock.paused();
                    if paused {
                        self.present(Phase::Recording, "录音已暂停");
                    } else {
                        self.present(Phase::Recording, "正在录音");
                    }
                }
                self.sync_input();
            }
            Event::Settings(action) => self.action(action)?,
            Event::Command(cmd) => self.command(cmd)?,
            Event::Menu => self.menu()?,
            Event::Taskbar => self.tray.add()?,
            Event::Interrupt => {
                self.stop_test();
                self.history.stop(&mut self.window);
                if let Some(active) = &self.capture {
                    active.capture.control.interrupt();
                }
                self.close_popover(false);
                self.keys.reset();
            }
            Event::History(update) => {
                let is_rows = matches!(&update, history::Update::Rows(..));
                let result = self.history.update(update, &mut self.window);
                if is_rows
                    && self.window.viewing_history()
                    && let Some(id) = self.pending_studio_open.take()
                {
                    self.sync_input();
                    self.window.open_studio_clip(&id);
                    self.sync_input();
                }
                return result;
            }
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
                if let Some(active) = &self.capture
                    && active.capture.first_packet()
                {
                    self.present(Phase::Recording, "正在录音");
                    sound::play(&self.settings.sound, SoundEvent::Start);
                }
            }
            Event::Progress(_) => {}
            Event::CaptureSegment { job_id, piece } => self.on_capture_segment(job_id, piece),
            Event::CaptureDone(done) => self.on_capture_done(done),
            Event::CaptureFailed(job_id, message) => self.on_capture_failed(job_id, message),
            Event::Worker(done) => self.on_worker_done(*done)?,
            Event::WorkerNotice(text) => {
                self.window.notice(&text);
                self.tray.notice(&text);
            }
            Event::QueueStatus {
                running,
                pending,
                failed,
                text,
            } => self
                .window
                .set_queue_status(running, pending, failed, &text),
            Event::DiagDone(report) => {
                self.show();
                self.window.set_diagnostics(&report);
                self.window.show_diagnostics();
                self.window
                    .notice(&format!("自检完成：{}", report.summary()));
            }
        }
        self.sync_input();
        Ok(())
    }

    fn capture(&self) -> Option<&Capture> {
        self.capture.as_ref().map(|a| a.capture.as_ref())
    }

    fn recording(&self) -> bool {
        self.capture.as_ref().is_some_and(|a| a.capture.recording())
    }

    fn worker_idle(&self) -> bool {
        self.worker.as_ref().is_none_or(Worker::is_idle)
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
        if let Some(capture) = self.capture() {
            let mic = f32::from_bits(capture.control.mic_level.load(Ordering::Relaxed));
            let sys = f32::from_bits(capture.control.sys_level.load(Ordering::Relaxed));
            self.window.dual_level(mic, sys);
        }
    }

    fn stop_test(&mut self) {
        if let Some(test) = self.monitor.take() {
            self.window.set_activity(Activity::Idle, false);
            drop(test.cancel());
        }
    }

    fn check_capture_transitions(&mut self) {
        let mut sound_to_play = None;
        if let Some(active) = self.capture.as_mut() {
            let paused = active.capture.control.clock.paused();
            if active.capture.control.started.get().is_some() && paused != active.last_paused {
                active.last_paused = paused;
                sound_to_play = Some(if paused {
                    SoundEvent::Pause
                } else {
                    SoundEvent::Resume
                });
            }
            let silent = active.capture.control.silent.load(Ordering::Acquire);
            if silent && !active.was_silent && active.capture.control.started.get().is_some() {
                sound_to_play = Some(SoundEvent::Alert);
            }
            active.was_silent = silent;
            if let Some(text) = active.capture.control.take_device_notice() {
                self.window.notice(&text);
            }
        }
        if let Some(event) = sound_to_play {
            sound::play(&self.settings.sound, event);
        }
    }

    fn update_status(&self) {
        if !self.window.is_visible() {
            return;
        }
        self.window
            .set_shortcut_state(self.available(), self.paused);
        let state = if let Some(active) = &self.capture {
            if active.capture.recording() {
                if active.capture.control.clock.paused() {
                    Activity::Paused
                } else if active.capture.control.started.get().is_some() {
                    Activity::Recording
                } else {
                    Activity::Opening
                }
            } else {
                Activity::Processing
            }
        } else if self.monitor.is_some() {
            Activity::Testing
        } else {
            Activity::Idle
        };
        let local = self.capture.as_ref().is_some_and(|a| {
            self.jobs
                .get(&a.job_id)
                .is_some_and(|t| t.base_mode == CodexMode::Local)
        });
        self.window.set_activity(state, local);
        if state == Activity::Paused
            && let Some(capture) = self.capture()
        {
            self.window.paused_at(capture.control.clock.elapsed());
        }
    }

    fn available(&self) -> bool {
        self.configured
            && self.library.is_some()
            && self.worker.is_some()
            && self.tray.watches_sessions
            && !self.exiting
    }

    fn sync_input(&mut self) {
        self.update_status();
        let recording = self.recording();
        let enabled = if recording {
            true
        } else {
            self.available() && !self.paused && !self.binding && !self.editing
        };
        self.keys.set_recording(recording);
        self.keys.set_enabled(enabled);
        let tip = if recording && self.capture().is_some_and(|c| c.control.clock.paused()) {
            "VoiceDrop  ·  录音已暂停".to_owned()
        } else if recording {
            "VoiceDrop  ·  录音中，Esc 取消".to_owned()
        } else if !self.worker_idle() {
            format!(
                "VoiceDrop  ·  后台处理中（{} 项）",
                self.worker.as_ref().map_or(0, Worker::pending_count)
            )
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
        if self.capture().is_some_and(|capture| capture.handle(key)) {
            return Ok(());
        }
        match key {
            Signal::Pressed(hwnd) if !self.recording() => {
                if self.available()
                    && !self.paused
                    && !self.editing
                    && !self.binding
                    && !self.hotkey_disabled_at(hwnd)
                {
                    self.begin(
                        anchor_or(hwnd, self.last_external_hwnd),
                        RecordKind::Normal {
                            mode: self.settings.mode,
                            origin: None,
                        },
                    )?;
                }
            }
            Signal::Interrupted => {
                if let Some(capture) = self.capture() {
                    capture.control.interrupt();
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
            Signal::Action {
                action,
                pressed,
                window,
            } => {
                self.hotkey_action(action, pressed, window)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn hotkey_disabled_at(&self, hwnd: isize) -> bool {
        if hwnd == 0 {
            return false;
        }
        let info = profiles::TargetInfo::from_hwnd(hwnd);
        profiles::is_hotkey_disabled(&info, &self.settings.profiles)
    }

    fn hotkey_action(&mut self, action: HotkeyAction, pressed: bool, window: isize) -> Result<()> {
        match action {
            HotkeyAction::PauseAll => {
                if pressed {
                    self.paused = !self.paused;
                    self.sync_input();
                    self.window.feedback(
                        if self.paused {
                            "全局快捷键已暂停"
                        } else {
                            "全局快捷键已恢复"
                        },
                        self.paused,
                    );
                }
            }
            HotkeyAction::CopyLast => {
                if pressed && !self.recording() {
                    self.copy_last()?;
                }
            }
            HotkeyAction::Marker => {
                if pressed && let Some(capture) = self.capture() {
                    let count = capture.control.add_marker();
                    self.overlay.set_marker_count(count);
                    self.present(Phase::Recording, &format!("已打标记 #{count}"));
                }
            }
            HotkeyAction::Restart => {
                if pressed && let Some(capture) = self.capture() {
                    if capture.recording() && capture.control.started.get().is_some() {
                        capture.control.restart.store(true, Ordering::Release);
                        self.overlay.set_marker_count(0);
                        self.present(Phase::Recording, "正在重录当前段落");
                    } else {
                        self.window.feedback("麦克风就绪后才能重录", true);
                    }
                }
            }
            HotkeyAction::Reroute => {
                if pressed && let Some(job_id) = self.capture.as_ref().map(|a| a.job_id) {
                    let base = self
                        .jobs
                        .get(&job_id)
                        .map(|t| t.base_mode)
                        .unwrap_or_else(|| self.settings.codex_mode());
                    let (next, target) = if let Some(capture) = self.capture() {
                        (
                            capture.control.cycle_reroute(base),
                            self.capture
                                .as_ref()
                                .map(|a| a.target_name.clone())
                                .unwrap_or_default(),
                        )
                    } else {
                        (base, String::new())
                    };
                    self.overlay.set_target(&target, next.label());
                    self.present(
                        Phase::Recording,
                        &format!("本次投递改为：{} · {}", target_label(&target), next.label()),
                    );
                }
            }
            HotkeyAction::RecordStudio | HotkeyAction::RecordMix => {
                if pressed
                    && !self.recording()
                    && self.available()
                    && !self.paused
                    && !self.editing
                    && !self.binding
                    && !self.hotkey_disabled_at(window)
                {
                    let mode = self.settings.mode;
                    if action == HotkeyAction::RecordStudio {
                        self.begin(
                            window,
                            RecordKind::Studio {
                                mode,
                                origin: Some(HotkeyAction::RecordStudio),
                            },
                        )?;
                    } else {
                        self.begin(
                            window,
                            RecordKind::Mix {
                                mode,
                                origin: Some(HotkeyAction::RecordMix),
                            },
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    fn action(&mut self, action: Action) -> Result<()> {
        match action {
            Action::Save(settings, startup) => self.save(settings, startup)?,
            Action::Binding(active) => {
                self.stop_test();
                if active && (self.recording() || !self.worker_idle()) {
                    self.window.bound(None);
                    bail!("请先结束当前录音，或等待后台任务完成。");
                }
                if let Err(e) = self.keys.set_binding(active) {
                    self.window.bound(None);
                    return Err(e);
                }
                self.binding = active;
            }
            Action::Editing(active) => self.editing = active,
            Action::Choose(picker) => {
                ensure!(!self.recording(), "请先结束录音，再打开选择窗口。");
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
                    !self.recording() && self.monitor.is_none(),
                    "请先结束当前录音。"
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
                ensure!(!self.recording(), "请先结束当前录音。");
                ensure!(self.tray.watches_sessions, "无法监听锁屏，已暂停录音。");
                if self.window.showing_record() {
                    self.begin(
                        foreground_external().unwrap_or(0),
                        RecordKind::Local { device, format },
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
                self.history.stop(&mut self.window);
                self.last_export_interrupt.store(true, Ordering::Release);
            }
            Action::PauseHotkey(paused) => {
                self.paused = paused;
            }
            Action::Inspect(indices) => self.history.inspect(indices),
            Action::Waveform(id) => {
                if let Some(library) = &self.library {
                    let target = id.clone();
                    if let Err(error) = self.history.waveform(id, library, &self.queue)
                        && let Some(target) = target
                    {
                        self.window.set_waveform(&target, Err(error));
                    }
                }
            }
            Action::Favorite(ref id, value) => {
                let title = self.clip_title(id);
                self.window.set_metadata(id, &title, value);
                self.submit_task(Task::Meta(MetaOp::Favorite(id.clone(), value)));
            }
            Action::Rename(ref id, ref title) => {
                self.submit_task(Task::Meta(MetaOp::Rename(id.clone(), title.clone())));
                self.window.title_saved(id);
            }
            Action::PlayRange(id, range)
                if self.window.editing_clip(&id) || self.window.in_studio() =>
            {
                self.play_clip(id, range, false, 1.0)?;
            }
            Action::PlayRange(..) => {}
            Action::Play(id) => {
                self.play_clip(id, (0.0..1.0).into(), false, 1.0)?;
            }
            Action::PlayStudio(req) => self.play_studio_request(req)?,
            Action::Seek(id, fraction) => self.history.seek(&id, fraction),
            Action::Stop => self.history.stop(&mut self.window),
            Action::Reveal(id) => {
                let library = self.library.as_ref().context("录音列表无法加载。")?;
                let file = library.preview_path(history::find(library, &id)?)?;
                system::reveal(&file)?;
            }
            Action::Drag(id) => {
                let library = self.library.as_ref().context("录音列表无法加载。")?;
                let clip = history::find(library, &id)?.clone();
                let file = library.open_recording(&clip)?;
                self.history.stop(&mut self.window);
                self.keys.set_enabled(false);
                let result = system::drag(&file.path);
                self.sync_input();
                result.context("拖出录音失败。")?;
            }
            Action::SaveCopy(id, destination) => {
                self.submit_task(Task::SaveCopy { id, destination });
                self.present(Phase::Processing, "正在另存副本");
            }
            Action::Export(selection, destination) => {
                self.export_selection(selection, Some(destination), false, CodexMode::Local, None)
            }
            Action::CopySelection(selection) => self.export_selection(
                selection,
                None,
                false,
                CodexMode::CopyOnly,
                self.active_preset.clone(),
            ),
            Action::Refresh => self.refresh_devices(),
            Action::Copy(id) => self.copy_clip(&id),
            Action::OpenFolder => system::open_folder(&self.settings.folder)?,
            Action::SaveEditAsNew(id, doc, format) => {
                self.submit_task(Task::SaveEditAsNew { id, doc, format });
                self.present(Phase::Processing, "正在保存为新录音");
            }
            Action::DeliverSelection(selection, mode) => {
                let (session, guard_token) = self.new_guard_for_delivery(None);
                let deliver = mode != CodexMode::Local && mode != CodexMode::CopyOnly;
                self.submit_task(Task::Export {
                    selection,
                    destination: None,
                    preset: None,
                    deliver,
                    mode,
                    session,
                    guard_token,
                    interrupted: Arc::new(AtomicBool::new(false)),
                    expected_clipboard: delivery::clipboard_sequence(),
                });
            }
            Action::DeliverClip(id, mode) => {
                let (session, guard_token) = self.new_guard_for_delivery(None);
                self.submit_task(Task::CopyOrDeliver {
                    id,
                    deliver: mode != CodexMode::Local && mode != CodexMode::CopyOnly,
                    mode,
                    session,
                    guard_token,
                    interrupted: Arc::new(AtomicBool::new(false)),
                    expected_clipboard: delivery::clipboard_sequence(),
                });
            }
            Action::SetEditDoc(id, doc) => {
                self.submit_task(Task::Meta(MetaOp::EditDoc(id, doc)));
            }
            Action::SetMarkers(id, markers) => {
                self.submit_task(Task::Meta(MetaOp::Markers(id, markers)));
            }
            Action::SetTags(id, tags) => {
                self.submit_task(Task::Meta(MetaOp::Tags(id, tags)));
            }
            Action::SetNote(id, note) => {
                self.submit_task(Task::Meta(MetaOp::Note(id, note)));
            }
            Action::SplitByMarkers(id, ranges) => {
                if ranges.is_empty() {
                    self.window.feedback("请先添加至少 1 个标记再切片。", true);
                } else {
                    self.submit_task(Task::SplitByMarkers {
                        id,
                        ranges,
                        format: self.settings.format,
                    });
                }
            }
            Action::BatchFavorite(ids, value) => {
                self.submit_task(Task::Meta(MetaOp::BatchFavorite(ids, value)));
            }
            Action::BatchAddTags(ids, tags) => {
                let tags = voice_drop::config::clean_tags(tags)?;
                if !tags.is_empty() {
                    self.submit_task(Task::Meta(MetaOp::BatchTags(ids, tags)));
                }
            }
            Action::BatchExportTo(ids, format, preset_id, folder) => {
                self.submit_task(Task::BatchExport {
                    ids,
                    format,
                    preset_id,
                    folder,
                });
                self.present(Phase::Processing, "正在批量导出");
            }
            Action::BatchMerge(ids) => {
                self.submit_task(Task::BatchMerge {
                    ids,
                    format: self.settings.format,
                });
                self.present(Phase::Processing, "正在合并录音");
            }
            Action::Trash(id) => {
                self.submit_task(Task::Meta(MetaOp::Trash(id)));
            }
            Action::BatchTrash(ids) => {
                self.history.stop(&mut self.window);
                self.submit_task(Task::Meta(MetaOp::BatchTrash(ids)));
            }
            Action::RestoreBatch(ids) => {
                self.submit_task(Task::Meta(MetaOp::Restore(ids)));
            }
            Action::PurgeBatch(ids) => {
                self.history.stop(&mut self.window);
                self.submit_task(Task::Meta(MetaOp::Purge(ids)));
            }
            Action::EmptyTrash => {
                self.history.stop(&mut self.window);
                self.submit_task(Task::Meta(MetaOp::EmptyTrash));
            }
            Action::CleanupTrash => {
                self.submit_task(Task::Meta(MetaOp::CleanupTrash(
                    self.settings.library_prefs.trash_keep_days,
                )));
            }
            Action::ImportAudioFiles(files) => {
                if !files.is_empty() {
                    self.submit_task(Task::ImportAudio {
                        files,
                        format: self.settings.format,
                    });
                    self.present(Phase::Processing, "正在导入音频");
                }
            }
            Action::MigrateStorageTo(new_folder) => {
                ensure!(!self.recording(), "请先结束当前录音，再迁移存储目录。");
                self.history.stop(&mut self.window);
                self.submit_task(Task::MigrateStorage { new_folder });
                self.present(Phase::Processing, "正在迁移存储目录");
            }
            Action::RunDiagnostics => self.start_diagnostics(),
            Action::SimulateDelivery(text) => {
                let report = self.simulate_delivery_report(&text);
                self.window.set_diag_text(&report);
            }
            Action::RetryFailedJobs => {
                if let Some(worker) = &self.worker {
                    worker.retry_failed();
                    self.window.feedback("正在重新执行失败的后台任务…", false);
                }
            }
            Action::PaletteCommand(action) => self.palette_command(action)?,
            Action::ImportConfigBundle(incoming) => self.import_config(incoming)?,
        }
        Ok(())
    }

    fn command(&mut self, command: Command) -> Result<()> {
        match command {
            Command::Settings => self.show(),
            Command::History => {
                self.show();
                self.window.show_history();
                self.refresh_history();
            }
            Command::Pause | Command::Resume => {
                if !self.recording() {
                    self.paused = command == Command::Pause;
                }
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
            Command::Copy | Command::Retry => self.copy_last()?,
            Command::Folder => system::open_folder(&self.settings.folder)?,
            Command::RetryFailed => {
                if let Some(worker) = &self.worker {
                    worker.retry_failed();
                }
            }
            Command::Diagnostics => self.start_diagnostics(),
            Command::Error => {
                if let Some(text) = &self.last_error {
                    self.history.stop(&mut self.window);
                    system::alert(text);
                    self.sync_input();
                }
            }
            Command::Exit => self.exit(),
        }
        Ok(())
    }

    fn menu(&mut self) -> Result<()> {
        use Command::*;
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
            items.push((if self.paused { Resume } else { Pause }, self.available()));
        }
        let last = self.library.as_ref().and_then(Library::latest);
        items.push((
            if last.is_some_and(|c| c.pending) {
                Retry
            } else {
                Copy
            },
            last.is_some(),
        ));
        items.push((Folder, true));
        let failed = self.worker.as_ref().map_or(0, Worker::failed_count);
        items.push((RetryFailed, failed > 0));
        items.push((Diagnostics, true));
        if self.last_error.is_some() {
            items.push((Error, true));
        }
        items.push((Exit, true));
        let labels = vec![(RetryFailed, format!("重试失败任务 ({failed})"))];
        self.tray.menu_with_labels(&items, &labels)
    }

    fn show(&mut self) {
        let startup = Startup::read();
        self.window
            .show(&self.settings, startup.as_ref().is_ok_and(Startup::enabled));
        self.update_status();
        if let Err(e) = startup {
            self.report(format!("{e:#}"));
        }
        if self.window.viewing_history() {
            self.refresh_history();
        }
    }

    fn save(&mut self, mut settings: Settings, startup: bool) -> Result<()> {
        self.stop_test();
        if self.recording() && settings.hotkey != self.settings.hotkey {
            bail!("录音中不能更换主快捷键，请先结束录音再保存。");
        }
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
        if let Some(worker) = &self.worker {
            worker.sync_settings(&self.settings);
        }
        self.apply_overlay_theme();
        self.overlay
            .set_target("", self.settings.codex_mode().label());
        self.window.hide();
        Ok(())
    }

    fn persist_runtime_settings(&mut self) {
        self.settings.onboarded = true;
        if let Err(e) = self.settings.save(&self.root) {
            self.window.notice(&format!("保存配置失败：{e:#}"));
        }
        self.window.sync_palette_settings(&self.settings);
        if let Some(worker) = &self.worker {
            worker.sync_settings(&self.settings);
        }
        if let Err(e) = configure(&mut self.keys, &self.settings) {
            self.report(format!("更新快捷键配置失败：{e:#}"));
        }
        self.apply_overlay_theme();
        self.sync_input();
    }

    fn apply_overlay_theme(&mut self) {
        let dark = match self.settings.theme {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::System => system_is_dark(),
        };
        self.overlay
            .configure(&self.settings.overlay, dark, self.settings.accent.rgb());
    }

    fn import_config(&mut self, incoming: Settings) -> Result<()> {
        let merged = library2::apply_config_bundle(&self.settings, incoming)?;
        merged.hotkey.check_conflict()?;
        let changes = library2::summarize_changes(&self.settings, &merged);
        let old = self.settings.clone();
        configure(&mut self.keys, &merged)?;
        if let Err(e) = merged.save(&self.root) {
            let _ = configure(&mut self.keys, &old);
            return Err(e).context("导入配置保存失败，已保留原配置。");
        }
        self.settings = merged;
        self.configured = true;
        if let Some(worker) = &self.worker {
            worker.sync_settings(&self.settings);
        }
        self.apply_overlay_theme();
        self.window.apply_imported_settings(&self.settings);
        self.sync_input();
        self.window
            .feedback(&format!("配置已导入（{} 项变更）。", changes.len()), false);
        Ok(())
    }

    fn export_selection(
        &mut self,
        selection: Selection,
        destination: Option<PathBuf>,
        deliver: bool,
        mode: CodexMode,
        preset: Option<ExportPreset>,
    ) {
        let (session, guard_token) = if destination.is_none() && deliver {
            self.new_guard_for_delivery(None)
        } else {
            (None, 0)
        };
        let interrupt = Arc::new(AtomicBool::new(false));
        self.last_export_interrupt = interrupt.clone();
        self.submit_task(Task::Export {
            selection,
            destination,
            preset,
            deliver,
            mode,
            session,
            guard_token,
            interrupted: interrupt,
            expected_clipboard: delivery::clipboard_sequence(),
        });
    }

    fn copy_clip(&mut self, id: &str) {
        self.submit_task(Task::CopyOrDeliver {
            id: id.to_string(),
            deliver: false,
            mode: CodexMode::CopyOnly,
            session: None,
            guard_token: 0,
            interrupted: Arc::new(AtomicBool::new(false)),
            expected_clipboard: delivery::clipboard_sequence(),
        });
    }

    fn copy_last(&mut self) -> Result<()> {
        let id = {
            let library = self.library.as_ref().context("录音列表无法加载。")?;
            library.latest().context("未找到可用录音。")?.id.clone()
        };
        self.copy_clip(&id);
        self.present(Phase::Processing, "正在复制上一条录音");
        Ok(())
    }

    fn play_clip(
        &mut self,
        id: String,
        range: audio::Excerpt,
        loop_range: bool,
        speed: f32,
    ) -> Result<()> {
        ensure!(!self.recording(), "请先结束当前录音，再试听。");
        let library = self.library.as_ref().context("录音列表无法加载。")?;
        self.history.play_studio(
            id,
            range,
            loop_range,
            speed,
            library,
            &mut self.window,
            &self.queue,
        )
    }

    fn play_studio_request(&mut self, req: StudioPlayRequest) -> Result<()> {
        self.play_clip(req.id, req.excerpt, req.loop_range, req.speed)
    }

    fn clip_title(&self, id: &str) -> String {
        self.library
            .as_ref()
            .and_then(|l| l.items().iter().find(|c| c.id == id))
            .map(|c| c.title.clone())
            .unwrap_or_default()
    }

    fn simulate_delivery_report(&self, text: &str) -> String {
        let q = text.trim();
        if q.is_empty() {
            let hwnd = foreground_external().unwrap_or(self.last_external_hwnd);
            return diag::simulate_delivery_for(&self.settings, hwnd);
        }
        if let Some(hwnd) = parse_hwnd(q) {
            return diag::simulate_delivery_for(&self.settings, hwnd);
        }
        let lower = q.to_lowercase();
        let want_exe = if lower.ends_with(".exe") {
            lower.clone()
        } else {
            format!("{lower}.exe")
        };
        if let Some(hwnd) = find_window_by_query(&lower, &want_exe) {
            return diag::simulate_delivery_for(&self.settings, hwnd);
        }
        let exe = if lower.ends_with(".exe") {
            q.to_string()
        } else {
            format!("{q}.exe")
        };
        let info = profiles::TargetInfo {
            is_codex: exe.eq_ignore_ascii_case("Codex.exe"),
            exe,
            title: q.to_string(),
            family: String::new(),
            hwnd: 0,
        };
        let report = diag::simulate_delivery_for_target(&self.settings, &info);
        format!(
            "{report}\n提示：当前未找到匹配「{q}」的已打开窗口，以上为按进程名/标题关键词匹配的离线规则预演结果。"
        )
    }

    fn refresh_devices(&mut self) {
        self.devices_request += 1;
        let id = self.devices_request;
        let queue = self.queue.clone();
        if let Err(e) = std::thread::Builder::new().spawn(move || {
            queue.post(Event::Devices(id, audio::devices()));
        }) {
            self.window.set_devices(vec![]);
            self.report(format!("无法启动设备枚举线程：{e}"));
        }
    }

    fn start_diagnostics(&mut self) {
        let settings = self.settings.clone();
        let queue = self.queue.clone();
        if let Err(e) = std::thread::Builder::new()
            .name("VoiceDrop.Diag".into())
            .spawn(move || {
                let report = diag::run_all(&settings);
                queue.post(Event::DiagDone(report));
            })
        {
            self.report(format!("无法启动自检线程：{e}"));
        } else {
            self.window
                .notice("正在后台运行 5 项自检（麦克风、热键、编码器、磁盘、投递）…");
        }
    }

    fn submit_cleanup(&mut self) {
        if !self.configured || self.exiting {
            return;
        }
        self.submit_task(Task::Cleanup {
            keep_days: self.settings.keep_days,
            trash_keep_days: self.settings.library_prefs.trash_keep_days,
        });
    }

    fn submit_task(&self, task: Task) {
        if let Some(worker) = &self.worker {
            worker.submit(task);
        }
    }

    fn update_queue_status(&self) {
        let (running, pending, failed, label) = if let Some(worker) = &self.worker {
            let p = worker.pending_count();
            (
                usize::from(p > 0),
                p.saturating_sub(usize::from(p > 0)),
                worker.failed_count(),
                worker.label(),
            )
        } else {
            (0, 0, 0, String::new())
        };
        self.window
            .set_queue_status(running, pending, failed, &label);
    }

    fn new_guard_for_delivery(&mut self, anchor: Option<isize>) -> (Option<Session>, u64) {
        let hwnd = anchor
            .or_else(foreground_external)
            .or_else(|| (self.last_external_hwnd != 0).then_some(self.last_external_hwnd))
            .unwrap_or(0);
        let guard = Guard::start(hwnd);
        let session = guard.session();
        let token = self.alloc_guard_token();
        self.guards.push(GuardEntry {
            token,
            refs: 1,
            _guard: guard,
        });
        (Some(session), token)
    }

    fn alloc_guard_token(&mut self) -> u64 {
        self.next_guard_token = self.next_guard_token.saturating_add(1);
        self.next_guard_token
    }

    fn retain_guard(&mut self, token: u64) {
        if token == 0 {
            return;
        }
        if let Some(entry) = self.guards.iter_mut().find(|e| e.token == token) {
            entry.refs += 1;
        }
    }

    fn release_guard(&mut self, token: u64) {
        if token == 0 {
            return;
        }
        if let Some(index) = self.guards.iter().position(|e| e.token == token) {
            if self.guards[index].refs > 0 {
                self.guards[index].refs -= 1;
            }
            if self.guards[index].refs == 0 {
                self.guards.remove(index);
            }
        }
    }

    fn begin(&mut self, anchor: isize, kind: RecordKind) -> Result<()> {
        if self.capture.is_some() {
            self.window
                .feedback("当前已在录音中，请先结束当前录音。", true);
            return Ok(());
        }
        self.close_popover(true);
        self.pending_studio_open = None;
        self.stop_test();
        self.history.stop(&mut self.window);
        let mut preview_workers = self.history.before_record(&mut self.window);
        if let Some(test) = self.monitor.take() {
            preview_workers.extend(test.cancel());
        }

        let mut settings = self.settings.clone();
        let mut source_mode = settings.audio.source;
        let (local, open_studio, origin_action, talk_mode) = match kind {
            RecordKind::Normal { mode, origin } => (false, false, origin, mode),
            RecordKind::Studio { mode, origin } => (false, true, origin, mode),
            RecordKind::Mix { mode, origin } => {
                source_mode = AudioSourceMode::Mix;
                (false, false, origin, mode)
            }
            RecordKind::Local { device, format } => {
                settings.device_id = device;
                settings.format = format;
                (true, false, None, TalkMode::Toggle)
            }
        };

        let anchor = if anchor != 0 {
            anchor
        } else {
            foreground_external().unwrap_or(0)
        };
        self.last_anchor = anchor;
        let target_info = profiles::TargetInfo::from_hwnd(anchor);
        let mut plan = profiles::resolve_delivery(
            &target_info,
            &settings.profiles,
            settings.format,
            settings.codex_mode(),
        );
        if local {
            plan.mode = CodexMode::Local;
        }
        let base_mode = plan.mode;
        let deliver_default = plan.mode != CodexMode::Local && !open_studio;
        let popover = deliver_default && self.settings.overlay.end_behavior == EndBehavior::Popover;

        let guard = (!local && plan.mode != CodexMode::Local).then(|| Guard::start(anchor));
        let session = guard.as_ref().map(Guard::session);
        let guard_token = if let Some(g) = guard {
            let token = self.alloc_guard_token();
            self.guards.push(GuardEntry {
                token,
                refs: 1,
                _guard: g,
            });
            token
        } else {
            0
        };

        let job_id = self.next_job_id;
        self.next_job_id = self.next_job_id.saturating_add(1);

        let capture = Rc::new(Capture::with_origin(talk_mode, origin_action));
        let control_arc = capture.control.clone();
        *self.active_capture.borrow_mut() = Rc::downgrade(&capture);
        let weak = Rc::downgrade(&capture);
        let queue = self.queue.clone();
        self.overlay.set_clock(control_arc.clock.clone(), move || {
            if let Some(c) = weak.upgrade() {
                c.toggle_pause();
                queue.post(Event::RecordingChanged);
            }
        });
        self.overlay.set_marker_count(0);
        self.overlay
            .set_target(&plan.target_name, plan.mode.label());
        self.overlay.set_popover(None);

        let options = audio::mixer::RecordOptions {
            device_id: settings.device_id.clone(),
            source_mode,
            mic_gain: settings.audio.mic_gain,
            system_gain: settings.audio.system_gain,
            dsp: settings.audio.dsp(),
            preferred_devices: settings.audio.preferred_devices.clone(),
            silence_warn: Duration::from_secs(u64::from(settings.audio.silence_warn_secs)),
            max_duration: Duration::from_secs(u64::from(settings.audio.max_duration_secs)),
            segment_duration: Duration::from_secs(u64::from(settings.audio.auto_segment_secs)),
            live_opus: plan.format == AudioFormat::Ogg,
            force_device_change: Arc::new(AtomicBool::new(false)),
            restart: Some(control_arc.restart.clone()),
        };

        self.jobs.insert(
            job_id,
            JobTrack {
                guard_token,
                base_mode,
                plan: plan.clone(),
                popover,
                deliver: deliver_default,
                session: session.clone(),
                expected_clipboard: control_arc.expected_clipboard.load(Ordering::Acquire),
                preset: self.active_preset.clone(),
                interrupted: control_arc.interrupted.clone(),
            },
        );

        let pending_dir = self
            .library
            .as_ref()
            .map(|l| l.root().join("Pending"))
            .unwrap_or_else(|| self.root.join("Pending"));
        std::fs::create_dir_all(&pending_dir)?;
        let peak = self.peak.clone();
        peak.store(0, Ordering::Relaxed);
        let capture_queue = self.queue.clone();
        let preset = self.active_preset.clone();
        let settings_for_thread = settings.clone();
        let control_for_thread = control_arc.clone();
        let session_for_thread = session;
        let interrupt_flag = control_arc.interrupted.clone();
        tray::interrupt_on_lock(&interrupt_flag);

        let plan_target_name = plan.target_name.clone();
        std::thread::Builder::new()
            .name("VoiceDrop.Capture".into())
            .spawn(move || {
                let _ = history::finish(preview_workers);
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    recording::run_capture(
                        job_id,
                        &pending_dir,
                        settings_for_thread,
                        control_for_thread,
                        options,
                        plan,
                        session_for_thread,
                        open_studio,
                        preset,
                        &peak,
                        &capture_queue,
                    )
                }));
                match result {
                    Ok(Ok(done)) => capture_queue.post(Event::CaptureDone(done)),
                    Ok(Err(e)) => {
                        capture_queue.post(Event::CaptureFailed(job_id, format!("{e:#}")))
                    }
                    Err(_) => capture_queue.post(Event::CaptureFailed(
                        job_id,
                        "录音线程异常退出，已录制的分段仍保留。".into(),
                    )),
                }
            })?;

        self.capture = Some(ActiveCapture {
            job_id,
            capture,
            anchor,
            target_name: plan_target_name.clone(),
            was_silent: false,
            last_paused: false,
        });
        self.last_error = None;
        self.present(
            Phase::Starting,
            &format!("正在打开麦克风 · {}", plan_target_name),
        );
        self.sync_input();
        Ok(())
    }

    fn on_capture_segment(&mut self, job_id: u64, piece: SegmentPiece) {
        let Some(track) = self.jobs.get(&job_id).cloned() else {
            return;
        };
        let deliver = track.deliver && !track.popover;
        let spec = worker::SegmentSpec {
            job_id,
            guard_token: track.guard_token,
            last: false,
            clip: piece.clip,
            duration: piece.duration,
            peak: piece.peak,
            deliver,
            open_studio: false,
            popover: false,
            plan: track.plan.clone(),
            preset: track.preset.clone(),
            session: track.session.clone(),
            interrupted: track.interrupted.clone(),
            expected_clipboard: track.expected_clipboard,
        };
        self.retain_guard(spec.guard_token);
        self.submit_task(Task::Segment(Box::new(worker::SegmentJob {
            spec,
            opus: piece.opus,
        })));
    }

    fn on_capture_done(&mut self, done: CaptureDone) {
        if self
            .capture
            .as_ref()
            .is_some_and(|active| active.job_id == done.job_id)
        {
            self.capture = None;
            *self.active_capture.borrow_mut() = Weak::new();
        }
        let Some(track) = self.jobs.get(&done.job_id).cloned() else {
            self.release_guard(0);
            return;
        };

        let popover_enabled = track.popover
            || (self.settings.overlay.end_behavior == EndBehavior::Popover && track.deliver);
        if popover_enabled && let Some(t) = self.jobs.get_mut(&done.job_id) {
            t.popover = true;
        }

        if done.cancelled || done.short {
            for seg in &done.final_segments {
                let wav = self
                    .root
                    .join("Pending")
                    .join(format!("{}.wav", seg.clip.id));
                let _ = remove_if_present(&wav);
            }
            let early = done.emitted_early;
            let msg = if done.cancelled {
                if early > 0 {
                    format!("已取消后续录音（已保留前 {early} 段）")
                } else {
                    "录音已取消".to_string()
                }
            } else {
                "录音太短，已忽略".to_string()
            };
            self.close_popover(true);
            self.present(Phase::Cancel, &msg);
            sound::play(&self.settings.sound, SoundEvent::Cancel);
            self.jobs.remove(&done.job_id);
            self.release_guard(track.guard_token);
            self.sync_input();
            return;
        }

        let plan = done.plan.clone();
        let session = done.session.clone();
        let preset = done.preset.clone();
        let interrupted = track.interrupted.clone();
        let expected = done.expected_clipboard;
        let popover_flag = popover_enabled;
        let deliver_flag = track.deliver && !done.interrupted && done.mode != CodexMode::Local;

        let count = done.final_segments.len();
        for (i, seg) in done.final_segments.into_iter().enumerate() {
            let last = i + 1 == count;
            let open_studio = last && done.open_studio;
            let popover_seg = last && popover_flag && !open_studio;
            let deliver = deliver_flag && !open_studio && !popover_seg;
            let mut clip = seg.clip;
            clip.format = preset.as_ref().map(|p| p.format).unwrap_or(plan.format);
            let peak = if seg.peak > 0.0 {
                seg.peak
            } else {
                done.max_peak
            };
            let spec = worker::SegmentSpec {
                job_id: done.job_id,
                guard_token: track.guard_token,
                last,
                clip,
                duration: seg.duration,
                peak,
                deliver,
                open_studio,
                popover: popover_seg,
                plan: plan.clone(),
                preset: preset.clone(),
                session: session.clone(),
                interrupted: interrupted.clone(),
                expected_clipboard: expected,
            };
            self.retain_guard(spec.guard_token);
            self.submit_task(Task::Segment(Box::new(worker::SegmentJob {
                spec,
                opus: seg.opus,
            })));
        }
        if done.limit_reached {
            self.window
                .feedback("已达到最长录音时长，自动保存录音。", false);
        } else if done.had_device_outage {
            self.window
                .feedback("录音期间发生过设备中断，已自动恢复并保留录音。", false);
        }
        self.jobs.remove(&done.job_id);
        self.release_guard(track.guard_token);
        self.refresh_history();
        self.sync_input();
    }

    fn on_capture_failed(&mut self, job_id: u64, message: String) {
        if self
            .capture
            .as_ref()
            .is_some_and(|active| active.job_id == job_id)
        {
            self.capture = None;
            *self.active_capture.borrow_mut() = Weak::new();
        }
        if let Some(track) = self.jobs.remove(&job_id) {
            self.release_guard(track.guard_token);
        }
        self.last_error = Some(message.clone());
        self.report(format!("录音中断：{message}\n已录制的部分已尽可能保留。"));
        if !self.recording() {
            self.present(Phase::Error, "录音中断，已尽量保留音频");
        }
        sound::play(&self.settings.sound, SoundEvent::Alert);
        self.refresh_history();
    }

    fn on_worker_done(&mut self, done: WorkerDone) -> Result<()> {
        self.library = Some(done.library);
        let token = done.guard_token;
        let tag = done.tag.clone();
        if token != 0 {
            self.release_guard(token);
        }
        match done.outcome {
            Ok(result) => self.handle_task_success(tag, result)?,
            Err(e) => {
                if e.chain().any(|c| c.is::<audio::ExportCancelled>()) {
                    self.present(Phase::Cancel, "导出已取消");
                    if self.window.is_visible() {
                        self.window.feedback("导出已取消", false);
                    }
                    sound::play(&self.settings.sound, SoundEvent::Cancel);
                    self.refresh_history();
                    self.sync_input();
                    return Ok(());
                }
                let text = format!("{e:#}");
                self.last_error = Some(text.clone());
                let gentle = matches!(tag, TaskTag::Meta | TaskTag::Cleanup);
                if self.window.is_visible() {
                    if gentle {
                        self.window.feedback(&text, true);
                    } else {
                        self.window.notice(&text);
                    }
                } else if !gentle {
                    self.tray.notice(&text);
                }
                if !gentle {
                    if !self.recording() {
                        self.present(Phase::Error, "任务失败，录音已保留，可在托盘重试");
                    }
                    sound::play(&self.settings.sound, SoundEvent::Alert);
                }
            }
        }
        self.refresh_history();
        self.sync_input();
        Ok(())
    }

    fn handle_task_success(&mut self, tag: TaskTag, result: TaskResult) -> Result<()> {
        match result {
            TaskResult::Quiet => {}
            TaskResult::Feedback(fb) => {
                let is_segment = matches!(tag, TaskTag::Segment { .. });
                let segment_last = matches!(tag, TaskTag::Segment { last: true, .. });
                let quiet_during_record =
                    (is_segment && !segment_last && self.recording()) || self.recording();
                if !quiet_during_record || fb.phase == Phase::Error {
                    self.present(fb.phase, &fb.message);
                }
                if self.window.is_visible() && fb.phase != Phase::Attached {
                    self.window
                        .feedback(&fb.message, fb.phase == Phase::Warning);
                }
                if let Some(detail) = &fb.detail {
                    if self.window.is_visible() {
                        self.window.notice(detail);
                    }
                    self.last_error = Some(detail.clone());
                }
                if !self.recording() {
                    match fb.phase {
                        Phase::Attached | Phase::Success => {
                            sound::play(&self.settings.sound, SoundEvent::Success)
                        }
                        Phase::Cancel => sound::play(&self.settings.sound, SoundEvent::Cancel),
                        Phase::Warning => {
                            if fb.message.contains("复制")
                                || fb.detail.as_deref().is_some_and(|d| d.contains("已复制"))
                            {
                                sound::play(&self.settings.sound, SoundEvent::Fallback);
                            }
                        }
                        Phase::Error => sound::play(&self.settings.sound, SoundEvent::Alert),
                        _ => {}
                    }
                }

                if let Some(clip_id) = fb.review.clone() {
                    if let TaskTag::Segment {
                        last: true,
                        open_studio,
                        popover,
                        ..
                    } = tag
                    {
                        if open_studio {
                            self.open_studio_when_ready(&clip_id);
                        } else if popover && !self.exiting && !self.recording() {
                            self.open_popover_for_clip(&clip_id);
                        } else if !popover
                            && self.window.is_visible()
                            && self.window.showing_record()
                        {
                            self.window.show_new_recording(clip_id);
                        }
                    } else if self.window.is_visible()
                        && self.window.showing_record()
                        && matches!(fb.phase, Phase::Success | Phase::Warning)
                    {
                        self.window.show_new_recording(clip_id);
                    }
                }
            }
            TaskResult::Batch { message, folder } => {
                self.window.feedback(&message, false);
                self.window.notice(&message);
                self.present(Phase::Success, "批量导出完成");
                if let Some(folder) = folder {
                    let _ = system::open_folder(&folder);
                }
            }
            TaskResult::Imported { ids } => {
                self.window
                    .feedback(&format!("已导入 {} 条音频", ids.len()), false);
                if let Some(first) = ids.first() {
                    self.open_studio_when_ready(first);
                }
            }
            TaskResult::Merged { id, .. } => {
                if matches!(tag, TaskTag::SaveEditAsNew { .. }) {
                    self.open_studio_when_ready(&id);
                } else {
                    self.window.feedback("合并完成，已加入录音库", false);
                    self.present(Phase::Success, "已合并为新录音");
                }
            }
            TaskResult::Split { ids } => {
                self.window
                    .feedback(&format!("已按标记切分为 {} 个片段", ids.len()), false);
                self.present(Phase::Success, &format!("已切分为 {} 段", ids.len()));
            }
            TaskResult::Migrated {
                new_folder,
                moved,
                leftovers,
            } => {
                self.settings.folder = new_folder;
                if let Err(e) = self.settings.save(&self.root) {
                    self.report(format!("存储目录已迁移，但保存设置失败：{e:#}"));
                }
                if let Some(worker) = &self.worker {
                    worker.sync_settings(&self.settings);
                }
                self.window.apply_imported_settings(&self.settings);
                let mut text = format!("存储迁移完成：已迁移 {moved} 个文件");
                if leftovers > 0 {
                    text.push_str(&format!("（{leftovers} 个旧文件正被占用，已保留在原目录）"));
                }
                self.window.feedback(&text, false);
                self.present(Phase::Success, "存储迁移完成");
            }
        }
        Ok(())
    }

    fn open_popover_for_clip(&mut self, clip_id: &str) {
        let Some(library) = &self.library else {
            return;
        };
        let Ok(clip) = history::find(library, clip_id).cloned() else {
            return;
        };
        self.close_popover(true);
        let target = profiles::TargetInfo::from_hwnd(self.last_external_hwnd);
        let plan = profiles::resolve_delivery(
            &target,
            &self.settings.profiles,
            clip.format,
            self.settings.codex_mode(),
        );
        let anchor = if self.last_external_hwnd != 0 {
            self.last_external_hwnd
        } else {
            self.last_anchor
        };
        let guard = Guard::start(anchor);
        let session = guard.session();
        let token = self.alloc_guard_token();
        self.guards.push(GuardEntry {
            token,
            refs: 1,
            _guard: guard,
        });
        let timeout = self.settings.overlay.popover_timeout_secs;
        let default_label = format!("{} · {}", plan.target_name, plan.mode.label());
        let title = if clip.title.is_empty() {
            clip.label()
        } else {
            clip.title.clone()
        };
        let spec = PopoverSpec {
            title,
            default_label: default_label.clone(),
            remaining_secs: timeout,
            can_preview: true,
        };
        self.overlay.set_popover(Some(spec));
        self.present(Phase::Success, "录音已就绪");
        self.popover = Some(ActivePopover {
            clip_id: clip.id,
            session: Some(session),
            mode: plan.mode,
            interrupted: Arc::new(AtomicBool::new(false)),
            expected: delivery::clipboard_sequence(),
            guard_token: token,
            started: Instant::now(),
            timeout_secs: timeout,
            default_label,
            last_shown_sec: timeout,
        });
    }

    fn close_popover(&mut self, complete_local: bool) {
        if let Some(pop) = self.popover.take() {
            self.overlay.set_popover(None);
            if complete_local {
                self.submit_task(Task::Meta(MetaOp::Complete(pop.clip_id)));
            }
            self.release_guard(pop.guard_token);
        } else if self.overlay.is_popover_open() {
            self.overlay.set_popover(None);
        }
    }

    fn tick_popover(&mut self, now: Instant) {
        if self.exiting {
            return;
        }
        let Some(pop) = &mut self.popover else {
            return;
        };
        if self.history.playing() {
            // 试听期间暂停倒计时，让用户听完整段再决定。
            pop.started += Duration::from_millis(100);
            return;
        }
        let remaining = if pop.timeout_secs == 0 {
            0
        } else {
            let elapsed = now.saturating_duration_since(pop.started).as_secs() as u32;
            pop.timeout_secs.saturating_sub(elapsed)
        };
        if pop.timeout_secs > 0 && remaining == 0 {
            self.popover_default_action();
            return;
        }
        if remaining != pop.last_shown_sec {
            if let Some(pop) = &mut self.popover {
                pop.last_shown_sec = remaining;
            }
            let title = self
                .popover
                .as_ref()
                .and_then(|p| {
                    self.library.as_ref().and_then(|l| {
                        l.items().iter().find(|c| c.id == p.clip_id).map(|c| {
                            if c.title.is_empty() {
                                c.label()
                            } else {
                                c.title.clone()
                            }
                        })
                    })
                })
                .unwrap_or_else(|| "录音已就绪".into());
            if let Some(pop) = &self.popover {
                self.overlay.set_popover(Some(PopoverSpec {
                    title,
                    default_label: pop.default_label.clone(),
                    remaining_secs: remaining,
                    can_preview: true,
                }));
            }
        }
    }

    fn popover_default_action(&mut self) {
        let Some(pop) = self.popover.take() else {
            return;
        };
        self.overlay.set_popover(None);
        // 保留 guard 到后台投递任务结束（guard 引用转交给任务）。
        self.submit_task(Task::CopyOrDeliver {
            id: pop.clip_id,
            deliver: pop.mode != CodexMode::Local,
            mode: pop.mode,
            session: pop.session,
            guard_token: pop.guard_token,
            interrupted: pop.interrupted,
            expected_clipboard: pop.expected,
        });
        self.present(Phase::Processing, "正在按默认动作投递");
    }

    fn tick_overlay_events(&mut self) {
        for event in self.overlay.take_events() {
            match event {
                OverlayEvent::Marker => {
                    if let Some(capture) = self.capture() {
                        let n = capture.control.add_marker();
                        self.overlay.set_marker_count(n);
                    }
                }
                OverlayEvent::Restart => {
                    let _ = self.hotkey_action(HotkeyAction::Restart, true, 0);
                }
                OverlayEvent::Reroute => {
                    let _ = self.hotkey_action(HotkeyAction::Reroute, true, 0);
                }
                OverlayEvent::PopoverPlay => {
                    if let Some(pop) = &self.popover {
                        let id = pop.clip_id.clone();
                        if let Err(e) = self.play_clip(id, (0.0..1.0).into(), false, 1.0) {
                            self.window.notice(&format!("{e:#}"));
                        }
                    }
                }
                OverlayEvent::PopoverTrim | OverlayEvent::PopoverStudio => {
                    if let Some(pop) = self.popover.take() {
                        self.overlay.set_popover(None);
                        self.submit_task(Task::Meta(MetaOp::Complete(pop.clip_id.clone())));
                        self.release_guard(pop.guard_token);
                        self.open_studio_when_ready(&pop.clip_id);
                    }
                }
                OverlayEvent::PopoverDeliver | OverlayEvent::PopoverConfirm => {
                    self.popover_default_action();
                }
                OverlayEvent::PopoverCopy => {
                    if let Some(pop) = self.popover.take() {
                        self.overlay.set_popover(None);
                        self.release_guard(pop.guard_token);
                        self.copy_clip(&pop.clip_id);
                    }
                }
                OverlayEvent::PopoverFavorite => {
                    if let Some(pop) = self.popover.take() {
                        self.overlay.set_popover(None);
                        let fav = !self
                            .library
                            .as_ref()
                            .and_then(|l| l.items().iter().find(|c| c.id == pop.clip_id))
                            .map(|c| c.favorite)
                            .unwrap_or(false);
                        self.submit_task(Task::Meta(MetaOp::Favorite(pop.clip_id.clone(), fav)));
                        self.submit_task(Task::Meta(MetaOp::Complete(pop.clip_id)));
                        self.release_guard(pop.guard_token);
                        self.present(
                            Phase::Success,
                            if fav {
                                "已收藏并保存"
                            } else {
                                "已取消收藏并保存"
                            },
                        );
                    }
                }
                OverlayEvent::PopoverDiscard => {
                    if let Some(pop) = self.popover.take() {
                        self.overlay.set_popover(None);
                        self.submit_task(Task::Meta(MetaOp::Trash(pop.clip_id.clone())));
                        self.submit_task(Task::Meta(MetaOp::Complete(pop.clip_id)));
                        self.release_guard(pop.guard_token);
                        self.present(Phase::Cancel, "已移入回收站");
                    }
                }
                OverlayEvent::PopoverDismiss => {
                    self.popover_default_action();
                }
            }
        }
        self.sync_input();
    }

    fn update_overlay_audio(&mut self) {
        if let Some(capture) = self.capture() {
            let mic = f32::from_bits(capture.control.mic_level.load(Ordering::Relaxed));
            let sys = f32::from_bits(capture.control.sys_level.load(Ordering::Relaxed));
            let silent = capture.control.silent.load(Ordering::Acquire);
            let online = capture.control.mic_online.load(Ordering::Acquire);
            self.overlay.set_audio_status(mic, sys, silent, online);
        }
    }

    fn check_overlay_pos(&mut self) {
        let pos = self.position_handle.lock().ok().and_then(|p| *p);
        if let Some(p) = pos
            && self.settings.overlay.pos != Some(p)
        {
            self.settings.overlay.pos = Some(p);
            let _ = self.settings.save(&self.root);
        }
    }

    fn palette_command(&mut self, action: PaletteAction) -> Result<()> {
        match action {
            PaletteAction::StartRecord => {
                let hwnd = foreground_external().unwrap_or(self.last_external_hwnd);
                self.begin(
                    hwnd,
                    RecordKind::Normal {
                        mode: TalkMode::Toggle,
                        origin: None,
                    },
                )?;
            }
            PaletteAction::StartStudioRecord => {
                let hwnd = foreground_external().unwrap_or(self.last_external_hwnd);
                self.begin(
                    hwnd,
                    RecordKind::Studio {
                        mode: TalkMode::Toggle,
                        origin: None,
                    },
                )?;
            }
            PaletteAction::StartMixRecord => {
                let hwnd = foreground_external().unwrap_or(self.last_external_hwnd);
                self.begin(
                    hwnd,
                    RecordKind::Mix {
                        mode: TalkMode::Toggle,
                        origin: None,
                    },
                )?;
            }
            PaletteAction::TogglePauseRecording => {
                if let Some(c) = self.capture() {
                    c.toggle_pause();
                }
            }
            PaletteAction::FinishRecording => self.finish(),
            PaletteAction::CancelRecording => self.cancel(),
            PaletteAction::TogglePauseAllHotkeys => {
                self.paused = !self.paused;
                self.sync_input();
            }
            PaletteAction::CopyLastRecording => {
                self.copy_last()?;
            }
            PaletteAction::SetCodexMode(mode) => {
                self.settings.set_codex_mode(mode);
                self.overlay.set_target("", mode.label());
                self.persist_runtime_settings();
            }
            PaletteAction::SetAudioFormat(format) => {
                self.settings.format = format;
                self.persist_runtime_settings();
            }
            PaletteAction::SetSourceMode(mode) => {
                self.settings.audio.source = mode;
                self.persist_runtime_settings();
            }
            PaletteAction::SelectDevice(id) => {
                self.settings.device_id = Some(id);
                self.persist_runtime_settings();
            }
            PaletteAction::SelectDefaultDevice => {
                self.settings.device_id = None;
                self.persist_runtime_settings();
            }
            PaletteAction::ToggleDenoise => {
                self.settings.audio.denoise = !self.settings.audio.denoise;
                self.persist_runtime_settings();
            }
            PaletteAction::ToggleHighpass => {
                self.settings.audio.highpass = !self.settings.audio.highpass;
                self.persist_runtime_settings();
            }
            PaletteAction::ToggleAgc => {
                self.settings.audio.agc = !self.settings.audio.agc;
                self.persist_runtime_settings();
            }
            PaletteAction::ToggleGate => {
                self.settings.audio.gate = !self.settings.audio.gate;
                self.persist_runtime_settings();
            }
            PaletteAction::ToggleClearVoice => {
                self.settings.audio.clear_voice = !self.settings.audio.clear_voice;
                self.persist_runtime_settings();
            }
            PaletteAction::SetTheme(theme) => {
                self.settings.theme = theme;
                self.persist_runtime_settings();
            }
            PaletteAction::SetAccent(accent) => {
                self.settings.accent = accent;
                self.persist_runtime_settings();
            }
            PaletteAction::CycleOverlayStyle => {
                self.settings.overlay.style = self.settings.overlay.style.next();
                self.persist_runtime_settings();
            }
            PaletteAction::ToggleOverlayEndBehavior => {
                self.settings.overlay.end_behavior = match self.settings.overlay.end_behavior {
                    EndBehavior::Dismiss => EndBehavior::Popover,
                    EndBehavior::Popover => EndBehavior::Dismiss,
                };
                self.persist_runtime_settings();
            }
            PaletteAction::ApplyExportPreset(id) => {
                let presets = voice_drop::config::builtin_presets();
                let found = self
                    .settings
                    .export_presets
                    .iter()
                    .find(|p| p.id == id)
                    .or_else(|| presets.iter().find(|p| p.id == id))
                    .cloned();
                if let Some(preset) = found {
                    self.active_preset = Some(preset.clone());
                    if self.window.in_studio() {
                        self.window.apply_preset_to_studio(&preset.id);
                        self.window
                            .feedback(&format!("已将预设「{}」套用到当前剪辑", preset.name), false);
                    } else {
                        self.window.feedback(
                            &format!("已选用导出预设：{}（下次录音生效）", preset.name),
                            false,
                        );
                    }
                    self.present(Phase::Success, &format!("预设：{}", preset.name));
                } else {
                    self.window.feedback("未找到该导出预设", true);
                }
            }
            PaletteAction::OpenPage(page) => {
                self.show();
                self.window.open_palette_page(page);
            }
            PaletteAction::OpenRecording(id) => {
                self.open_studio_when_ready(&id);
            }
        }
        Ok(())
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
        self.close_popover(false);
    }

    fn exit(&mut self) {
        self.exiting = true;
        self.stop_test();
        self.history.leave(&mut self.window);
        self.keys.set_enabled(false);
        if let Some(capture) = self.capture() {
            capture.control.interrupt();
        }
    }

    fn open_studio_when_ready(&mut self, id: &str) {
        if !self
            .library
            .as_ref()
            .is_some_and(|l| l.items().iter().any(|c| c.id == id))
        {
            return;
        }
        self.show();
        self.pending_studio_open = Some(id.to_string());
        self.refresh_history();
    }

    fn refresh_history(&mut self) {
        if self.window.viewing_history() && !self.exiting {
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

    fn present(&mut self, phase: Phase, text: &str) {
        if !self.exiting {
            let anchor = self
                .capture
                .as_ref()
                .map(|a| a.anchor)
                .unwrap_or(self.last_anchor);
            if let Err(e) = self.overlay.present(phase, text, anchor) {
                self.report(format!("{e:#}"));
            }
        }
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

enum RecordKind {
    Normal {
        mode: TalkMode,
        origin: Option<HotkeyAction>,
    },
    Studio {
        mode: TalkMode,
        origin: Option<HotkeyAction>,
    },
    Mix {
        mode: TalkMode,
        origin: Option<HotkeyAction>,
    },
    Local {
        device: Option<String>,
        format: AudioFormat,
    },
}

fn target_label(target: &str) -> &str {
    if target.trim().is_empty() {
        "当前窗口"
    } else {
        target
    }
}

fn anchor_or(anchor: isize, fallback: isize) -> isize {
    if anchor != 0 { anchor } else { fallback }
}

fn parse_hwnd(text: &str) -> Option<isize> {
    let t = text.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        usize::from_str_radix(hex, 16).ok().map(|v| v as isize)
    } else {
        t.parse::<isize>().ok().filter(|v| *v != 0)
    }
}

fn window_match_score(info: &profiles::TargetInfo, lower: &str, want_exe: &str) -> u8 {
    if info.exe.trim().is_empty() {
        return 0;
    }
    let exe_l = info.exe.to_lowercase();
    if exe_l == want_exe || exe_l == lower {
        4
    } else if info.title.to_lowercase().contains(lower) {
        2
    } else if exe_l.contains(lower) {
        1
    } else {
        0
    }
}

fn find_window_by_query(lower: &str, want_exe: &str) -> Option<isize> {
    unsafe extern "system" fn collect(hwnd: HWND, lparam: isize) -> i32 {
        unsafe {
            if IsWindowVisible(hwnd) != 0 {
                let list = &mut *(lparam as *mut Vec<isize>);
                list.push(hwnd as isize);
            }
        }
        1
    }
    let mut list: Vec<isize> = Vec::new();
    unsafe {
        EnumWindows(Some(collect), (&raw mut list) as isize);
    }
    let our_pid = std::process::id();
    let mut best: Option<(u8, isize)> = None;
    for hwnd in list {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd as HWND, &mut pid) };
        if pid == our_pid || pid == 0 {
            continue;
        }
        let info = profiles::TargetInfo::from_hwnd(hwnd);
        let score = window_match_score(&info, lower, want_exe);
        if score > 0 && best.is_none_or(|(s, _)| score > s) {
            best = Some((score, hwnd));
        }
    }
    best.map(|(_, h)| h)
}

fn foreground_external() -> Option<isize> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        let mut pid = 0u32;
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd, &mut pid);
        let our_pid = std::process::id();
        if pid != 0 && pid != our_pid {
            Some(hwnd as isize)
        } else {
            None
        }
    }
}

fn system_is_dark() -> bool {
    use windows_sys::Win32::System::Registry::*;
    let sub: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
        .encode_utf16()
        .collect();
    let val: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
    let mut data: u32 = 0;
    let mut size = size_of::<u32>() as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut data as *mut u32 as *mut _,
            &mut size,
        )
    };
    if rc == 0 { data == 0 } else { true }
}

fn configure(listener: &mut Listener, settings: &Settings) -> Result<()> {
    let scope = settings.clone();
    listener.configure(settings.hotkey, move |hwnd| scope.allows(hwnd))?;
    let mut bindings = Vec::new();
    for (opt, action) in [
        (&settings.hotkeys.studio, HotkeyAction::RecordStudio),
        (&settings.hotkeys.mix, HotkeyAction::RecordMix),
        (&settings.hotkeys.copy_last, HotkeyAction::CopyLast),
        (&settings.hotkeys.pause_all, HotkeyAction::PauseAll),
        (&settings.hotkeys.marker, HotkeyAction::Marker),
        (&settings.hotkeys.restart, HotkeyAction::Restart),
        (&settings.hotkeys.reroute, HotkeyAction::Reroute),
    ] {
        if let Some(key) = opt {
            bindings.push((action, *key));
        }
    }
    listener.configure_multi(bindings, settings.mode == TalkMode::Hold, &settings.hotkey)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_match_score_prefers_exact_exe_over_title_and_filters_self() {
        let info = |exe: &str, title: &str| profiles::TargetInfo {
            exe: exe.into(),
            title: title.into(),
            family: String::new(),
            is_codex: false,
            hwnd: 1,
        };
        assert_eq!(
            window_match_score(&info("WeChat.exe", "微信"), "wechat", "wechat.exe"),
            4
        );
        assert_eq!(
            window_match_score(
                &info("chrome.exe", "ChatGPT 对话"),
                "chatgpt",
                "chatgpt.exe"
            ),
            2
        );
        assert_eq!(
            window_match_score(&info("WeChatApp.exe", "其它"), "wechat", "wechat.exe"),
            1
        );
        assert_eq!(
            window_match_score(&info("notepad.exe", "无标题"), "wechat", "wechat.exe"),
            0
        );
        assert_eq!(
            window_match_score(&info("", "ChatGPT"), "chatgpt", "chatgpt.exe"),
            0
        );
    }

    #[test]
    fn lock_interrupts_capture_before_the_event_loop_resumes() {
        let capture = Capture::new(TalkMode::Toggle);
        tray::interrupt_on_lock(&capture.control.interrupted);
        assert!(capture.recording());
        tray::simulate_lock();
        assert!(!capture.recording());
    }
}
