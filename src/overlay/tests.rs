use super::view::{LevelHealth, Rect, Tone, constant_alpha, level_health};
use super::*;
use crate::config::{OverlaySettings, OverlayStyle};
use std::cell::Cell;

#[test]
#[ignore = "在交互式桌面上测量录音、暂停与继续时的实际提交间隔"]
fn measure_frame_pacing() -> Result<()> {
    let peak = Arc::new(AtomicU32::new(0));
    let mut overlay = Overlay::new(peak.clone(), || (), || ())?;
    overlay.set_real_input_poll(false);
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
    overlay.set_real_input_poll(false);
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
    overlay.set_real_input_poll(false);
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

fn primary_work_area() -> (i32, i32, i32, i32) {
    let (_, primary) = monitor_work_areas();
    primary
}

fn send_mouse(hwnd: HWND, msg: u32, x: i32, y: i32) {
    let lparam = ((y as isize & 0xffff) << 16) | (x as isize & 0xffff);
    unsafe {
        SendMessageW(hwnd, msg, Some(WPARAM(0)), Some(LPARAM(lparam)));
    }
}

fn client_lparam_point(_hwnd: HWND, lx: f32, ly: f32, scale: f32) -> (i32, i32) {
    ((lx * scale).round() as i32, (ly * scale).round() as i32)
}

#[test]
fn ensure_visible_pos_handles_monitors_fallback_and_negative_coords() {
    let primary = (0, 0, 1920, 1040);
    let right_second = (1920, 0, 4480, 1400);
    let left_second = (-1920, 0, 0, 1040);

    // 副屏（右侧或左侧负坐标）内有效位置原样保留。
    assert_eq!(
        ensure_visible_pos((2200, 200, 2400, 260), &[primary, right_second], primary),
        [2200, 200]
    );
    assert_eq!(
        ensure_visible_pos((-1800, 300, -1600, 350), &[primary, left_second], primary),
        [-1800, 300]
    );
    // 与任一显示器工作区相交面积 > 0 即保持不动；仅贴边相交面积为 0 则回落。
    assert_eq!(
        ensure_visible_pos((-150, 500, 50, 560), &[primary], primary),
        [-150, 500]
    );
    assert_eq!(
        ensure_visible_pos((-200, 500, 0, 560), &[primary], primary),
        [860, 956]
    );

    // 副屏拔掉后只剩主屏：原副屏位置回落到主屏底部居中可见处。
    let fallback = ensure_visible_pos((2200, 200, 2400, 260), &[primary], primary);
    assert_eq!(fallback, [860, 956]);
    let w = 200;
    let h = 60;
    assert!(
        fallback[0] >= primary.0
            && fallback[1] >= primary.1
            && fallback[0] + w <= primary.2
            && fallback[1] + h <= primary.3
    );

    // 负坐标主屏（主屏在左侧）回落位置也在主屏内。
    let neg_primary = (-1920, 0, 0, 1040);
    let neg_pos = ensure_visible_pos((500, 500, 700, 560), &[neg_primary], neg_primary);
    assert_eq!(neg_pos, [-1920 + (1920 - 200) / 2, 956]);
    assert!(neg_pos[0] >= -1920 && neg_pos[0] + 200 <= 0);
}

#[test]
fn snap_position_snaps_edges_respects_disabled_and_negative_work() {
    let work = (0, 0, 1920, 1040);
    let size = (200, 50);
    // 靠近右/下边缘吸附到贴边 margin 内。
    assert_eq!(
        snap_position([1705, 300], size, work, 12, 30, true),
        [1708, 300]
    );
    assert_eq!(
        snap_position([600, 975], size, work, 12, 30, true),
        [600, 978]
    );
    assert_eq!(
        snap_position([1705, 975], size, work, 12, 30, true),
        [1708, 978]
    );
    // 靠近左/上边缘。
    assert_eq!(snap_position([-6, -4], size, work, 12, 30, true), [12, 12]);
    // 远离边缘不吸附。
    assert_eq!(
        snap_position([600, 400], size, work, 12, 30, true),
        [600, 400]
    );
    // enabled = false 不吸附，即使紧贴边缘也原样返回。
    assert_eq!(
        snap_position([1705, 1030], size, work, 12, 30, false),
        [1705, 1030]
    );
    // 主屏左侧的负坐标副屏正常工作，且结果不超出工作区。
    let left_work = (-1920, 0, 0, 1040);
    assert_eq!(
        snap_position([-1915, 300], size, left_work, 12, 30, true),
        [-1908, 300]
    );
    assert_eq!(
        snap_position([-206, 300], size, left_work, 12, 30, true),
        [-212, 300]
    );
    let p = snap_position([-1910, 990], size, left_work, 12, 30, true);
    assert!(p[0] >= left_work.0 && p[0] + size.0 <= left_work.2);
    assert!(p[1] >= left_work.1 && p[1] + size.1 <= left_work.3);
}

#[test]
fn outline_sizes_differ_by_style_and_target_text_stays_inside_capsule() -> Result<()> {
    let mut overlay = Overlay::new(Arc::default(), || (), || ())?;
    overlay.set_real_input_poll(false);
    let hwnd = overlay.hwnd;
    overlay.set_clock(Arc::new(crate::audio::CaptureClock::default()), || {});
    {
        let mut w = overlay.window.borrow_mut();
        w.set_phase(hwnd, Phase::Recording, "正在录音")?;
    }

    let standard_outline = {
        let w = overlay.window.borrow();
        let (width, height) = w.outline();
        assert!(width > 170.0 && height > 30.0);
        (width, height)
    };

    let mut opts = OverlaySettings {
        style: OverlayStyle::Compact,
        ..OverlaySettings::default()
    };
    overlay.configure(&opts, true, 0xff8067);
    let compact_outline = overlay.window.borrow().outline();
    assert!(
        compact_outline.0 < standard_outline.0 && compact_outline.1 < standard_outline.1,
        "Compact 应比 Standard 更窄更矮: {standard_outline:?} vs {compact_outline:?}"
    );

    opts.style = OverlayStyle::Dot;
    overlay.configure(&opts, true, 0xff8067);
    let dot_outline = overlay.window.borrow().outline();
    assert!(
        (dot_outline.0 - dot_outline.1).abs() < 0.01 && (44.0..=56.0).contains(&dot_outline.0),
        "Dot 应为 44~56 正方形小尺寸: {dot_outline:?}"
    );

    // 回到 Standard 测试目标文案与超长省略边界。
    opts.style = OverlayStyle::Standard;
    overlay.configure(&opts, true, 0xff8067);
    overlay.set_target("飞书", "文件剪贴板粘贴");
    {
        let w = overlay.window.borrow();
        let layout = w.compute_layout();
        let (srect, sub) = layout.subtitle.as_ref().expect("应有目标次级行");
        assert_eq!(sub.text, "飞书 · 文件剪贴板粘贴");
        assert!(srect.inside_of(&layout.capsule));
    }

    overlay.set_target(
        &"飞书目标应用名称超长重复".repeat(20),
        "本次临时改道投递策略：文件剪贴板粘贴并自动发送",
    );
    overlay.set_marker_count(12);
    for style in [OverlayStyle::Standard, OverlayStyle::Compact] {
        opts.style = style;
        overlay.configure(&opts, false, 0x2f6fed);
        let w = overlay.window.borrow();
        let layout = w.compute_layout();
        let max_w = if style == OverlayStyle::Standard {
            440.0
        } else {
            360.0
        };
        assert!(
            layout.capsule.w <= max_w && layout.capsule.right() <= layout.win_w,
            "{style:?} 超长目标文案胶囊宽度超限: {}",
            layout.capsule.w
        );
        let (srect, sub) = layout.subtitle.as_ref().expect("录音态应保留目标标签");
        assert!(srect.inside_of(&layout.capsule));
        if style == OverlayStyle::Compact {
            assert!(sub.text.chars().count() <= 14);
        }
        let badge = layout.badge.expect("标记数大于 0 应显示徽标");
        assert!(badge.inside_of(&layout.capsule));
        assert!(layout.bars_rect.right() <= badge.x && badge.right() <= layout.timer_rect.x);
        assert!(layout.timer_rect.inside_of(&layout.capsule));
    }

    // name 为空时隐藏目标标签、恢复紧凑宽度。
    opts.style = OverlayStyle::Standard;
    overlay.configure(&opts, true, 0xff8067);
    overlay.set_marker_count(0);
    overlay.set_target("", "文件剪贴板粘贴");
    let w = overlay.window.borrow();
    let layout = w.compute_layout();
    assert!(layout.subtitle.is_none());
    assert!(layout.badge.is_none());
    assert!((layout.capsule.w - standard_outline.0).abs() < 0.5);
    Ok(())
}

#[test]
fn opacity_clamps_and_source_constant_alpha_applies_on_every_draw() -> Result<()> {
    assert_eq!(view::clamp_opacity(0.1), 0.3);
    assert_eq!(view::clamp_opacity(0.3), 0.3);
    assert_eq!(view::clamp_opacity(0.65), 0.65);
    assert_eq!(view::clamp_opacity(1.0), 1.0);
    assert_eq!(view::clamp_opacity(1.8), 1.0);
    assert_eq!(view::clamp_opacity(f32::NAN), 1.0);
    assert_eq!(constant_alpha(1.0, 1.0), 255);
    assert_eq!(constant_alpha(0.3, 1.0), 77);
    assert_eq!(constant_alpha(0.5, 0.5), 64);

    let mut overlay = Overlay::new(Arc::default(), || (), || ())?;
    overlay.set_real_input_poll(false);
    let hwnd = overlay.hwnd;
    overlay.set_clock(Arc::new(crate::audio::CaptureClock::default()), || {});
    {
        let mut w = overlay.window.borrow_mut();
        w.origin = POINT {
            x: -14000,
            y: -14000,
        };
        w.set_phase(hwnd, Phase::Recording, "正在录音")?;
        w.pill.alpha = 1.0;
    }
    let mut opts = OverlaySettings {
        opacity: 0.02,
        ..OverlaySettings::default()
    };
    overlay.configure(&opts, true, 0xff8067);
    {
        let w = overlay.window.borrow();
        assert!((w.view.opacity - 0.3).abs() < 1e-6);
        assert!((w.canvas.opacity - 0.3).abs() < 1e-6);
        w.canvas.display(hwnd, w.origin, 1.0)?;
        assert_eq!(w.canvas.last_source_alpha.get(), 77);
    }
    // 通过 tick 重绘路径同样写入 SourceConstantAlpha。
    {
        let mut w = overlay.window.borrow_mut();
        w.pill.alpha = 1.0;
        w.tick(hwnd)?;
        assert_eq!(
            w.canvas.last_source_alpha.get(),
            constant_alpha(w.view.opacity, w.pill.alpha)
        );
        assert_eq!(w.canvas.last_source_alpha.get(), 77);
    }
    opts.opacity = 2.0;
    overlay.configure(&opts, true, 0xff8067);
    {
        let mut w = overlay.window.borrow_mut();
        assert_eq!(w.view.opacity, 1.0);
        w.pill.alpha = 1.0;
        w.canvas.display(hwnd, w.origin, 1.0)?;
        assert_eq!(w.canvas.last_source_alpha.get(), 255);
        // 不被 SetLayeredWindowAttributes 覆盖：窗口仍走分层像素 alpha。
        w.hide(hwnd);
    }
    Ok(())
}

#[test]
fn new_buttons_push_events_while_legacy_buttons_keep_callbacks() -> Result<()> {
    let cancel_calls = Rc::new(Cell::new(0));
    let finish_calls = Rc::new(Cell::new(0));
    let toggle_calls = Rc::new(Cell::new(0));
    let (c1, f1) = (cancel_calls.clone(), finish_calls.clone());
    let mut overlay = Overlay::new(
        Arc::default(),
        move || c1.set(c1.get() + 1),
        move || f1.set(f1.get() + 1),
    )?;
    overlay.set_real_input_poll(false);
    let clock = Arc::new(crate::audio::CaptureClock::default());
    let control_clock = clock.clone();
    let t1 = toggle_calls.clone();
    overlay.set_clock(clock.clone(), move || {
        control_clock.toggle();
        t1.set(t1.get() + 1);
    });
    let hwnd = overlay.hwnd;
    overlay.present(Phase::Recording, "正在录音", 0)?;
    // 移到离屏位置，避免真实鼠标位置干扰本测试的 hover 计算。
    {
        let mut w = overlay.window.borrow_mut();
        w.origin = POINT {
            x: -14000,
            y: -14000,
        };
        w.anchor_synced = true;
        w.view.hovering_body = true;
        w.view.expansion.reset(1.0);
    }
    overlay.present(Phase::Recording, "正在录音", 0)?;
    {
        let mut w = overlay.window.borrow_mut();
        // present 可能重新锚定，再次固定离屏与展开态。
        w.origin = POINT {
            x: -14000,
            y: -14000,
        };
        w.anchor_synced = true;
        w.view.hovering_body = true;
        w.view.expansion.reset(1.0);
    }

    let click_logical = |ov: &Overlay, control: Control| {
        let (cx, cy, scale) = {
            let mut w = ov.window.borrow_mut();
            w.view.hovering_body = true;
            w.view.expansion.reset(1.0);
            let layout = w.compute_layout();
            let (rect, _) = layout.hit_rect(control).expect("按钮命中框存在");
            assert_eq!(
                layout.control_at(rect.center_x(), rect.center_y()),
                Some(control)
            );
            (rect.center_x(), rect.center_y(), w.canvas.scale)
        };
        let (px, py) = client_lparam_point(hwnd, cx, cy, scale);
        send_mouse(hwnd, WM_LBUTTONDOWN, px, py);
        send_mouse(hwnd, WM_LBUTTONUP, px, py);
    };

    assert!(overlay.take_events().is_empty());
    click_logical(&overlay, Control::Marker);
    click_logical(&overlay, Control::Restart);
    click_logical(&overlay, Control::Reroute);
    assert_eq!(
        overlay.take_events(),
        vec![
            OverlayEvent::Marker,
            OverlayEvent::Restart,
            OverlayEvent::Reroute
        ]
    );
    assert!(overlay.take_events().is_empty());
    assert_eq!(cancel_calls.get(), 0);
    assert_eq!(finish_calls.get(), 0);
    assert_eq!(toggle_calls.get(), 0);

    // 原有 Cancel/Finish/Toggle 仍走原回调，不进 take_events。
    click_logical(&overlay, Control::Cancel);
    assert_eq!(cancel_calls.get(), 1);
    click_logical(&overlay, Control::Finish);
    assert_eq!(finish_calls.get(), 1);
    click_logical(&overlay, Control::Toggle);
    assert_eq!(toggle_calls.get(), 1);
    assert!(clock.paused(), "Toggle 回调应真正切换暂停状态");
    click_logical(&overlay, Control::Toggle);
    assert_eq!(toggle_calls.get(), 2);
    assert!(!clock.paused());
    assert!(overlay.take_events().is_empty());

    // 按住完成按钮后移动 ≥4px 再松开：视为取消点击，不触发回调也不产生事件。
    {
        let (cx, cy, scale) = {
            let mut w = overlay.window.borrow_mut();
            w.view.expansion.reset(1.0);
            w.view.hovering_body = true;
            let layout = w.compute_layout();
            let (rect, _) = layout.hit_rect(Control::Finish).unwrap();
            (rect.center_x(), rect.center_y(), w.canvas.scale)
        };
        let (px, py) = client_lparam_point(hwnd, cx, cy, scale);
        send_mouse(hwnd, WM_LBUTTONDOWN, px, py);
        send_mouse(hwnd, WM_MOUSEMOVE, px + 40, py + 30);
        send_mouse(hwnd, WM_LBUTTONUP, px + 40, py + 30);
    }
    assert_eq!(finish_calls.get(), 1);
    assert!(overlay.take_events().is_empty());
    assert!(overlay.take_error().is_none());
    Ok(())
}

#[test]
fn popover_lifecycle_hit_rects_and_button_clicks_work_without_transparency() -> Result<()> {
    let cancel_calls = Rc::new(Cell::new(0));
    let c1 = cancel_calls.clone();
    let mut overlay = Overlay::new(Arc::default(), move || c1.set(c1.get() + 1), || {})?;
    overlay.set_real_input_poll(false);
    let hwnd = overlay.hwnd;
    assert!(!overlay.is_popover_open());

    overlay.set_popover(Some(PopoverSpec {
        title: "录音已就绪 · 12.4 秒".into(),
        default_label: "仅附加".into(),
        remaining_secs: 5,
        can_preview: false,
    }));
    assert!(overlay.is_popover_open());
    let exstyle = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 };
    assert!(exstyle & WS_EX_NOACTIVATE.0 != 0);
    assert!(exstyle & WS_EX_TRANSPARENT.0 == 0, "Popover 不能穿透鼠标");

    let click_control = |overlay: &Overlay, control: Control| {
        let (rect, origin, scale) = {
            let w = overlay.window.borrow();
            let layout = w.compute_layout();
            let (r, _) = layout.hit_rect(control).unwrap();
            assert!(r.inside_of(&Rect {
                x: 0.0,
                y: 0.0,
                w: layout.win_w,
                h: layout.win_h,
            }));
            assert!(r.inside_of(&layout.panel));
            (r, w.origin, w.canvas.scale)
        };
        let (px, py) = client_lparam_point(hwnd, rect.center_x(), rect.center_y(), scale);
        let lparam =
            (((origin.y + py) as isize & 0xffff) << 16) | ((origin.x + px) as isize & 0xffff);
        let hit =
            unsafe { SendMessageW(hwnd, WM_NCHITTEST, Some(WPARAM(0)), Some(LPARAM(lparam))).0 };
        assert_eq!(hit, HTCLIENT as isize, "{control:?} 必须可被鼠标命中");
        send_mouse(hwnd, WM_LBUTTONDOWN, px, py);
        send_mouse(hwnd, WM_LBUTTONUP, px, py);
    };

    // can_preview = false 时试听置灰不响应。
    click_control(&overlay, Control::PopPlay);
    assert!(overlay.take_events().is_empty());

    let cases = [
        (Control::PopTrim, OverlayEvent::PopoverTrim),
        (Control::PopStudio, OverlayEvent::PopoverStudio),
        (Control::PopCopy, OverlayEvent::PopoverCopy),
        (Control::PopFavorite, OverlayEvent::PopoverFavorite),
        (Control::PopDiscard, OverlayEvent::PopoverDiscard),
        (Control::PopConfirm, OverlayEvent::PopoverConfirm),
        (Control::PopClose, OverlayEvent::PopoverDismiss),
    ];
    for (control, event) in cases {
        click_control(&overlay, control);
        assert_eq!(overlay.take_events(), vec![event], "{control:?} 事件不匹配");
        assert!(overlay.take_events().is_empty());
    }

    // 开启 can_preview 后试听可用。
    overlay.set_popover(Some(PopoverSpec {
        title: "录音已就绪 · 12.4 秒".into(),
        default_label: "仅附加".into(),
        remaining_secs: 3,
        can_preview: true,
    }));
    click_control(&overlay, Control::PopPlay);
    assert_eq!(overlay.take_events(), vec![OverlayEvent::PopoverPlay]);

    // 点击面板外（窗口内空白边距）发出 PopoverDismiss。
    send_mouse(hwnd, WM_LBUTTONDOWN, 2, 2);
    assert_eq!(overlay.take_events(), vec![OverlayEvent::PopoverDismiss]);

    // 非录音态且已结束展示时 set_popover(None) 收起窗口。
    overlay.set_popover(None);
    assert!(!overlay.is_popover_open());
    assert!(!unsafe { IsWindowVisible(hwnd) }.as_bool());
    assert_eq!(cancel_calls.get(), 0);
    assert!(overlay.take_error().is_none());
    Ok(())
}

#[test]
fn dot_click_expands_below_four_px_and_drag_moves_with_snap_and_fallback() -> Result<()> {
    let (work_left, work_top, work_right, work_bottom) = primary_work_area();
    let start = [
        work_left + (work_right - work_left) / 2 - 100,
        work_top + 260,
    ];
    let mut overlay = Overlay::new(Arc::default(), || (), || {})?;
    overlay.set_real_input_poll(false);
    let hwnd = overlay.hwnd;
    let mut opts = OverlaySettings {
        style: OverlayStyle::Dot,
        pos: Some(start),
        snap_edge: true,
        ..OverlaySettings::default()
    };
    overlay.configure(&opts, true, 0xff8067);
    {
        let mut w = overlay.window.borrow_mut();
        w.set_phase(hwnd, Phase::Recording, "正在录音")?;
        w.origin = POINT {
            x: start[0],
            y: start[1],
        };
        w.anchor_synced = true;
        w.pill.can_pause = true;
    }

    let dot_client = {
        let w = overlay.window.borrow();
        let layout = w.compute_layout();
        let s = w.canvas.scale;
        (
            (layout.capsule.center_x() * s).round() as i32,
            (layout.capsule.center_y() * s).round() as i32,
            s,
        )
    };
    let (cx, cy, _) = dot_client;

    // 位移 < 4px 的单击：展开为 Compact 并露出新按钮。
    send_mouse(hwnd, WM_LBUTTONDOWN, cx, cy);
    send_mouse(hwnd, WM_LBUTTONUP, cx + 1, cy + 1);
    {
        let w = overlay.window.borrow();
        assert!(w.view.dot_expanded, "Dot 单击应展开");
        assert_eq!(w.view.effective_style(), OverlayStyle::Compact);
        let layout = w.compute_layout();
        let (mrect, _) = layout.hit_rect(Control::Marker).unwrap();
        assert_eq!(
            layout.control_at(mrect.center_x(), mrect.center_y()),
            Some(Control::Marker),
            "展开后标记按钮可直接点击"
        );
    }
    assert_eq!(
        lock_handle(&overlay.position_handle).clone(),
        Some(start),
        "单击不改变位置句柄"
    );

    // 展开态点击非按钮身体收回 Dot。
    {
        let (bx, by) = {
            let w = overlay.window.borrow();
            let layout = w.compute_layout();
            // 取胶囊左侧非按钮条区域。
            let x = layout.capsule.x + 8.0;
            let y = layout.capsule.y + layout.meter_h / 2.0;
            assert_eq!(layout.control_at(x, y), None);
            (x, y)
        };
        let s = overlay.window.borrow().canvas.scale;
        let (px, py) = client_lparam_point(hwnd, bx, by, s);
        send_mouse(hwnd, WM_LBUTTONDOWN, px, py);
        send_mouse(hwnd, WM_LBUTTONUP, px + 1, py);
    }
    assert!(!overlay.window.borrow().view.dot_expanded);

    // 位移 ≥ 4px 视为拖动：位置移动、position_handle 更新，且不会展开。
    let before = overlay.window.borrow().origin;
    send_mouse(hwnd, WM_LBUTTONDOWN, cx, cy);
    send_mouse(hwnd, WM_MOUSEMOVE, cx + 12, cy + 8);
    send_mouse(hwnd, WM_LBUTTONUP, cx + 12, cy + 8);
    {
        let w = overlay.window.borrow();
        assert!(!w.view.dot_expanded, "拖动后不能触发展开");
        assert_eq!(w.origin.x, before.x + 12);
        assert_eq!(w.origin.y, before.y + 8);
        assert!(w.user_dragged);
        assert_eq!(
            lock_handle(&w.position_handle).clone(),
            Some([before.x + 12, before.y + 8])
        );
    }

    // 用户拖动后，再次 configure 同样的 opts.pos 不会把窗口拽回旧坐标；传新 pos 才移动。
    opts.pos = Some(start);
    overlay.configure(&opts, true, 0xff8067);
    assert_eq!(
        overlay.window.borrow().origin.x,
        before.x + 12,
        "用户手动拖动后同值 configure 不应覆盖位置"
    );
    let moved = [start[0] + 80, start[1] + 40];
    opts.pos = Some(moved);
    overlay.configure(&opts, true, 0xff8067);
    assert_eq!(overlay.window.borrow().origin.x, moved[0]);
    assert_eq!(lock_handle(&overlay.position_handle()).clone(), Some(moved));

    // 手动模拟拖动靠近工作区右边缘 → 自动吸附并写回句柄。
    let scale = overlay.window.borrow().canvas.scale;
    let pw = (172.0 * scale).round() as i32;
    let target_left = work_right - pw - 6; // 距右边 6px < threshold 28px
    let cur_left = overlay.window.borrow().origin.x;
    let dx = target_left - cur_left;
    send_mouse(hwnd, WM_LBUTTONDOWN, cx, cy);
    send_mouse(hwnd, WM_MOUSEMOVE, cx + dx, cy);
    send_mouse(hwnd, WM_LBUTTONUP, cx + dx, cy);
    {
        let w = overlay.window.borrow();
        let margin = (12.0 * w.canvas.scale).round() as i32;
        assert_eq!(w.origin.x, work_right - pw - margin, "右边缘吸附位置");
        assert_eq!(
            lock_handle(&w.position_handle).clone(),
            Some([w.origin.x, w.origin.y])
        );
    }

    // 拖到所有显示器之外 → 松开时自动回落主屏并写回句柄。
    send_mouse(hwnd, WM_LBUTTONDOWN, cx, cy);
    send_mouse(hwnd, WM_MOUSEMOVE, cx - 30000, cy - 30000);
    send_mouse(hwnd, WM_LBUTTONUP, cx - 30000, cy - 30000);
    {
        let w = overlay.window.borrow();
        let handle_pos = lock_handle(&w.position_handle).unwrap();
        assert_eq!(handle_pos, [w.origin.x, w.origin.y]);
        assert!(
            w.origin.x >= work_left
                && w.origin.x + pw <= work_right
                && w.origin.y >= work_top
                && w.origin.y <= work_bottom
        );
    }

    // WM_DISPLAYCHANGE 时窗口完全脱离显示器也会回落主屏并更新句柄。
    {
        let mut w = overlay.window.borrow_mut();
        w.origin = POINT { x: 50000, y: 50000 };
    }
    unsafe {
        SendMessageW(hwnd, WM_DISPLAYCHANGE, Some(WPARAM(0)), None);
    }
    {
        let w = overlay.window.borrow();
        let handle_pos = lock_handle(&w.position_handle).unwrap();
        assert_eq!(handle_pos, [w.origin.x, w.origin.y]);
        assert!(w.origin.x >= work_left && w.origin.y >= work_top);
        drop(w);
        overlay.window.borrow_mut().hide(hwnd);
    }
    Ok(())
}

#[test]
fn audio_status_controls_silent_disconnect_and_health_feedback() -> Result<()> {
    assert_eq!(level_health(0.0), LevelHealth::Low);
    assert_eq!(level_health(0.019), LevelHealth::Low);
    assert_eq!(level_health(0.02), LevelHealth::Normal);
    assert_eq!(level_health(0.969), LevelHealth::Normal);
    assert_eq!(level_health(0.97), LevelHealth::Overload);
    assert_eq!(level_health(1.0), LevelHealth::Overload);

    let mut overlay = Overlay::new(Arc::default(), || (), || ())?;
    overlay.set_real_input_poll(false);
    let clock = Arc::new(crate::audio::CaptureClock::default());
    let control = clock.clone();
    overlay.set_clock(clock, move || control.toggle());
    let hwnd = overlay.hwnd;

    overlay.set_audio_status(0.4, 0.0, true, true);
    {
        let mut w = overlay.window.borrow_mut();
        w.set_phase(hwnd, Phase::Recording, "正在录音")?;
        let layout = w.compute_layout();
        let (_, sub) = layout.subtitle.as_ref().unwrap();
        assert_eq!(sub.tone, Tone::Silent);
        assert_eq!(sub.text, "未检测到声音，请检查麦克风");
        assert!(
            layout.level_bars.is_some(),
            "Standard 应画麦/系统双细电平条"
        );

        // 暂停态同样显示断连优先提示。
        w.pill.paused = true;
    }
    overlay.set_audio_status(0.4, 0.0, true, false);
    {
        let w = overlay.window.borrow();
        let layout = w.compute_layout();
        let (_, sub) = layout.subtitle.as_ref().unwrap();
        assert_eq!(sub.tone, Tone::MicOff);
        assert_eq!(sub.text, "麦克风已断开，已保留录音");
    }

    // 非录音态不显示无声预警。
    {
        let mut w = overlay.window.borrow_mut();
        w.pill.paused = false;
        w.set_phase(hwnd, Phase::Success, "已附加")?;
        assert!(w.compute_layout().subtitle.is_none());
    }

    // 标记徽标开关与 0.6s 高亮窗口。
    let mut w = overlay.window.borrow_mut();
    w.set_phase(hwnd, Phase::Recording, "正在录音")?;
    drop(w);
    let t0 = overlay.window.borrow().started.elapsed().as_secs_f64();
    overlay.set_marker_count(7);
    {
        let w = overlay.window.borrow();
        assert_eq!(w.view.marker_count, 7);
        assert!(w.compute_layout().badge.is_some());
        let now = w.started.elapsed().as_secs_f64();
        assert!(w.view.marker_flash_until > now && w.view.marker_flash_until - now <= 0.6);
        assert!(w.view.marker_flash_until - t0 <= 0.62);
    }
    overlay.set_marker_count(0);
    assert!(overlay.window.borrow().compute_layout().badge.is_none());
    Ok(())
}

struct RenderedFrame {
    rgba: Vec<u8>,
    width: i32,
    height: i32,
    layout: Layout,
}

fn render_offscreen(
    scale: f32,
    dark: bool,
    style: OverlayStyle,
    phase: Phase,
    setup: impl FnOnce(&mut View, &mut Pill),
) -> Result<RenderedFrame> {
    let mut view = View {
        dark,
        style,
        accent: 0xff8067,
        ..View::default()
    };
    let mut pill = Pill::default();
    pill.can_pause = true;
    pill.present(phase, 0.0, 0.0);
    for frame in 0..=100 {
        let level = 0.16 + 0.14 * ((frame as f32 * 0.21).sin()).abs();
        pill.step(frame as f64 / 60.0, level, true);
    }
    pill.second = 65;
    setup(&mut view, &mut pill);
    let now = 3.0;
    let message = if phase == Phase::Recording {
        "正在录音"
    } else {
        "文件已复制"
    };
    let layout = compute_layout(&view, &pill, phase, message);
    let mut canvas = Canvas::new(scale)?;
    canvas.render_view(&view, &pill, &layout, now, message)?;
    assert_eq!(canvas.size().cx, (layout.win_w * scale).round() as i32);
    assert_eq!(canvas.size().cy, (layout.win_h * scale).round() as i32);
    Ok(RenderedFrame {
        rgba: canvas.pixels(),
        width: canvas.size().cx,
        height: canvas.size().cy,
        layout,
    })
}

fn pixel_rgba(frame: &RenderedFrame, px: i32, py: i32) -> [u8; 4] {
    let x = px.clamp(0, frame.width - 1) as usize;
    let y = py.clamp(0, frame.height - 1) as usize;
    let i = (y * frame.width as usize + x) * 4;
    [
        frame.rgba[i],
        frame.rgba[i + 1],
        frame.rgba[i + 2],
        frame.rgba[i + 3],
    ]
}

fn assert_not_solid(frame: &RenderedFrame, label: &str) {
    let mut colors = std::collections::HashSet::new();
    let mut visible = 0usize;
    for p in frame.rgba.as_chunks::<4>().0.iter() {
        if p[3] > 32 {
            visible += 1;
            colors.insert((p[0] >> 4, p[1] >> 4, p[2] >> 4));
        }
    }
    assert!(visible > 300, "{label}: 可见像素太少 ({visible})");
    assert!(
        colors.len() > 20,
        "{label}: 画面近似纯色 ({})",
        colors.len()
    );
}

fn save_preview_png(
    dir: &std::path::Path,
    name: &str,
    frame: &RenderedFrame,
) -> Result<std::path::PathBuf> {
    // 叠加柔和的中性灰桌面渐变背景（原始像素已非预乘 RGBA），方便直接查看深色玻璃与浅色边框。
    let mut composited = vec![0u8; frame.rgba.len()];
    for (i, p) in frame.rgba.as_chunks::<4>().0.iter().enumerate() {
        let y = (i / frame.width as usize) as f32;
        let t = y / frame.height.max(1) as f32;
        let br = 152.0 - 24.0 * t;
        let bg = 160.0 - 24.0 * t;
        let bb = 172.0 - 24.0 * t;
        let a = p[3] as f32 / 255.0;
        composited[i * 4] = (p[0] as f32 * a + br * (1.0 - a)).round() as u8;
        composited[i * 4 + 1] = (p[1] as f32 * a + bg * (1.0 - a)).round() as u8;
        composited[i * 4 + 2] = (p[2] as f32 * a + bb * (1.0 - a)).round() as u8;
        composited[i * 4 + 3] = 255;
    }
    let path = dir.join(format!("{name}.png"));
    let file = std::fs::File::create(&path)?;
    let mut encoder = png::Encoder::new(file, frame.width as u32, frame.height as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&composited)?;
    Ok(path)
}

#[test]
fn offscreen_multidpi_dual_theme_render_and_previews() -> Result<()> {
    let dir = std::env::temp_dir().join("vd-overlay-previews");
    std::fs::create_dir_all(&dir)?;

    let mut saved_paths = Vec::new();
    for scale in [1.0_f32, 1.5, 2.0, 2.5] {
        for dark in [true, false] {
            for style in [OverlayStyle::Standard, OverlayStyle::Compact] {
                let frame = render_offscreen(scale, dark, style, Phase::Recording, |view, _| {
                    view.target_name = "飞书".into();
                    view.target_action = "文件剪贴板粘贴".into();
                    view.marker_count = 3;
                    view.mic_peak = 0.32;
                    view.sys_peak = 0.18;
                    view.audio_status_set = true;
                })?;
                assert_not_solid(&frame, "Recording+target");
                let l = &frame.layout;
                let (srect, sub) = l.subtitle.as_ref().expect("目标标签存在");
                assert!(srect.inside_of(&l.capsule));
                assert!(sub.text.contains("飞书"));
                // 胶囊左缘内部（避开圆点与文字）采样主题底色。
                let sample_x = ((l.capsule.x + 5.0) * scale).round() as i32;
                let sample_y = ((l.capsule.y + l.meter_h / 2.0) * scale).round() as i32;
                let px = pixel_rgba(&frame, sample_x, sample_y);
                assert!(px[3] > 220, "胶囊主体像素不透明: {px:?}");
                if dark {
                    assert!(px[0] < 90 && px[1] < 90, "深色主题底色应为深色: {px:?}");
                } else {
                    assert!(px[0] > 225 && px[1] > 225, "浅色主题底色应为浅灰白: {px:?}");
                }

                // 悬停展开工具条：所有工具条按钮命中框都在胶囊内。
                let mut hover_view = View {
                    style,
                    hovering_body: true,
                    ..View::default()
                };
                hover_view.expansion.reset(1.0);
                let mut p2 = Pill::default();
                p2.present(Phase::Recording, 0.0, 0.0);
                p2.step(0.2, 0.1, false);
                let hover_layout = compute_layout(&hover_view, &p2, Phase::Recording, "");
                for h in &hover_layout.hits {
                    if !matches!(h.control, Control::Toggle) {
                        assert!(
                            h.rect.inside_of(&hover_layout.capsule),
                            "{style:?} 工具条按钮超出胶囊"
                        );
                    }
                }
            }

            // Dot 含实时电平圆弧。
            let dot = render_offscreen(
                scale,
                dark,
                OverlayStyle::Dot,
                Phase::Recording,
                |view, _| {
                    view.mic_peak = 0.55;
                    view.sys_peak = 0.3;
                    view.audio_status_set = true;
                },
            )?;
            assert_not_solid(&dot, "Dot");
            let (cx, cy) = dot.layout.dot_pos;
            let ring_x = (cx * scale).round() as i32;
            let ring_y = ((cy - 29.0) * scale).round() as i32;
            let ring_px = pixel_rgba(&dot, ring_x, ring_y);
            assert!(
                ring_px[3] > 150,
                "{scale} 倍率下 Dot 电平环应可见: {ring_px:?}"
            );

            // 录音无声琥珀预警。
            let silent = render_offscreen(
                scale,
                dark,
                OverlayStyle::Standard,
                Phase::Recording,
                |view, _| {
                    view.silent = true;
                    view.mic_peak = 0.005;
                    view.audio_status_set = true;
                },
            )?;
            assert_not_solid(&silent, "silent 预警");
            assert_eq!(
                silent.layout.subtitle.as_ref().unwrap().1.tone,
                Tone::Silent
            );

            // 过载红峰值。
            let overload = render_offscreen(
                scale,
                dark,
                OverlayStyle::Standard,
                Phase::Recording,
                |view, _| {
                    view.mic_peak = 0.99;
                    view.sys_peak = 0.98;
                    view.audio_status_set = true;
                },
            )?;
            assert_not_solid(&overload, "过载红");
            let has_overload_red = overload
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[3] > 200 && p[0] > 195 && p[1] < 105 && p[2] < 95);
            assert!(has_overload_red, "{scale} 倍率下过载红未绘制出来");

            // Popover 展开（remaining_secs = 5），深/浅、can_preview 两态。
            for can_preview in [true, false] {
                let pop = render_offscreen(
                    scale,
                    dark,
                    OverlayStyle::Standard,
                    Phase::Success,
                    |view, _| {
                        view.popover = Some(PopoverSpec {
                            title: "录音已就绪 · 12.4 秒".into(),
                            default_label: "仅附加".into(),
                            remaining_secs: 5,
                            can_preview,
                        });
                    },
                )?;
                assert_not_solid(&pop, "Popover");
                let client = view::Rect::new(0.0, 0.0, pop.layout.win_w, pop.layout.win_h);
                assert_eq!(pop.layout.hits.len(), 8);
                for h in &pop.layout.hits {
                    assert!(h.rect.inside_of(&client), "Popover 按钮越出客户区: {h:?}");
                    assert!(
                        h.rect.inside_of(&pop.layout.panel),
                        "Popover 按钮越出面板: {h:?}"
                    );
                    let px_r = (h.rect.right() * scale).round() as i32;
                    let py_b = (h.rect.bottom() * scale).round() as i32;
                    assert!(
                        (h.rect.x * scale).round() >= 0.0
                            && (h.rect.y * scale).round() >= 0.0
                            && px_r <= pop.width
                            && py_b <= pop.height,
                        "物理像素命中框越出窗口位图: {h:?}"
                    );
                }
                assert_eq!(
                    pop.layout.control_at(
                        pop.layout.hit_rect(Control::PopPlay).unwrap().0.center_x(),
                        pop.layout.hit_rect(Control::PopPlay).unwrap().0.center_y(),
                    ),
                    if can_preview {
                        Some(Control::PopPlay)
                    } else {
                        None
                    }
                );
            }
        }
    }

    // 代表性预览图（8 张，宽度均落在 256~900px 区间）。
    let previews = [
        (
            "01_standard_dark_target",
            1.5,
            true,
            OverlayStyle::Standard,
            Phase::Recording,
            0,
        ),
        (
            "02_standard_light_toolbar",
            1.5,
            false,
            OverlayStyle::Standard,
            Phase::Recording,
            1,
        ),
        (
            "03_compact_dark",
            1.5,
            true,
            OverlayStyle::Compact,
            Phase::Recording,
            2,
        ),
        (
            "04_compact_light",
            1.5,
            false,
            OverlayStyle::Compact,
            Phase::Recording,
            3,
        ),
        (
            "05_dot_level_ring",
            2.0,
            true,
            OverlayStyle::Dot,
            Phase::Recording,
            4,
        ),
        (
            "06_silent_warning_150",
            1.5,
            true,
            OverlayStyle::Standard,
            Phase::Recording,
            5,
        ),
        (
            "07_overload_peak",
            1.5,
            true,
            OverlayStyle::Standard,
            Phase::Recording,
            6,
        ),
        (
            "08_popover_light",
            1.5,
            false,
            OverlayStyle::Standard,
            Phase::Success,
            7,
        ),
    ];
    for (name, scale, dark, style, phase, kind) in previews {
        let frame = render_offscreen(scale, dark, style, phase, |view, pill| match kind {
            0 => {
                view.target_name = "飞书".into();
                view.target_action = "文件剪贴板粘贴".into();
                view.marker_count = 2;
                view.mic_peak = 0.36;
                view.sys_peak = 0.22;
                view.audio_status_set = true;
                view.marker_flash_until = 2.95;
            }
            1 => {
                view.hovering_body = true;
                view.expansion.reset(1.0);
                view.mic_peak = 0.28;
                view.audio_status_set = true;
                view.hot = Some(Control::Marker);
            }
            2 => {
                view.target_name = "微信".into();
                view.target_action = "本次：仅保存".into();
                view.mic_peak = 0.2;
                view.audio_status_set = true;
                let _ = pill;
            }
            3 => {
                view.mic_peak = 0.25;
                view.sys_peak = 0.15;
                view.audio_status_set = true;
            }
            4 => {
                view.mic_peak = 0.62;
                view.audio_status_set = true;
            }
            5 => {
                view.silent = true;
                view.mic_peak = 0.008;
                view.audio_status_set = true;
            }
            6 => {
                view.mic_peak = 0.99;
                view.sys_peak = 0.9;
                view.marker_count = 5;
                view.audio_status_set = true;
            }
            _ => {
                view.dark = false;
                view.popover = Some(PopoverSpec {
                    title: "录音已就绪 · 12.4 秒".into(),
                    default_label: "仅附加".into(),
                    remaining_secs: 5,
                    can_preview: true,
                });
            }
        })?;
        assert!(
            frame.width >= 256 && frame.width <= 900,
            "{name} 宽度 {} 不在 256~900 内",
            frame.width
        );
        assert_not_solid(&frame, name);
        saved_paths.push(save_preview_png(&dir, name, &frame)?);
    }

    println!("Overlay 离屏预览目录: {}", dir.display());
    for p in &saved_paths {
        println!("预览文件: {}", p.display());
        assert!(p.exists());
    }
    Ok(())
}

#[test]
fn dpi_changes_update_scale_and_keep_popover_buttons_clickable() -> Result<()> {
    let mut overlay = Overlay::new(Arc::default(), || (), || ())?;
    overlay.set_real_input_poll(false);
    let hwnd = overlay.hwnd;
    overlay.set_popover(Some(PopoverSpec {
        title: "录音已就绪 · 12.4 秒".into(),
        default_label: "仅附加".into(),
        remaining_secs: 5,
        can_preview: true,
    }));

    let mut suggest = RECT {
        left: -14000,
        top: -14000,
        right: -14000 + 500,
        bottom: -14000 + 350,
    };
    // 100%、125%、150%、200%、250% 五档缩放全部覆盖。
    for dpi in [96u32, 120, 144, 192, 240] {
        let expected_scale = dpi as f32 / 96.0;
        suggest.right = suggest.left + (352.0 * expected_scale).round() as i32;
        suggest.bottom = suggest.top + (234.0 * expected_scale).round() as i32;
        unsafe {
            SendMessageW(
                hwnd,
                WM_DPICHANGED,
                Some(WPARAM(dpi as usize)),
                Some(LPARAM((&raw mut suggest) as isize)),
            );
        }
        let (origin, scale, canvas_size, layout) = {
            let w = overlay.window.borrow();
            (
                w.origin,
                w.canvas.scale,
                w.canvas.size(),
                w.compute_layout(),
            )
        };
        assert!(
            (scale - expected_scale).abs() < 1e-4,
            "DPI {dpi} 缩放未更新: {scale}"
        );
        assert_eq!(origin.x, suggest.left);
        assert_eq!(origin.y, suggest.top);
        assert_eq!(canvas_size.cx, (layout.win_w * scale).round() as i32);
        assert_eq!(canvas_size.cy, (layout.win_h * scale).round() as i32);

        // 所有按钮命中框都在窗口客户区内，且物理像素坐标与画布尺寸匹配。
        for h in &layout.hits {
            let px = (h.rect.center_x() * scale).round() as i32;
            let py = (h.rect.center_y() * scale).round() as i32;
            assert!(px >= 0 && py >= 0 && px < canvas_size.cx && py < canvas_size.cy);
            let screen_lparam =
                (((origin.y + py) as isize & 0xffff) << 16) | ((origin.x + px) as isize & 0xffff);
            let hit = unsafe {
                SendMessageW(
                    hwnd,
                    WM_NCHITTEST,
                    Some(WPARAM(0)),
                    Some(LPARAM(screen_lparam)),
                )
                .0
            };
            assert_eq!(
                hit, HTCLIENT as isize,
                "DPI {dpi} 下 {:?} 未命中客户区",
                h.control
            );
        }

        // 在 100% 与 250% 下逐一点击全部 8 个按钮，验证跨 DPI 命中与绘制位置一致。
        if dpi == 96 || dpi == 240 {
            for (control, expected) in [
                (Control::PopPlay, OverlayEvent::PopoverPlay),
                (Control::PopTrim, OverlayEvent::PopoverTrim),
                (Control::PopStudio, OverlayEvent::PopoverStudio),
                (Control::PopCopy, OverlayEvent::PopoverCopy),
                (Control::PopFavorite, OverlayEvent::PopoverFavorite),
                (Control::PopDiscard, OverlayEvent::PopoverDiscard),
                (Control::PopConfirm, OverlayEvent::PopoverConfirm),
                (Control::PopClose, OverlayEvent::PopoverDismiss),
            ] {
                let (rect, _) = layout.hit_rect(control).unwrap();
                let px = (rect.center_x() * scale).round() as i32;
                let py = (rect.center_y() * scale).round() as i32;
                send_mouse(hwnd, WM_LBUTTONDOWN, px, py);
                send_mouse(hwnd, WM_LBUTTONUP, px, py);
                assert_eq!(
                    overlay.take_events(),
                    vec![expected],
                    "DPI {dpi} 下 {control:?} 点击事件错误"
                );
            }
        }
    }

    Ok(())
}

#[test]
fn configure_pos_visibility_check_and_none_anchor_position() -> Result<()> {
    let mut overlay = Overlay::new(Arc::default(), || (), || ())?;
    overlay.set_real_input_poll(false);
    let hwnd = overlay.hwnd;
    let (monitors, primary) = monitor_work_areas();
    let max_right = monitors.iter().map(|m| m.2).max().unwrap_or(primary.2);
    // 找一个肯定在所有显示器之外的失效坐标。
    let bad = [max_right + 20_000, primary.1 + 50];
    let mut opts = OverlaySettings {
        pos: Some(bad),
        ..OverlaySettings::default()
    };
    overlay.configure(&opts, true, 0xff8067);
    {
        let w = overlay.window.borrow();
        let (pw, ph) = (w.canvas.size().cx, w.canvas.size().cy);
        let l = w.origin.x;
        let t = w.origin.y;
        assert!(
            monitors
                .iter()
                .any(|m| intersect_area((l, t, l + pw, t + ph), *m) > 0),
            "失效 opts.pos 必须回落到可见显示器内: origin=({l}, {t})"
        );
        assert_eq!(
            lock_handle(&overlay.position_handle).clone(),
            Some([l, t]),
            "回落后 position_handle 必须同步最新坐标"
        );
    }

    // opts.pos 为 None 且未手动拖动时，position 走原有底部居中锚定逻辑。
    opts.pos = None;
    overlay.configure(&opts, true, 0xff8067);
    {
        let mut w = overlay.window.borrow_mut();
        w.position(hwnd, HWND(std::ptr::null_mut()))?;
        let hmon =
            unsafe { MonitorFromWindow(HWND(std::ptr::null_mut()), MONITOR_DEFAULTTONEAREST) };
        let work = monitor_work(hmon).unwrap_or(primary);
        let pw = w.canvas.size().cx;
        let expected_x = work.0 + (work.2 - work.0 - pw) / 2;
        assert_eq!(w.origin.x, expected_x, "None 应保持工作区水平居中锚定");
        assert!(w.origin.y < work.3 && w.origin.y > work.3 - w.canvas.size().cy - 200);
        w.hide(hwnd);
    }
    Ok(())
}

#[test]
fn popover_outside_click_requires_release_and_ignores_panel_interior() -> Result<()> {
    let mut overlay = Overlay::new(Arc::default(), || (), || ())?;
    overlay.set_real_input_poll(false);
    overlay.set_popover(Some(PopoverSpec {
        title: "测试".into(),
        default_label: "仅附加".into(),
        remaining_secs: 5,
        can_preview: true,
    }));
    let mut w = overlay.window.borrow_mut();
    let layout = w.compute_layout();
    let inside = (layout.panel.center_x(), layout.panel.center_y());
    let outside = (layout.panel.x - 50.0, layout.panel.y - 50.0);

    // 打开时左键尚未松开（未 armed）：外部按住不触发关闭。
    w.lmb_was_down = false;
    w.lmb_armed = false;
    w.step_outside_click(&layout, true, Some(outside));
    assert!(w.view.events.is_empty(), "未 armed 时不应触发外部关闭");
    w.step_outside_click(&layout, true, Some(outside));
    assert!(w.view.events.is_empty());

    // 松开后重新按下：先在面板内部按下不触发外部关闭。
    w.step_outside_click(&layout, false, Some(outside));
    assert!(w.lmb_armed);
    w.step_outside_click(&layout, true, Some(inside));
    assert!(w.view.events.is_empty(), "面板内部点击不能触发外部关闭");

    // 松开后面板外新按下：只发一次 PopoverDismiss，按住不连发。
    w.step_outside_click(&layout, false, Some(outside));
    w.step_outside_click(&layout, true, Some(outside));
    assert_eq!(w.view.events, vec![OverlayEvent::PopoverDismiss]);
    w.step_outside_click(&layout, true, Some(outside));
    assert_eq!(w.view.events.len(), 1, "按住期间不能重复发外部关闭");

    // 再次松开后在外部点击触发第二次。
    w.step_outside_click(&layout, false, Some(outside));
    w.step_outside_click(&layout, true, Some(outside));
    assert_eq!(w.view.events.len(), 2);
    drop(w);
    assert_eq!(overlay.take_events().len(), 2);
    Ok(())
}
