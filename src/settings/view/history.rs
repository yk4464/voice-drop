use super::*;

// 进度和总时长使用相同的位数，跨过整十分钟或整小时也不会挤动标题。
fn clock(seconds: u64, total: u64) -> String {
    if total >= 3600 {
        let width = (total / 3600).ilog10() as usize + 1;
        format!(
            "{:0width$}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        let width = if total >= 600 { 2 } else { 1 };
        format!("{:0width$}:{:02}", seconds / 60, seconds % 60)
    }
}

pub(super) fn file_size(bytes: u64) -> String {
    if bytes < 1_000_000 {
        format!("{} KB", bytes.div_ceil(1_000))
    } else {
        format!("{:.1} MB", bytes as f64 / 1_000_000.)
    }
}

impl View<'_> {
    pub(super) fn library_tools(&mut self) {
        let search = self.layout.search();
        let group = rect(LEFT, TOP, 232., 38.);
        self.c.fill(group, 10., WELL);
        for (i, (filter, title)) in [
            (Filter::All, "全部"),
            (Filter::Favorites, "收藏"),
            (Filter::Pending, "待处理"),
        ]
        .into_iter()
        .enumerate()
        {
            let r = rect(group.x + 3. + i as f32 * 75.3, group.y + 3., 75.3, 32.);
            let id = Show(filter);
            let active = self.form.list.filter == filter;
            self.item(
                id,
                r,
                match filter {
                    Filter::Favorites => "查看收藏，收藏的录音不会被自动清理",
                    Filter::Pending => "查看录音中断或尚未成功投递的文件",
                    Filter::All => "查看全部录音",
                },
            );
            if active || self.hover == Some(id) || self.focus == Some(id) {
                let bg = if active { 0x3c3c41 } else { 0x28282c };
                self.c
                    .panel(r, 7., bg, if self.focus == Some(id) { ACCENT } else { bg });
            }
            self.c.text(
                r,
                title,
                if active { Font::Primary } else { Font::Button },
                if active { INK } else { SUB },
            );
        }
        self.item(
            Edit(SEARCH),
            rect(search.x, search.y, search.w - 29., search.h),
            "按标题、日期或格式查找，Ctrl + F",
        );
        self.c.panel(search, 9., WELL, self.border(Edit(SEARCH)));
        self.c.text(
            rect(search.x + 9., TOP, 19., 38.),
            "\u{e721}",
            Font::Tool,
            SUB,
        );
        if self.form.list.query.is_empty() && self.focus != Some(Edit(SEARCH)) {
            self.c.text(
                rect(search.x + 35., TOP, search.w - 42., 38.),
                if search.w < 203. {
                    "搜索录音"
                } else {
                    "搜索标题、日期或格式"
                },
                Font::Detail,
                0x99999f,
            );
        } else if !self.form.list.query.is_empty() {
            self.tool(
                ClearSearch,
                rect(search.x + search.w - 29., TOP + 5., 26., 28.),
                "\u{e894}",
                "清空搜索",
            );
        }
    }

    pub(super) fn star(&mut self, id: Control, area: Rect, favorite: bool) {
        let hot = self.hover == Some(id) || self.focus == Some(id);
        self.item(
            id,
            area,
            if favorite {
                "取消收藏，恢复按保留时间清理"
            } else {
                "收藏这条录音，免于自动清理"
            },
        );
        if hot {
            self.c.fill(area, 8., HOVER);
        }
        self.c.text(
            area,
            if favorite { "\u{e735}" } else { "\u{e734}" },
            Font::Icon,
            if favorite {
                0xffc283
            } else if hot {
                INK
            } else {
                SUB
            },
        );
    }

    pub(super) fn history(&mut self) -> windows::core::Result<()> {
        let page = self.layout.page;
        if self.form.list.rows.is_empty() {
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
                } else if !self.form.list.query.is_empty() {
                    "没有匹配的录音"
                } else if self.form.list.filter == Filter::Favorites {
                    "点星标收藏录音，收藏后不会自动清理"
                } else if self.form.list.filter == Filter::Pending {
                    "没有待处理的录音"
                } else if self.form.unavailable {
                    "暂时没有可用录音"
                } else {
                    "还没有录音"
                },
                Font::Button,
                SUB,
            );
            return Ok(());
        }
        for i in self.layout.row_slots(self.form.list.rows.len()) {
            let row = self.form.row(i).unwrap();
            let y = self.layout.row_y(i);
            if !self.layout.visible(i) {
                continue;
            }
            let active = self.form.progress(i);
            let playing = active.is_some_and(|p| !p.paused);
            let area = rect(LEFT, y, page.w, 66.);
            if active.is_some() {
                self.c.panel(area, 14., BG, 0x815046);
            } else {
                self.c.fill(area, 14., BG);
            }
            let play = rect(LEFT + 15., y + 14., 38., 38.);
            let hint = if playing {
                "暂停试听"
            } else if active.is_some() {
                "继续试听"
            } else {
                "试听录音，Ctrl + C 复制文件，Ctrl + Enter 剪辑"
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
            self.history_details(i)?;
            let right = LEFT + page.w;
            let small = page.w < 495.;
            let copy_w = if small { 61. } else { 86. };
            let copy_x = right - if small { 101. } else { 134. };
            let tool_w = if small { 26. } else { 32. };
            let trim_x = copy_x - tool_w - 5.;
            self.star(
                Favorite(i),
                rect(trim_x - tool_w - 1., y + 17., tool_w, 32.),
                row.favorite,
            );
            self.tool(
                Trim(i),
                rect(trim_x, y + 17., tool_w, 32.),
                "\u{e8c6}",
                "剪辑录音，试听或导出选区",
            );
            self.button(
                Copy(i),
                rect(copy_x, y + 15., copy_w, 36.),
                if small {
                    if row.pending { "重试" } else { "复制" }
                } else if row.pending {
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
                rect(right - if small { 38. } else { 43. }, y + 16., tool_w, 34.),
                "\u{e712}",
                "更多操作 · 定位、另存、编辑标题",
            );
        }
        Ok(())
    }

    pub(super) fn history_details(&mut self, i: usize) -> windows::core::Result<()> {
        let row = self.form.row(i).unwrap();
        let y = self.layout.row_y(i);
        let active = self.form.progress(i);
        let x = LEFT + 67.;
        let right = LEFT + self.layout.page.w;
        let w = right - self.layout.actions_width() - x - 5.;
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
                let total = (total.round() as u64).max(1);
                length = format!("{} / {}", clock(seconds, total), clock(total, total));
                seek = Some(fraction);
            }
        } else {
            let format = if row.original {
                "原始 WAV"
            } else {
                row.format.name()
            };
            let date = if row.title.is_empty() {
                String::new()
            } else {
                format!("{}  ·  ", row.label)
            };
            detail = Some(format!("{date}{format}  ·  {}", file_size(row.bytes)));
            match &row.duration {
                Some(Ok(time)) => {
                    let seconds = (time.as_secs_f64().round() as u64).max(1);
                    length = clock(seconds, seconds);
                }
                Some(Err(_)) => length = "时长未知".to_owned(),
                None => {}
            }
        }
        let duration_width = self.c.text_with_width(
            rect(x, y + 9., w, 24.),
            &length,
            Font::Time,
            if active.is_some() { ACCENT } else { SUB },
        )?;
        let title_width = w - duration_width.ceil() - 10.;
        let label = if row.title.is_empty() && self.c.width(&row.label, Font::Body)? > title_width {
            row.label.split_whitespace().next_back().unwrap_or_default()
        } else {
            row.name()
        };
        self.item(
            Details(i),
            rect(x, y + 7., w, if seek.is_some() { 26. } else { 52. }),
            if row.original {
                "点击剪辑或恢复原始录音"
            } else {
                "点击剪辑，按住标题可拖出文件"
            },
        );
        self.c.text(
            rect(x, y + 9., title_width, 24.),
            label,
            if row.title.is_empty() {
                Font::Body
            } else {
                Font::Emphasis
            },
            if self.hover == Some(Details(i)) {
                ACCENT
            } else {
                INK
            },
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
                .text(rect(x, y + 33., w, 22.), &detail, Font::Detail, SUB);
        }
        Ok(())
    }
}
