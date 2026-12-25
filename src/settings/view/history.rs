use super::*;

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
            self.c.fill(area, 8., self.pal.hover);
        }
        self.c.text(
            area,
            if favorite { "\u{e735}" } else { "\u{e734}" },
            Font::Icon,
            if favorite {
                self.pal.warn
            } else if hot {
                self.pal.ink
            } else {
                self.pal.sub
            },
        );
    }

    pub(super) fn history_rows(&mut self) -> windows::core::Result<()> {
        let page = self.layout.page;
        if self.form.list.rows.is_empty() {
            let center = page.y + (page.h.min(240.) / 2.).max(40.);
            let pal = self.pal;
            let title = if self.form.history_loading {
                "正在读取录音…"
            } else if self.form.library_query.in_trash {
                "最近删除为空"
            } else if !self.form.list.query.is_empty()
                || !self.form.library_query.tags.is_empty()
                || self.form.library_query.format.is_some()
            {
                "没有匹配筛选条件的录音"
            } else {
                "还没有录音，可导入外部音频或开始录音"
            };
            self.c.text(
                rect(LEFT + 12., center - 20., page.w - 24., 30.),
                title,
                Font::Body,
                pal.sub,
            );
            self.button(
                ImportAudio,
                rect(LEFT + page.w / 2. - 60., center + 18., 120., 36.),
                "导入外部音频",
                "导入 WAV / M4A / MP3 / OGG 音频",
                false,
            );
            return Ok(());
        }
        for i in self.layout.row_slots(self.form.list.rows.len()) {
            if i >= self.form.list.rows.len() || !self.layout.visible(i) {
                continue;
            }
            let row = self.form.row(i).unwrap();
            let y = self.layout.row_y(i);
            let pal = self.pal;
            let selected = self.form.selected_ids.contains(&row.id);
            let card = rect(LEFT, y, page.w, ROW - 8.);
            let active = self.form.progress(i);
            self.c.fill(card, 13., pal.bg);
            if active.is_some() {
                self.c
                    .fill(rect(LEFT + 4., y + 14., 3., ROW - 36.), 1.5, pal.accent);
            }
            if selected {
                self.c
                    .fill(rect(LEFT, y + 10., 3., ROW - 28.), 1.5, pal.accent);
            }
            if self.focus.and_then(Control::row_index) == Some(i) {
                self.c
                    .fill(rect(LEFT + 2., y, 2., ROW - 8.), 1., pal.accent);
            }

            // 多选复选框
            let check = rect(LEFT + 10., y + 23., 26., 26.);
            self.item(
                SelectRow(i),
                check,
                "勾选批量操作（Ctrl 切换单条，Shift 范围连选）",
            );
            self.c.panel(
                check,
                6.,
                if selected { pal.accent } else { pal.well },
                if selected { pal.accent } else { pal.sub },
            );
            if selected {
                self.c.text(check, "✓", Font::Button, pal.accent_text);
            }

            let play = rect(LEFT + 36., y + 17., 38., 38.);
            let playing = active.is_some_and(|p| !p.paused);
            self.item(
                Play(i),
                play,
                if playing {
                    "暂停试听"
                } else if active.is_some() {
                    "继续试听"
                } else {
                    "试听录音（Ctrl+点击行可多选）"
                },
            );
            self.c.fill(
                play,
                19.,
                if active.is_some() {
                    pal.accent
                } else {
                    pal.well
                },
            );
            self.c.text(
                rect(
                    play.x + if playing { 0. } else { 1. },
                    play.y,
                    play.w,
                    play.h,
                ),
                if playing { "\u{e769}" } else { "\u{e768}" },
                Font::Icon,
                if active.is_some() {
                    pal.accent_text
                } else {
                    pal.ink
                },
            );

            self.history_details(i)?;

            // 右侧固定宽度动作列，起点严格晚于 detail_area 右边界。
            let right = LEFT + page.w;
            let aw = self.layout.actions_width();
            let cx = right - aw;
            self.star(Favorite(i), rect(cx, y + 19., 30., 34.), row.favorite);
            self.button(
                OpenMeta(i),
                rect(cx + 34., y + 20., 30., 32.),
                "签",
                "编辑这条录音的标签与文字备注",
                false,
            );
            self.tool(
                Trim(i),
                rect(cx + 68., y + 19., 30., 34.),
                "\u{e8c6}",
                "在 Studio 2.0 剪辑录音",
            );
            let copy_w = (aw - 140.).max(50.);
            if row.deleted_at.is_some() {
                self.button(
                    Copy(i),
                    rect(cx + 102., y + 17., copy_w, 36.),
                    "还原",
                    "从最近删除还原此录音",
                    false,
                );
            } else {
                self.button(
                    Copy(i),
                    rect(cx + 102., y + 17., copy_w, 36.),
                    if row.pending { "重试" } else { "复制" },
                    if row.pending {
                        "重试投递/导出"
                    } else {
                        "复制录音文件到剪贴板"
                    },
                    row.pending,
                );
            }
            self.tool(
                More(i),
                rect(right - 34., y + 19., 30., 34.),
                "\u{e712}",
                "更多：投递、另存、回收站",
            );
        }
        Ok(())
    }

    pub(super) fn history_details(&mut self, i: usize) -> windows::core::Result<()> {
        let Some(row) = self.form.row(i) else {
            return Ok(());
        };
        let area = self.layout.detail_area(i);
        let x = area.x;
        let ay = area.y;
        let dw = area.w;
        let pal = self.pal;
        let active = self.form.progress(i);
        let mut length = String::new();
        let mut seek = None;
        if let Some(progress) = active {
            if progress.duration.is_zero() {
                length = "…".into();
            } else {
                let total = progress.duration.as_secs_f32();
                let fraction = self
                    .form
                    .seeking
                    .unwrap_or(progress.position.as_secs_f32() / total)
                    .clamp(0., 1.);
                let seconds = (fraction * total) as u64;
                let total_u = (total.round() as u64).max(1);
                length = format!("{} / {}", clock(seconds, total_u), clock(total_u, total_u));
                seek = Some(fraction);
            }
        } else {
            match &row.duration {
                Some(Ok(time)) => {
                    let seconds = (time.as_secs_f64().round() as u64).max(1);
                    length = clock(seconds, seconds);
                }
                Some(Err(_)) => length = "未知".to_owned(),
                None => {}
            }
        }
        self.c.text(
            rect(x + dw - 90., ay + 2., 90., 22.),
            &length,
            Font::Time,
            if active.is_some() {
                pal.accent_ink
            } else {
                pal.sub
            },
        );
        let label = row.name();
        self.c.text(
            rect(x, ay + 2., (dw - 96.).max(20.), 23.),
            label,
            if row.title.is_empty() {
                Font::Body
            } else {
                Font::Emphasis
            },
            pal.ink,
        );

        if let Some(fraction) = seek {
            self.item(
                Details(i),
                rect(x, ay + 1., dw, 24.),
                "点击在 Studio 2.0 中打开",
            );
            let track_hit = rect(x, ay + 26., dw, 16.);
            self.item(Seek(i), track_hit, "拖动调整播放进度，方向键前后 5 秒");
            self.c.fill(rect(x, ay + 31., dw, 4.), 2., pal.bar_muted);
            self.c.fill(
                rect(x, ay + 31., (dw * fraction).max(2.), 4.),
                2.,
                pal.accent,
            );
            let tx = x + dw * fraction;
            self.c
                .fill(rect(tx - 4.5, ay + 28.5, 9., 9.), 4.5, pal.accent);
        } else {
            self.item(
                Details(i),
                rect(x, ay + 1., dw, 65.),
                "点击打开 Studio 2.0；Ctrl/Shift+点击多选",
            );
            let fmt = if row.original {
                "原始 WAV".to_string()
            } else {
                row.format.name().to_string()
            };
            let app = if row.target_app.is_empty() {
                "未指定应用".to_string()
            } else {
                row.target_app.clone()
            };
            let line2 = if row.title.is_empty() {
                format!("{fmt} · {} · 目标 {app}", file_size(row.bytes))
            } else {
                format!(
                    "{} · {fmt} · {} · 目标 {app}",
                    row.label,
                    file_size(row.bytes)
                )
            };
            self.c
                .text(rect(x, ay + 25., dw, 19.), &line2, Font::Detail, pal.sub);
        }
        let tags_txt = if row.tags.is_empty() {
            "无标签".to_string()
        } else {
            format!(
                "标签：{}",
                row.tags
                    .iter()
                    .take(4)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let line3 = if row.note.trim().is_empty() {
            format!(
                "{}  ·  创建 {}",
                tags_txt,
                row.created_utc
                    .with_timezone(&chrono::Local)
                    .format("%m-%d %H:%M")
            )
        } else {
            format!("{}  ·  备注：{}", tags_txt, row.note)
        };
        self.c
            .text(rect(x, ay + 45., dw, 20.), &line3, Font::Detail, pal.sub);
        Ok(())
    }
}
