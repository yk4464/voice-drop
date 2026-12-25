mod media;
mod opus;

#[cfg(test)]
mod tests;

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    ops::Range,
    path::Path,
};

use anyhow::{Result, bail, ensure};

use super::{RATE, wave::Wave};

enum Source {
    Wave(File, u64),
    Opus(Box<opus::Stream>),
    Media(media::Stream),
}

pub(super) struct Decoder {
    source: Source,
    frames: u64,
    selection: Range<u64>,
    gain: f32,
    position: u64,
    packet: Vec<i16>,
    cursor: usize,
}

impl Decoder {
    pub(super) fn open(path: &Path, pending_wav: bool) -> Result<Self> {
        let extension = path.extension().unwrap_or_default().to_ascii_lowercase();
        let (source, frames) = match extension.to_str() {
            Some("wav") => {
                let mut file = File::open(path)?;
                let wave = if pending_wav {
                    Wave::read_pending(&mut file)?
                } else {
                    Wave::read(&mut file)?
                };
                let fmt = wave.format;
                ensure!(
                    fmt.wFormatTag == 1
                        && fmt.nChannels == 1
                        && fmt.nSamplesPerSec == RATE
                        && fmt.wBitsPerSample == 16
                        && fmt.nBlockAlign == 2,
                    "试听需要 48 kHz、16 位的单声道 PCM 录音。"
                );
                file.seek(SeekFrom::Start(wave.offset))?;
                (Source::Wave(file, wave.offset), u64::from(wave.bytes / 2))
            }
            Some("ogg") => {
                let (stream, frames) = opus::Stream::open(File::open(path)?)?;
                (Source::Opus(Box::new(stream)), frames)
            }
            Some("m4a" | "mp3") => {
                let (stream, frames) = media::Stream::open(path)?;
                (Source::Media(stream), frames)
            }
            _ => bail!("不支持此录音格式。"),
        };
        ensure!(frames > 0, "录音中没有可播放的音频。");
        Ok(Self {
            source,
            frames,
            selection: 0..frames,
            gain: 1.,
            position: 0,
            packet: Vec::new(),
            cursor: 0,
        })
    }

    pub(super) fn open_range(
        path: &Path,
        pending_wav: bool,
        edit: impl Into<super::Excerpt>,
    ) -> Result<Self> {
        let edit = edit.into();
        let range = &edit.range;
        ensure!(
            range.start >= 0. && range.end <= 1. && range.start < range.end,
            "请选择录音中的有效片段。"
        );
        let mut decoder = Self::open(path, pending_wav)?;
        decoder.gain = edit.gain();
        let frame = |fraction| (f64::from(fraction) * decoder.frames as f64).round() as u64;
        let start = frame(range.start);
        let end = frame(range.end).min(decoder.frames);
        ensure!(start < end, "所选片段不足一个采样帧。");
        // 在解码层限制读和跳转，试听和导出使用相同的起止帧，结束帧不计入选区。
        decoder.selection = start..end;
        if start != 0 {
            decoder.seek(start)?;
        }
        Ok(decoder)
    }

    pub(super) fn set_selection_frames(&mut self, start: u64, end: u64) -> Result<()> {
        ensure!(
            start < end && end <= self.frames,
            "所选片段超出录音范围。"
        );
        self.selection = start..end;
        self.seek(start)?;
        Ok(())
    }

    pub(super) fn frames(&self) -> u64 {
        self.frames
    }

    pub(super) fn position(&self) -> u64 {
        self.position
    }

    pub(super) fn end_frame(&self) -> u64 {
        self.selection.end
    }

    pub(super) fn seek(&mut self, frame: u64) -> Result<()> {
        let frame = frame.clamp(self.selection.start, self.selection.end);
        if frame < self.selection.end {
            match &mut self.source {
                Source::Wave(file, start) => {
                    file.seek(SeekFrom::Start(*start + frame * 2))?;
                }
                Source::Opus(stream) => stream.seek(frame)?,
                Source::Media(stream) => stream.seek(frame)?,
            }
        }
        self.position = frame;
        self.packet.clear();
        self.cursor = 0;
        Ok(())
    }

    pub(super) fn read(&mut self, output: &mut [i16]) -> Result<usize> {
        let len = output
            .len()
            .min((self.selection.end - self.position) as usize);
        let mut written = 0;
        while written < len {
            if self.cursor == self.packet.len() {
                self.cursor = match &mut self.source {
                    Source::Wave(file, _) => {
                        // Windows x64 的 i16 与 WAV 的小端 PCM 布局相同，所有位模式均有效。
                        let bytes = unsafe {
                            std::slice::from_raw_parts_mut(output.as_mut_ptr().cast(), len * 2)
                        };
                        file.read_exact(bytes)?;
                        written = len;
                        break;
                    }
                    Source::Opus(stream) => stream.decode(&mut self.packet)?,
                    Source::Media(stream) => stream.decode(&mut self.packet)?,
                };
                if self.packet.is_empty() {
                    break;
                }
            }
            let count = (len - written).min(self.packet.len() - self.cursor);
            output[written..written + count]
                .copy_from_slice(&self.packet[self.cursor..self.cursor + count]);
            self.cursor += count;
            written += count;
        }
        if self.gain != 1. {
            // 试听与导出共用这一步，整数饱和转换避免峰值越界时回绕。
            for sample in &mut output[..written] {
                *sample = (f32::from(*sample) * self.gain).round() as i16;
            }
        }
        self.position += written as u64;
        Ok(written)
    }
}
