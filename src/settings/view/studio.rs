use super::*;
use crate::settings::studio::precise;

impl View<'_> {
    pub(super) fn studio(&mut self) -> windows::core::Result<()> {
        let Some(s) = &self.form.studio else {
            return Ok(());
        };
        let Some(row) = self.form.selected() else {
            return Ok(());
        };
        let p = self.layout.page;
        let y = TOP - self.layout.offset;
        let right = LEFT + p.w;
        if let Some(field) = self.layout.editors[TITLE] {
            self.item(Edit(TITLE), field, "标题最多 80 个字符，留空恢复默认");
            self.c.panel(field, 8., WELL, self.border(Edit(TITLE)));
        } else {
            self.c
                .text(rect(LEFT, y, p.w - 212., 29.), row.name(), Font::Title, INK);
            let date = if row.title.is_empty() {
                String::new()
            } else {
                format!("{}  ·  ", row.label)
            };
            let format = if row.original {
                "原始 WAV"
            } else {
                row.format.name()
            };
            self.c.text(
                rect(LEFT, y + 28., p.w - 100., 24.),
                &format!(
                    "{date}{format}  ·  {}  ·  {}",
                    history::file_size(row.bytes),
                    precise(s.duration)
                ),
                Font::Detail,
                SUB,
            );
            self.tool(
                Rename,
                rect(right - 77., y + 7., 34., 34.),
                "\u{e70f}",
                "编辑标题，F2",
            );
            if s.ready() {
                self.tool(
                    ZoomOut,
                    rect(right - 206., y, 32., 29.),
                    "\u{e71f}",
                    "缩小波形，Ctrl + −",
                );
                let fit = rect(right - 172., y, 48., 29.);
                self.item(FitWave, fit, "恢复完整波形，Ctrl + 0");
                self.c.text(
                    fit,
                    &format!("{:.0}×", 1. / s.span()),
                    Font::Button,
                    if self.focus == Some(FitWave) || self.hover == Some(FitWave) {
                        ACCENT
                    } else {
                        SUB
                    },
                );
                self.tool(
                    ZoomIn,
                    rect(right - 122., y, 32., 29.),
                    "\u{e8a3}",
                    "放大波形，Ctrl + 滚轮",
                );
            }
        }
        self.star(
            StarSelection,
            rect(right - 36., y + 7., 34., 34.),
            row.favorite,
        );
        self.draw_wave();
        if !s.ready() {
            if let Some(Err(message)) = &s.wave {
                self.c.text(
                    rect(LEFT + 4., self.layout.times_y(), p.w - 8., 80.),
                    message,
                    Font::Status,
                    WARN,
                );
            }
            return Ok(());
        }
        let t = self.layout.times_y();
        let time_w = self.layout.times_width();
        let pad = if time_w < 148. { 6. } else { 12. };
        let value_width = time_w - pad * 2. - 30.;
        let time_font = if self.c.width(&precise(s.duration), Font::Mono)? <= value_width {
            Font::Mono
        } else {
            Font::Tick
        };
        for (i, (label, time)) in [
            ("起点", s.range.start),
            ("终点", s.range.end),
            ("时长", s.range.end - s.range.start),
        ]
        .into_iter()
        .enumerate()
        {
            let area = rect(LEFT + i as f32 * (time_w + 16.), t + 2., time_w, 38.);
            let point = if i == 0 {
                Boundary::Start
            } else {
                Boundary::End
            };
            if let Some(field) = (i < 2).then(|| self.layout.editors[START + i]).flatten() {
                self.item(Edit(START + i), field, "可用秒数或 分:秒.毫秒");
                self.c.panel(field, 8., WELL, self.border(Edit(START + i)));
                continue;
            }
            let id = SetTime(point);
            if i != 2 {
                self.item(id, area, "点击输入精确时间，I / O 将光标设为起点或终点");
                self.c.panel(area, 8., WELL, self.border(id));
            }
            self.c.text(
                rect(area.x + pad, area.y, 28., area.h),
                label,
                Font::Detail,
                SUB,
            );
            self.c.text(
                rect(area.x + pad + 30., area.y, value_width, area.h),
                &precise(s.time(time)),
                time_font,
                if i == 2 { ACCENT } else { INK },
            );
        }

        let cy = t + 76.;
        let playing = self.form.preview.as_ref().is_some_and(|(_, p)| !p.paused);
        let play = rect(LEFT, cy - 20., 40., 40.);
        self.item(PlayRange, play, "空格播放或暂停，方向键前后跳转 1 秒");
        if self.focus == Some(PlayRange) {
            self.c.fill(play.inset(-2.), 22., INK);
        }
        self.c.fill(
            play,
            20.,
            if self.hover == Some(PlayRange) {
                0xff9c88
            } else {
                ACCENT
            },
        );
        self.c.text(
            play,
            if playing { "\u{e769}" } else { "\u{e768}" },
            Font::Glyph,
            0x281410,
        );
        let narrow = p.w < 530.;
        if !narrow {
            self.c.text(
                rect(LEFT + 52., cy - 15., 76., 30.),
                if playing {
                    "暂停试听"
                } else if self.form.preview.is_some() {
                    "继续试听"
                } else {
                    "试听选区"
                },
                Font::Body,
                INK,
            );
        }
        let undo_x = LEFT + if narrow { 47. } else { 130. };
        if !s.undo.is_empty() {
            self.tool(
                Undo,
                rect(undo_x, cy - 16., 31., 32.),
                "\u{e7a7}",
                "撤销上次选区调整，Ctrl + Z",
            );
        }
        if !s.redo.is_empty() {
            self.tool(
                Redo,
                rect(undo_x + 34., cy - 16., 31., 32.),
                "\u{e7a6}",
                "重做，Ctrl + Y",
            );
        }
        let tools_width = if narrow { 194. } else { 216. };
        let reset_width = if narrow { 88. } else { 98. };
        let boost_width = if narrow { 92. } else { 106. };
        let area = rect(
            right - tools_width - boost_width - 8.,
            cy - 18.,
            boost_width,
            36.,
        );
        if s.boost {
            self.item(Boost, area, "点击还原音量，原文件不变");
            self.c.panel(
                area,
                9.,
                0x412e29,
                if self.hover == Some(Boost) || self.focus == Some(Boost) {
                    INK
                } else {
                    ACCENT
                },
            );
            self.c.text(
                area,
                &format!("+{:.1} dB", 20. * s.audio().gain().log10()),
                Font::Primary,
                ACCENT,
            );
        } else {
            self.button(
                Boost,
                area,
                "提升音量",
                "按所选片段的峰值提升音量，最多 12 dB。仅影响试听和导出副本",
                false,
            );
        }
        self.button(
            TrimSilence,
            rect(
                right - tools_width,
                cy - 18.,
                tools_width - reset_width - 8.,
                36.,
            ),
            "去首尾静音",
            "仅调整选区，保留开头和结尾各 150 毫秒余量",
            false,
        );
        self.button(
            ResetRange,
            rect(right - reset_width, cy - 18., reset_width, 36.),
            "重置选区",
            "恢复整段录音",
            false,
        );
        self.label(cy + 67., "\u{e8d6}", "导出格式");
        self.formats(cy + 67., s.format, true);
        Ok(())
    }

    pub(super) fn draw_wave(&mut self) {
        let Some(s) = &self.form.studio else { return };
        let track = self.layout.wave();
        self.c.panel(
            rect(LEFT, track.y - 31., self.layout.page.w, track.h + 64.),
            14.,
            BG,
            EDGE,
        );
        if !s.ready() {
            self.c.text(
                track,
                if s.wave.is_none() {
                    "正在读取波形…"
                } else {
                    "无法读取波形"
                },
                Font::Button,
                SUB,
            );
            return;
        }
        let Some(Ok(peaks)) = &s.wave else { return };
        let middle = track.y + track.h / 2.;
        let x = |fraction: f32| track.x + track.w * s.position(fraction);
        let a = x(s.range.start);
        let b = x(s.range.end);
        self.c.fill(track, 6., 0x1b1b1e);
        let start = a.max(track.x);
        self.c.fill(
            rect(start, track.y, b.min(track.x + track.w) - start, track.h),
            3.,
            0x432c2a,
        );
        let labels = (track.w / 100.).floor().clamp(3., 10.) as usize;
        for i in 0..=labels {
            let time = s.fraction(i as f32 / labels as f32);
            let pos = x(time);
            let elapsed = s.time(time);
            let sec = elapsed.as_secs();
            let value = if s.time(s.span()).as_secs() < 10 {
                format!("{:.2}", elapsed.as_secs_f32())
            } else {
                format!("{:02}:{:02}", sec / 60, sec % 60)
            };
            self.c.text(
                rect(pos - 28., track.y - 25., 56., 23.),
                &value,
                Font::Tick,
                SUB,
            );
            self.c.fill(
                rect(pos, track.y + 1., 1., track.h - 2.),
                0.,
                if pos < a || pos > b { EDGE } else { 0x593935 },
            );
        }
        let count = (track.w / 3.).round() as usize;
        let gain = s.audio().gain();
        let unit = track.w / count as f32;
        for i in 0..count {
            let index =
                |i: usize| (s.fraction(i as f32 / count as f32) * peaks.len() as f32) as usize;
            let l = index(i).min(peaks.len() - 1);
            let r = index(i + 1).max(l + 1).min(peaks.len());
            let val = peaks[l..r].iter().copied().fold(0.0f32, f32::max);
            let pos = track.x + unit * (i as f32 + 0.5);
            let val = if pos < a || pos > b {
                val
            } else {
                (val * gain).min(1.)
            };
            let h = (val.sqrt() * (track.h - 12.)).max(2.);
            let accent = if pos < a || pos > b {
                0x64646c
            } else if pos < x(s.cursor) {
                0xffb59f
            } else {
                ACCENT
            };
            self.c
                .fill(rect(pos - 1., middle - h / 2., 2., h), 1., accent);
        }
        for (side, pos) in [(Boundary::Start, a), (Boundary::End, b)] {
            if !(track.x..=track.x + track.w).contains(&pos) {
                continue;
            }
            let id = Handle(side);
            let active =
                self.hover == Some(id) || self.pressed == Some(id) || self.focus == Some(id);
            let color = if active { INK } else { 0xff987d };
            let dx = if side == Boundary::Start { -12. } else { 0. };
            let grip = rect(pos + dx, middle - 17., 12., 34.);
            let hit = if side == Boundary::Start {
                rect(
                    pos - 15.,
                    track.y - 4.,
                    15. + ((b - a) / 2.).min(5.),
                    track.h + 8.,
                )
            } else {
                let pad = ((b - a) / 2.).min(5.);
                rect(pos - pad, track.y - 4., 15. + pad, track.h + 8.)
            };
            self.item(
                id,
                hit,
                "拖动调整，方向键微调 10 毫秒，按住 Shift 调整 1 秒",
            );
            self.c
                .fill(rect(pos - 1., track.y - 2., 2., track.h + 4.), 1., color);
            self.c.fill(grip, 4., color);
            self.c
                .fill(rect(grip.x + 5., middle - 6., 2., 12.), 1., 0x5c3129);
        }
        self.item(Wave, track, "点击定位，Shift 拖动选取片段，Ctrl + 滚轮缩放");
        let playhead = x(s.cursor);
        if (track.x..=track.x + track.w).contains(&playhead) {
            self.c
                .fill(rect(playhead - 0.75, track.y, 1.5, track.h + 5.), 0., INK);
        }
        let label_x = if s.span() < 1. {
            let bar = self.layout.overview();
            self.item(Pan, bar, "拖动查看其他位置，也可按住 Shift 滚动");
            self.c
                .fill(rect(bar.x, bar.y + 9., bar.w, 4.), 2., 0x424247);
            self.c.fill(
                rect(
                    bar.x + bar.w * s.range.start,
                    bar.y + 9.,
                    bar.w * (s.range.end - s.range.start),
                    4.,
                ),
                2.,
                0xac6757,
            );
            self.c.fill(
                rect(
                    bar.x + bar.w * s.viewport.start,
                    bar.y + 7.,
                    bar.w * s.span(),
                    8.,
                ),
                4.,
                SUB,
            );
            self.c.fill(
                rect(bar.x + bar.w * s.cursor, bar.y + 5., 1.5, 12.),
                0.,
                INK,
            );
            track.x + track.w - 96.
        } else {
            (playhead - 52.).clamp(track.x - 18., track.x + track.w - 86.)
        };
        self.c.text(
            rect(label_x, track.y + track.h + 6., 104., 23.),
            &precise(s.time(s.cursor)),
            Font::Mono,
            INK,
        );
    }
}
