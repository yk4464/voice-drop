mod multi;
mod shortcut;
mod state;
#[cfg(test)]
mod tests;

pub use multi::HotkeyAction;
pub use shortcut::Shortcut;

use anyhow::{Context, Result, ensure};
use state::{Decision, Event, State};
use std::{
    cell::RefCell,
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::{null, null_mut},
    rc::{Rc, Weak},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::ERROR_INVALID_HOOK_HANDLE,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Input::KeyboardAndMouse::GetAsyncKeyState, WindowsAndMessaging::*},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Pressed(isize),
    Released,
    Cancelled,
    Interrupted,
    Bound(Option<Shortcut>),
    Action {
        action: HotkeyAction,
        pressed: bool,
        window: isize,
    },
}

struct Handler {
    state: State,
    multi: multi::MultiState,
    callback: Box<dyn Fn(Signal)>,
    applies: Box<dyn Fn(isize) -> bool>,
    recovery: Option<Instant>,
}

impl Handler {
    fn publish(&mut self, signal: Option<Signal>) {
        if !self.state.needs_recovery() && !self.multi.needs_recovery() {
            self.recovery = None;
        } else if self.recovery.is_none() || matches!(signal, Some(Signal::Pressed(_))) {
            self.recovery = Some(Instant::now());
        }
        if let Some(signal) = signal {
            (self.callback)(signal);
        }
    }

    fn tick(&mut self, now: Instant, is_down: impl Fn(u32) -> bool) {
        if self
            .recovery
            .is_some_and(|start| now.duration_since(start) >= Duration::from_secs(300))
        {
            self.recovery = Some(now);
            self.multi.recover(&is_down);
            let signal = self.state.recover(is_down);
            self.publish(signal);
        }
    }
}

fn key_down(key: u32) -> bool {
    unsafe { GetAsyncKeyState(key as i32) < 0 }
}

// 低级钩子在安装线程的消息循环回调。线程本地仅保留弱引用，退出后不再接收事件。
thread_local! {
    static HANDLER: RefCell<Weak<RefCell<Handler>>> = const { RefCell::new(Weak::new()) };
}

fn process(event: Event) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(handler) = HANDLER.with_borrow(Weak::upgrade) else {
            return false;
        };
        let Ok(mut handler) = handler.try_borrow_mut() else {
            return false;
        };
        let foreground = || unsafe { GetForegroundWindow() as isize };
        let Handler {
            state,
            multi,
            applies,
            ..
        } = &mut *handler;
        let Decision(suppress_main, signal_main) =
            state.handle(event, foreground, applies.as_ref());
        multi.binding = state.binding_active();
        multi.enabled = state.enabled;
        multi.recording = state.recording;
        let Decision(suppress_multi, signal_multi) =
            multi.handle(event, foreground, applies.as_ref());
        handler.publish(signal_main);
        handler.publish(signal_multi);
        suppress_main || suppress_multi
    }))
    .unwrap_or_else(|_| {
        eprintln!("处理快捷键时出现异常，已放行按键。");
        false
    })
}

unsafe extern "system" fn keyboard(code: i32, message: usize, data: isize) -> isize {
    if code == HC_ACTION as i32 {
        let info = unsafe { &*(data as *const KBDLLHOOKSTRUCT) };
        if Event::keyboard(message as u32, info.vkCode, info.scanCode, info.flags)
            .is_some_and(process)
        {
            return 1;
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, message, data) }
}

unsafe extern "system" fn mouse(code: i32, message: usize, data: isize) -> isize {
    if code == HC_ACTION as i32 && matches!(message as u32, WM_XBUTTONDOWN | WM_XBUTTONUP) {
        let info = unsafe { &*(data as *const MSLLHOOKSTRUCT) };
        if Event::mouse(message as u32, info.mouseData, info.flags).is_some_and(process) {
            return 1;
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, message, data) }
}

struct Hook(HHOOK);

impl Hook {
    fn install(kind: WINDOWS_HOOK_ID, callback: HOOKPROC) -> Result<Self> {
        let module = unsafe { GetModuleHandleW(null()) };
        if module.is_null() {
            return Err(io::Error::last_os_error()).context("无法获取程序模块。");
        }
        let hook = unsafe { SetWindowsHookExW(kind, callback, module, 0) };
        if hook.is_null() {
            return Err(io::Error::last_os_error()).context("无法监听全局快捷键。");
        }
        Ok(Self(hook))
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        if unsafe { UnhookWindowsHookEx(self.0) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_INVALID_HOOK_HANDLE as i32) {
                eprintln!("取消监听快捷键失败。{error}");
            }
        }
    }
}

pub struct Listener {
    handler: Rc<RefCell<Handler>>,
    _keyboard: Hook,
    mouse: Option<Hook>,
}

impl Listener {
    /// 回调只更新录音控制状态并投递消息。耗时操作由主线程收到消息后再调度。
    pub fn new(callback: impl Fn(Signal) + 'static) -> Result<Self> {
        ensure!(
            HANDLER.with_borrow(|h| h.strong_count() == 0),
            "此线程已在监听快捷键。"
        );
        let keyboard = Hook::install(WH_KEYBOARD_LL, Some(keyboard))?;
        let handler = Rc::new(RefCell::new(Handler {
            state: State::new(),
            multi: multi::MultiState::new(),
            callback: Box::new(callback),
            applies: Box::new(|_| false),
            recovery: None,
        }));
        HANDLER.set(Rc::downgrade(&handler));
        Ok(Self {
            handler,
            _keyboard: keyboard,
            mouse: None,
        })
    }

    fn ensure_mouse(&mut self) -> Result<()> {
        if self.mouse.is_none() {
            self.mouse = Some(Hook::install(WH_MOUSE_LL, Some(mouse))?);
        }
        Ok(())
    }

    pub fn configure(
        &mut self,
        shortcut: Shortcut,
        applies: impl Fn(isize) -> bool + 'static,
    ) -> Result<()> {
        shortcut.validate()?;
        if shortcut.is_mouse() {
            self.ensure_mouse()?;
        }
        let mut handler = self.handler.borrow_mut();
        handler.applies = Box::new(applies);
        let signal = handler.state.configure(shortcut, key_down);
        handler.publish(signal);
        if !handler.state.needs_mouse() && !handler.multi.needs_mouse() {
            self.mouse = None;
        }
        Ok(())
    }

    /// 配置主热键之外的场景热键（录音进剪辑台、混音录音、复制上一条、暂停全部、录音中标记/重录/改道）。
    pub fn configure_multi(
        &mut self,
        bindings: Vec<(HotkeyAction, Shortcut)>,
        hold: bool,
        main: &Shortcut,
    ) -> Result<()> {
        for (_, shortcut) in &bindings {
            shortcut.validate()?;
            if shortcut.is_mouse() {
                self.ensure_mouse()?;
            }
        }
        let mut handler = self.handler.borrow_mut();
        handler.multi.configure(bindings, hold, main);
        if !handler.state.needs_mouse() && !handler.multi.needs_mouse() {
            self.mouse = None;
        }
        Ok(())
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        let mut handler = self.handler.borrow_mut();
        handler.state.enabled = enabled;
        handler.multi.enabled = enabled;
    }

    pub fn set_recording(&mut self, recording: bool) {
        let mut handler = self.handler.borrow_mut();
        handler.state.recording = recording;
        handler.multi.recording = recording;
    }

    pub fn set_binding(&mut self, active: bool) -> Result<()> {
        let window = if active {
            ensure!(!self.handler.borrow().state.recording, "请先结束当前录音。");
            let window = unsafe { GetForegroundWindow() };
            let mut pid = 0;
            unsafe {
                GetWindowThreadProcessId(window, &mut pid);
            }
            ensure!(pid == std::process::id(), "请在设置窗口中重新录入快捷键。");
            self.ensure_mouse()?;
            Some(window as isize)
        } else {
            None
        };
        let mut handler = self.handler.borrow_mut();
        handler.state.set_binding(window);
        handler.multi.binding = window.is_some();
        if !handler.state.needs_mouse() && !handler.multi.needs_mouse() {
            self.mouse = None;
        }
        Ok(())
    }

    pub fn reset(&mut self) {
        let mut handler = self.handler.borrow_mut();
        handler.multi.reset();
        let signal = handler.state.reset();
        handler.publish(signal);
        if !handler.state.needs_mouse() && !handler.multi.needs_mouse() {
            self.mouse = None;
        }
    }

    pub fn tick(&mut self) {
        let mut handler = self.handler.borrow_mut();
        handler.tick(Instant::now(), key_down);
        // 录入或切换快捷键后，等旧侧键抬起再移除监听。
        if !handler.state.needs_mouse() && !handler.multi.needs_mouse() {
            self.mouse = None;
        }
    }
}
