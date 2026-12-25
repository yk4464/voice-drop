//! 本地合成提示音：不依赖外部音频文件即可提供克制、不刺耳的反馈；
//! 也支持用户为各事件指定本地 WAV 文件。所有播放均在本机完成。

use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result, ensure};
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT, SND_PURGE};
use windows::core::PCWSTR;

use crate::config::{SoundEvent, SoundSettings};

const RATE: u32 = 48_000;
const MAX_CUSTOM_BYTES: usize = 4 * 1024 * 1024;

fn current_buffer() -> &'static Mutex<Option<Vec<u8>>> {
    static BUF: OnceLock<Mutex<Option<Vec<u8>>>> = OnceLock::new();
    BUF.get_or_init(|| Mutex::new(None))
}

/// 生成带柔和包络与快速泛音衰减的正弦音符片段（返回 f32 采样）。
fn note(freq: f32, secs: f32, phase_offset: f32) -> Vec<f32> {
    let n = (secs * RATE as f32).round() as usize;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let t = i as f32 / RATE as f32;
        let attack = (t / 0.008).min(1.0);
        let release = ((secs - t) / 0.03).clamp(0.0, 1.0);
        let decay = (-3.2 * t / secs.max(0.01)).exp();
        let env = attack * release * decay;
        let fundamental = (2.0 * std::f32::consts::PI * freq * t + phase_offset).sin();
        let harmonic = 0.12 * (2.0 * std::f32::consts::PI * freq * 2.0 * t).sin();
        out.push((fundamental + harmonic) * env);
    }
    out
}

fn sequence(parts: &[(f32, f32)], gap_ms: f32) -> Vec<f32> {
    let gap = ((gap_ms / 1000.0) * RATE as f32).round() as usize;
    let mut out = Vec::new();
    for (i, (freq, secs)) in parts.iter().enumerate() {
        if i > 0 {
            out.extend(std::iter::repeat_n(0.0, gap));
        }
        out.extend(note(*freq, *secs, 0.0));
    }
    out
}

pub fn synth_samples(event: SoundEvent) -> Vec<f32> {
    match event {
        SoundEvent::Start => sequence(&[(659.25, 0.065), (880.0, 0.09)], 0.0),
        SoundEvent::Pause => sequence(&[(659.25, 0.055), (440.0, 0.08)], 0.0),
        SoundEvent::Resume => sequence(&[(440.0, 0.055), (659.25, 0.08)], 0.0),
        SoundEvent::Success => sequence(&[(523.25, 0.06), (659.25, 0.06), (783.99, 0.11)], 0.012),
        SoundEvent::Fallback => sequence(&[(523.25, 0.11)], 0.0),
        SoundEvent::Cancel => sequence(&[(392.0, 0.065), (293.66, 0.1)], 0.01),
        SoundEvent::Alert => sequence(&[(440.0, 0.07), (440.0, 0.07)], 0.045),
    }
}

fn encode_wav(samples: &[f32], volume: f32) -> Vec<u8> {
    let amp = (volume.clamp(0.0, 1.0) * 0.28).max(0.0);
    let data_len = samples.len() * 2;
    let mut wav = Vec::with_capacity(44 + data_len);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36u32 + data_len as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data_len as u32).to_le_bytes());
    for s in samples {
        let v = (s * amp).clamp(-1.0, 1.0);
        wav.extend_from_slice(&((v * 32767.0) as i16).to_le_bytes());
    }
    wav
}

pub fn render_tone_wav(event: SoundEvent, volume: f32) -> Vec<u8> {
    encode_wav(&synth_samples(event), volume)
}

fn looks_like_wav(bytes: &[u8]) -> bool {
    bytes.len() >= 44 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE"
}

fn play_bytes(bytes: Vec<u8>) {
    if let Ok(mut slot) = current_buffer().lock() {
        unsafe {
            // 先同步停止上一段声音，避免旧内存释放后仍被播放线程读取。
            let _ = PlaySoundW(PCWSTR::null(), None, SND_PURGE);
        }
        *slot = Some(bytes);
        if let Some(buf) = slot.as_ref() {
            unsafe {
                let _ = PlaySoundW(
                    PCWSTR(buf.as_ptr() as *const u16),
                    None,
                    SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
                );
            }
        }
    }
}

/// 按用户提示音配置播放事件（未启用或事件关闭时静默跳过）。
pub fn play(settings: &SoundSettings, event: SoundEvent) {
    if !settings.event_enabled(event) {
        return;
    }
    play_inner(settings, event);
}

fn play_inner(settings: &SoundSettings, event: SoundEvent) {
    if let Some(path) = settings.custom_files.get(event.key())
        && let Ok(meta) = std::fs::metadata(path)
        && meta.len() > 44
        && (meta.len() as usize) <= MAX_CUSTOM_BYTES
        && let Ok(bytes) = std::fs::read(path)
        && looks_like_wav(&bytes)
    {
        play_bytes(bytes);
        return;
    }
    play_bytes(render_tone_wav(event, settings.volume));
}

pub fn preview(event: SoundEvent) {
    play_inner(&SoundSettings::default(), event);
}

pub fn stop() {
    if let Ok(mut slot) = current_buffer().lock() {
        unsafe {
            let _ = PlaySoundW(
                PCWSTR::null(),
                None,
                windows::Win32::Media::Audio::SND_FLAGS(0),
            );
        }
        *slot = None;
    }
}

pub fn validate_custom_file(path: &std::path::Path) -> Result<()> {
    let meta = std::fs::metadata(path).context("找不到自定义提示音文件。")?;
    ensure!(
        meta.is_file() && meta.len() > 44 && (meta.len() as usize) <= MAX_CUSTOM_BYTES,
        "自定义提示音文件无效或过大（限 4 MB 以内 WAV）。"
    );
    let bytes = std::fs::read(path)?;
    ensure!(
        looks_like_wav(&bytes),
        "自定义提示音必须是有效的 WAV 文件。"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_builtin_tones_are_short_soft_and_valid_pcm_wav() {
        for event in SoundEvent::ALL {
            let wav = render_tone_wav(event, 0.5);
            assert!(looks_like_wav(&wav));
            let data_len = wav.len() - 44;
            let samples = data_len / 2;
            assert!(
                samples > 2_000 && samples < RATE as usize,
                "unexpected tone length for {event:?}"
            );
            let mut peak = 0i16;
            for i in 0..samples {
                let s = i16::from_le_bytes([wav[44 + i * 2], wav[45 + i * 2]]).abs();
                peak = peak.max(s);
            }
            // 默认音量的一半应低于 -12 dBFS 左右（峰值 < 0.12 满幅），不刺耳。
            assert!(
                peak > 500 && peak < 5_000,
                "unexpected peak {peak} for {event:?}"
            );
        }
    }

    #[test]
    fn volume_scales_amplitude() {
        let quiet = render_tone_wav(SoundEvent::Success, 0.2);
        let loud = render_tone_wav(SoundEvent::Success, 1.0);
        let max_of = |w: &[u8]| {
            w[44..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| i16::from_le_bytes(*c).unsigned_abs())
                .max()
                .unwrap_or(0)
        };
        assert!(max_of(&loud) > max_of(&quiet) * 3);
    }
}
