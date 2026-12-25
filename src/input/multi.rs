//! 多场景全局热键匹配器：与主热键 `State` 并行运行，互不干扰。
//! 规则：
//! - 修饰键已按住时按下主键才触发，忽略系统自动重复；只有本次组合的主键按下/松开会被吞掉，
//!   修饰键自身的松开始终放行给系统，避免修饰键卡死。
//! - Hold 模式下 `RecordStudio` / `RecordMix` 按住触发、松开结束；Toggle 模式按下触发一次。
//! - `PauseAll` 在快捷键暂停监听时依然生效（否则无法恢复）；`Marker` / `Restart` / `Reroute` 仅在录音中生效。

use std::collections::BTreeSet;

use super::state::{Decision, Event, side_of};
use super::{Shortcut, Signal};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HotkeyAction {
    RecordStudio,
    RecordMix,
    CopyLast,
    PauseAll,
    Marker,
    Restart,
    Reroute,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TriggerKind {
    HoldOrToggle,
    PressOnly,
}

struct BindingSlot {
    action: HotkeyAction,
    shortcut: Shortcut,
    kind: TriggerKind,
    active: bool,
    suppressed_key: u32,
    required_sides: u32,
    waiting: bool,
}

pub(super) struct MultiState {
    slots: Vec<BindingSlot>,
    hold: bool,
    held_sides: u32,
    down_keys: BTreeSet<u32>,
    pub enabled: bool,
    pub recording: bool,
    pub binding: bool,
}

impl Default for MultiState {
    fn default() -> Self {
        Self::new()
    }
}

impl MultiState {
    pub fn new() -> Self {
        Self {
            slots: Vec::new(),
            hold: true,
            held_sides: 0,
            down_keys: BTreeSet::new(),
            enabled: true,
            recording: false,
            binding: false,
        }
    }

    pub fn configure(
        &mut self,
        bindings: Vec<(HotkeyAction, Shortcut)>,
        hold: bool,
        main: &Shortcut,
    ) {
        self.slots = bindings
            .into_iter()
            .filter(|(_, s)| *s != *main)
            .map(|(action, shortcut)| {
                let kind = match action {
                    HotkeyAction::RecordStudio | HotkeyAction::RecordMix => {
                        TriggerKind::HoldOrToggle
                    }
                    _ => TriggerKind::PressOnly,
                };
                BindingSlot {
                    action,
                    shortcut,
                    kind,
                    active: false,
                    suppressed_key: 0,
                    required_sides: 0,
                    waiting: false,
                }
            })
            .collect();
        self.hold = hold;
        self.reset();
    }

    pub fn needs_mouse(&self) -> bool {
        self.slots.iter().any(|s| s.shortcut.is_mouse())
            || self.slots.iter().any(|s| matches!(s.suppressed_key, 5 | 6))
    }

    pub fn needs_recovery(&self) -> bool {
        !self.down_keys.is_empty() || self.slots.iter().any(|s| s.active || s.suppressed_key != 0)
    }

    pub fn reset(&mut self) {
        self.held_sides = 0;
        self.down_keys.clear();
        for slot in &mut self.slots {
            slot.active = false;
            slot.suppressed_key = 0;
            slot.required_sides = 0;
            slot.waiting = false;
        }
    }

    pub fn recover(&mut self, is_down: impl Fn(u32) -> bool) {
        self.reset();
        for key in [0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0x5b, 0x5c] {
            if is_down(key) {
                self.held_sides |= side_of(key);
            }
        }
    }

    pub fn handle(
        &mut self,
        event: Event,
        foreground: impl Fn() -> isize,
        applies: impl Fn(isize) -> bool,
    ) -> Decision {
        let Event { key, down } = event;
        if key == 0x1b {
            return Decision(false, None);
        }
        let side = side_of(key);

        if self.binding {
            if down {
                self.held_sides |= side;
                self.down_keys.insert(key);
            } else {
                self.held_sides &= !side;
                self.down_keys.remove(&key);
            }
            return Decision(false, None);
        }

        if !down {
            self.held_sides &= !side;
            self.down_keys.remove(&key);
            let mut suppress = false;
            let mut signal = None;
            for slot in &mut self.slots {
                if slot.suppressed_key == key {
                    slot.suppressed_key = 0;
                    suppress = true;
                }
                let released_combo =
                    key == slot.shortcut.key || (side != 0 && slot.required_sides & side != 0);
                if slot.waiting && released_combo {
                    slot.waiting = false;
                    slot.required_sides = 0;
                }
                if slot.active && released_combo {
                    slot.active = false;
                    slot.required_sides = 0;
                    if slot.kind == TriggerKind::HoldOrToggle && self.hold {
                        signal = Some(Signal::Action {
                            action: slot.action,
                            pressed: false,
                            window: 0,
                        });
                    }
                }
            }
            return Decision(suppress, signal);
        }

        let repeat = !self.down_keys.insert(key);
        if side != 0 {
            self.held_sides |= side;
        }
        let modifiers = (self.held_sides | (self.held_sides >> 4)) & 15;
        if repeat {
            let suppress = self.slots.iter().any(|s| s.suppressed_key == key);
            return Decision(suppress, None);
        }

        let window = foreground();
        for i in 0..self.slots.len() {
            if self.slots[i].shortcut.key != key
                || self.slots[i].shortcut.modifiers != modifiers
                || self.slots[i].waiting
            {
                continue;
            }
            let permitted = match self.slots[i].action {
                HotkeyAction::PauseAll => true,
                HotkeyAction::CopyLast => {
                    self.enabled && !self.recording && window != 0 && applies(window)
                }
                HotkeyAction::Marker | HotkeyAction::Restart | HotkeyAction::Reroute => {
                    self.enabled && self.recording
                }
                HotkeyAction::RecordStudio | HotkeyAction::RecordMix => {
                    self.enabled && !self.recording && window != 0 && applies(window)
                }
            };
            if !permitted {
                continue;
            }
            let slot = &mut self.slots[i];
            slot.waiting = true;
            slot.required_sides = side_set_for(self.held_sides, modifiers);
            if slot.kind == TriggerKind::HoldOrToggle && self.hold {
                slot.active = true;
            }
            slot.suppressed_key = key;
            return Decision(
                true,
                Some(Signal::Action {
                    action: slot.action,
                    pressed: true,
                    window,
                }),
            );
        }
        Decision(false, None)
    }
}

fn side_set_for(held_sides: u32, modifiers: u32) -> u32 {
    let mut out = 0;
    for bit in [1u32, 2, 4, 8] {
        if modifiers & bit != 0 {
            if held_sides & bit != 0 {
                out |= bit;
            }
            if held_sides & (bit << 4) != 0 {
                out |= bit << 4;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(k: u32, down: bool) -> Event {
        Event { key: k, down }
    }

    fn cfg(pairs: Vec<(HotkeyAction, Shortcut)>, hold: bool) -> MultiState {
        let main = Shortcut {
            key: 0x5d,
            modifiers: 0,
        };
        let mut m = MultiState::new();
        m.configure(pairs, hold, &main);
        m
    }

    fn press(m: &mut MultiState, k: u32) -> Vec<Signal> {
        collect(m, key(k, true))
    }

    fn release(m: &mut MultiState, k: u32) -> Vec<Signal> {
        collect(m, key(k, false))
    }

    fn collect(m: &mut MultiState, e: Event) -> Vec<Signal> {
        let mut out = Vec::new();
        let d = m.handle(e, || 42, |_| true);
        if let Some(s) = d.1 {
            out.push(s);
        }
        out
    }

    #[test]
    fn studio_hold_fires_on_press_and_release_and_ignores_auto_repeat() {
        let mut m = cfg(
            vec![(
                HotkeyAction::RecordStudio,
                Shortcut {
                    key: 0x4b,
                    modifiers: 2,
                },
            )],
            true,
        );
        assert!(press(&mut m, 0xa2).is_empty()); // Ctrl down
        assert!(press(&mut m, 0x4b).contains(&Signal::Action {
            action: HotkeyAction::RecordStudio,
            pressed: true,
            window: 42
        }));
        assert!(press(&mut m, 0x4b).is_empty()); // auto-repeat suppressed
        let rel_mod = collect(&mut m, key(0xa2, false));
        assert_eq!(rel_mod.len(), 1);
        assert!(
            rel_mod[0]
                == (Signal::Action {
                    action: HotkeyAction::RecordStudio,
                    pressed: false,
                    window: 0
                })
        );
        // 修饰键松开不吞键
        let mut m2 = cfg(
            vec![(
                HotkeyAction::RecordStudio,
                Shortcut {
                    key: 0x4b,
                    modifiers: 2,
                },
            )],
            true,
        );
        press(&mut m2, 0xa2);
        press(&mut m2, 0x4b);
        let d = m2.handle(key(0xa2, false), || 42, |_| true);
        assert!(!d.0, "修饰键松开不能吞掉，否则 Ctrl 卡死");
        assert!(d.1.is_some());
    }

    #[test]
    fn toggle_mode_fires_only_once_per_press() {
        let mut m = cfg(
            vec![(
                HotkeyAction::RecordMix,
                Shortcut {
                    key: 0x4d,
                    modifiers: 1,
                },
            )],
            false,
        );
        press(&mut m, 0xa4);
        assert_eq!(press(&mut m, 0x4d).len(), 1);
        // 主键松开即释放一次触发周期，下一次独立按下可再次触发。
        release(&mut m, 0x4d);
        assert_eq!(press(&mut m, 0x4d).len(), 1);
        release(&mut m, 0x4d);
        release(&mut m, 0xa4);
        press(&mut m, 0xa4);
        assert_eq!(press(&mut m, 0x4d).len(), 1);
    }

    #[test]
    fn pause_all_works_while_disabled_and_marker_only_while_recording() {
        let mut m = cfg(
            vec![
                (
                    HotkeyAction::PauseAll,
                    Shortcut {
                        key: 0x50,
                        modifiers: 8,
                    },
                ),
                (
                    HotkeyAction::Marker,
                    Shortcut {
                        key: 0x77,
                        modifiers: 0,
                    },
                ),
            ],
            true,
        );
        m.enabled = false;
        assert!(
            press(&mut m, 0x77).is_empty(),
            "未录音时 F8 不触发标记也不吞键"
        );
        release(&mut m, 0x77);
        press(&mut m, 0x5b);
        let (d_pause, sig) = {
            let d = m.handle(key(0x50, true), || 42, |_| true);
            (d.0, d.1)
        };
        assert!(d_pause);
        assert_eq!(
            sig,
            Some(Signal::Action {
                action: HotkeyAction::PauseAll,
                pressed: true,
                window: 42
            })
        );
        release(&mut m, 0x50);
        release(&mut m, 0x5b);
        m.enabled = true;
        m.recording = true;
        assert_eq!(press(&mut m, 0x77).len(), 1);
    }

    #[test]
    fn copy_last_respects_recording_and_scope_but_pause_all_does_not() {
        let mut m = cfg(
            vec![(
                HotkeyAction::CopyLast,
                Shortcut {
                    key: 0x43,
                    modifiers: 2,
                },
            )],
            true,
        );
        let d_out = m.handle(key(0x43, true), || 0, |_| true);
        assert!(d_out.1.is_none());
        release(&mut m, 0x43);
        m.recording = true;
        press(&mut m, 0xa2);
        assert!(press(&mut m, 0x43).is_empty());
        release(&mut m, 0x43);
        m.recording = false;
        assert_eq!(press(&mut m, 0x43).len(), 1);
    }

    #[test]
    fn main_hotkey_binding_is_skipped_and_binding_mode_disables_multi() {
        let main = Shortcut {
            key: 0x5d,
            modifiers: 0,
        };
        let mut m = MultiState::new();
        m.configure(vec![(HotkeyAction::CopyLast, main)], true, &main);
        assert!(press(&mut m, 0x5d).is_empty(), "与主热键重复的配置必须忽略");

        let mut m = cfg(
            vec![(
                HotkeyAction::CopyLast,
                Shortcut {
                    key: 0x43,
                    modifiers: 2,
                },
            )],
            true,
        );
        m.binding = true;
        press(&mut m, 0xa2);
        assert!(press(&mut m, 0x43).is_empty());
        m.binding = false;
        release(&mut m, 0x43);
        release(&mut m, 0xa2);
        press(&mut m, 0xa2);
        assert_eq!(press(&mut m, 0x43).len(), 1);
    }

    #[test]
    fn mouse_side_button_shortcut_needs_mouse_hook_and_suppresses_until_release() {
        let mut m = cfg(
            vec![(
                HotkeyAction::Reroute,
                Shortcut {
                    key: 5,
                    modifiers: 0,
                },
            )],
            true,
        );
        assert!(m.needs_mouse());
        m.recording = true;
        let d = m.handle(key(5, true), || 42, |_| true);
        assert!(d.0);
        assert_eq!(
            d.1,
            Some(Signal::Action {
                action: HotkeyAction::Reroute,
                pressed: true,
                window: 42
            })
        );
        assert!(m.handle(key(5, true), || 42, |_| true).1.is_none());
        assert!(m.handle(key(5, false), || 42, |_| true).0);
        assert!(m.needs_mouse(), "绑定了鼠标侧键快捷键时必须保留鼠标钩子");
        m.configure(
            Vec::new(),
            true,
            &Shortcut {
                key: 0x5d,
                modifiers: 0,
            },
        );
        assert!(!m.needs_mouse(), "解绑鼠标侧键快捷键后应允许释放鼠标钩子");
    }

    #[test]
    fn recover_rebuilds_held_modifiers_and_clears_stuck_active() {
        let mut m = cfg(
            vec![(
                HotkeyAction::RecordStudio,
                Shortcut {
                    key: 0x4b,
                    modifiers: 2,
                },
            )],
            true,
        );
        press(&mut m, 0xa2);
        press(&mut m, 0x4b);
        assert!(m.needs_recovery());
        m.recover(|k| k == 0xa2);
        assert!(!m.slots[0].active);
        assert!(m.handle(key(0x4b, true), || 42, |_| true).1.is_some());
    }
}
