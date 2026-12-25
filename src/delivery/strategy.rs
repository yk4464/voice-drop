//! 多目标投递策略编排：内置预设/自定义规则决定策略后，按优先级执行并安全回退到剪贴板复制。
//! 安全底线：
//! - 绝不盲目发送用户已有草稿：只有确认是本次粘贴的文件名出现在目标界面（VoiceDrop 文件名全局唯一），
//!   才进入确认发送流程；发送优先 UIA 按钮 Invoke，其次仅在输入框无其它文字时按回车。
//! - 任何失败、焦点变化、超时或锁屏中断都保留音频文件，并在剪贴板序号未被用户改动时恢复或保留文件。

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_RETURN;
use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

use super::{
    DeliveryResult, DeliveryStatus, Session, clipboard, drag, key, keys_ready, outcome, paste,
};
use crate::config::DeliveryStrategy;
use crate::model::CodexMode;

const UIA_TIMEOUT_MS: u32 = 900;

struct Mta;
impl Mta {
    fn init() -> Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .context("无法初始化本地界面识别组件。")?;
        Ok(Self)
    }
    fn ui(&self) -> Result<IUIAutomation2> {
        unsafe {
            let ui: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            ui.SetConnectionTimeout(UIA_TIMEOUT_MS)?;
            ui.SetTransactionTimeout(UIA_TIMEOUT_MS)?;
            Ok(ui)
        }
    }
}
impl Drop for Mta {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryRoute {
    CodexUia { auto_send: bool },
    UiAttachGeneric { auto_send: bool },
    ClipboardPaste { auto_send: bool },
    DragDrop { auto_send: bool },
    CopyOnly,
}

/// 纯决策函数：把应用规则与本次模式映射到具体投递通道。
pub fn choose_route(is_codex: bool, mode: CodexMode, strategy: DeliveryStrategy) -> DeliveryRoute {
    if mode == CodexMode::CopyOnly || strategy == DeliveryStrategy::CopyOnly {
        return DeliveryRoute::CopyOnly;
    }
    let auto_send = mode == CodexMode::Send;
    match strategy {
        DeliveryStrategy::CopyOnly => DeliveryRoute::CopyOnly,
        DeliveryStrategy::UiAttach if is_codex => DeliveryRoute::CodexUia { auto_send },
        DeliveryStrategy::UiAttach => DeliveryRoute::UiAttachGeneric { auto_send },
        DeliveryStrategy::DragDrop => DeliveryRoute::DragDrop { auto_send },
        DeliveryStrategy::ClipboardPaste => DeliveryRoute::ClipboardPaste { auto_send },
        DeliveryStrategy::Auto => {
            if is_codex {
                DeliveryRoute::CodexUia { auto_send }
            } else {
                DeliveryRoute::ClipboardPaste { auto_send }
            }
        }
    }
}

pub fn execute(
    route: DeliveryRoute,
    file: &Path,
    session: Option<Session>,
    interrupted: &Arc<AtomicBool>,
    expected: u32,
) -> Result<DeliveryResult> {
    match route {
        DeliveryRoute::CodexUia { auto_send } => {
            super::deliver(file, session, auto_send, interrupted, expected)
        }
        DeliveryRoute::CopyOnly => copy_only(file, interrupted, expected, "文件已复制"),
        DeliveryRoute::ClipboardPaste { auto_send }
        | DeliveryRoute::UiAttachGeneric { auto_send } => {
            let prefer_editor = matches!(route, DeliveryRoute::UiAttachGeneric { .. });
            paste_route(
                file,
                session,
                interrupted,
                expected,
                auto_send,
                prefer_editor,
            )
        }
        DeliveryRoute::DragDrop { auto_send } => {
            drag_route(file, session, interrupted, expected, auto_send)
        }
    }
}

pub fn copy_only(
    file: &Path,
    interrupted: &AtomicBool,
    expected: u32,
    message: &str,
) -> Result<DeliveryResult> {
    match clipboard::Clipboard::copy(file, expected, false, interrupted)? {
        clipboard::CopyResult::Written(clip) => {
            if clip.current() {
                Ok(outcome(DeliveryStatus::Copied, message))
            } else {
                Ok(outcome(DeliveryStatus::Failed, "剪贴板已变化，录音已保留"))
            }
        }
        clipboard::CopyResult::Skipped(reason) => Ok(outcome(DeliveryStatus::Failed, reason)),
    }
}

fn window_editor(
    ui: &IUIAutomation2,
    target_pid: u32,
    hwnd: isize,
) -> Option<IUIAutomationElement> {
    unsafe {
        let root = ui
            .ElementFromHandle(windows::Win32::Foundation::HWND(hwnd as *mut _))
            .ok()?;
        let cond = ui
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &UIA_EditControlTypeId.0.into())
            .ok()?;
        let found = root
            .FindAll(
                windows::Win32::UI::Accessibility::TreeScope_Descendants,
                &cond,
            )
            .ok();
        let mut best: Option<IUIAutomationElement> = None;
        if let Some(array) = found {
            let len = array.Length().ok().unwrap_or(0).min(40);
            for i in 0..len {
                let Ok(el) = array.GetElement(i) else {
                    continue;
                };
                if editor_usable(&el, target_pid) {
                    best = Some(el);
                    break;
                }
            }
        }
        // 优先当前持有键盘焦点的输入框
        if let Ok(focused) = ui.GetFocusedElement()
            && editor_usable(&focused, target_pid)
        {
            return Some(focused);
        }
        best
    }
}

unsafe fn editor_usable(el: &IUIAutomationElement, target_pid: u32) -> bool {
    unsafe {
        if el.CurrentProcessId().unwrap_or_default() != target_pid as i32 {
            return false;
        }
        if !el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(false) {
            return false;
        }
        if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(true) {
            return false;
        }
        if el.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(true) {
            return false;
        }
        matches!(
            el.CurrentControlType(),
            Ok(ct) if ct == UIA_EditControlTypeId || ct == UIA_DocumentControlTypeId
        )
    }
}

unsafe fn editor_value(el: &IUIAutomationElement) -> Option<String> {
    unsafe {
        let pattern: IUIAutomationValuePattern = el.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
        if pattern.CurrentIsReadOnly().ok()?.as_bool() {
            return None;
        }
        Some(pattern.CurrentValue().ok()?.to_string())
    }
}

/// 在窗口后代树里寻找文件名或全局唯一 ID（文件名片段），上限 400 个节点以防超大 UI 树卡顿。
unsafe fn tree_contains(ui: &IUIAutomation2, hwnd: isize, needle: &str) -> bool {
    if needle.is_empty() || hwnd == 0 {
        return false;
    }
    let hwnd_w = HWND(hwnd as *mut _);
    // 绝不回退到桌面根节点：窗口句柄失效时必须放弃搜索，避免在其它应用窗口里误判附件已到位。
    let Ok(root) = (unsafe { ui.ElementFromHandle(hwnd_w) }) else {
        return false;
    };
    unsafe {
        if root.CurrentProcessId().unwrap_or(0) <= 0 {
            return false;
        }
        let cond = match ui.CreateTrueCondition() {
            Ok(c) => c,
            Err(_) => return false,
        };
        let Ok(items) = root.FindAll(TreeScope_Descendants, &cond) else {
            return false;
        };
        let count = items.Length().unwrap_or(0).min(400);
        let lower = needle.to_lowercase();
        for i in 0..count {
            let Ok(el) = items.GetElement(i) else {
                continue;
            };
            if let Ok(name) = el.CurrentName()
                && name.to_string().to_lowercase().contains(&lower)
            {
                return true;
            }
            if let Some(val) = editor_value(&el)
                && val.to_lowercase().contains(&lower)
            {
                return true;
            }
        }
    }
    false
}

unsafe fn find_send_button(
    ui: &IUIAutomation2,
    hwnd: isize,
    pid: u32,
) -> Option<IUIAutomationElement> {
    unsafe {
        let root = ui.ElementFromHandle(HWND(hwnd as *mut _)).ok()?;
        let cond = ui.CreateTrueCondition().ok()?;
        let items = root.FindAll(TreeScope_Descendants, &cond).ok()?;
        let count = items.Length().ok()?.min(500);
        for i in 0..count {
            let el = items.GetElement(i).ok()?;
            if el.CurrentProcessId().unwrap_or_default() != pid as i32 {
                continue;
            }
            let ct = el.CurrentControlType().ok()?;
            if ct != UIA_ButtonControlTypeId {
                continue;
            }
            if !el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(false)
                || el.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(true)
            {
                continue;
            }
            let name = el.CurrentName().map(|n| n.to_string()).unwrap_or_default();
            let name = name.trim();
            let is_send = matches!(
                name,
                "发送" | "发送消息" | "发送语音" | "Send" | "Send message" | "Send now"
            ) || (name.starts_with("发送") && name.chars().count() <= 8);
            if is_send
                && el
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .is_ok()
            {
                return Some(el);
            }
        }
    }
    None
}

fn press_enter() -> bool {
    let inputs = [key(VK_RETURN, false), key(VK_RETURN, true)];
    let count = unsafe {
        windows_sys::Win32::UI::Input::KeyboardAndMouse::SendInput(
            2,
            inputs.as_ptr(),
            size_of_val(&inputs) as i32,
        )
    };
    count == 2
}

fn paste_route(
    file: &Path,
    session: Option<Session>,
    interrupted: &Arc<AtomicBool>,
    expected: u32,
    auto_send: bool,
    prefer_editor: bool,
) -> Result<DeliveryResult> {
    let Some(session) = session else {
        return copy_only(
            file,
            interrupted,
            expected,
            "未识别目标窗口，已复制文件到剪贴板",
        );
    };
    let hwnd = session.target().hwnd();
    let pid = session.target().pid();
    let safe = || !interrupted.load(Ordering::Acquire) && session.watch.current();

    if !safe() {
        return copy_only(
            file,
            interrupted,
            expected,
            "目标窗口焦点已变化，已复制文件到剪贴板",
        );
    }
    // 先等待用户松开录音热键，避免组合键残留污染 Ctrl+V。
    let mut waited = 0;
    while !keys_ready() && waited < 1500 && safe() {
        sleep(Duration::from_millis(40));
        waited += 40;
    }
    if !safe() {
        return copy_only(
            file,
            interrupted,
            expected,
            "焦点已变化，已复制文件到剪贴板",
        );
    }
    if !keys_ready() {
        return copy_only(
            file,
            interrupted,
            expected,
            "按键未松开，已复制文件到剪贴板",
        );
    }

    let mta = Mta::init()?;
    let ui = mta.ui()?;
    let name = file
        .file_name()
        .context("录音文件名为空。")?
        .to_string_lossy()
        .to_string();
    let stem = file
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();

    let editor = window_editor(&ui, pid, hwnd);
    if prefer_editor && editor.is_none() {
        // 规则要求 UI 附件注入但找不到编辑框 → 安全回退剪贴板。
        return copy_only(
            file,
            interrupted,
            expected,
            "未找到目标输入框，已复制文件到剪贴板",
        );
    }

    let mut clip = match clipboard::Clipboard::copy(file, expected, true, interrupted)? {
        clipboard::CopyResult::Written(c) => c,
        clipboard::CopyResult::Skipped(reason) => {
            return Ok(outcome(DeliveryStatus::Failed, reason));
        }
    };

    if !safe() || (unsafe { GetForegroundWindow() } as isize) != hwnd {
        if clip.restore()? {
            return Ok(outcome(
                DeliveryStatus::Failed,
                "焦点已变化，已保留原剪贴板与录音",
            ));
        }
        return Ok(outcome(DeliveryStatus::Failed, "焦点已变化，录音已保留"));
    }

    if !paste(&clip, safe) {
        if clip.restore()? {
            return Ok(outcome(
                DeliveryStatus::Failed,
                "未能发送粘贴按键，已恢复原剪贴板，录音已保留",
            ));
        }
        return Ok(outcome(
            DeliveryStatus::Unconfirmed,
            "粘贴状态不明，录音已保留",
        ));
    }

    // 粘贴后轮询确认附件文件名出现在目标窗口（使用全局唯一的文件名/无扩展名 ID 匹配）。
    let deadline = Instant::now() + Duration::from_millis(2400);
    let mut confirmed = false;
    while Instant::now() < deadline {
        if !safe() {
            if clip.current() && clip.restore()? {
                return Ok(outcome(
                    DeliveryStatus::Unconfirmed,
                    "焦点已变化，已恢复原剪贴板与录音",
                ));
            }
            return Ok(outcome(
                DeliveryStatus::Unconfirmed,
                "焦点已变化，文件可能已粘贴，请检查目标窗口",
            ));
        }
        sleep(Duration::from_millis(120));
        if unsafe { tree_contains(&ui, hwnd, &name) }
            || (!stem.is_empty() && stem.len() >= 20 && unsafe { tree_contains(&ui, hwnd, &stem) })
        {
            confirmed = true;
            break;
        }
    }

    if !confirmed {
        // 安全回退：若剪贴板仍是我们写入的文件，保留文件供用户 Ctrl+V；提示清晰原因。
        return Ok(copied_with_fallback(
            &mut clip,
            "未确认目标应用已接收附件，已复制文件到剪贴板，可手动粘贴",
        ));
    }

    if !auto_send {
        let restored = clip.restore().unwrap_or(false);
        let mut res = outcome(DeliveryStatus::Attached, "附件已粘贴到目标应用");
        res.clipboard_restored = restored;
        return Ok(res);
    }

    // auto_send：仅在确认本次附件已到位的前提下请求发送。
    let mut sent = false;
    if let Some(btn) = unsafe { find_send_button(&ui, hwnd, pid) } {
        unsafe {
            if let Ok(invoke) =
                btn.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
            {
                sent = invoke.Invoke().is_ok();
            }
        }
    }
    if !sent {
        let current_value = window_editor(&ui, pid, hwnd)
            .and_then(|el| unsafe { editor_value(&el) })
            .unwrap_or_default();
        // 只有输入框为空或仅包含本文件名时才允许回车发送，绝不发出用户草稿文字。
        let clean_for_enter = current_value.trim().is_empty()
            || current_value.trim() == name
            || (stem.len() >= 20 && current_value.trim() == stem);
        if clean_for_enter && safe() && (unsafe { GetForegroundWindow() } as isize) == hwnd {
            sent = press_enter();
        }
    }

    if !sent {
        let restored = clip.restore().unwrap_or(false);
        let mut res = outcome(
            DeliveryStatus::Attached,
            "附件已粘贴，输入框含其它内容或无法定位发送键，请手动发送",
        );
        res.clipboard_restored = restored;
        return Ok(res);
    }

    // 最多观察 1.8 秒确认附件从输入区消失。
    let submit_deadline = Instant::now() + Duration::from_millis(1800);
    let mut submitted = false;
    while Instant::now() < submit_deadline {
        sleep(Duration::from_millis(150));
        if !safe() {
            break;
        }
        let still_there = unsafe { tree_contains(&ui, hwnd, &name) };
        let value = window_editor(&ui, pid, hwnd)
            .and_then(|el| unsafe { editor_value(&el) })
            .unwrap_or_default();
        if !still_there && (value.trim().is_empty() || !value.contains(&name)) {
            submitted = true;
            break;
        }
    }
    let restored = clip.restore().unwrap_or(false);
    let mut res = if submitted {
        outcome(DeliveryStatus::Submitted, "已发送")
    } else {
        outcome(
            DeliveryStatus::SubmitRequested,
            "已请求发送，提交状态请确认",
        )
    };
    res.clipboard_restored = restored;
    if !res.clipboard_restored {
        res.message.push_str("（原剪贴板已保留或已变化）");
    }
    Ok(res)
}

fn copied_with_fallback(clip: &mut clipboard::Clipboard, msg: &str) -> DeliveryResult {
    // clip 仍在剪贴板时不做 restore，把文件留给用户手动粘贴。
    let _ = clip;
    outcome(DeliveryStatus::Copied, msg)
}

fn drag_route(
    file: &Path,
    session: Option<Session>,
    interrupted: &Arc<AtomicBool>,
    expected: u32,
    auto_send: bool,
) -> Result<DeliveryResult> {
    let Some(session) = session else {
        return copy_only(
            file,
            interrupted,
            expected,
            "未识别目标窗口，已复制文件到剪贴板",
        );
    };
    if !session.is_current() || interrupted.load(Ordering::Acquire) {
        return copy_only(
            file,
            interrupted,
            expected,
            "焦点已变化，已复制文件到剪贴板",
        );
    }
    let hwnd = session.target().hwnd();
    let flag = interrupted.clone();
    let s2 = session.clone();
    let safe = Arc::new(move || !flag.load(Ordering::Acquire) && s2.watch.current());
    match drag::drag_drop_file(file, hwnd, safe) {
        Ok(drag::DragResult::Dropped) => {
            if auto_send {
                // 拖拽落盘不自动按回车，避免误发草稿；提示用户确认发送。
                Ok(outcome(
                    DeliveryStatus::Attached,
                    "文件已拖入目标窗口，请确认附件后发送",
                ))
            } else {
                Ok(outcome(DeliveryStatus::Attached, "文件已拖入目标窗口"))
            }
        }
        Ok(drag::DragResult::Cancelled) => copy_only(
            file,
            interrupted,
            expected,
            "拖拽已取消或目标未接收，已复制文件到剪贴板",
        ),
        Ok(drag::DragResult::Rejected) | Err(_) => copy_only(
            file,
            interrupted,
            expected,
            "目标窗口不支持拖拽接收，已复制文件到剪贴板",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choose_route_prioritizes_copy_only_and_codex_uia() {
        assert_eq!(
            choose_route(true, CodexMode::Send, DeliveryStrategy::UiAttach),
            DeliveryRoute::CodexUia { auto_send: true }
        );
        assert_eq!(
            choose_route(true, CodexMode::CopyOnly, DeliveryStrategy::UiAttach),
            DeliveryRoute::CopyOnly
        );
        assert_eq!(
            choose_route(false, CodexMode::Attach, DeliveryStrategy::Auto),
            DeliveryRoute::ClipboardPaste { auto_send: false }
        );
        assert_eq!(
            choose_route(false, CodexMode::CopyOnly, DeliveryStrategy::DragDrop),
            DeliveryRoute::CopyOnly
        );
        assert_eq!(
            choose_route(false, CodexMode::Attach, DeliveryStrategy::UiAttach),
            DeliveryRoute::UiAttachGeneric { auto_send: false }
        );
        assert_eq!(
            choose_route(true, CodexMode::Attach, DeliveryStrategy::DragDrop),
            DeliveryRoute::DragDrop { auto_send: false }
        );
    }
}
