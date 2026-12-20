use super::composer::{Action, Apartment};
use super::{Clipboard, DeliveryStatus, Mode, Session, Target, clipboard, contains, run};
use anyhow::{Result, ensure};
use std::path::{Path, absolute};
use std::sync::atomic::AtomicBool;
use std::thread::sleep;
use std::time::{Duration, Instant};
use windows::Win32::{Foundation::HWND, System::Variant::VARIANT, UI::Accessibility::*};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, IsWindowVisible,
};

pub fn probe(args: &[String]) -> Result<i32> {
    match args {
        [command] if command == "inspect" => {
            let apartment = Apartment::init()?;
            let ui = apartment.automation()?;
            let targets = windows()?;
            println!("Codex 窗口 {}", targets.len());
            for target in &targets {
                inspect(&ui, target)?;
            }
            Ok(i32::from(targets.is_empty()))
        }
        [command, file] if command == "clipboard" => {
            let path = absolute(file)?;
            let mut copy =
                match Clipboard::copy(&path, clipboard::sequence(), true, &AtomicBool::new(false))?
                {
                    clipboard::CopyResult::Written(copy) => copy,
                    clipboard::CopyResult::Skipped(reason) => {
                        anyhow::bail!("剪贴板测试已停止。{reason}")
                    }
                };
            let matches = contains(&path).map(|found| found && copy.current());
            let restored = copy.restore()?;
            let matches = matches?;
            println!("CF_HDROP 与磁盘文件一致={matches}，还原剪贴板={restored}");
            Ok(i32::from(!matches || !restored))
        }
        [command, file] if command == "paste" || command == "check" => {
            let path = absolute(file)?;
            let name = test_name(&path)?;
            let apartment = Apartment::init()?;
            let ui = apartment.automation()?;
            if command == "paste" {
                ensure!(path.is_file(), "测试录音文件不存在。");
                return paste(&ui, &path, name);
            }
            let mut inspected = false;
            for target in windows()? {
                match count_copies(&ui, &target, name)? {
                    Some(0) => inspected = true,
                    Some(_) => return Ok(6),
                    None => {}
                }
            }
            Ok(if inspected { 0 } else { 6 })
        }
        _ => {
            eprintln!(
                "用法：inspect | clipboard <录音路径> | paste <测试音频路径> | check <测试音频路径>"
            );
            Ok(2)
        }
    }
}

fn test_name(path: &Path) -> Result<&str> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    ensure!(
        name.starts_with("VoiceDrop-Test-"),
        "仅接受 VoiceDrop-Test- 开头的合成测试文件。"
    );
    Ok(name)
}

fn windows() -> Result<Vec<Target>> {
    unsafe extern "system" fn collect(
        hwnd: windows_sys::Win32::Foundation::HWND,
        data: isize,
    ) -> i32 {
        if unsafe { IsWindowVisible(hwnd) } != 0 {
            let target = Target::read(hwnd as isize);
            if target.is_codex {
                unsafe { &mut *(data as *mut Vec<Target>) }.push(target);
            }
        }
        1
    }
    let mut windows = Vec::new();
    if unsafe { EnumWindows(Some(collect), (&raw mut windows) as isize) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(windows)
}

fn editors(ui: &IUIAutomation2, target: &Target) -> Result<IUIAutomationElementArray> {
    unsafe {
        let root = ui.ElementFromHandle(HWND(target.hwnd as _))?;
        let edit = ui.CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &VARIANT::from(UIA_EditControlTypeId.0),
        )?;
        Ok(root.FindAll(TreeScope_Descendants, &edit)?)
    }
}

fn describe(item: &IUIAutomationElement) -> Result<()> {
    unsafe {
        println!(
            "类型={} class={:.160} id={:.60} focus={} enabled={} framework={} bounds={:?}",
            item.CurrentControlType()?.0,
            item.CurrentClassName()?,
            item.CurrentAutomationId()?,
            item.CurrentHasKeyboardFocus()?.as_bool(),
            item.CurrentIsEnabled()?.as_bool(),
            item.CurrentFrameworkId()?,
            item.CurrentBoundingRectangle()?
        );
    }
    Ok(())
}

fn inspect(ui: &IUIAutomation2, target: &Target) -> Result<()> {
    println!(
        "应用 {} / {}，前台={}",
        target.executable,
        target.family,
        target.current()
    );
    let started = Instant::now();
    let fields = editors(ui, target)?;
    unsafe {
        let len = fields.Length()?;
        println!(
            "编辑框 {len}，读取耗时 {} ms",
            started.elapsed().as_millis()
        );
        for i in 0..len.min(8) {
            let mut node = fields.GetElement(i)?;
            describe(&node)?;
            if node.CurrentIsOffscreen()?.as_bool() {
                continue;
            }
            for depth in 1..=7 {
                let Ok(parent) = ui.RawViewWalker()?.GetParentElement(&node) else {
                    break;
                };
                if parent.CurrentControlType()? == UIA_DocumentControlTypeId {
                    break;
                }
                print!("  {depth}  ");
                describe(&parent)?;
                if depth == 1 {
                    let controls =
                        parent.FindAll(TreeScope_Descendants, &ui.CreateTrueCondition()?)?;
                    for i in 0..controls.Length()? {
                        let control = controls.GetElement(i)?;
                        let kind = control.CurrentControlType()?;
                        if kind == UIA_TextControlTypeId || kind == UIA_EditControlTypeId {
                            continue;
                        }
                        let mut label = String::new();
                        if kind == UIA_ButtonControlTypeId {
                            let name = control.CurrentName()?.to_string();
                            if name.chars().count() <= 36
                                && [
                                    "发送", "添加", "附加", "听写", "切换", "停止", "语音", "开始",
                                    "提交", "取消", "模型", "正在", "Send", "Stop", "Add",
                                    "Attach", "Dictate", "Submit", "Queue", "Steer", "排队",
                                    "引导", "跟进", "移除", "删除", "Remove", "录制", "更多", "+",
                                ]
                                .iter()
                                .any(|s| name.starts_with(s))
                            {
                                label = name;
                            }
                        }
                        println!(
                            "    {} {:.50} enabled={} offscreen={} {label}",
                            kind.0,
                            control.CurrentClassName()?,
                            control.CurrentIsEnabled()?.as_bool(),
                            control.CurrentIsOffscreen()?.as_bool()
                        );
                    }
                }
                let bounds = parent.CurrentBoundingRectangle()?;
                if bounds.bottom - bounds.top > 500 {
                    break;
                }
                node = parent;
            }
        }
        if target.current()
            && let Ok(focused) = ui.GetFocusedElement()
        {
            print!("键盘焦点 ");
            describe(&focused)?;
        }
    }
    Ok(())
}

fn count_copies(ui: &IUIAutomation2, target: &Target, name: &str) -> Result<Option<usize>> {
    let fields = editors(ui, target)?;
    let mut bodies = 0;
    let mut files = 0;
    let name = name.to_lowercase();
    unsafe {
        for i in 0..fields.Length()? {
            let field = fields.GetElement(i)?;
            let parent = ui.RawViewWalker()?.GetParentElement(&field)?;
            if !parent
                .CurrentClassName()?
                .to_string()
                .contains("ComposerLayoutBody-")
            {
                continue;
            }
            bodies += 1;
            let controls = parent.FindAll(TreeScope_Descendants, &ui.CreateTrueCondition()?)?;
            for j in 0..controls.Length()? {
                let item = controls.GetElement(j)?;
                if item.CurrentControlType()? != UIA_EditControlTypeId
                    && item
                        .CurrentName()?
                        .to_string()
                        .to_lowercase()
                        .contains(&name)
                {
                    files += 1;
                }
            }
        }
    }
    println!("可检查的对话框={bodies}，匹配测试文件的控件={files}");
    Ok((bodies > 0).then_some(files))
}

fn paste(ui: &IUIAutomation2, file: &Path, name: &str) -> Result<i32> {
    let start = Instant::now();
    println!("等待 Codex 空白编辑框，不会发送。");
    while start.elapsed() < Duration::from_secs(240) {
        sleep(Duration::from_millis(300));
        let target = Target::read(unsafe { GetForegroundWindow() } as isize);
        if !target.is_codex {
            continue;
        }
        let session = Session::probe(target);
        let Some(reader) = session.reader.as_ref() else {
            continue;
        };
        if !reader.original().is_some_and(|o| o.clean()) {
            continue;
        }
        sleep(Duration::from_millis(500));
        let result = run(
            file,
            Some(&session),
            Mode::Probe,
            &AtomicBool::new(false),
            clipboard::sequence(),
        )?;
        println!(
            "测试结果={:?}，{}，已还原={}",
            result.status, result.message, result.clipboard_restored
        );
        if !session.watch.current() || result.status == DeliveryStatus::Failed {
            return Ok(3);
        }
        if result.status != DeliveryStatus::Attached {
            return Ok(4);
        }
        sleep(Duration::from_millis(750));
        if !reader.invoke(name, Action::Remove, || session.watch.current()) {
            return Ok(6);
        }
        sleep(Duration::from_millis(500));
        if count_copies(ui, &session.watch.target, name)? != Some(0) {
            return Ok(6);
        }
        println!("当前对话框已无测试附件。");
        return Ok(i32::from(!result.clipboard_restored));
    }
    println!("未等到空白且有焦点的 Codex 输入框，没有执行粘贴。");
    Ok(5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_rejects_arbitrary_recordings_and_directory_prefixes() {
        assert!(test_name(Path::new(r"C:\VoiceDrop-Test-foo\real.wav")).is_err());
        assert!(test_name(Path::new(r"C:\Temp\VoiceDrop-Test-fake.ogg")).is_ok());
    }
}
