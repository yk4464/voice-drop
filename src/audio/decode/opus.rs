use std::{
    fs::File,
    io::{BufReader, Seek, SeekFrom},
};

use anyhow::{Result, bail, ensure};
use ogg::reading::PacketReader;
use opus::{Channels, Decoder};

use super::RATE;

type Reader = PacketReader<BufReader<File>>;

fn end_granule(reader: &mut Reader, serial: u32, first_page: u64, len: u64) -> Result<u64> {
    // 一秒语音通常小于 4 KiB。若最后一页较大，再按 Ogg 允许的最大页长向前查找。
    for window in [4096, 27 + 255 + 255 * 255] {
        let offset = len.saturating_sub(window).max(first_page);
        reader.seek_bytes(SeekFrom::Start(offset))?;
        while let Some(packet) = reader.read_packet()? {
            ensure!(packet.stream_serial() == serial, "Ogg 流标识不一致。");
            if packet.last_in_stream() {
                ensure!(
                    reader.get_mut().stream_position()? == len,
                    "Ogg 结束页后仍有数据。"
                );
                return Ok(packet.absgp_page());
            }
        }
        if offset == first_page {
            break;
        }
    }
    bail!("缺少 Ogg 录音结束页。")
}

pub(super) struct Stream {
    reader: Reader,
    decoder: Decoder,
    serial: u32,
    first_page: u64,
    delay: u64,
    granule: u64,
    target: u64,
}

impl Stream {
    pub(super) fn open(file: File) -> Result<(Self, u64)> {
        let len = file.metadata()?.len();
        let mut reader = PacketReader::new(BufReader::new(file));
        let head = reader.read_packet_expected()?;
        let tags = reader.read_packet_expected()?;
        let serial = head.stream_serial();
        ensure!(
            head.first_in_stream()
                && head.data.len() == 19
                && head.data.starts_with(b"OpusHead\x01\x01")
                && head.data[16..] == [0; 3]
                && tags.stream_serial() == serial
                && tags.data.starts_with(b"OpusTags")
                && tags.last_in_page(),
            "无法识别单声道 Ogg Opus 录音。"
        );
        let delay = u64::from(u16::from_le_bytes(head.data[10..12].try_into()?));
        let first_page = reader.get_mut().stream_position()?;
        let end = end_granule(&mut reader, serial, first_page, len)?;
        ensure!(end > delay && end <= i64::MAX as u64, "Ogg 录音尾页无效。");
        reader.seek_bytes(SeekFrom::Start(first_page))?;
        Ok((
            Self {
                reader,
                decoder: Decoder::new(RATE, Channels::Mono)?,
                serial,
                first_page,
                delay,
                granule: 0,
                target: delay,
            },
            end - delay,
        ))
    }

    pub(super) fn seek(&mut self, frame: u64) -> Result<()> {
        let target = frame + self.delay;
        // 两代编码器都约每秒写一页。预留一整页和 RFC 7845 推荐的 80 ms 预解码时间。
        const PRE_ROLL: u64 = 3840;
        let anchor = target.saturating_sub(2 * u64::from(RATE));
        self.granule = if anchor == 0 {
            self.reader.seek_bytes(SeekFrom::Start(self.first_page))?;
            0
        } else {
            ensure!(
                self.reader.seek_absgp(Some(self.serial), anchor)?,
                "没有找到对应的 Ogg 音频页。"
            );
            loop {
                let packet = self.reader.read_packet_expected()?;
                ensure!(packet.stream_serial() == self.serial, "Ogg 流标识不一致。");
                if packet.last_in_page() {
                    ensure!(packet.absgp_page() <= target - PRE_ROLL, "Ogg 页位置无效。");
                    break packet.absgp_page();
                }
            }
        };
        self.decoder.reset_state()?;
        self.target = target;
        Ok(())
    }

    pub(super) fn decode(&mut self, pcm: &mut Vec<i16>) -> Result<usize> {
        let packet = self.reader.read_packet_expected()?;
        ensure!(
            packet.stream_serial() == self.serial && !packet.data.is_empty(),
            "Ogg 音频包无效。"
        );
        pcm.resize(self.decoder.get_nb_samples(&packet.data)?, 0);
        let count = self.decoder.decode(&packet.data, pcm, false)?;
        let skip = self.target.saturating_sub(self.granule).min(count as u64);
        self.granule += count as u64;
        ensure!(
            !packet.last_in_page()
                || if packet.last_in_stream() {
                    (self.granule - count as u64..=self.granule).contains(&packet.absgp_page())
                } else {
                    packet.absgp_page() == self.granule
                },
            "Ogg 录音的采样位置不连续。"
        );
        pcm.truncate(count);
        Ok(skip as usize)
    }
}
