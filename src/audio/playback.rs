use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, TryRecvError},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use windows::Win32::{Media::Audio::*, System::Com::CLSCTX_INPROC_SERVER};

use super::{Apartment, RATE, capture::enumerator, decode::Decoder, wave};

#[derive(Clone, Copy, Debug)]
pub enum PlaybackCommand {
    Toggle,
    Seek(f32),
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Progress {
    pub position: Duration,
    pub duration: Duration,
    pub paused: bool,
}

fn time(frames: u64) -> Duration {
    Duration::from_secs_f64(frames as f64 / f64::from(RATE))
}

pub fn duration(path: &Path, pending_wav: bool) -> Result<Duration> {
    let _apartment = Apartment::enter()?;
    Ok(time(Decoder::open(path, pending_wav)?.frames()))
}

struct Output {
    render: IAudioRenderClient,
    client: IAudioClient,
    running: bool,
    buffer: Vec<i16>,
}

impl Output {
    fn open() -> Result<Self> {
        unsafe {
            let device = enumerator()?.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
            let client: IAudioClient = device.Activate(CLSCTX_INPROC_SERVER, None)?;
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                800_000,
                0,
                &wave::FORMAT,
                None,
            )?;
            let size = client.GetBufferSize()? as usize;
            ensure!(size > 0, "播放设备未提供音频缓冲区。");
            Ok(Self {
                render: client.GetService()?,
                client,
                running: false,
                buffer: vec![0; size],
            })
        }
    }

    fn stop(&mut self) -> Result<()> {
        if self.running {
            unsafe { self.client.Stop()? };
            self.running = false;
        }
        Ok(())
    }

    fn fill(&mut self, decoder: &mut Decoder, queued: usize) -> Result<usize> {
        let free = self.buffer.len() - queued;
        // 先在普通内存中解码，避免持有设备缓冲区等待磁盘。
        let count = decoder.read(&mut self.buffer[..free])?;
        if count > 0 {
            unsafe {
                let data = self.render.GetBuffer(count as u32)?;
                std::ptr::copy_nonoverlapping(self.buffer.as_ptr().cast::<u8>(), data, count * 2);
                self.render.ReleaseBuffer(count as u32, 0)?;
            }
        }
        Ok(count)
    }
}

pub fn play(
    path: &Path,
    pending_wav: bool,
    commands: &Receiver<PlaybackCommand>,
    cancelled: &AtomicBool,
    update: impl FnMut(Progress),
) -> Result<()> {
    play_range(path, pending_wav, 0.0..1.0, commands, cancelled, update)
}

/// 进度和定位均相对于整条录音，越界定位停在最近的选区边界。
pub fn play_range(
    path: &Path,
    pending_wav: bool,
    range: impl Into<super::Excerpt>,
    commands: &Receiver<PlaybackCommand>,
    cancelled: &AtomicBool,
    update: impl FnMut(Progress),
) -> Result<()> {
    play_with_options(
        path,
        pending_wav,
        range,
        false,
        1.0,
        commands,
        cancelled,
        update,
    )
}

#[allow(clippy::too_many_arguments)]
/// 在指定片段播放的基础上支持选区循环与试听倍速（倍速通过 WSOLA 不变调处理）。
/// `progress.position` 与 `progress.duration` 始终基于所播放文件的时间轴，位置比 `position / duration`
/// 与波形上的分数位置一一对应（未编辑时即原始文件时间轴，应用 `EditDoc` 时为渲染后时间线）。
pub fn play_with_options(
    path: &Path,
    pending_wav: bool,
    range: impl Into<super::Excerpt>,
    loop_range: bool,
    preview_speed: f32,
    commands: &Receiver<PlaybackCommand>,
    cancelled: &AtomicBool,
    mut update: impl FnMut(Progress),
) -> Result<()> {
    let stopped = || cancelled.load(Ordering::Acquire);
    if stopped() {
        return Ok(());
    }
    let range = range.into();
    let speed = if preview_speed.is_finite() {
        preview_speed.clamp(0.5, 2.0)
    } else {
        1.0
    };
    let needs_render = range.edit().is_some() || (speed - 1.0).abs() > 1e-3;
    let _apartment = Apartment::enter()?;
    // 渲染产物放在临时目录，播放结束后先释放解码器再清理临时目录。
    // (坐标轴总时长秒, 片段起点在坐标轴上的秒数)
    let coord;
    let (mut decoder, _temp_dir) = if needs_render {
        let full_pcm = if let Some(doc) = range.edit() {
            super::render::render_pcm(path, pending_wav, doc, &stopped)?
        } else {
            super::render::decode_pcm(path, pending_wav, &stopped)?
        };
        let full_secs = full_pcm.len() as f64 / f64::from(RATE);
        let slice = super::render::slice_pcm(&full_pcm, Some(range.range.clone()))?;
        let slice_offset_sec = f64::from(range.range.start) * full_secs;
        coord = (full_secs, slice_offset_sec);
        let pcm = if (speed - 1.0).abs() > 1e-3 {
            super::dsp::time_stretch(&slice, speed, RATE)
        } else {
            slice
        };
        ensure!(!pcm.is_empty(), "所选片段没有可播放的音频。");
        let dir = tempfile::tempdir().context("无法创建试听临时目录。")?;
        let wav_path = dir.path().join("preview.wav");
        super::render::write_pcm_wav(&pcm, &wav_path)?;
        let d = Decoder::open(&wav_path, false)?;
        (d, Some((dir, wav_path)))
    } else {
        let d = Decoder::open_range(path, pending_wav, range).context("无法读取录音。")?;
        let total = f64::from(RATE);
        coord = (d.frames() as f64 / total, 0.0);
        (d, None)
    };
    if stopped() {
        return Ok(());
    }
    let mut output = Output::open().context("无法打开默认播放设备。")?;
    let duration = time((coord.0 * f64::from(RATE)).round() as u64);
    let start = decoder.position();
    let sel_end = decoder.end_frame();
    let mut paused = false;
    let mut eof = false;
    let mut next_update = Instant::now();
    let mut next = None;
    while !stopped() {
        let command = match next.take().map_or_else(|| commands.try_recv(), Ok) {
            Ok(command) => Some(command),
            Err(TryRecvError::Disconnected) => break,
            Err(TryRecvError::Empty) => None,
        };
        if let Some(command) = command {
            output.stop()?;
            match command {
                PlaybackCommand::Toggle => paused = !paused,
                PlaybackCommand::Seek(fraction) => {
                    unsafe { output.client.Reset()? };
                    let f = f64::from(fraction.clamp(0., 1.));
                    let target = if needs_render {
                        let offset_sec = (f * coord.0 - coord.1).max(0.0) / f64::from(speed);
                        ((offset_sec * f64::from(RATE)).round() as u64)
                            .min(sel_end.saturating_sub(1))
                    } else {
                        (f * decoder.frames() as f64).round() as u64
                    };
                    decoder.seek(target)?;
                    if stopped() {
                        break;
                    }
                    eof = false;
                }
            }
            next_update = Instant::now();
        }
        let queued = unsafe { output.client.GetCurrentPadding()? } as usize;
        ensure!(
            queued <= output.buffer.len(),
            "播放设备返回的缓冲区大小无效。"
        );
        // 减去仍在设备队列中的采样，暂停时进度与实际听到的位置一致。
        let played = decoder.position().saturating_sub(queued as u64).max(start) - start;
        let coord_sec = if needs_render {
            coord.1 + played as f64 / f64::from(RATE) * f64::from(speed)
        } else {
            (start + played) as f64 / f64::from(RATE)
        };
        let position = Duration::from_secs_f64(coord_sec.max(0.0));
        let progress = Progress {
            position,
            duration,
            paused,
        };
        let due = Instant::now() >= next_update;
        if due {
            update(progress);
            next_update = Instant::now() + Duration::from_millis(50);
        }
        if paused {
            while !stopped() {
                match commands.recv_timeout(Duration::from_millis(100)) {
                    Ok(command) => {
                        next = Some(command);
                        break;
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return output.stop(),
                }
            }
            continue;
        }
        if !eof && queued < output.buffer.len() && !stopped() {
            eof = output.fill(&mut decoder, queued)? == 0;
        }
        if stopped() {
            break;
        }
        if eof && queued == 0 {
            if loop_range {
                output.stop()?;
                unsafe { output.client.Reset()? };
                decoder.seek(start)?;
                eof = false;
                next_update = Instant::now();
                continue;
            }
            if !due {
                update(progress);
            }
            break;
        }
        if !output.running {
            // 打开设备或定位时可能已切换录音，首次出声前再次检查。
            match commands.try_recv() {
                Ok(command) => {
                    next = Some(command);
                    continue;
                }
                Err(TryRecvError::Disconnected) => break,
                Err(TryRecvError::Empty) => {}
            }
            unsafe { output.client.Start()? };
            output.running = true;
        }
        match commands.recv_timeout(Duration::from_millis(15)) {
            Ok(command) => next = Some(command),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    output.stop()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::File, os::windows::fs::OpenOptionsExt, sync::mpsc};

    #[test]
    fn cancellation_precedes_queued_seeks_and_opening_the_source() -> Result<()> {
        let (sender, receiver) = mpsc::channel();
        sender.send(PlaybackCommand::Seek(0.8))?;
        sender.send(PlaybackCommand::Toggle)?;
        drop(sender);
        let dir = tempfile::tempdir()?;
        play(
            &dir.path().join("尚未打开.wav"),
            false,
            &receiver,
            &AtomicBool::new(true),
            |_| panic!("停止后不能继续播放"),
        )
    }

    #[test]
    #[ignore = "需要 Windows 默认播放设备，输出合成的全零 PCM"]
    fn silent_output_pauses_seeks_drains_and_releases_the_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("静音验证.wav");
        let mut writer = wave::Writer::create(&path)?;
        writer.append(&vec![0; RATE as usize * 2])?;
        writer.finish()?;
        let (send, commands) = mpsc::channel();
        let mut step = 0;
        let mut last = Duration::ZERO;
        play(
            &path,
            false,
            &commands,
            &AtomicBool::new(false),
            |progress| {
                assert_eq!(progress.duration, Duration::from_secs(1));
                assert!(progress.position >= last);
                last = progress.position;
                match step {
                    0 if last >= Duration::from_millis(80) => {
                        send.send(PlaybackCommand::Toggle).unwrap();
                        step = 1;
                    }
                    1 if progress.paused => {
                        send.send(PlaybackCommand::Seek(0.75)).unwrap();
                        step = 2;
                    }
                    2 => {
                        assert!(progress.paused);
                        assert_eq!(last, Duration::from_millis(750));
                        send.send(PlaybackCommand::Toggle).unwrap();
                        step = 3;
                    }
                    3 => assert!(!progress.paused),
                    _ => {}
                }
            },
        )?;
        assert_eq!(step, 3);
        assert!(last > Duration::from_millis(900));
        File::options().read(true).share_mode(0).open(path)?;
        Ok(())
    }

    #[test]
    #[ignore = "需要 Windows 默认播放设备，输出合成的全零 PCM"]
    fn selected_output_uses_absolute_progress_and_clamps_both_seek_limits() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("选区试听.wav");
        let mut writer = wave::Writer::create(&path)?;
        writer.append(&vec![0; RATE as usize * 2])?;
        writer.finish()?;
        let (send, commands) = mpsc::channel();
        let mut positions = Vec::new();
        let start = Duration::from_millis(250);
        let end = Duration::from_millis(750);
        play_range(
            &path,
            false,
            0.25..0.75,
            &commands,
            &AtomicBool::new(false),
            |progress| {
                assert_eq!(progress.duration, Duration::from_secs(1));
                assert!((start..=end).contains(&progress.position));
                positions.push(progress.position);
                let command = match positions.len() {
                    1 => PlaybackCommand::Toggle,
                    2 => PlaybackCommand::Seek(0.0),
                    3 => PlaybackCommand::Seek(1.0),
                    4 => PlaybackCommand::Seek(0.5),
                    5 => PlaybackCommand::Toggle,
                    _ => return,
                };
                assert_eq!(progress.paused, positions.len() != 1);
                send.send(command).unwrap();
            },
        )?;
        assert_eq!(
            &positions[..5],
            &[start, start, start, end, Duration::from_millis(500)]
        );
        assert_eq!(positions.last(), Some(&end));
        File::options().read(true).share_mode(0).open(path)?;
        Ok(())
    }
}
