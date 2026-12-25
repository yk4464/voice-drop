mod draw;
mod pill;
#[cfg(test)]
mod tests;
mod view;

use crate::config::{OverlaySettings, OverlayStyle};
use crate::frame::{FRAME, FrameClock};
use anyhow::{Context, Result};
use draw::Canvas;
#[cfg(test)]
use pill::Button;
use pill::{HEIGHT, Pill, WIDTH};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::Instant,
};
use view::{Control, Layout, LayoutKind, View, compute_layout};
use windows::Win32::{
    Foundation::*,
    Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
        MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI},
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, GetCapture, ReleaseCapture, SetCapture, VK_LBUTTON,
        },
        WindowsAndMessaging::*,
    },
};
use windows::core::{BOOL, Error, w};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayEvent {
    Marker,          // 点击旗标按钮：打标记
    Restart,         // 点击重录按钮：一键重录
    Reroute,         // 点击改道按钮：本次临时改道
    PopoverPlay,     // 试听
    PopoverTrim,     // 去静音
    PopoverStudio,   // 进入剪辑台
    PopoverDeliver,  // 按默认模式投递
    PopoverCopy,     // 复制到剪贴板
    PopoverFavorite, // 收藏
    PopoverDiscard,  // 丢弃
    PopoverConfirm,  // 立即执行默认动作
    PopoverDismiss,  // 关闭浮层并立即执行默认动作（点 X 或点空白外关闭时发这个，主代理统一处理）
}

#[derive(Clone, Debug)]
pub struct PopoverSpec {
    pub title: String,         // 例如 "录音已就绪 · 12.4 秒"
    pub default_label: String, // 例如 "仅附加"
    pub remaining_secs: u32,   // 倒计时剩余秒数
    pub can_preview: bool,     // 是否可试听
}

fn intersect_area(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> i64 {
    let w = i64::from(a.2.min(b.2)) - i64::from(a.0.max(b.0));
    let h = i64::from(a.3.min(b.3)) - i64::from(a.1.max(b.1));
    if w > 0 && h > 0 { w * h } else { 0 }
}

/// monitors: 所有显示器工作区 (left, top, right, bottom)，primary: 主显示器工作区。
/// 若 rect 与任一显示器工作区相交面积 > 0 则原样返回左上角，否则返回主屏底部居中可见位置。
pub fn ensure_visible_pos(
    rect: (i32, i32, i32, i32),
    monitors: &[(i32, i32, i32, i32)],
    primary: (i32, i32, i32, i32),
) -> [i32; 2] {
    if monitors.iter().any(|&m| intersect_area(rect, m) > 0) {
        return [rect.0, rect.1];
    }
    let w = (rect.2 - rect.0).max(1);
    let h = (rect.3 - rect.1).max(1);
    let pw = (primary.2 - primary.0).max(w);
    let x = (primary.0 + (pw - w) / 2).clamp(primary.0, (primary.2 - w).max(primary.0));
    // 主屏底部居中并留出贴底安全边距，不越过任务栏工作区。
    let y = (primary.3 - h - 24).clamp(primary.1, (primary.3 - h).max(primary.1));
    [x, y]
}

/// 拖动结束时靠近工作区边缘 threshold 像素内吸附到该边缘（含左右上下与贴边 margin），不超出工作区。
pub fn snap_position(
    pos: [i32; 2],
    size: (i32, i32),
    work: (i32, i32, i32, i32),
    margin: i32,
    threshold: i32,
    enabled: bool,
) -> [i32; 2] {
    if !enabled {
        return pos;
    }
    let (w, h) = (size.0.max(0), size.1.max(0));
    let margin = margin.max(0);
    let threshold = threshold.max(0);
    let (mut x, mut y) = (pos[0], pos[1]);
    if x - work.0 <= threshold {
        x = work.0 + margin;
    } else if work.2 - (x + w) <= threshold {
        x = work.2 - w - margin;
    }
    if y - work.1 <= threshold {
        y = work.1 + margin;
    } else if work.3 - (y + h) <= threshold {
        y = work.3 - h - margin;
    }
    let min_x = work.0;
    let max_x = (work.2 - w).max(min_x);
    let min_y = work.1;
    let max_y = (work.3 - h).max(min_y);
    [x.clamp(min_x, max_x), y.clamp(min_y, max_y)]
}

pub struct Overlay {
    hwnd: HWND,
    window: Rc<RefCell<Window>>,
    position_handle: Arc<Mutex<Option<[i32; 2]>>>,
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

    view: View,
    message: String,
    position_handle: Arc<Mutex<Option<[i32; 2]>>>,
    custom_pos: Option<[i32; 2]>,
    manual_pos: Option<[i32; 2]>,
    user_dragged: bool,
    last_opt_pos: Option<[i32; 2]>,
    gesture: Gesture,
    lmb_was_down: bool,
    lmb_armed: bool,
    real_input_poll: bool,
    last_tick: f64,
    anchor_local: (f32, f32),
    anchor_synced: bool,
}

#[derive(Clone, Copy)]
enum Gesture {
    Idle,
    Press {
        control: Option<Control>,
        down_client: POINT,
        start_origin: POINT,
        dragging: bool,
    },
}

impl Overlay {
    pub fn new(
        peak: Arc<AtomicU32>,
        on_cancel: impl Fn() + 'static,
        on_finish: impl Fn() + 'static,
    ) -> Result<Overlay> {
        let position_handle: Arc<Mutex<Option<[i32; 2]>>> = Arc::new(Mutex::new(None));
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
            view: View::default(),
            message: String::new(),
            position_handle: Arc::clone(&position_handle),
            custom_pos: None,
            manual_pos: None,
            user_dragged: false,
            last_opt_pos: None,
            gesture: Gesture::Idle,
            lmb_was_down: false,
            lmb_armed: false,
            real_input_poll: true,
            last_tick: 0.0,
            anchor_local: (WIDTH / 2.0, 50.0),
            anchor_synced: false,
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
            Ok(Self {
                hwnd,
                window,
                position_handle,
            })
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

    pub fn take_events(&mut self) -> Vec<OverlayEvent> {
        std::mem::take(&mut self.window.borrow_mut().view.events)
    }

    /// 内部测试开关：关闭时 tick 不读取物理鼠标位置与物理左键状态，完全由窗口消息驱动。
    #[doc(hidden)]
    pub fn set_real_input_poll(&self, enabled: bool) {
        self.window.borrow_mut().real_input_poll = enabled;
    }

    pub fn configure(&mut self, opts: &OverlaySettings, dark: bool, accent_rgb: u32) {
        self.window
            .borrow_mut()
            .configure(self.hwnd, opts, dark, accent_rgb);
    }

    pub fn position_handle(&self) -> Arc<Mutex<Option<[i32; 2]>>> {
        Arc::clone(&self.position_handle)
    }

    pub fn set_target(&mut self, name: &str, action: &str) {
        self.window.borrow_mut().set_target(self.hwnd, name, action);
    }

    pub fn set_audio_status(
        &mut self,
        mic_peak: f32,
        sys_peak: f32,
        silent: bool,
        mic_online: bool,
    ) {
        let mut window = self.window.borrow_mut();
        window.view.mic_peak = if mic_peak.is_finite() {
            mic_peak.max(0.0)
        } else {
            0.0
        };
        window.view.sys_peak = if sys_peak.is_finite() {
            sys_peak.max(0.0)
        } else {
            0.0
        };
        window.view.silent = silent;
        window.view.mic_online = mic_online;
        window.view.audio_status_set = true;
        if unsafe { IsWindowVisible(self.hwnd) }.as_bool() || window.view.popover.is_some() {
            let _ = window.frames.start(self.hwnd.0);
        }
    }

    pub fn set_marker_count(&mut self, count: usize) {
        let mut window = self.window.borrow_mut();
        window.view.marker_count = count;
        window.view.marker_flash_until = window.started.elapsed().as_secs_f64() + 0.6;
        if unsafe { IsWindowVisible(self.hwnd) }.as_bool() || window.view.popover.is_some() {
            let _ = window.frames.start(self.hwnd.0);
            window.redraw_catching(self.hwnd);
        }
    }

    pub fn set_popover(&mut self, spec: Option<PopoverSpec>) {
        self.window.borrow_mut().set_popover(self.hwnd, spec);
    }

    pub fn is_popover_open(&self) -> bool {
        self.window.borrow().view.popover.is_some()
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

fn pixel_size(layout: &Layout, scale: f32) -> (i32, i32) {
    (
        (layout.win_w * scale).round().max(1.0) as i32,
        (layout.win_h * scale).round().max(1.0) as i32,
    )
}

fn lock_handle(
    handle: &Arc<Mutex<Option<[i32; 2]>>>,
) -> std::sync::MutexGuard<'_, Option<[i32; 2]>> {
    handle.lock().unwrap_or_else(|e| e.into_inner())
}

fn work_tuple(r: RECT) -> (i32, i32, i32, i32) {
    (r.left, r.top, r.right, r.bottom)
}

fn monitor_work(monitor: HMONITOR) -> Option<(i32, i32, i32, i32)> {
    unsafe {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            Some(work_tuple(info.rcWork))
        } else {
            None
        }
    }
}

unsafe extern "system" fn enum_monitor_proc(
    monitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    unsafe {
        if let Some(work) = monitor_work(monitor) {
            let list = &mut *(lparam.0 as *mut Vec<(i32, i32, i32, i32)>);
            list.push(work);
        }
    }
    BOOL(1)
}

type WorkAreas = (Vec<(i32, i32, i32, i32)>, (i32, i32, i32, i32));

fn monitor_work_areas() -> WorkAreas {
    unsafe {
        let mut monitors: Vec<(i32, i32, i32, i32)> = Vec::new();
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor_proc),
            LPARAM((&raw mut monitors) as isize),
        );
        let primary_hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let primary = monitor_work(primary_hmon)
            .or_else(|| monitors.first().copied())
            .unwrap_or((0, 0, 1920, 1080));
        if monitors.is_empty() {
            monitors.push(primary);
        }
        (monitors, primary)
    }
}

fn dpi_scale_for_monitor(monitor: HMONITOR, hwnd: HWND) -> f32 {
    unsafe {
        // 绘制与命中统一使用窗口 DPI 缩放因子（GetDpiForWindow），不可用时回退显示器 DPI 或 96。
        let win_dpi = GetDpiForWindow(hwnd);
        if win_dpi > 0 {
            return win_dpi as f32 / 96.0;
        }
        let mut dx = 96u32;
        let mut dy = 96u32;
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
            return dx as f32 / 96.0;
        }
        1.0
    }
}

impl Window {
    fn compute_layout(&self) -> Layout {
        compute_layout(&self.view, &self.pill, self.pill.phase, &self.message)
    }

    /// 对应内部胶囊的 outline 尺寸（逻辑像素），Dot 为正方形小尺寸。
    #[cfg(test)]
    fn outline(&self) -> (f32, f32) {
        let cap = self.compute_layout().capsule;
        (cap.w, cap.h)
    }

    fn write_position_handle(&self, pos: Option<[i32; 2]>) {
        *lock_handle(&self.position_handle) = pos;
    }

    fn interactive(&self) -> bool {
        if self.view.popover.is_some() {
            return true;
        }
        if !self.pill.visible {
            return false;
        }
        self.pill.measuring() || self.view.style == OverlayStyle::Dot
    }

    fn update_interactivity(&self, hwnd: HWND) {
        unsafe {
            let cur = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            let mut next = cur;
            if self.interactive() {
                next &= !(WS_EX_TRANSPARENT.0);
            } else {
                next |= WS_EX_TRANSPARENT.0;
            }
            if next != cur {
                SetWindowLongW(hwnd, GWL_EXSTYLE, next as i32);
            }
        }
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

    fn window_logical(&self, screen: POINT) -> (f32, f32) {
        (
            (screen.x - self.origin.x) as f32 / self.canvas.scale,
            (screen.y - self.origin.y) as f32 / self.canvas.scale,
        )
    }

    fn set_canvas_scale(&mut self, scale: f32) -> Result<()> {
        if (self.canvas.scale - scale).abs() > 0.0001 {
            let opacity = self.view.opacity;
            self.canvas = Canvas::new(scale)?;
            self.canvas.opacity = opacity;
        }
        self.canvas.opacity = self.view.opacity;
        Ok(())
    }

    fn position(&mut self, hwnd: HWND, anchor: HWND) -> Result<()> {
        unsafe {
            let hint = self.manual_pos.or(self.custom_pos);
            let monitor = match hint {
                Some(p) => MonitorFromPoint(POINT { x: p[0], y: p[1] }, MONITOR_DEFAULTTONEAREST),
                None => MonitorFromWindow(anchor, MONITOR_DEFAULTTONEAREST),
            };
            let scale = dpi_scale_for_monitor(monitor, hwnd);
            self.set_canvas_scale(scale)?;
            let layout = self.compute_layout();
            let (pw, ph) = pixel_size(&layout, scale);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            GetMonitorInfoW(monitor, &mut info).ok()?;
            let work = info.rcWork;
            let [x, y] = if let Some(p) = hint {
                p
            } else {
                // 原有锚定位置逻辑：工作区底部居中，胶囊底边留在任务栏上方安全间距处。
                let left = work.left + (work.right - work.left - pw) / 2;
                let capsule_bottom_local = layout.capsule.y + layout.meter_h;
                let top = work.bottom
                    - (capsule_bottom_local * scale).round() as i32
                    - (24.0 * scale).round() as i32;
                [left, top]
            };
            let (monitors, primary) = monitor_work_areas();
            let placed = ensure_visible_pos((x, y, x + pw, y + ph), &monitors, primary);
            self.origin = POINT {
                x: placed[0],
                y: placed[1],
            };
            self.anchor_local = layout.anchor;
            self.anchor_synced = true;
            if placed != [x, y] {
                self.manual_pos = Some(placed);
                self.write_position_handle(Some(placed));
            }
            let mut animate = 0i32;
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some((&raw mut animate).cast()),
                Default::default(),
            )?;
            self.animate = animate != 0;
            let _ = SetWindowPos(
                hwnd,
                None,
                placed[0],
                placed[1],
                pw,
                ph,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        Ok(())
    }

    fn configure(&mut self, hwnd: HWND, opts: &OverlaySettings, dark: bool, accent_rgb: u32) {
        self.view.apply_options(opts, dark, accent_rgb);
        self.canvas.opacity = self.view.opacity;

        let new_pos_param = self.last_opt_pos != opts.pos;
        self.last_opt_pos = opts.pos;
        if let Some(p) = opts.pos {
            if !self.user_dragged || new_pos_param {
                let layout = self.compute_layout();
                let (pw, ph) = pixel_size(&layout, self.canvas.scale);
                let (monitors, primary) = monitor_work_areas();
                let placed =
                    ensure_visible_pos((p[0], p[1], p[0] + pw, p[1] + ph), &monitors, primary);
                self.custom_pos = Some(placed);
                self.manual_pos = None;
                self.user_dragged = false;
                self.origin = POINT {
                    x: placed[0],
                    y: placed[1],
                };
                self.anchor_local = layout.anchor;
                self.anchor_synced = true;
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        placed[0],
                        placed[1],
                        pw,
                        ph,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                self.write_position_handle(Some(placed));
            }
        } else if !self.user_dragged {
            self.custom_pos = None;
        }
        self.update_interactivity(hwnd);
        self.redraw_if_visible(hwnd);
    }

    fn set_target(&mut self, hwnd: HWND, name: &str, action: &str) {
        self.view.target_name = name.trim().to_owned();
        self.view.target_action = action.trim().to_owned();
        self.redraw_if_visible(hwnd);
    }

    fn set_popover(&mut self, hwnd: HWND, spec: Option<PopoverSpec>) {
        match spec {
            Some(spec) => {
                let old_layout = self.compute_layout();
                let was_visible = unsafe { IsWindowVisible(hwnd) }.as_bool() || self.pill.visible;
                let scale = self.canvas.scale;
                let was_open = self.view.popover.is_some();
                self.view.popover = Some(spec);
                self.view.hot = None;
                self.view.pressed = None;
                self.gesture = Gesture::Idle;

                let down = unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16) & 0x8000 != 0 };
                self.lmb_was_down = down;
                if !was_open {
                    self.lmb_armed = !down;
                }

                let layout = self.compute_layout();
                let (pw, ph) = pixel_size(&layout, scale);
                let (nx, ny) = if was_visible {
                    // 以当前录音胶囊锚点为基准，让 Popover 面板底边贴着胶囊中轴上方展开。
                    let ax = self.origin.x as f32 + old_layout.anchor.0 * scale;
                    let ay = self.origin.y as f32 + old_layout.anchor.1 * scale;
                    (
                        (ax - layout.win_w * scale / 2.0).round() as i32,
                        (ay - layout.anchor.1 * scale).round() as i32,
                    )
                } else {
                    let (_, primary) = monitor_work_areas();
                    let ax = (primary.0 + primary.2) / 2;
                    let bottom = primary.3 - (24.0 * scale).round() as i32;
                    (
                        (ax as f32 - layout.win_w * scale / 2.0).round() as i32,
                        bottom - (layout.anchor.1 * scale).round() as i32,
                    )
                };
                // Popover 需要完整落在所在显示器工作区内，按钮一个都不能被挤出屏幕。
                let monitor = unsafe {
                    MonitorFromPoint(
                        POINT {
                            x: nx + pw / 2,
                            y: ny + ph / 2,
                        },
                        MONITOR_DEFAULTTONEAREST,
                    )
                };
                let work = monitor_work(monitor).unwrap_or((0, 0, 1920, 1040));
                let margin = (10.0 * scale).round() as i32;
                let fx = nx.clamp(work.0 + margin, (work.2 - pw - margin).max(work.0 + margin));
                let fy = ny.clamp(work.1 + margin, (work.3 - ph - margin).max(work.1 + margin));

                self.origin = POINT { x: fx, y: fy };
                self.anchor_local = layout.anchor;
                self.anchor_synced = true;
                self.update_interactivity(hwnd);
                unsafe {
                    let _ = SetWindowPos(hwnd, None, fx, fy, pw, ph, SWP_NOZORDER | SWP_NOACTIVATE);
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
                self.redraw_catching(hwnd);
                if let Err(e) = self.frames.start(hwnd.0) {
                    self.error = Some(anyhow::Error::from(e).context("无法启动浮层刷新。"));
                }
            }
            None => {
                self.view.popover = None;
                self.view.hot = None;
                self.view.pressed = None;
                self.view.hovering_body = false;
                self.view.expansion.reset(0.0);
                self.gesture = Gesture::Idle;
                unsafe {
                    if GetCapture() == hwnd {
                        let _ = ReleaseCapture();
                    }
                }
                self.update_interactivity(hwnd);
                if self.pill.visible
                    && (self.pill.phase == Phase::Recording || self.pill.phase == Phase::Processing)
                {
                    self.redraw_catching(hwnd);
                    if self.pill.in_motion() {
                        let _ = self.frames.start(hwnd.0);
                    }
                } else {
                    self.hide(hwnd);
                }
            }
        }
    }

    fn present(&mut self, hwnd: HWND, phase: Phase, message: &str, anchor: HWND) -> Result<()> {
        if !self.pill.visible {
            if phase == Phase::Attached && self.view.popover.is_none() {
                return Ok(());
            }
            self.position(hwnd, anchor)?;
        } else {
            self.ensure_on_screen(hwnd);
        }
        self.set_phase(hwnd, phase, message)?;
        self.tick(hwnd)?;
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        self.frames.start(hwnd.0).context("无法启动录音条刷新。")?;
        Ok(())
    }

    fn ensure_on_screen(&mut self, hwnd: HWND) -> bool {
        let layout = self.compute_layout();
        let (pw, ph) = pixel_size(&layout, self.canvas.scale);
        let l = self.origin.x;
        let t = self.origin.y;
        let (monitors, primary) = monitor_work_areas();
        let target = ensure_visible_pos((l, t, l + pw, t + ph), &monitors, primary);
        let mut changed = false;
        if target != [l, t] {
            self.origin = POINT {
                x: target[0],
                y: target[1],
            };
            if let Some(ref mut p) = self.custom_pos {
                *p = target;
            }
            self.manual_pos = Some(target);
            self.write_position_handle(Some(target));
            self.anchor_local = layout.anchor;
            self.anchor_synced = true;
            changed = true;
        }
        unsafe {
            let dpi = GetDpiForWindow(hwnd);
            if dpi > 0 {
                let scale = dpi as f32 / 96.0;
                if (self.canvas.scale - scale).abs() > 0.0001 {
                    let _ = self.set_canvas_scale(scale);
                    changed = true;
                }
            }
            if changed {
                let layout = self.compute_layout();
                let (pw, ph) = pixel_size(&layout, self.canvas.scale);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    self.origin.x,
                    self.origin.y,
                    pw,
                    ph,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        changed
    }

    fn on_dpi_changed(&mut self, hwnd: HWND, dpi: u32, lparam: LPARAM) {
        let scale = if dpi > 0 {
            dpi as f32 / 96.0
        } else {
            let d = unsafe { GetDpiForWindow(hwnd) };
            if d > 0 { d as f32 / 96.0 } else { 1.0 }
        };
        if let Err(e) = self.set_canvas_scale(scale) {
            self.error = Some(e.context("DPI 切换后重建绘图环境失败"));
            return;
        }
        let layout = self.compute_layout();
        let (pw, ph) = pixel_size(&layout, scale);
        let (nx, ny) = if lparam.0 != 0 {
            let suggested = unsafe { *(lparam.0 as *const RECT) };
            (suggested.left, suggested.top)
        } else {
            (self.origin.x, self.origin.y)
        };
        self.origin = POINT { x: nx, y: ny };
        self.anchor_local = layout.anchor;
        self.anchor_synced = true;
        if let Some(ref mut p) = self.custom_pos {
            *p = [nx, ny];
        }
        if let Some(ref mut p) = self.manual_pos {
            *p = [nx, ny];
        }
        unsafe {
            let _ = SetWindowPos(hwnd, None, nx, ny, pw, ph, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        if self.user_dragged {
            self.write_position_handle(Some([nx, ny]));
        }
        self.redraw_if_visible(hwnd);
    }

    fn set_phase(&mut self, hwnd: HWND, phase: Phase, message: &str) -> Result<()> {
        let was_visible = self.pill.visible;
        let phase_changed = self.pill.phase != phase;
        self.cancel_wait(hwnd);
        self.message = message.to_owned();
        let mut width = 0.0;
        match phase {
            Phase::Recording => self.canvas.clock(0)?,
            Phase::Attached => (),
            Phase::Processing if self.pill.visible && self.pill.meter => (),
            _ => width = self.canvas.label(message, false)?,
        }
        self.pill
            .present(phase, width, self.started.elapsed().as_secs_f64());
        if phase_changed || !was_visible {
            self.view.dot_expanded = false;
            self.view.hot = None;
            self.view.pressed = None;
            self.view.hovering_body = false;
            self.view.hover_dot = false;
            self.view.expansion.reset(0.0);
        }
        unsafe {
            if GetCapture() == hwnd {
                ReleaseCapture()?;
            }
        }
        self.gesture = Gesture::Idle;
        self.update_interactivity(hwnd);
        self.anchor_local = self.compute_layout().anchor;
        self.anchor_synced = true;
        Ok(())
    }

    fn update_hover_at(&mut self, lx: f32, ly: f32, layout: &Layout) {
        self.view.hot = layout.control_at(lx, ly);
        self.view.hover_dot = layout.kind == LayoutKind::Dot && layout.body_contains(lx, ly);
        self.view.hovering_body = matches!(layout.kind, LayoutKind::Pill(_))
            && self.pill.measuring()
            && self.view.popover.is_none()
            && hover_zone(layout).contains(lx, ly);
    }

    fn apply_anchor_preserve(&mut self, layout: &Layout) {
        if !self.anchor_synced {
            let scale = self.canvas.scale;
            let old_ax = self.origin.x as f32 + self.anchor_local.0 * scale;
            let old_ay = self.origin.y as f32 + self.anchor_local.1 * scale;
            self.origin = POINT {
                x: (old_ax - layout.anchor.0 * scale).round() as i32,
                y: (old_ay - layout.anchor.1 * scale).round() as i32,
            };
        }
        self.anchor_local = layout.anchor;
        self.anchor_synced = false;
    }

    fn tick(&mut self, hwnd: HWND) -> Result<()> {
        let now = self.started.elapsed().as_secs_f64();
        let dt = (now - self.last_tick).clamp(0.0, 0.12) as f32;
        self.last_tick = now;
        let second = self.pill.second;
        self.pill.paused = self.pill.measuring() && self.clock.as_ref().is_some_and(|c| c.paused());
        let peak = if self.pill.measuring() {
            // 透明区不会产生 WM_MOUSEMOVE，未捕获鼠标时主动读取位置从侧面接近按钮；
            // 按下或拖动期间 hover 完全交给 WM_MOUSEMOVE，避免被真实光标位置打断。
            if self.real_input_poll
                && matches!(self.gesture, Gesture::Idle)
                && unsafe { GetCapture() } != hwnd
            {
                let mut cursor = POINT::default();
                if unsafe { GetCursorPos(&mut cursor) }.is_ok() {
                    let (x, y) = self.screen(cursor);
                    self.pill.pointer(x, y);
                    if self.interactive() {
                        let (lx, ly) = self.window_logical(cursor);
                        let layout = self.compute_layout();
                        self.update_hover_at(lx, ly, &layout);
                    }
                } else {
                    self.pill.pointer(f32::INFINITY, f32::INFINITY);
                }
            }
            let raw = f32::from_bits(self.peak.swap(0, Ordering::Relaxed));
            if raw.is_finite() && raw >= 0.0 {
                raw
            } else {
                0.0
            }
        } else {
            0.0
        };
        self.pill.step(now, peak, self.animate);
        if !self.view.audio_status_set {
            self.view.mic_peak = peak.max(self.view.mic_peak * 0.88);
        }
        let want_expand = self.pill.measuring()
            && self.view.popover.is_none()
            && (self.view.hovering_body || self.view.dot_expanded);
        if self.animate {
            self.view
                .expansion
                .step(if want_expand { 1.0 } else { 0.0 }, dt, 34.0, 0.88);
        } else {
            self.view
                .expansion
                .reset(if want_expand { 1.0 } else { 0.0 });
        }
        if self.pill.measuring()
            && let Some(clock) = &self.clock
        {
            self.pill.second = clock.elapsed().as_secs();
        }

        if self.view.popover.is_some() {
            if !self.pill.in_motion() {
                self.pill.pointer(0.0, 0.0);
            }
            self.update_interactivity(hwnd);
            unsafe {
                if !IsWindowVisible(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
            }
            let layout = self.compute_layout();
            self.apply_anchor_preserve(&layout);
            self.canvas.opacity = self.view.opacity;
            self.canvas
                .render_view(&self.view, &self.pill, &layout, now, &self.message)?;
            self.canvas.display(hwnd, self.origin, 1.0)?;
            self.poll_popover_outside_click(hwnd, &layout);
            self.cancel_wait(hwnd);
            self.frames.start(hwnd.0)?;
            return Ok(());
        }

        if !self.pill.visible {
            self.view.dot_expanded = false;
            self.hide(hwnd);
            return Ok(());
        }

        self.update_interactivity(hwnd);
        if second != self.pill.second {
            self.canvas.clock(self.pill.second)?;
        }
        let layout = self.compute_layout();
        self.apply_anchor_preserve(&layout);
        self.canvas.opacity = self.view.opacity;
        self.canvas
            .render_view(&self.view, &self.pill, &layout, now, &self.message)?;
        self.canvas.display(hwnd, self.origin, self.pill.alpha)?;

        let extra_motion = now < self.view.marker_flash_until
            || (self.view.expansion.value - if want_expand { 1.0 } else { 0.0 }).abs() > 0.02
            || self.view.hovering_body && self.pill.measuring();
        if now >= self.view.marker_flash_until
            && let Some(delay) = self.pill.idle_delay_ms()
        {
            // 提示内容稳定后只唤醒一次，真正的收起动画仍跟随屏幕合成。
            unsafe {
                if SetTimer(Some(hwnd), DISMISS_TIMER, delay, None) == 0 {
                    self.frames.start(hwnd.0)?;
                    return Ok(());
                }
            }
            self.waiting = true;
            self.frames.stop();
        } else if !self.pill.in_motion() && !extra_motion {
            self.frames.stop();
        } else if extra_motion && !self.pill.in_motion() {
            self.frames.start(hwnd.0)?;
        }
        Ok(())
    }

    fn poll_popover_outside_click(&mut self, _hwnd: HWND, layout: &Layout) {
        if !self.real_input_poll {
            return;
        }
        let down = unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16) & 0x8000 != 0 };
        let cursor = if down && !self.lmb_was_down && self.lmb_armed {
            let mut cursor = POINT::default();
            if unsafe { GetCursorPos(&mut cursor) }.is_ok() {
                Some(self.window_logical(cursor))
            } else {
                None
            }
        } else {
            None
        };
        self.step_outside_click(layout, down, cursor);
    }

    fn step_outside_click(&mut self, layout: &Layout, down: bool, cursor: Option<(f32, f32)>) {
        if !down {
            self.lmb_armed = true;
        }
        if down
            && !self.lmb_was_down
            && self.lmb_armed
            && let Some((lx, ly)) = cursor
            && !layout.panel.contains(lx, ly)
        {
            self.view.events.push(OverlayEvent::PopoverDismiss);
            // 同一次按下只发一次，等松开后再允许下一次。
            self.lmb_armed = false;
        }
        self.lmb_was_down = down;
    }

    fn redraw_catching(&mut self, hwnd: HWND) {
        if let Err(e) = self.tick(hwnd) {
            self.error = Some(e.context("录音条绘制失败"));
        }
    }

    fn redraw_if_visible(&mut self, hwnd: HWND) {
        if unsafe { IsWindowVisible(hwnd) }.as_bool() || self.view.popover.is_some() {
            self.redraw_catching(hwnd);
        }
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
        self.view.dot_expanded = false;
        self.view.hot = None;
        self.view.pressed = None;
        self.gesture = Gesture::Idle;
        self.frames.stop();
        self.update_interactivity(hwnd);
        unsafe {
            if GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }

    fn on_nchittest(&mut self, lparam: LPARAM) -> LRESULT {
        if !self.interactive() {
            return LRESULT(HTTRANSPARENT as isize);
        }
        let p = coordinates(lparam);
        let (lx, ly) = self.window_logical(p);
        let layout = self.compute_layout();
        self.update_hover_at(lx, ly, &layout);
        if layout.kind == LayoutKind::Popover {
            LRESULT(if layout.panel.contains(lx, ly) {
                HTCLIENT as isize
            } else {
                HTTRANSPARENT as isize
            })
        } else {
            LRESULT(if layout.body_contains(lx, ly) {
                HTCLIENT as isize
            } else {
                HTTRANSPARENT as isize
            })
        }
    }

    fn on_lbutton_down(&mut self, hwnd: HWND, lparam: LPARAM) {
        if !self.interactive() {
            return;
        }
        let p = coordinates(lparam);
        let (lx, ly) = (
            p.x as f32 / self.canvas.scale,
            p.y as f32 / self.canvas.scale,
        );
        let layout = self.compute_layout();
        if layout.kind == LayoutKind::Popover && !layout.panel.contains(lx, ly) {
            self.view.events.push(OverlayEvent::PopoverDismiss);
            return;
        }
        let control = layout.control_at(lx, ly);
        self.view.pressed = control;
        self.view.hot = control;
        unsafe {
            SetCapture(hwnd);
        }
        self.gesture = Gesture::Press {
            control,
            down_client: p,
            start_origin: self.origin,
            dragging: false,
        };
        let _ = self.frames.start(hwnd.0);
        self.redraw_catching(hwnd);
    }

    fn on_mouse_move(&mut self, hwnd: HWND, lparam: LPARAM) {
        let p = coordinates(lparam);
        if let Gesture::Press {
            down_client,
            start_origin,
            dragging,
            ..
        } = &mut self.gesture
        {
            let dx = p.x - down_client.x;
            let dy = p.y - down_client.y;
            // 位移达到 4 个物理像素即进入拖动，按钮点击随之取消，Dot 单击也不再生效。
            if !*dragging && i64::from(dx) * i64::from(dx) + i64::from(dy) * i64::from(dy) >= 16 {
                *dragging = true;
                self.view.pressed = None;
                self.pill.pressed = None;
            }
            if *dragging {
                let nx = start_origin.x + dx;
                let ny = start_origin.y + dy;
                self.origin = POINT { x: nx, y: ny };
                self.anchor_synced = true;
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        nx,
                        ny,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                self.redraw_catching(hwnd);
            }
            return;
        }

        if !self.interactive() {
            return;
        }
        let (lx, ly) = (
            p.x as f32 / self.canvas.scale,
            p.y as f32 / self.canvas.scale,
        );
        let layout = self.compute_layout();
        self.update_hover_at(lx, ly, &layout);
        if self.pill.measuring() {
            let (vx, vy) = self.local(p.x, p.y);
            self.pill.pointer(vx, vy);
        }
        if self.view.popover.is_some() || self.pill.in_motion() || self.view.hovering_body {
            let _ = self.frames.start(hwnd.0);
        }
        self.redraw_catching(hwnd);
    }

    fn on_lbutton_up(&mut self, hwnd: HWND, lparam: LPARAM) -> Option<Rc<dyn Fn()>> {
        let gesture = std::mem::replace(&mut self.gesture, Gesture::Idle);
        self.view.pressed = None;
        self.pill.pressed = None;
        unsafe {
            if GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
        }
        let Gesture::Press {
            control, dragging, ..
        } = gesture
        else {
            return None;
        };
        let p = coordinates(lparam);
        let (lx, ly) = (
            p.x as f32 / self.canvas.scale,
            p.y as f32 / self.canvas.scale,
        );

        if dragging {
            self.finish_drag(hwnd);
            return None;
        }

        if let Some(button) = control {
            let layout = self.compute_layout();
            if layout.control_at(lx, ly) == Some(button) {
                if let Some(event) = button.event() {
                    self.view.events.push(event);
                    self.redraw_catching(hwnd);
                    return None;
                }
                return match button {
                    Control::Cancel => Some(Rc::clone(&self.cancel)),
                    Control::Finish => Some(Rc::clone(&self.finish)),
                    Control::Toggle => self.toggle.as_ref().map(Rc::clone),
                    _ => None,
                };
            }
            self.redraw_catching(hwnd);
            return None;
        }

        // 非按钮区域松开且未拖动：Dot 单击（位移 < 4px）在本次展示内展开为 Compact 以露出按钮，
        // 再次点击非按钮身体收回圆点；位移 ≥ 4px 已在上面走 finish_drag，不会触发展开。
        let layout = self.compute_layout();
        if self.view.style == OverlayStyle::Dot && layout.body_contains(lx, ly) {
            let old_layout = layout;
            let scale = self.canvas.scale;
            let ax = self.origin.x as f32 + old_layout.anchor.0 * scale;
            let ay = self.origin.y as f32 + old_layout.anchor.1 * scale;
            self.view.dot_expanded = !self.view.dot_expanded;
            let new_layout = self.compute_layout();
            let (pw, ph) = pixel_size(&new_layout, scale);
            let mut nx = (ax - new_layout.anchor.0 * scale).round() as i32;
            let mut ny = (ay - new_layout.anchor.1 * scale).round() as i32;
            let monitor = unsafe {
                MonitorFromPoint(
                    POINT {
                        x: nx + pw / 2,
                        y: ny + ph / 2,
                    },
                    MONITOR_DEFAULTTONEAREST,
                )
            };
            if let Some(work) = monitor_work(monitor) {
                let margin = (10.0 * scale).round() as i32;
                nx = nx.clamp(work.0 + margin, (work.2 - pw - margin).max(work.0 + margin));
                ny = ny.clamp(work.1 + margin, (work.3 - ph - margin).max(work.1 + margin));
            }
            self.origin = POINT { x: nx, y: ny };
            self.anchor_local = new_layout.anchor;
            self.anchor_synced = true;
            self.update_interactivity(hwnd);
            unsafe {
                let _ = SetWindowPos(hwnd, None, nx, ny, pw, ph, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            let _ = self.frames.start(hwnd.0);
            self.redraw_catching(hwnd);
        }
        None
    }

    fn finish_drag(&mut self, hwnd: HWND) {
        let scale = self.canvas.scale;
        let layout = self.compute_layout();
        let (pw, ph) = pixel_size(&layout, scale);
        let pos = [self.origin.x, self.origin.y];
        let monitor = unsafe {
            MonitorFromPoint(
                POINT {
                    x: pos[0] + pw / 2,
                    y: pos[1] + ph / 2,
                },
                MONITOR_DEFAULTTONEAREST,
            )
        };
        let work = monitor_work(monitor).unwrap_or((0, 0, 1920, 1040));
        let margin = (12.0 * scale).round() as i32;
        let threshold = (28.0 * scale).round() as i32;
        let snapped = snap_position(pos, (pw, ph), work, margin, threshold, self.view.snap_edge);
        let (monitors, primary) = monitor_work_areas();
        let final_pos = ensure_visible_pos(
            (snapped[0], snapped[1], snapped[0] + pw, snapped[1] + ph),
            &monitors,
            primary,
        );
        self.origin = POINT {
            x: final_pos[0],
            y: final_pos[1],
        };
        self.manual_pos = Some(final_pos);
        self.custom_pos = None;
        self.user_dragged = true;
        self.anchor_local = layout.anchor;
        self.anchor_synced = true;
        self.write_position_handle(Some(final_pos));
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                final_pos[0],
                final_pos[1],
                pw,
                ph,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.redraw_catching(hwnd);
    }
}

fn hover_zone(layout: &Layout) -> view::Rect {
    view::Rect::new(
        layout.capsule.x - 8.0,
        layout.capsule.y - 6.0,
        layout.capsule.w + 16.0,
        layout.meter_h + 32.0 + 10.0,
    )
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
                        let context = e.context("录音条绘制失败");
                        if window.view.popover.is_some() {
                            window.error = Some(context);
                            return LRESULT(0);
                        }
                        window.hide(hwnd);
                        window.error = Some(context);
                    }
                    return LRESULT(0);
                }
                WM_DPICHANGED => {
                    let dpi = (wparam.0 & 0xffff) as u32;
                    window.on_dpi_changed(hwnd, dpi, lparam);
                    return LRESULT(0);
                }
                WM_DISPLAYCHANGE => {
                    window.ensure_on_screen(hwnd);
                    window.redraw_if_visible(hwnd);
                    return LRESULT(0);
                }
                WM_NCHITTEST => {
                    return window.on_nchittest(lparam);
                }
                WM_SETCURSOR => {
                    if window.interactive()
                        && (window.view.hot.is_some()
                            || (window.view.effective_style() == OverlayStyle::Dot
                                && window.view.hover_dot))
                        && let Ok(cursor) = LoadCursorW(None, IDC_HAND)
                    {
                        SetCursor(Some(cursor));
                        return LRESULT(1);
                    }
                }
                WM_LBUTTONDOWN => {
                    window.on_lbutton_down(hwnd, lparam);
                    return LRESULT(0);
                }
                WM_MOUSEMOVE => {
                    window.on_mouse_move(hwnd, lparam);
                    return LRESULT(0);
                }
                WM_LBUTTONUP => {
                    let callback = window.on_lbutton_up(hwnd, lparam);
                    drop(window);
                    if let Some(callback) = callback {
                        callback();
                    }
                    return LRESULT(0);
                }
                WM_CAPTURECHANGED => {
                    window.gesture = Gesture::Idle;
                    window.pill.pressed = None;
                    window.view.pressed = None;
                    return LRESULT(0);
                }
                WM_CLOSE => return LRESULT(0),
                _ => (),
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}
