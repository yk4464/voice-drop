use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW,
};

use crate::config::{AccentColor, ThemeMode};

/// 读取 Windows 应用主题偏好（AppsUseLightTheme 非 0 为浅色），读取失败按深色处理。
pub(super) fn system_uses_light() -> bool {
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let name: Vec<u16> = "AppsUseLightTheme"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut value = 1u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    rc == 0 && value != 0
}

pub(super) fn is_dark_mode(mode: ThemeMode) -> bool {
    match mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::System => !system_uses_light(),
    }
}

/// 两个 RGB 颜色按比例插值（t=0 取 a，t=1 取 b）。
pub(super) fn mix(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0., 1.);
    let ch = |shift: u32| {
        let ca = ((a >> shift) & 255) as f32;
        let cb = ((b >> shift) & 255) as f32;
        (ca + (cb - ca) * t).round() as u32
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

pub(super) fn to_colorref(rgb: u32) -> u32 {
    ((rgb & 0xff) << 16) | (rgb & 0xff00) | ((rgb >> 16) & 0xff)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ThemePalette {
    pub dark: bool,
    pub root_bg: u32,
    pub sidebar: u32,
    pub bg: u32,
    pub edge: u32,
    pub well: u32,
    pub ink: u32,
    pub sub: u32,
    pub accent: u32,
    pub accent_ink: u32,
    pub accent_text: u32,
    pub warn: u32,
    pub green: u32,
    pub error: u32,
    pub hover: u32,
    pub button_bg: u32,
    pub selected_bg: u32,
    pub nav_active: u32,
    pub accent_soft: u32,
    pub wave_bg: u32,
    pub selection_bg: u32,
    pub bar_muted: u32,
    pub input_bg: u32,
}

impl ThemePalette {
    pub fn resolve(mode: ThemeMode, accent: AccentColor) -> Self {
        Self::new(is_dark_mode(mode), accent)
    }

    pub fn new(dark: bool, accent_color: AccentColor) -> Self {
        let accent = accent_color.rgb();
        if dark {
            Self {
                dark: true,
                root_bg: 0x1b1b1d,
                sidebar: 0x131315,
                bg: 0x242426,
                edge: 0x343436,
                well: 0x171719,
                ink: 0xf5f5f5,
                sub: 0xb0b0b4,
                accent,
                accent_ink: mix(accent, 0xffffff, 0.16),
                accent_text: 0x291611,
                warn: 0xffce8c,
                green: 0x86d9b3,
                error: 0xff8a80,
                hover: 0x39393e,
                button_bg: 0x353539,
                selected_bg: 0x3f3f44,
                nav_active: mix(0x131315, accent, 0.2),
                accent_soft: mix(0x242426, accent, 0.22),
                wave_bg: 0x1b1b1e,
                selection_bg: mix(0x1b1b1e, accent, 0.24),
                bar_muted: 0x64646c,
                input_bg: 0x191717,
            }
        } else {
            Self {
                dark: false,
                root_bg: 0xf1f3f8,
                sidebar: 0xe7eaf2,
                bg: 0xffffff,
                edge: 0xd7dce8,
                well: 0xf2f4f9,
                ink: 0x1e2430,
                sub: 0x5b6475,
                accent,
                accent_ink: mix(accent, 0x101820, 0.32),
                accent_text: 0x241611,
                warn: 0xa86400,
                green: 0x1d7a52,
                error: 0xc43d31,
                hover: 0xeaeef6,
                button_bg: 0xf4f6fb,
                selected_bg: 0xe4e9f4,
                nav_active: mix(0xe7eaf2, accent, 0.28),
                accent_soft: mix(0xffffff, accent, 0.18),
                wave_bg: 0xf6f8fc,
                selection_bg: mix(0xf6f8fc, accent, 0.22),
                bar_muted: 0xb4bccb,
                input_bg: 0xffffff,
            }
        }
    }

    pub fn text(&self, role: TextRole) -> u32 {
        match role {
            TextRole::Ink => self.ink,
            TextRole::Sub => self.sub,
            TextRole::Accent => self.accent_ink,
            TextRole::Warn => self.warn,
            TextRole::Green => self.green,
            TextRole::Error => self.error,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TextRole {
    Ink,
    Sub,
    Accent,
    Warn,
    Green,
    Error,
}
