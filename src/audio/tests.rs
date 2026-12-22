use std::collections::HashSet;
use std::fs::{self, File};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use ogg::reading::PacketReader;
use opus::{Channels, Decoder};
use windows::Media::MediaProperties::{
    AudioEncodingProperties, AudioEncodingQuality, MediaEncodingProfile, MediaEncodingSubtypes,
};
use windows::Media::Transcoding::MediaTranscoder;
use windows::Storage::StorageFile;
use windows::core::HSTRING;

use super::{Apartment, LiveOpus, RATE, devices, encode, encode_pending, record, wave};
use crate::model::AudioFormat;
use crate::storage::{Clip, Library, Settings};

const SECOND: usize = RATE as usize;
const SAMPLES: usize = SECOND * 2 + 7_333;

fn tone(count: usize) -> Vec<u8> {
    (0..count)
        .flat_map(|i| {
            let phase = std::f64::consts::TAU * 997.0 * i as f64 / f64::from(RATE);
            ((16_384.0 * phase.sin()) as i16).to_le_bytes()
        })
        .collect()
}

#[test]
fn enumerate_only_and_cancel_before_start() -> Result<()> {
    let inputs = devices()?;
    assert!(inputs.iter().filter(|d| d.is_default).count() <= 1);
    let mut ids = HashSet::new();
    for input in inputs {
        assert!(!input.id.trim().is_empty() && !input.name.trim().is_empty());
        assert!(ids.insert(input.id));
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("取消.wav");
    assert_eq!(record(None, &path, || true, |_| panic!())?, Duration::ZERO);
    assert!(!path.exists());
    Ok(())
}

#[test]
fn retry_recovers_audio_before_first_header_update() -> Result<()> {
    check_interrupted_capture(0)
}

#[test]
fn retry_recovers_audio_after_last_header_update() -> Result<()> {
    check_interrupted_capture(SECOND)
}

fn check_interrupted_capture(saved: usize) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let lib = Library::load(root)?;
    let clip = Clip::new(&Settings::load(root)?);
    let source = lib.source(&clip);
    let pcm = tone(saved + SECOND / 2);
    let mut writer = wave::Writer::create(&source)?;
    writer.append(&pcm[..saved * 2])?;
    writer.append(&pcm[saved * 2..])?;
    // 模拟进程在回填时长和登记录音前退出。
    drop(writer);

    let mut lib = Library::load(root)?;
    let recovered = lib.items()[0].clone();
    assert!(recovered.pending && recovered.id == clip.id);
    let ready = lib.prepare(recovered)?;
    assert_eq!(ready.format, AudioFormat::Wav);
    let wave = wave::Wave::read(&mut File::open(ready.file())?)?;
    assert_eq!(wave.bytes as usize, pcm.len());
    assert_eq!(&fs::read(ready.file())?[wave.offset as usize..], pcm);
    assert_eq!(Library::load(root)?.items(), &[ready]);
    assert!(!source.exists());
    Ok(())
}

#[test]
fn failed_index_update_keeps_the_unmodified_capture() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut lib = Library::load(root)?;
    let mut settings = Settings::load(root)?;
    settings.format = AudioFormat::Wav;
    let clip = Clip::new(&settings);
    let source = lib.source(&clip);
    let mut writer = wave::Writer::create(&source)?;
    writer.append(&tone(SECOND / 2))?;
    drop(writer);
    let original = fs::read(&source)?;
    lib.track(clip.clone())?;
    let clip = lib.items()[0].clone();

    // 允许重读旧索引，但在成品落盘后阻止替换索引。
    let _lock = File::options()
        .read(true)
        .share_mode(1)
        .open(root.join("recordings.json"))?;
    assert!(lib.prepare(clip.clone()).is_err());
    assert!(clip.file().is_file());
    assert_eq!(fs::read(source)?, original);
    assert_eq!(Library::load(root)?.items(), &[clip]);
    Ok(())
}

#[test]
fn tiny_aac_retry_keeps_the_original_and_can_still_be_saved_as_wav() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut library = Library::load(dir.path())?;
    let mut settings = Settings::load(dir.path())?;
    settings.format = AudioFormat::M4a;
    let clip = Clip::new(&settings);
    let source = library.source(&clip);
    let mut writer = wave::Writer::create(&source)?;
    let pcm = tone(1024);
    writer.append(&pcm)?;
    drop(writer);
    let before = fs::read(&source)?;
    library.track(clip.clone())?;
    assert!(
        library
            .prepare(clip.clone())
            .unwrap_err()
            .to_string()
            .contains("片段太短")
    );
    assert_eq!(fs::read(&source)?, before);
    assert!(!clip.file().exists());
    let reopened = Library::load(dir.path())?;
    let recovered = dir.path().join("可恢复.wav");
    reopened.save_copy(&reopened.items()[0], &recovered)?;
    assert_eq!(&fs::read(recovered)?[44..], &pcm);
    Ok(())
}

#[test]
fn pending_audio_keeps_the_tail_when_transcoded() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("中断.wav");
    let pcm = tone(SAMPLES);
    let mut writer = wave::Writer::create(&source)?;
    for packet in pcm.chunks(960) {
        writer.append(packet)?;
    }
    drop(writer);
    let original = fs::read(&source)?;
    for format in [AudioFormat::M4a, AudioFormat::Mp3, AudioFormat::Ogg] {
        let dest = source.with_extension(format.extension());
        encode_pending(&source, &dest, format)?;
        if format == AudioFormat::Ogg {
            inspect_tone(&decode_opus(&dest, SAMPLES)?);
        } else {
            inspect_tone(&decode_windows(&dest, format)?);
        }
    }
    assert_eq!(fs::read(source)?, original);
    Ok(())
}

#[test]
fn recovery_rejects_partial_samples_and_preserves_riff_chunks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("原始.wav");
    let dest = dir.path().join("重试.wav");
    let mut writer = wave::Writer::create(&source)?;
    writer.append(&tone(SECOND))?;
    drop(writer);
    let mut data = fs::read(&source)?;
    data.push(1);
    fs::write(&source, &data)?;
    assert!(encode_pending(&source, &dest, AudioFormat::Wav).is_err());
    assert!(!dest.exists());
    assert_eq!(fs::read(&source)?, data);

    data.pop();
    data.extend_from_slice(b"JUNK\x04\0\0\0info");
    let riff = data.len() as u32 - 8;
    data[4..8].copy_from_slice(&riff.to_le_bytes());
    fs::write(&source, &data)?;
    encode_pending(&source, &dest, AudioFormat::Wav)?;
    assert_eq!(fs::read(dest)?, data);
    Ok(())
}

#[test]
fn periodic_header_and_peak() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("录音.wav");
    let mut writer = wave::Writer::create(&path)?;
    assert_eq!(writer.append(&tone(SECOND))?, 0.5);
    let snapshot = fs::read(&path)?;
    assert_eq!(u32::from_le_bytes(snapshot[40..44].try_into()?), RATE * 2);
    assert_eq!(writer.append(&[0; 4])?, 0.0);
    assert_eq!(writer.append(&[0, 128, 255, 127])?, 1.0);
    assert_eq!(
        writer.finish()?,
        Duration::from_secs_f64(1.0 + 4.0 / f64::from(RATE))
    );
    assert_eq!(
        wave::Wave::read(&mut File::open(path)?)?.bytes,
        RATE * 2 + 8
    );
    Ok(())
}

fn decode_opus(path: &Path, samples: usize) -> Result<Vec<i16>> {
    let mut reader = PacketReader::new(File::open(path)?);
    let header = reader.read_packet()?.unwrap().data;
    assert!(header.starts_with(b"OpusHead\x01\x01"));
    let delay = usize::from(u16::from_le_bytes(header[10..12].try_into()?));
    assert!(delay > 0);
    assert_eq!(u32::from_le_bytes(header[12..16].try_into()?), RATE);
    assert!(reader.read_packet()?.unwrap().data.starts_with(b"OpusTags"));
    let mut decoder = Decoder::new(RATE, Channels::Mono)?;
    let mut pcm = Vec::new();
    let mut last = None;
    while let Some(packet) = reader.read_packet()? {
        assert!(last.is_none() && !packet.data.is_empty());
        if packet.last_in_stream() {
            last = Some(packet.absgp_page() as usize);
        }
        let mut frame = [0; 960];
        let len = decoder.decode(&packet.data, &mut frame, false)?;
        pcm.extend(&frame[..len]);
    }
    assert_eq!(last, Some(samples + delay));
    assert!((samples + delay..samples + delay + 960).contains(&pcm.len()));
    Ok(pcm[delay..samples + delay].to_vec())
}

fn decode_windows(path: &Path, format: AudioFormat) -> Result<Vec<i16>> {
    let _apartment = Apartment::enter()?;
    let input = StorageFile::GetFileFromPathAsync(&HSTRING::from(path))?.join()?;
    let props = MediaEncodingProfile::CreateFromFileAsync(&input)?
        .join()?
        .Audio()?;
    let (subtype, bitrate) = if format == AudioFormat::M4a {
        (MediaEncodingSubtypes::Aac()?, 96_000)
    } else {
        (MediaEncodingSubtypes::Mp3()?, 128_000)
    };
    assert!(
        props
            .Subtype()?
            .to_string()
            .eq_ignore_ascii_case(&subtype.to_string())
    );
    assert!(props.Bitrate()?.abs_diff(bitrate) < bitrate / 10);
    assert_eq!(props.SampleRate()?, RATE);
    assert_eq!(props.ChannelCount()?, 1);
    let decoded = path.with_extension("decoded.wav");
    File::create(&decoded)?;
    let output = StorageFile::GetFileFromPathAsync(&HSTRING::from(decoded.as_path()))?.join()?;
    let profile = MediaEncodingProfile::CreateWav(AudioEncodingQuality::High)?;
    profile.SetAudio(&AudioEncodingProperties::CreatePcm(RATE, 1, 16)?)?;
    let prepared = MediaTranscoder::new()?
        .PrepareFileTranscodeAsync(&input, &output, &profile)?
        .join()?;
    assert!(prepared.CanTranscode()?);
    prepared.TranscodeAsync()?.join()?;
    let wave = wave::Wave::read(&mut File::open(&decoded)?)?;
    let bytes = fs::read(&decoded)?;
    let data = &bytes[wave.offset as usize..][..wave.bytes as usize];
    Ok(data
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(i16::from_le_bytes)
        .collect())
}

fn inspect_tone(pcm: &[i16]) {
    assert!((SAMPLES - SECOND / 100..SAMPLES + SECOND * 8 / 100).contains(&pcm.len()));
    let audible = |s: &i16| s.unsigned_abs() > 1000;
    let start = pcm.iter().position(audible).unwrap();
    let end = pcm.iter().rposition(audible).unwrap();
    assert!(end + 1 - start >= SAMPLES - SECOND * 15 / 1000);
    let middle = &pcm[SECOND / 2..SECOND * 3 / 2];
    let crossings = middle.windows(2).filter(|p| p[0] <= 0 && p[1] > 0).count();
    let energy: f64 = middle.iter().map(|&v| f64::from(v).powi(2)).sum();
    let rms = (energy / f64::from(RATE)).sqrt() / 32768.0;
    assert!(crossings.abs_diff(997) <= 2);
    assert!((0.25..0.45).contains(&rms));
}

#[test]
fn round_trip_all_formats() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("原始波形.wav");
    let mut writer = wave::Writer::create(&path)?;
    for packet in tone(SAMPLES).chunks(960) {
        writer.append(packet)?;
    }
    writer.finish()?;
    let original = fs::read(&path)?;
    for format in [
        AudioFormat::Wav,
        AudioFormat::M4a,
        AudioFormat::Mp3,
        AudioFormat::Ogg,
    ] {
        let dest = dir.path().join(format!("语音 片段.{}", format.extension()));
        encode(&path, &dest, format)?;
        File::options()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&dest)?;
        match format {
            AudioFormat::Wav => assert_eq!(fs::read(dest)?, original),
            AudioFormat::Ogg => {
                assert!(dest.metadata()?.len() < original.len() as u64 / 15);
                inspect_tone(&decode_opus(&dest, SAMPLES)?);
            }
            AudioFormat::M4a | AudioFormat::Mp3 => inspect_tone(&decode_windows(&dest, format)?),
        }
    }
    assert_eq!(fs::read(path)?, original);
    Ok(())
}

#[test]
fn opus_tail_on_page_and_frame_boundaries() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for n in [
        SECOND * 3 / 10,
        SECOND - 313,
        SECOND - 312,
        SECOND - 311,
        SECOND - 1,
        SECOND,
    ] {
        let path = dir.path().join(format!("尾音-{n}.wav"));
        let mut live = LiveOpus::start(&path)?;
        let mut writer = wave::Writer::create(&path)?;
        writer.append(&vec![0; (n - 480) * 2])?;
        live.advance(writer.duration());
        writer.append(&tone(480))?;
        writer.finish()?;
        let output = path.with_extension("ogg");
        encode(&path, &output, AudioFormat::Ogg)?;
        let pcm = decode_opus(&output, n)?;
        let streamed = path.with_extension("live.ogg");
        live.finish(&path, &streamed)?;
        assert_eq!(decode_opus(&streamed, n)?, pcm);
        assert!(
            pcm[n - 240..].iter().any(|s| s.unsigned_abs() > 1000),
            "采样数 {n}"
        );
    }
    Ok(())
}

#[test]
fn live_opus_keeps_quiet_speech_silence_and_resume_across_capture_packets() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut library = Library::load(dir.path())?;
    let mut settings = Settings::load(dir.path())?;
    settings.format = AudioFormat::Ogg;
    let clip = Clip::new(&settings);
    let source = library.source(&clip);
    let mut live = LiveOpus::start(&source)?;
    let mut writer = wave::Writer::create(&source)?;
    let mut pcm = tone(SECOND / 2);
    for sample in pcm.as_chunks_mut::<2>().0 {
        *sample = (i16::from_le_bytes(*sample) / 32).to_le_bytes();
    }
    pcm.resize(SECOND * 3, 0);
    pcm.extend(tone(SECOND / 2 + 317));
    // 麦克风包不一定和 Opus 帧对齐，暂停不产生新的采样，最后几个包可能来不及通知。
    for packet in pcm.chunks(1018) {
        writer.append(packet)?;
        if writer.duration() < Duration::from_millis(1950) {
            live.advance(writer.duration());
            live.advance(writer.duration());
        }
    }
    writer.finish()?;
    library.track(clip.clone())?;
    let retry = dir.path().join("离线.ogg");
    encode_pending(&source, &retry, AudioFormat::Ogg)?;
    let ready = library.prepare_recorded(clip, Some(live))?;
    let samples = pcm.len() / 2;
    let audio = decode_opus(&ready.file(), samples)?;
    assert_eq!(audio, decode_opus(&retry, samples)?);
    let peak = |part: &[i16]| part.iter().map(|s| s.unsigned_abs()).max().unwrap();
    assert!((100..3000).contains(&peak(&audio[..SECOND / 2])));
    assert!(peak(&audio[SECOND * 3 / 4..SECOND * 5 / 4]) < 100);
    assert!(peak(&audio[SECOND * 3 / 2..]) > 5000);
    assert_eq!(Library::load(dir.path())?.items(), &[ready]);
    assert_eq!(fs::read_dir(dir.path().join("Pending"))?.count(), 0);
    Ok(())
}

#[test]
fn abandoning_or_failing_live_opus_releases_files_and_preserves_retry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut library = Library::load(dir.path())?;
    let mut settings = Settings::load(dir.path())?;
    settings.format = AudioFormat::Ogg;
    let clip = Clip::new(&settings);
    let source = library.source(&clip);
    drop(LiveOpus::start(&source)?);
    assert!(!source.exists());
    let mut writer = wave::Writer::create(&source)?;
    writer.append(&tone(SECOND / 2))?;
    let mut cancelled = LiveOpus::start(&source)?;
    cancelled.advance(writer.duration());
    drop(cancelled);
    writer.finish()?;
    let original = fs::read(&source)?;
    library.track(clip.clone())?;

    // 后台按通知追读时遇到截断，不能以部分编码结果代替成品。
    let mut failed = LiveOpus::start(&source)?;
    failed.advance(Duration::from_secs(1));
    assert!(
        library
            .prepare_recorded(clip.clone(), Some(failed))
            .is_err()
    );
    assert!(!clip.file().exists());
    assert_eq!(fs::read(&source)?, original);
    assert_eq!(fs::read_dir(source.parent().unwrap())?.count(), 1);

    let mut live = LiveOpus::start(&source)?;
    live.advance(Duration::from_millis(500));
    fs::write(clip.file(), b"existing")?;
    assert!(library.prepare_recorded(clip.clone(), Some(live)).is_err());
    assert_eq!(fs::read(clip.file())?, b"existing");
    assert_eq!(fs::read(&source)?, original);
    fs::remove_file(clip.file())?;
    let ready = library.prepare(clip)?;
    decode_opus(&ready.file(), SECOND / 2)?;
    assert_eq!(fs::read_dir(source.parent().unwrap())?.count(), 0);
    Ok(())
}

#[test]
fn invalid_inputs_and_existing_files_are_protected() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("原始.wav");
    let dest = dir.path().join("录音.wav");
    assert!(encode(&path, &dest, AudioFormat::Mp3).is_err());
    wave::Writer::create(&path)?.finish()?;
    assert!(encode(&path, &dest, AudioFormat::M4a).is_err());
    let mut data = fs::read(&path)?;
    data.extend([0; 16]);
    data[4..8].copy_from_slice(&52_u32.to_le_bytes());
    data[40..44].copy_from_slice(&16_u32.to_le_bytes());
    fs::write(&path, &data[..46])?;
    assert!(encode(&path, &dest, AudioFormat::Wav).is_err());
    data[24..28].copy_from_slice(&24_000_u32.to_le_bytes());
    data[28..32].copy_from_slice(&48_000_u32.to_le_bytes());
    fs::write(&path, &data)?;
    assert!(encode(&path, &dest, AudioFormat::Ogg).is_err());
    assert!(!dest.exists());
    fs::write(&dest, [1, 2, 3])?;
    assert!(encode(&path, &dest, AudioFormat::Wav).is_err());
    assert!(encode(&path, &path, AudioFormat::Wav).is_err());
    assert_eq!(fs::read(path)?, data);
    assert_eq!(fs::read(dest)?, [1, 2, 3]);
    assert_eq!(fs::read_dir(dir.path())?.count(), 2);
    Ok(())
}
