use std::{
    fs::File,
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use ogg::writing::{PacketWriteEndInfo, PacketWriter};
use opus::{Application, Bandwidth, Bitrate, Channels, Encoder, Signal};
use tempfile::Builder;
use uuid::Uuid;
use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

use crate::{
    audio::{
        ExportCancelled, RATE,
        wave::{HEADER_BYTES, Wave},
    },
    model::OPUS_BITRATE,
};

const FRAME: usize = 960;
const BATCH: Duration = Duration::from_millis(80);

enum Progress {
    Written(usize),
    Finish(usize),
}

fn sample_count(wave: &Wave) -> Result<usize> {
    let fmt = wave.format;
    ensure!(
        fmt.wFormatTag == 1
            && fmt.nChannels == 1
            && fmt.nSamplesPerSec == RATE
            && fmt.wBitsPerSample == 16
            && fmt.nBlockAlign == 2,
        "Opus 需要 48 kHz、16 位的单声道 PCM 录音。"
    );
    Ok(wave.bytes as usize / 2)
}

pub(super) fn encode(
    input: &mut File,
    output: &mut File,
    wave: &Wave,
    bitrate_kbps: u32,
    cancelled: Option<&dyn Fn() -> bool>,
) -> Result<()> {
    let samples = sample_count(wave)?;
    input.seek(SeekFrom::Start(wave.offset))?;
    write_stream(
        input,
        output,
        [Progress::Finish(samples)],
        bitrate_kbps,
        cancelled,
    )
}

fn write_stream(
    input: &mut File,
    output: &mut File,
    updates: impl IntoIterator<Item = Progress>,
    bitrate_kbps: u32,
    cancelled: Option<&dyn Fn() -> bool>,
) -> Result<()> {
    let mut encoder = Encoder::new(RATE, Channels::Mono, Application::Voip)?;
    let target = if bitrate_kbps > 0 {
        (bitrate_kbps.min(512)) as i32 * 1000
    } else {
        OPUS_BITRATE
    };
    encoder.set_bitrate(Bitrate::Bits(target))?;
    encoder.set_signal(Signal::Voice)?;
    encoder.set_max_bandwidth(Bandwidth::Wideband)?;
    encoder.set_vbr(true)?;
    encoder.set_vbr_constraint(false)?;
    encoder.set_complexity(10)?;
    let delay = u16::try_from(encoder.get_lookahead()?)?;

    let serial = Uuid::new_v4().as_fields().0;
    let mut input = BufReader::new(input);
    let mut writer = PacketWriter::new(BufWriter::new(output));
    let mut head = b"OpusHead\x01\x01".to_vec();
    head.extend(delay.to_le_bytes());
    head.extend(RATE.to_le_bytes());
    head.extend([0; 3]);
    writer.write_packet(head, serial, PacketWriteEndInfo::EndPage, 0)?;
    writer.write_packet(
        &b"OpusTags\x09\0\0\0VoiceDrop\0\0\0\0"[..],
        serial,
        PacketWriteEndInfo::EndPage,
        0,
    )?;

    // 录制中只读完整帧，结束后按 WAV 的精确采样数补零，并将编码器延迟计入尾页。
    let mut pos = 0;
    for update in updates {
        let (samples, end) = match update {
            Progress::Written(n) => (n, n / FRAME * FRAME),
            Progress::Finish(n) => {
                ensure!(n >= pos, "原始录音已被截断。");
                (n, n + usize::from(delay))
            }
        };
        while pos < end {
            ensure!(!cancelled.is_some_and(|stop| stop()), ExportCancelled);
            let count = samples.saturating_sub(pos).min(FRAME);
            let mut bytes = [0; FRAME * 2];
            input.read_exact(&mut bytes[..count * 2])?;
            let mut frame = [0_i16; FRAME];
            for (s, &b) in frame.iter_mut().zip(bytes.as_chunks::<2>().0) {
                *s = i16::from_le_bytes(b);
            }
            let packet = encoder.encode_vec(&frame, 1275)?;
            pos = (pos + FRAME).min(end);
            let finish = if matches!(update, Progress::Finish(_)) && pos == end {
                PacketWriteEndInfo::EndStream
            } else if pos.is_multiple_of(RATE as usize) {
                PacketWriteEndInfo::EndPage
            } else {
                PacketWriteEndInfo::NormalPacket
            };
            writer.write_packet(packet, serial, finish, pos as u64)?;
        }
        if matches!(update, Progress::Finish(_)) {
            writer.inner_mut().flush()?;
            return Ok(());
        }
    }
    bail!(ExportCancelled)
}

struct Task {
    progress: SyncSender<Progress>,
    worker: JoinHandle<Result<File>>,
}

pub struct LiveOpus {
    source: PathBuf,
    cancelled: Arc<AtomicBool>,
    task: Option<Task>,
    next: Duration,
}

impl LiveOpus {
    pub fn start(source: &Path) -> Result<Self> {
        let path = source.to_owned();
        let (progress, updates) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let worker = thread::Builder::new().name("Opus".into()).spawn(move || {
            // 首包到达后 WAV 才存在。单独的只读句柄不会改变采集线程的写入位置。
            let first = updates.recv()?;
            let mut input = File::options()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(&path)?;
            input.seek(SeekFrom::Start(HEADER_BYTES))?;
            // 匿名文件随句柄关闭自动删除，崩溃后仅需从原始 WAV 恢复。
            let mut output = tempfile::tempfile_in(path.parent().context("缺少临时目录。")?)?;
            write_stream(
                &mut input,
                &mut output,
                std::iter::once(first).chain(updates),
                0,
                Some(&|| stop.load(Ordering::Relaxed)),
            )?;
            Ok(output)
        })?;
        Ok(Self {
            source: source.to_owned(),
            cancelled,
            task: Some(Task { progress, worker }),
            next: BATCH,
        })
    }

    pub fn advance(&mut self, elapsed: Duration) {
        if elapsed < self.next {
            return;
        }
        self.next = elapsed + BATCH;
        // 通知只带累计长度。队列满时下次会补齐，不阻塞麦克风，也不排队保存 PCM。
        let samples = elapsed.as_millis() as usize * (RATE / 1000) as usize;
        let _ = self
            .task
            .as_ref()
            .unwrap()
            .progress
            .try_send(Progress::Written(samples));
    }

    pub(crate) fn finish(mut self, source: &Path, destination: &Path) -> Result<()> {
        ensure!(self.source == source, "待编码的录音不匹配。");
        let mut input = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(source)?;
        let wave = Wave::read(&mut input)?;
        ensure!(
            wave.offset == HEADER_BYTES
                && input.metadata()?.len() == HEADER_BYTES + u64::from(wave.bytes),
            "原始录音长度异常。"
        );
        let samples = sample_count(&wave)?;
        let task = self.task.take().unwrap();
        // 断线时从线程获取实际错误，不能把未写完的文件当成成品。
        let _ = task.progress.send(Progress::Finish(samples));
        let mut encoded = task
            .worker
            .join()
            .map_err(|_| anyhow::anyhow!("Opus 编码线程异常退出。"))??;
        encoded.rewind()?;
        let mut temp = Builder::new()
            .suffix(".ogg")
            .tempfile_in(destination.parent().context("缺少录音保存目录。")?)?;
        let bytes = io::copy(&mut encoded, &mut temp)?;
        ensure!(
            bytes > 0 && bytes == encoded.metadata()?.len(),
            "Opus 文件复制不完整。"
        );
        temp.persist_noclobber(destination)?;
        Ok(())
    }
}

impl Drop for LiveOpus {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            self.cancelled.store(true, Ordering::Relaxed);
            drop(task.progress);
            let _ = task.worker.join();
        }
    }
}
