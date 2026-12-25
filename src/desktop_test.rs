//! 通过当前测试线程的窗口消息操作真实录音库，文件和设置全部位于临时目录。
use super::*;
use std::{fs, ptr::null_mut, sync::mpsc::RecvTimeoutError};
use voice_drop::storage::Clip;
use windows_sys::Win32::{
    Graphics::Gdi::{InvalidateRect, UpdateWindow},
    System::Threading::GetCurrentThreadId,
    UI::{
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{VK_F2, VK_RETURN},
    },
};

unsafe extern "system" fn find_window(hwnd: HWND, target: isize) -> i32 {
    let mut class = [0; 64];
    let len = unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) };
    if String::from_utf16_lossy(&class[..len as usize]) == "VoiceDrop.Settings" {
        unsafe { *(target as *mut HWND) = hwnd };
        return 0;
    }
    1
}

struct Harness {
    app: Desktop,
    events: Receiver<Event>,
    hwnd: HWND,
    scale: f32,
}

impl Harness {
    fn create(root: PathBuf) -> Result<Self> {
        let mut settings = Settings::load(&root)?;
        settings.restricted = true;
        settings.allowed_apps = vec![format!("{}.exe", uuid::Uuid::new_v4())];
        settings.keep_days = 0;
        settings.format = AudioFormat::Wav;
        settings.set_codex_mode(CodexMode::Local);
        settings.save(&root)?;
        let (mut app, events) = Desktop::create(root)?;
        app.initialize(true);
        ensure!(app.available(), "隔离实例启动失败。{:?}", app.last_error);
        let mut hwnd: HWND = null_mut();
        let scale;
        unsafe {
            EnumThreadWindows(
                GetCurrentThreadId(),
                Some(find_window),
                (&raw mut hwnd) as isize,
            );
            ensure!(!hwnd.is_null(), "未找到当前线程的设置窗口");
            SetWindowLongPtrW(
                hwnd,
                GWL_EXSTYLE,
                (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as isize,
            );
            scale = GetDpiForWindow(hwnd) as f32 / 96.;
            ensure!(
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    -14000,
                    -14000,
                    (864. * scale).round() as i32,
                    (624. * scale).round() as i32,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW
                ) != 0,
                "无法离屏显示窗口"
            );
        }
        app.command(Command::Pause)?;
        app.sync_input();
        Ok(Self {
            app,
            events,
            hwnd,
            scale,
        })
    }

    fn render(&self) {
        unsafe {
            InvalidateRect(self.hwnd, std::ptr::null(), 0);
            UpdateWindow(self.hwnd);
        }
    }

    fn pump_native(&self) {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    fn mouse(&self, msg: u32, x: f32, y: f32) {
        let px = |v: f32| (v * self.scale).round() as isize;
        unsafe { SendMessageW(self.hwnd, msg, 0, px(y) << 16 | px(x)) };
    }

    fn click(&self, x: f32, y: f32) {
        self.pump_native();
        self.render();
        self.mouse(WM_LBUTTONDOWN, x, y);
        self.mouse(WM_LBUTTONUP, x, y);
        self.pump_native();
    }

    fn wait(&mut self, label: &str, condition: impl Fn(&Desktop) -> bool) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            self.pump_native();
            self.render();
            if condition(&self.app) {
                return Ok(());
            }
            ensure!(Instant::now() < deadline, "等待超时：{label}");
            match self.events.recv_timeout(Duration::from_millis(40)) {
                Ok(e) => self.app.handle(e)?,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => bail!("桌面事件通道意外断开：{label}"),
            }
        }
    }
}

fn pump_until_worker_event(h: &mut Harness, label: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        h.pump_native();
        h.render();
        while let Ok(e) = h.events.try_recv() {
            let is_worker = matches!(e, Event::Worker(_));
            h.app.handle(e)?;
            if is_worker && h.app.worker_idle() {
                return Ok(());
            }
        }
        ensure!(Instant::now() < deadline, "等待超时：{label}");
        match h.events.recv_timeout(Duration::from_millis(40)) {
            Ok(e) => {
                let is_worker = matches!(e, Event::Worker(_));
                h.app.handle(e)?;
                if is_worker && h.app.worker_idle() {
                    return Ok(());
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => bail!("事件通道断开：{label}"),
        }
    }
}

#[test]
#[ignore = "使用隔离托盘、临时录音及屏幕外的原生窗口验证标题、收藏、剪辑和导出"]
fn native_library_edit_export_and_restart() -> Result<()> {
    let root = tempfile::tempdir()?;
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let result = run(root.path().to_owned());
    unsafe { CoUninitialize() };
    result
}

fn run(root: PathBuf) -> Result<()> {
    let mut h = Harness::create(root.clone())?;
    let clip = Clip::new(&h.app.settings);
    let mut data = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data\0\0\0\0".to_vec();
    let bytes = 384_000u32;
    data[4..8].copy_from_slice(&(bytes + 36).to_le_bytes());
    data[40..44].copy_from_slice(&bytes.to_le_bytes());
    for i in 0..(bytes / 2) {
        data.extend(((i % 16384) as i16).to_le_bytes());
    }
    let mut lib_local = Library::load(&root)?;
    fs::write(lib_local.source(&clip), &data)?;
    let ready = lib_local.prepare(clip)?;
    lib_local.complete(&ready)?;
    if let Some(worker) = &h.app.worker {
        worker.replace_library(&lib_local);
        worker.barrier();
    }
    // 丢弃屏障之前入队的旧快照 WorkerDone，避免启动时排队的清理任务把快照盖回空列表。
    while let Ok(ev) = h.events.try_recv() {
        if !matches!(ev, Event::Worker(_)) {
            h.app.handle(ev)?;
        }
    }
    h.app.library = Some(lib_local.snapshot());

    h.app.window.show_history();
    h.app.refresh_history();
    h.wait("录音库渲染剪辑按钮", |a| {
        a.window
            .test_clip_action_center(&ready.id, "Trim")
            .is_some()
    })
    .with_context(|| h.app.window.test_debug())?;

    // 1. 真实鼠标点击列表星标，验证后台队列持久化收藏。
    let fav = h
        .app
        .window
        .test_clip_action_center(&ready.id, "Favorite")
        .context("未找到收藏按钮")?;
    h.click(fav.0, fav.1);
    h.wait("收藏持久化到库快照", |a| {
        a.library
            .as_ref()
            .is_some_and(|l| l.items().iter().any(|c| c.id == ready.id && c.favorite))
    })?;

    // 2. 真实鼠标点击剪辑按钮打开 Studio 并等待波形计算完成。
    let trim = h
        .app
        .window
        .test_clip_action_center(&ready.id, "Trim")
        .context("未找到剪辑按钮")?;
    h.click(trim.0, trim.1);
    h.wait("打开 Studio 与波形计算完成", |a| {
        a.window.editing_clip(&ready.id) && a.window.pending_wave().is_none()
    })?;

    // 3. F2 唤出原生标题输入框，输入新标题后点击确认按钮。
    unsafe {
        SendMessageW(h.hwnd, WM_KEYDOWN, VK_F2 as usize, 0);
        let title_hwnd = h.app.window.test_editor("title") as HWND;
        assert_ne!(IsWindowVisible(title_hwnd), 0, "F2 后标题输入框未显示");
        SetWindowTextW(title_hwnd, system::wide("本地剪辑验收").as_ptr());
    }
    h.pump_native();
    h.render();
    let apply = h
        .app
        .window
        .test_control_center("ApplyValue")
        .context("未找到改名确认按钮")?;
    h.click(apply.0, apply.1);
    h.wait("标题修改持久化", |a| {
        a.library.as_ref().is_some_and(|l| {
            l.items()
                .iter()
                .any(|c| c.id == ready.id && c.title == "本地剪辑验收")
        })
    })?;

    // 4. 通过时间输入框将 4 秒录音选区设为 1.0s～3.0s（比例 0.25～0.75）。
    for (action, editor_name, text) in [
        ("SetTimeStart", "start", "1.0"),
        ("SetTimeEnd", "end", "3.0"),
    ] {
        h.render();
        let pos = h
            .app
            .window
            .test_control_center(action)
            .context("未找到时间输入按钮")?;
        h.click(pos.0, pos.1);
        unsafe {
            let edit_hwnd = h.app.window.test_editor(editor_name) as HWND;
            assert_ne!(IsWindowVisible(edit_hwnd), 0, "{editor_name} 输入框未显示");
            SetWindowTextW(edit_hwnd, system::wide(text).as_ptr());
            SendMessageW(h.hwnd, WM_KEYDOWN, VK_RETURN as usize, 0);
        }
        h.pump_native();
    }

    // 5. 点击「复制文件」验证选区参数；拦截该事件不真正写用户剪贴板。
    h.render();
    let copy = h
        .app
        .window
        .test_control_center("CopySelection")
        .context("未找到复制选区按钮")?;
    h.click(copy.0, copy.1);
    let selection = {
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut found = None;
        while found.is_none() && Instant::now() < deadline {
            h.pump_native();
            h.render();
            match h.events.recv_timeout(Duration::from_millis(50)) {
                Ok(Event::Settings(Action::CopySelection(s))) => found = Some(s),
                Ok(e) => h.app.handle(e)?,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => bail!("事件通道断开"),
            }
        }
        found.context("点击复制选区后未收到 CopySelection 事件")?
    };
    assert_eq!(selection.id, ready.id);
    assert!(
        (selection.audio.range.start - 0.25).abs() < 0.01,
        "起点比例异常: {:?}",
        selection.audio.range
    );
    assert!(
        (selection.audio.range.end - 0.75).abs() < 0.01,
        "终点比例异常: {:?}",
        selection.audio.range
    );

    // 6. 通过后台队列导出选区到文件，不覆盖原件。
    let output = root.join("独立副本.wav");
    h.app.handle(Event::Settings(Action::Export(
        selection.clone(),
        output.clone(),
    )))?;
    pump_until_worker_event(&mut h, "后台导出完成")?;
    ensure!(output.try_exists()?, "导出文件未生成");
    assert!(h.app.last_error.is_none(), "{:?}", h.app.last_error);
    let wav = fs::read(&output)?;
    assert!(
        wav.len().abs_diff(192_044) < 1_000,
        "导出大小异常: {}",
        wav.len()
    );
    assert_eq!(fs::read(ready.file())?, data);

    // 7. 同名文件已存在时再次导出必须拒绝覆盖。
    h.app
        .handle(Event::Settings(Action::Export(selection, output.clone())))?;
    pump_until_worker_event(&mut h, "重复导出任务结束")?;
    assert!(h.app.last_error.is_some(), "同名文件导出应报告错误");
    assert_eq!(
        fs::read(&output)?,
        wav,
        "同名文件已存在时绝不覆盖已有导出文件"
    );

    h.app.window.hide();
    h.app.exit();
    drop(h);
    let reopened = Library::load(&root)?;
    assert_eq!(reopened.items().len(), 1);
    assert_eq!(reopened.items()[0].title, "本地剪辑验收");
    assert!(reopened.items()[0].favorite);
    Ok(())
}
