mod draw;
mod pill;
#[cfg(test)]
mod tests;

use crate::frame::{FRAME, FrameClock};
use anyhow::{Context, Result, ensure};
use draw::Canvas;
use pill::{Button, HEIGHT, Pill, WIDTH};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Instant,
};
use windows::Win32::{
    Foundation::*,
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture},
        WindowsAndMessaging::*,
    },
};
use windows::core::{Error, w};

const DISMISS_TIMER: usize = 2;

#[derive(Default, Debug, Copy, Clone, Eq, PartialEq)]
pub enum Phase {
    #[default]
    Starting,
    Recording,
    Processing,
    Attached,
    Success,
    Cancel,
    Warning,
    Error,
}

pub struct Overlay {
    hwnd: HWND,
    window: Rc<RefCell<Window>>,
}

struct Window {
    frames: FrameClock,
    waiting: bool,
    pill: Pill,
    canvas: Canvas,
    started: Instant,
    origin: POINT,
    animate: bool,
    peak: Arc<AtomicU32>,
    clock: Option<Arc<crate::audio::CaptureClock>>,
    toggle: Option<Rc<dyn Fn()>>,
    cancel: Rc<dyn Fn()>,
    finish: Rc<dyn Fn()>,
    error: Option<anyhow::Error>,
}

impl Overlay {
    pub fn new(
        peak: Arc<AtomicU32>,
        on_cancel: impl Fn() + 'static,
        on_finish: impl Fn() + 'static,
    ) -> Result<Self> {
        let window = Rc::new(RefCell::new(Window {
            frames: FrameClock::default(),
            waiting: false,
            pill: Pill::default(),
            canvas: Canvas::new(1.0).context("录音条绘图初始化失败")?,
            started: Instant::now(),
            origin: POINT::default(),
            animate: true,
            peak,
            clock: None,
            toggle: None,
            cancel: Rc::new(on_cancel),
            finish: Rc::new(on_finish),
            error: None,
        }));
        unsafe {
            let class = WNDCLASSW {
                hInstance: GetModuleHandleW(None)?.into(),
                lpszClassName: w!("VoiceDrop.Overlay"),
                lpfnWndProc: Some(window_proc),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(Error::from_thread().into());
            }
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_NOACTIVATE
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW,
                class.lpszClassName,
                w!("VoiceDrop 录音提示"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(class.hInstance),
                None,
            )?;
            // 用户数据只在本线程窗口存活期间有效，销毁前先解除关联。
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::as_ptr(&window) as isize);
            Ok(Self { hwnd, window })
        }
    }

    pub fn present(&mut self, phase: Phase, message: &str, anchor: isize) -> Result<()> {
        let mut window = self.window.borrow_mut();
        if let Err(e) = window.present(self.hwnd, phase, message, HWND(anchor as _)) {
            window.hide(self.hwnd);
            return Err(e.context("录音条显示失败"));
        }
        Ok(())
    }

    pub fn set_clock(&self, clock: Arc<crate::audio::CaptureClock>, toggle: impl Fn() + 'static) {
        let mut window = self.window.borrow_mut();
        window.clock = Some(clock);
        window.toggle = Some(Rc::new(toggle));
        window.pill.can_pause = true;
    }

    pub fn take_error(&mut self) -> Option<anyhow::Error> {
        self.window.borrow_mut().error.take()
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.window.borrow().frames.stop();
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl Window {
    fn position(&mut self, anchor: HWND) -> Result<()> {
        unsafe {
            let monitor = MonitorFromWindow(anchor, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            GetMonitorInfoW(monitor, &mut info).ok()?;
            let (mut dx, mut dy) = (0, 0);
            GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy)?;
            let scale = dx as f32 / 96.0;
            if self.canvas.scale != scale {
                self.canvas = Canvas::new(scale)?;
            }
            let work = info.rcWork;
            let size = self.canvas.size();
            self.origin = POINT {
                x: work.left + (work.right - work.left - size.cx) / 2,
                y: work.bottom - size.cy - (14.0 * scale).round() as i32,
            };
            let mut animate = 0i32;
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some((&raw mut animate).cast()),
                Default::default(),
            )?;
            self.animate = animate != 0;
        }
        Ok(())
    }

    fn present(&mut self, hwnd: HWND, phase: Phase, message: &str, anchor: HWND) -> Result<()> {
        if !self.pill.visible {
            if phase == Phase::Attached {
                return Ok(());
            }
            self.position(anchor)?;
        }
        self.set_phase(hwnd, phase, message)?;
        self.tick(hwnd)?;
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        self.frames.start(hwnd.0).context("无法启动录音条刷新。")?;
        Ok(())
    }

    fn set_phase(&mut self, hwnd: HWND, phase: Phase, message: &str) -> Result<()> {
        self.cancel_wait(hwnd);
        let mut width = 0.0;
        match phase {
            Phase::Recording => self.canvas.clock(0)?,
            Phase::Attached => (),
            Phase::Processing if self.pill.visible && self.pill.meter => (),
            _ => width = self.canvas.label(message, false)?,
        }
        self.pill
            .present(phase, width, self.started.elapsed().as_secs_f64());
        unsafe {
            if GetCapture() == hwnd {
                ReleaseCapture()?;
            }
            let mut style = WINDOW_EX_STYLE(GetWindowLongW(hwnd, GWL_EXSTYLE) as u32);
            if phase == Phase::Recording {
                style &= !WS_EX_TRANSPARENT;
            } else {
                style |= WS_EX_TRANSPARENT;
            }
            ensure!(
                SetWindowLongW(hwnd, GWL_EXSTYLE, style.0 as i32) != 0,
                "无法切换录音条的鼠标交互。"
            );
        }
        Ok(())
    }

    fn local(&self, x: i32, y: i32) -> (f32, f32) {
        (
            x as f32 / self.canvas.scale - WIDTH / 2.0,
            y as f32 / self.canvas.scale - HEIGHT / 2.0,
        )
    }

    fn screen(&self, point: POINT) -> (f32, f32) {
        self.local(point.x - self.origin.x, point.y - self.origin.y)
    }

    fn tick(&mut self, hwnd: HWND) -> Result<()> {
        let second = self.pill.second;
        self.pill.paused = self.pill.measuring() && self.clock.as_ref().is_some_and(|c| c.paused());
        let peak = if self.pill.measuring() {
            // 透明区不会产生 WM_MOUSEMOVE，主动读取位置才能从侧面接近按钮。
            let mut cursor = POINT::default();
            let (x, y) = if unsafe { GetCursorPos(&mut cursor) }.is_ok() {
                self.screen(cursor)
            } else {
                // 屏幕锁定时取不到指针，按远离按钮处理。
                (f32::INFINITY, f32::INFINITY)
            };
            self.pill.pointer(x, y);
            f32::from_bits(self.peak.swap(0, Ordering::Relaxed))
        } else {
            0.0
        };
        self.pill
            .step(self.started.elapsed().as_secs_f64(), peak, self.animate);
        if self.pill.measuring()
            && let Some(clock) = &self.clock
        {
            self.pill.second = clock.elapsed().as_secs();
        }
        if !self.pill.visible {
            self.hide(hwnd);
            return Ok(());
        }
        if self.pill.second != second {
            self.canvas.clock(self.pill.second)?;
        }
        self.canvas.render(&self.pill)?;
        self.canvas.display(hwnd, self.origin, self.pill.alpha)?;
        if let Some(delay) = self.pill.idle_delay_ms() {
            // 提示内容稳定后只唤醒一次，真正的收起动画仍跟随屏幕合成。
            ensure!(
                unsafe { SetTimer(Some(hwnd), DISMISS_TIMER, delay, None) } != 0,
                "无法安排录音提示收起。"
            );
            self.waiting = true;
            self.frames.stop();
        } else if !self.pill.in_motion() {
            self.frames.stop();
        }
        Ok(())
    }

    fn cancel_wait(&mut self, hwnd: HWND) {
        if std::mem::take(&mut self.waiting) {
            unsafe {
                let _ = KillTimer(Some(hwnd), DISMISS_TIMER);
            }
        }
    }

    fn hide(&mut self, hwnd: HWND) {
        self.cancel_wait(hwnd);
        self.pill.visible = false;
        self.frames.stop();
        unsafe {
            if GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

fn coordinates(lparam: LPARAM) -> POINT {
    POINT {
        x: lparam.0 as i16 as i32,
        y: (lparam.0 >> 16) as i16 as i32,
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if msg == WM_MOUSEACTIVATE {
            return LRESULT(MA_NOACTIVATE as isize);
        }
        let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<Window>;
        // UpdateLayeredWindow 和鼠标捕获都可能使窗口过程重入。
        if let Some(cell) = state.as_ref()
            && let Ok(mut window) = cell.try_borrow_mut()
        {
            match msg {
                WM_TIMER if wparam.0 == DISMISS_TIMER && window.waiting => {
                    window.cancel_wait(hwnd);
                    if let Err(e) = window.frames.start(hwnd.0) {
                        window.hide(hwnd);
                        window.error = Some(anyhow::Error::from(e).context("无法恢复录音条刷新。"));
                    }
                    return LRESULT(0);
                }
                FRAME if window.frames.take() => {
                    if let Err(e) = window.tick(hwnd) {
                        window.hide(hwnd);
                        window.error = Some(e.context("录音条绘制失败"));
                    }
                    return LRESULT(0);
                }
                WM_NCHITTEST => {
                    let (x, y) = window.screen(coordinates(lparam));
                    window.pill.pointer(x, y);
                    return LRESULT(if window.pill.contains(x, y) {
                        HTCLIENT as isize
                    } else {
                        HTTRANSPARENT as isize
                    });
                }
                WM_SETCURSOR if window.pill.hot.is_some() => {
                    if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
                        SetCursor(Some(cursor));
                        return LRESULT(1);
                    }
                }
                WM_LBUTTONDOWN => {
                    let p = coordinates(lparam);
                    let (x, y) = window.local(p.x, p.y);
                    window.pill.pressed = window.pill.button_at(x, y);
                    if window.pill.pressed.is_some() {
                        SetCapture(hwnd);
                    }
                    return LRESULT(0);
                }
                WM_LBUTTONUP => {
                    let p = coordinates(lparam);
                    let (x, y) = window.local(p.x, p.y);
                    let clicked = window.pill.release(x, y);
                    if GetCapture() == hwnd {
                        let _ = ReleaseCapture();
                    }
                    if let Some(button) = clicked {
                        let callback = match button {
                            Button::Cancel => Rc::clone(&window.cancel),
                            Button::Finish => Rc::clone(&window.finish),
                            Button::Toggle => {
                                let Some(callback) = &window.toggle else {
                                    return LRESULT(0);
                                };
                                Rc::clone(callback)
                            }
                        };
                        drop(window);
                        callback();
                    }
                    return LRESULT(0);
                }
                WM_CAPTURECHANGED => window.pill.pressed = None,
                WM_CLOSE => return LRESULT(0),
                _ => (),
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}
