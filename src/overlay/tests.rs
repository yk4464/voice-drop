use super::*;

#[test]
#[ignore = "在交互式桌面上测量录音条的实际提交间隔"]
fn measure_frame_pacing() -> Result<()> {
    let peak = Arc::new(AtomicU32::new(0));
    let mut overlay = Overlay::new(peak.clone(), || (), || ())?;
    let hwnd = overlay.hwnd;
    {
        let mut window = overlay.window.borrow_mut();
        window.origin = POINT {
            x: -14000,
            y: -14000,
        };
        window.set_phase(hwnd, Phase::Recording, "正在录音")?;
    }
    overlay.present(Phase::Recording, "正在录音", 0)?;
    crate::pacing::measure(hwnd.0, FRAME, std::time::Duration::from_secs(5), |t| {
        peak.store(
            (0.05 + 0.04 * (t.as_secs_f32() * 27.).sin()).to_bits(),
            Ordering::Relaxed,
        );
    });
    assert!(overlay.take_error().is_none());
    assert_ne!(unsafe { GetForegroundWindow() }, hwnd);
    overlay.present(Phase::Success, "文件已复制", 0)?;
    let deadline = Instant::now() + std::time::Duration::from_secs(3);
    let mut idle = false;
    while overlay.window.borrow().pill.visible && Instant::now() < deadline {
        let mut msg = MSG::default();
        unsafe {
            if PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            } else {
                MsgWaitForMultipleObjectsEx(None, 20, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            }
        }
        idle |= overlay.window.borrow().waiting;
    }
    assert!(idle && !unsafe { IsWindowVisible(hwnd) }.as_bool());
    assert!(overlay.take_error().is_none());
    Ok(())
}

#[test]
fn motion_is_independent_of_frame_rate() {
    for hz in [60, 90, 120, 144, 180, 240] {
        let mut pill = Pill::default();
        pill.present(Phase::Recording, 0.0, 0.0);
        let mut widest = 0.0_f32;
        for frame in 0..hz {
            pill.step(frame as f64 / hz as f64, 0.0, true);
            widest = widest.max(pill.width.value);
            if frame == hz / 2 {
                assert!((pill.width.value - 154.0).abs() < 0.5);
            }
        }
        assert!(
            (158.0..164.0).contains(&widest),
            "{hz} Hz 录音条峰宽 {widest}"
        );
        pill.pointer(98.0, -28.0);
        for frame in 0..hz / 2 {
            pill.step(1.0 + frame as f64 / hz as f64, 0.0, true);
        }
        assert!((pill.width.value - 154.0).abs() < 0.5);
        assert!((pill.height.value - 36.0).abs() < 0.5);
        assert!((pill.offset() - 98.0).abs() < 0.5);
        pill.pointer(150.0, 0.0);
        pill.step(1.52, 0.0, true);
        let reversing = pill.offset();
        pill.pointer(0.0, 0.0);
        pill.step(1.53, 0.0, true);
        assert!((pill.offset() - reversing).abs() < 5.0);
        pill.pointer(150.0, 0.0);
        for frame in 0..hz / 2 {
            pill.step(1.54 + frame as f64 / hz as f64, 0.0, true);
        }
        assert_eq!(pill.reveal(), 0.0);
        pill.present(Phase::Attached, 0.0, 2.1);
        pill.step(2.31, 0.0, true);
        assert!(!pill.visible && !pill.in_motion());
    }
}

#[test]
fn settled_status_sleeps_then_closes_without_a_jump() -> Result<()> {
    let overlay = Overlay::new(Arc::default(), || (), || ())?;
    let hwnd = overlay.hwnd;
    let mut window = overlay.window.borrow_mut();
    window.origin = POINT {
        x: -14000,
        y: -14000,
    };
    window.set_phase(hwnd, Phase::Warning, "录音已保留")?;
    window.started -= std::time::Duration::from_millis(800);
    window.tick(hwnd)?;
    assert!(window.waiting);
    assert!(
        window
            .pill
            .idle_delay_ms()
            .is_some_and(|d| d > 0 && d <= 1601)
    );
    let width = window.pill.width.value;
    let alpha = window.pill.alpha;
    window.pill.step(2.5, 0., true);
    assert!(window.pill.idle_delay_ms().is_none());
    assert_eq!(window.pill.width.value, width);
    assert_eq!(window.pill.alpha, alpha);
    window.pill.step(2.58, 0., true);
    assert!(window.pill.width.value < width && window.pill.alpha < alpha);
    window.set_phase(hwnd, Phase::Recording, "正在录音")?;
    assert!(!window.waiting && window.pill.measuring());
    drop(window);
    unsafe {
        SendMessageW(hwnd, WM_TIMER, Some(WPARAM(DISMISS_TIMER)), None);
    }
    assert!(overlay.window.borrow().pill.measuring());
    Ok(())
}

#[test]
fn hover_and_click_are_independent_and_submit_only_once() {
    for (x, action) in [(-98.0, Button::Cancel), (98.0, Button::Finish)] {
        let mut pill = Pill::default();
        pill.present(Phase::Recording, 0.0, 0.0);
        pill.step(0.1, 0.1, false);
        assert!(pill.contains(0.0, 0.0));
        assert!(!pill.contains(x, 0.0));
        assert!(!pill.contains(155.0, 0.0));
        pill.pointer(x, -28.0);
        pill.step(0.2, 0.1, false);
        assert!(pill.hovered);
        assert!(!pill.contains(x, -28.0));
        assert_eq!(pill.release(x, 0.0), None);
        pill.pointer(x, -38.0);
        assert!(pill.hovered);
        assert!(pill.contains(-81.0, 0.0) && pill.contains(81.0, 0.0));
        pill.pointer(150.0, 0.0);
        pill.step(0.3, 0.1, false);
        assert_eq!(pill.reveal(), 0.0);
        assert!(!pill.contains(x, 0.0));
        pill.pointer(x, 0.0);
        pill.step(0.4, 0.1, false);
        pill.pressed = pill.button_at(x, 0.0);
        assert_eq!(pill.release(-x, 0.0), None);
        pill.pressed = pill.button_at(x, 0.0);
        assert_eq!(pill.release(x, 0.0), Some(action));
        assert_eq!(pill.button_at(-x, 0.0), None);
        assert_eq!(pill.release(-x, 0.0), None);
        pill.present(Phase::Processing, 0.0, 0.5);
        assert!(!pill.contains(0.0, 0.0) && pill.meter);
    }
}

#[test]
fn meter_tracks_sound_and_stops_while_processing() {
    let mut pill = Pill::default();
    pill.present(Phase::Recording, 0.0, 0.0);
    for frame in 0..=90 {
        pill.step(frame as f64 / 60.0, 0.1, true);
    }
    assert_eq!(pill.second, 1);
    assert!(pill.bars.iter().all(|bar| bar.value > 0.4));
    pill.present(Phase::Processing, 0.0, 1.5);
    for frame in 91..=150 {
        pill.step(frame as f64 / 60.0, 0.4, true);
    }
    assert_eq!(pill.second, 1);
    assert!(pill.bars.iter().all(|bar| bar.value.abs() < 0.0001));
    assert!(pill.visible && !pill.in_motion());
    for (phase, timeout) in [
        (Phase::Warning, 2.4),
        (Phase::Error, 2.4),
        (Phase::Success, 0.93),
        (Phase::Cancel, 0.93),
    ] {
        pill.present(phase, 72.0, 0.0);
        pill.step(timeout - 0.01, 0.0, true);
        assert!(pill.visible && pill.in_motion() && !pill.meter);
        pill.step(timeout, 0.0, true);
        pill.step(timeout + 0.2, 0.0, true);
        assert!(!pill.visible);
    }
}

#[test]
fn pausing_from_the_meter_does_not_submit_the_recording() {
    let mut pill = Pill::default();
    pill.can_pause = true;
    pill.present(Phase::Recording, 0., 0.);
    pill.step(0.2, 0.2, false);
    pill.pointer(-13., 0.);
    pill.step(0.3, 0.2, false);
    for paused in [true, false, true] {
        pill.pressed = pill.button_at(-13., 0.);
        assert_eq!(pill.release(-13., 0.), Some(Button::Toggle));
        pill.paused = paused;
        assert!(pill.measuring() && pill.hovered);
    }
    pill.pointer(200., 40.);
    pill.step(0.4, 0., false);
    assert!(!pill.hovered);
    assert_eq!(pill.button_at(-13., 0.), Some(Button::Toggle));
    pill.pointer(98., 0.);
    pill.step(0.5, 0., false);
    pill.pressed = pill.button_at(98., 0.);
    assert_eq!(pill.release(98., 0.), Some(Button::Finish));
    assert_eq!(pill.button_at(-13., 0.), None);
}

#[test]
fn layered_window_stays_hidden_and_never_activates() -> Result<()> {
    let overlay = Overlay::new(Arc::default(), || (), || ())?;
    let hwnd = overlay.hwnd;
    let style = || WINDOW_EX_STYLE(unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32);
    assert!(
        style().contains(WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT)
    );
    {
        let mut window = overlay.window.borrow_mut();
        window.origin = POINT {
            x: -14000,
            y: -14000,
        };
        window.set_phase(hwnd, Phase::Recording, "正在录音")?;
        assert!(!style().contains(WS_EX_TRANSPARENT) && style().contains(WS_EX_NOACTIVATE));
        let now = window.started.elapsed().as_secs_f64();
        window.pill.step(now + 0.1, 0.1, false);
        window.canvas.render(&window.pill)?;
        window.canvas.display(hwnd, window.origin, 1.0)?;
    }
    let hit = |x: i32| unsafe {
        let position = ((-14000 + 38) << 16) | ((-14000 + 167 + x) & 0xffff);
        SendMessageW(hwnd, WM_NCHITTEST, None, Some(LPARAM(position as isize))).0
    };
    assert_eq!(hit(0), HTCLIENT as isize);
    assert_eq!(hit(98), HTTRANSPARENT as isize);
    assert_eq!(
        unsafe { SendMessageW(hwnd, WM_MOUSEACTIVATE, None, None) }.0,
        MA_NOACTIVATE as isize
    );
    overlay
        .window
        .borrow_mut()
        .set_phase(hwnd, Phase::Processing, "正在整理录音")?;
    assert!(style().contains(WS_EX_TRANSPARENT | WS_EX_NOACTIVATE));
    assert_eq!(hit(0), HTTRANSPARENT as isize);
    assert!(!unsafe { IsWindowVisible(hwnd) }.as_bool());
    Ok(())
}

#[test]
fn offscreen_render_matches_dpi_and_preserves_transparency() -> Result<()> {
    for scale in [1.0, 1.25, 1.5, 2.0] {
        let mut canvas = Canvas::new(scale)?;
        let mut pill = Pill::default();
        pill.present(Phase::Recording, 0.0, 0.0);
        for frame in 0..=120 {
            pill.step(frame as f64 / 60.0, 0.1, true);
        }
        canvas.clock(pill.second)?;
        pill.can_pause = true;
        for name in ["Recording", "Hover", "Paused", "Copied"] {
            if name == "Hover" {
                pill.pointer(0.0, 0.0);
                pill.step(2.1, 0.1, false);
            } else if name == "Paused" {
                pill.paused = true;
                pill.pointer(-13., 0.);
                pill.step(2.2, 0., false);
            } else if name == "Copied" {
                let width = canvas.label("文件已复制", false)?;
                pill.present(Phase::Success, width, 2.1);
                pill.step(2.2, 0.0, false);
            }
            canvas.render(&pill)?;
            let size = canvas.size();
            let pixels = canvas.pixels();
            let sample = |x: f32| {
                let col = ((WIDTH / 2.0 + x) * scale).round() as i32;
                let index = ((size.cy / 2 * size.cx + col) * 4) as usize;
                &pixels[index..index + 4]
            };
            assert_eq!(&pixels[..4], &[0; 4]);
            assert!(sample(0.0)[3] > 240);
            assert_eq!(sample(98.0)[3] > 240, matches!(name, "Hover" | "Paused"));
            if name == "Paused" {
                assert!(sample(-62.)[0] > 210 && sample(-62.)[1] > 145);
            } else if name != "Copied" {
                let dot = sample(-60.0);
                assert!(dot[0] > 220 && dot[1] < 130 && dot[2] < 110);
            }
            if let Some(folder) = std::env::var_os("VOICEDROP_PREVIEW") {
                let folder = std::path::Path::new(&folder);
                std::fs::create_dir_all(folder)?;
                let file = std::fs::File::create(folder.join(format!("{name}-{scale}.png")))?;
                let mut encoder = png::Encoder::new(file, size.cx as u32, size.cy as u32);
                encoder.set_color(png::ColorType::Rgba);
                encoder.set_depth(png::BitDepth::Eight);
                encoder.write_header()?.write_image_data(&pixels)?;
            }
        }
    }
    Ok(())
}
