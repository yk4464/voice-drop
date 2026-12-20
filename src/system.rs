use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use anyhow::{Context, Result, ensure};
use windows_sys::Win32::{
    Foundation::*,
    System::{Environment::ExpandEnvironmentStringsW, Registry::*, Threading::*},
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::*},
};
use windows_sys::core::{PCWSTR, w};

pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

pub fn alert(message: &str) {
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(message).as_ptr(),
            w!("VoiceDrop"),
            MB_OK | MB_ICONWARNING,
        );
    }
}

pub fn open_folder(path: &Path) -> Result<()> {
    std::fs::create_dir_all(path)?;
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            w!("open"),
            wide(path).as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    ensure!(
        result as isize > 32,
        "无法打开录音文件夹（错误 {}）。",
        result as isize
    );
    Ok(())
}

pub fn reveal(path: &Path) -> Result<()> {
    use windows::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{SHOpenFolderAndSelectItems, SHParseDisplayName},
    };
    use windows::core::HSTRING;
    unsafe {
        let mut item = null_mut();
        SHParseDisplayName(&HSTRING::from(path), None, &mut item, 0, None)
            .context("找不到录音文件。")?;
        let result = SHOpenFolderAndSelectItems(item, None, 0);
        CoTaskMemFree(Some(item.cast()));
        result.context("无法在文件夹中显示录音。")
    }
}

struct Ole;

impl Ole {
    fn init() -> Result<Self> {
        unsafe { windows::Win32::System::Ole::OleInitialize(None)? };
        Ok(Self)
    }
}

impl Drop for Ole {
    fn drop(&mut self) {
        unsafe { windows::Win32::System::Ole::OleUninitialize() }
    }
}

fn shell_file(path: &Path) -> Result<windows::Win32::System::Com::IDataObject> {
    use windows::Win32::UI::Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName};
    unsafe {
        let item: IShellItem =
            SHCreateItemFromParsingName(&windows::core::HSTRING::from(path), None)?;
        Ok(item.BindToHandler(None, &BHID_DataObject)?)
    }
}

pub fn drag(path: &Path) -> Result<()> {
    use windows::Win32::{System::Ole::DROPEFFECT_COPY, UI::Shell::SHDoDragDrop};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    let _ole = Ole::init()?;
    let data = shell_file(path)?;
    // 拖动请求由窗口线程排队，启动系统拖放前先排除已松开的点击。只提供复制效果。
    if unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } < 0 {
        unsafe { SHDoDragDrop(None, &data, None, DROPEFFECT_COPY)? };
    }
    Ok(())
}

pub fn expand_folder(path: &Path) -> Result<PathBuf> {
    let name = path.to_str().context("录音目录无效。")?.trim();
    ensure!(!name.contains('\0'), "录音目录无效。");
    let mut buf = vec![0u16; 32768];
    let size = unsafe {
        ExpandEnvironmentStringsW(wide(name).as_ptr(), buf.as_mut_ptr(), buf.len() as u32)
    } as usize;
    ensure!(size > 1 && size <= buf.len(), "录音目录无效或路径太长。");
    let path = PathBuf::from(OsString::from_wide(&buf[..size - 1]));
    ensure!(path.is_absolute(), "请填写完整的本地保存路径。");
    Ok(std::path::absolute(path)?)
}

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const APP: PCWSTR = w!("VoiceDrop");

pub struct Startup {
    old: Option<OsString>,
    command: OsString,
}

impl Startup {
    pub fn read() -> Result<Self> {
        let mut command = OsString::from("\"");
        command.push(std::env::current_exe()?);
        command.push("\" --background");
        let mut buf = vec![0u16; 32768];
        let mut len = (buf.len() * 2) as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                APP,
                RRF_RT_REG_SZ,
                null_mut(),
                buf.as_mut_ptr().cast(),
                &mut len,
            )
        };
        let old = match status {
            ERROR_FILE_NOT_FOUND => None,
            ERROR_SUCCESS => Some(OsString::from_wide(
                &buf[..(len as usize / 2).saturating_sub(1)],
            )),
            error => {
                return Err(io::Error::from_raw_os_error(error as i32))
                    .context("无法读取开机自启设置。");
            }
        };
        Ok(Self { old, command })
    }

    pub fn enabled(&self) -> bool {
        self.old
            .as_deref()
            .is_some_and(|cmd| cmd.eq_ignore_ascii_case(&self.command))
    }

    pub fn update(&self, enabled: bool, save: impl FnOnce() -> Result<()>) -> Result<()> {
        if enabled == self.enabled() {
            return save();
        }
        Self::write(enabled.then_some(&self.command))?;
        if let Err(e) = save() {
            Self::write(self.old.as_ref())
                .with_context(|| format!("保存失败，开机自启也未能还原。{e:#}"))?;
            return Err(e);
        }
        Ok(())
    }

    fn write(command: Option<&OsString>) -> Result<()> {
        let result = unsafe {
            if let Some(value) = command {
                let text = wide(value);
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    RUN_KEY,
                    APP,
                    REG_SZ,
                    text.as_ptr().cast(),
                    (text.len() * 2) as u32,
                )
            } else {
                RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, APP)
            }
        };
        if result != ERROR_SUCCESS && !(command.is_none() && result == ERROR_FILE_NOT_FOUND) {
            return Err(io::Error::from_raw_os_error(result as i32)).context("无法修改开机自启。");
        }
        Ok(())
    }
}

struct Handle(HANDLE);

impl Handle {
    fn new(raw: HANDLE) -> Result<Self> {
        if raw.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        Ok(Self(raw))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

pub struct Instance {
    _mutex: Handle,
    activate: Handle,
}

impl Instance {
    pub fn claim(background: bool) -> Result<Option<Self>> {
        Self::named(r"Local\VoiceDrop.Windows.2323BF43", background)
    }

    pub fn named(name: &str, background: bool) -> Result<Option<Self>> {
        // 和原版共用互斥量及激活事件，升级时不会出现两个进程同时处理热键。
        let event_name = wide(format!("{name}.Show"));
        let mutex_name = wide(name);
        unsafe {
            let activate = Handle::new(CreateEventW(null(), 0, 0, event_name.as_ptr()))?;
            let mutex = Handle::new(CreateMutexW(null(), 0, mutex_name.as_ptr()))?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                if !background && SetEvent(activate.0) == 0 {
                    return Err(io::Error::last_os_error().into());
                }
                return Ok(None);
            }
            Ok(Some(Self {
                _mutex: mutex,
                activate,
            }))
        }
    }

    pub fn wait(&self, timeout_ms: u32) -> Result<bool> {
        let code = unsafe {
            MsgWaitForMultipleObjectsEx(
                1,
                &self.activate.0,
                timeout_ms,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            )
        };
        if code == WAIT_FAILED {
            return Err(io::Error::last_os_error().into());
        }
        Ok(code == WAIT_OBJECT_0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_file_drag_contains_a_single_local_path_without_using_the_clipboard() -> Result<()> {
        use windows::Win32::{
            System::{
                Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL},
                Ole::{CF_HDROP, ReleaseStgMedium},
            },
            UI::Shell::{DragQueryFileW, HDROP},
        };
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("示例 片段.ogg");
        std::fs::write(&path, b"test")?;
        let _ole = Ole::init()?;
        let data = shell_file(&path)?;
        let format = FORMATETC {
            cfFormat: CF_HDROP.0,
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
            ..Default::default()
        };
        let mut buf = vec![0; 32768];
        let (count, units) = unsafe {
            let mut medium = data.GetData(&format)?;
            let hdrop = HDROP(medium.u.hGlobal.0);
            let count = DragQueryFileW(hdrop, u32::MAX, None);
            let units = DragQueryFileW(hdrop, 0, Some(&mut buf));
            ReleaseStgMedium(&mut medium);
            (count, units)
        };
        assert_eq!(count, 1);
        assert_eq!(
            path,
            PathBuf::from(OsString::from_wide(&buf[..units as usize]))
        );
        Ok(())
    }

    #[test]
    fn folder_expands_before_absolute_path_check() -> Result<()> {
        assert_eq!(
            expand_folder(Path::new(r"  %LOCALAPPDATA%\VoiceDrop\..\VoiceDrop  "))?,
            voice_drop::storage::data_dir()?
        );
        assert!(expand_folder(Path::new("Recordings")).is_err());
        assert!(expand_folder(Path::new("  ")).is_err());
        Ok(())
    }
}
