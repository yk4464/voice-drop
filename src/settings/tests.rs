use std::{cell::RefCell, fs, path::Path, rc::Rc};

use super::*;
use crate::model::{AudioFormat, CodexMode, TalkMode};

/// 并行测试中原生焦点消息会异步回调 `Action::Editing` 噪声事件，断言业务动作时跳过它们。
fn pop_action(events: &RefCell<Vec<Action>>) -> Option<Action> {
    let mut list = events.borrow_mut();
    while let Some(action) = list.pop() {
        if !matches!(action, Action::Editing(_)) {
            return Some(action);
        }
    }
    None
}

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
        let preview = if ui.form.borrow().studio.is_some() {
            Some(Control::Wave)
        } else if page == Page::Record && ui.layout().offset == 0. {
            Some(Control::MeterArea)
        } else {
            ui.form.borrow().preview_index().map(Control::Seek)
        };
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
            let bounds = ui.motion_bounds(ui.layout());
            if Some(target) == preview || bounds.is_none() {
                ui.form.borrow_mut().motion = None;
            }
            let Some((_, area, _)) = bounds else {
                continue;
            };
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
            if let Some(r) = area
                && IsWindowVisible(*edit) != 0
            {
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
    for (i, area) in ui.layout().editors.into_iter().enumerate() {
        let Some(area) = area else { continue };
        if native::text(ui.editors[i]).is_empty() {
            continue;
        }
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
fn changing_digits_keep_the_same_width() -> Result<()> {
    use canvas::Font;
    let canvas = Canvas::new()?;
    for font in [
        Font::Counter,
        Font::Decimal,
        Font::Time,
        Font::Mono,
        Font::Tick,
    ] {
        let width = canvas.width("0", font)?;
        for digit in '1'..='9' {
            assert!(
                (canvas.width(&digit.to_string(), font)? - width).abs() < 0.01,
                "{font:?} 中的 {digit} 会使计时文字移位"
            );
        }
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
    assert!(ui.layout().limit > 0.);
    assert_eq!(ui.hit(628., 136.), Some(Control::StartRecording));
    assert_eq!(ui.hit(659., 231.), Some(Control::Test));
    assert_eq!(ui.hit(525., 417.), Some(Control::Format(AudioFormat::Ogg)));
    ui.click(Control::Mode(TalkMode::Toggle));
    ui.click(Control::Nav(Page::Delivery));
    render(ui, "DeliveryTab", 96, 736, 536)?;
    assert!(ui.layout().limit > 0.);
    assert_eq!(
        ui.hit(519., 112.),
        Some(Control::Codex(CodexMode::CopyOnly))
    );
    assert_eq!(ui.hit(458., 112.), Some(Control::Codex(CodexMode::Local)));
    assert_eq!(ui.hit(589., 112.), Some(Control::Codex(CodexMode::Attach)));
    assert_eq!(ui.hit(651., 112.), Some(Control::Codex(CodexMode::Send)));
    ui.click(Control::Codex(CodexMode::CopyOnly));
    assert_eq!(ui.form.borrow().settings.codex_mode(), CodexMode::CopyOnly);
    render(ui, "CopyOnly", 96, 662, 422)?;
    render(ui, "NarrowStorage", 120, 662, 536)?;
    ui.click(Control::Restricted(true));
    render(ui, "Restricted", 144, 736, 536)?;
    assert_eq!(native::text(ui.editors[0]), "Codex");
    assert_eq!(native::text(ui.editors[1]), s.folder.to_string_lossy());
    assert!(ui.layout().limit > 0.);
    assert_eq!(ui.hit(300., 246.), Some(Control::Edit(0)));
    ui.click(Control::Codex(CodexMode::Send));
    ui.click(Control::Startup);
    native::set_text(ui.editors[0], "Codex，notepad.exe，NOTEPAD.EXE");
    assert!(events.borrow().is_empty());
    ui.click(Control::Save);
    let Some(Action::Save(settings, true)) = pop_action(&events) else {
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
    let copy0 = hit_center(ui, Control::Copy(0));
    assert_eq!(ui.hit(copy0.0, copy0.1), Some(Control::Copy(0)));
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
    let copy11 = hit_center(ui, Control::Copy(11));
    assert_eq!(ui.hit(copy11.0, copy11.1), Some(Control::Copy(11)));
    ui.click(Control::Copy(11));
    assert!(matches!(pop_action(&events), Some(Action::Copy(id)) if id == "11"));
    assert!(!win.is_visible());
    Ok(())
}

fn hit_center(ui: &Ui, control: Control) -> (f32, f32) {
    let r = ui
        .hits
        .borrow()
        .iter()
        .find(|h| h.control == control)
        .unwrap_or_else(|| panic!("未找到控件 {control:?} 的命中区域"))
        .area;
    (r.x + r.w / 2., r.y + r.h / 2.)
}

fn example_history() -> Vec<HistoryRow> {
    (0..12)
        .map(|n| HistoryRow {
            id: n.to_string(),
            title: match n {
                1 => "语音输入体验反馈".into(),
                3 => "客户端发布清单".into(),
                _ => String::new(),
            },
            favorite: n == 1 || n == 4,
            format: [
                AudioFormat::Wav,
                AudioFormat::M4a,
                AudioFormat::Ogg,
                AudioFormat::Mp3,
                AudioFormat::Wav,
            ][n % 5],
            label: format!("12-19  15:{:02}:{:02}", 48 - n * 3, 53 - n * 3),
            pending: n == 0,
            original: n == 0,
            bytes: [1_152_044, 473_408, 247_590, 443_962, 2_309_356][n % 5],
            duration: Some(Ok(Duration::from_secs([12, 39, 82, 27, 24][n % 5]))),
            path: PathBuf::from(["1.wav", "2.m4a", "3.ogg", "4.mp3", "5.wav"][n % 5]),
            tags: match n {
                1 => vec!["需求".into()],
                3 => vec!["发布".into()],
                _ => Vec::new(),
            },
            note: if n == 3 {
                "发布前清单讨论".into()
            } else {
                String::new()
            },
            target_app: if n % 2 == 0 {
                "Codex.exe".into()
            } else {
                String::new()
            },
            deleted_at: None,
            created_utc: chrono::DateTime::from_timestamp(1_763_500_000, 0).unwrap(),
            edit_doc: None,
            markers: Vec::new(),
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
    assert!(matches!(pop_action(&events), Some(Action::History(true))));
    ui.click(Control::Play(1));
    assert!(matches!(pop_action(&events), Some(Action::Play(id)) if id == "1"));
    let mut playing = Progress {
        position: Duration::from_secs(16),
        duration: Duration::from_secs(39),
        paused: false,
    };
    win.set_progress("1", playing);
    render(ui, "Playing", 96, 736, 536)?;
    for c in [Control::Play(1), Control::More(1), Control::Seek(1)] {
        let (cx, cy) = hit_center(ui, c);
        assert_eq!(ui.hit(cx, cy), Some(c));
    }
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
        matches!(pop_action(&events), Some(Action::Seek(id, fraction)) if id == "1" && fraction == 0.75)
    );
    ui.seek(1, -50., true);
    assert!(matches!(pop_action(&events), Some(Action::Seek(_, 0.))));
    ui.key(VK_SPACE);
    assert!(matches!(pop_action(&events), Some(Action::Play(id)) if id == "1"));
    unsafe {
        SendMessageW(ui.hwnd, WM_KEYDOWN, VK_SPACE as usize, 1 << 30);
        SendMessageW(ui.hwnd, WM_KEYDOWN, VK_ESCAPE as usize, 1 << 30);
    }
    assert!(events.borrow().is_empty());
    playing.paused = true;
    playing.duration = Duration::from_secs(5400);
    win.set_progress("1", playing);
    ui.form.borrow_mut().scroll = 80.;
    for dpi in [120, 144, 192] {
        render(ui, &format!("Paused-{dpi}"), dpi, 662, 422)?;
        for c in [Control::Play(1), Control::Seek(1)] {
            let (cx, cy) = hit_center(ui, c);
            assert_eq!(ui.hit(cx, cy), Some(c));
        }
    }
    ui.key(VK_RIGHT);
    assert!(
        matches!(pop_action(&events), Some(Action::Seek(id, f)) if id == "1" && (f * 5400. - 21.).abs() < 0.001)
    );
    ui.key(VK_ESCAPE);
    assert!(matches!(pop_action(&events), Some(Action::Stop)));
    win.stop_preview();
    ui.click(Control::More(0));
    assert!(
        matches!(pop_action(&events), Some(Action::Choose(Picker::Recording(id))) if id == "0")
    );
    ui.click(Control::Nav(Page::Record));
    assert!(matches!(pop_action(&events), Some(Action::History(false))));
    Ok(())
}

fn test_input() -> Device {
    Device {
        id: "mic".into(),
        name: "麦克风 (USB Audio Device)".into(),
        is_default: true,
    }
}

#[test]
fn local_recording_and_meter_are_explicit_and_cancel_on_leave() -> Result<()> {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let mut win = SettingsWindow::new(move |e| sink.borrow_mut().push(e))?;
    let settings = Settings {
        format: AudioFormat::Ogg,
        ..Default::default()
    };
    win.ui.populate(&settings, false, vec![]);
    win.set_shortcut_state(true, false);
    win.set_devices(vec![test_input()]);
    let ui = &win.ui;
    assert!(events.borrow().is_empty());
    render(ui, "Recorder", 96, 864, 624)?;
    ui.click(Control::StartRecording);
    assert!(matches!(
        pop_action(&events),
        Some(Action::Record(None, AudioFormat::Ogg))
    ));
    win.set_activity(Activity::Opening, true);
    win.set_activity(Activity::Recording, true);
    for i in 0..200 {
        let sample = ((i * 37 % 90) as f32 / 90.).powi(2) * (i as f32 / 5.5).sin().abs();
        win.level(Duration::from_millis(40 * i), sample);
    }
    assert_eq!(ui.form.borrow().meter.trace.len(), 128);
    for dpi in [96, 120, 144, 192] {
        render(ui, &format!("Live-{dpi}"), dpi, 864, 624)?;
        assert_eq!(ui.hit(750., 122.), Some(Control::StartRecording));
        assert_eq!(ui.hit(650., 122.), Some(Control::PauseRecording));
        assert_eq!(ui.hit(750., 174.), Some(Control::CancelRecording));
    }
    ui.click(Control::PauseRecording);
    assert!(matches!(pop_action(&events), Some(Action::PauseRecording)));
    win.level(Duration::from_secs(6_000), 0.6);
    render(ui, "LiveLong", 144, 662, 422)?;
    let elapsed = ui.form.borrow().meter.elapsed;
    win.set_activity(Activity::Paused, true);
    win.level(Duration::from_secs(10), 0.9);
    assert_eq!(ui.form.borrow().meter.elapsed, elapsed);
    render(ui, "RecorderPaused", 96, 864, 624)?;
    win.set_activity(Activity::Recording, true);
    assert_eq!(ui.form.borrow().meter.elapsed, elapsed);
    ui.click(Control::StartRecording);
    assert!(matches!(pop_action(&events), Some(Action::Finish)));
    ui.key(VK_ESCAPE);
    assert!(matches!(pop_action(&events), Some(Action::CancelRecording)));
    win.set_activity(Activity::Idle, false);
    ui.click(Control::Test);
    assert!(matches!(pop_action(&events), Some(Action::Test(None))));
    win.set_activity(Activity::Testing, false);
    render(ui, "InputTest", 96, 864, 624)?;
    let hits = ui.hits.borrow();
    assert_eq!(
        hits.iter().filter(|h| h.control == Control::Test).count(),
        1
    );
    assert_eq!(
        hits.iter()
            .filter(|h| h.control == Control::StopTest)
            .count(),
        1
    );
    drop(hits);
    win.level(Duration::from_secs(2), 0.);
    assert!(ui.form.borrow().meter.summary().contains("未检测"));
    win.level(Duration::from_secs(3), 0.5);
    assert_eq!(ui.form.borrow().meter.reading(), "-6 dB");
    win.level(Duration::from_secs(4), 1.);
    assert!(ui.form.borrow().meter.summary().contains("上限"));
    ui.click(Control::Nav(Page::Delivery));
    assert!(matches!(pop_action(&events), Some(Action::EndTest)));
    win.set_activity(Activity::Idle, false);
    assert!(ui.form.borrow().meter.tested);
    render(ui, "Delivery", 96, 864, 624)?;
    ui.click(Control::Codex(CodexMode::Local));
    ui.click(Control::Save);
    let Some(Action::Save(saved, false)) = pop_action(&events) else {
        panic!("设置未保存")
    };
    assert!(saved.local_only && !saved.auto_send && saved.copy_only);
    Ok(())
}

#[test]
fn manual_review_opens_only_the_recorded_id_and_device_events_are_debounced() -> Result<()> {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let mut win = SettingsWindow::new(move |e| sink.borrow_mut().push(e))?;
    win.ui.populate(&Settings::default(), false, Vec::new());
    win.set_devices(vec![test_input()]);
    win.set_shortcut_state(true, true);
    let hwnd = win.ui.hwnd;
    unsafe {
        SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as isize,
        );
        assert_ne!(
            SetWindowPos(
                hwnd,
                null_mut(),
                -14000,
                -14000,
                864,
                624,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW
            ),
            0
        );
        for _ in 0..3 {
            SendMessageW(hwnd, WM_DEVICECHANGE, DBT_DEVNODES_CHANGED as usize, 0);
        }
        assert!(events.borrow().is_empty());
        SendMessageW(hwnd, WM_TIMER, DEVICE_TIMER, 0);
    }
    assert!(matches!(pop_action(&events), Some(Action::Refresh)));
    win.show_new_recording("4".to_owned());
    win.set_history(example_history(), false);
    assert!(win.editing_clip("4"));
    assert!(matches!(pop_action(&events), Some(Action::Waveform(Some(id))) if id == "4"));
    win.ui.click(Control::Nav(Page::Record));
    win.show_new_recording("3".to_owned());
    win.ui.click(Control::Show(Filter::Favorites));
    win.set_history(example_history(), false);
    assert!(!win.in_studio());
    assert_eq!(win.ui.form.borrow().list.rows, [1, 4]);
    assert!(win.ui.form.borrow().paused);
    win.hide();
    Ok(())
}

#[test]
fn library_search_and_filters_keep_the_selected_id() -> Result<()> {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let win = SettingsWindow::new(move |e| sink.borrow_mut().push(e))?;
    let ui = &win.ui;
    ui.populate(&Settings::default(), false, example_history());
    win.set_shortcut_state(true, false);
    win.show_history();
    win.set_progress(
        "1",
        Progress {
            position: Duration::from_secs(16),
            duration: Duration::from_secs(39),
            paused: false,
        },
    );
    render(ui, "Library", 96, 864, 624)?;
    let drag = |slot: usize| {
        let y = ui.layout().row_y(slot) as i32 + 20;
        let at = |x: i32| ((y << 16) | x) as isize;
        // 消息只送给测试窗口，实际系统鼠标和剪贴板保持原状。
        ui.pressed.set(Some(Control::Details(slot)));
        ui.file_press.set((300., y as f32));
        unsafe {
            SendMessageW(ui.hwnd, WM_MOUSEMOVE, 0, at(350));
            SendMessageW(ui.hwnd, WM_LBUTTONUP, 0, at(350));
        }
        assert!(ui.pressed.get().is_none());
    };
    drag(1);
    assert!(matches!(pop_action(&events), Some(Action::Drag(id)) if id == "1"));
    let count = events.borrow().len();
    drag(0);
    assert_eq!(events.borrow().len(), count);
    assert!(ui.form.borrow().message.contains("先恢复"));
    ui.pressed.set(Some(Control::Copy(1)));
    native::set_text(ui.editors[SEARCH], "  发布  Mp3  ");
    assert_eq!(ui.pressed.get(), None);
    assert_eq!(ui.form.borrow().list.rows, [3]);
    assert!(matches!(pop_action(&events), Some(Action::Stop)));
    win.stop_preview();
    ui.click(Control::Favorite(0));
    assert!(matches!(pop_action(&events), Some(Action::Favorite(id, true)) if id == "3"));
    win.set_metadata("3", "客户端发布清单", true);
    ui.click(Control::Show(Filter::Favorites));
    render(ui, "LibrarySearch", 120, 864, 624)?;
    ui.click(Control::Copy(0));
    assert!(matches!(pop_action(&events), Some(Action::Copy(id)) if id == "3"));
    win.set_metadata("3", "客户端发布清单", false);
    assert!(ui.form.borrow().list.rows.is_empty());
    ui.key(VK_ESCAPE);
    assert_eq!(ui.form.borrow().list.rows, [1, 4]);
    ui.click(Control::Show(Filter::Pending));
    assert_eq!(ui.form.borrow().list.rows, [0]);
    ui.click(Control::Show(Filter::All));
    native::set_text(ui.editors[SEARCH], "12-19 15:45");
    assert_eq!(ui.form.borrow().list.rows, [1]);
    ui.focus.set(Some(Control::Edit(SEARCH)));
    ui.key(VK_DOWN);
    assert_eq!(ui.focus.get(), Some(Control::Play(0)));
    ui.key(VK_RETURN);
    assert!(matches!(pop_action(&events), Some(Action::Play(id)) if id == "1"));
    ui.focus.set(Some(Control::Edit(SEARCH)));
    ui.key(VK_RETURN);
    assert!(matches!(pop_action(&events), Some(Action::Waveform(Some(id))) if id == "1"));
    ui.close_studio();
    ui.clear_search();
    ui.key(VK_DOWN);
    ui.key(VK_END);
    assert_eq!(ui.focus.get(), Some(Control::Play(11)));
    assert!(ui.layout().visible(11));
    ui.key(VK_UP);
    ui.key(VK_SPACE);
    assert!(matches!(pop_action(&events), Some(Action::Play(id)) if id == "10"));
    ui.key(VK_HOME);
    assert_eq!(ui.layout().offset, 0.);
    Ok(())
}

fn peaks() -> Result<Vec<f32>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("合成语音包络.wav");
    let mut data = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data\0\0\0\0".to_vec();
    for i in 0..(39 * 48_000) {
        let t = i as f32 / 48_000.;
        let envelope = ((t * 2.9).sin() * 0.33 + 0.45 + 0.32 * (t * 8.2).sin()).clamp(0., 1.);
        let gain = if (t * 0.19).sin() < -0.72 && (t * 0.6).cos() < -0.3 {
            0.002
        } else {
            0.74
        };
        let sample = (gain
            * envelope.powi(3)
            * (0.52 + 0.48 * (t * 41.).cos())
            * (t * 2140.).sin()
            * 32000.) as i16;
        data.extend(sample.to_le_bytes());
    }
    let bytes = (data.len() - 44) as u32;
    data[4..8].copy_from_slice(&(bytes + 36).to_le_bytes());
    data[40..44].copy_from_slice(&bytes.to_le_bytes());
    fs::write(&path, data)?;
    crate::audio::waveform(&path, false, 4096, || false)
}

#[test]
fn selection_handles_time_input_preview_and_export_share_the_same_bounds() -> Result<()> {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let win = SettingsWindow::new(move |e| sink.borrow_mut().push(e))?;
    let ui = &win.ui;
    ui.populate(&Settings::default(), false, example_history());
    win.set_shortcut_state(true, false);
    win.show_history();
    ui.click(Control::Trim(1));
    assert!(matches!(pop_action(&events), Some(Action::Waveform(Some(id))) if id == "1"));
    win.set_waveform("2", Ok((Duration::from_secs(1), vec![1.])));
    assert_eq!(win.pending_wave().as_deref(), Some("1"));
    win.set_waveform("1", Ok((Duration::from_secs(39), peaks()?)));
    render(ui, "Whole", 96, 864, 624)?;
    let track = ui.layout().wave();
    let start = Control::Handle(Boundary::Start);
    let end = Control::Handle(Boundary::End);
    assert_eq!(ui.hit(track.x, track.y + 27.), Some(start));
    assert_eq!(ui.hit(track.x + track.w, track.y + 27.), Some(end));
    ui.drag_wave(start, track.x + 0.25 * track.w, true);
    ui.drag_wave(end, track.x + 0.75 * track.w, true);
    ui.key(VK_SPACE);
    let popped = pop_action(&events);
    assert!(
        matches!(&popped, Some(Action::PlayStudio(req)) if req.id == "1" && (req.excerpt.range.start - 0.25).abs() < 1e-4 && (req.excerpt.range.end - 0.75).abs() < 1e-4),
        "空格播放未收到预期 PlayStudio，实际弹出: {popped:?}，Studio range={:?} ready={}",
        ui.form.borrow().studio.as_ref().map(|s| s.range.clone()),
        ui.form.borrow().studio.as_ref().is_some_and(|s| s.ready()),
    );
    win.set_progress(
        "1",
        Progress {
            position: Duration::from_secs(16),
            duration: Duration::from_secs(39),
            paused: false,
        },
    );
    ui.click(Control::ExportFormat(AudioFormat::Ogg));
    for dpi in [96, 120, 144, 168, 192] {
        render(ui, &format!("Studio-{dpi}"), dpi, 864, 624)?;
    }
    ui.click(Control::CopySelection);
    let Some(Action::CopySelection(selection)) = pop_action(&events) else {
        panic!("没有收到复制选区")
    };
    assert_eq!(selection.format, AudioFormat::Ogg);
    assert_eq!(selection.audio.range, 0.25..0.75);
    assert_eq!(selection.id, "1");
    ui.click(Control::Undo);
    assert_eq!(ui.form.borrow().studio.as_ref().unwrap().range, 0.25..1.);
    ui.click(Control::Redo);
    assert_eq!(ui.form.borrow().studio.as_ref().unwrap().range, 0.25..0.75);
    let x = track.x + track.w * 0.4;
    assert!(ui.wheel_wave(x, track.y + 25., 2., true, false));
    let viewport = ui.form.borrow().studio.as_ref().unwrap().viewport.clone();
    assert!((viewport.start - 0.3).abs() < 0.00001);
    assert!((viewport.end - 0.55).abs() < 0.00001);
    render(ui, "Zoom", 96, 864, 624)?;
    assert_eq!(ui.hit(x, ui.layout().overview().y + 9.), Some(Control::Pan));
    ui.drag_wave(Control::Pan, -100., true);
    let span = ui.form.borrow().studio.as_ref().unwrap().span();
    assert!((span - 0.25).abs() < 0.00001);
    ui.click(Control::FitWave);
    assert_eq!(ui.form.borrow().studio.as_ref().unwrap().viewport, 0.0..1.);
    assert_eq!(ui.form.borrow().studio.as_ref().unwrap().range, 0.25..0.75);
    win.stop_preview();
    ui.click(Control::SetTime(Boundary::Start));
    render(ui, "EditTime", 96, 864, 624)?;
    assert_eq!(ui.hit(711., 588.), Some(Control::CancelValue));
    assert_eq!(ui.hit(792., 588.), Some(Control::ApplyValue));
    assert_eq!(ui.hit(514., 250.), None);
    native::set_text(ui.editors[START], "0:35");
    ui.key(VK_RETURN);
    assert!(!ui.form.borrow().message.is_empty());
    assert_eq!(ui.form.borrow().studio.as_ref().unwrap().range, 0.25..0.75);
    native::set_text(ui.editors[START], "00:04.125");
    ui.key(VK_RETURN);
    let time = ui.form.borrow().studio.as_ref().unwrap().range.start * 39.;
    assert!((time - 4.125).abs() < 0.0001);
    ui.click(Control::Export);
    assert!(matches!(pop_action(&events), Some(Action::Choose(Picker::Export(id))) if id == "1"));
    ui.key(VK_F2);
    native::set_text(ui.editors[TITLE], "剪辑后的思路");
    render(ui, "EditTitle", 144, 864, 624)?;
    ui.click(ui.hit(792., 588.).unwrap());
    assert!(
        matches!(pop_action(&events), Some(Action::Rename(id, title)) if id=="1" && title=="剪辑后的思路")
    );
    win.title_saved("1");
    win.set_metadata("1", "剪辑后的思路", true);
    render(ui, "StudioSmall", 96, 662, 422)?;
    win.set_waveform("1", Ok((Duration::from_secs(9_000), vec![0.2; 4096])));
    render(ui, "StudioLong", 144, 662, 422)?;
    ui.key(VK_ESCAPE);
    assert!(ui.form.borrow().studio.is_none());
    assert!(matches!(pop_action(&events), Some(Action::Waveform(None))));
    assert_eq!(ui.form.borrow().row(1).unwrap().title, "剪辑后的思路");
    Ok(())
}

#[test]
fn trim_is_non_destructive_and_drag_keeps_the_pointer_offset() -> Result<()> {
    let win = SettingsWindow::new(|_| {})?;
    let ui = &win.ui;
    ui.populate(&Settings::default(), false, example_history());
    win.show_history();
    ui.click(Control::Trim(2));
    let mut levels = vec![0.; 1000];
    win.set_waveform("2", Ok((Duration::from_secs(10), levels.clone())));
    ui.click(Control::Boost);
    assert!(!ui.form.borrow().studio.as_ref().unwrap().boost);
    ui.click(Control::TrimSilence);
    assert_eq!(ui.form.borrow().studio.as_ref().unwrap().range, 0.0..1.);
    levels[200..400].fill(0.2);
    levels[600..800].fill(0.3);
    win.set_waveform("2", Ok((Duration::from_secs(10), levels)));
    ui.click(Control::Boost);
    assert!(ui.form.borrow().studio.as_ref().unwrap().audio().gain() > 2.);
    render(ui, "Gain", 96, 864, 624)?;
    ui.click(Control::Boost);
    assert!(
        ui.form
            .borrow()
            .studio
            .as_ref()
            .unwrap()
            .audio()
            .unchanged()
    );
    ui.click(Control::TrimSilence);
    let range = ui.form.borrow().studio.as_ref().unwrap().range.clone();
    assert!((range.start - 0.185).abs() < 0.00001 && (range.end - 0.815).abs() < 0.00001);
    let track = ui.layout().wave();
    ui.begin_selection(track.x + track.w * 0.75);
    ui.drag_wave(Control::Wave, track.x + track.w * 0.25, true);
    assert_eq!(ui.form.borrow().studio.as_ref().unwrap().range, 0.25..0.75);
    ui.click(Control::Undo);
    assert_eq!(ui.form.borrow().studio.as_ref().unwrap().range, range);
    let pos = track.x + track.w * range.start - 7.;
    ui.begin_handle(Boundary::Start, pos);
    let handle = Control::Handle(Boundary::Start);
    for x in [pos, pos + 18., pos + 26.] {
        ui.drag_wave(handle, x, false);
    }
    ui.drag_wave(handle, pos + 28., true);
    let dx = (ui.form.borrow().studio.as_ref().unwrap().range.start - range.start) * track.w;
    assert!((dx - 28.).abs() < 0.01);
    ui.click(Control::Undo);
    assert_eq!(ui.form.borrow().studio.as_ref().unwrap().range, range);
    ui.click(Control::Undo);
    assert_eq!(ui.form.borrow().studio.as_ref().unwrap().range, 0.0..1.);
    ui.click(Control::Redo);
    ui.click(Control::ResetRange);
    assert!(ui.form.borrow().studio.as_ref().unwrap().redo.is_empty());
    win.set_activity(Activity::Exporting, false);
    ui.key(VK_ESCAPE);
    render(ui, "ExportList", 96, 736, 536)?;
    assert_eq!(ui.hit(660., 495.), Some(Control::CancelExport));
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
    assert_ne!(
        win.ui.hit(651., 112.),
        Some(Control::Codex(CodexMode::Send))
    );
    assert_eq!(
        win.ui.form.borrow().settings.codex_mode(),
        CodexMode::Attach
    );
    render(&win.ui, "TrayHistory", 96, 736, 536)?;
    win.ui.focus.set(Some(Control::Nav(Page::Record)));
    win.ui.key(VK_RETURN);
    assert_eq!(win.ui.form.borrow().page, Page::Record);
    assert_eq!(win.ui.hit(240., 243.), None);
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
    assert!(win.ui.hit(240., 243.) != Some(Control::Play(1)));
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
        let Some(Action::Choose(request)) = pop_action(&events) else {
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
