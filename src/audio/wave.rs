use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, bail, ensure};
use windows::Win32::Media::Audio::{WAVE_FORMAT_PCM, WAVEFORMATEX};

use super::RATE;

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

impl Writer {
    pub fn create(path: &Path) -> Result<Self> {
        let file = File::options()
            .write(true)
            .create_new(true)
            .share_mode(1)
            .open(path)?;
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
        // 定期回填长度，进程意外退出时，已写入的整秒录音仍可恢复。
        if self.bytes - self.saved >= FORMAT.nAvgBytesPerSec {
            self.write_header()?;
        }
        let peak = pcm
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&s| i16::from_le_bytes(s).unsigned_abs())
            .max()
            .unwrap_or(0);
        Ok(f32::from(peak) / 32768.0)
    }

    fn write_header(&mut self) -> Result<()> {
        let mut header = [0; 44];
        header[..4].copy_from_slice(b"RIFF");
        header[4..8].copy_from_slice(&(36 + self.bytes).to_le_bytes());
        header[8..16].copy_from_slice(b"WAVEfmt ");
        header[16..20].copy_from_slice(&16_u32.to_le_bytes());
        header[20..22].copy_from_slice(&FORMAT.wFormatTag.to_le_bytes());
        header[22..24].copy_from_slice(&FORMAT.nChannels.to_le_bytes());
        header[24..28].copy_from_slice(&FORMAT.nSamplesPerSec.to_le_bytes());
        header[28..32].copy_from_slice(&FORMAT.nAvgBytesPerSec.to_le_bytes());
        header[32..34].copy_from_slice(&FORMAT.nBlockAlign.to_le_bytes());
        header[34..36].copy_from_slice(&FORMAT.wBitsPerSample.to_le_bytes());
        header[36..40].copy_from_slice(b"data");
        header[40..].copy_from_slice(&self.bytes.to_le_bytes());
        self.file.rewind()?;
        self.file.write_all(&header)?;
        self.file
            .seek(SeekFrom::Start(44 + u64::from(self.bytes)))?;
        self.saved = self.bytes;
        Ok(())
    }

    pub fn finish(mut self) -> Result<Duration> {
        if self.saved != self.bytes {
            self.write_header()?;
        }
        Ok(Duration::from_secs_f64(
            f64::from(self.bytes) / f64::from(FORMAT.nAvgBytesPerSec),
        ))
    }
}

pub(super) struct Wave {
    pub offset: u64,
    pub bytes: u32,
    pub format: WAVEFORMATEX,
}

impl Wave {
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
