use std::{
    ops::Range,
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
    range: Range<f32>,
    commands: &Receiver<PlaybackCommand>,
    cancelled: &AtomicBool,
    mut update: impl FnMut(Progress),
) -> Result<()> {
    let stopped = || cancelled.load(Ordering::Acquire);
    if stopped() {
        return Ok(());
    }
    let _apartment = Apartment::enter()?;
    let mut decoder = Decoder::open_range(path, pending_wav, range).context("无法读取录音。")?;
    if stopped() {
        return Ok(());
    }
    let mut output = Output::open().context("无法打开默认播放设备。")?;
    let duration = time(decoder.frames());
    let start = decoder.position();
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
                    let frame = (f64::from(fraction.clamp(0., 1.)) * decoder.frames() as f64)
                        .round() as u64;
                    decoder.seek(frame)?;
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
        let position = time(decoder.position().saturating_sub(queued as u64).max(start));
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
