use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use tempfile::{Builder, TempPath};
use windows::Media::MediaProperties::{
    AudioEncodingProperties, AudioEncodingQuality, MediaEncodingProfile,
};
use windows::Media::Transcoding::MediaTranscoder;
use windows::Storage::StorageFile;
use windows::core::HSTRING;

use super::{Apartment, RATE, wave::Wave, wave::recover_capture};
use crate::model::AudioFormat;

mod opus;
pub use opus::LiveOpus;

pub(crate) fn encode_pending(source: &Path, dest: &Path, format: AudioFormat) -> Result<()> {
    let dir = dest.parent().context("缺少录音保存目录。")?;
    let Some(recovered) = recover_capture(source, dir)? else {
        return encode(source, dest, format);
    };
    if format == AudioFormat::Wav {
        recovered.persist_noclobber(dest)?;
        return Ok(());
    }
    encode(&recovered, dest, format)
}

pub fn encode(source: &Path, dest: &Path, format: AudioFormat) -> Result<()> {
    encode_checked(source, dest, format, None)
}

pub fn encode_with_bitrate(
    source: &Path,
    dest: &Path,
    format: AudioFormat,
    bitrate_kbps: u32,
) -> Result<()> {
    encode_opts(source, dest, format, bitrate_kbps, None)
}

pub(super) fn encode_checked(
    source: &Path,
    dest: &Path,
    format: AudioFormat,
    cancelled: Option<&dyn Fn() -> bool>,
) -> Result<()> {
    encode_opts(source, dest, format, 0, cancelled)
}

pub(super) fn encode_opts(
    source: &Path,
    dest: &Path,
    format: AudioFormat,
    bitrate_kbps: u32,
    cancelled: Option<&dyn Fn() -> bool>,
) -> Result<()> {
    let mut input = File::open(source)?;
    let wave = Wave::read(&mut input).context("无法读取原始 WAV 录音。")?;
    // Windows AAC 编码器对一帧以内的 PCM 可能报告成功却生成空容器。
    // 统一在编码前拦截，防止极短的中断录音重试后被当作已完成而删除原件。
    if format == AudioFormat::M4a && wave.is_pcm() {
        let samples = u64::from(wave.bytes / u32::from(wave.format.nBlockAlign));
        ensure!(
            samples * u64::from(RATE) > 1024 * u64::from(wave.format.nSamplesPerSec),
            "片段太短，请选取至少 22 毫秒，或导出为 WAV、Opus。"
        );
    }
    let dir = dest.parent().context("缺少录音保存目录。")?;
    let suffix = format!(".{}", format.extension());
    let mut temp = Builder::new().suffix(&suffix).tempfile_in(dir)?;
    let path = match format {
        AudioFormat::Wav => {
            input.rewind()?;
            io::copy(&mut input, &mut temp)?;
            temp.into_temp_path()
        }
        AudioFormat::Ogg => {
            opus::encode(
                &mut input,
                temp.as_file_mut(),
                &wave,
                bitrate_kbps,
                cancelled,
            )?;
            temp.into_temp_path()
        }
        AudioFormat::Mp3 | AudioFormat::M4a => {
            let path = temp.into_temp_path();
            let mp3 = matches!(format, AudioFormat::Mp3);
            if mp3 && wave.is_pcm() {
                let padded = pad_mp3(&mut input, &wave, dir, cancelled)?;
                transcode(&padded, &path, true, bitrate_kbps, cancelled)?;
                trim_mp3(&path, &wave)?;
            } else {
                drop(input);
                transcode(source, &path, mp3, bitrate_kbps, cancelled)?;
            }
            path
        }
    };
    ensure!(path.metadata()?.len() > 0, "编码器没有输出音频。");
    ensure!(
        !cancelled.is_some_and(|stop| stop()),
        super::ExportCancelled
    );
    // 在同一目录中完成改名，遇到同名文件时保留原始 WAV 和已有成品。
    path.persist_noclobber(dest)?;
    Ok(())
}

fn storage_file(path: &Path) -> Result<StorageFile> {
    let path = std::path::absolute(path)?;
    Ok(StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_path()))?.join()?)
}

fn transcode(
    source: &Path,
    destination: &Path,
    mp3: bool,
    bitrate_kbps: u32,
    cancelled: Option<&dyn Fn() -> bool>,
) -> Result<()> {
    let _apartment = Apartment::enter()?;
    let input = storage_file(source)?;
    let output = storage_file(destination)?;
    let quality = AudioEncodingQuality::High;
    let bitrate = if bitrate_kbps > 0 {
        bitrate_kbps.saturating_mul(1000)
    } else {
        0
    };
    let profile = if mp3 {
        let profile = MediaEncodingProfile::CreateMp3(quality)?;
        profile.SetAudio(&AudioEncodingProperties::CreateMp3(
            RATE,
            1,
            if bitrate > 0 { bitrate } else { MP3_BITRATE },
        )?)?;
        profile
    } else {
        let profile = MediaEncodingProfile::CreateM4a(quality)?;
        profile.SetAudio(&AudioEncodingProperties::CreateAac(
            RATE,
            1,
            if bitrate > 0 { bitrate } else { 96_000 } as _,
        )?)?;
        profile
    };
    let transcoder = MediaTranscoder::new()?;
    let prepared = transcoder
        .PrepareFileTranscodeAsync(&input, &output, &profile)?
        .join()?;
    ensure!(
        prepared.CanTranscode()?,
        "系统无法编码音频，原因码为 {}。",
        prepared.FailureReason()?.0
    );
    let Some(cancelled) = cancelled else {
        prepared.TranscodeAsync()?.join()?;
        return Ok(());
    };
    ensure!(!cancelled(), super::ExportCancelled);
    let operation = prepared.TranscodeAsync()?;
    let (sender, done) = mpsc::channel();
    operation.when(move |result| {
        let _ = sender.send(result);
    })?;
    loop {
        match done.recv_timeout(Duration::from_millis(50)) {
            Ok(result) => return Ok(result?),
            Err(RecvTimeoutError::Timeout) if cancelled() => {
                // Windows 取消转码是异步的，等系统释放临时文件后再让它们析构。
                let cancel = operation.Cancel();
                let _completion = done.recv()?;
                cancel.context("系统无法取消转码。")?;
                bail!(super::ExportCancelled);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => bail!("未能获取系统转码结果。"),
        }
    }
}

const MP3_SAMPLES: u64 = 1152;
const MP3_BITRATE: u32 = 128_000;
const MP3_FRAME_BYTES: u64 = MP3_SAMPLES * (MP3_BITRATE as u64 / 8) / RATE as u64;

// Windows MP3 编码器可能丢弃末尾的缓存。只在临时输入里补齐五帧静音。
fn pad_mp3(
    input: &mut File,
    wave: &Wave,
    dir: &Path,
    cancelled: Option<&dyn Fn() -> bool>,
) -> Result<TempPath> {
    let fmt = wave.format;
    let padding = u64::from(fmt.nSamplesPerSec) * 5 * MP3_SAMPLES / u64::from(RATE)
        * u64::from(fmt.nBlockAlign);
    let len = wave.offset + u64::from(wave.bytes);
    let size = u32::try_from(len + padding - 8).context("录音太长，无法补齐 MP3 尾帧。")?;
    let mut padded = Builder::new().suffix(".wav").tempfile_in(dir)?;
    input.rewind()?;
    let mut remaining = len;
    while remaining > 0 {
        ensure!(
            !cancelled.is_some_and(|stop| stop()),
            super::ExportCancelled
        );
        let chunk = remaining.min(1024 * 1024);
        ensure!(
            io::copy(&mut input.take(chunk), &mut padded)? == chunk,
            "原始录音已被截断。"
        );
        remaining -= chunk;
    }
    let silence = if fmt.wBitsPerSample == 8 { 128 } else { 0 };
    io::copy(&mut io::repeat(silence).take(padding), &mut padded)?;
    padded.seek(SeekFrom::Start(4))?;
    padded.write_all(&size.to_le_bytes())?;
    padded.seek(SeekFrom::Start(wave.offset - 4))?;
    padded.write_all(&(wave.bytes + padding as u32).to_le_bytes())?;
    Ok(padded.into_temp_path())
}

fn trim_mp3(path: &Path, wave: &Wave) -> Result<()> {
    let mut file = File::options().read(true).write(true).open(path)?;
    let mut header = [0; 10];
    file.read_exact(&mut header)?;
    let start = if header.starts_with(b"ID3") {
        if header[5] != 0 || header[6..].iter().any(|&b| b >= 128) {
            return Ok(());
        }
        10 + header[6..]
            .iter()
            .fold(0_u64, |n, &b| (n << 7) | u64::from(b))
    } else {
        0
    };
    let samples = u64::from(wave.bytes) * u64::from(RATE)
        / u64::from(wave.format.nBlockAlign)
        / u64::from(wave.format.nSamplesPerSec);
    let limit = start + (samples.div_ceil(MP3_SAMPLES) + 2) * MP3_FRAME_BYTES;
    let len = file.metadata()?.len();
    if len <= limit || !(len - start).is_multiple_of(MP3_FRAME_BYTES) {
        return Ok(());
    }
    // 仅裁剪确认过的 48 kHz、128 kbps 单声道固定码率帧，保留两帧编解码延迟。
    for pos in (limit..len).step_by(MP3_FRAME_BYTES as usize) {
        file.seek(SeekFrom::Start(pos))?;
        file.read_exact(&mut header[..4])?;
        if header[0] != 0xff
            || header[1] & 0xfe != 0xfa
            || header[2] & 0xfe != 0x94
            || header[3] & 0xc0 != 0xc0
        {
            return Ok(());
        }
    }
    file.set_len(limit)?;
    Ok(())
}
