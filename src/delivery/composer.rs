use super::focus::{Target, Watch};
use anyhow::{Result, ensure};
use std::sync::{
    Arc,
    mpsc::{self, Sender},
};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};
use windows::Win32::{
    System::{Com::*, Ole::*},
    UI::Accessibility::*,
};

const TIMEOUT: Duration = Duration::from_millis(1800);

#[derive(Clone, Debug, Default)]
pub(super) struct Focus {
    editor: Vec<i32>,
    body: Vec<i32>,
    pub empty: bool,
    pub selected: bool,
    pub recovered: bool,
}

impl Focus {
    fn matches(&self, other: &Self) -> bool {
        self.editor == other.editor && self.body == other.body
    }

    pub fn clean(&self) -> bool {
        self.empty && !self.selected && !self.recovered
    }

    fn same_clean_draft(&self, other: &Self) -> bool {
        self.clean() && self.matches(other) && other.clean()
    }
}

#[derive(Default)]
pub(super) struct Observation {
    pub focus: Focus,
    pub name_found: bool,
    pub remove_found: bool,
    pub busy: bool,
    pub failed: bool,
    pub other: bool,
    pub can_send: bool,
}

impl Observation {
    pub fn confirmed(&self) -> bool {
        self.name_found && self.remove_found && !self.busy && !self.failed
    }

    pub fn can_submit(&self) -> bool {
        self.confirmed() && self.focus.clean() && !self.other && self.can_send
    }

    pub fn submitted(&self) -> bool {
        !self.remove_found && !self.name_found && !self.busy && !self.failed && self.focus.empty
    }

    fn consider(&mut self, label: &str, button: bool, file: Option<&str>) -> Option<Action> {
        let name = label.trim();
        if name.is_empty() {
            return None;
        }
        self.name_found |= file.is_some_and(|f| name.eq_ignore_ascii_case(f));
        self.busy |= strip_prefix(name, "Uploading ").is_some()
            || name.starts_with("正在上传")
            || name.starts_with("上传中");
        self.failed |= matches!(
            name,
            "Retry upload" | "重试上传" | "重新上传" | "上传失败" | "Unable to upload file"
        );
        if !button {
            return None;
        }
        for prefix in ["Remove ", "移除", "删除"] {
            if let Some(rest) = strip_prefix(name, prefix) {
                let removed = rest.trim_matches([' ', '“', '”', '"', '「', '」']);
                if file.is_some_and(|f| removed.eq_ignore_ascii_case(f)) {
                    // 同名附件各有一个移除按钮，即使其中一个按钮不可用也不能自动发送。
                    self.other |= self.remove_found;
                    self.remove_found = true;
                    return Some(Action::Remove);
                }
                self.other = true;
            }
        }
        matches!(
            name,
            "发送" | "发送消息" | "发送提示" | "Send" | "Send message" | "Send prompt"
        )
        .then_some(Action::Send)
    }
}

fn strip_prefix<'a>(name: &'a str, prefix: &str) -> Option<&'a str> {
    let (head, rest) = name.split_at_checked(prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then_some(rest)
}

pub(super) struct Apartment;

impl Apartment {
    pub fn init() -> Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        Ok(Self)
    }

    pub fn automation(&self) -> Result<IUIAutomation2> {
        unsafe {
            let ui: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            ui.SetConnectionTimeout(TIMEOUT.as_millis() as u32)?;
            ui.SetTransactionTimeout(TIMEOUT.as_millis() as u32)?;
            Ok(ui)
        }
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn runtime_id(element: &IUIAutomationElement) -> Result<Vec<i32>> {
    struct RuntimeId(*mut SAFEARRAY);
    impl Drop for RuntimeId {
        fn drop(&mut self) {
            unsafe {
                let _ = SafeArrayDestroy(self.0);
            }
        }
    }
    unsafe {
        let raw = element.GetRuntimeId()?;
        ensure!(!raw.is_null(), "无法识别输入框。");
        let id = RuntimeId(raw);
        ensure!(
            SafeArrayGetDim(id.0) == 1 && SafeArrayGetElemsize(id.0) == 4,
            "输入框标识格式不正确。"
        );
        let lo = SafeArrayGetLBound(id.0, 1)?;
        let hi = SafeArrayGetUBound(id.0, 1)?;
        ensure!(hi >= lo && hi.abs_diff(lo) < 1024, "输入框标识长度不正确。");
        (lo..=hi)
            .map(|index| {
                let mut value: i32 = 0;
                SafeArrayGetElement(id.0, &index, (&raw mut value).cast())?;
                Ok(value)
            })
            .collect()
    }
}

fn has_selection(editor: &IUIAutomationElement) -> Result<bool> {
    unsafe {
        let Ok(pattern) = editor.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
        else {
            return Ok(true);
        };
        if pattern.SupportedTextSelection()? == SupportedTextSelection_None {
            return Ok(true);
        }
        let ranges = pattern.GetSelection()?;
        for i in 0..ranges.Length()? {
            let range = ranges.GetElement(i)?;
            if range.CompareEndpoints(
                TextPatternRangeEndpoint_Start,
                &range,
                TextPatternRangeEndpoint_End,
            )? != 0
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Action {
    Send,
    Remove,
}

#[derive(Default)]
struct Buttons {
    send: Vec<IUIAutomationElement>,
    remove: Vec<IUIAutomationElement>,
}

fn read_editor(
    ui: &IUIAutomation2,
    target: &Target,
) -> Result<Option<(Focus, IUIAutomationElement, IUIAutomationElement)>> {
    unsafe {
        let editor = ui.GetFocusedElement()?;
        if editor.CurrentProcessId()? as u32 != target.pid
            || editor.CurrentControlType()? != UIA_EditControlTypeId
            || !editor.CurrentHasKeyboardFocus()?.as_bool()
            || editor.CurrentIsPassword()?.as_bool()
            || !editor.CurrentIsEnabled()?.as_bool()
            || editor.CurrentIsOffscreen()?.as_bool()
            || editor.CurrentFrameworkId()? != "Chrome"
            || !editor
                .CurrentClassName()?
                .to_string()
                .split_whitespace()
                .any(|c| c == "ProseMirror")
        {
            return Ok(None);
        }
        let body = ui.RawViewWalker()?.GetParentElement(&editor)?;
        if !body
            .CurrentClassName()?
            .to_string()
            .contains("ComposerLayoutBody-")
        {
            return Ok(None);
        }
        let value: IUIAutomationValuePattern = editor.GetCurrentPatternAs(UIA_ValuePatternId)?;
        if value.CurrentIsReadOnly()?.as_bool() {
            return Ok(None);
        }
        let focus = Focus {
            editor: runtime_id(&editor)?,
            body: runtime_id(&body)?,
            selected: has_selection(&editor)?,
            empty: value.CurrentValue()?.to_string().trim().is_empty(),
            recovered: false,
        };
        Ok(Some((focus, editor, body)))
    }
}

fn read_once(
    ui: &IUIAutomation2,
    target: &Target,
    file: Option<&str>,
) -> Result<Option<(Observation, Buttons)>> {
    unsafe {
        let Some((focus, editor, body)) = read_editor(ui, target)? else {
            return Ok(None);
        };
        let mut state = Observation {
            focus,
            ..Default::default()
        };
        let mut buttons = Buttons::default();
        let nodes = body.FindAll(TreeScope_Descendants, &ui.CreateTrueCondition()?)?;
        for i in 0..nodes.Length()? {
            let item = nodes.GetElement(i)?;
            let kind = item.CurrentControlType()?;
            if kind == UIA_EditControlTypeId {
                continue;
            }
            state.busy |= kind == UIA_ProgressBarControlTypeId;
            if file.is_none()
                && item
                    .CurrentClassName()?
                    .to_string()
                    .to_ascii_lowercase()
                    .contains("composer-attachment")
            {
                state.other = true;
            }
            let button = kind == UIA_ButtonControlTypeId;
            if !button && kind != UIA_TextControlTypeId && kind != UIA_GroupControlTypeId {
                continue;
            }
            let Some(action) = state.consider(&item.CurrentName()?.to_string(), button, file)
            else {
                continue;
            };
            if item.CurrentIsEnabled()?.as_bool()
                && !item.CurrentIsOffscreen()?.as_bool()
                && item
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .is_ok()
            {
                match action {
                    Action::Remove => buttons.remove.push(item),
                    Action::Send => buttons.send.push(item),
                }
            }
        }
        if !target.current() || !editor.CurrentHasKeyboardFocus()?.as_bool() {
            return Ok(None);
        }
        state.focus.empty &= !state.other;
        state.can_send = buttons.send.len() == 1;
        Ok(Some((state, buttons)))
    }
}

fn read(ui: &IUIAutomation2, watch: &Watch, file: Option<&str>) -> Option<(Observation, Buttons)> {
    let started = Instant::now();
    if !watch.current() {
        return None;
    }
    let snapshot = match read_once(ui, &watch.target, file) {
        Ok(first) => first?,
        Err(_) => {
            // Chromium 刷新时旧节点会失效，只重读界面，绝不重试发送。
            sleep(Duration::from_millis(60));
            if !watch.current() || started.elapsed() >= TIMEOUT {
                return None;
            }
            let mut second = read_once(ui, &watch.target, file).ok()??;
            second.0.focus.recovered = true;
            second
        }
    };
    (started.elapsed() < TIMEOUT && watch.current()).then_some(snapshot)
}

fn capture(ui: &IUIAutomation2, watch: &Watch) -> Option<Focus> {
    let mut focus = read(ui, watch, None)?.0.focus;
    if watch.end_capture() {
        if focus.recovered || !focus.matches(&read(ui, watch, None)?.0.focus) {
            return None;
        }
        focus.recovered = true;
    }
    watch.current().then_some(focus)
}

enum Request {
    Original(Sender<Focus>),
    Observe(String, Sender<Observation>),
    Invoke(String, Action, Sender<Sender<()>>),
}

// UI Automation 的接口留在同一个 MTA 线程，消息只传值。读取超时后，工作线程不能自行执行操作。
#[derive(Clone)]
pub(super) struct Reader(Sender<Request>);

impl Reader {
    pub fn start(watch: Arc<Watch>) -> Option<Self> {
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("VoiceDrop.UIA".to_owned())
            .spawn(move || {
                let Ok(apartment) = Apartment::init() else {
                    return;
                };
                let Ok(ui) = apartment.automation() else {
                    return;
                };
                let Some(original) = capture(&ui, &watch) else {
                    return;
                };
                for request in rx {
                    if !watch.current() {
                        break;
                    }
                    match request {
                        Request::Original(reply) => {
                            let _ = reply.send(original.clone());
                        }
                        Request::Observe(name, reply) => {
                            if let Some((state, _)) = read(&ui, &watch, Some(&name))
                                && original.matches(&state.focus)
                            {
                                let _ = reply.send(state);
                            }
                        }
                        Request::Invoke(name, action, confirm) => {
                            let Some((state, buttons)) = read(&ui, &watch, Some(&name)) else {
                                continue;
                            };
                            if !original.matches(&state.focus)
                                || !state.confirmed()
                                || !state.focus.clean()
                            {
                                continue;
                            }
                            let choices = match action {
                                Action::Send if state.can_submit() && original.clean() => {
                                    buttons.send
                                }
                                Action::Remove => buttons.remove,
                                _ => continue,
                            };
                            let [item] = &choices[..] else { continue };
                            unsafe {
                                let Ok(pattern) = item
                                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(
                                        UIA_InvokePatternId,
                                    )
                                else {
                                    continue;
                                };
                                if !item.CurrentIsEnabled().is_ok_and(|b| b.as_bool()) {
                                    continue;
                                }
                                // 枚举附件和按钮期间，用户可能在原输入框内打字，焦点不会变化。
                                // 在申请最后一次授权前重读，超时或读取失败时不再尝试发送。
                                if matches!(action, Action::Send) {
                                    let Ok(Some((current, editor, _))) =
                                        read_editor(&ui, &watch.target)
                                    else {
                                        continue;
                                    };
                                    if !original.same_clean_draft(&current)
                                        || !editor
                                            .CurrentHasKeyboardFocus()
                                            .is_ok_and(|b| b.as_bool())
                                    {
                                        continue;
                                    }
                                }
                                let (approve, permission) = mpsc::channel();
                                if confirm.send(approve).is_ok()
                                    && permission.recv_timeout(TIMEOUT).is_ok()
                                    && watch.current()
                                    && super::keys_ready()
                                {
                                    // Invoke 返回错误也可能已提交，后续只观察草稿。
                                    let _ = pattern.Invoke();
                                }
                            }
                        }
                    }
                }
            })
            .ok()?;
        Some(Self(tx))
    }

    pub fn original(&self) -> Option<Focus> {
        let (tx, rx) = mpsc::channel();
        self.0.send(Request::Original(tx)).ok()?;
        rx.recv_timeout(TIMEOUT).ok()
    }

    pub fn observe(&self, name: &str) -> Option<Observation> {
        let (tx, rx) = mpsc::channel();
        self.0.send(Request::Observe(name.to_owned(), tx)).ok()?;
        rx.recv_timeout(TIMEOUT).ok()
    }

    pub fn invoke(&self, name: &str, action: Action, allowed: impl FnOnce() -> bool) -> bool {
        let (tx, rx) = mpsc::channel();
        self.0
            .send(Request::Invoke(name.to_owned(), action, tx))
            .is_ok()
            && rx
                .recv_timeout(TIMEOUT)
                .is_ok_and(|reply| allowed() && reply.send(()).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_automation_filters_without_touching_a_window() -> Result<()> {
        let apartment = Apartment::init()?;
        let ui = apartment.automation()?;
        unsafe {
            ui.CreateTrueCondition()?;
            ui.CreatePropertyCondition(UIA_ControlTypePropertyId, &UIA_EditControlTypeId.0.into())?;
        }
        Ok(())
    }

    #[test]
    fn empty_draft_requires_no_selection_and_uninterrupted_identification() {
        let mut obs = Observation::default();
        obs.focus.empty = true;
        obs.can_send = true;
        obs.consider("abc.ogg", false, Some("abc.ogg"));
        assert!(!obs.confirmed());
        obs.consider("删除“abc.ogg”", true, Some("abc.ogg"));
        assert!(obs.can_submit());
        obs.focus.recovered = true;
        assert!(!obs.can_submit());
        obs.focus.recovered = false;
        obs.focus.selected = true;
        assert!(!obs.can_submit());
        obs.focus.selected = false;
        obs.consider("Remove def.ogg", true, Some("abc.ogg"));
        assert!(obs.confirmed() && !obs.can_submit());
    }

    #[test]
    fn duplicate_attachment_names_require_manual_submission() {
        let mut obs = Observation::default();
        obs.focus.empty = true;
        obs.can_send = true;
        obs.consider("abc.ogg", false, Some("abc.ogg"));
        obs.consider("Remove abc.ogg", true, Some("abc.ogg"));
        assert!(obs.can_submit());
        obs.consider("移除「ABC.ogg」", true, Some("abc.ogg"));
        assert!(obs.confirmed() && !obs.can_submit());
    }

    #[test]
    fn final_send_check_rejects_edits_and_focus_changes_after_button_scan() {
        let original = Focus {
            editor: vec![1],
            body: vec![2],
            empty: true,
            ..Default::default()
        };
        let mut ready = Observation {
            focus: original.clone(),
            can_send: true,
            ..Default::default()
        };
        ready.consider("abc.ogg", false, Some("abc.ogg"));
        ready.consider("Remove abc.ogg", true, Some("abc.ogg"));
        assert!(ready.can_submit());
        assert!(original.same_clean_draft(&ready.focus));

        let mut current = ready.focus.clone();
        current.empty = false;
        assert!(!original.same_clean_draft(&current));
        current.empty = true;
        current.selected = true;
        assert!(!original.same_clean_draft(&current));
        current.selected = false;
        current.editor[0] += 1;
        assert!(!original.same_clean_draft(&current));
        current.editor = original.editor.clone();
        current.body[0] += 1;
        assert!(!original.same_clean_draft(&current));
    }

    #[test]
    fn remove_label_matches_whole_file_and_only_send_labels_are_accepted() {
        let mut obs = Observation::default();
        for label in ["移除「ABC.ogg」", "Remove \"AbC.ogg\"", "删除abc.ogg"] {
            assert!(matches!(
                obs.consider(label, true, Some("abc.ogg")),
                Some(Action::Remove)
            ));
        }
        for label in [
            "删除 abc.ogg.tmp",
            "发送到",
            "排队",
            "Queue",
            "Stop",
            "Send later",
            "未",
        ] {
            assert!(obs.consider(label, true, Some("abc.ogg")).is_none());
        }
        assert!(obs.consider("发送消息", false, None).is_none());
        assert!(matches!(
            obs.consider("Send message", true, None),
            Some(Action::Send)
        ));
    }

    #[test]
    fn incomplete_or_failed_upload_cannot_be_confirmed() {
        for label in [
            "正在上传",
            "上传中",
            "Uploading abc",
            "重试上传",
            "Unable to upload file",
        ] {
            let mut obs = Observation::default();
            obs.consider("abc", false, Some("abc"));
            obs.consider("Remove abc", true, Some("abc"));
            assert!(obs.confirmed());
            obs.consider(label, false, Some("abc"));
            assert!(!obs.confirmed());
        }
    }

    #[test]
    fn different_editor_or_body_is_never_a_match() {
        let mut a = Focus {
            editor: vec![1],
            body: vec![2],
            ..Default::default()
        };
        let b = a.clone();
        a.editor[0] += 1;
        assert!(!a.matches(&b));
        a.editor = b.editor.clone();
        a.body[0] += 1;
        assert!(!a.matches(&b));
    }
}
