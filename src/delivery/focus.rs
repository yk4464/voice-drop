use super::composer::Reader;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HWND},
    Storage::Packaging::Appx::GetPackageFamilyName,
    System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    },
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::*,
    },
};

#[derive(Debug, Clone)]
pub struct Target {
    pub is_codex: bool,
    pub executable: String,
    pub(super) hwnd: isize,
    pub(super) pid: u32,
    pub(super) family: String,
}

fn process_id(hwnd: isize) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd as HWND, &mut pid) };
    pid
}

fn is_codex(executable: &str, family: &str) -> bool {
    family.eq_ignore_ascii_case("OpenAI.Codex_2p2nqsd0c76g0")
        && (executable.eq_ignore_ascii_case("ChatGPT.exe")
            || executable.eq_ignore_ascii_case("Codex.exe"))
}

impl Target {
    pub fn hwnd(&self) -> isize {
        self.hwnd
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn family(&self) -> &str {
        &self.family
    }

    pub fn read(hwnd: isize) -> Self {
        let pid = process_id(hwnd);
        let mut executable = String::new();
        let mut family = String::new();
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if !handle.is_null() {
                let mut path = [0u16; 1024];
                let mut len = path.len() as u32;
                if QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut len) != 0 {
                    let full_path = String::from_utf16_lossy(&path[..len as usize]);
                    executable = full_path.rsplit('\\').next().unwrap_or_default().to_owned();
                }
                let mut package = [0u16; 256];
                len = package.len() as u32;
                if GetPackageFamilyName(handle, &mut len, package.as_mut_ptr()) == 0 {
                    let last = package
                        .iter()
                        .position(|ch| *ch == 0)
                        .unwrap_or(package.len());
                    family = String::from_utf16_lossy(&package[..last]);
                }
                CloseHandle(handle);
            }
        }
        Self {
            is_codex: is_codex(&executable, &family),
            executable,
            family,
            hwnd,
            pid,
        }
    }

    pub(super) fn current(&self) -> bool {
        self.hwnd != 0
            && self.hwnd == unsafe { GetForegroundWindow() } as isize
            && self.pid == process_id(self.hwnd)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum State {
    Capturing,
    Recheck,
    Active,
    Lost,
}

impl State {
    fn focus_changed(&mut self, same_root: bool) {
        *self = if same_root && *self == Self::Capturing {
            Self::Recheck
        } else {
            Self::Lost
        };
    }

    fn end_capture(&mut self) -> bool {
        let recheck = *self == Self::Recheck;
        if *self != Self::Lost {
            *self = Self::Active;
        }
        recheck
    }
}

pub(super) struct Watch {
    pub target: Target,
    state: Mutex<State>,
}

impl Watch {
    fn new(target: Target) -> Arc<Self> {
        Arc::new(Self {
            target,
            state: Mutex::new(State::Capturing),
        })
    }

    pub fn current(&self) -> bool {
        self.target.current()
            && self.state.lock().is_ok_and(|state| *state != State::Lost)
    }

    pub fn end_capture(&self) -> bool {
        self.state.lock().is_ok_and(|mut state| state.end_capture())
    }

    fn lose(&self) {
        if let Ok(mut state) = self.state.lock() {
            *state = State::Lost;
        }
    }
}

// 非进程内钩子只在注册它的消息线程上回调，按句柄区分不同录音的通知。
thread_local! {
    static WATCHES: RefCell<HashMap<HWINEVENTHOOK, Arc<Watch>>> = RefCell::default();
}

unsafe extern "system" fn changed(
    hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    let Some(watch) = WATCHES.with(|all| all.borrow().get(&hook).cloned()) else {
        return;
    };
    if !watch.target.is_codex {
        if hwnd as isize != watch.target.hwnd {
            watch.lose();
        }
        return;
    }
    if event == EVENT_OBJECT_FOCUS && watch.target.current() {
        let root = unsafe { GetAncestor(hwnd, GA_ROOT) } as isize;
        // 同一进程可能有主对话、快捷对话两个窗口，忽略另一个后台窗口。
        if root != 0 && root != watch.target.hwnd {
            return;
        }
        if let Ok(mut state) = watch.state.lock() {
            state.focus_changed(root == watch.target.hwnd);
        }
    } else if event == EVENT_OBJECT_FOCUS || hwnd as isize != watch.target.hwnd {
        watch.lose();
    }
}

pub struct Guard {
    watch: Arc<Watch>,
    hooks: Vec<HWINEVENTHOOK>,
    reader: Option<Reader>,
}

impl Guard {
    pub fn start(hwnd: isize) -> Self {
        let watch = Watch::new(Target::read(hwnd));
        let mut guard = Self {
            watch,
            hooks: Vec::new(),
            reader: None,
        };
        if !guard.watch.current() {
            guard.watch.lose();
            return guard;
        }
        for (event, pid) in [
            (EVENT_SYSTEM_FOREGROUND, 0),
            (EVENT_OBJECT_FOCUS, guard.watch.target.pid),
        ] {
            let hook = unsafe {
                SetWinEventHook(
                    event,
                    event,
                    null_mut(),
                    Some(changed),
                    pid,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                )
            };
            if hook.is_null() {
                guard.watch.lose();
                return guard;
            }
            WATCHES.with(|all| all.borrow_mut().insert(hook, guard.watch.clone()));
            guard.hooks.push(hook);
        }
        if guard.watch.target.is_codex {
            guard.reader = Reader::start(guard.watch.clone());
        }
        guard
    }

    pub fn session(&self) -> Session {
        Session {
            watch: self.watch.clone(),
            reader: self.reader.clone(),
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.watch.lose();
        for hook in self.hooks.drain(..) {
            WATCHES.with(|all| all.borrow_mut().remove(&hook));
            unsafe { UnhookWinEvent(hook) };
        }
    }
}

#[derive(Clone)]
pub struct Session {
    pub(super) watch: Arc<Watch>,
    pub(super) reader: Option<Reader>,
}

impl Session {
    pub fn target(&self) -> Target {
        self.watch.target.clone()
    }

    pub fn is_current(&self) -> bool {
        self.watch.current()
    }

    pub(super) fn probe(target: Target) -> Self {
        let watch = Watch::new(target);
        Self {
            reader: Reader::start(watch.clone()),
            watch,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_package_and_executable_must_match() {
        let family = "OpenAI.Codex_2p2nqsd0c76g0";
        assert!(is_codex("codex.EXE", family));
        assert!(is_codex("ChatGPT.exe", family));
        assert!(!is_codex("ChatGPT.exe", ""));
        assert!(!is_codex("Helper.exe", family));
    }

    #[test]
    fn one_delayed_focus_event_requires_recheck_and_a_second_is_final() {
        let mut state = State::Capturing;
        state.focus_changed(true);
        assert!(state.end_capture());
        assert_eq!(state, State::Active);
        state.focus_changed(true);
        assert_eq!(state, State::Lost);
        assert!(!state.end_capture());
        assert_eq!(state, State::Lost);
        let mut state = State::Capturing;
        state.focus_changed(true);
        state.focus_changed(true);
        assert!(!state.end_capture());
        assert_eq!(state, State::Lost);
    }
}
