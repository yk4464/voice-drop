use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, bail, ensure};
use tempfile::{Builder, TempPath};
use windows::Win32::Media::Audio::{WAVE_FORMAT_PCM, WAVEFORMATEX};

use super::RATE;

pub(super) const HEADER_BYTES: u64 = 44;

pub(super) const FORMAT: WAVEFORMATEX = WAVEFORMATEX {
    wFormatTag: WAVE_FORMAT_PCM as u16,
    nChannels: 1,
    nSamplesPerSec: RATE,
    nAvgBytesPerSec: RATE * 2,
    nBlockAlign: 2,
    wBitsPerSample: 16,
    cbSize: 0,
};

pub(super) struct Writer {
    file: File,
    bytes: u32,
    saved: u32,
}

pub(super) fn peak(pcm: &[u8]) -> f32 {
    let peak = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&s| i16::from_le_bytes(s).unsigned_abs())
        .max()
        .unwrap_or(0);
    f32::from(peak) / 32768.0
}

impl Writer {
    pub fn create(path: &Path) -> Result<Self> {
        let file = File::options()
            .write(true)
            .create_new(true)
            .share_mode(1)
            .open(path)?;
        Self::from_file(file)
    }

    pub(super) fn from_file(file: File) -> Result<Self> {
        let mut writer = Self {
            file,
            bytes: 0,
            saved: 0,
        };
        writer.write_header()?;
        Ok(writer)
    }

    pub fn append(&mut self, pcm: &[u8]) -> Result<f32> {
        ensure!(pcm.len().is_multiple_of(2), "采样帧不完整。");
        ensure!(
            pcm.len() <= (u32::MAX - 36 - self.bytes) as usize,
            "录音达到 WAV 格式的文件大小上限。"
        );
        self.file.write_all(pcm)?;
        self.bytes += pcm.len() as u32;
        // 定期回填长度，让未正常结束的录音也能直接播放到上次回填的位置。
        if self.bytes - self.saved >= FORMAT.nAvgBytesPerSec {
            self.write_header()?;
        }
        Ok(peak(pcm))
    }

    fn write_header(&mut self) -> Result<()> {
        self.file.rewind()?;
        self.file.write_all(&pcm_header(self.bytes))?;
        self.file
            .seek(SeekFrom::Start(HEADER_BYTES + u64::from(self.bytes)))?;
        self.saved = self.bytes;
        Ok(())
    }

    pub fn duration(&self) -> Duration {
        Duration::from_secs_f64(f64::from(self.bytes) / f64::from(FORMAT.nAvgBytesPerSec))
    }

    pub fn finish(mut self) -> Result<Duration> {
        if self.saved != self.bytes {
            self.write_header()?;
        }
        Ok(self.duration())
    }
}

fn pcm_header(bytes: u32) -> [u8; 44] {
    let mut header = [0; 44];
    header[..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&(36 + bytes).to_le_bytes());
    header[8..16].copy_from_slice(b"WAVEfmt ");
    header[16..20].copy_from_slice(&16_u32.to_le_bytes());
    header[20..22].copy_from_slice(&FORMAT.wFormatTag.to_le_bytes());
    header[22..24].copy_from_slice(&FORMAT.nChannels.to_le_bytes());
    header[24..28].copy_from_slice(&FORMAT.nSamplesPerSec.to_le_bytes());
    header[28..32].copy_from_slice(&FORMAT.nAvgBytesPerSec.to_le_bytes());
    header[32..34].copy_from_slice(&FORMAT.nBlockAlign.to_le_bytes());
    header[34..36].copy_from_slice(&FORMAT.wBitsPerSample.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..].copy_from_slice(&bytes.to_le_bytes());
    header
}

// 只有录音器还没来得及回填长度的固定布局才有尾音，普通 WAV 的附加块不属于音频。
fn unsaved_tail(input: &mut File) -> Result<Option<u32>> {
    let bytes = input.metadata()?.len().saturating_sub(HEADER_BYTES);
    if bytes == 0 {
        return Ok(None);
    }
    let mut header = [0; 44];
    input.read_exact(&mut header)?;
    let saved = u32::from_le_bytes(header[40..].try_into()?);
    if u64::from(saved) >= bytes
        || saved > u32::MAX - 36
        || !saved.is_multiple_of(2)
        || header != pcm_header(saved)
    {
        return Ok(None);
    }
    ensure!(
        bytes <= u64::from(u32::MAX - 36) && bytes.is_multiple_of(2),
        "录音长度异常，已保留原始 WAV，请检查待处理文件。"
    );
    Ok(Some(bytes as u32))
}

pub(super) fn recover_capture(source: &Path, dir: &Path) -> Result<Option<TempPath>> {
    let mut input = File::options().read(true).share_mode(1).open(source)?;
    let Some(bytes) = unsaved_tail(&mut input)? else {
        return Ok(None);
    };
    let mut copy = Builder::new().suffix(".wav").tempfile_in(dir)?;
    copy.write_all(&pcm_header(bytes))?;
    ensure!(
        io::copy(&mut input, &mut copy)? == u64::from(bytes),
        "恢复时录音长度发生变化，已保留原始 WAV。"
    );
    Ok(Some(copy.into_temp_path()))
}

pub(super) struct Wave {
    pub offset: u64,
    pub bytes: u32,
    pub format: WAVEFORMATEX,
}

impl Wave {
    pub(super) fn read_pending(file: &mut File) -> Result<Self> {
        if let Some(bytes) = unsaved_tail(file)? {
            return Ok(Self {
                offset: HEADER_BYTES,
                bytes,
                format: FORMAT,
            });
        }
        file.rewind()?;
        Self::read(file)
    }

    pub fn read(file: &mut File) -> Result<Self> {
        let mut header = [0; 12];
        file.read_exact(&mut header)?;
        let end = u64::from(u32::from_le_bytes(header[4..8].try_into()?)) + 8;
        ensure!(
            &header[..4] == b"RIFF" && &header[8..] == b"WAVE" && end <= file.metadata()?.len(),
            "WAV 文件头无效或文件被截断。"
        );

        // 允许 RIFF 附加块和奇数长度块的对齐字节。
        let mut format = None;
        let mut pos = 12;
        while pos + 8 <= end {
            file.seek(SeekFrom::Start(pos))?;
            file.read_exact(&mut header[..8])?;
            let bytes = u32::from_le_bytes(header[4..8].try_into()?);
            let offset = pos + 8;
            pos = offset + u64::from(bytes);
            ensure!(pos <= end, "WAV 中的数据块不完整。");
            pos += pos & 1;
            match &header[..4] {
                b"fmt " if bytes >= 16 => {
                    let mut f = [0; 16];
                    file.read_exact(&mut f)?;
                    let fmt = WAVEFORMATEX {
                        wFormatTag: u16::from_le_bytes(f[..2].try_into()?),
                        nChannels: u16::from_le_bytes(f[2..4].try_into()?),
                        nSamplesPerSec: u32::from_le_bytes(f[4..8].try_into()?),
                        nAvgBytesPerSec: u32::from_le_bytes(f[8..12].try_into()?),
                        nBlockAlign: u16::from_le_bytes(f[12..14].try_into()?),
                        wBitsPerSample: u16::from_le_bytes(f[14..].try_into()?),
                        cbSize: 0,
                    };
                    ensure!(
                        fmt.wFormatTag != 0
                            && fmt.nChannels != 0
                            && fmt.nSamplesPerSec != 0
                            && fmt.nBlockAlign != 0,
                        "WAV 格式参数无效。"
                    );
                    format = Some(fmt);
                }
                b"data" if bytes != 0 => {
                    let Some(format) = format else { continue };
                    let wave = Self {
                        offset,
                        bytes,
                        format,
                    };
                    ensure!(
                        !wave.is_pcm() || bytes.is_multiple_of(u32::from(wave.format.nBlockAlign)),
                        "WAV 中含有残缺的采样帧。"
                    );
                    return Ok(wave);
                }
                _ => {}
            }
        }
        bail!("WAV 缺少有效的音频数据。")
    }

    pub fn is_pcm(&self) -> bool {
        matches!(self.format.wFormatTag, 1 | 3 | 0xfffe)
    }
}
