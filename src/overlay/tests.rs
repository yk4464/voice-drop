use super::*;

#[test]
#[ignore = "在交互式桌面上测量录音、暂停与继续时的实际提交间隔"]
fn measure_frame_pacing() -> Result<()> {
    let peak = Arc::new(AtomicU32::new(0));
    let mut overlay = Overlay::new(peak.clone(), || (), || ())?;
    let clock = Arc::new(crate::audio::CaptureClock::default());
    let control = clock.clone();
    overlay.set_clock(clock.clone(), move || control.toggle());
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
    let mut folding = 0;
    let mut unfolding = 0;
    crate::pacing::measure(hwnd.0, FRAME, std::time::Duration::from_secs(5), |t| {
        let pause = matches!(t.as_millis(), 900..1700 | 2650..2800 | 3400..4050);
        if pause != clock.paused() {
            clock.toggle();
        }
        let window = overlay.window.borrow();
        if (0.05..0.95).contains(&window.pill.folded()) {
            if window.pill.paused {
                folding += 1;
            } else {
                unfolding += 1;
            }
        }
        peak.store(
            (0.05 + 0.04 * (t.as_secs_f32() * 27.).sin()).to_bits(),
            Ordering::Relaxed,
        );
    });
    assert!(folding > 0 && unfolding > 0);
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
        let (width, height) = pill.outline();
        assert!((width - 236.).abs() < 0.5 && (height - 40.).abs() < 0.5);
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
    pill.present(Phase::Recording, 0., 0.);
    pill.step(0.2, 0.2, false);
    assert_eq!(pill.button_at(0., 0.), None);
    pill.can_pause = true;
    // 先点中段再展开，不需要等待按钮动画。两端按下后滑到中段也不应触发暂停。
    for x in [-74., -60., -13., 0., 45., 74.] {
        assert_eq!(pill.button_at(x, 0.), Some(Button::Toggle));
    }
    pill.pointer(0., 0.);
    pill.pressed = pill.button_at(0., 0.);
    assert!(!pill.contains(98., 0.));
    pill.step(0.3, 0.2, false);
    assert_eq!(pill.release(98., 0.), None);
    for x in [-98., 98.] {
        pill.pressed = pill.button_at(x, 0.);
        assert_eq!(pill.release(0., 0.), None);
        assert_eq!(pill.button_at(x.signum() * 79., 0.), None);
    }
    pill.pressed = pill.button_at(-13., 0.);
    assert_eq!(pill.release(-13., 28.), None);
    for paused in [true, false, true] {
        pill.pressed = pill.button_at(-45., 0.);
        assert_eq!(pill.release(43., 0.), Some(Button::Toggle));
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
fn pause_clears_previous_peaks_and_resume_starts_with_new_audio() {
    let mut pill = Pill::default();
    pill.present(Phase::Recording, 0., 0.);
    for frame in 1..=60 {
        pill.step(frame as f64 / 60., 0.8, true);
    }
    assert!(pill.bars.iter().all(|bar| bar.value > 0.5));
    pill.paused = true;
    for frame in 61..=120 {
        pill.step(frame as f64 / 60., 1., true);
    }
    assert_eq!(pill.second, 1);
    pill.paused = false;
    for frame in 121..=134 {
        pill.step(frame as f64 / 60., 0., true);
        assert!(pill.bars.iter().all(|bar| bar.value.abs() < 0.001));
    }
}

#[test]
fn pause_reverses_in_place_and_does_not_move_the_buttons() {
    for hz in [30, 60, 90, 120, 144, 180, 240] {
        let mut pill = Pill::default();
        pill.can_pause = true;
        pill.present(Phase::Recording, 0., 0.);
        pill.pointer(0., 0.);
        pill.step(1., 0., false);
        let step = 1. / hz as f64;
        pill.paused = true;
        for frame in 1..=hz / 6 {
            pill.step(1. + frame as f64 * step, 0.5, true);
        }
        let middle = pill.folded();
        assert!((0.5..0.65).contains(&middle), "{hz} Hz 收拢进度 {middle}");
        assert_eq!(pill.second, 1);
        assert_eq!(pill.button_at(-98., 0.), Some(Button::Cancel));
        assert_eq!(pill.button_at(98., 0.), Some(Button::Finish));
        pill.paused = false;
        let now = 1. + (hz / 6) as f64 * step;
        pill.step(now + step, 0., true);
        assert!((pill.folded() - middle).abs() < 0.1);
        for frame in 2..=hz / 2 {
            pill.step(now + frame as f64 * step, 0., true);
        }
        assert!(pill.folded() < 0.001);
        pill.paused = true;
        pill.step(1.8, 0., false);
        assert_eq!(pill.folded(), 1.);
        pill.paused = false;
        pill.step(1.9, 0., false);
        assert_eq!(pill.folded(), 0.);
    }
}

#[test]
fn finishing_continues_the_current_fold_without_delaying_the_result() {
    for paused_frames in [0, 5, 30] {
        let mut pill = Pill::default();
        pill.present(Phase::Recording, 0., 0.);
        for frame in 1..=60 {
            pill.paused = frame > 60 - paused_frames;
            pill.step(frame as f64 / 60., 0.25, true);
        }
        let before = pill.folded();
        pill.present(Phase::Processing, 0., 1.);
        pill.paused = false;
        pill.step(1., 0., true);
        assert_eq!(pill.folded(), before);
        pill.step(1.1, 0., true);
        if paused_frames == 30 {
            assert_eq!(pill.folded(), 1.);
        } else {
            assert!(pill.folded() > before && pill.folded() < 1.);
            assert!(pill.bars[9].value > 0.2);
        }
        assert!(!pill.measuring() && !pill.contains(0., 0.));
        pill.present(Phase::Success, 64., 1.1);
        assert!(!pill.meter);
        pill.present(Phase::Recording, 0., 1.2);
        assert_eq!(pill.folded(), 0.);
    }
}

#[test]
fn pause_draws_a_narrowing_wave_even_in_silence() -> Result<()> {
    let mut canvas = Canvas::new(2.)?;
    canvas.clock(1)?;
    for peak in [0., 0.25] {
        let mut pill = Pill::default();
        pill.present(Phase::Recording, 0., 0.);
        let mut frame = 0;
        let mut bounds = [(0, 0); 3];
        for (end, sample) in [60, 70, 84].into_iter().zip(&mut bounds) {
            while frame < end {
                frame += 1;
                pill.paused = frame > 60;
                pill.step(frame as f64 / 60., peak, true);
            }
            canvas.render(&pill)?;
            let rgba = canvas.pixels();
            let stride = canvas.size().cx as usize;
            // 仅看波形区域。分别测量中轴上亮点的跨度和中央一根柱的高度。
            let lit = |x: usize, y: usize| rgba[(y * stride + x) * 4 + 1] > 80;
            let cx = stride / 2 - 25;
            let cy = canvas.size().cy as usize / 2;
            let mut row = (cx - 75..cx + 75).filter(|&x| lit(x, cy));
            let width = row.next_back().unwrap() - row.next().unwrap();
            let height = (cy - 26..cy + 26).filter(|&y| lit(cx, y)).count();
            *sample = (width, height);
        }
        let [(full, high), (middle, half), (rest, low)] = bounds;
        assert!(
            full > middle && middle > rest && rest < full * 3 / 4,
            "{bounds:?}"
        );
        if peak > 0. {
            assert!(high > half && half > low + 6 && low <= 6, "{bounds:?}");
        }
    }
    Ok(())
}

#[test]
fn moving_between_actions_reverses_the_highlight_without_switching_the_held_action() {
    let mut pill = Pill::default();
    pill.can_pause = true;
    pill.present(Phase::Recording, 0., 0.);
    pill.step(0.5, 0., false);
    pill.pointer(0., 0.);
    pill.step(0.55, 0., true);
    let halfway = pill.outline().0;
    assert!((154.0..236.).contains(&halfway));
    assert_eq!(pill.button_at(98., 0.), None);
    assert_eq!(pill.button_at(0., 0.), Some(Button::Toggle));
    pill.pointer(165., 10.);
    pill.step(0.56, 0., true);
    assert!((pill.outline().0 - halfway).abs() < 12.);
    pill.pointer(0., 0.);
    pill.step(0.68, 0., true);
    pill.pointer(98., 0.);
    pill.step(0.70, 0., true);
    assert!(pill.highlight(Button::Finish) > 0. && pill.highlight(Button::Toggle) > 0.);
    pill.pressed = pill.button_at(98., 0.);
    pill.step(0.78, 0., true);
    assert!(pill.pressure(Button::Finish) > 0.8);
    pill.pointer(-98., 0.);
    pill.step(0.9, 0., true);
    assert_eq!(pill.highlight(Button::Cancel), 0.);
    assert_eq!(pill.release(-98., 0.), None);
}

#[test]
fn layered_window_stays_hidden_and_never_activates() -> Result<()> {
    let overlay = Overlay::new(Arc::default(), || (), || ())?;
    let clock = Arc::new(crate::audio::CaptureClock::default());
    let control = clock.clone();
    overlay.set_clock(clock.clone(), move || control.toggle());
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
    let mouse = |msg: u32, x: i32| unsafe {
        SendMessageW(
            hwnd,
            msg,
            None,
            Some(LPARAM(((38 << 16) | (167 + x)) as isize)),
        );
    };
    mouse(WM_LBUTTONDOWN, -32);
    mouse(WM_LBUTTONUP, -32);
    assert!(clock.paused());
    mouse(WM_LBUTTONDOWN, 45);
    mouse(WM_LBUTTONUP, 45);
    assert!(!clock.paused());
    mouse(WM_LBUTTONDOWN, 0);
    mouse(WM_CAPTURECHANGED, 0);
    mouse(WM_LBUTTONUP, 0);
    assert!(!clock.paused());
    overlay
        .window
        .borrow_mut()
        .set_phase(hwnd, Phase::Processing, "正在整理录音")?;
    assert!(style().contains(WS_EX_TRANSPARENT | WS_EX_NOACTIVATE));
    assert_eq!(hit(0), HTTRANSPARENT as isize);
    mouse(WM_LBUTTONDOWN, 0);
    mouse(WM_LBUTTONUP, 0);
    assert!(!clock.paused());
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
            let t = frame as f32 / 60.;
            let level = 0.003 + 0.28 * (t * 13.).sin().powi(4) * (t * 23.).cos().abs();
            pill.step(frame as f64 / 60.0, level, true);
        }
        canvas.clock(pill.second)?;
        pill.can_pause = true;
        for name in [
            "Recording",
            "Hover",
            "Finish",
            "Paused",
            "Resting",
            "Copied",
        ] {
            if name == "Hover" {
                pill.pointer(0.0, 0.0);
                pill.step(2.0, 0.1, false);
            } else if name == "Finish" {
                pill.pointer(98., 0.);
                pill.step(2.0, 0.1, false);
            } else if name == "Paused" {
                pill.paused = true;
                pill.pointer(-13., 0.);
                pill.step(2.2, 0., false);
            } else if name == "Resting" {
                pill.pointer(200., 0.);
                pill.step(2.3, 0., false);
            } else if name == "Copied" {
                let width = canvas.label("文件已复制", false)?;
                pill.present(Phase::Success, width, 2.4);
                pill.step(2.5, 0.0, false);
            }
            canvas.render(&pill)?;
            let size = canvas.size();
            let pixels = canvas.pixels();
            let sample = |x: f32| {
                let col = ((WIDTH / 2.0 + x) * scale).floor() as i32;
                let index = ((size.cy / 2 * size.cx + col) * 4) as usize;
                &pixels[index..index + 4]
            };
            assert_eq!(&pixels[..4], &[0; 4]);
            assert!(sample(0.0)[3] > 240);
            let expanded = matches!(name, "Hover" | "Paused" | "Finish");
            assert_eq!(sample(98.0)[3] > 240, expanded);
            if expanded {
                assert!((-110..=110).all(|x| sample(x as f32)[3] > 240));
            }
            if matches!(name, "Hover" | "Paused" | "Resting") {
                let glyph = sample(if name == "Paused" { -62.5 } else { -62. });
                assert!(
                    glyph[0] > 160 && glyph[1] > 160,
                    "{scale} 倍 {name} 指示灯 {glyph:?}"
                );
            } else if name != "Copied" {
                let dot = sample(-60.0);
                assert!(dot[0] > 220 && dot[1] < 130 && dot[2] < 110);
            }
            if name == "Hover" {
                // 中段每根波形柱仍在原位，相邻柱间没有覆盖波形的实心按钮。
                for i in 3..16 {
                    let x = -47. + 69. * i as f32 / 18.;
                    assert!(sample(x)[0] > 135, "{scale} 倍下第 {i} 根波形柱丢失");
                    assert!(
                        sample(x + 1.9)[0] < 150,
                        "{scale} 倍下第 {i} 根波形柱间隙被遮挡"
                    );
                }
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
