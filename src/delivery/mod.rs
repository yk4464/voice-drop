mod clipboard;
mod composer;
pub mod drag;
mod focus;
mod probe;
pub mod profiles;
pub mod strategy;

use anyhow::{Context, Result};
use clipboard::Clipboard;
use composer::{Action, Focus, Observation, Reader};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

pub use clipboard::{contains, sequence as clipboard_sequence};
pub use focus::{Guard, Session, Target};
pub use probe::probe;
pub use strategy::{DeliveryRoute, choose_route};

/// 按目标应用与投递模式执行投递：Codex 走专用 UIA 管线，其它应用按策略执行并安全回退复制。
pub fn deliver_routed(
    file: &Path,
    session: Option<Session>,
    mode: crate::model::CodexMode,
    strategy: crate::config::DeliveryStrategy,
    interrupted: &std::sync::Arc<AtomicBool>,
    expected: u32,
) -> Result<DeliveryResult> {
    let codex_target = session.as_ref().is_some_and(|s| s.target().is_codex);
    let route = choose_route(codex_target, mode, strategy);
    strategy::execute(route, file, session, interrupted, expected)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryStatus {
    Copied,
    Attached,
    Unconfirmed,
    SubmitRequested,
    Submitted,
    Failed,
}

use DeliveryStatus::*;

#[derive(Debug)]
pub struct DeliveryResult {
    pub status: DeliveryStatus,
    pub message: String,
    pub clipboard_restored: bool,
    pub restore_error: Option<String>,
}

fn outcome(status: DeliveryStatus, message: &str) -> DeliveryResult {
    DeliveryResult {
        status,
        message: message.to_owned(),
        clipboard_restored: false,
        restore_error: None,
    }
}

fn clipboard_changed() -> DeliveryResult {
    outcome(Failed, "剪贴板已变化，录音已保留")
}

fn copied(current: bool, message: &str) -> DeliveryResult {
    if current {
        outcome(Copied, message)
    } else {
        clipboard_changed()
    }
}

fn keys_ready() -> bool {
    [
        VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, VK_V, VK_LBUTTON, VK_RBUTTON,
    ]
    .iter()
    .all(|&vk| unsafe { GetAsyncKeyState(vk.into()) } >= 0)
}

fn key(vk: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                ..Default::default()
            },
        },
    }
}

fn paste(clip: &Clipboard, safe: impl FnOnce() -> bool) -> bool {
    let keys = [
        key(VK_CONTROL, false),
        key(VK_V, false),
        key(VK_V, true),
        key(VK_CONTROL, true),
    ];
    if !keys_ready() || !clip.current() || !safe() {
        return false;
    }
    unsafe {
        let size = size_of::<INPUT>() as i32;
        let count = SendInput(4, keys.as_ptr(), size);
        if (1..4).contains(&count) {
            // 只释放成功按下的键，绝不重发 Ctrl+V。
            let release = if count == 2 { &keys[2..] } else { &keys[3..] };
            SendInput(release.len() as u32, release.as_ptr(), size);
        }
        count == 4
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Mode {
    Attach,
    AutoSend,
    Probe,
}

pub fn deliver(
    file: &Path,
    session: Option<Session>,
    auto_send: bool,
    interrupted: &AtomicBool,
    expected: u32,
) -> Result<DeliveryResult> {
    let mode = if auto_send {
        Mode::AutoSend
    } else {
        Mode::Attach
    };
    run(file, session.as_ref(), mode, interrupted, expected)
}

fn run(
    file: &Path,
    session: Option<&Session>,
    mode: Mode,
    interrupted: &AtomicBool,
    expected: u32,
) -> Result<DeliveryResult> {
    let name = file
        .file_name()
        .context("录音文件名为空。")?
        .to_string_lossy();
    let safe =
        || !interrupted.load(Ordering::Acquire) && session.is_some_and(|s| s.watch.current());
    let reader = session.and_then(|s| s.reader.as_ref());
    let original = reader.and_then(Reader::original);
    let before = if original.is_some() && safe() {
        reader.and_then(|r| r.observe(&name))
    } else {
        None
    };
    if before
        .as_ref()
        .is_some_and(|b| b.remove_found || b.name_found)
    {
        return Ok(outcome(Unconfirmed, "同名附件已在草稿中，请检查"));
    }

    let fallback = match (&original, &before) {
        (None, _) => Some(if safe() {
            "未识别输入框，已复制"
        } else if session.is_some_and(|s| s.watch.target.is_codex) {
            "焦点已变化，已复制"
        } else {
            "文件已复制"
        }),
        (_, None) => Some(if safe() {
            "未确认原输入框，已复制"
        } else {
            "焦点已变化，已复制"
        }),
        (Some(o), Some(b)) if o.selected || b.focus.selected => Some("输入框有选区，已复制"),
        _ => {
            for _ in 0..25 {
                if keys_ready() || !safe() {
                    break;
                }
                sleep(Duration::from_millis(40));
            }
            if !safe() {
                Some("焦点已变化，已复制")
            } else if !keys_ready() {
                Some("按键未松开，已复制")
            } else {
                None
            }
        }
    };
    if mode == Mode::Probe
        && (fallback.is_some()
            || !safe()
            || !original.as_ref().is_some_and(Focus::clean)
            || !before
                .as_ref()
                .is_some_and(|b| b.focus.clean() && !b.busy && !b.failed))
    {
        return Ok(outcome(Failed, "测试仅允许使用聚焦的空白对话框"));
    }
    if interrupted.load(Ordering::Acquire) {
        return Ok(outcome(Failed, "录音已保留，可从托盘复制"));
    }
    let mut clip = match Clipboard::copy(file, expected, fallback.is_none(), interrupted)? {
        clipboard::CopyResult::Written(clip) => clip,
        clipboard::CopyResult::Skipped(reason) => return Ok(outcome(Failed, reason)),
    };
    if let (None, Some(reader), Some(original), Some(before)) = (fallback, reader, original, before)
    {
        let draft = Draft {
            reader,
            original,
            before,
            name: &name,
            mode,
        };
        let mut result = draft.attach(&mut clip, safe);
        if mode == Mode::Probe && !result.clipboard_restored {
            result.clipboard_restored = clip.restore()?;
        }
        return Ok(result);
    }
    Ok(copied(clip.current(), fallback.unwrap_or("文件已复制")))
}

struct Draft<'a> {
    reader: &'a Reader,
    original: Focus,
    before: Observation,
    name: &'a str,
    mode: Mode,
}

impl Draft<'_> {
    fn attach(&self, clip: &mut Clipboard, safe: impl Fn() -> bool) -> DeliveryResult {
        let current = self.reader.observe(self.name);
        if !clip.current() {
            return clipboard_changed();
        }
        let Some(current) = current.filter(|now| {
            safe()
                && !now.focus.selected
                && !now.name_found
                && !now.remove_found
                && (self.mode != Mode::Probe || (now.focus.clean() && !now.busy && !now.failed))
        }) else {
            return copied(clip.current(), "已复制，请手动粘贴");
        };
        if !paste(clip, &safe) {
            return copied(clip.current(), "已复制，请手动粘贴");
        }

        let mut clean = self.original.clean() && self.before.focus.clean() && current.focus.clean();
        let mut stable = 0;
        let started = Instant::now();
        while safe() && started.elapsed() < Duration::from_secs(5) {
            sleep(Duration::from_millis(110));
            let Some(current) = self.reader.observe(self.name) else {
                break;
            };
            if !safe() || current.failed {
                break;
            }
            clean &= current.focus.clean();
            stable = if current.confirmed() { stable + 1 } else { 0 };
            if stable < 2 {
                continue;
            }
            let restore = clip.restore();
            let mut result = if self.mode != Mode::AutoSend {
                outcome(Attached, "附件已就绪")
            } else if clean && current.can_submit() && safe() {
                self.submit(safe)
            } else {
                outcome(Attached, "请手动发送")
            };
            match restore {
                Ok(restored) => result.clipboard_restored = restored,
                Err(error) => {
                    result.message.push_str("，剪贴板还原失败");
                    result.restore_error = Some(format!("{error:#}"));
                }
            }
            return result;
        }
        outcome(Unconfirmed, "未确认附件，请检查草稿")
    }

    fn submit(&self, safe: impl Fn() -> bool) -> DeliveryResult {
        if !self
            .reader
            .invoke(self.name, Action::Send, || safe() && keys_ready())
        {
            return outcome(Attached, "附件已就绪，请手动发送");
        }
        for _ in 0..12 {
            if !safe() {
                break;
            }
            sleep(Duration::from_millis(150));
            if self
                .reader
                .observe(self.name)
                .is_some_and(|state| state.submitted())
                && safe()
            {
                return outcome(Submitted, "已提交");
            }
        }
        outcome(SubmitRequested, "提交状态未知，请检查对话")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_clipboard_never_prompts_to_paste_or_completes_delivery() {
        let message = "已复制，请手动粘贴";
        assert_eq!(copied(true, message).status, Copied);
        let changed = copied(false, message);
        assert_eq!(changed.status, Failed);
        assert!(!changed.message.contains("已复制") && !changed.message.contains("粘贴"));
    }

    #[test]
    fn interrupted_or_unknown_copy_does_not_start_a_clipboard_write() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let absent = dir.path().join("没有投递的录音.wav");
        // 此路径不存在。如尝试创建剪贴板文件对象，检查会直接返回文件错误。
        let interrupted = deliver(&absent, None, false, &AtomicBool::new(true), 1)?;
        assert_eq!(interrupted.status, Failed);
        let unknown = deliver(&absent, None, false, &AtomicBool::new(false), 0)?;
        assert_eq!(unknown.status, Failed);
        assert!(!unknown.clipboard_restored);
        Ok(())
    }
}
