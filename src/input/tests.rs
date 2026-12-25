use super::{Decision, Event, Handler, Shortcut, Signal::*, State, shortcut::*};
use std::cell::Cell;

fn shortcut(key: u32, modifiers: u32) -> Shortcut {
    Shortcut { key, modifiers }
}

fn state(key: u32, modifiers: u32) -> State {
    let mut state = State::new();
    state.configure(shortcut(key, modifiers), |_| false);
    state
}

const PASS: Decision = Decision(false, None);
const BLOCK: Decision = Decision(true, None);
const PRESS: Decision = Decision(true, Some(Pressed(42)));
const RELEASE: Decision = Decision(true, Some(Released));

fn step(state: &mut State, key: u32, down: bool) -> Decision {
    state.handle(Event { key, down }, || 42, |h| h == 42)
}

#[test]
fn manual_recording_allows_typing_and_keeps_escape_cancellation() {
    let mut s = state(0x20, 0);
    s.enabled = false;
    s.recording = true;
    assert_eq!(step(&mut s, 0x20, true), PASS);
    assert_eq!(step(&mut s, 0x20, false), PASS);
    assert_eq!(step(&mut s, 0x1b, true), Decision(true, Some(Cancelled)));
    s.recording = false;
    assert_eq!(step(&mut s, 0x1b, false), BLOCK);
    assert_eq!(step(&mut s, 0x1b, true), PASS);
}

#[test]
fn settings_compatible_with_json_string_enum_converter() {
    for (json, value) in [
        (r#"{"Key":93,"Modifiers":"None"}"#, Shortcut::default()),
        (
            r#"{"Key":5,"Modifiers":"Alt, Control, Shift, Win"}"#,
            shortcut(5, 15),
        ),
        (
            r#"{"Key":75,"Modifiers":"Control, Shift"}"#,
            shortcut(75, 6),
        ),
    ] {
        assert_eq!(serde_json::from_str::<Shortcut>(json).unwrap(), value);
        assert_eq!(serde_json::to_string(&value).unwrap(), json);
    }
    assert_eq!(
        serde_json::from_str::<Shortcut>(r#"{"Key":75,"Modifiers":6}"#).unwrap(),
        shortcut(75, 6)
    );
    for json in [
        r#"{"Key":-1}"#,
        r#"{"Key":13,"Modifiers":"Alt, Wrong"}"#,
        r#"{"Key":13,"Modifiers":null}"#,
    ] {
        assert!(serde_json::from_str::<Shortcut>(json).is_err());
    }
}

#[test]
fn validation_and_labels() {
    for key in [0x20, 0x41, 0x30, 0x60, 0xba, 0x0d, 8] {
        let key = shortcut(key, 0);
        assert!(key.validate().is_ok() && key.affects_typing());
    }
    assert!(shortcut(0x41, SHIFT).affects_typing());
    assert!(!shortcut(0x41, ALT | SHIFT).affects_typing());
    assert_eq!(Shortcut::default().display_name(), "菜单键");
    assert!(!Shortcut::default().affects_typing());
    assert_eq!(shortcut(0x7c, 0).display_name(), "F13");
    assert_eq!(
        shortcut(0x20, CTRL | SHIFT).display_name(),
        "Ctrl + Shift + 空格"
    );
    for key in [
        0, 1, 4, 7, 255, 256, 0xe7, 0xe5, 0x11, 0x1b, 0x3a, 0x5e, 0x88,
    ] {
        assert!(shortcut(key, 0).validate().is_err());
    }
    for (key, modifiers) in [
        (0xa5, ALT),
        (0x41, 16),
        (0x1b, CTRL | SHIFT),
        (0x56, CTRL),
        (0x4c, WIN),
        (9, ALT),
        (9, ALT | SHIFT),
        (9, WIN),
        (0x73, ALT),
        (0x2e, CTRL | ALT),
    ] {
        assert!(shortcut(key, modifiers).validate().is_err());
    }
}

#[test]
fn physical_keyboard_and_mouse_events() {
    for (message, vk, scan, flags, key, down) in [
        (0x100, 0x10, 0x2a, 0, 0xa0, true),
        (0x101, 0x10, 0x36, 0x80, 0xa1, false),
        (0x100, 0x11, 0x1d, 1, 0xa3, true),
        (0x104, 0x12, 0x38, 0, 0xa4, true),
        (0x105, 0x12, 0x38, 0xa1, 0xa5, false),
        (0x100, 0xa5, 0, 0, 0xa5, true),
    ] {
        assert_eq!(
            Event::keyboard(message, vk, scan, flags),
            Some(Event { key, down })
        );
    }
    for (vk, flags) in [(0x41, 0x10), (0x41, 2), (5, 0), (255, 0)] {
        assert!(Event::keyboard(0x100, vk, 0, flags).is_none());
    }
    assert!(Event::keyboard(0x102, 0x41, 0, 0).is_none());
    assert_eq!(
        Event::mouse(0x20b, 1 << 16, 0),
        Some(Event { key: 5, down: true })
    );
    assert_eq!(
        Event::mouse(0x20c, 2 << 16, 0),
        Some(Event {
            key: 6,
            down: false
        })
    );
    for (message, id, flags) in [(0x20b, 1, 1), (0x20c, 2, 2), (0x200, 1, 0), (0x20b, 3, 0)] {
        assert!(Event::mouse(message, id << 16, flags).is_none());
    }
}

#[test]
fn standalone_modifier_and_mouse_keys_are_distinct() {
    for (left, right) in [
        (0xa0, 0xa1),
        (0xa2, 0xa3),
        (0xa4, 0xa5),
        (0x5b, 0x5c),
        (5, 6),
    ] {
        assert_ne!(
            shortcut(left, 0).display_name(),
            shortcut(right, 0).display_name()
        );
        for (selected, other) in [(left, right), (right, left)] {
            assert!(shortcut(selected, 0).validate().is_ok());
            let mut s = state(selected, 0);
            assert_eq!(step(&mut s, other, true), PASS);
            assert_eq!(step(&mut s, other, false), PASS);
            assert_eq!(step(&mut s, selected, true), PRESS);
            assert_eq!(step(&mut s, selected, true), BLOCK);
            assert_eq!(step(&mut s, 0x41, true), PASS);
            assert_eq!(step(&mut s, 0x41, false), PASS);
            assert_eq!(step(&mut s, selected, false), RELEASE);
            assert_eq!(step(&mut s, selected, false), PASS);
            assert!(!s.needs_recovery());
        }
    }
}

#[test]
fn all_chord_release_orders() {
    for ctrl in [0xa2, 0xa3] {
        for shift in [0xa0, 0xa1] {
            for main in [0x4b, 5] {
                for order in [
                    [ctrl, shift, main],
                    [ctrl, main, shift],
                    [shift, ctrl, main],
                    [shift, main, ctrl],
                    [main, ctrl, shift],
                    [main, shift, ctrl],
                ] {
                    let mut s = state(main, CTRL | SHIFT);
                    assert_eq!(step(&mut s, ctrl, true), PASS);
                    assert_eq!(step(&mut s, shift, true), PASS);
                    assert_eq!(step(&mut s, main, true), PRESS);
                    assert_eq!(step(&mut s, main, true), BLOCK);
                    for (i, key) in order.into_iter().enumerate() {
                        assert_eq!(
                            step(&mut s, key, false),
                            Decision(key == main, (i == 0).then_some(Released))
                        );
                    }
                    assert!(!s.needs_recovery());
                }
            }
        }
    }
}

#[test]
fn toggle_waits_for_all_original_keys_to_be_released() {
    let mut s = state(0x4b, CTRL);
    for (key, down, expected) in [
        (0xa2, true, PASS),
        (0x4b, true, PRESS),
        (0x4b, false, RELEASE),
        (0x4b, true, PASS),
        (0x4b, false, PASS),
        (0xa2, false, PASS),
        (0xa3, true, PASS),
        (0x4b, true, PRESS),
        (0xa3, false, Decision(false, Some(Released))),
        (0xa3, true, PASS),
        (0x4b, true, BLOCK),
        (0x4b, false, BLOCK),
        (0x4b, true, PASS),
        (0x4b, false, PASS),
        (0xa3, false, PASS),
    ] {
        assert_eq!(step(&mut s, key, down), expected);
    }
    assert!(!s.needs_recovery());
}

#[test]
fn scope_checked_only_on_first_exact_press() {
    let mut s = state(0x20, ALT);
    let windows = Cell::new(0);
    let scopes = Cell::new(0);
    let allowed = Cell::new(false);
    let check = |s: &mut State, key, down| {
        s.handle(
            Event { key, down },
            || {
                windows.set(windows.get() + 1);
                42
            },
            |w| {
                scopes.set(scopes.get() + 1);
                allowed.get() && w == 42
            },
        )
    };
    for (key, down) in [
        (0x41, true),
        (0x41, false),
        (0x20, true),
        (0xa5, true),
        (0x20, true),
        (0x20, false),
        (0xa2, true),
        (0x20, true),
        (0x20, false),
        (0xa2, false),
    ] {
        assert_eq!(check(&mut s, key, down), PASS);
    }
    assert_eq!((windows.get(), scopes.get()), (0, 0));
    assert_eq!(check(&mut s, 0x20, true), PASS);
    allowed.set(true);
    assert_eq!(check(&mut s, 0x20, true), PASS);
    assert_eq!(check(&mut s, 0x20, false), PASS);
    assert_eq!(check(&mut s, 0x20, true), PRESS);
    allowed.set(false);
    s.enabled = false;
    assert_eq!(check(&mut s, 0x20, true), BLOCK);
    assert_eq!(check(&mut s, 0x20, false), RELEASE);
    assert_eq!(check(&mut s, 0xa5, false), PASS);
    assert_eq!(check(&mut s, 0xa4, true), PASS);
    assert_eq!(check(&mut s, 0x20, true), PASS);
    s.enabled = true;
    assert_eq!(check(&mut s, 0x20, true), PASS);
    assert_eq!(check(&mut s, 0x20, false), PASS);
    assert_eq!((windows.get(), scopes.get()), (2, 2));
    s.recording = true;
    assert_eq!(check(&mut s, 0x20, true), PRESS);
    assert_eq!((windows.get(), scopes.get()), (3, 2));
    let mut s = state(0x5d, 0);
    assert_eq!(
        s.handle(
            Event {
                key: 0x5d,
                down: true
            },
            || 0,
            |_| unreachable!()
        ),
        PASS
    );
}

#[test]
fn escape_owns_both_transitions_and_cancels_once() {
    let mut s = state(0xa5, 0);
    assert_eq!(step(&mut s, 0x1b, true), PASS);
    s.recording = true;
    assert_eq!(step(&mut s, 0x1b, true), PASS);
    assert_eq!(step(&mut s, 0x1b, false), PASS);
    assert_eq!(step(&mut s, 0xa5, true), PRESS);
    assert_eq!(step(&mut s, 0x1b, true), Decision(true, Some(Cancelled)));
    s.recording = false;
    assert_eq!(step(&mut s, 0x1b, true), BLOCK);
    assert_eq!(step(&mut s, 0x1b, false), BLOCK);
    assert_eq!(step(&mut s, 0xa5, false), BLOCK);
    assert_eq!(step(&mut s, 0x1b, true), PASS);
    assert_eq!(step(&mut s, 0x1b, false), PASS);
    s.recording = true;
    assert_eq!(step(&mut s, 0x1b, true), Decision(true, Some(Cancelled)));
    assert_eq!(step(&mut s, 0x1b, false), BLOCK);
}

#[test]
fn reset_and_reconfigure_preserve_unmatched_release() {
    let mut s = state(5, 0);
    assert_eq!(step(&mut s, 5, true), PRESS);
    s.recording = true;
    assert_eq!(s.reset(), Some(Interrupted));
    assert!(!s.needs_recovery());
    s.recording = false;
    assert_eq!(step(&mut s, 5, false), PASS);
    assert_eq!(step(&mut s, 5, true), PRESS);
    assert_eq!(
        s.configure(Shortcut::default(), |k| k == 0x5d),
        Some(Cancelled)
    );
    assert!(s.needs_mouse());
    assert_eq!(step(&mut s, 5, false), BLOCK);
    assert!(!s.needs_mouse());
    assert_eq!(step(&mut s, 0x5d, true), PASS);
    assert_eq!(step(&mut s, 0x5d, false), PASS);
    assert_eq!(step(&mut s, 0x5d, true), PRESS);
    assert_eq!(step(&mut s, 0x5d, false), RELEASE);
    assert_eq!(s.reset(), None);
}

#[test]
fn stale_and_extra_modifiers() {
    let mut s = state(0x41, CTRL);
    assert_eq!(step(&mut s, 0xa2, true), PASS);
    assert!(s.needs_recovery());
    assert_eq!(s.reset(), None);
    assert_eq!(step(&mut s, 0x41, true), PASS);
    assert_eq!(step(&mut s, 0x41, false), PASS);
    assert_eq!(step(&mut s, 0xa2, true), PASS);
    assert_eq!(step(&mut s, 0x41, true), PRESS);
    assert_eq!(step(&mut s, 0xa3, true), PASS);
    assert_eq!(step(&mut s, 0xa3, false), PASS);
    assert_eq!(step(&mut s, 0xa2, false), Decision(false, Some(Released)));
    assert_eq!(step(&mut s, 0x41, false), BLOCK);
    assert!(!s.needs_recovery());
}

#[test]
fn binding_with_no_previous_config_and_keyboard_or_mouse_chords() {
    for main in [0x4b, 5, 6, 0x5d] {
        let mut s = State::new();
        s.enabled = false;
        s.set_binding(Some(42));
        assert!(s.needs_mouse());
        assert_eq!(step(&mut s, 0xa2, true), BLOCK);
        assert_eq!(step(&mut s, 0xa1, true), BLOCK);
        let candidate = shortcut(main, CTRL | SHIFT);
        assert_eq!(
            step(&mut s, main, true),
            Decision(true, Some(Bound(Some(candidate))))
        );
        assert_eq!(s.configure(candidate, |_| false), None);
        s.enabled = true;
        assert_eq!(step(&mut s, main, true), BLOCK);
        assert_eq!(step(&mut s, main, false), BLOCK);
        assert_eq!(step(&mut s, 0xa1, false), BLOCK);
        assert_eq!(step(&mut s, 0xa2, false), BLOCK);
        assert!(!s.needs_recovery());
        assert_eq!(s.needs_mouse(), matches!(main, 5 | 6));
    }
}

#[test]
fn binding_modifier_escape_and_focus_loss() {
    let mut s = state(0xa3, 0);
    s.set_binding(Some(42));
    assert_eq!(step(&mut s, 0xa3, true), BLOCK);
    assert_eq!(
        step(&mut s, 0xa3, false),
        Decision(true, Some(Bound(Some(shortcut(0xa3, 0)))))
    );
    s.set_binding(Some(42));
    assert_eq!(step(&mut s, 0xa0, true), BLOCK);
    assert_eq!(step(&mut s, 0x1b, true), Decision(true, Some(Bound(None))));
    assert_eq!(step(&mut s, 0x1b, false), BLOCK);
    assert_eq!(step(&mut s, 0xa0, false), BLOCK);
    s.set_binding(Some(7));
    assert_eq!(step(&mut s, 0x41, true), Decision(false, Some(Bound(None))));
    assert_eq!(step(&mut s, 0x41, false), PASS);
    assert!(!s.needs_recovery());
    assert_eq!(step(&mut s, 0xa3, true), PRESS);
}

#[test]
fn expired_modifier_does_not_interrupt_toggle_recording() {
    let mut s = state(0x5d, 0);
    assert_eq!(step(&mut s, 0x5d, true), PRESS);
    s.recording = true;
    assert_eq!(step(&mut s, 0x5d, false), RELEASE);
    let mut handler = Handler {
        state: s,
        multi: super::multi::MultiState::new(),
        callback: Box::new(|signal| panic!("意外的快捷键信号 {signal:?}")),
        applies: Box::new(|_| true),
        recovery: None,
    };
    assert_eq!(step(&mut handler.state, 0xa0, true), PASS);
    handler.publish(None);
    let start = handler.recovery.unwrap();
    let expiry = start + std::time::Duration::from_secs(300);
    handler.tick(expiry, |key| key == 0xa0);
    assert_eq!(handler.recovery, Some(expiry));
    assert_eq!(step(&mut handler.state, 0x5d, true), PASS);
    assert_eq!(step(&mut handler.state, 0x5d, false), PASS);
    assert_eq!(step(&mut handler.state, 0xa0, false), PASS);
    assert_eq!(step(&mut handler.state, 0x5d, true), PRESS);
}

#[test]
fn timeout_keeps_active_shortcut_and_binding_protections() {
    let mut s = state(5, 0);
    assert_eq!(step(&mut s, 5, true), PRESS);
    s.recording = true;
    assert_eq!(s.recover(|_| false), Some(Interrupted));
    assert!(!s.needs_recovery());
    s.recording = false;
    s.set_binding(Some(42));
    assert_eq!(step(&mut s, 0xa0, true), BLOCK);
    assert_eq!(s.recover(|_| false), Some(Bound(None)));
    assert!(!s.needs_recovery());
}

#[test]
fn recovery_timer_only_runs_while_keys_are_down() {
    let mut handler = Handler {
        state: state(5, 0),
        multi: super::multi::MultiState::new(),
        callback: Box::new(|_| ()),
        applies: Box::new(|_| true),
        recovery: None,
    };
    for (down, expected) in [(true, true), (true, true), (false, false)] {
        let Decision(_, signal) = step(&mut handler.state, 5, down);
        handler.publish(signal);
        assert_eq!(handler.recovery.is_some(), expected);
    }
}
