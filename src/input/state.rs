use super::{Shortcut, Signal, shortcut::modifier};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Event {
    pub key: u32,
    pub down: bool,
}

impl Event {
    pub fn keyboard(message: u32, key: u32, scan: u32, flags: u32) -> Option<Self> {
        if flags & (LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED) != 0 || !(8..=254).contains(&key) {
            return None;
        }
        let down = match message {
            WM_KEYDOWN | WM_SYSKEYDOWN => true,
            WM_KEYUP | WM_SYSKEYUP => false,
            _ => return None,
        };
        let extended = u32::from(flags & LLKHF_EXTENDED != 0);
        let key = match key {
            0x10 => 0xa0 + u32::from(scan & 0xff == 0x36),
            0x11 => 0xa2 + extended,
            0x12 => 0xa4 + extended,
            _ => key,
        };
        Some(Self { key, down })
    }

    pub fn mouse(message: u32, data: u32, flags: u32) -> Option<Self> {
        if flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED) != 0
            || !matches!(message, WM_XBUTTONDOWN | WM_XBUTTONUP)
        {
            return None;
        }
        let key = match data >> 16 {
            1 => 5,
            2 => 6,
            _ => return None,
        };
        Some(Self {
            key,
            down: message == WM_XBUTTONDOWN,
        })
    }
}

// 左右各用四位。组合匹配时合并，松开时区分最初按下的那一侧。
pub(super) fn side_of(key: u32) -> u32 {
    modifier(key)
        << if matches!(key, 0xa1 | 0xa3 | 0xa5 | 0x5c) {
            4
        } else {
            0
        }
}

struct Binding {
    window: isize,
    modifier_key: u32,
}

#[derive(Default)]
struct Keys {
    held_sides: u32,
    required_sides: u32,
    bound_sides: u32,
    suppressed_key: u32,
    main_down: bool,
    active: bool,
    waiting: bool,
    escape_down: bool,
    escape_suppressed: bool,
}

impl Keys {
    fn held(&self) -> u32 {
        (self.held_sides | (self.held_sides >> 4)) & 15
    }
}

#[derive(Default)]
pub(super) struct State {
    shortcut: Option<Shortcut>,
    binding: Option<Binding>,
    keys: Keys,
    pub enabled: bool,
    pub recording: bool,
}

#[derive(Debug, PartialEq)]
pub(super) struct Decision(pub bool, pub Option<Signal>);

impl State {
    pub fn new() -> Self {
        Self {
            enabled: true,
            ..Self::default()
        }
    }

    pub fn binding_active(&self) -> bool {
        self.binding.is_some()
    }

    pub fn needs_mouse(&self) -> bool {
        self.binding.is_some()
            || self.shortcut.is_some_and(|s| s.is_mouse())
            || matches!(self.keys.suppressed_key, 5 | 6)
    }

    pub fn needs_recovery(&self) -> bool {
        let k = &self.keys;
        k.held_sides != 0 || k.main_down || k.escape_down || k.waiting || k.suppressed_key != 0
    }

    pub fn configure(
        &mut self,
        shortcut: Shortcut,
        is_down: impl Fn(u32) -> bool,
    ) -> Option<Signal> {
        if self.shortcut == Some(shortcut) {
            return None;
        }
        self.shortcut = Some(shortcut);
        let k = &mut self.keys;
        let cancelled = k.active;
        k.active = false;
        k.waiting = false;
        self.sync_keys(shortcut, is_down);
        cancelled.then_some(Signal::Cancelled)
    }

    fn sync_keys(&mut self, shortcut: Shortcut, is_down: impl Fn(u32) -> bool) {
        let k = &mut self.keys;
        // 已拦下的按键不会出现在异步键态里，仍要拦下对应的松开事件。
        k.held_sides = k.bound_sides;
        for key in [0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0x5b, 0x5c] {
            if is_down(key) || k.suppressed_key == key {
                k.held_sides |= side_of(key);
            }
        }
        k.main_down = is_down(shortcut.key)
            || k.suppressed_key == shortcut.key
            || k.bound_sides & side_of(shortcut.key) != 0;
        k.escape_down = k.escape_suppressed || is_down(0x1b);
    }

    pub fn recover(&mut self, is_down: impl Fn(u32) -> bool) -> Option<Signal> {
        // 单击切换后快捷键已经松开，其他按键超时只需重新核对键态。
        if self.keys.active || self.binding.is_some() {
            return self.reset();
        }
        self.keys = Keys::default();
        if let Some(shortcut) = self.shortcut {
            self.sync_keys(shortcut, is_down);
        }
        None
    }

    pub fn set_binding(&mut self, window: Option<isize>) {
        self.binding = window.map(|window| Binding {
            window,
            modifier_key: 0,
        });
    }

    pub fn reset(&mut self) -> Option<Signal> {
        self.keys = Keys::default();
        if self.binding.take().is_some() {
            Some(Signal::Bound(None))
        } else {
            self.recording.then_some(Signal::Interrupted)
        }
    }

    pub fn handle(
        &mut self,
        event: Event,
        foreground: impl Fn() -> isize,
        applies: impl Fn(isize) -> bool,
    ) -> Decision {
        let Event { key, down } = event;
        let lost = self
            .binding
            .as_ref()
            .is_some_and(|b| b.window != foreground());
        if lost {
            self.binding = None;
        }
        let cancelled = lost.then_some(Signal::Bound(None));
        let k = &mut self.keys;
        if key == 0x1b {
            if k.escape_down == down {
                return Decision(k.escape_suppressed, cancelled);
            }
            k.escape_down = down;
            if !down {
                return Decision(std::mem::take(&mut k.escape_suppressed), cancelled);
            }
            if self.binding.take().is_some() {
                k.escape_suppressed = true;
                return Decision(true, Some(Signal::Bound(None)));
            }
            // 手动录音期间可以单独保留 Esc 取消，无需重新启用已暂停或限定范围的快捷键。
            if self.recording {
                k.escape_suppressed = true;
                k.active = false;
                return Decision(true, Some(Signal::Cancelled));
            }
            return Decision(false, cancelled);
        }

        let main = self.shortcut.is_some_and(|s| s.key == key);
        let side = side_of(key);
        let suppressed = k.suppressed_key == key || k.bound_sides & side != 0;
        if !main && !suppressed && side == 0 && self.binding.is_none() {
            return Decision(false, cancelled);
        }

        let before = k.held_sides;
        let modifiers = k.held();
        let repeat = (main && k.main_down) || before & side != 0;
        if main {
            k.main_down = down;
        }
        if down {
            k.held_sides |= side;
        } else {
            k.held_sides &= !side;
            k.bound_sides &= !side;
            if k.suppressed_key == key {
                k.suppressed_key = 0;
            }
            if !k.main_down && self.shortcut.is_some_and(|s| k.held() & s.modifiers == 0) {
                k.waiting = false;
            }
            // 录入时松开最后按下的修饰键，可将它设为主键。
            if self.binding.as_ref().is_some_and(|b| b.modifier_key == key) {
                self.binding = None;
                let shortcut = Shortcut {
                    key,
                    modifiers: k.held(),
                };
                return Decision(true, Some(Signal::Bound(Some(shortcut))));
            }
            if k.active && (main || k.required_sides & side != 0) {
                k.active = false;
                return Decision(suppressed, Some(Signal::Released));
            }
            return Decision(suppressed, cancelled);
        }

        if suppressed || repeat || lost || k.suppressed_key != 0 {
            return Decision(suppressed, cancelled);
        }
        if let Some(binding) = &mut self.binding {
            if side != 0 {
                binding.modifier_key = key;
                k.bound_sides |= side;
                return Decision(true, None);
            }
            self.binding = None;
            k.suppressed_key = key;
            return Decision(true, Some(Signal::Bound(Some(Shortcut { key, modifiers }))));
        }
        // 只在完整组合首次按下时判断范围。切换窗口或暂停不改变本次松开的归属。
        if !main
            || !self.enabled
            || k.waiting
            || k.bound_sides != 0
            || self.shortcut.is_none_or(|s| s.modifiers != modifiers)
        {
            return Decision(false, None);
        }
        let window = foreground();
        if window == 0 || (!self.recording && !applies(window)) {
            return Decision(false, None);
        }
        k.required_sides = before;
        k.suppressed_key = key;
        k.active = true;
        k.waiting = true;
        Decision(true, Some(Signal::Pressed(window)))
    }
}
