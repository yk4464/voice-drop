use std::fs;

use super::*;
use crate::{
    audio::{Apartment, encode, wave::Writer},
    model::AudioFormat,
};

const SECOND: usize = RATE as usize;

fn tones(samples: usize) -> Vec<u8> {
    (0..samples)
        .flat_map(|i| {
            let hz = 400.0 + 100.0 * (i / SECOND) as f64;
            let phase = std::f64::consts::TAU * hz * (i % SECOND) as f64 / SECOND as f64;
            ((phase.sin() * 12_000.0) as i16).to_le_bytes()
        })
        .collect()
}

#[test]
fn read_and_seek_across_all_formats() -> Result<()> {
    let _apartment = Apartment::enter()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("输入.wav");
    let samples = SECOND * 4 + 7505;
    let mut writer = Writer::create(&path)?;
    writer.append(&tones(samples))?;
    writer.finish()?;
    for format in [
        AudioFormat::Wav,
        AudioFormat::Ogg,
        AudioFormat::Mp3,
        AudioFormat::M4a,
    ] {
        let dest = dir.path().join(format!(
            "试听 文件 #1.{}",
            format.extension().to_ascii_uppercase()
        ));
        encode(&path, &dest, format)?;
        let mut decoder = Decoder::open(&dest, false)?;
        let exact = matches!(format, AudioFormat::Wav | AudioFormat::Ogg);
        let tolerance = if exact { 0 } else { SECOND * 8 / 100 };
        let frames = decoder.frames() as usize;
        let mut packet = [0; 1753];
        let mut count = 0;
        let mut last = 0;
        loop {
            let read = decoder.read(&mut packet)?;
            if read == 0 {
                break;
            }
            if let Some(i) = packet[..read].iter().rposition(|v| v.unsigned_abs() > 1000) {
                last = count + i;
            }
            count += read;
        }
        assert!(
            frames.abs_diff(samples) <= tolerance,
            "{format:?}: {frames}"
        );
        assert!(count.abs_diff(samples) <= tolerance, "{format:?}: {count}");
        assert!(last + SECOND / 100 >= samples, "{format:?}: {last}");
        // 跨页跳转、向后跳、跳到结束再从开头恢复，检查实际内容而非只验返回的时间。
        decoder.seek(u64::MAX)?;
        assert_eq!(decoder.read(&mut packet)?, 0);
        for second in [3, 1, 2, 0] {
            let position = second * SECOND + SECOND / 4;
            decoder.seek(position as u64)?;
            let mut data = [0; SECOND / 5];
            assert_eq!(decoder.read(&mut data)?, data.len());
            let crossings = data.windows(2).filter(|v| v[0] <= 0 && v[1] > 0).count();
            let expected = (400 + 100 * second) / 5;
            assert!(
                crossings.abs_diff(expected) <= 2,
                "{format:?} {second}: {crossings}"
            );
        }
        decoder.seek((samples - SECOND / 10) as u64)?;
        let mut tail = [0; SECOND / 5];
        let tail_len = decoder.read(&mut tail)?;
        let tail_last = tail[..tail_len]
            .iter()
            .rposition(|v| v.unsigned_abs() > 1000)
            .unwrap();
        assert!(
            tail_last + SECOND / 100 >= SECOND / 10,
            "{format:?}: {tail_last}"
        );
        assert_eq!(decoder.read(&mut packet)?, 0);
        if exact {
            decoder.seek((samples - 317) as u64)?;
            assert_eq!(decoder.read(&mut packet)?, 317);
            assert!(packet[..317].iter().any(|v| v.unsigned_abs() > 1000));
            assert_eq!(decoder.read(&mut packet)?, 0);
        }
    }
    Ok(())
}

#[test]
fn long_opus_seek() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("长.wav");
    let mut writer = Writer::create(&path)?;
    let tone = tones(2 * SECOND);
    for _ in 0..65 {
        writer.append(&tone)?;
    }
    writer.finish()?;
    let dest = path.with_extension("ogg");
    encode(&path, &dest, AudioFormat::Ogg)?;
    // 跨过 ogg 库尾部顺序查找的范围，覆盖文件前半段需要二分定位的情况。
    assert!(dest.metadata()?.len() > 200 * 1024);
    let mut decoder = Decoder::open(&dest, false)?;
    assert_eq!(decoder.frames(), 130 * u64::from(RATE));
    for second in [129, 1, 50, 2, 70, 127, 5] {
        decoder.seek(second * u64::from(RATE) + 3529)?;
        let mut data = [0; 4800];
        assert_eq!(decoder.read(&mut data)?, data.len());
        let crossings = data.windows(2).filter(|v| v[0] <= 0 && v[1] > 0).count();
        assert!(crossings.abs_diff(40 + 10 * (second % 2) as usize) <= 2);
    }
    drop(decoder);
    let len = dest.metadata()?.len();
    File::options().write(true).open(&dest)?.set_len(len - 1)?;
    assert!(Decoder::open(&dest, false).is_err());
    Ok(())
}

#[test]
fn pending_preview_reads_the_unsaved_tail_without_touching_the_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("中断录音.wav");
    let mut writer = Writer::create(&path)?;
    writer.append(&tones(1234))?;
    drop(writer);
    let bytes = fs::read(&path)?;
    assert!(Decoder::open(&path, false).is_err());
    let mut decoder = Decoder::open(&path, true)?;
    assert_eq!(decoder.frames(), 1234);
    let mut output = [0; 1500];
    assert_eq!(decoder.read(&mut output)?, 1234);
    assert_eq!(fs::read(&path)?, bytes);
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    Ok(())
}

#[test]
fn malformed_audio_is_rejected() -> Result<()> {
    let _apartment = Apartment::enter()?;
    let dir = tempfile::tempdir()?;
    for ext in ["wav", "ogg", "mp3", "m4a", "txt"] {
        let file = dir.path().join(format!("损坏.{ext}"));
        fs::write(&file, b"bad")?;
        assert!(Decoder::open(&file, false).is_err(), "{ext}");
    }
    Ok(())
}
