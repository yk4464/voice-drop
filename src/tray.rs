use std::{
    cell::{Cell, RefCell},
    io,
    ptr::{null, null_mut},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
};

use anyhow::{Context, Result, ensure};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, RemoteDesktop::*},
        UI::{Controls::*, HiDpi::*, Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

use crate::{Event, system::wide};

const CALLBACK: u32 = WM_APP + 1;
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;
pub const WAKE: u32 = WM_APP + 2;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub enum Command {
    Settings = 1,
    Pause,
    Resume,
    Finish,
    Cancel,
    Copy,
    Retry,
    Folder,
    Error,
    Exit,
    History,
    Hold,
    Continue,
    RetryFailed,
    Diagnostics,
}

impl Command {
    const ALL: [Self; 15] = [
        Self::Settings,
        Self::Pause,
        Self::Resume,
        Self::Finish,
        Self::Cancel,
        Self::Copy,
        Self::Retry,
        Self::Folder,
        Self::Error,
        Self::Exit,
        Self::History,
        Self::Hold,
        Self::Continue,
        Self::RetryFailed,
        Self::Diagnostics,
    ];
    fn by_id(id: usize) -> Option<Self> {
        Self::ALL.iter().find(|c| **c as usize == id).copied()
    }
    fn label(self) -> &'static str {
        match self {
            Self::Settings => "打开设置",
            Self::History => "录音库",
            Self::Hold => "暂停录音",
            Self::Continue => "继续录音",
            Self::Pause => "暂停快捷键",
            Self::Resume => "恢复快捷键",
            Self::Finish => "结束录音",
            Self::Cancel => "取消录音",
            Self::Copy => "复制上条录音",
            Self::Retry => "重试复制上条录音",
            Self::Folder => "打开录音文件夹",
            Self::Error => "查看上次错误",
            Self::Exit => "退出 VoiceDrop",
            Self::RetryFailed => "重试失败的后台任务",
            Self::Diagnostics => "运行自检与诊断",
        }
    }
}

thread_local! {
    static EVENTS: RefCell<Option<Sender<Event>>> = const { RefCell::new(None) };
    static TASKBAR: Cell<u32> = const { Cell::new(0) };
    static INTERRUPT: RefCell<Weak<AtomicBool>> = const { RefCell::new(Weak::new()) };
    static MENU_LABELS: RefCell<Vec<(usize, String)>> = const { RefCell::new(Vec::new()) };
}

fn item_text(item: &DRAWITEMSTRUCT, cmd: Command) -> String {
    let id = item.itemID as usize;
    MENU_LABELS.with_borrow(|list| {
        list.iter()
            .find(|(i, _)| *i == id)
            .map(|(_, s)| s.clone())
            .unwrap_or_else(|| cmd.label().to_string())
    })
}

pub fn interrupt_on_lock(flag: &Arc<AtomicBool>) {
    INTERRUPT.set(Arc::downgrade(flag));
}

#[cfg(test)]
pub fn simulate_lock() {
    unsafe {
        window_proc(
            null_mut(),
            WM_WTSSESSION_CHANGE,
            WTS_SESSION_LOCK as usize,
            0,
        );
    }
}

fn emit(event: Event) {
    // 拖动窗口时系统接管了消息循环，采集和投递不能等主循环恢复后再中断。
    if matches!(event, Event::Interrupt | Event::Command(Command::Exit))
        && let Some(flag) = INTERRUPT.with_borrow(Weak::upgrade)
    {
        flag.store(true, Ordering::Release);
    }
    EVENTS.with_borrow(|queue| {
        if let Some(sender) = queue {
            let _ = sender.send(event);
        }
    });
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        CALLBACK => match l as u32 {
            WM_LBUTTONUP | NIN_SELECT | NIN_KEYSELECT => emit(Event::Command(Command::Settings)),
            WM_RBUTTONUP | WM_CONTEXTMENU => emit(Event::Menu),
            _ => {}
        },
        WM_COMMAND => {
            if let Some(command) = Command::by_id(w & 0xffff) {
                emit(Event::Command(command));
            }
        }
        WM_POWERBROADCAST => {
            if matches!(
                w as u32,
                PBT_APMSUSPEND
                    | PBT_APMRESUMEAUTOMATIC
                    | PBT_APMRESUMESUSPEND
                    | PBT_APMRESUMECRITICAL
            ) {
                emit(Event::Interrupt);
            }
            return 1;
        }
        WM_WTSSESSION_CHANGE
            if matches!(
                w as u32,
                WTS_CONSOLE_DISCONNECT
                    | WTS_REMOTE_DISCONNECT
                    | WTS_SESSION_LOCK
                    | WTS_SESSION_UNLOCK
            ) =>
        {
            emit(Event::Interrupt)
        }
        WM_QUERYENDSESSION => {
            emit(Event::Interrupt);
            return 1;
        }
        WM_ENDSESSION if w != 0 => emit(Event::Command(Command::Exit)),
        WM_CLOSE => emit(Event::Command(Command::Exit)),
        m if m != 0 && m == TASKBAR.get() => emit(Event::Taskbar),
        WM_MEASUREITEM if w == 0 && l != 0 => unsafe {
            let item = &mut *(l as *mut MEASUREITEMSTRUCT);
            item.itemWidth = (item.itemData * 173 / 96) as u32;
            item.itemHeight = (item.itemData * 36 / 96) as u32;
            return 1;
        },
        WM_DRAWITEM if w == 0 && l != 0 => unsafe {
            let item = &*(l as *const DRAWITEMSTRUCT);
            if let Some(command) = Command::by_id(item.itemID as usize) {
                paint_item(item, command);
                return 1;
            }
        },
        _ => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
    0
}

const BG: u32 = 0x262222;

fn paint_item(item: &DRAWITEMSTRUCT, cmd: Command) {
    let hdc = item.hDC;
    let scale = |n: i32| (n * item.itemData as i32 + 48) / 96;
    let disabled = item.itemState & (ODS_DISABLED | ODS_GRAYED) != 0;
    let hovered = !disabled && item.itemState & ODS_SELECTED != 0;
    unsafe {
        let save = SaveDC(hdc);
        let brush = GetStockObject(DC_BRUSH);
        SetDCBrushColor(hdc, BG);
        FillRect(hdc, &item.rcItem, brush);
        let mut rect = item.rcItem;
        if hovered {
            SetDCBrushColor(hdc, 0x413b3b);
            SelectObject(hdc, brush);
            SelectObject(hdc, GetStockObject(NULL_PEN));
            RoundRect(
                hdc,
                rect.left + 4,
                rect.top + 1,
                rect.right - 4,
                rect.bottom - 1,
                scale(12),
                scale(12),
            );
        }
        let font = CreateFontW(
            -scale(14),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET.into(),
            0,
            0,
            CLEARTYPE_QUALITY.into(),
            0,
            w!("Microsoft YaHei UI"),
        );
        SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, if disabled { 0x918c8c } else { 0xf5f5f5 });
        rect.left += scale(16);
        let text = item_text(item, cmd);
        DrawTextW(
            hdc,
            wide(&text).as_ptr(),
            -1,
            &mut rect,
            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        RestoreDC(hdc, save);
        DeleteObject(font);
    }
}

fn fill<const N: usize>(buf: &mut [u16; N], text: &str) {
    buf.fill(0);
    for (dest, ch) in buf.iter_mut().take(N - 1).zip(text.encode_utf16()) {
        *dest = ch;
    }
}

pub struct Tray {
    data: NOTIFYICONDATAW,
    menu: HMENU,
    background: HBRUSH,
    pub watches_sessions: bool,
}

impl Tray {
    pub fn new(sender: Sender<Event>) -> Result<Self> {
        unsafe {
            let module = GetModuleHandleW(null());
            let icon = LoadIconW(module, std::ptr::without_provenance(1));
            ensure!(!icon.is_null(), "无法载入 VoiceDrop 图标。");
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: module,
                lpszClassName: w!("VoiceDrop.Tray"),
                hIcon: icon,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(io::Error::last_os_error()).context("无法注册托盘窗口。");
            }
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.lpszClassName,
                w!("VoiceDrop"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                module,
                null(),
            );
            if hwnd.is_null() {
                return Err(io::Error::last_os_error()).context("无法创建托盘窗口。");
            }
            EVENTS.set(Some(sender));
            TASKBAR.set(RegisterWindowMessageW(w!("TaskbarCreated")));
            let mut tray = Self {
                data: NOTIFYICONDATAW {
                    cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: hwnd,
                    uID: 1,
                    uCallbackMessage: CALLBACK,
                    hIcon: icon,
                    uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                    ..Default::default()
                },
                menu: null_mut(),
                background: CreateSolidBrush(BG),
                watches_sessions: WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION)
                    != 0,
            };
            fill(&mut tray.data.szTip, "VoiceDrop");
            tray.add()?;
            Ok(tray)
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.data.hWnd
    }

    pub fn retry_session_watch(&mut self) -> bool {
        // 开机自启时，远程桌面服务可能仍在初始化。
        if self.watches_sessions {
            return false;
        }
        self.watches_sessions =
            unsafe { WTSRegisterSessionNotification(self.hwnd(), NOTIFY_FOR_THIS_SESSION) != 0 };
        self.watches_sessions
    }

    pub fn add(&self) -> Result<()> {
        ensure!(
            unsafe { Shell_NotifyIconW(NIM_ADD, &self.data) } != 0,
            "无法创建托盘图标。"
        );
        Ok(())
    }

    pub fn tooltip(&mut self, text: &str) {
        let mut tip = [0; 128];
        fill(&mut tip, text);
        if self.data.szTip != tip {
            self.data.szTip = tip;
            unsafe {
                Shell_NotifyIconW(NIM_MODIFY, &self.data);
            }
        }
    }

    pub fn notice(&self, text: &str) {
        let mut info = self.data;
        info.uFlags = NIF_INFO;
        info.dwInfoFlags = NIIF_WARNING;
        fill(&mut info.szInfoTitle, "VoiceDrop");
        fill(&mut info.szInfo, text);
        if unsafe { Shell_NotifyIconW(NIM_MODIFY, &info) } == 0 {
            crate::system::alert(text);
        }
    }

    pub fn menu(&mut self, items: &[(Command, bool)]) -> Result<()> {
        self.menu_with_labels(items, &[])
    }

    pub fn menu_with_labels(&mut self, items: &[(Command, bool)], labels: &[(Command, String)]) -> Result<()> {
        MENU_LABELS.with_borrow_mut(|list| {
            list.clear();
            for (cmd, text) in labels {
                list.push((*cmd as usize, text.clone()));
            }
        });
        unsafe {
            let mut pos = POINT::default();
            ensure!(GetCursorPos(&mut pos) != 0, "无法获取鼠标位置。");
            let monitor = MonitorFromPoint(pos, MONITOR_DEFAULTTONEAREST);
            let (mut dpi, mut y) = (96, 96);
            GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut y);
            if !self.menu.is_null() {
                DestroyMenu(self.menu);
            }
            self.menu = CreatePopupMenu();
            ensure!(!self.menu.is_null(), "无法创建托盘菜单。");
            // 菜单展开期间主消息循环仍需处理松开快捷键、取消录音和焦点变化。
            let info = MENUINFO {
                cbSize: size_of::<MENUINFO>() as u32,
                fMask: MIM_STYLE | MIM_BACKGROUND,
                dwStyle: MNS_MODELESS,
                hbrBack: self.background,
                ..Default::default()
            };
            ensure!(SetMenuInfo(self.menu, &info) != 0, "无法设置托盘菜单。");
            for &(command, enabled) in items {
                if matches!(command, Command::Copy | Command::Retry | Command::RetryFailed | Command::Exit) {
                    AppendMenuW(self.menu, MF_SEPARATOR, 0, null());
                }
                let text = labels
                    .iter()
                    .find(|(c, _)| *c == command)
                    .map(|(_, s)| s.clone())
                    .unwrap_or_else(|| command.label().to_string());
                let mut label = wide(text);
                let item = MENUITEMINFOW {
                    cbSize: size_of::<MENUITEMINFOW>() as u32,
                    fMask: MIIM_ID | MIIM_FTYPE | MIIM_STATE | MIIM_DATA | MIIM_STRING,
                    fType: MFT_OWNERDRAW,
                    fState: if enabled { MFS_ENABLED } else { MFS_DISABLED },
                    wID: command as u32,
                    dwItemData: dpi as usize,
                    dwTypeData: label.as_mut_ptr(),
                    ..Default::default()
                };
                ensure!(
                    InsertMenuItemW(self.menu, u32::MAX, 1, &item) != 0,
                    "无法添加托盘菜单项。"
                );
            }
            SetForegroundWindow(self.hwnd());
            ensure!(
                TrackPopupMenu(
                    self.menu,
                    TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                    pos.x,
                    pos.y,
                    0,
                    self.hwnd(),
                    null()
                ) != 0,
                "无法展开托盘菜单。"
            );
            PostMessageW(self.hwnd(), WM_NULL, 0, 0);
            Ok(())
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        INTERRUPT.set(Weak::new());
        EVENTS.set(None);
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &self.data);
            if self.watches_sessions {
                WTSUnRegisterSessionNotification(self.hwnd());
            }
            DestroyWindow(self.hwnd());
            if !self.menu.is_null() {
                DestroyMenu(self.menu);
            }
            DeleteObject(self.background);
        }
    }
}
