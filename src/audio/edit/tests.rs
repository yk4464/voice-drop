use std::{cell::Cell, fs};

use super::*;
use crate::audio::{RATE, encode};

const SECOND: usize = RATE as usize;
const FORMATS: [AudioFormat; 4] = [
    AudioFormat::Wav,
    AudioFormat::Ogg,
    AudioFormat::Mp3,
    AudioFormat::M4a,
];

#[test]
fn peak_on_a_half_frame_boundary_belongs_to_the_exported_half() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (frames, bins) in [(48_001usize, 4096), (5, 16), (13, 4)] {
        let input = dir.path().join(format!("{frames}.wav"));
        let mut writer = Writer::create(&input)?;
        let mut data = vec![1000i16; frames];
        data[frames / 2] = i16::MAX;
        let samples = data
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect::<Vec<_>>();
        writer.append(&samples)?;
        writer.finish()?;
        let peaks = waveform(&input, false, bins, || false)?;
        let first = Excerpt::boosted(0.0..0.5, &peaks);
        assert_eq!(first.gain(), 1., "遗漏了第 {} 帧的峰值", frames / 2 + 1);
        let mut pcm = vec![0; frames];
        let mut decoder = Decoder::open_range(&input, false, first)?;
        let n = decoder.read(&mut pcm)?;
        assert_eq!(n, frames.div_ceil(2));
        assert_eq!(&pcm[..n], &data[..n]);
    }
    Ok(())
}

#[test]
fn volume_boost_is_opt_in_and_export_matches_preview_after_seek() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("轻声.wav");
    let output = dir.path().join("提升.wav");
    recorded(&source)?;
    let original = fs::read(&source)?;
    let peaks = waveform(&source, false, 1000, || false)?;
    let edit = Excerpt::boosted(0.25..0.75, &peaks);
    let mut decoder = Decoder::open_range(&source, false, edit.clone())?;
    let start = decoder.position();
    let mut pcm = vec![0i16; 2 * SECOND];
    assert_eq!(decoder.read(&mut pcm)?, 2 * SECOND);
    let peak = f32::from(pcm.iter().map(|x| x.unsigned_abs()).max().unwrap()) / 32768.;
    assert!((20. * peak.log10() + 2.).abs() < 0.001);
    decoder.seek(start + 1133)?;
    let mut seek = [0; 8192];
    decoder.read(&mut seek)?;
    assert_eq!(seek[..], pcm[1133..1133 + seek.len()]);
    export_range(&source, false, &output, AudioFormat::Wav, edit, || false)?;
    assert_eq!(fs::read(&source)?, original);
    let mut file = Decoder::open(&output, false)?;
    let mut read = vec![0i16; pcm.len()];
    assert_eq!(file.read(&mut read)?, pcm.len());
    assert_eq!(read, pcm);
    assert!(Excerpt::boosted(0.0..1., &[0., 1.]).unchanged());
    assert!(Excerpt::boosted(0.0..1., &[0., 0.]).unchanged());
    let quiet = Excerpt::boosted(0.25..0.75, &[1., 0.001, 0.001, 1.]);
    assert!((20. * quiet.gain().log10() - 12.).abs() < 0.001);
    let boundary = Excerpt::boosted(0.249..0.75, &[1., 0.001, 0.001, 1.]);
    assert_eq!(boundary.gain(), 1.);
    Ok(())
}

#[test]
fn seeking_into_a_sweep_matches_the_corresponding_waveform_samples() -> Result<()> {
    let _apartment = Apartment::enter()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("原声.wav");
    let mut writer = Writer::create(&path)?;
    let samples: Vec<_> = (0..SECOND * 6 + 75)
        .flat_map(|i| {
            let t = i as f64 / SECOND as f64;
            let phase = std::f64::consts::TAU * (200.0 * t + 135.5 * t * t);
            ((phase.sin() * 16_384.) as i16).to_le_bytes()
        })
        .collect();
    writer.append(&samples)?;
    writer.finish()?;
    for format in FORMATS {
        let input = dir.path().join(format!("输入.{}", format.extension()));
        encode(&path, &input, format)?;
        let mut decoder = Decoder::open(&input, false)?;
        let len = decoder.frames();
        let mut full = vec![0; len as usize];
        let read = decoder.read(&mut full)?;
        full.truncate(read);
        for start in [0.05, 0.56, 0.985] {
            let mut decoder = Decoder::open_range(&input, false, start..1.)?;
            let first = decoder.position() as usize;
            let mut sub = [0; 4096];
            let read = decoder.read(&mut sub)?;
            assert!(read > 3000);
            let error: u64 = sub[..read]
                .iter()
                .zip(&full[first..first + read])
                .map(|(s, t)| u64::from(s.abs_diff(*t)))
                .sum();
            // Opus 跳页后以预解码恢复滤波器状态，允许微小的振幅差异。
            let limit = if format == AudioFormat::Wav { 0 } else { 100 };
            assert!(
                error <= limit * read as u64,
                "{format:?} 跳到 {start} 后与整段解码不一致，平均差值 {}",
                error / read as u64
            );
        }
    }
    Ok(())
}

#[test]
fn very_short_aac_is_not_reported_as_a_successful_empty_container() -> Result<()> {
    let _apartment = Apartment::enter()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("原声.wav");
    recorded(&path)?;
    let out = dir.path().join("片段.m4a");
    let save = |frames| {
        export_range(
            &path,
            false,
            &out,
            AudioFormat::M4a,
            0.25..0.25 + frames as f32 / (SECOND * 4) as f32,
            || false,
        )
    };
    assert!(save(1024).unwrap_err().to_string().contains("片段太短"));
    assert!(!out.exists());
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    save(1025)?;
    let mut decoder = Decoder::open(&out, false)?;
    let mut data = [0; 2048];
    let len = decoder.read(&mut data)?;
    assert!(data[..len].iter().any(|v| v.unsigned_abs() > 8192));
    Ok(())
}

fn recorded(path: &Path) -> Result<()> {
    let mut writer = Writer::create(path)?;
    let silence = vec![0; SECOND * 2];
    writer.append(&silence)?;
    for hz in [500., 900.] {
        let samples: Vec<_> = (0..SECOND)
            .flat_map(|i| {
                let phase = std::f64::consts::TAU * hz * i as f64 / SECOND as f64;
                ((phase.sin() * 16_384.) as i16).to_le_bytes()
            })
            .collect();
        writer.append(&samples)?;
    }
    writer.append(&silence)?;
    writer.finish()?;
    Ok(())
}

#[test]
fn waveform_and_selection_include_unsaved_tail_and_full_negative_peak() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("中断.wav");
    let data: Vec<_> = [0i16, i16::MIN, -8192, 16384, 4096, 0, 0, 2048]
        .into_iter()
        .flat_map(i16::to_le_bytes)
        .collect();
    let mut writer = Writer::create(&path)?;
    writer.append(&data)?;
    drop(writer);
    let original = fs::read(&path)?;
    assert!(waveform(&path, false, 4, || false).is_err());
    assert_eq!(
        waveform(&path, true, 4, || false)?,
        [1., 0.5, 0.125, 0.0625]
    );
    assert_eq!(waveform(&path, true, 3, || false)?, [1., 0.5, 0.0625]);
    let wide = waveform(&path, true, 16, || false)?;
    assert_eq!(wide.len(), 16);
    assert_eq!(wide[2..4], [1., 1.]);
    assert_eq!(wide[14..], [0.0625, 0.0625]);
    let dest = dir.path().join("裁剪.WAV");
    export_range(&path, true, &dest, AudioFormat::Wav, 0.25..0.75, || false)?;
    assert_eq!(&fs::read(&dest)?[44..], &data[4..12]);
    assert_eq!(fs::read(path)?, original);
    assert_eq!(fs::read_dir(dir.path())?.count(), 2);
    Ok(())
}

#[test]
fn waveform_and_exports_follow_the_source_across_formats() -> Result<()> {
    let _apartment = Apartment::enter()?;
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("原声.wav");
    recorded(&source)?;
    for from in FORMATS {
        let input = dir.path().join(format!("输入.{}", from.extension()));
        encode(&source, &input, from)?;
        let untouched = fs::read(&input)?;
        let peaks = waveform(&input, false, 80, || false)?;
        assert_eq!(peaks.len(), 80);
        assert!(peaks.iter().all(|p| (0.0..=1.0).contains(p)));
        assert!(peaks[..15].iter().chain(&peaks[65..]).all(|&v| v < 0.02));
        assert!(peaks[23..57].iter().all(|&v| v > 0.25));
        let frames = Decoder::open(&input, false)?.frames();
        let expected =
            (frames as f64 * 0.75).round() as i64 - (frames as f64 * 0.25).round() as i64;
        for format in FORMATS {
            let dest =
                dir.path()
                    .join(format!("片段 #{}.{}", from.extension(), format.extension()));
            export_range(&input, false, &dest, format, 0.25..0.75, || false)?;
            let mut out = Decoder::open(&dest, false)?;
            let mut samples = vec![0; SECOND * 3];
            let n = out.read(&mut samples)?;
            let tolerance = match format {
                AudioFormat::Wav | AudioFormat::Ogg => 0,
                AudioFormat::Mp3 | AudioFormat::M4a => SECOND * 8 / 100,
            };
            assert!(
                n.abs_diff(expected as usize) <= tolerance,
                "{from:?} -> {format:?} 时长无效 {n} / {expected}"
            );
            // 只检查每秒中部的频率，避开有损编码器的首尾延迟。
            for (second, hz) in [500usize, 900].into_iter().enumerate() {
                let start = second * SECOND + SECOND / 4;
                let crossings = samples[start..start + SECOND / 2]
                    .windows(2)
                    .filter(|p| p[0] <= 0 && p[1] > 0)
                    .count();
                assert!(
                    crossings.abs_diff(hz / 2) <= 2,
                    "{from:?} -> {format:?} 第 {second} 秒过零次数为 {crossings}"
                );
            }
        }
        assert_eq!(fs::read(&input)?, untouched);
    }
    Ok(())
}

#[test]
fn bounds_and_seek_clamp_to_the_selection_without_leaking_samples() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("输入.wav");
    recorded(&path)?;
    let mut decoder = Decoder::open_range(&path, false, 0.25..0.75)?;
    assert_eq!(decoder.frames(), 4 * u64::from(RATE));
    assert_eq!(decoder.position(), u64::from(RATE));
    let mut buf = [0; 100];
    decoder.seek(u64::MAX)?;
    assert_eq!(decoder.position(), 3 * u64::from(RATE));
    assert_eq!(decoder.read(&mut buf)?, 0);
    decoder.seek(0)?;
    assert_eq!(decoder.position(), u64::from(RATE));
    assert_eq!(decoder.read(&mut buf)?, 100);
    assert!(buf.iter().any(|&v| v > 8192));
    decoder.seek(3 * u64::from(RATE) - 37)?;
    assert_eq!(decoder.read(&mut buf)?, 37);
    assert_eq!(decoder.read(&mut buf)?, 0);
    for range in [
        f32::NAN..1.,
        0.0..f32::INFINITY,
        -0.01..1.,
        0.0..1.1,
        0.5..0.5,
        0.9..0.1,
        0.0..f32::EPSILON,
    ] {
        let output = dir.path().join("错误.wav");
        assert!(export_range(&path, false, &output, AudioFormat::Wav, range, || false).is_err());
        assert!(!output.exists());
    }
    for bins in [0, usize::MAX] {
        assert!(waveform(&path, false, bins, || false).is_err());
    }
    Ok(())
}

#[test]
fn cancelled_or_contended_export_never_leaves_a_partial_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("原声.wav");
    recorded(&path)?;
    let original = fs::read(&path)?;
    let calls = Cell::new(0);
    let stop = || {
        calls.set(calls.get() + 1);
        calls.get() > 3
    };
    assert!(waveform(&path, false, 512, stop)?.is_empty());
    calls.set(0);
    let dest = dir.path().join("片段.wav");
    let wav = AudioFormat::Wav;
    assert!(export_range(&path, false, &dest, wav, 0.0..1.0, stop).is_err());
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    assert!(export_range(&path, false, &dest, AudioFormat::Mp3, 0.0..1.0, || false).is_err());
    assert!(export_range(&path, false, &path, wav, 0.0..1.0, || false).is_err());
    let contend = || {
        if fs::read_dir(dir.path()).unwrap().count() == 2 {
            fs::write(&dest, b"keep").unwrap();
        }
        false
    };
    assert!(export_range(&path, false, &dest, wav, 0.25..0.75, contend).is_err());
    assert_eq!(fs::read(dest)?, b"keep");
    assert_eq!(fs::read(path)?, original);
    assert_eq!(fs::read_dir(dir.path())?.count(), 2);
    Ok(())
}

#[test]
fn cancelling_a_compressed_export_discards_both_temporary_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("原声.wav");
    recorded(&path)?;
    for format in [AudioFormat::Ogg, AudioFormat::Mp3, AudioFormat::M4a] {
        let dest = path.with_extension(format.extension());
        let stop = || fs::read_dir(dir.path()).unwrap().count() >= 3;
        let error = export_range(&path, false, &dest, format, 0.0..1.0, stop).unwrap_err();
        assert!(error.to_string().contains("取消"), "{error:#}");
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    }
    Ok(())
}
