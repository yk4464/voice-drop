//! 多音源采集（麦克风、系统回环、混音）、实时音质预处理、设备热插拔恢复与超长分段。
//! 全程使用 WASAPI 共享模式在本机完成，不引入任何外部运行库。

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use windows::Win32::Foundation::{HANDLE, WAIT_FAILED, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoTaskMemFree};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{HSTRING, Owned};

use super::dsp::Preprocess;
use super::encode::LiveOpus;
use super::{
    Apartment, RATE,
    capture::{Device, devices, enumerator},
    wave,
};
use crate::config::{AudioSourceMode, DspConfig};

const MAX_TICK_FRAMES: usize = (RATE as usize) / 25; // 单次最多补写 40ms
const TICK_FRAMES: usize = (RATE as usize) / 100; // 10ms
const MIC_RETRY_INTERVAL: Duration = Duration::from_millis(400);
const MIC_IDLE_TIMEOUT: Duration = Duration::from_millis(3000);
const FADE_IN_FRAMES: usize = (RATE as usize) * 15 / 1000; // 15ms 恢复淡入防爆音

#[derive(Clone, Debug)]
pub struct RecordOptions {
    pub device_id: Option<String>,
    pub source_mode: AudioSourceMode,
    pub mic_gain: f32,
    pub system_gain: f32,
    pub dsp: DspConfig,
    pub preferred_devices: Vec<String>,
    pub silence_warn: Duration,
    pub max_duration: Duration,
    pub segment_duration: Duration,
    pub live_opus: bool,
    pub force_device_change: Arc<AtomicBool>,
    /// 置 true 时立即丢弃当前尚未完成的分段并重开一段新录音（一键重录）。
    pub restart: Option<Arc<AtomicBool>>,
}

impl Default for RecordOptions {
    fn default() -> Self {
        Self {
            device_id: None,
            source_mode: AudioSourceMode::Mic,
            mic_gain: 1.0,
            system_gain: 1.0,
            dsp: DspConfig::default(),
            preferred_devices: Vec::new(),
            silence_warn: Duration::from_secs(3),
            max_duration: Duration::ZERO,
            segment_duration: Duration::ZERO,
            live_opus: false,
            force_device_change: Arc::new(AtomicBool::new(false)),
            restart: None,
        }
    }
}

#[derive(Clone, Debug)]
pub enum MixEvent {
    Started,
    Levels {
        mic_peak: f32,
        system_peak: f32,
        mixed_peak: f32,
        silent: bool,
        mic_online: bool,
    },
    DeviceInterrupted(String),
    DeviceRestored(String),
    LimitReached,
    Restarted,
}

pub struct SegmentFile {
    pub wav_path: PathBuf,
    pub opus: Option<LiveOpus>,
    pub duration: Duration,
    pub peak: f32,
    pub index: u32,
}

pub struct CaptureSummary {
    pub segments: Vec<SegmentFile>,
    pub limit_reached: bool,
    pub had_device_outage: bool,
}

/// 带对齐缓冲的 WAVEFORMATEX 拷贝，避免 GetMixFormat 指针释放后悬空。
#[derive(Clone, Copy)]
#[repr(C, align(16))]
struct AlignedFormat {
    header: WAVEFORMATEX,
    extra: [u8; 64],
}

fn read_format(ptr: *const WAVEFORMATEX) -> Result<AlignedFormat> {
    ensure!(!ptr.is_null(), "设备未返回有效的音频格式。");
    let header = unsafe { std::ptr::read_unaligned(ptr) };
    let extra_len = (header.cbSize as usize).min(64);
    let mut extra = [0u8; 64];
    if extra_len > 0 {
        unsafe {
            std::ptr::copy_nonoverlapping(
                (ptr as *const u8).add(18),
                extra.as_mut_ptr(),
                extra_len,
            );
        }
    }
    Ok(AlignedFormat { header, extra })
}

fn format_from_mix(client: &IAudioClient) -> Result<AlignedFormat> {
    unsafe {
        let ptr = client.GetMixFormat()?;
        let copy = read_format(ptr);
        CoTaskMemFree(Some(ptr as *const _));
        copy
    }
}

fn is_float(format: &AlignedFormat) -> bool {
    if format.header.wFormatTag == 3 {
        return true;
    }
    // WAVE_FORMAT_EXTENSIBLE: cbSize=22, Samples(2) + dwChannelMask(4) + SubFormat.Data1(4) = extra[6..10]?
    // WAVEFORMATEX 为 18 字节，其后 cbSize 已计入 header（header.cbSize 即偏移 16..18），
    // 偏移 18..20 为 wValidBitsPerSample、20..24 为 dwChannelMask、24..28 为 SubFormat.Data1。
    if format.header.wFormatTag == 0xfffe {
        let data1 = u32::from_le_bytes([
            format.extra[6],
            format.extra[7],
            format.extra[8],
            format.extra[9],
        ]);
        return data1 == 3;
    }
    false
}

/// 纯函数：把交错 PCM 字节流混成单声道浮点（-1.0..=1.0），再重采样到 48 kHz。
fn mono_from_bytes(
    bytes: &[u8],
    format: &AlignedFormat,
    frames: usize,
    silent: bool,
    resampler: &mut Resampler,
    out: &mut Vec<f32>,
) -> Result<()> {
    let channels = (format.header.nChannels as usize).max(1);
    let bytes_per = (format.header.wBitsPerSample as usize / 8).max(1);
    let frame_bytes = bytes_per * channels;
    ensure!(
        frame_bytes > 0 && (bytes_per == 2 || bytes_per == 3 || bytes_per == 4),
        "不支持的音频位深。"
    );
    if silent || bytes.len() < frame_bytes * frames {
        let mono = vec![0.0f32; frames];
        if format.header.nSamplesPerSec == RATE && channels == 1 {
            out.extend_from_slice(&mono);
        } else {
            resampler.push(&mono);
            resampler.drain_into(out);
        }
        return Ok(());
    }
    let float = is_float(format);
    let mut mono = Vec::with_capacity(frames);
    for f in 0..frames {
        let base = f * frame_bytes;
        let mut acc = 0.0f32;
        for ch in 0..channels {
            let offset = base + ch * bytes_per;
            let sample = match (float, bytes_per) {
                (true, 4) => f32::from_le_bytes([
                    bytes[offset],
                    bytes[offset + 1],
                    bytes[offset + 2],
                    bytes[offset + 3],
                ]),
                (false, 2) => {
                    i16::from_le_bytes([bytes[offset], bytes[offset + 1]]) as f32 / 32768.0
                }
                (false, 3) => {
                    let raw = i32::from_le_bytes([
                        0,
                        bytes[offset],
                        bytes[offset + 1],
                        bytes[offset + 2],
                    ]) >> 8;
                    raw as f32 / 8_388_608.0
                }
                (false, 4) => {
                    i32::from_le_bytes([
                        bytes[offset],
                        bytes[offset + 1],
                        bytes[offset + 2],
                        bytes[offset + 3],
                    ]) as f32
                        / 2_147_483_648.0
                }
                _ => 0.0,
            };
            acc += sample.clamp(-1.0, 1.0);
        }
        mono.push((acc / channels as f32).clamp(-1.0, 1.0));
    }
    if format.header.nSamplesPerSec == RATE {
        out.extend_from_slice(&mono);
    } else {
        resampler.push(&mono);
        resampler.drain_into(out);
    }
    Ok(())
}

struct Resampler {
    ratio: f64,
    buf: VecDeque<f32>,
    pos: f64,
}

impl Resampler {
    fn new(src_rate: u32) -> Self {
        Self {
            ratio: f64::from(src_rate.max(1)) / f64::from(RATE),
            buf: VecDeque::new(),
            pos: 0.0,
        }
    }

    fn push(&mut self, mono: &[f32]) {
        self.buf.extend(mono.iter().copied());
    }

    fn drain_into(&mut self, out: &mut Vec<f32>) {
        while self.pos + 1.0 < self.buf.len() as f64 {
            let i = self.pos.floor() as usize;
            let frac = (self.pos - i as f64) as f32;
            let a = self.buf[i];
            let b = self.buf[i + 1];
            out.push(a + (b - a) * frac);
            self.pos += self.ratio;
        }
        let drop = self.pos.floor() as usize;
        if drop > 0 {
            self.buf.drain(..drop);
            self.pos -= drop as f64;
        }
    }

    fn reset(&mut self) {
        self.buf.clear();
        self.pos = 0.0;
    }
}

struct InputStream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    _ready: Owned<HANDLE>,
    ready_raw: HANDLE,
    format: AlignedFormat,
    resampler: Resampler,
    running: bool,
    last_packet: Instant,
}

impl InputStream {
    fn activate(device: &IMMDevice) -> Result<IAudioClient> {
        Ok(unsafe { device.Activate(CLSCTX_INPROC_SERVER, None)? })
    }

    fn init(
        device: &IMMDevice,
        format: &WAVEFORMATEX,
        flags: u32,
        store: AlignedFormat,
    ) -> Result<Self> {
        let client = Self::activate(device)?;
        let ready = unsafe { Owned::new(CreateEventW(None, false, false, None)?) };
        unsafe {
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, format, None)?;
            client.SetEventHandle(*ready)?;
        }
        let capture: IAudioCaptureClient = unsafe { client.GetService()? };
        let buffer_frames = unsafe { client.GetBufferSize()? };
        ensure!(buffer_frames > 0, "音频设备缓冲区无效。");
        Ok(Self {
            client,
            capture,
            ready_raw: *ready,
            _ready: ready,
            format: store,
            resampler: Resampler::new(store.header.nSamplesPerSec),
            running: false,
            last_packet: Instant::now(),
        })
    }

    fn open_mic(device: &IMMDevice) -> Result<Self> {
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        let fmt_copy = AlignedFormat {
            header: wave::FORMAT,
            extra: [0; 64],
        };
        if let Ok(s) = Self::init(device, &wave::FORMAT, flags, fmt_copy) {
            return Ok(s);
        }
        let mix = format_from_mix(&Self::activate(device)?)?;
        Self::init(device, &mix.header, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, mix)
    }

    fn open_loopback() -> Result<Self> {
        let enumerator = enumerator()?;
        let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
            .context("找不到系统声音输出设备，请确认扬声器或耳机已连接并启用。")?;
        let probe = Self::activate(&device)?;
        if let Ok(mix) = format_from_mix(&probe)
            && let Ok(s) = Self::init(
                &device,
                &mix.header,
                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                mix,
            )
        {
            return Ok(s);
        }
        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
            | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        let fmt_copy = AlignedFormat {
            header: wave::FORMAT,
            extra: [0; 64],
        };
        Self::init(&device, &wave::FORMAT, flags, fmt_copy)
    }

    fn start(&mut self) -> Result<()> {
        if !self.running {
            unsafe { self.client.Start()? };
            self.running = true;
            self.last_packet = Instant::now();
        }
        Ok(())
    }

    fn stop_reset(&mut self) {
        unsafe {
            if self.running {
                let _ = self.client.Stop();
            }
            let _ = self.client.Reset();
        }
        self.running = false;
        self.resampler.reset();
    }

    /// 读取当前全部可用包并转换为 48k 单声道浮点。设备失效时返回 Err。
    fn drain(&mut self, out: &mut Vec<f32>) -> Result<bool> {
        let mut any = false;
        loop {
            let packets = unsafe { self.capture.GetNextPacketSize()? };
            if packets == 0 {
                break;
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            unsafe {
                self.capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)?
            };
            if frames == 0 {
                let _ = unsafe { self.capture.ReleaseBuffer(0) };
                break;
            }
            let block_align = self.format.header.nBlockAlign.max(2) as usize;
            let byte_len = (frames as usize) * block_align;
            let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
            let mut buf = vec![0u8; byte_len];
            if !silent && !data.is_null() {
                unsafe { std::ptr::copy_nonoverlapping(data, buf.as_mut_ptr(), byte_len) };
            }
            unsafe { self.capture.ReleaseBuffer(frames)? };
            mono_from_bytes(
                &buf,
                &self.format,
                frames as usize,
                silent,
                &mut self.resampler,
                out,
            )?;
            any = true;
        }
        if any {
            self.last_packet = Instant::now();
        }
        Ok(any)
    }
}

fn open_by_id_or_default(id: Option<&str>) -> Result<InputStream> {
    let enumerator = enumerator()?;
    let device = unsafe {
        match id.filter(|s| !s.trim().is_empty()) {
            Some(id) => enumerator.GetDevice(&HSTRING::from(id)),
            None => enumerator.GetDefaultAudioEndpoint(eCapture, eConsole),
        }
    }
    .context("找不到麦克风，请检查设备是否已连接。")?;
    InputStream::open_mic(&device)
}

/// 按优先级列表挑选可用麦克风：先用户配置的 preferred_devices（支持设备 id 或名称子串），
/// 再原选设备，最后系统默认麦克风。`skip_id` 用于手动切换时避开刚拔掉的设备。
fn pick_microphone(
    preferred: &[String],
    initial_id: Option<&str>,
    skip_id: Option<&str>,
) -> Option<(String, String, InputStream)> {
    let list = devices().ok()?;
    let mut candidates: Vec<&Device> = Vec::new();
    for pref in preferred {
        for dev in &list {
            if (dev.id.eq_ignore_ascii_case(pref)
                || dev.name.to_lowercase().contains(&pref.to_lowercase()))
                && !candidates.iter().any(|c| c.id == dev.id)
            {
                candidates.push(dev);
            }
        }
    }
    if let Some(initial) = initial_id
        && let Some(dev) = list.iter().find(|d| d.id == initial)
        && !candidates.iter().any(|c| c.id == dev.id)
    {
        candidates.push(dev);
    }
    for dev in list.iter().filter(|d| d.is_default) {
        if !candidates.iter().any(|c| c.id == dev.id) {
            candidates.push(dev);
        }
    }
    for dev in &list {
        if !candidates.iter().any(|c| c.id == dev.id) {
            candidates.push(dev);
        }
    }
    for dev in candidates {
        if skip_id.is_some_and(|ex| ex == dev.id) {
            continue;
        }
        let id = dev.id.clone();
        let name = dev.name.clone();
        if let Ok(stream) = open_by_id_or_default(Some(&id)) {
            return Some((id, name, stream));
        }
    }
    None
}

fn floats_to_i16(values: &[f32]) -> Vec<i16> {
    values
        .iter()
        .map(|v| (v * 32768.0).round().clamp(-32768.0, 32767.0) as i16)
        .collect()
}

/// 防爆音软膝限幅：0.85 以下线性，0.85..1.0 柔和收敛到不超过 0.98 满幅，绝不产生数字绕回削波。
pub(crate) fn soft_limit(sample: f32) -> f32 {
    let x = sample.clamp(-4.0, 4.0);
    let ax = x.abs();
    if ax <= 0.85 {
        x
    } else {
        let excess = (ax - 0.85).min(0.5);
        let compressed = 0.85 + 0.13 * (1.0 - (-excess / 0.13).exp());
        x.signum() * compressed
    }
}

pub(crate) fn mix_pair(mic: &[i16], sys: &[i16], mic_gain: f32, sys_gain: f32) -> Vec<i16> {
    let n = mic.len().max(sys.len());
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let m = mic.get(i).copied().unwrap_or(0) as f32 / 32768.0;
        let s = sys.get(i).copied().unwrap_or(0) as f32 / 32768.0;
        out.push((soft_limit(m * mic_gain + s * sys_gain) * 32768.0).round() as i16);
    }
    out
}

fn peak_of(pcm: &[i16]) -> f32 {
    pcm.iter()
        .map(|s| s.unsigned_abs() as f32 / 32768.0)
        .fold(0.0, f32::max)
}

fn pcm_bytes(samples: &[i16]) -> &[u8] {
    unsafe {
        std::slice::from_raw_parts(
            samples.as_ptr() as *const u8,
            std::mem::size_of_val(samples),
        )
    }
}

fn apply_fade_in(samples: &mut [i16], total_elapsed_fade: &mut usize) {
    for s in samples.iter_mut() {
        if *total_elapsed_fade >= FADE_IN_FRAMES {
            break;
        }
        let w = *total_elapsed_fade as f32 / FADE_IN_FRAMES as f32;
        *s = (*s as f32 * w) as i16;
        *total_elapsed_fade += 1;
    }
}

struct SegmentWriter {
    writer: wave::Writer,
    opus: Option<LiveOpus>,
    path: PathBuf,
    peak: f32,
    index: u32,
}

impl SegmentWriter {
    fn open(
        paths: &mut dyn FnMut(u32) -> Result<PathBuf>,
        index: u32,
        live_opus: bool,
    ) -> Result<Self> {
        let path = paths(index)?;
        ensure!(
            !path.try_exists()?,
            "分段目标文件已存在，已停止分段以保护原文件。"
        );
        let writer = wave::Writer::create(&path)?;
        let opus = if live_opus {
            LiveOpus::start(&path).ok()
        } else {
            None
        };
        Ok(Self {
            writer,
            opus,
            path,
            peak: 0.0,
            index,
        })
    }

    fn push(&mut self, pcm: &[i16]) -> Result<()> {
        let p = peak_of(pcm);
        self.peak = self.peak.max(p);
        self.writer.append(pcm_bytes(pcm))?;
        if let Some(opus) = self.opus.as_mut() {
            opus.advance(self.writer.duration());
        }
        Ok(())
    }

    fn duration(&self) -> Duration {
        self.writer.duration()
    }

    fn finish(self) -> Result<SegmentFile> {
        let Self {
            writer,
            opus,
            path,
            peak,
            index,
        } = self;
        let duration = writer.finish()?;
        Ok(SegmentFile {
            wav_path: path,
            opus,
            duration,
            peak,
            index,
        })
    }
}

/// 多音源录音主循环（在工作线程运行）。
/// `paths(index)` 为第 index 个分段（从 0 开始）提供全新 WAV 路径。
/// 中间分段一旦落盘立即通过 `on_segment` 交付调用方（可马上送去编码/投递，不阻塞继续录音）。
pub fn record_sources(
    paths: &mut dyn FnMut(u32) -> Result<PathBuf>,
    options: &RecordOptions,
    clock: &super::CaptureClock,
    stop: impl Fn() -> bool,
    on_segment: &mut dyn FnMut(SegmentFile) -> Result<()>,
    on_event: &mut dyn FnMut(MixEvent),
) -> Result<CaptureSummary> {
    if stop() {
        return Ok(CaptureSummary {
            segments: Vec::new(),
            limit_reached: false,
            had_device_outage: false,
        });
    }
    let _apartment = Apartment::enter()?;
    let use_mic = options.source_mode.uses_mic();
    let use_sys = options.source_mode.uses_system();

    let mut mic_info: Option<(String, String, InputStream)> = if use_mic {
        match pick_microphone(
            &options.preferred_devices,
            options.device_id.as_deref(),
            None,
        ) {
            Some(found) => Some(found),
            None => match open_by_id_or_default(options.device_id.as_deref()) {
                Ok(stream) => Some((
                    options.device_id.clone().unwrap_or_default(),
                    "默认麦克风".to_string(),
                    stream,
                )),
                Err(e) => return Err(e.context("无法打开麦克风，请检查设备连接和隐私权限。")),
            },
        }
    } else {
        None
    };

    let mut sys_stream = if use_sys {
        match InputStream::open_loopback() {
            Ok(stream) => Some(stream),
            Err(e) if !use_mic => return Err(e),
            Err(e) => {
                on_event(MixEvent::DeviceInterrupted(format!(
                    "系统声音暂时不可用（{e:#}），已先录麦克风"
                )));
                None
            }
        }
    } else {
        None
    };

    let mut segment = Some(SegmentWriter::open(paths, 0, options.live_opus)?);
    let mut next_seq: u32 = 0;
    let mut segments = Vec::new();
    let mut completed = Duration::ZERO;
    let mut preprocess = Preprocess::new(options.dsp, RATE);
    let mut epoch = clock.changes.load(Ordering::Acquire);
    let mut running = false;
    let mut limit_reached = false;
    let mut had_device_outage = false;
    let mut mic_retry_at = Instant::now();
    let mut fade_counter = FADE_IN_FRAMES;

    let mut mic_raw = Vec::<f32>::new();
    let mut sys_raw = Vec::<f32>::new();
    let mut mic_proc = Vec::<i16>::new();
    let mut mic_queue: VecDeque<i16> = VecDeque::new();
    let mut sys_queue: VecDeque<i16> = VecDeque::new();

    let mut silent_for = Duration::ZERO;
    let mut silent_reported = false;
    let mut last_levels_at = Instant::now();
    let mut last_tick_wall = Instant::now();
    let mut started_notified = false;

    if let Some((_, _, stream)) = mic_info.as_mut() {
        stream.start()?;
    }
    if let Some(stream) = sys_stream.as_mut() {
        stream.start().ok();
    }

    let result = (|| -> Result<()> {
        loop {
            if stop() {
                break;
            }
            // 一键重录：丢弃当前未封口段（删除临时文件，不影响已交付分段），重开新一段。
            let restart_flag = options
                .restart
                .as_ref()
                .is_some_and(|r| r.swap(false, Ordering::AcqRel));
            if restart_flag {
                if let Some(cur) = segment.take() {
                    let path = cur.path.clone();
                    drop(cur);
                    let _ = std::fs::remove_file(&path);
                }
                let next_index = next_seq.saturating_add(1);
                next_seq = next_index;
                segment = Some(SegmentWriter::open(paths, next_index, options.live_opus)?);
                mic_queue.clear();
                sys_queue.clear();
                preprocess = Preprocess::new(options.dsp, RATE);
                silent_for = Duration::ZERO;
                silent_reported = false;
                fade_counter = 0;
                completed = Duration::ZERO;
                clock.millis.store(0, Ordering::Relaxed);
                last_tick_wall = Instant::now();
                on_event(MixEvent::Restarted);
                continue;
            }
            // 处理手动切换设备请求或定期重试断开的麦克风。
            let force_change = options.force_device_change.swap(false, Ordering::AcqRel);
            if use_mic && (force_change || (mic_info.is_none() && Instant::now() >= mic_retry_at)) {
                let previous_id = if force_change {
                    mic_info
                        .take()
                        .map(|(_, _, mut s)| {
                            s.stop_reset();
                            ""
                        })
                        .unwrap_or("")
                } else {
                    ""
                };
                let _ = previous_id;
                let skip = if force_change {
                    options.device_id.as_deref()
                } else {
                    None
                };
                if let Some((id, name, mut stream)) = pick_microphone(
                    &options.preferred_devices,
                    options.device_id.as_deref(),
                    skip,
                ) {
                    if clock.paused() {
                        stream.stop_reset();
                    } else {
                        stream.start()?;
                    }
                    mic_info = Some((id, name.clone(), stream));

                    mic_retry_at = Instant::now() + MIC_RETRY_INTERVAL;
                    fade_counter = 0;
                    on_event(MixEvent::DeviceRestored(name));
                } else {
                    if let Some((_, _, mut s)) = mic_info.take() {
                        s.stop_reset();
                        had_device_outage = true;
                        on_event(MixEvent::DeviceInterrupted(
                            "未检测到可用麦克风，已安全暂停采集，正在寻找其他麦克风…".to_string(),
                        ));
                    }
                    mic_retry_at = Instant::now() + MIC_RETRY_INTERVAL;
                }
            }

            let changes = clock.changes.load(Ordering::Acquire);
            if changes != epoch {
                epoch = changes;
                if let Some((_, _, s)) = mic_info.as_mut() {
                    s.stop_reset();
                }
                if let Some(s) = sys_stream.as_mut() {
                    s.stop_reset();
                }
                mic_queue.clear();
                sys_queue.clear();
                preprocess = Preprocess::new(options.dsp, RATE);
                running = false;
                last_tick_wall = Instant::now();
            }

            let paused = clock.paused();
            // 麦克风断开且纯麦克风模式下自动安全暂停（不写入空音频，恢复后续写同一 WAV）。
            let mic_auto_paused =
                use_mic && mic_info.is_none() && options.source_mode == AudioSourceMode::Mic;

            if !paused && !mic_auto_paused {
                let need_start = mic_info.as_ref().is_some_and(|(_, _, s)| !s.running)
                    || sys_stream.as_ref().is_some_and(|s| !s.running);
                if !running || need_start {
                    if let Some((_, _, s)) = mic_info.as_mut()
                        && !s.running
                    {
                        s.start()?;
                        fade_counter = 0;
                    }
                    if let Some(s) = sys_stream.as_mut()
                        && !s.running
                    {
                        let _ = s.start();
                    }
                    running = true;
                    last_tick_wall = Instant::now();
                }

                mic_raw.clear();
                let mic_read = if let Some((_, _, s)) = mic_info.as_mut() {
                    match s.drain(&mut mic_raw) {
                        Ok(got) => got,
                        Err(_) => {
                            // 设备失效：关闭失效句柄，进入自动切换流程，保留已录 WAV。
                            s.stop_reset();
                            let name = mic_info
                                .as_ref()
                                .map(|(_, n, _)| n.clone())
                                .unwrap_or_default();
                            mic_info = None;
                            had_device_outage = true;
                            mic_retry_at = Instant::now() + MIC_RETRY_INTERVAL;
                            on_event(MixEvent::DeviceInterrupted(format!(
                                "麦克风「{name}」已断开，正在安全暂停并切换可用设备…"
                            )));
                            false
                        }
                    }
                } else {
                    false
                };
                // 麦克风长时间无数据（例如被系统禁用或驱动卡死）也按设备中断处理。
                let mic_stalled = mic_info.as_ref().is_some_and(|(_, _, s)| {
                    s.running && s.last_packet.elapsed() > MIC_IDLE_TIMEOUT
                });
                if mic_stalled {
                    if let Some((_, _, mut s)) = mic_info.take() {
                        s.stop_reset();
                    }
                    had_device_outage = true;
                    mic_retry_at = Instant::now();
                    on_event(MixEvent::DeviceInterrupted(
                        "麦克风连续无数据返回，已自动暂停并尝试切换设备…".to_string(),
                    ));
                }
                let _ = mic_read;

                sys_raw.clear();
                if let Some(s) = sys_stream.as_mut()
                    && s.drain(&mut sys_raw).is_err()
                {
                    s.stop_reset();
                    sys_stream = None;
                    if use_sys {
                        on_event(MixEvent::DeviceInterrupted(
                            "系统声音输出设备已断开，系统音轨暂时保留静音。".to_string(),
                        ));
                    }
                }

                // 用原始（DSP 前）电平判断用户是否真的没出声，避免降噪把轻语误报为无声。
                let raw_mic_peak = mic_raw.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                let raw_sys_peak = sys_raw.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                let raw_signal = match options.source_mode {
                    AudioSourceMode::Mic => raw_mic_peak,
                    AudioSourceMode::System => raw_sys_peak,
                    AudioSourceMode::Mix => raw_mic_peak.max(raw_sys_peak),
                };

                if use_mic && !mic_raw.is_empty() {
                    preprocess.process(&floats_to_i16(&mic_raw), &mut mic_proc);
                    mic_queue.extend(mic_proc.drain(..));
                }
                if use_sys {
                    for &v in &sys_raw {
                        sys_queue.push_back(
                            ((soft_limit(v * options.system_gain)) * 32768.0).round() as i16,
                        );
                    }
                }

                // 决定本轮写出的帧数：麦克风是主时钟（消除实时 DSP 缓冲滞后）；
                // 纯系统内录用单调时钟推进，系统静音不返回包时补齐 0 保持时长精确。
                let n = if use_mic && mic_info.is_some() {
                    mic_queue.len().min(MAX_TICK_FRAMES)
                } else {
                    let wall_elapsed = last_tick_wall.elapsed();
                    last_tick_wall = Instant::now();
                    let target = (wall_elapsed.as_secs_f64() * f64::from(RATE)).round() as usize;
                    let mut avail = sys_queue.len();
                    if !use_sys {
                        avail = mic_queue.len();
                    }
                    target.min(MAX_TICK_FRAMES).max(if avail > 0 {
                        1
                    } else {
                        target.min(TICK_FALLBACK)
                    })
                };
                if n > 0 {
                    last_tick_wall = Instant::now();
                    let mut mic_chunk = Vec::with_capacity(n);
                    let mut sys_chunk = Vec::with_capacity(n);
                    for _ in 0..n {
                        mic_chunk.push(mic_queue.pop_front().unwrap_or(0));
                        sys_chunk.push(sys_queue.pop_front().unwrap_or(0));
                    }
                    // sys_queue 入队时已完成 system_gain 与软限幅，麦克风通道单独乘 mic_gain。
                    let mut mixed_final = mix_pair(&mic_chunk, &sys_chunk, options.mic_gain, 1.0);
                    apply_fade_in(&mut mixed_final, &mut fade_counter);
                    segment.as_mut().unwrap().push(&mixed_final)?;

                    let dt = Duration::from_secs_f64(n as f64 / f64::from(RATE));
                    if raw_signal >= 0.01 {
                        silent_for = Duration::ZERO;
                    } else {
                        silent_for += dt;
                    }
                    if options.silence_warn > Duration::ZERO
                        && !silent_reported
                        && silent_for >= options.silence_warn
                    {
                        silent_reported = true;
                    } else if raw_signal >= 0.01 {
                        silent_reported = false;
                    }

                    if !started_notified {
                        started_notified = true;
                        on_event(MixEvent::Started);
                    }
                    if last_levels_at.elapsed() >= Duration::from_millis(45) {
                        last_levels_at = Instant::now();
                        let mic_level = peak_of(&mic_chunk) * options.mic_gain.min(2.0);
                        let sys_level = peak_of(&sys_chunk);
                        on_event(MixEvent::Levels {
                            mic_peak: mic_level.min(1.0),
                            system_peak: sys_level.min(1.0),
                            mixed_peak: peak_of(&mixed_final),
                            silent: silent_reported,
                            mic_online: mic_info.is_some() || !use_mic,
                        });
                    }
                } else if !use_sys && use_mic {
                    // 队列暂时空：休息短暂时间避免忙等。
                    unsafe {
                        WaitForSingleObject(
                            mic_info
                                .as_ref()
                                .map(|(_, _, s)| s.ready_raw)
                                .unwrap_or_default(),
                            10,
                        );
                    }
                } else {
                    unsafe {
                        if let Some(s) = sys_stream.as_ref() {
                            let r = WaitForSingleObject(s.ready_raw, 10);
                            if r == WAIT_FAILED {
                                sleep(Duration::from_millis(5));
                            } else if r == WAIT_TIMEOUT {
                                sleep(Duration::from_millis(2));
                            }
                        } else {
                            sleep(Duration::from_millis(8));
                        }
                    }
                }

                let seg_dur = segment.as_ref().unwrap().duration();
                clock
                    .millis
                    .store((completed + seg_dur).as_millis() as u32, Ordering::Relaxed);
                if !options.max_duration.is_zero() && completed + seg_dur >= options.max_duration {
                    limit_reached = true;
                    on_event(MixEvent::LimitReached);
                    break;
                }
                if !options.segment_duration.is_zero() && seg_dur >= options.segment_duration {
                    next_seq = next_seq.saturating_add(1);
                    let next_index = next_seq;
                    let next = SegmentWriter::open(paths, next_index, options.live_opus)?;
                    let done = segment.replace(next).unwrap();
                    let finished = done.finish()?;
                    completed += finished.duration;
                    clock
                        .millis
                        .store(completed.as_millis() as u32, Ordering::Relaxed);
                    on_segment(finished)?;
                    fade_counter = 0;
                }
            } else {
                sleep(Duration::from_millis(20));
                last_tick_wall = Instant::now();
            }
        }

        if let Some((_, _, s)) = mic_info.as_mut() {
            s.stop_reset();
        }
        if let Some(s) = sys_stream.as_mut() {
            s.stop_reset();
        }
        // 收尾时把预处理器缓冲的余量冲刷到当前段（上限 120ms 防爆音尾音过多）。
        let mut tail = Vec::new();
        preprocess.finish(&mut tail);
        for v in tail.into_iter().take(TICK_FRAMES * 12) {
            mic_queue.push_back(v);
        }
        let tail_len = mic_queue.len().max(sys_queue.len()).min(TICK_FRAMES * 12);
        if tail_len > 0 {
            let mic_rest: Vec<i16> = mic_queue.drain(..tail_len.min(mic_queue.len())).collect();
            let sys_rest: Vec<i16> = sys_queue.drain(..tail_len.min(sys_queue.len())).collect();
            let tail_mixed = mix_pair(&mic_rest, &sys_rest, options.mic_gain, 1.0);
            segment.as_mut().unwrap().push(&tail_mixed)?;
        }
        let last = segment.take().unwrap().finish()?;
        completed += last.duration;
        clock
            .millis
            .store(completed.as_millis() as u32, Ordering::Relaxed);
        segments.push(last);
        Ok(())
    })();

    if let Err(e) = result {
        // 即使中途发生未预期的采集异常，也尽力把已写内容封口并立即交给调用方落盘，绝不丢弃录音。
        if let Some(rest) = segment.take()
            && let Ok(done) = rest.finish()
        {
            let _ = on_segment(done);
        }
        return Err(e);
    }
    Ok(CaptureSummary {
        segments,
        limit_reached,
        had_device_outage,
    })
}

const TICK_FALLBACK: usize = (RATE as usize) / 100;

/// 按优先级列表排序候选设备（纯函数，便于测试和设置页展示）。
pub fn rank_device_names(preferred: &[String], devices: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for pref in preferred {
        if let Some(found) = devices.iter().find(|d| {
            d.eq_ignore_ascii_case(pref) || d.to_lowercase().contains(&pref.to_lowercase())
        }) && !out.contains(found)
        {
            out.push(found.clone());
        }
    }
    for d in devices {
        if !out.contains(d) {
            out.push(d.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Media::Audio::WAVE_FORMAT_PCM;

    fn pcm_format() -> AlignedFormat {
        AlignedFormat {
            header: wave::FORMAT,
            extra: [0; 64],
        }
    }

    #[test]
    fn soft_limit_never_wraps_and_is_linear_below_threshold() {
        for v in [-5.0, -1.0, -0.5, 0.0, 0.5, 1.0, 5.0] {
            let y = soft_limit(v);
            assert!(y.abs() <= 0.99, "soft limit exceeded range for {v}: {y}");
            if v.abs() <= 0.85 {
                assert!((y - v).abs() < 1e-6);
            }
        }
        assert!(soft_limit(2.0) > soft_limit(1.0));
    }

    #[test]
    fn mix_pair_combines_channels_without_clipping_wrap() {
        let mic = vec![16_000; 100];
        let sys = vec![-16_000; 50];
        let mixed = mix_pair(&mic, &sys, 1.0, 1.0);
        assert_eq!(mixed.len(), 100);
        assert!(mixed[0].abs() < 50);
        assert!(mixed[80] > 15_000);
        let loud = mix_pair(&[30_000; 4], &[30_000; 4], 1.0, 1.0);
        assert!(loud.iter().all(|&s| s > 0 && s < 32_500));
    }

    #[test]
    fn mono_downmix_averages_stereo_and_float_formats() {
        let stereo = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let fmt = AlignedFormat {
            header: stereo,
            extra: [0; 64],
        };
        let mut bytes = Vec::new();
        for s in [(10_000i16, -10_000i16), (20_000, 20_000), (-32_768, 0)] {
            bytes.extend_from_slice(&s.0.to_le_bytes());
            bytes.extend_from_slice(&s.1.to_le_bytes());
        }
        let mut rs = Resampler::new(RATE);
        let mut out = Vec::new();
        mono_from_bytes(&bytes, &fmt, 3, false, &mut rs, &mut out).unwrap();
        assert_eq!(out.len(), 3);
        assert!(out[0].abs() < 0.001);
        assert!((out[1] - 20_000.0 / 32768.0).abs() < 0.001);
        assert!((out[2] + 0.5).abs() < 0.002);
    }

    #[test]
    fn resampler_converts_44100_to_48000_without_drift() {
        let mut rs = Resampler::new(44_100);
        let input: Vec<f32> = (0..44100).map(|i| (i as f32 * 0.01).sin()).collect();
        rs.push(&input);
        let mut out = Vec::new();
        rs.drain_into(&mut out);
        let expected = 48000.0;
        assert!(
            (out.len() as f64 - expected).abs() < 4.0,
            "got {}",
            out.len()
        );
    }

    #[test]
    fn rank_devices_respects_preferred_then_fills_remaining() {
        let devices = vec![
            "内置麦克风".to_string(),
            "USB 麦克风".to_string(),
            "蓝牙耳机".to_string(),
        ];
        let ranked = rank_device_names(&["USB".to_string()], &devices);
        assert_eq!(ranked[0], "USB 麦克风");
        assert_eq!(ranked.len(), 3);
        assert!(ranked.contains(&"蓝牙耳机".to_string()));
    }

    #[test]
    fn format_extensible_float_detects_subformat() {
        let mut extra = [0u8; 64];
        extra[6..10].copy_from_slice(&3u32.to_le_bytes());
        let fmt = AlignedFormat {
            header: WAVEFORMATEX {
                wFormatTag: 0xfffe,
                ..pcm_format().header
            },
            extra,
        };
        assert!(is_float(&fmt));
    }
}
