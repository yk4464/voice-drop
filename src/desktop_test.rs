//! 通过当前测试线程的窗口消息操作真实录音库，文件和设置全部位于临时目录。
use super::*;
use voice_drop::storage::Clip;
use std::{fs, ptr::null_mut};
use windows_sys::Win32::{
    Graphics::Gdi::{InvalidateRect, UpdateWindow},
    System::Threading::GetCurrentThreadId,
    UI::{HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::VK_F2},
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
            assert_ne!(GetForegroundWindow(), self.hwnd);
        }
    }

    fn mouse(&self, msg: u32, x: f32, y: f32) {
        let px = |v: f32| (v * self.scale).round() as isize;
        unsafe { SendMessageW(self.hwnd, msg, 0, px(y) << 16 | px(x)) };
    }

    fn click(&self, x: f32, y: f32) {
        self.render();
        self.mouse(WM_LBUTTONDOWN, x, y);
        self.mouse(WM_LBUTTONUP, x, y);
    }

    fn wait(&mut self, condition: impl Fn(&Desktop) -> bool) -> Result<()> {
        let until = Instant::now() + Duration::from_secs(8);
        while !condition(&self.app) {
            let e = self
                .events
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .context("等待桌面操作超时。")?;
            self.app.handle(e)?;
        }
        Ok(())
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
    let library = h.app.library.as_mut().unwrap();
    fs::write(library.source(&clip), &data)?;
    let ready = library.prepare(clip)?;
    library.complete(&ready)?;
    if let Some(worker) = &h.app.worker {
        worker.replace_library(library);
    }
    h.app.window.show_new_recording(ready.id.clone());
    h.wait(|a| a.window.editing_clip(&ready.id) && a.window.pending_wave().is_none())?;
    h.click(818., 106.);
    h.wait(|a| a.library.as_ref().unwrap().items()[0].favorite)?;
    unsafe {
        SendMessageW(h.hwnd, WM_KEYDOWN, VK_F2 as usize, 0);
        let title = GetDlgItem(h.hwnd, 103);
        assert_ne!(IsWindowVisible(title), 0);
        SetWindowTextW(title, system::wide("本地剪辑验收").as_ptr());
    }
    h.click(792., 588.);
    h.wait(|a| a.library.as_ref().unwrap().items()[0].title == "本地剪辑验收")?;
    // 直接拖动手柄，确认选择范围从 0～4 秒变为 1～3 秒。
    for (start, end) in [(236., 379.), (808., 665.)] {
        h.render();
        h.mouse(WM_LBUTTONDOWN, start, 230.);
        h.mouse(WM_MOUSEMOVE, end, 230.);
        h.mouse(WM_LBUTTONUP, end, 230.);
    }
    h.click(668., 585.);
    let selection = loop {
        match h.events.recv_timeout(Duration::from_secs(2))? {
            Event::Settings(Action::CopySelection(s)) => break s,
            e => h.app.handle(e)?,
        }
    };
    // 只验证复制请求的内容，实际执行另存，不触碰系统剪贴板。
    assert_eq!(selection.id, ready.id);
    assert!((selection.audio.range.start - 0.25).abs() < 0.002);
    assert!((selection.audio.range.end - 0.75).abs() < 0.002);
    let output = root.join("独立副本.wav");
    h.app
        .handle(Event::Settings(Action::Export(selection, output.clone())))?;
    h.wait(|app| app.worker_idle())?;
    ensure!(output.try_exists()?, "导出文件未生成");
    assert!(h.app.last_error.is_none(), "{:?}", h.app.last_error);
    let wav = fs::read(output)?;
    assert!(wav.len().abs_diff(192_044) < 1_000);
    assert_eq!(fs::read(ready.file())?, data);
    assert!(h.app.paused);
    h.app.window.hide();
    h.app.exit();
    drop(h);
    let reopened = Library::load(&root)?;
    assert_eq!(reopened.items().len(), 1);
    assert_eq!(reopened.items()[0].title, "本地剪辑验收");
    assert!(reopened.items()[0].favorite);
    Ok(())
}
