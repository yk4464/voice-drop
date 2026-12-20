use std::{fs, path::Path, rc::Rc};

use super::*;
use crate::model::{AudioFormat, CodexMode, TalkMode};

#[test]
#[ignore = "在交互式桌面上测量设置页切换的实际绘制间隔"]
fn measure_frame_pacing() -> Result<()> {
    let win = SettingsWindow::new(|_| {})?;
    let ui = &win.ui;
    ui.populate(&Settings::default(), false, Vec::new());
    unsafe {
        SetWindowLongPtrW(
            ui.hwnd,
            GWL_EXSTYLE,
            (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as isize,
        );
        assert_ne!(
            SetWindowPos(
                ui.hwnd,
                null_mut(),
                -14000,
                -14000,
                736,
                536,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW
            ),
            0
        );
        UpdateWindow(ui.hwnd);
    }
    assert!(native::animations_enabled(), "系统已关闭界面动画");
    let mut period = None;
    crate::pacing::measure(ui.hwnd, WM_PAINT, std::time::Duration::from_secs(3), |t| {
        let index = t.as_millis() / 150;
        if period != Some(index) {
            period = Some(index);
            ui.click(Control::Nav(if index % 2 == 0 {
                Page::Delivery
            } else {
                Page::Record
            }));
        }
    });
    assert_ne!(unsafe { GetForegroundWindow() }, ui.hwnd);
    Ok(())
}

fn render(ui: &Ui, name: &str, dpi: u32, width: i32, height: i32) -> Result<()> {
    ui.dpi(dpi);
    let w = ui.px(width as f32);
    let h = ui.px(height as f32);
    ui.form.borrow_mut().motion = None;
    let pixels = unsafe {
        // 原生 EDIT 在父窗口隐藏时不响应 WM_PRINTCLIENT。移至屏幕外且禁止激活。
        let active = GetForegroundWindow();
        SetWindowLongPtrW(
            ui.hwnd,
            GWL_EXSTYLE,
            (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as isize,
        );
        assert_ne!(
            SetWindowPos(
                ui.hwnd,
                null_mut(),
                -14000,
                -14000,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW
            ),
            0
        );
        ui.update();
        let dc = CreateCompatibleDC(null_mut());
        assert!(!dc.is_null());
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        assert!(!bitmap.is_null() && !bits.is_null());
        let old = SelectObject(dc, bitmap);
        ui.paint(dc, w, h, RECT::default())?;
        // 先擦掉动态部分再只画这块，检查逻辑坐标到像素的平移和缩放没有偏差。
        GdiFlush();
        let pixels = || std::slice::from_raw_parts(bits.cast::<u8>(), (w * h * 4) as usize);
        let before = pixels().to_vec();
        let page = ui.form.borrow().page;
        let policy = Control::Codex(ui.form.borrow().settings.codex_mode());
        let preview = ui.form.borrow().preview_index().map(Control::Seek);
        for target in [Control::Nav(page), Control::Startup, policy]
            .into_iter()
            .chain(preview)
        {
            if target == policy && page != Page::Delivery {
                continue;
            }
            ui.form.borrow_mut().motion = Some(Motion {
                target,
                from: 0.,
                start: Instant::now() - std::time::Duration::from_secs(1),
            });
            let (_, area, _) = ui.motion_bounds(ui.layout()).unwrap();
            if Some(target) == preview {
                ui.form.borrow_mut().motion = None;
            }
            FillRect(dc, &area, GetStockObject(WHITE_BRUSH));
            ui.paint(dc, w, h, area)?;
            GdiFlush();
            let after = pixels();
            let mut changed = 0;
            for y in area.top..area.bottom {
                let index = |x: i32| ((y * w + x) * 4) as usize;
                let range = index(area.left)..index(area.right);
                changed += before[range.clone()]
                    .iter()
                    .zip(&after[range])
                    .filter(|(a, b)| a.abs_diff(**b) > 4)
                    .count();
            }
            assert!(
                changed < 16,
                "{target:?} 局部重画与完整画面差异过大，{changed} 个通道，{dpi} DPI"
            );
        }
        ui.form.borrow_mut().motion = None;
        for (edit, area) in ui.editors.iter().zip(ui.layout().editors) {
            if let Some(r) = area {
                let mut p = POINT::default();
                ClientToScreen(*edit, &mut p);
                ScreenToClient(ui.hwnd, &mut p);
                assert_eq!((p.x, p.y), (ui.px(r.x + 10.), ui.px(r.y + 10.)));
                SetViewportOrgEx(dc, p.x, p.y, null_mut());
                SendMessageW(*edit, WM_PRINTCLIENT, dc as usize, PRF_CLIENT as isize);
                SetViewportOrgEx(dc, 0, 0, null_mut());
            }
        }
        GdiFlush();
        ShowWindow(ui.hwnd, SW_HIDE);
        assert!(active != ui.hwnd && GetForegroundWindow() != ui.hwnd);
        let pix = std::slice::from_raw_parts(bits.cast::<u8>(), (w * h * 4) as usize).to_vec();
        SelectObject(dc, old);
        DeleteObject(bitmap);
        DeleteDC(dc);
        pix
    };
    assert_eq!(&pixels[..3], &[0x15, 0x13, 0x13]);
    for area in ui.layout().editors.into_iter().flatten() {
        let x = ui.px(area.x + 10.);
        let y = ui.px(area.y + 10.);
        assert!(
            (y..y + ui.px(18.)).any(|row| {
                (x..x + ui.px(60.)).any(|column| pixels[((row * w + column) * 4) as usize] > 160)
            }),
            "编辑框未绘制文字"
        );
    }
    let (bgra, tail) = pixels.as_chunks::<4>();
    assert!(tail.is_empty());
    assert!(bgra.iter().any(|p| p[0..3] == [0x67, 0x80, 0xff]));
    if let Some(dir) = std::env::var_os("VOICEDROP_PREVIEW") {
        fs::create_dir_all(&dir)?;
        let file = fs::File::create(Path::new(&dir).join(format!("{name}.png")))?;
        let mut png = png::Encoder::new(file, w as _, h as _);
        png.set_color(png::ColorType::Rgb);
        let rgb: Vec<u8> = bgra.iter().flat_map(|p| [p[2], p[1], p[0]]).collect();
        png.write_header()?.write_image_data(&rgb)?;
    }
    Ok(())
}

#[test]
fn motion_regions_at_fractional_and_double_scale() -> Result<()> {
    let win = SettingsWindow::new(|_| {})?;
    win.ui.populate(&Settings::default(), false, Vec::new());
    win.ui.click(Control::Nav(Page::Delivery));
    win.ui.click(Control::Codex(CodexMode::Send));
    win.ui.click(Control::Startup);
    for dpi in [120, 192] {
        render(&win.ui, &format!("Switches-{dpi}"), dpi, 736, 536)?;
    }
    win.ui.form.borrow_mut().scroll = 3.5;
    render(&win.ui, "NarrowDelivery", 168, 669, 422)?;
    assert_eq!(win.ui.layout().offset, 3.5);
    Ok(())
}

#[test]
fn settings_pages_and_save() -> Result<()> {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let mut win = SettingsWindow::new(move |a| sink.borrow_mut().push(a))?;
    let s = Settings::default();
    win.ui.populate(&s, false, Vec::new());
    assert!(!win.is_visible());
    win.set_devices(vec![Device {
        id: "id".to_string(),
        name: "麦克风 (USB Audio Device)".to_string(),
        is_default: true,
    }]);
    let ui = &win.ui;
    assert_eq!(ui.form.borrow().settings.format, AudioFormat::M4a);
    ui.click(Control::Format(AudioFormat::Ogg));
    render(ui, "RecordTab", 96, 736, 536)?;
    assert_eq!(ui.layout().limit, 0.);
    assert_eq!(ui.hit(534., 399.), Some(Control::Format(AudioFormat::Ogg)));
    ui.click(Control::Mode(TalkMode::Toggle));
    ui.click(Control::Nav(Page::Delivery));
    render(ui, "DeliveryTab", 96, 736, 536)?;
    assert_eq!(ui.layout().limit, 0.);
    assert_eq!(
        ui.hit(483., 112.),
        Some(Control::Codex(CodexMode::CopyOnly))
    );
    assert_eq!(ui.hit(564., 112.), Some(Control::Codex(CodexMode::Attach)));
    assert_eq!(ui.hit(651., 112.), Some(Control::Codex(CodexMode::Send)));
    ui.click(Control::Codex(CodexMode::CopyOnly));
    assert_eq!(ui.form.borrow().settings.codex_mode(), CodexMode::CopyOnly);
    render(ui, "CopyOnly", 96, 662, 422)?;
    ui.click(Control::Restricted(true));
    render(ui, "Restricted", 144, 736, 536)?;
    assert_eq!(native::text(ui.editors[0]), "Codex");
    assert_eq!(native::text(ui.editors[1]), s.folder.to_string_lossy());
    assert_eq!(ui.layout().limit, 0.);
    assert_eq!(ui.hit(300., 229.), Some(Control::Edit(0)));
    ui.click(Control::Codex(CodexMode::Send));
    ui.click(Control::Startup);
    native::set_text(ui.editors[0], "Codex，notepad.exe，NOTEPAD.EXE");
    assert!(events.borrow().is_empty());
    ui.click(Control::Save);
    let Some(Action::Save(settings, true)) = events.borrow_mut().pop() else {
        panic!("没有收到保存操作")
    };
    assert_eq!(settings.format, AudioFormat::Ogg);
    assert_eq!(settings.mode, TalkMode::Toggle);
    assert!(settings.restricted && settings.auto_send && !settings.copy_only);
    assert_eq!(settings.allowed_apps, ["Codex", "notepad.exe"]);
    assert_eq!(settings.folder, s.folder);
    win.set_history(example_history(), false);
    let ui = &win.ui;
    ui.click(Control::Nav(Page::History));
    render(ui, "HistoryTab", 96, 736, 536)?;
    assert_eq!(ui.hit(640., 110.), Some(Control::Copy(0)));
    assert!(ui.layout().limit > 0.);
    unsafe {
        SetWindowPos(
            ui.hwnd,
            null_mut(),
            0,
            0,
            662,
            422,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE,
        );
    }
    ui.key(VK_END);
    render(ui, "SmallHistory", 96, 662, 422)?;
    assert_eq!(ui.hit(552., 304.), Some(Control::Copy(11)));
    ui.click(Control::Copy(11));
    assert!(matches!(events.borrow_mut().pop(), Some(Action::Copy(id)) if id == "11"));
    assert!(!win.is_visible());
    Ok(())
}

fn example_history() -> Vec<HistoryRow> {
    (0..12)
        .map(|n| HistoryRow {
            id: n.to_string(),
            label: format!("12-19  15:{:02}:{:02}", 48 - n * 3, 53 - n * 3),
            pending: n == 0,
            original: n == 0,
            bytes: [1_152_044, 473_408, 247_590, 443_962, 2_309_356][n % 5],
            duration: Some(Ok(Duration::from_secs([12, 39, 82, 27, 24][n % 5]))),
            path: PathBuf::from(["1.wav", "2.m4a", "3.ogg", "4.mp3", "5.wav"][n % 5]),
        })
        .collect()
}

#[test]
#[ignore = "在交互式桌面离屏测量 200% 缩放下的试听进度绘制耗时"]
fn measure_history_progress() -> Result<()> {
    let win = SettingsWindow::new(|_| {})?;
    let ui = &win.ui;
    ui.populate(&Settings::default(), false, example_history());
    win.show_history();
    ui.finish_motion();
    ui.dpi(192);
    unsafe {
        SetWindowLongPtrW(
            ui.hwnd,
            GWL_EXSTYLE,
            (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as isize,
        );
        assert_ne!(
            SetWindowPos(
                ui.hwnd,
                null_mut(),
                -14000,
                -14000,
                1472,
                1072,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW
            ),
            0
        );
    }
    let mut samples = [Vec::new(), Vec::new()];
    let mut client = RECT::default();
    let dc = unsafe {
        GetClientRect(ui.hwnd, &mut client);
        GetDC(ui.hwnd)
    };
    assert!(!dc.is_null());
    for frame in 0..110 {
        win.set_progress(
            "1",
            Progress {
                duration: Duration::from_secs(39),
                position: Duration::from_millis(frame * 250),
                paused: false,
            },
        );
        // 屏幕外的窗口在 BeginPaint 时会被完全裁剪，先读取实际失效区域来测量两种绘制路径。
        let mut dirty = RECT::default();
        unsafe {
            assert_ne!(GetUpdateRect(ui.hwnd, &mut dirty, 0), 0);
            ValidateRect(ui.hwnd, null());
        }
        if frame != 0 {
            assert!(dirty.bottom - dirty.top < client.bottom / 4);
        }
        for (times, area) in samples.iter_mut().zip([client, dirty]) {
            let start = Instant::now();
            ui.paint(dc, client.right, client.bottom, area)?;
            unsafe { GdiFlush() };
            if frame >= 10 {
                times.push(start.elapsed().as_secs_f64() * 1000.);
            }
        }
    }
    unsafe {
        ReleaseDC(ui.hwnd, dc);
    }
    for (label, times) in ["完整窗口", "试听进度"].into_iter().zip(&mut samples) {
        times.sort_by(f64::total_cmp);
        eprintln!(
            "{label}绘制耗时中位数 {:.3} ms，P95 {:.3} ms",
            times[50], times[95]
        );
    }
    assert_ne!(unsafe { GetForegroundWindow() }, ui.hwnd);
    Ok(())
}

#[test]
fn history_seeking_and_keys_target_the_playing_recording() -> Result<()> {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let win = SettingsWindow::new(move |a| sink.borrow_mut().push(a))?;
    let ui = &win.ui;
    ui.populate(&Settings::default(), false, example_history());
    win.show_history();
    assert!(matches!(
        events.borrow_mut().pop(),
        Some(Action::History(true))
    ));
    ui.click(Control::Play(1));
    assert!(matches!(events.borrow_mut().pop(), Some(Action::Play(id)) if id == "1"));
    let mut playing = Progress {
        position: Duration::from_secs(16),
        duration: Duration::from_secs(39),
        paused: false,
    };
    win.set_progress("1", playing);
    render(ui, "Playing", 96, 736, 536)?;
    assert_eq!(ui.hit(240., 189.), Some(Control::Play(1)));
    assert_eq!(ui.hit(678., 189.), Some(Control::More(1)));
    assert_eq!(ui.hit(365., 202.), Some(Control::Seek(1)));
    assert_eq!(ui.hit(365., 128.), None);
    let area = ui
        .hits
        .borrow()
        .iter()
        .find(|h| h.control == Control::Seek(1))
        .unwrap()
        .area;
    ui.seek(1, area.x + area.w * 0.75, false);
    assert_eq!(ui.form.borrow().seeking, Some(0.75));
    assert!(events.borrow().is_empty());
    ui.seek(1, area.x + area.w * 0.75, true);
    assert!(
        matches!(events.borrow_mut().pop(), Some(Action::Seek(id, fraction)) if id == "1" && fraction == 0.75)
    );
    ui.seek(1, -50., true);
    assert!(matches!(
        events.borrow_mut().pop(),
        Some(Action::Seek(_, 0.))
    ));
    ui.key(VK_SPACE);
    assert!(matches!(events.borrow_mut().pop(), Some(Action::Play(id)) if id == "1"));
    unsafe {
        SendMessageW(ui.hwnd, WM_KEYDOWN, VK_SPACE as usize, 1 << 30);
        SendMessageW(ui.hwnd, WM_KEYDOWN, VK_ESCAPE as usize, 1 << 30);
    }
    assert!(events.borrow().is_empty());
    playing.paused = true;
    playing.duration = Duration::from_secs(5400);
    win.set_progress("1", playing);
    for dpi in [120, 144, 192] {
        render(ui, &format!("Paused-{dpi}"), dpi, 662, 422)?;
        assert_eq!(ui.hit(240., 189.), Some(Control::Play(1)));
        assert_eq!(ui.hit(365., 202.), Some(Control::Seek(1)));
    }
    ui.key(VK_RIGHT);
    assert!(
        matches!(events.borrow_mut().pop(), Some(Action::Seek(id, f)) if id == "1" && (f * 5400. - 21.).abs() < 0.001)
    );
    ui.key(VK_ESCAPE);
    assert!(matches!(events.borrow_mut().pop(), Some(Action::Stop)));
    win.stop_preview();
    ui.click(Control::More(0));
    assert!(
        matches!(events.borrow_mut().pop(), Some(Action::Choose(Picker::Recording(id))) if id == "0")
    );
    ui.click(Control::Nav(Page::Record));
    assert!(matches!(
        events.borrow_mut().pop(),
        Some(Action::History(false))
    ));
    Ok(())
}

#[test]
fn tray_history_drops_keyboard_focus_from_the_delivery_page() -> Result<()> {
    let win = SettingsWindow::new(|_| {})?;
    win.ui
        .populate(&Settings::default(), false, example_history());
    win.ui.click(Control::Nav(Page::Delivery));
    render(&win.ui, "DeliveryBeforeHistory", 96, 736, 536)?;
    win.ui.focus.set(Some(Control::Codex(CodexMode::Send)));
    win.show_history();
    // 切页后，即使新一帧尚未送达也不能用键盘激活隐藏的发送选项。
    win.ui.key(VK_RETURN);
    assert_eq!(win.ui.focus.get(), None);
    assert_eq!(win.ui.hit(651., 112.), None);
    assert_eq!(
        win.ui.form.borrow().settings.codex_mode(),
        CodexMode::Attach
    );
    render(&win.ui, "TrayHistory", 96, 736, 536)?;
    win.ui.focus.set(Some(Control::Nav(Page::Record)));
    win.ui.key(VK_RETURN);
    assert_eq!(win.ui.form.borrow().page, Page::Record);
    assert_eq!(win.ui.hit(240., 189.), None);
    Ok(())
}

#[test]
fn reordering_history_cancels_the_pressed_action() -> Result<()> {
    let mut win = SettingsWindow::new(|_| {})?;
    win.ui
        .populate(&Settings::default(), false, example_history());
    win.show_history();
    render(&win.ui, "HistoryOrder", 96, 736, 536)?;
    win.ui.focus.set(Some(Control::Copy(0)));
    win.ui.pressed.set(Some(Control::Play(1)));
    let mut rows = example_history();
    rows.swap(0, 1);
    win.set_history(rows, false);
    assert_eq!(win.ui.pressed.get(), None);
    assert_eq!(win.ui.focus.get(), None);
    assert_eq!(win.ui.hit(240., 189.), None);
    Ok(())
}

#[test]
fn native_pickers_wait_for_the_recording_controller() -> Result<()> {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let win = SettingsWindow::new(move |a| sink.borrow_mut().push(a))?;
    win.ui.populate(&Settings::default(), false, Vec::new());
    for (control, picker) in [
        (Control::Device, Picker::Device),
        (Control::Days, Picker::Days),
        (Control::Browse, Picker::Folder),
    ] {
        win.ui.click(control);
        let Some(Action::Choose(request)) = events.borrow_mut().pop() else {
            panic!("选择窗口没有交给主消息循环调度");
        };
        assert_eq!(request, picker);
        assert!(events.borrow().is_empty());
    }
    Ok(())
}

#[test]
fn settings_binding_and_missing_device() -> Result<()> {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let mut win = SettingsWindow::new(move |a| sink.borrow_mut().push(a))?;
    let s = Settings {
        device_id: Some("offline".to_string()),
        ..Default::default()
    };
    win.ui.populate(&s, false, Vec::new());
    win.set_devices(Vec::new());
    win.ui.click(Control::Save);
    assert!(events.borrow().is_empty());
    assert!(win.ui.form.borrow().message.contains("未连接"));
    win.ui.click(Control::Bind);
    let key = Shortcut {
        key: 5,
        modifiers: 1,
    };
    win.bound(Some(key));
    assert_eq!(win.ui.form.borrow().settings.hotkey, key);
    win.ui.click(Control::Bind);
    unsafe {
        SendMessageW(win.ui.hwnd, WM_TIMER, BIND_TIMER, 0);
    }
    assert!(!win.ui.form.borrow().binding);
    assert!(win.ui.form.borrow().message.contains("未检测到按键"));
    assert!(matches!(
        events.borrow().as_slice(),
        [
            Action::Binding(true),
            Action::Binding(false),
            Action::Binding(true),
            Action::Binding(false)
        ]
    ));
    Ok(())
}
