use std::{
    cell::OnceCell,
    io,
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use windows_sys::{
    Win32::{
        Foundation::{FreeLibrary, HANDLE, HWND, WAIT_OBJECT_0},
        Graphics::Dwm::DwmFlush,
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        UI::WindowsAndMessaging::{PostMessageW, WM_APP},
    },
    core::{s, w},
};

pub const FRAME: u32 = WM_APP + 41;
const IDLE: u8 = 0;
const ACTIVE: u8 = 1;
const PENDING: u8 = 2;
const CLOSED: u8 = 3;

/// 等待合成器的线程不接触界面。主线程忙时只保留一个待画帧，恢复后按当前时间绘制。
#[derive(Default)]
pub struct FrameClock {
    state: Arc<AtomicU8>,
    worker: OnceCell<JoinHandle<()>>,
}

impl FrameClock {
    pub fn start(&self, hwnd: HWND) -> io::Result<()> {
        if self.worker.get().is_none() {
            let state = self.state.clone();
            let handle = hwnd as isize;
            let worker = thread::Builder::new()
                .name("VoiceDrop.Frame".into())
                .spawn(move || run(handle as HWND, &state))?;
            self.worker
                .set(worker)
                .expect("帧时钟只能在窗口线程初始化一次");
        }
        if self
            .state
            .compare_exchange(IDLE, ACTIVE, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.worker.get().unwrap().thread().unpark();
        }
        Ok(())
    }

    pub fn take(&self) -> bool {
        self.state
            .compare_exchange(PENDING, ACTIVE, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub fn stop(&self) {
        self.state.store(IDLE, Ordering::Release);
    }
}

impl Drop for FrameClock {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.state.store(CLOSED, Ordering::Release);
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

type WaitForClock = unsafe extern "system" fn(u32, *const HANDLE, u32) -> u32;

fn run(hwnd: HWND, state: &AtomicU8) {
    // Windows 10 没有合成器时钟接口，按需解析以便仍可使用 DWM 的刷新同步。
    let library =
        unsafe { LoadLibraryExW(w!("dcomp.dll"), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    let clock = if library.is_null() {
        None
    } else {
        unsafe {
            GetProcAddress(library, s!("DCompositionWaitForCompositorClock")).map(|proc| {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, WaitForClock>(proc)
            })
        }
    };
    let mut early_return = false;
    loop {
        match state.load(Ordering::Acquire) {
            CLOSED => break,
            IDLE => {
                thread::park();
                continue;
            }
            _ => {}
        }
        let since = Instant::now();
        let ok = unsafe {
            match clock {
                Some(wait) => wait(0, null(), 50) == WAIT_OBJECT_0,
                None => DwmFlush() >= 0,
            }
        };
        // 单次恰赶上刷新无需延迟。熄屏或远程会话下连续立即返回时，避免空转。
        let early = since.elapsed() < Duration::from_micros(200);
        if !ok || (early && early_return) {
            thread::sleep(Duration::from_millis(16));
        }
        early_return = early;
        if state
            .compare_exchange(ACTIVE, PENDING, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
            && unsafe { PostMessageW(hwnd, FRAME, 0, 0) } == 0
        {
            let _ = state.compare_exchange(PENDING, ACTIVE, Ordering::AcqRel, Ordering::Acquire);
        }
    }
    if !library.is_null() {
        unsafe {
            FreeLibrary(library);
        }
    }
}
