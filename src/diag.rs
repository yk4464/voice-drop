//! 环境诊断中心：一键检查麦克风权限与连接、热键冲突、本地编码组件、磁盘剩余空间与投递环境。
//! 所有检查在本机完成，绝不写入剪贴板、不改动真实录音库文件。

use std::path::Path;
use std::time::Instant;

use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};

use crate::model::{AudioFormat, CodexMode};
use crate::storage::Settings;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagStatus {
    Ok,
    Warn,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiagItem {
    pub id: &'static str,
    pub name: String,
    pub status: DiagStatus,
    pub detail: String,
    pub fix: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiagReport {
    pub items: Vec<DiagItem>,
    pub elapsed_ms: u64,
}

impl DiagReport {
    pub fn summary(&self) -> String {
        let mut ok = 0;
        let mut warn = 0;
        let mut err = 0;
        for item in &self.items {
            match item.status {
                DiagStatus::Ok => ok += 1,
                DiagStatus::Warn => warn += 1,
                DiagStatus::Error => err += 1,
            }
        }
        format!(
            "共 {} 项：正常 {ok} · 提醒 {warn} · 异常 {err}（耗时 {} ms）",
            self.items.len(),
            self.elapsed_ms
        )
    }

    pub fn healthy(&self) -> bool {
        self.items.iter().all(|i| i.status != DiagStatus::Error)
    }
}

pub fn check_microphone(settings: &Settings) -> DiagItem {
    if consent_is_deny() {
        return DiagItem {
            id: "microphone",
            name: "麦克风权限与设备".into(),
            status: DiagStatus::Error,
            detail: "系统隐私设置中桌面应用访问麦克风已被关闭。".into(),
            fix: "打开 Windows 设置 → 隐私和安全性 → 麦克风，开启「麦克风访问权限」与「让桌面应用访问麦克风」。".into(),
        };
    }
    match crate::audio::devices() {
        Ok(list) if list.is_empty() => DiagItem {
            id: "microphone",
            name: "麦克风权限与设备".into(),
            status: DiagStatus::Error,
            detail: "未枚举到任何处于活动状态的录音设备。".into(),
            fix: "请插入麦克风或耳机后点击「刷新」，或检查声卡驱动。".into(),
        },
        Ok(list) => {
            if let Some(id) = &settings.device_id
                && !list.iter().any(|d| &d.id == id)
            {
                return DiagItem {
                    id: "microphone",
                    name: "麦克风权限与设备".into(),
                    status: DiagStatus::Warn,
                    detail: format!(
                        "当前选择的麦克风（共 {} 个可用输入设备）未连接，录音时将使用自动回退设备。",
                        list.len()
                    ),
                    fix: "在录音台重新选择已连接麦克风，或保持自动切换。".into(),
                };
            }
            DiagItem {
                id: "microphone",
                name: "麦克风权限与设备".into(),
                status: DiagStatus::Ok,
                detail: format!("检测到 {} 个可用录音设备，麦克风隐私权限正常。", list.len()),
                fix: "无需处理。".into(),
            }
        }
        Err(e) => DiagItem {
            id: "microphone",
            name: "麦克风权限与设备".into(),
            status: DiagStatus::Error,
            detail: format!("枚举录音设备失败：{e:#}"),
            fix: "请确认 Windows Audio 服务正在运行，并在系统设置中检查麦克风隐私权限。".into(),
        },
    }
}

fn consent_is_deny() -> bool {
    let key: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let name: Vec<u16> = "Value".encode_utf16().chain(std::iter::once(0)).collect();
    let mut buf = [0u16; 16];
    let mut size = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut _,
            &mut size,
        )
    };
    if rc != 0 {
        return false;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let text = String::from_utf16_lossy(&buf[..len]);
    text.eq_ignore_ascii_case("Deny")
}

pub fn check_hotkeys(settings: &Settings) -> DiagItem {
    let entries = settings.hotkeys.all(&settings.hotkey);
    for (_, shortcut) in &entries {
        if let Err(e) = shortcut.check_conflict() {
            return DiagItem {
                id: "hotkeys",
                name: "全局快捷键冲突".into(),
                status: DiagStatus::Error,
                detail: format!("快捷键「{}」不可用：{e:#}", shortcut.display_name()),
                fix: "请在录音台或设置中更换为不与系统/其它软件冲突的组合键（推荐菜单键、鼠标侧键或 Ctrl+Shift+Alt 组合）。".into(),
            };
        }
    }
    DiagItem {
        id: "hotkeys",
        name: "全局快捷键冲突".into(),
        status: DiagStatus::Ok,
        detail: format!(
            "{} 组快捷键均无系统独占冲突（仅检测冲突，不吞按键）。",
            entries.len()
        ),
        fix: "无需处理。".into(),
    }
}

pub fn check_encoders() -> DiagItem {
    let dir = match tempfile::tempdir() {
        Ok(d) => d,
        Err(e) => {
            return DiagItem {
                id: "encoders",
                name: "本地音频编码组件".into(),
                status: DiagStatus::Error,
                detail: format!("无法创建临时测试目录：{e}"),
                fix: "请检查临时目录（TEMP）权限与磁盘剩余空间。".into(),
            };
        }
    };
    let wav = dir.path().join("test.wav");
    let rate = 48_000u32;
    let mut samples = Vec::with_capacity((rate / 5) as usize);
    for i in 0..(rate / 5) {
        let t = i as f32 / rate as f32;
        samples.push(((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 6000.0) as i16);
    }
    if let Err(e) = write_test_wav(&wav, &samples) {
        return DiagItem {
            id: "encoders",
            name: "本地音频编码组件".into(),
            status: DiagStatus::Error,
            detail: format!("写入测试 WAV 失败：{e:#}"),
            fix: "请检查磁盘写入权限。".into(),
        };
    }
    let mut ok_formats = Vec::new();
    for (format, kbps) in [
        (AudioFormat::Ogg, 18u32),
        (AudioFormat::M4a, 96),
        (AudioFormat::Mp3, 128),
    ] {
        let dest = dir.path().join(format!("test.{}", format.extension()));
        match crate::audio::encode_with_bitrate(&wav, &dest, format, kbps) {
            Ok(()) => ok_formats.push(format.name()),
            Err(e) => {
                return DiagItem {
                    id: "encoders",
                    name: "本地音频编码组件".into(),
                    status: DiagStatus::Error,
                    detail: format!("{} 编码自检失败：{e:#}", format.name()),
                    fix: "Windows 内置 Media Foundation 编解码组件异常，请通过 Windows 更新修复系统媒体功能包。".into(),
                };
            }
        }
    }
    DiagItem {
        id: "encoders",
        name: "本地音频编码组件".into(),
        status: DiagStatus::Ok,
        detail: format!(
            "{} 本地编码端到端测试全部通过，无需 FFmpeg。",
            ok_formats.join("、")
        ),
        fix: "无需处理。".into(),
    }
}

fn write_test_wav(path: &std::path::Path, samples: &[i16]) -> anyhow::Result<()> {
    let rate: u32 = 48_000;
    let data_len = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, bytes)?;
    Ok(())
}

pub fn check_disk(folder: &Path) -> DiagItem {
    let path = if folder.exists() {
        folder.to_path_buf()
    } else {
        folder
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| folder.to_path_buf())
    };
    let free = crate::library2::free_space_bytes(&path);
    match free {
        Some(bytes) if bytes < 100 * 1024 * 1024 => DiagItem {
            id: "disk",
            name: "磁盘剩余空间".into(),
            status: DiagStatus::Error,
            detail: format!("录音目录所在磁盘剩余空间仅 {} MB。", bytes / (1024 * 1024)),
            fix: "请立即清理磁盘或在录音台迁移录音文件夹，避免录音写盘失败。".into(),
        },
        Some(bytes) if bytes < 1024 * 1024 * 1024 => DiagItem {
            id: "disk",
            name: "磁盘剩余空间".into(),
            status: DiagStatus::Warn,
            detail: format!("录音目录所在磁盘剩余空间约 {} MB。", bytes / (1024 * 1024)),
            fix: "建议清理「录音库 → 最近删除」或更换剩余空间更大的录音目录。".into(),
        },
        Some(bytes) => DiagItem {
            id: "disk",
            name: "磁盘剩余空间".into(),
            status: DiagStatus::Ok,
            detail: format!(
                "录音目录可用空间约 {:.1} GB。",
                bytes as f64 / (1024.0 * 1024.0 * 1024.0)
            ),
            fix: "无需处理。".into(),
        },
        None => DiagItem {
            id: "disk",
            name: "磁盘剩余空间".into(),
            status: DiagStatus::Warn,
            detail: "无法读取录音目录磁盘剩余空间。".into(),
            fix: "请确认录音目录路径可访问且磁盘已挂载。".into(),
        },
    }
}

pub fn check_delivery() -> DiagItem {
    let hwnd = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() }.0 as isize;
    if hwnd == 0 {
        return DiagItem {
            id: "delivery",
            name: "目标应用投递环境".into(),
            status: DiagStatus::Warn,
            detail: "当前无前台窗口。".into(),
            fix: "在投递测试时请把目标应用切到前台窗口后再试。".into(),
        };
    }
    let info = crate::delivery::profiles::TargetInfo::from_hwnd(hwnd);
    let plan = crate::delivery::profiles::resolve_delivery(
        &info,
        &[],
        AudioFormat::M4a,
        CodexMode::Attach,
    );
    DiagItem {
        id: "delivery",
        name: "目标应用投递环境".into(),
        status: DiagStatus::Ok,
        detail: format!(
            "当前前台窗口识别为「{}」（{}），策略：{} / {}；模拟测试不会写入剪贴板或真实投递文件。",
            plan.target_name,
            info.exe,
            plan.strategy.name(),
            plan.mode.label()
        ),
        fix: "如需调整，可在「发送与存储 → 按应用自定义投递规则」中为该应用配置专属投递规则。"
            .into(),
    }
}

pub fn run_all(settings: &Settings) -> DiagReport {
    let started = Instant::now();
    let items = vec![
        check_microphone(settings),
        check_hotkeys(settings),
        check_encoders(),
        check_disk(&settings.folder),
        check_delivery(),
    ];
    DiagReport {
        items,
        elapsed_ms: started.elapsed().as_millis() as u64,
    }
}

/// 投递策略模拟测试（纯本地，不触碰剪贴板）：针对指定目标窗口给出实际会执行的投递路径与回退预案。
pub fn simulate_delivery_for(settings: &Settings, hwnd: isize) -> String {
    let info = crate::delivery::profiles::TargetInfo::from_hwnd(hwnd);
    simulate_delivery_for_target(settings, &info)
}

/// 针对给定目标信息（进程名/窗口标题等）预演投递策略，不要求目标窗口当前已打开。
pub fn simulate_delivery_for_target(
    settings: &Settings,
    info: &crate::delivery::profiles::TargetInfo,
) -> String {
    let plan = crate::delivery::profiles::resolve_delivery(
        info,
        &settings.profiles,
        settings.format,
        settings.codex_mode(),
    );
    let hotkey_off = crate::delivery::profiles::is_hotkey_disabled(info, &settings.profiles);
    format!(
        "目标：{}（{}）\n格式：{}\n投递动作：{}（{}）\n投递策略：{}\n热键状态：{}\n安全回退：无法可靠定位输入框或焦点变化时，自动复制文件到剪贴板并保留录音。",
        plan.target_name,
        info.exe,
        plan.format.name(),
        plan.mode.label(),
        if plan.mode == CodexMode::Send {
            "确认草稿后自动发送"
        } else {
            "不自动发送"
        },
        plan.strategy.name(),
        if hotkey_off {
            "已按规则在该应用中禁用录音热键"
        } else {
            "允许使用"
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppProfile, DeliveryStrategy, MatchKind};
    use crate::delivery::profiles::TargetInfo;

    #[test]
    fn simulate_for_target_matches_exe_and_title_rules_offline() {
        let settings = Settings {
            profiles: vec![
                AppProfile {
                    id: "custom-demo".into(),
                    name: "演示应用".into(),
                    pattern: "demo.exe".into(),
                    match_kind: MatchKind::Exe,
                    mode: Some(CodexMode::Send),
                    strategy: DeliveryStrategy::DragDrop,
                    hotkey_disabled: true,
                    ..AppProfile::default()
                },
                AppProfile {
                    id: "custom-title".into(),
                    name: "标题规则".into(),
                    pattern: "会议记录".into(),
                    match_kind: MatchKind::TitleContains,
                    strategy: DeliveryStrategy::CopyOnly,
                    ..AppProfile::default()
                },
            ],
            ..Settings::default()
        };
        settings.validate().unwrap();

        let exe_target = TargetInfo {
            exe: "demo.exe".into(),
            title: "随便".into(),
            family: String::new(),
            is_codex: false,
            hwnd: 0,
        };
        let text = simulate_delivery_for_target(&settings, &exe_target);
        assert!(text.contains("演示应用"));
        assert!(text.contains("自动发送"));
        assert!(text.contains("模拟文件拖拽"));
        assert!(text.contains("已按规则在该应用中禁用录音热键"));

        let title_target = TargetInfo {
            exe: "other.exe".into(),
            title: "2026 会议记录 - 笔记".into(),
            family: String::new(),
            is_codex: false,
            hwnd: 0,
        };
        let text2 = simulate_delivery_for_target(&settings, &title_target);
        assert!(text2.contains("标题规则"));
        assert!(text2.contains("复制到剪贴板"));
        assert!(text2.contains("允许使用"));
    }
}
