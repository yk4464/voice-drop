use super::*;
use crate::settings::studio::precise;
use std::time::Duration;

impl View<'_> {
    pub(super) fn studio_top(&mut self) -> windows::core::Result<()> {
        let Some(s) = &self.form.studio else {
            return Ok(());
        };
        let Some(row) = self.form.selected() else {
            return Ok(());
        };
        let p = self.layout.page;
        let y = TOP - self.layout.offset;
        let right = LEFT + p.w;
        let pal = self.pal;
        if let Some(field) = self.layout.editors[crate::settings::TITLE] {
            self.item(
                Edit(crate::settings::TITLE),
                field,
                "标题最多 80 个字符，留空恢复默认",
            );
            self.c.panel(
                field,
                8.,
                pal.well,
                self.border(Edit(crate::settings::TITLE)),
            );
        } else {
            let tools_left = right - 190.;
            self.c.text(
                rect(LEFT, y, (tools_left - LEFT - 8.).max(60.), 28.),
                row.name(),
                Font::Title,
                pal.ink,
            );
            let out_secs = s.doc.output_seconds(s.source_secs());
            let edited = if s.doc.is_identity() {
                String::new()
            } else {
                format!(
                    " → 剪辑后 {}",
                    precise(Duration::from_secs_f64(out_secs.max(0.)))
                )
            };
            let format = if row.original {
                "原始 WAV"
            } else {
                row.format.name()
            };
            self.c.text(
                rect(LEFT, y + 28., (p.w - 16.).max(80.), 22.),
                &format!(
                    "{format} · {} · 原始 {}{}",
                    history::file_size(row.bytes),
                    precise(s.duration),
                    edited
                ),
                Font::Detail,
                pal.sub,
            );
            self.tool(
                Rename,
                rect(right - 188., y + 2., 28., 30.),
                "\u{e70f}",
                "编辑标题，F2",
            );
            self.tool(
                ZoomOut,
                rect(right - 154., y, 28., 32.),
                "\u{e71f}",
                "缩小波形，Ctrl + −",
            );
            let fit = rect(right - 124., y, 42., 32.);
            self.item(FitWave, fit, "恢复完整波形，Ctrl + 0");
            self.c.text(
                fit,
                &format!("{:.0}×", 1. / s.span()),
                Font::Detail,
                if self.focus == Some(FitWave) || self.hover == Some(FitWave) {
                    pal.accent_ink
                } else {
                    pal.sub
                },
            );
            self.tool(
                ZoomIn,
                rect(right - 80., y, 28., 32.),
                "\u{e8a3}",
                "放大波形，滚轮缩放",
            );
            self.star(StarSelection, rect(right - 38., y, 34., 32.), row.favorite);
        }
        self.draw_wave();
        if !s.ready() {
            if let Some(Err(message)) = &s.wave {
                self.c.text(
                    rect(LEFT + 4., self.layout.times_y(), p.w - 8., 80.),
                    message,
                    Font::Status,
                    pal.warn,
                );
            }
            return Ok(());
        }
        let t = self.layout.times_y();
        let time_w = self.layout.times_width();
        let pad = if time_w < 148. { 6. } else { 12. };
        let value_width = (time_w - pad * 2. - 30.).max(20.);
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
            if let Some(field) = (i < 2)
                .then(|| self.layout.editors[crate::settings::START + i])
                .flatten()
            {
                self.item(
                    Edit(crate::settings::START + i),
                    field,
                    "可用秒数或 分:秒.毫秒",
                );
                self.c.panel(
                    field,
                    8.,
                    pal.well,
                    self.border(Edit(crate::settings::START + i)),
                );
                continue;
            }
            let id = SetTime(point);
            if i != 2 {
                self.item(id, area, "点击输入精确时间，I / O 将光标设为起点或终点");
                self.c.panel(area, 8., pal.well, self.border(id));
            }
            self.c.text(
                rect(area.x + pad, area.y, 28., area.h),
                label,
                Font::Detail,
                pal.sub,
            );
            self.c.text(
                rect(area.x + pad + 30., area.y, value_width, area.h),
                &precise(s.time(time)),
                time_font,
                if i == 2 { pal.accent_ink } else { pal.ink },
            );
        }

        // 传输行：紧凑排布保证最小窗口宽度下不重叠。
        let cy = t + 76.;
        let playing = self.form.preview.as_ref().is_some_and(|(_, p)| !p.paused);
        let play = rect(LEFT, cy - 20., 40., 40.);
        self.item(
            PlayRange,
            play,
            "播放/暂停当前试听（空格）· A/B 可切换原始与处理后",
        );
        self.c.fill(
            play,
            20.,
            if self.hover == Some(PlayRange) {
                crate::settings::theme::mix(pal.accent, 0xffffff, 0.12)
            } else {
                pal.accent
            },
        );
        self.c.text(
            play,
            if playing { "\u{e769}" } else { "\u{e768}" },
            Font::Glyph,
            pal.accent_text,
        );
        self.c.text(
            rect(LEFT + 48., cy - 15., 58., 30.),
            "试听",
            Font::Body,
            pal.ink,
        );

        self.tool(
            Undo,
            rect(LEFT + 108., cy - 16., 30., 32.),
            "\u{e7a7}",
            "撤销（Ctrl+Z，含剪辑方案/增益/变速/标记快照）",
        );
        self.tool(
            Redo,
            rect(LEFT + 140., cy - 16., 30., 32.),
            "\u{e7a6}",
            "重做（Ctrl+Y）",
        );

        self.draw_button(
            ResetRange,
            rect(right - 70., cy - 17., 70., 34.),
            "重置选区",
            "选区恢复整段（不改 EditDoc 剪辑）",
            plan::BtnStyle::Normal,
            false,
        );
        self.draw_button(
            TrimSilence,
            rect(right - 148., cy - 17., 70., 34.),
            "去首尾静音",
            "仅收缩选区首尾静音（旧版选区修剪）",
            plan::BtnStyle::Normal,
            false,
        );
        self.draw_button(
            Boost,
            rect(right - 226., cy - 17., 70., 34.),
            if s.boost { "提音量中" } else { "提音量" },
            "选区峰值提升音量（兼容旧版，另可在下方开启 EditDoc boost）",
            if s.boost {
                plan::BtnStyle::Active
            } else {
                plan::BtnStyle::Normal
            },
            s.boost,
        );
        Ok(())
    }

    pub(super) fn draw_wave(&mut self) {
        let Some(s) = &self.form.studio else { return };
        let track = self.layout.wave();
        let pal = self.pal;
        self.c.panel(
            rect(LEFT, track.y - 31., self.layout.page.w, track.h + 64.),
            14.,
            pal.bg,
            pal.edge,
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
                pal.sub,
            );
            return;
        }
        let Some(Ok(peaks)) = &s.wave else { return };
        if peaks.is_empty() {
            return;
        }
        let middle = track.y + track.h / 2.;
        let x = |fraction: f32| track.x + track.w * s.position(fraction);
        let a = x(s.range.start);
        let b = x(s.range.end);
        self.c.fill(track, 6., pal.wave_bg);
        self.c.fill_alpha(track, 6., pal.accent, 0.0);
        let sel_l = a.max(track.x);
        let sel_r = b.min(track.x + track.w);
        if sel_r > sel_l {
            self.c.fill_alpha(
                rect(sel_l, track.y, sel_r - sel_l, track.h),
                3.,
                pal.accent,
                0.16,
            );
        }

        // 计算源轴上已被挖除（未被任何 span 覆盖）的区间并画上斜纹色带。
        let mut covered: Vec<(f64, f64)> =
            s.doc.spans.iter().map(|sp| (sp.start, sp.end)).collect();
        covered.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for (st, en) in covered {
            if let Some(last) = merged.last_mut()
                && st <= last.1 + 1e-6
            {
                last.1 = last.1.max(en);
            } else {
                merged.push((st, en));
            }
        }
        let mut gaps: Vec<(f64, f64)> = Vec::new();
        let mut cursor = 0f64;
        for (st, en) in &merged {
            if *st > cursor + 1e-5 {
                gaps.push((cursor, *st));
            }
            cursor = cursor.max(*en);
        }
        if cursor < 1. - 1e-5 {
            gaps.push((cursor, 1.));
        }
        for (g0, g1) in gaps {
            let gx0 = x(g0 as f32).max(track.x);
            let gx1 = x(g1 as f32).min(track.x + track.w);
            if gx1 - gx0 > 0.5 {
                self.c
                    .fill_alpha(rect(gx0, track.y, gx1 - gx0, track.h), 0., pal.error, 0.14);
                let mut hx = gx0 + 4.;
                while hx < gx1 {
                    self.c
                        .fill_alpha(rect(hx, track.y, 2., track.h), 0., pal.error, 0.26);
                    hx += 10.;
                }
                if gx1 - gx0 > 48. {
                    self.c.text(
                        rect(gx0 + 4., track.y + 4., gx1 - gx0 - 8., 20.),
                        "已挖除",
                        Font::Detail,
                        pal.error,
                    );
                }
            }
        }

        // doc.spans 中 silence == true 的已压缩停顿用琥珀半透明色带高亮。
        for sp in &s.doc.spans {
            if !sp.silence {
                continue;
            }
            let sx0 = x(sp.start as f32).max(track.x);
            let sx1 = x(sp.end as f32).min(track.x + track.w);
            if sx1 - sx0 > 0.5 {
                self.c
                    .fill_alpha(rect(sx0, track.y, sx1 - sx0, track.h), 2., 0xe6a23c, 0.32);
                self.c
                    .fill_alpha(rect(sx0, track.y, sx1 - sx0, 4.), 1., 0xf2b84b, 0.95);
                if sx1 - sx0 > 36. {
                    self.c.text(
                        rect(sx0 + 3., track.y + 6., sx1 - sx0 - 6., 20.),
                        "停顿",
                        Font::Detail,
                        if pal.dark { 0xffd48a } else { 0x8a5200 },
                    );
                }
            }
        }

        // 应用前候选静音预览（不修改 doc，仅画浅琥珀色带）。
        if s.silence_preview {
            let threshold = self
                .form
                .texts
                .get(&FieldId::SilenceDb)
                .and_then(|t| t.parse::<f32>().ok())
                .unwrap_or(-45.);
            let min_ms = self
                .form
                .texts
                .get(&FieldId::SilenceMinMs)
                .and_then(|t| t.parse::<u32>().ok())
                .unwrap_or(800);
            let target_ms = self
                .form
                .texts
                .get(&FieldId::SilenceTargetMs)
                .and_then(|t| t.parse::<u32>().ok())
                .unwrap_or(250);
            if (-65. ..=-20.).contains(&threshold) && target_ms > 0 {
                let mut probe = s.doc.clone();
                probe.shorten_silence(peaks, s.source_secs(), threshold, min_ms, target_ms);
                for sp in probe.spans.iter().filter(|sp| sp.silence) {
                    let already = s.doc.spans.iter().any(|old| {
                        old.silence
                            && (old.start - sp.start).abs() < 1e-4
                            && (old.end - sp.end).abs() < 1e-4
                    });
                    if already {
                        continue;
                    }
                    let px0 = x(sp.start as f32).max(track.x);
                    let px1 = x(sp.end as f32).min(track.x + track.w);
                    if px1 - px0 > 0.5 {
                        self.c.fill_alpha(
                            rect(px0, track.y, px1 - px0, track.h),
                            2.,
                            0xf5c26b,
                            0.22,
                        );
                    }
                }
            }
        }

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
                pal.sub,
            );
            self.c.fill(
                rect(pos, track.y + 1., 1., track.h - 2.),
                0.,
                if pos < a || pos > b {
                    pal.edge
                } else {
                    crate::settings::theme::mix(pal.wave_bg, pal.accent, 0.25)
                },
            );
        }

        let count = (track.w / 3.).round().max(1.) as usize;
        let gain = (10f32.powf(s.doc.gain_db / 20.)).min(3.0);
        let unit = track.w / count as f32;
        for i in 0..count {
            let index =
                |i: usize| (s.fraction(i as f32 / count as f32) * peaks.len() as f32) as usize;
            let l = index(i).min(peaks.len() - 1);
            let r = index(i + 1).max(l + 1).min(peaks.len());
            let val = peaks[l..r].iter().copied().fold(0.0f32, f32::max);
            let pos = track.x + unit * (i as f32 + 0.5);
            let in_sel = !(pos < a || pos > b);
            let val = if in_sel { (val * gain).min(1.) } else { val };
            let h = (val.sqrt() * (track.h - 12.)).max(2.);
            let color = if !in_sel {
                pal.bar_muted
            } else if pos < x(s.cursor) {
                crate::settings::theme::mix(pal.accent, pal.ink, 0.35)
            } else {
                pal.accent
            };
            self.c
                .fill(rect(pos - 1., middle - h / 2., 2., h), 1., color);
        }

        // 标记旗标画在时间轴顶部，不拦截波形点击。
        let secs = s.source_secs();
        if secs > 0. {
            let mut marks = s.sorted_markers();
            marks.sort_by(|a, b| {
                a.position
                    .partial_cmp(&b.position)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            for (mi, m) in marks.iter().enumerate() {
                let frac = (m.position / secs) as f32;
                let mx = x(frac);
                if mx >= track.x && mx <= track.x + track.w {
                    let selected = s.selected_marker_id.as_deref() == Some(m.id.as_str());
                    let col = if selected { pal.green } else { pal.warn };
                    self.c
                        .fill_alpha(rect(mx, track.y, 1.5, track.h), 0., col, 0.65);
                    self.c.fill(rect(mx - 1., track.y, 14., 12.), 2., col);
                    if mi < 10 {
                        self.c.text(
                            rect(mx - 1., track.y, 14., 12.),
                            &format!("{}", mi + 1),
                            Font::Detail,
                            pal.accent_text,
                        );
                    }
                }
            }
        }

        for (side, pos) in [(Boundary::Start, a), (Boundary::End, b)] {
            if !(track.x..=track.x + track.w).contains(&pos) {
                continue;
            }
            let id = Handle(side);
            let active =
                self.hover == Some(id) || self.pressed == Some(id) || self.focus == Some(id);
            let color = if active { pal.ink } else { pal.accent };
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
                "拖动调整选区边界，方向键微调 10 毫秒，Shift 调整 1 秒",
            );
            self.c
                .fill(rect(pos - 1., track.y - 2., 2., track.h + 4.), 1., color);
            self.c.fill(grip, 4., color);
            self.c
                .fill(rect(grip.x + 5., middle - 6., 2., 12.), 1., pal.accent_text);
        }
        self.item(
            Wave,
            track,
            "点击定位光标，Shift+拖动选取片段，滚轮以鼠标位置为中心缩放（Shift+滚轮平移）",
        );
        let playhead = x(s.cursor);
        if (track.x..=track.x + track.w).contains(&playhead) {
            self.c
                .fill(rect(playhead - 1., track.y, 2., track.h + 5.), 0., pal.ink);
        }
        let label_x = if s.span() < 1. {
            let bar = self.layout.overview();
            self.item(Pan, bar, "拖动查看其他位置，也可按住 Shift 滚动");
            self.c
                .fill(rect(bar.x, bar.y + 9., bar.w, 4.), 2., pal.bar_muted);
            self.c.fill(
                rect(
                    bar.x + bar.w * s.range.start,
                    bar.y + 9.,
                    bar.w * (s.range.end - s.range.start),
                    4.,
                ),
                2.,
                pal.accent,
            );
            self.c.fill(
                rect(
                    bar.x + bar.w * s.viewport.start,
                    bar.y + 7.,
                    bar.w * s.span(),
                    8.,
                ),
                4.,
                pal.sub,
            );
            self.c.fill(
                rect(bar.x + bar.w * s.cursor, bar.y + 5., 1.5, 12.),
                0.,
                pal.ink,
            );
            track.x + track.w - 96.
        } else {
            (playhead - 52.).clamp(track.x - 18., track.x + track.w - 86.)
        };
        self.c.text(
            rect(label_x, track.y + track.h + 6., 104., 23.),
            &precise(s.time(s.cursor)),
            Font::Mono,
            pal.ink,
        );
    }
}
