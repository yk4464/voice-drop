use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{ERROR_NOT_FOUND, WAIT_FAILED};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, STGM_READ,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{HRESULT, HSTRING, Interface, Owned};

use super::{Apartment, wave};

#[derive(Clone, Debug)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

pub(super) fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER) }
}

fn endpoint_id(device: &IMMDevice) -> Result<String> {
    unsafe {
        let id = device.GetId()?;
        let text = id.to_string();
        CoTaskMemFree(Some(id.0.cast()));
        Ok(text?)
    }
}

pub fn devices() -> Result<Vec<Device>> {
    let _apartment = Apartment::enter()?;
    let enumerator = enumerator()?;
    unsafe {
        let endpoints = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        let default = match enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) {
            Ok(device) => Some(endpoint_id(&device)?),
            Err(e) if e.code() == HRESULT::from_win32(ERROR_NOT_FOUND.0) => None,
            Err(e) => return Err(e.into()),
        };
        let mut devices = Vec::new();
        for index in 0..endpoints.GetCount()? {
            let device = endpoints.Item(index)?;
            let id = endpoint_id(&device)?;
            let properties = device.OpenPropertyStore(STGM_READ)?;
            let name = properties.GetValue(&PKEY_Device_FriendlyName)?.to_string();
            devices.push(Device {
                is_default: default.as_ref() == Some(&id),
                name: if name.is_empty() { id.clone() } else { name },
                id,
            });
        }
        Ok(devices)
    }
}

fn open_device(id: Option<&str>) -> Result<IMMDevice> {
    let enumerator = enumerator()?;
    unsafe {
        let device = match id.filter(|s| !s.trim().is_empty()) {
            Some(id) => enumerator.GetDevice(&HSTRING::from(id)),
            None => enumerator.GetDefaultAudioEndpoint(eCapture, eConsole),
        }
        .context("找不到麦克风，请检查设备是否已连接。")?;
        ensure!(
            device.cast::<IMMEndpoint>()?.GetDataFlow()? == eCapture,
            "所选设备不是录音设备。"
        );
        Ok(device)
    }
}

pub fn record(
    device_id: Option<&str>,
    source: &Path,
    stop: impl Fn() -> bool,
    on_level: impl FnMut(f32),
) -> Result<Duration> {
    record_controlled(device_id, source, &CaptureClock::default(), stop, on_level)
}

#[derive(Default)]
pub struct CaptureClock {
    pub(crate) changes: AtomicU32,
    pub(crate) millis: AtomicU32,
}

impl CaptureClock {
    pub fn toggle(&self) {
        self.changes.fetch_add(1, Ordering::Release);
    }

    pub fn paused(&self) -> bool {
        self.changes.load(Ordering::Acquire) & 1 != 0
    }

    pub fn elapsed(&self) -> Duration {
        Duration::from_millis(u64::from(self.millis.load(Ordering::Relaxed)))
    }

    fn update(&self, writer: &Option<wave::Writer>) {
        if let Some(writer) = writer {
            self.millis
                .store(writer.duration().as_millis() as u32, Ordering::Relaxed);
        }
    }
}

pub fn record_controlled(
    device_id: Option<&str>,
    source: &Path,
    clock: &CaptureClock,
    stop: impl Fn() -> bool,
    on_level: impl FnMut(f32),
) -> Result<Duration> {
    stream(device_id, Some(source), clock, stop, on_level)
}

/// 直接从输入缓冲区取电平，测试麦克风时不创建临时文件。
pub fn monitor(
    device_id: Option<&str>,
    stop: impl Fn() -> bool,
    on_level: impl FnMut(f32),
) -> Result<()> {
    stream(device_id, None, &CaptureClock::default(), stop, on_level).map(|_| ())
}

fn stream(
    device_id: Option<&str>,
    source: Option<&Path>,
    clock: &CaptureClock,
    stop: impl Fn() -> bool,
    mut on_level: impl FnMut(f32),
) -> Result<Duration> {
    if stop() {
        return Ok(Duration::ZERO);
    }
    let _apartment = Apartment::enter()?;
    let device = open_device(device_id)?;
    let ready = unsafe { Owned::new(CreateEventW(None, false, false, None)?) };
    let client: IAudioClient = unsafe { device.Activate(CLSCTX_INPROC_SERVER, None)? };
    let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    unsafe {
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                1_000_000,
                0,
                &wave::FORMAT,
                None,
            )
            .context("无法初始化麦克风，请检查设备和录音权限。")?;
        client.SetEventHandle(*ready)?;
    }
    let capture: IAudioCaptureClient = unsafe { client.GetService()? };
    let mut pcm = vec![0; unsafe { client.GetBufferSize()? } as usize * 2];
    if stop() {
        return Ok(Duration::ZERO);
    }
    let mut writer = source.map(wave::Writer::create).transpose()?;
    unsafe { client.Start()? };
    let mut running = true;
    let mut epoch = 0;
    let streaming = (|| -> Result<()> {
        let mut last = Instant::now();
        while !stop() {
            // 仅检查布尔值会漏掉同一个包内的暂停和继续。每次切换都丢弃设备队列，
            // 避免恢复后把暂停期间的声音写到同一个 WAV。
            let changes = clock.changes.load(Ordering::Acquire);
            if changes != epoch {
                if running {
                    unsafe {
                        client.Stop()?;
                        running = false;
                        client.Reset()?;
                    }
                }
                if changes & 1 == 0 && !stop() {
                    unsafe { client.Start()? };
                    running = true;
                    last = Instant::now();
                }
                epoch = changes;
            }
            if !running {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            // 设备拔出时可能不再触发事件，超时后仍检查缓冲区和停止标志。
            if unsafe { WaitForSingleObject(*ready, 30) } == WAIT_FAILED {
                return Err(std::io::Error::last_os_error().into());
            }
            let changed = || clock.changes.load(Ordering::Acquire) != epoch;
            if let Some(peak) = drain(&capture, &mut pcm, &mut writer, &stop, &changed)? {
                last = Instant::now();
                clock.update(&writer);
                on_level(peak);
            } else if !changed() && last.elapsed() > Duration::from_secs(5) {
                bail!("录音设备已连续 5 秒未返回音频数据。");
            }
        }
        Ok(())
    })();
    let stopped = if running {
        unsafe { client.Stop() }
    } else {
        Ok(())
    };
    let tail = streaming.and_then(|()| {
        stopped?;
        drain(&capture, &mut pcm, &mut writer, &|| false, &|| {
            !running || clock.changes.load(Ordering::Acquire) != epoch
        })
    });
    // 即使采集被中断也回填实际长度，允许后续重试。
    clock.update(&writer);
    let duration = writer
        .map(wave::Writer::finish)
        .transpose()?
        .unwrap_or_default();
    if let Some(peak) = tail? {
        on_level(peak);
    }
    Ok(duration)
}

fn drain(
    capture: &IAudioCaptureClient,
    pcm: &mut [u8],
    writer: &mut Option<wave::Writer>,
    stop: &dyn Fn() -> bool,
    changed: &dyn Fn() -> bool,
) -> Result<Option<f32>> {
    let mut peak = None;
    while !stop() && !changed() && unsafe { capture.GetNextPacketSize()? } > 0 {
        let mut data = std::ptr::null_mut();
        let mut frames = 0;
        let mut flags = 0;
        unsafe { capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)? };
        if frames == 0 {
            break;
        }
        // WASAPI 的缓冲区仅在两次调用之间有效，在同一线程上先释放再做磁盘 I/O。
        let len = frames as usize * 2;
        let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
        let valid = len <= pcm.len() && (silent || !data.is_null());
        if valid {
            if silent {
                pcm[..len].fill(0);
            } else {
                unsafe { std::ptr::copy_nonoverlapping(data, pcm.as_mut_ptr(), len) };
            }
        }
        unsafe { capture.ReleaseBuffer(frames)? };
        ensure!(valid, "录音设备返回了无效的音频缓冲区。");
        if changed() {
            break;
        }
        let level = match writer {
            Some(writer) => writer.append(&pcm[..len])?,
            None => wave::peak(&pcm[..len]),
        };
        peak = Some(level.max(peak.unwrap_or(0.0)));
    }
    Ok(peak)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_clock_follows_committed_samples_and_detects_fast_pause_resume() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("时钟.wav");
        let clock = CaptureClock::default();
        let mut writer = Some(wave::Writer::create(&path)?);
        writer.as_mut().unwrap().append(&vec![0; 96_000])?;
        clock.update(&writer);
        assert_eq!(clock.elapsed(), Duration::from_secs(1));
        let epoch = clock.changes.load(Ordering::Acquire);
        clock.toggle();
        assert!(clock.paused());
        clock.toggle();
        assert!(!clock.paused());
        assert_ne!(epoch, clock.changes.load(Ordering::Acquire));
        assert_eq!(clock.elapsed(), Duration::from_secs(1));
        writer.as_mut().unwrap().append(&vec![0; 12_000])?;
        clock.update(&writer);
        assert_eq!(clock.elapsed(), Duration::from_millis(1125));
        assert_eq!(writer.unwrap().finish()?, clock.elapsed());
        Ok(())
    }

    #[test]
    fn monitor_can_cancel_before_opening_and_uses_pcm_full_scale() -> Result<()> {
        monitor(
            Some("无效设备"),
            || true,
            |_| panic!("取消后不应打开麦克风"),
        )?;
        assert_eq!(wave::peak(&[0; 16]), 0.);
        assert_eq!(wave::peak(&[0, 0, 0, 64, 0, 32]), 0.5);
        assert_eq!(wave::peak(&i16::MIN.to_le_bytes()), 1.);
        Ok(())
    }
}
