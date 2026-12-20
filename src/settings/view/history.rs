use super::*;

fn clock(seconds: u64) -> String {
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

fn file_size(bytes: u64) -> String {
    if bytes < 1_000_000 {
        format!("{} KB", bytes.div_ceil(1_000))
    } else {
        format!("{:.1} MB", bytes as f64 / 1_000_000.)
    }
}

impl View<'_> {
    pub(super) fn history(&mut self) {
        let page = self.layout.page;
        if self.form.history.is_empty() {
            let center = page.y + page.h.min(294.) / 2.;
            for (i, h) in [10., 22., 30., 18., 36., 25., 12.].iter().enumerate() {
                self.c.fill(
                    rect(
                        LEFT + page.w / 2. - 19. + i as f32 * 6.,
                        center - 17. - h / 2.,
                        3.,
                        *h,
                    ),
                    1.5,
                    ACCENT,
                );
            }
            self.c.text(
                rect(LEFT, center + 10., page.w, 24.),
                if self.form.history_loading {
                    "正在读取录音…"
                } else if self.form.unavailable {
                    "暂时没有可用录音"
                } else {
                    "还没有录音"
                },
                Font::Button,
                SUB,
            );
            return;
        }
        for (i, row) in self.form.history.iter().enumerate() {
            let y = self.layout.row_y(i);
            if !self.layout.visible(i) {
                continue;
            }
            let active = self.form.progress(i);
            let playing = active.is_some_and(|p| !p.paused);
            let edge = if active.is_some() { 0x815046 } else { EDGE };
            self.c.panel(rect(LEFT, y, page.w, 66.), 14., BG, edge);
            let play = rect(LEFT + 15., y + 14., 38., 38.);
            let hint = if playing {
                "暂停试听"
            } else if active.is_some() {
                "继续试听"
            } else {
                "试听录音"
            };
            self.item(Play(i), play, hint);
            let hot = self.hover == Some(Play(i));
            let color = if active.is_some() {
                if hot { 0xff9a82 } else { ACCENT }
            } else if hot {
                0x48484d
            } else {
                0x36363b
            };
            let circle = if self.pressed == Some(Play(i)) {
                play.inset(1.5)
            } else {
                play
            };
            if self.focus == Some(Play(i)) {
                self.c.fill(circle.inset(-2.), 21., ACCENT);
                self.c.fill(circle.inset(-1.), 20., BG);
            }
            self.c.fill(circle, 19., color);
            self.c.text(
                rect(
                    play.x + if playing { 0. } else { 1. },
                    play.y,
                    play.w,
                    play.h,
                ),
                if playing { "\u{e769}" } else { "\u{e768}" },
                Font::Icon,
                if active.is_some() { 0x291611 } else { INK },
            );
            self.history_details(i);
            let right = LEFT + page.w;
            self.button(
                Copy(i),
                rect(right - 142., y + 15., 88., 36.),
                if row.pending {
                    "重试复制"
                } else {
                    "复制文件"
                },
                if row.pending {
                    "重试后只复制文件，不自动发送"
                } else {
                    "复制后按 Ctrl + V 粘贴文件"
                },
                row.pending,
            );
            self.tool(
                More(i),
                rect(right - 46., y + 16., 34., 34.),
                "\u{e712}",
                "在文件夹中显示或另存一份",
            );
        }
    }

    pub(super) fn history_details(&mut self, i: usize) {
        let row = &self.form.history[i];
        let y = self.layout.row_y(i);
        let active = self.form.progress(i);
        let x = LEFT + 67.;
        let right = LEFT + self.layout.page.w;
        let w = right - 159. - x;
        let mut length = String::new();
        let mut detail = None;
        let mut seek = None;
        if let Some(progress) = active {
            if progress.duration.is_zero() {
                detail = Some("正在打开录音…".to_owned());
            } else {
                let total = progress.duration.as_secs_f32();
                let fraction = self
                    .form
                    .seeking
                    .unwrap_or(progress.position.as_secs_f32() / total)
                    .clamp(0., 1.);
                let seconds = (fraction * total) as u64;
                length = format!(
                    "{} / {}",
                    clock(seconds),
                    clock((total.round() as u64).max(1))
                );
                seek = Some(fraction);
            }
        } else {
            let ext = row
                .path
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_uppercase();
            let format = if row.original {
                "原始 WAV"
            } else if ext == "OGG" {
                "Opus"
            } else {
                &ext
            };
            detail = Some(format!("{format}  ·  {}", file_size(row.bytes)));
            match &row.duration {
                Some(Ok(time)) => length = clock((time.as_secs_f64().round() as u64).max(1)),
                Some(Err(_)) => length = "时长未知".to_owned(),
                None => {}
            }
        }
        let space = (length.len() as f32 * 8. + 6.).max(45.);
        let label = if w - space < 113. {
            row.label.split_whitespace().next_back().unwrap_or_default()
        } else {
            &row.label
        };
        self.c
            .text(rect(x, y + 10., w - space, 23.), label, Font::Small, INK);
        self.c.text(
            rect(x + w - space, y + 10., space, 23.),
            &length,
            Font::Time,
            if active.is_some() { ACCENT } else { SUB },
        );
        if let Some(fraction) = seek {
            let track = rect(x, y + 34., w, 24.);
            self.item(Seek(i), track, "拖动调整进度，方向键前后跳转 5 秒");
            self.c.fill(rect(x, y + 44., w, 4.), 2., 0x515156);
            self.c.fill(rect(x, y + 44., w * fraction, 4.), 2., ACCENT);
            let r = if self.hover == Some(Seek(i)) || self.pressed == Some(Seek(i)) {
                6.
            } else {
                4.5
            };
            self.c.fill(
                rect(x + w * fraction - r, y + 46. - r, r * 2., r * 2.),
                r,
                ACCENT,
            );
        } else if let Some(detail) = detail {
            self.c
                .text(rect(x, y + 34., w, 22.), &detail, Font::Detail, SUB);
        }
    }
}
