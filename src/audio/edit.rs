use std::{ops::Range, path::Path};

use anyhow::{Context, Result, ensure};

use super::{
    Apartment, decode::Decoder, encode::encode_checked, render::EditDoc, wave::Writer,
};
use crate::model::AudioFormat;

#[cfg(test)]
mod tests;

const BLOCK: usize = 8192;

#[derive(Clone, Debug, PartialEq)]
pub struct Excerpt {
    pub range: Range<f32>,
    gain: f32,
    edit: Option<EditDoc>,
}

impl From<Range<f32>> for Excerpt {
    fn from(range: Range<f32>) -> Self {
        Self {
            range,
            gain: 1.,
            edit: None,
        }
    }
}

impl Excerpt {
    pub fn boosted(range: Range<f32>, peaks: &[f32]) -> Self {
        let mut part = Self::from(range);
        let count = peaks.len() as f64;
        let start = (f64::from(part.range.start) * count).floor() as usize;
        let end = (f64::from(part.range.end) * count).ceil() as usize;
        // 取与选区相交的完整波形格，边界宁可少增益。留 2 dB 余量，最多提升 12 dB。
        if let Some(visible) = peaks.get(start..end) {
            let peak = visible.iter().copied().fold(0.0f32, f32::max);
            if peak >= 0.0001 {
                let db = (-2. - 20. * peak.log10()).clamp(0., 12.);
                if db >= 0.1 {
                    part.gain = 10f32.powf(db / 20.);
                }
            }
        }
        part
    }

    pub fn with_edit(edit: EditDoc, selection: Option<Range<f32>>) -> Self {
        let range = selection.unwrap_or_else(|| edit.range());
        Self {
            range,
            gain: 1.,
            edit: Some(edit),
        }
    }

    pub fn edit(&self) -> Option<&EditDoc> {
        self.edit.as_ref()
    }

    pub fn gain(&self) -> f32 {
        self.gain
    }

    pub fn unchanged(&self) -> bool {
        self.range == (0.0..1.0) && self.gain == 1. && self.edit.is_none()
    }
}

/// 每个等宽时间段的最大绝对振幅，以 16 位 PCM 满刻度为 1。取消时不返回残缺波形。
pub fn waveform(
    path: &Path,
    pending_wav: bool,
    bins: usize,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<f32>> {
    ensure!((1..=65_536).contains(&bins), "波形分段数无效。");
    if cancelled() {
        return Ok(Vec::new());
    }
    let _apartment = Apartment::enter()?;
    let mut decoder = Decoder::open(path, pending_wav)?;
    let count = bins.min(decoder.frames() as usize);
    let mut peaks = vec![0f32; count];
    let mut pcm = [0i16; BLOCK];
    let mut remaining: &[i16] = &[];
    let mut consumed = 0u64;
    'bins: for (index, peak) in peaks.iter_mut().enumerate() {
        // 与解码选区使用同样的四舍五入。奇数个采样的正中点属于前半段。
        let end = ((u128::from(decoder.frames()) * (index + 1) as u128 + count as u128 / 2)
            / count as u128) as u64;
        while consumed < end {
            // 按块读取，避免短录音按每个像素发起一次文件读取。
            if remaining.is_empty() {
                if cancelled() {
                    return Ok(Vec::new());
                }
                let read = decoder.read(&mut pcm)?;
                if read == 0 {
                    break 'bins;
                }
                remaining = &pcm[..read];
            }
            let len = remaining.len().min((end - consumed) as usize);
            let (samples, tail) = remaining.split_at(len);
            let max = samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
            *peak = peak.max(f32::from(max) / 32768.);
            remaining = tail;
            consumed += len as u64;
        }
    }
    if cancelled() {
        return Ok(Vec::new());
    }
    ensure!(decoder.position() > 0, "没有读到可绘制的音频。");
    if count < bins {
        // 单个采样跨过多个像素时重复该采样，不在波形中插入静音。
        return Ok((1..=bins)
            .map(|i| {
                let end = (i * count + bins / 2) / bins;
                peaks[end.saturating_sub(1)]
            })
            .collect());
    }
    Ok(peaks)
}

/// 解码所选片段到同目录临时 WAV。全部完成且未取消后才创建目标文件。
pub fn export_range(
    path: &Path,
    pending_wav: bool,
    destination: &Path,
    format: AudioFormat,
    range: impl Into<Excerpt>,
    cancelled: impl Fn() -> bool,
) -> Result<()> {
    ensure!(!cancelled(), super::ExportCancelled);
    let range = range.into();
    let folder = destination.parent().context("没有选择保存文件夹。")?;
    ensure!(
        destination
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case(format.extension())),
        "文件扩展名与导出格式不符。"
    );
    ensure!(
        !destination.try_exists()?,
        "同名文件已存在，请换一个文件名。"
    );
    if let Some(doc) = range.edit() {
        return super::render::export_doc(
            path,
            pending_wav,
            destination,
            format,
            doc,
            Some(range.range.clone()),
            cancelled,
        );
    }
    let _apartment = Apartment::enter()?;
    let mut decoder = Decoder::open_range(path, pending_wav, range)?;
    let start = decoder.position();
    let (file, wav) = tempfile::Builder::new()
        .suffix(".wav")
        .tempfile_in(folder)?
        .into_parts();
    let mut writer = Writer::from_file(file)?;
    let mut pcm = [0i16; BLOCK];
    loop {
        ensure!(!cancelled(), super::ExportCancelled);
        let count = decoder.read(&mut pcm)?;
        if count == 0 {
            break;
        }
        // Windows x64 的 i16 内存布局与 WAV 的小端 PCM 一致，切片只借用已解码的采样。
        let bytes = unsafe { std::slice::from_raw_parts(pcm.as_ptr().cast(), count * 2) };
        writer.append(bytes)?;
    }
    let frames = decoder.position() - start;
    ensure!(frames > 0, "所选片段没有可导出的音频。");
    writer.finish()?;
    drop(decoder);
    ensure!(!cancelled(), super::ExportCancelled);
    if format == AudioFormat::Wav {
        wav.persist_noclobber(destination)?;
    } else {
        encode_checked(&wav, destination, format, Some(&cancelled))?;
    }
    Ok(())
}
