//! 模拟文件拖拽投递：通过系统 `SHDoDragDrop` 把真实文件拖到目标窗口的输入区域。
//! 安全约束：
//! - 全程只声明复制效果（DROPEFFECT_COPY），绝不移动或删除源文件。
//! - 仅在光标仍处于目标根窗口上方且调用方安全条件满足时才返回 Drop；否则一律 Cancel 并回退剪贴板复制。
//! - 拖拽结束（无论成功、取消还是报错）都恢复左键释放与原光标位置。

use std::ffi::c_void;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::{
    DROPEFFECT_COPY, DROPEFFECT_NONE, IDropSource, OleInitialize, OleUninitialize,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, VK_ESCAPE, mouse_event,
};
use windows::Win32::UI::Shell::{
    BHID_DataObject, IShellItem, SHCreateItemFromParsingName, SHDoDragDrop,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetClientRect, GetCursorPos, SetCursorPos, WindowFromPoint,
};
use windows::core::{BOOL, GUID, HRESULT, HSTRING, Interface};

const DRAGDROP_S_DROP: HRESULT = HRESULT(0x0004_0100);
const DRAGDROP_S_CANCEL: HRESULT = HRESULT(0x0004_0101);
const DRAGDROP_S_USEDEFAULTCURSORS: HRESULT = HRESULT(0x0004_0102);
const S_OK: HRESULT = HRESULT(0);
const E_NOINTERFACE: HRESULT = HRESULT(0x8000_4002u32 as i32);
const MK_RBUTTON_BITS: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragResult {
    Dropped,
    Cancelled,
    Rejected,
}

type SafetyFn = dyn Fn() -> bool + Send + Sync;

#[repr(C)]
struct DsVtbl {
    query_interface: extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: extern "system" fn(*mut c_void) -> u32,
    release: extern "system" fn(*mut c_void) -> u32,
    query_continue_drag: extern "system" fn(*mut c_void, BOOL, u32) -> HRESULT,
    give_feedback: extern "system" fn(*mut c_void, u32) -> HRESULT,
}

#[repr(C)]
struct DsCom {
    vtable: &'static DsVtbl,
    refs: AtomicU32,
    target_root: isize,
    started: Instant,
    dropped: Arc<AtomicBool>,
    released: AtomicBool,
    safe: Arc<SafetyFn>,
}

extern "system" fn ds_query_interface(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if riid.is_null() || ppv.is_null() || this.is_null() {
        return E_NOINTERFACE;
    }
    unsafe {
        let wanted = *riid;
        if wanted == <IDropSource as Interface>::IID || wanted == windows::core::IUnknown::IID {
            *ppv = this;
            let obj = &*(this as *const DsCom);
            obj.refs.fetch_add(1, Ordering::Relaxed);
            S_OK
        } else {
            *ppv = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }
}

extern "system" fn ds_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    unsafe {
        (*(this as *const DsCom))
            .refs
            .fetch_add(1, Ordering::Relaxed)
            + 1
    }
}

extern "system" fn ds_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = unsafe {
        (*(this as *const DsCom))
            .refs
            .fetch_sub(1, Ordering::AcqRel)
    };
    if prev == 1 {
        unsafe { drop(Box::from_raw(this as *mut DsCom)) };
        0
    } else {
        prev - 1
    }
}

fn cursor_over_target(target_root: isize) -> bool {
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_err() {
            return false;
        }
        let hwnd = WindowFromPoint(pt);
        if hwnd.0.is_null() {
            return false;
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        let root_val = if root.0.is_null() { hwnd.0 } else { root.0 };
        root_val as isize == target_root
    }
}

extern "system" fn ds_query_continue_drag(
    this: *mut c_void,
    fescape: BOOL,
    grfkey: u32,
) -> HRESULT {
    if this.is_null() {
        return DRAGDROP_S_CANCEL;
    }
    let obj = unsafe { &*(this as *const DsCom) };
    let elapsed = obj.started.elapsed();
    let safe = (obj.safe)();
    if elapsed > Duration::from_millis(2500)
        || fescape.as_bool()
        || unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE.0)) } < 0
        || (grfkey & MK_RBUTTON_BITS) != 0
        || !safe
    {
        return DRAGDROP_S_CANCEL;
    }
    if !obj.released.load(Ordering::Acquire) && elapsed >= Duration::from_millis(450) {
        if !cursor_over_target(obj.target_root) {
            return DRAGDROP_S_CANCEL;
        }
        unsafe { mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0) };
        obj.released.store(true, Ordering::Release);
    }
    let left_up = (grfkey & 1) == 0;
    if (obj.released.load(Ordering::Acquire) || left_up) && elapsed >= Duration::from_millis(480) {
        if cursor_over_target(obj.target_root) && (obj.safe)() {
            obj.dropped.store(true, Ordering::Release);
            return DRAGDROP_S_DROP;
        }
        return DRAGDROP_S_CANCEL;
    }
    S_OK
}

extern "system" fn ds_give_feedback(_this: *mut c_void, _effect: u32) -> HRESULT {
    DRAGDROP_S_USEDEFAULTCURSORS
}

static DS_VTBL: DsVtbl = DsVtbl {
    query_interface: ds_query_interface,
    add_ref: ds_add_ref,
    release: ds_release,
    query_continue_drag: ds_query_continue_drag,
    give_feedback: ds_give_feedback,
};

struct CursorGuard(POINT);
impl Drop for CursorGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = SetCursorPos(self.0.x, self.0.y);
        }
    }
}

fn shell_data_object(path: &Path) -> Result<IDataObject> {
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None)?;
        Ok(item.BindToHandler(None, &BHID_DataObject)?)
    }
}

pub fn drag_drop_file(file: &Path, target_hwnd: isize, safe: Arc<SafetyFn>) -> Result<DragResult> {
    ensure!(file.try_exists()?, "待拖拽的录音文件不存在。");
    ensure!(target_hwnd != 0, "目标窗口句柄无效。");
    let target = HWND(target_hwnd as *mut _);
    let target_root = unsafe {
        let root = GetAncestor(target, GA_ROOT);
        if root.0.is_null() {
            target.0 as isize
        } else {
            root.0 as isize
        }
    };

    unsafe { OleInitialize(None)? };
    struct OleGuard;
    impl Drop for OleGuard {
        fn drop(&mut self) {
            unsafe { OleUninitialize() };
        }
    }
    let _ole = OleGuard;

    let mut origin = POINT::default();
    unsafe { GetCursorPos(&mut origin)? };
    let _cursor_guard = CursorGuard(origin);

    let mut point = origin;
    unsafe {
        let mut rect = windows::Win32::Foundation::RECT::default();
        if GetClientRect(target, &mut rect).is_ok() {
            let width = (rect.right - rect.left).max(100);
            let height = (rect.bottom - rect.top).max(100);
            let mut origin_client = POINT { x: 0, y: 0 };
            if ClientToScreen(target, &mut origin_client).as_bool() {
                point = POINT {
                    x: origin_client.x + width / 2,
                    y: origin_client.y + height * 3 / 4,
                };
            }
        }
    }
    ensure!(
        unsafe { SetCursorPos(point.x, point.y) }.is_ok(),
        "无法移动光标到目标窗口。"
    );

    let data = match shell_data_object(file) {
        Ok(d) => d,
        Err(e) => return Err(e).context("无法创建系统拖放数据对象。"),
    };

    unsafe { mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0) };
    let dropped = Arc::new(AtomicBool::new(false));
    let raw = Box::into_raw(Box::new(DsCom {
        vtable: &DS_VTBL,
        refs: AtomicU32::new(1),
        target_root,
        started: Instant::now(),
        dropped: dropped.clone(),
        released: AtomicBool::new(false),
        safe,
    })) as *mut c_void;
    let source: IDropSource = unsafe { IDropSource::from_raw(raw) };

    let effect = unsafe { SHDoDragDrop(None, &data, Some(&source), DROPEFFECT_COPY) };
    unsafe { mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0) };
    drop(source);

    if dropped.load(Ordering::Acquire) {
        match effect {
            Ok(e) if e.0 != DROPEFFECT_NONE.0 => Ok(DragResult::Dropped),
            _ => Ok(DragResult::Rejected),
        }
    } else {
        Ok(DragResult::Cancelled)
    }
}
