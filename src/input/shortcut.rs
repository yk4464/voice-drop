use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{io, ptr::null_mut};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::ERROR_HOTKEY_ALREADY_REGISTERED,
    System::DataExchange::{GlobalAddAtomW, GlobalDeleteAtom},
    UI::Input::KeyboardAndMouse::{
        GetKeyNameTextW, MAPVK_VK_TO_VSC_EX, MapVirtualKeyW, RegisterHotKey, UnregisterHotKey,
    },
};

pub(super) const ALT: u32 = 1;
pub(super) const CTRL: u32 = 2;
pub(super) const SHIFT: u32 = 4;
pub(super) const WIN: u32 = 8;
const MODIFIERS: [(u32, &str); 4] = [
    (ALT, "Alt"),
    (CTRL, "Control"),
    (SHIFT, "Shift"),
    (WIN, "Win"),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Shortcut {
    pub key: u32,
    #[serde(default, with = "flags")]
    pub modifiers: u32,
}

impl Default for Shortcut {
    fn default() -> Self {
        Self {
            key: 0x5d,
            modifiers: 0,
        }
    }
}

// settings.json 使用 .NET 的 [Flags] 名称和位序。
mod flags {
    use super::MODIFIERS;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Value {
            Number(u32),
            Names(String),
        }
        let names = match Value::deserialize(d)? {
            Value::Number(value) => return Ok(value),
            Value::Names(names) => names,
        };
        let names = names.trim();
        if names.eq_ignore_ascii_case("None") {
            return Ok(0);
        }
        if let Ok(number) = names.parse::<u32>() {
            return Ok(number);
        }
        names.split(',').try_fold(0, |flags, item| {
            MODIFIERS
                .iter()
                .find(|(_, name)| name.eq_ignore_ascii_case(item.trim()))
                .map(|(bit, _)| flags | bit)
                .ok_or_else(|| D::Error::custom("快捷键包含未知的修饰键。"))
        })
    }

    pub fn serialize<S: Serializer>(modifiers: &u32, s: S) -> Result<S::Ok, S::Error> {
        if *modifiers == 0 {
            return s.serialize_str("None");
        }
        if modifiers & !15 != 0 {
            return Err(serde::ser::Error::custom("快捷键包含未知的修饰键。"));
        }
        let names = MODIFIERS
            .iter()
            .filter_map(|(bit, name)| (modifiers & bit != 0).then_some(*name))
            .collect::<Vec<_>>();
        s.serialize_str(&names.join(", "))
    }
}

pub(super) fn modifier(key: u32) -> u32 {
    match key {
        0xa0 | 0xa1 => SHIFT,
        0xa2 | 0xa3 => CTRL,
        0xa4 | 0xa5 => ALT,
        0x5b | 0x5c => WIN,
        _ => 0,
    }
}

impl Shortcut {
    pub fn validate(&self) -> Result<()> {
        let Self { key, modifiers } = *self;
        ensure!(modifiers & !15 == 0, "快捷键包含未知的修饰键。");
        match key {
            0x1b => bail!("Esc 用于取消录音，请选择其他键。"),
            0x10..=0x12 => bail!("请明确选择左侧或右侧的修饰键。"),
            // 沿用 KeyInterop 能区分的虚拟键，排除未分配键码、IME 和 Unicode 包。
            5
            | 6
            | 8
            | 9
            | 0x0c
            | 0x0d
            | 0x13..=0x15
            | 0x17..=0x19
            | 0x1c..=0x39
            | 0x41..=0x5d
            | 0x5f..=0x87
            | 0x90
            | 0x91
            | 0xa0..=0xb7
            | 0xba..=0xc2
            | 0xdb..=0xdf
            | 0xe2
            | 0xf0..=0xfe => (),
            _ => bail!("请选择 Windows 能识别的按键或鼠标侧键。"),
        }
        ensure!(
            modifier(key) & modifiers == 0,
            "主键不能同时作为同一种修饰键。"
        );
        ensure!(
            (key, modifiers) != (0x56, CTRL),
            "Ctrl + V 用于粘贴，请选择其他快捷键。"
        );
        const ALT_SHIFT: u32 = ALT | SHIFT;
        const CTRL_ALT: u32 = CTRL | ALT;
        ensure!(
            !matches!(
                (key, modifiers),
                (9, ALT | ALT_SHIFT | WIN) | (0x73, ALT) | (0x4c, WIN) | (0x2e, CTRL_ALT)
            ),
            "这个组合用于系统操作，请选择其他快捷键。"
        );
        Ok(())
    }

    pub fn check_conflict(&self) -> Result<()> {
        self.validate()?;
        if self.is_mouse() {
            return Ok(());
        }
        let name: Vec<u16> = format!("VoiceDrop.{}\0", Uuid::new_v4().simple())
            .encode_utf16()
            .collect();
        // 独占临时 ID，避免注销同线程里别的组件已注册的快捷键。
        unsafe {
            let id = GlobalAddAtomW(name.as_ptr());
            if id == 0 {
                return Err(io::Error::last_os_error()).context("无法检查快捷键。");
            }
            let registered = RegisterHotKey(null_mut(), id.into(), self.modifiers, self.key) != 0;
            let error = if !registered || UnregisterHotKey(null_mut(), id.into()) == 0 {
                Some(io::Error::last_os_error())
            } else {
                None
            };
            GlobalDeleteAtom(id);
            if let Some(error) = error {
                if error.raw_os_error() == Some(ERROR_HOTKEY_ALREADY_REGISTERED as i32) {
                    bail!("{} 已被其他应用注册。", self.display_name());
                }
                return Err(error).context("无法检查快捷键。");
            }
        }
        Ok(())
    }

    pub(super) fn is_mouse(&self) -> bool {
        matches!(self.key, 5 | 6)
    }

    pub fn affects_typing(&self) -> bool {
        self.modifiers & (CTRL | ALT | WIN) == 0
            && (modifier(self.key) != 0
                || matches!(self.key,
                    8 | 9 | 0x0d | 0x14 | 0x20..=0x28 | 0x2d | 0x2e | 0x30..=0x5a |
                    0x60..=0x6f | 0xba..=0xc0 | 0xdb..=0xdf | 0xe2
                ))
    }

    pub fn display_name(&self) -> String {
        let name = key_name(self.key);
        [(CTRL, "Ctrl"), (ALT, "Alt"), (SHIFT, "Shift"), (WIN, "Win")]
            .into_iter()
            .filter_map(|(bit, label)| (self.modifiers & bit != 0).then_some(label))
            .chain([name.as_str()])
            .collect::<Vec<_>>()
            .join(" + ")
    }
}

fn key_name(key: u32) -> String {
    match key {
        5 => "鼠标侧键 1",
        6 => "鼠标侧键 2",
        8 => "Backspace",
        9 => "Tab",
        0x0d => "Enter",
        0x14 => "Caps Lock",
        0x1b => "Esc",
        0x20 => "空格",
        0x21 => "Page Up",
        0x22 => "Page Down",
        0x2c => "Print Screen",
        0x30..=0x39 | 0x41..=0x5a => return (key as u8 as char).to_string(),
        0x5b => "左 Win",
        0x5c => "右 Win",
        0x5d => "菜单键",
        0x60..=0x69 => return format!("小键盘 {}", key - 0x60),
        0x70..=0x87 => return format!("F{}", key - 0x6f),
        0x90 => "Num Lock",
        0x91 => "Scroll Lock",
        0xa0 => "左 Shift",
        0xa1 => "右 Shift",
        0xa2 => "左 Ctrl",
        0xa3 => "右 Ctrl",
        0xa4 => "左 Alt",
        0xa5 => "右 Alt",
        _ => {
            let scan = unsafe { MapVirtualKeyW(key, MAPVK_VK_TO_VSC_EX) };
            let extended = u32::from(scan >> 8 == 0xe0);
            let param = (((scan & 0xff) | (extended << 8)) << 16) as i32;
            let mut text = [0u16; 80];
            let count = unsafe { GetKeyNameTextW(param, text.as_mut_ptr(), text.len() as i32) };
            return if count > 0 {
                String::from_utf16_lossy(&text[..count as usize])
            } else {
                format!("VK 0x{key:02X}")
            };
        }
    }
    .to_owned()
}
