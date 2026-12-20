use anyhow::{Context, Result, bail, ensure};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf, absolute};
use std::ptr::{copy_nonoverlapping, null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::Duration;
use windows_sys::Win32::{
    Foundation::{GetLastError, GlobalFree, HANDLE, HWND, SetLastError},
    Graphics::Gdi::{DeleteEnhMetaFile, DeleteMetaFile, DeleteObject},
    System::{DataExchange::*, Memory::*, Ole::*},
    UI::{
        Shell::{DROPFILES, DragQueryFileW},
        WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE},
    },
};
use windows_sys::core::w;

pub fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

fn unchanged(expected: u32, actual: u32) -> bool {
    expected != 0 && expected == actual
}

struct Access(HWND);

impl Access {
    fn open(write: bool) -> Result<Self> {
        // EmptyClipboard 使用传给 OpenClipboard 的窗口作为所有者，空窗口无法写入。
        unsafe {
            let mut owner = null_mut();
            if write {
                owner = CreateWindowExW(
                    0,
                    w!("STATIC"),
                    w!(""),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    null_mut(),
                    null_mut(),
                    null(),
                );
                if owner.is_null() {
                    return Err(io::Error::last_os_error()).context("无法创建剪贴板窗口");
                }
            }
            for i in 0..7 {
                if OpenClipboard(owner) != 0 {
                    return Ok(Self(owner));
                }
                sleep(Duration::from_millis(12 + i * 8));
            }
            if !owner.is_null() {
                DestroyWindow(owner);
            }
            bail!("剪贴板正被占用，请稍后重试。")
        }
    }

    fn contains(&self, file: &Path) -> Result<bool> {
        unsafe {
            if IsClipboardFormatAvailable(CF_HDROP.into()) == 0 {
                return Ok(false);
            }
            let files = GetClipboardData(CF_HDROP.into());
            ensure!(!files.is_null(), "无法读取剪贴板文件列表。");
            contains_file(files, file)
        }
    }

    fn empty(&self) -> Result<()> {
        if unsafe { EmptyClipboard() } == 0 {
            return Err(io::Error::last_os_error()).context("清空剪贴板失败");
        }
        Ok(())
    }

    fn replace(&self, blocks: &mut [Block]) -> Result<()> {
        self.empty()?;
        for block in blocks {
            block.transfer()?;
        }
        Ok(())
    }

    fn snapshot(&self) -> Option<Vec<Block>> {
        let mut blocks = Vec::new();
        let mut format = 0;
        let mut total = 0usize;
        // 私有句柄、延迟渲染失败和超大内容不能按普通内存备份，放弃整份快照。
        unsafe {
            loop {
                SetLastError(0);
                format = EnumClipboardFormats(format);
                if format == 0 {
                    return (GetLastError() == 0).then_some(blocks);
                }
                if matches!(format, 0x80..=0x8e | 0x200..=0x3ff) || blocks.len() >= 128 {
                    return None;
                }
                let data = GetClipboardData(format);
                if data.is_null() {
                    return None;
                }
                let kind = u16::try_from(format).ok()?;
                if !matches!(
                    kind,
                    CF_BITMAP | CF_METAFILEPICT | CF_PALETTE | CF_ENHMETAFILE
                ) {
                    let bytes = GlobalSize(data);
                    total = total.checked_add(bytes)?;
                    if bytes == 0 || total > 64 * 1024 * 1024 {
                        return None;
                    }
                }
                let handle = OleDuplicateData(data, kind, GMEM_MOVEABLE);
                if handle.is_null() {
                    return None;
                }
                blocks.push(Block { kind, handle });
            }
        }
    }
}

impl Drop for Access {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
            if !self.0.is_null() {
                DestroyWindow(self.0);
            }
        }
    }
}

struct Block {
    kind: u16,
    handle: HANDLE,
}

impl Block {
    fn file(file: &Path) -> Result<Self> {
        let names: Vec<_> = file.as_os_str().encode_wide().chain([0, 0]).collect();
        let offset = size_of::<DROPFILES>();
        let bytes = offset + size_of_val(&names[..]);
        unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes);
            ensure!(!handle.is_null(), "没有足够的内存创建文件列表。");
            let block = Self {
                kind: CF_HDROP,
                handle,
            };
            let data = GlobalLock(handle).cast::<u8>();
            if data.is_null() {
                return Err(io::Error::last_os_error()).context("无法写入文件列表");
            }
            data.cast::<DROPFILES>().write(DROPFILES {
                pFiles: offset as u32,
                fWide: 1,
                ..Default::default()
            });
            copy_nonoverlapping(names.as_ptr(), data.add(offset).cast(), names.len());
            GlobalUnlock(handle);
            Ok(block)
        }
    }

    fn transfer(&mut self) -> Result<()> {
        if unsafe { SetClipboardData(self.kind.into(), self.handle) }.is_null() {
            return Err(io::Error::last_os_error()).context("写入剪贴板失败");
        }
        // 成功后句柄归系统所有。
        self.handle = null_mut();
        Ok(())
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        let h = self.handle;
        if h.is_null() {
            return;
        }
        unsafe {
            match self.kind {
                CF_BITMAP | CF_PALETTE => {
                    DeleteObject(h);
                }
                CF_ENHMETAFILE => {
                    DeleteEnhMetaFile(h);
                }
                _ => {
                    if self.kind == CF_METAFILEPICT && GlobalSize(h) >= size_of::<METAFILEPICT>() {
                        let data = GlobalLock(h).cast::<METAFILEPICT>();
                        if !data.is_null() {
                            DeleteMetaFile((*data).hMF);
                            GlobalUnlock(h);
                        }
                    }
                    GlobalFree(h);
                }
            }
        }
    }
}

unsafe fn contains_file(files: HANDLE, file: &Path) -> Result<bool> {
    let expected = file.to_string_lossy().to_lowercase();
    let mut name = vec![0u16; 32768];
    let count = unsafe { DragQueryFileW(files, u32::MAX, null_mut(), 0) };
    for index in 0..count {
        let units =
            unsafe { DragQueryFileW(files, index, name.as_mut_ptr(), name.len() as u32) } as usize;
        ensure!(units > 0 && units < name.len(), "无法读取剪贴板中的路径。");
        if String::from_utf16_lossy(&name[..units]).to_lowercase() == expected {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn contains(file: &Path) -> Result<bool> {
    Access::open(false)?.contains(&absolute(file)?)
}

pub(super) struct Clipboard {
    file: PathBuf,
    sequence: u32,
    backup: Option<Vec<Block>>,
}

pub(super) enum CopyResult {
    Written(Clipboard),
    Skipped(&'static str),
}

fn skip_write(
    expected: u32,
    current: u32,
    interrupted: bool,
    backed_up: bool,
) -> Option<&'static str> {
    if interrupted {
        Some("录音已保留，可从托盘复制")
    } else if !unchanged(expected, current) {
        Some("剪贴板已变化，录音已保留")
    } else if !backed_up {
        Some("无法备份剪贴板，请从托盘复制")
    } else {
        None
    }
}

impl Clipboard {
    pub fn current(&self) -> bool {
        unchanged(self.sequence, sequence())
    }

    pub fn copy(
        file: &Path,
        expected: u32,
        preserve: bool,
        interrupted: &AtomicBool,
    ) -> Result<CopyResult> {
        let blocked = |ready| {
            skip_write(
                expected,
                sequence(),
                interrupted.load(Ordering::Acquire),
                ready,
            )
        };
        if let Some(reason) = blocked(true) {
            return Ok(CopyResult::Skipped(reason));
        }
        let file = absolute(file)?;
        ensure!(file.is_file(), "录音文件不存在。");
        let mut block = Block::file(&file)?;
        let access = Access::open(true)?;
        // 等待打开剪贴板时仍可能有新复制，必须在独占访问期间确认。
        if let Some(reason) = blocked(true) {
            return Ok(CopyResult::Skipped(reason));
        }
        let mut backup = if preserve { access.snapshot() } else { None };
        // 原程序可能在请求数据时才渲染剪贴板。备份成功后仍需复查锁屏与序号。
        if let Some(reason) = blocked(!preserve || backup.is_some()) {
            return Ok(CopyResult::Skipped(reason));
        }
        access.empty()?;
        let result = block.transfer().and_then(|_| {
            ensure!(access.contains(&file)?, "未能从剪贴板读回录音文件。");
            Ok(())
        });
        if let Err(err) = result {
            if let Some(saved) = &mut backup {
                access
                    .replace(saved)
                    .with_context(|| format!("{err:#}，剪贴板还原失败"))?;
            }
            return Err(err);
        }
        Ok(CopyResult::Written(Self {
            file,
            sequence: sequence(),
            backup,
        }))
    }

    pub fn restore(&mut self) -> Result<bool> {
        if self.backup.is_none() || !self.current() {
            return Ok(false);
        }
        let access = Access::open(true)?;
        if !self.current() || !access.contains(&self.file)? {
            return Ok(false);
        }
        if let Some(mut saved) = self.backup.take() {
            access.replace(&mut saved)?;
            self.sequence = 0;
            return Ok(true);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_block_round_trips_through_shell_without_opening_clipboard() {
        let file = Path::new(r"C:\录音 文件夹\音频🎵.ogg");
        let block = Block::file(file).unwrap();
        unsafe {
            assert!(contains_file(block.handle, file).unwrap());
            assert!(contains_file(block.handle, Path::new(r"c:\录音 文件夹\音频🎵.OGG")).unwrap());
            assert!(!contains_file(block.handle, Path::new(r"c:\录音 文件夹\音频🎵.mp3")).unwrap());
        }
    }

    #[test]
    fn clipboard_write_requires_the_same_known_sequence() {
        assert!(unchanged(42, 42));
        assert!(!unchanged(42, 43));
        assert!(!unchanged(u32::MAX, 1));
        assert!(!unchanged(0, 0));
        assert!(!unchanged(42, 0));
        assert_eq!(skip_write(42, 42, false, true), None);
        assert!(skip_write(42, 42, true, true).is_some());
        assert!(skip_write(42, 43, false, true).is_some());
        assert!(skip_write(42, 42, false, false).unwrap().contains("备份"));
    }
}
