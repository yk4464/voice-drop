use std::{path::Path, ptr};

use anyhow::{Context, Result, ensure};
use windows::{
    Win32::{
        Foundation::HMODULE,
        Media::MediaFoundation::*,
        System::{
            Com::StructuredStorage::PROPVARIANT,
            LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        },
    },
    core::{GUID, HSTRING, Owned, PCWSTR, w},
};

use super::RATE;

const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
const TICKS: u64 = 10_000_000;

struct Platform {
    _modules: [Owned<HMODULE>; 2],
}

impl Platform {
    fn start() -> Result<Self> {
        // 这两个 DLL 由链接器延迟导入。先确认系统已安装媒体组件，再调用其导出函数。
        let load = |name: PCWSTR| unsafe {
            LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32)
                .map(|module| Owned::new(module))
                .context("缺少 Windows 媒体功能包，无法试听 M4A 或 MP3。")
        };
        let modules = [load(w!("mfplat.dll"))?, load(w!("mfreadwrite.dll"))?];
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)? };
        Ok(Self { _modules: modules })
    }
}

impl Drop for Platform {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

pub(super) struct Stream {
    reader: IMFSourceReader,
    // 成员按声明顺序析构，必须先释放源读取器，再关闭 Media Foundation。
    _platform: Platform,
    seek_to: Option<u64>,
    initialized: bool,
    ended: bool,
}

impl Stream {
    pub(super) fn open(path: &Path) -> Result<(Self, u64)> {
        let platform = Platform::start()?;
        unsafe {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), None)?;
            let kind = reader
                .GetNativeMediaType(AUDIO, 0)?
                .GetGUID(&MF_MT_SUBTYPE)?;
            ensure!(
                kind == MFAudioFormat_AAC || kind == MFAudioFormat_MP3,
                "无法识别 M4A 或 MP3 录音。"
            );
            let duration = reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)?;
            let frames = frames_at(u64::try_from(&duration)?)?;
            Ok((
                Self {
                    reader,
                    _platform: platform,
                    seek_to: None,
                    initialized: false,
                    ended: false,
                },
                frames,
            ))
        }
    }

    // 列表只读取时长，开始播放时才请求系统加载解码器。
    fn prepare(&mut self) -> Result<()> {
        if !self.initialized {
            unsafe {
                self.reader
                    .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
                self.reader.SetStreamSelection(AUDIO, true)?;
                let media_type = MFCreateMediaType()?;
                media_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                media_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
                self.reader.SetCurrentMediaType(AUDIO, None, &media_type)?;
            }
            check_pcm(&self.reader)?;
            self.initialized = true;
        }
        Ok(())
    }

    pub(super) fn seek(&mut self, frame: u64) -> Result<()> {
        self.prepare()?;
        // 系统解码器按压缩帧定位，提前开始，再根据输出时间戳丢弃目标之前的采样。
        let start = frame.saturating_sub(u64::from(RATE) / 4);
        let ticks = (start * TICKS / u64::from(RATE)) as i64;
        unsafe {
            self.reader
                .SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(ticks))?;
        }
        self.seek_to = Some(frame);
        self.ended = false;
        Ok(())
    }

    pub(super) fn decode(&mut self, pcm: &mut Vec<i16>) -> Result<usize> {
        self.prepare()?;
        pcm.clear();
        while !self.ended {
            let (mut flags, mut timestamp, mut sample) = (0, 0, None);
            unsafe {
                self.reader.ReadSample(
                    AUDIO,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut timestamp),
                    Some(&mut sample),
                )?;
                ensure!(
                    flags & MF_SOURCE_READERF_ERROR.0 as u32 == 0,
                    "音频解码失败。"
                );
                if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                    check_pcm(&self.reader)?;
                }
                self.ended = flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0;
                let Some(sample) = sample else { continue };
                let buffer = sample.ConvertToContiguousBuffer()?;
                let len = buffer.GetCurrentLength()? as usize;
                ensure!(
                    len > 0 && len.is_multiple_of(2),
                    "系统返回的录音采样不完整。"
                );
                pcm.resize(len / 2, 0);
                let mut data = ptr::null_mut();
                buffer.Lock(&mut data, None, None)?;
                ptr::copy_nonoverlapping(data, pcm.as_mut_ptr().cast(), len);
                buffer.Unlock()?;
            }
            if let Some(target) = self.seek_to {
                let frame = frames_at(timestamp.max(0) as u64)?;
                let skip = target.saturating_sub(frame);
                if skip >= pcm.len() as u64 {
                    pcm.clear();
                    continue;
                }
                self.seek_to = None;
                return Ok(skip as usize);
            }
            break;
        }
        Ok(0)
    }
}

fn frames_at(ticks: u64) -> Result<u64> {
    let scaled = ticks
        .checked_mul(u64::from(RATE))
        .and_then(|n| n.checked_add(TICKS / 2))
        .context("录音时间戳无效。")?;
    Ok(scaled / TICKS)
}

fn check_pcm(reader: &IMFSourceReader) -> Result<()> {
    unsafe {
        let format = reader.GetCurrentMediaType(AUDIO)?;
        ensure!(
            format.GetGUID(&MF_MT_SUBTYPE)? == MFAudioFormat_PCM
                && format.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)? == 1
                && format.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)? == RATE
                && format.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE)? == 16
                && format.GetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT)? == 2,
            "系统无法将录音解码为 48 kHz 单声道 PCM。"
        );
        Ok(())
    }
}
