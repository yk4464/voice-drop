use std::ops::Range;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::dsp;
use super::encode::encode_opts;
use super::wave::Writer;
use super::{Apartment, RATE, decode::Decoder};
use crate::config::Marker;
use crate::model::AudioFormat;

const SPLICE_FADE: usize = 384; // 8 ms at 48 kHz，消除挖除拼接处的爆音。
const EDGE_FADE: usize = 720; // 15 ms 首尾微淡入淡出。
const CLICK_GUARD: usize = 144; // 3 ms 防咔哒保底包络。
const MAX_PIECE_FRAMES: u64 = (RATE as u64) * 30;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Span {
    pub start: f64,
    pub end: f64,
    pub speed: f64,
    pub silence: bool,
}

impl Default for Span {
    fn default() -> Self {
        Self {
            start: 0.0,
            end: 1.0,
            speed: 1.0,
            silence: false,
        }
    }
}

impl Span {
    fn base_len(&self, source_secs: f64) -> f64 {
        (self.end - self.start).max(0.0) * source_secs / self.speed.max(0.05)
    }

    fn sub_span(&self, a: f64, b: f64) -> Self {
        Self {
            start: a.clamp(0.0, 1.0),
            end: b.clamp(0.0, 1.0).max(a.clamp(0.0, 1.0)),
            speed: self.speed,
            silence: self.silence,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct EditDoc {
    pub spans: Vec<Span>,
    pub gain_db: f32,
    pub speed: f32,
    pub fade: bool,
    pub clear_voice: bool,
    pub boost: bool,
    pub bitrate_kbps: u32,
    pub markers: Vec<Marker>,
}

impl Default for EditDoc {
    fn default() -> Self {
        Self::full()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioKey {
    pub spans: Vec<Span>,
    pub gain_db: f32,
    pub speed: f32,
    pub fade: bool,
    pub clear_voice: bool,
    pub boost: bool,
}

impl EditDoc {
    pub fn full() -> Self {
        Self {
            spans: vec![Span::default()],
            gain_db: 0.0,
            speed: 1.0,
            fade: false,
            clear_voice: false,
            boost: false,
            bitrate_kbps: 0,
            markers: Vec::new(),
        }
    }

    pub fn from_range(range: Range<f32>) -> Self {
        let mut doc = Self::full();
        doc.spans = vec![Span {
            start: f64::from(range.start).clamp(0.0, 1.0),
            end: f64::from(range.end).clamp(0.0, 1.0),
            speed: 1.0,
            silence: false,
        }];
        if doc.spans[0].start >= doc.spans[0].end {
            doc.spans[0] = Span::default();
        }
        doc
    }

    pub fn audio_key(&self) -> AudioKey {
        AudioKey {
            spans: self.spans.clone(),
            gain_db: self.gain_db,
            speed: self.speed,
            fade: self.fade,
            clear_voice: self.clear_voice,
            boost: self.boost,
        }
    }

    pub fn normalize(&mut self) {
        self.gain_db = if self.gain_db.is_finite() {
            self.gain_db.clamp(-12.0, 18.0)
        } else {
            0.0
        };
        self.speed = if self.speed.is_finite() {
            self.speed.clamp(0.5, 2.0)
        } else {
            1.0
        };
        self.spans.retain(|s| {
            s.start.is_finite()
                && s.end.is_finite()
                && s.speed.is_finite()
                && s.start >= 0.0
                && s.end <= 1.0
                && s.start < s.end
                && s.speed >= 0.05
                && s.speed <= 64.0
        });
        if self.spans.is_empty() {
            self.spans.push(Span::default());
        }
        self.markers
            .retain(|m| m.position.is_finite() && m.position >= 0.0);
        self.markers.sort_by(|a, b| {
            a.position
                .partial_cmp(&b.position)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        self.markers
            .dedup_by(|a, b| (a.position - b.position).abs() < 0.01);
    }

    pub fn base_seconds(&self, source_secs: f64) -> f64 {
        self.spans.iter().map(|s| s.base_len(source_secs)).sum()
    }

    /// 渲染后音频的实际时长（秒），全局倍速与片段倍速均生效。
    pub fn output_seconds(&self, source_secs: f64) -> f64 {
        self.base_seconds(source_secs) / f64::from(self.speed)
    }

    pub fn range(&self) -> Range<f32> {
        match (self.spans.first(), self.spans.last()) {
            (Some(first), Some(last)) => (first.start as f32)..(last.end as f32),
            _ => 0.0..1.0,
        }
    }

    pub fn single_source_range(&self) -> Option<Range<f32>> {
        if self.spans.len() == 1
            && (self.spans[0].speed - 1.0).abs() < 1e-6
            && !self.spans[0].silence
        {
            Some(self.spans[0].start as f32..self.spans[0].end as f32)
        } else {
            None
        }
    }

    pub fn is_identity(&self) -> bool {
        self.gain_db == 0.0
            && (self.speed - 1.0).abs() < 1e-6
            && !self.fade
            && !self.clear_voice
            && !self.boost
            && self
                .spans
                .iter()
                .all(|s| !s.silence && (s.speed - 1.0).abs() < 1e-6)
            && self.spans.len() == 1
            && self.spans[0].start == 0.0
            && self.spans[0].end == 1.0
    }

    pub fn timeline_to_source(&self, timeline_frac: f64, source_secs: f64) -> f64 {
        let total = self.base_seconds(source_secs);
        if total <= 0.0 {
            return 0.0;
        }
        let mut pos = timeline_frac.clamp(0.0, 1.0) * total;
        for span in &self.spans {
            let len = span.base_len(source_secs);
            if pos <= len {
                let ratio = if len > 0.0 {
                    (pos / len).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                return span.start + (span.end - span.start) * ratio;
            }
            pos -= len;
        }
        self.spans.last().map(|s| s.end).unwrap_or(1.0)
    }

    pub fn source_to_timeline(&self, source_frac: f64, source_secs: f64) -> f64 {
        let total = self.base_seconds(source_secs);
        if total <= 0.0 {
            return 0.0;
        }
        let mut acc = 0.0;
        for span in &self.spans {
            let len = span.base_len(source_secs);
            if source_frac <= span.end {
                let ratio = if span.end > span.start {
                    ((source_frac - span.start) / (span.end - span.start)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                return (acc + len * ratio) / total;
            }
            acc += len;
        }
        1.0
    }

    pub fn source_position_to_timeline(&self, seconds: f64, source_secs: f64) -> f64 {
        if source_secs <= 0.0 {
            return 0.0;
        }
        self.source_to_timeline(seconds / source_secs, source_secs)
    }

    pub fn delete_range(&mut self, timeline: Range<f64>, source_secs: f64) -> bool {
        self.retain_intervals(timeline, false, source_secs)
    }

    pub fn keep_range(&mut self, timeline: Range<f64>, source_secs: f64) -> bool {
        self.retain_intervals(timeline, true, source_secs)
    }

    fn retain_intervals(
        &mut self,
        timeline: Range<f64>,
        keep_inside: bool,
        source_secs: f64,
    ) -> bool {
        if source_secs <= 0.0 {
            return false;
        }
        let t0 = timeline.start.clamp(0.0, 1.0);
        let t1 = timeline.end.clamp(0.0, 1.0);
        if t1 - t0 < 1e-6 {
            return false;
        }
        let total = self.base_seconds(source_secs);
        let cut_a = t0.min(t1) * total;
        let cut_b = t0.max(t1) * total;
        let mut out: Vec<Span> = Vec::new();
        let mut acc = 0.0;
        for span in &self.spans {
            let len = span.base_len(source_secs);
            let a = acc;
            let b = acc + len;
            acc = b;
            if keep_inside {
                let lo = a.max(cut_a);
                let hi = b.min(cut_b);
                if hi - lo > 1e-4 {
                    let s0 =
                        span.start + (span.end - span.start) * ((lo - a) / len).clamp(0.0, 1.0);
                    let s1 =
                        span.start + (span.end - span.start) * ((hi - a) / len).clamp(0.0, 1.0);
                    if (s1 - s0) * source_secs >= 0.02 {
                        out.push(Span {
                            start: s0,
                            end: s1,
                            ..span.clone()
                        });
                    }
                }
            } else {
                let left_end = b.min(cut_a);
                let right_start = a.max(cut_b);
                if left_end - a > 1e-4 {
                    let s1 = span.start
                        + (span.end - span.start) * ((left_end - a) / len).clamp(0.0, 1.0);
                    if (s1 - span.start) * source_secs >= 0.02 {
                        out.push(span.sub_span(span.start, s1));
                    }
                }
                if b - right_start > 1e-4 {
                    let s0 = span.start
                        + (span.end - span.start) * ((right_start - a) / len).clamp(0.0, 1.0);
                    if (span.end - s0) * source_secs >= 0.02 {
                        out.push(span.sub_span(s0, span.end));
                    }
                }
            }
        }
        let remaining: f64 = out.iter().map(|s| (s.end - s.start) * source_secs).sum();
        if out.is_empty() || remaining < 0.05_f64.min(source_secs * 0.2) {
            return false;
        }
        self.spans = out;
        self.normalize();
        true
    }

    /// 把过长的中间静音替换为 `target_ms` 的短停顿，首尾静音不在此处处理。
    pub fn shorten_silence(
        &mut self,
        peaks: &[f32],
        source_secs: f64,
        threshold_db: f32,
        min_ms: u32,
        target_ms: u32,
    ) -> usize {
        if source_secs <= 0.0 || peaks.is_empty() || target_ms == 0 {
            return 0;
        }
        let regions = dsp::detect_silence_regions(peaks, source_secs, threshold_db, min_ms)
            .into_iter()
            .filter(|(a, b)| *a > 0.0005 && *b < 0.9995 && b - a > 0.0005)
            .collect::<Vec<_>>();
        if regions.is_empty() {
            return 0;
        }
        let target_secs = f64::from(target_ms) / 1000.0;
        let mut out = Vec::new();
        for span in &self.spans {
            if span.silence {
                out.push(span.clone());
                continue;
            }
            let mut cursor = span.start;
            for (ra, rb) in &regions {
                let a = f64::from(*ra).max(cursor).max(span.start);
                let b = f64::from(*rb).min(span.end);
                if b - a <= 1e-5 {
                    continue;
                }
                if a - cursor > 1e-5 {
                    out.push(span.sub_span(cursor, a));
                }
                let orig_secs = (b - a) * source_secs;
                let speed = (orig_secs / target_secs).clamp(0.05, 64.0);
                out.push(Span {
                    start: a,
                    end: b,
                    speed,
                    silence: true,
                });
                cursor = b;
            }
            if span.end - cursor > 1e-5 {
                out.push(span.sub_span(cursor, span.end));
            }
        }
        let count = out.iter().filter(|s| s.silence).count();
        if count > 0 {
            self.spans = out;
            self.normalize();
        }
        count
    }

    pub fn sorted_markers(&self, source_secs: f64) -> Vec<Marker> {
        let mut list = self.markers.clone();
        list.retain(|m| m.position.is_finite() && m.position >= 0.0 && m.position <= source_secs);
        list.sort_by(|a, b| {
            a.position
                .partial_cmp(&b.position)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        list
    }

    pub fn apply_preset(
        &mut self,
        preset: &crate::config::ExportPreset,
        peaks: &[f32],
        source_secs: f64,
    ) {
        self.gain_db = 0.0;
        self.boost = preset.boost;
        self.fade = preset.fade;
        self.clear_voice = preset.clear_voice;
        self.speed = preset.speed.clamp(0.5, 2.0);
        self.bitrate_kbps = preset.bitrate_kbps;
        if preset.remove_silence {
            self.shorten_silence(
                peaks,
                source_secs,
                preset.silence_threshold_db,
                preset.silence_min_ms,
                preset.silence_target_ms,
            );
        }
    }
}

/// 标记切片的源比例区间；忽略首尾过近或重复标记，保证每段至少 0.05 秒。
pub fn split_ranges(markers: &[Marker], source_secs: f64) -> Vec<Range<f64>> {
    if source_secs <= 0.0 {
        return Vec::new();
    }
    let mut points: Vec<f64> = markers
        .iter()
        .filter(|m| m.position.is_finite())
        .map(|m| m.position.clamp(0.0, source_secs))
        .filter(|&t| t >= 0.05 && t <= source_secs - 0.05)
        .collect();
    points.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    points.dedup_by(|a, b| (*a - *b).abs() < 0.05);
    let mut bounds = Vec::with_capacity(points.len() + 2);
    bounds.push(0.0);
    bounds.extend(points.iter().map(|t| t / source_secs));
    bounds.push(1.0);
    bounds.windows(2).map(|w| w[0]..w[1]).collect()
}

pub fn decode_pcm(
    path: &Path,
    pending_wav: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<i16>> {
    let _apartment = Apartment::enter()?;
    let mut decoder = Decoder::open(path, pending_wav)?;
    let mut out = Vec::with_capacity((decoder.frames() as usize).min(48_000 * 600));
    let mut block = [0i16; 8192];
    loop {
        ensure!(!cancelled(), super::ExportCancelled);
        let n = decoder.read(&mut block)?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&block[..n]);
    }
    ensure!(!out.is_empty(), "录音中没有可处理的音频。");
    Ok(out)
}

fn decode_frames(
    decoder: &mut Decoder,
    start: u64,
    end: u64,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<i16>> {
    if start >= end {
        return Ok(Vec::new());
    }
    decoder.set_selection_frames(start, end)?;
    let mut out = Vec::with_capacity((end - start).min(MAX_PIECE_FRAMES) as usize);
    let mut block = [0i16; 8192];
    while decoder.position() < end {
        ensure!(!cancelled(), super::ExportCancelled);
        let n = decoder.read(&mut block)?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&block[..n]);
    }
    Ok(out)
}

fn stretch_piece(input: &[i16], speed: f64, silence: bool) -> Vec<i16> {
    if input.is_empty() || (speed - 1.0).abs() < 1e-6 {
        return input.to_vec();
    }
    if silence {
        let target = ((input.len() as f64) / speed).round().max(1.0) as usize;
        return (0..target)
            .map(|i| {
                let pos = (i as f64) * (input.len() as f64) / (target as f64);
                let idx = (pos as usize).min(input.len() - 1);
                input[idx]
            })
            .collect();
    }
    // 对长片段分 30 秒窗口做不变调变速，窗口间 24ms 重叠交叉淡化，限制内存占用。
    let speed = speed.clamp(0.1, 16.0) as f32;
    if input.len() as u64 <= MAX_PIECE_FRAMES {
        return dsp::time_stretch(input, speed, RATE);
    }
    let overlap = (RATE as usize) * 24 / 1000;
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < input.len() {
        let end = (pos + MAX_PIECE_FRAMES as usize).min(input.len());
        let mut part = dsp::time_stretch(&input[pos..end], speed, RATE);
        if pos > 0 {
            let n = overlap.min(part.len()).min(out.len());
            dsp::crossfade_join(&mut out, &part, n);
        } else {
            out.append(&mut part);
        }
        if end >= input.len() {
            break;
        }
        pos = end;
    }
    out
}

pub fn render_pcm(
    path: &Path,
    pending_wav: bool,
    doc: &EditDoc,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<i16>> {
    ensure!(!cancelled(), super::ExportCancelled);
    let _apartment = Apartment::enter()?;
    let mut decoder = Decoder::open(path, pending_wav)?;
    let total_frames = decoder.frames();
    ensure!(total_frames > 0, "录音中没有可导出的音频。");
    let mut doc = doc.clone();
    doc.normalize();

    let mut pcm: Vec<i16> = Vec::new();
    let multi = doc.spans.len() > 1
        || doc
            .spans
            .iter()
            .any(|s| s.silence || (s.speed - 1.0).abs() > 1e-6);
    for span in &doc.spans {
        let start = (span.start * total_frames as f64)
            .round()
            .clamp(0.0, total_frames as f64) as u64;
        let end = (span.end * total_frames as f64)
            .round()
            .clamp(0.0, total_frames as f64) as u64;
        if start >= end {
            continue;
        }
        // 每段内部按 30 秒块读取并做变速，拼接处统一微交叉淡化。
        let mut chunk_start = start;
        while chunk_start < end {
            let chunk_end = (chunk_start + MAX_PIECE_FRAMES).min(end);
            let raw = decode_frames(&mut decoder, chunk_start, chunk_end, cancelled)?;
            let speed = span.speed * f64::from(doc.speed);
            let stretched = stretch_piece(&raw, speed, span.silence);
            if pcm.is_empty() {
                pcm = stretched;
            } else {
                let fade = if multi { SPLICE_FADE } else { CLICK_GUARD };
                dsp::crossfade_join(&mut pcm, &stretched, fade);
            }
            chunk_start = chunk_end;
        }
    }
    drop(decoder);
    ensure!(!pcm.is_empty(), "所选片段没有可导出的音频。");

    if doc.clear_voice {
        dsp::apply_clear_voice(&mut pcm, RATE);
    }

    let peak = pcm
        .iter()
        .map(|s| s.unsigned_abs())
        .max()
        .unwrap_or(0)
        .max(1) as f32
        / 32768.0;
    let boost_db = if doc.boost && peak >= 0.0001 {
        (-2.0 - 20.0 * peak.log10()).clamp(0.0, 12.0)
    } else {
        0.0
    };
    let gain = 10f32.powf((doc.gain_db + boost_db) / 20.0);
    let n = pcm.len();
    let end_fade = if doc.fade {
        EDGE_FADE.min(n / 2)
    } else {
        CLICK_GUARD.min(n / 2)
    };
    for (i, s) in pcm.iter_mut().enumerate() {
        let mut v = f32::from(*s) * gain;
        if i < end_fade {
            let t = (i + 1) as f32 / (end_fade + 1) as f32;
            v *= t;
        } else if n - i <= end_fade {
            let t = (n - i) as f32 / (end_fade + 1) as f32;
            v *= t;
        }
        *s = v.round().clamp(-32700.0, 32700.0) as i16;
    }
    Ok(pcm)
}

pub fn render_selection_pcm(
    path: &Path,
    pending_wav: bool,
    doc: &EditDoc,
    selection: Option<Range<f32>>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<i16>> {
    let pcm = render_pcm(path, pending_wav, doc, cancelled)?;
    slice_pcm(&pcm, selection)
}

pub fn slice_pcm(pcm: &[i16], selection: Option<Range<f32>>) -> Result<Vec<i16>> {
    let Some(range) = selection else {
        return Ok(pcm.to_vec());
    };
    ensure!(
        range.start >= 0.0 && range.end <= 1.0 && range.start < range.end,
        "请选择录音中的有效片段。"
    );
    let start = (f64::from(range.start) * pcm.len() as f64).round() as usize;
    let end = ((f64::from(range.end) * pcm.len() as f64).round() as usize).min(pcm.len());
    ensure!(start < end, "所选片段不足一个采样帧。");
    Ok(pcm[start..end].to_vec())
}

pub fn write_pcm_wav(pcm: &[i16], dest: &Path) -> Result<()> {
    ensure!(!pcm.is_empty(), "没有可写入的音频。");
    let mut writer = Writer::create(dest)?;
    let mut offset = 0;
    while offset < pcm.len() {
        let end = (offset + 8192).min(pcm.len());
        let bytes = unsafe {
            std::slice::from_raw_parts(pcm.as_ptr().add(offset).cast::<u8>(), (end - offset) * 2)
        };
        writer.append(bytes)?;
        offset = end;
    }
    writer.finish()?;
    Ok(())
}

pub fn export_doc(
    path: &Path,
    pending_wav: bool,
    destination: &Path,
    format: AudioFormat,
    doc: &EditDoc,
    selection: Option<Range<f32>>,
    cancelled: impl Fn() -> bool,
) -> Result<()> {
    ensure!(!cancelled(), super::ExportCancelled);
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
    let pcm = render_selection_pcm(path, pending_wav, doc, selection, &cancelled)?;
    ensure!(!cancelled(), super::ExportCancelled);
    persist_pcm(
        &pcm,
        destination,
        format,
        doc.bitrate_kbps,
        folder,
        &cancelled,
    )
}

fn persist_pcm(
    pcm: &[i16],
    destination: &Path,
    format: AudioFormat,
    bitrate_kbps: u32,
    folder: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    let (file, wav) = tempfile::Builder::new()
        .suffix(".wav")
        .tempfile_in(folder)?
        .into_parts();
    drop(file);
    let _ = std::fs::remove_file(&wav);
    write_pcm_wav(pcm, &wav)?;
    ensure!(!cancelled(), super::ExportCancelled);
    if format == AudioFormat::Wav {
        wav.persist_noclobber(destination)?;
    } else {
        encode_opts(&wav, destination, format, bitrate_kbps, Some(cancelled))?;
    }
    Ok(())
}

/// 把多段录音按顺序合并为一份新文件，衔接处 15ms 交叉淡化。
pub fn merge_files(
    sources: &[(PathBuf, bool)],
    destination: &Path,
    format: AudioFormat,
    bitrate_kbps: u32,
    cancelled: impl Fn() -> bool,
) -> Result<()> {
    ensure!(sources.len() >= 2, "合并至少需要两条录音。");
    ensure!(
        !destination.try_exists()?,
        "同名文件已存在，请换一个文件名。"
    );
    let folder = destination.parent().context("没有选择保存文件夹。")?;
    let mut pcm: Vec<i16> = Vec::new();
    for (index, (path, pending)) in sources.iter().enumerate() {
        ensure!(!cancelled(), super::ExportCancelled);
        let part = decode_pcm(path, *pending, &cancelled)?;
        if index == 0 {
            pcm = part;
        } else {
            dsp::crossfade_join(&mut pcm, &part, SPLICE_FADE * 2);
        }
    }
    ensure!(!pcm.is_empty(), "合并结果为空。");
    persist_pcm(&pcm, destination, format, bitrate_kbps, folder, &cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Marker;

    fn write_tone(path: &Path, segments: &[(f32, f32)]) -> u64 {
        let mut pcm = Vec::new();
        for (secs, freq) in segments {
            let count = (*secs * RATE as f32).round() as usize;
            for i in 0..count {
                let t = i as f32 / RATE as f32;
                let v = ((t * freq * std::f32::consts::TAU).sin() * 0.5 * 32767.0).round() as i16;
                pcm.push(v);
            }
        }
        write_pcm_wav(&pcm, path).unwrap();
        pcm.len() as u64
    }

    #[test]
    fn delete_middle_removes_region_and_maps_timeline() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("src.wav");
        write_tone(&path, &[(4.0, 220.0), (2.0, 2200.0), (4.0, 330.0)]);
        let mut doc = EditDoc::full();
        let changed = doc.delete_range(0.4..0.6, 10.0);
        assert!(changed);
        assert_eq!(doc.spans.len(), 2);
        assert!((doc.spans[0].end - 0.4).abs() < 1e-6);
        assert!((doc.spans[1].start - 0.6).abs() < 1e-6);
        assert!((doc.base_seconds(10.0) - 8.0).abs() < 1e-6);

        let pcm = render_pcm(&path, false, &doc, &|| false)?;
        let secs = pcm.len() as f64 / RATE as f64;
        assert!(
            (secs - 8.0).abs() < 0.05,
            "渲染时长应为 8s 左右，实际 {secs}"
        );
        // 原 4..6s 的 2200Hz 口误段已被挖除：输出 0..4s 仍是 220Hz（原 0..4s），4.2..5.5s 已接到 330Hz（原 6..7.3s）。
        let hz_at = |t0: f64, t1: f64| -> f64 {
            let from = (RATE as f64 * t0) as usize;
            let to = (RATE as f64 * t1) as usize;
            let window = &pcm[from..to];
            let crossings = window
                .windows(2)
                .filter(|w| (w[0] < 0 && w[1] >= 0) || (w[0] >= 0 && w[1] < 0))
                .count();
            crossings as f64 / ((to - from) as f64 / RATE as f64) / 2.0
        };
        let hz_before = hz_at(3.0, 3.9);
        let hz_after = hz_at(4.2, 5.5);
        assert!(
            (hz_before - 220.0).abs() < 8.0,
            "删除前段应保持 220Hz，实际 {hz_before:.1}Hz"
        );
        assert!(
            (hz_after - 330.0).abs() < 12.0,
            "删除后段应接到 330Hz，实际 {hz_after:.1}Hz"
        );
        Ok(())
    }

    #[test]
    fn keep_range_and_undo_like_spans_preserve_selection_only() {
        let mut doc = EditDoc::full();
        assert!(doc.keep_range(0.25..0.75, 20.0));
        assert_eq!(doc.spans.len(), 1);
        assert!((doc.spans[0].start - 0.25).abs() < 1e-6);
        assert!((doc.spans[0].end - 0.75).abs() < 1e-6);
        // 不允许把整条录音全部删空。
        assert!(!doc.delete_range(0.0..1.0, 20.0));
        assert!((doc.spans[0].end - doc.spans[0].start) * 20.0 >= 10.0 - 1e-6);
    }

    #[test]
    fn timeline_source_roundtrip_with_speed_and_cuts() {
        let mut doc = EditDoc {
            spans: vec![
                Span {
                    start: 0.0,
                    end: 0.3,
                    speed: 1.0,
                    silence: false,
                },
                Span {
                    start: 0.5,
                    end: 1.0,
                    speed: 2.0,
                    silence: false,
                },
            ],
            ..EditDoc::full()
        };
        doc.normalize();
        // 第一段 base_len = 0.3*10 = 3s，第二段 base_len = 0.5*10/2 = 2.5s，总 5.5s。
        assert!((doc.base_seconds(10.0) - 5.5).abs() < 1e-9);
        let mid_first = doc.timeline_to_source(1.5 / 5.5, 10.0);
        assert!((mid_first - 0.15).abs() < 1e-6);
        let tl = doc.source_to_timeline(0.75, 10.0);
        assert!((tl - (3.0 + 1.25) / 5.5).abs() < 1e-6);
    }

    #[test]
    fn silence_shortener_keeps_head_and_tail_and_shortens_middle() {
        // 20 秒音频，峰值每秒 10 个 bins，共 200 bins。
        // 0..3s 与 17..20s 为静音，8..12s 为中间 4 秒长停顿。
        let mut peaks = vec![0.2f32; 200];
        for p in &mut peaks[0..30] {
            *p = 0.0005;
        }
        for p in &mut peaks[80..120] {
            *p = 0.0005;
        }
        for p in &mut peaks[170..200] {
            *p = 0.0005;
        }
        let mut doc = EditDoc::full();
        let count = doc.shorten_silence(&peaks, 20.0, -45.0, 800, 250);
        assert_eq!(count, 1, "首尾静音不参与中间停顿压缩");
        let out = doc.output_seconds(20.0);
        assert!((out - 16.25).abs() < 0.05, "期望 16.25s，实际 {out}");
    }

    #[test]
    fn export_with_speed_and_selection_rounds_like_preview_and_never_overwrites() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("src.wav");
        write_tone(&src, &[(8.0, 300.0)]);
        let mut doc = EditDoc::full();
        doc.speed = 1.25;
        doc.bitrate_kbps = 96;
        let full_len = render_pcm(&src, false, &doc, &|| false)?.len();
        let selection = Some(0.25f32..0.75f32);
        let out = dir.path().join("out.wav");
        export_doc(
            &src,
            false,
            &out,
            AudioFormat::Wav,
            &doc,
            selection.clone(),
            || false,
        )?;
        let meta = std::fs::metadata(&out)?;
        let expected_samples = {
            let start = (0.25f64 * full_len as f64).round() as usize;
            let end = (0.75f64 * full_len as f64).round() as usize;
            end - start
        };
        assert_eq!(meta.len(), 44 + (expected_samples as u64) * 2);
        assert!(
            export_doc(&src, false, &out, AudioFormat::Wav, &doc, selection, || {
                false
            })
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn split_ranges_filters_dense_and_boundary_markers() {
        let markers = vec![
            Marker {
                position: 0.01,
                ..Marker::default()
            },
            Marker {
                position: 4.0,
                label: "b".into(),
                ..Marker::default()
            },
            Marker {
                position: 2.0,
                label: "a".into(),
                ..Marker::default()
            },
            Marker {
                position: 2.01,
                ..Marker::default()
            },
            Marker {
                position: 10.0,
                ..Marker::default()
            },
        ];
        let ranges = split_ranges(&markers, 10.0);
        assert_eq!(ranges, vec![0.0..0.2, 0.2..0.4, 0.4..1.0]);
    }

    #[test]
    fn merge_two_files_joins_smoothly() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let a = dir.path().join("a.wav");
        let b = dir.path().join("b.wav");
        write_tone(&a, &[(1.0, 200.0)]);
        write_tone(&b, &[(1.0, 400.0)]);
        let dest = dir.path().join("merged.wav");
        merge_files(
            &[(a, false), (b, false)],
            &dest,
            AudioFormat::Wav,
            0,
            || false,
        )?;
        let len = std::fs::metadata(&dest)?.len();
        let frames = (len - 44) / 2;
        let expected = 2 * RATE as u64 - (SPLICE_FADE * 2) as u64;
        assert!((frames as i64 - expected as i64).unsigned_abs() < 64);
        Ok(())
    }
}
