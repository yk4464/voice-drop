use super::*;

impl View<'_> {
    pub(super) fn record(&mut self) {
        self.recorder();
        let f = self.form;
        let s = &f.settings;
        let hero = self.layout.hero();
        let compact = self.layout.compact();
        let y = hero.y + hero.h + if compact { 12. } else { 16. };
        let h = if compact { 62. } else { 74. };
        let w = self.layout.page.w;
        let right = LEFT + w - 21.;
        let center = |i: usize| y + (i as f32 + 0.5) * h;
        self.c.panel(rect(LEFT, y, w, h * 4.), 15., BG, EDGE);
        for i in 1..4 {
            self.line(y + i as f32 * h);
        }

        let mic = center(0);
        let small = w < 500.;
        let picker_x = LEFT + if small { 107. } else { 133. };
        self.label(mic, "\u{e720}", "麦克风");
        let label = f.device_label();
        let end = right - 103.;
        self.picker(
            Device,
            rect(picker_x, mic - 20., end - picker_x, 40.),
            &label,
            &label,
        );
        self.tool(
            Refresh,
            rect(end + 4., mic - 17., 32., 34.),
            "\u{e72c}",
            "刷新输入设备",
        );
        self.button(
            Test,
            rect(right - 62., mic - 18., 62., 36.),
            if f.meter.state == Activity::Testing {
                "停止"
            } else {
                "测试"
            },
            "测试当前麦克风 10 秒，不保存音频",
            false,
        );

        let bind_y = center(1);
        let hint = if f.binding {
            "可用组合键或鼠标侧键，Esc 取消"
        } else if s.hotkey.affects_typing() {
            "可能影响输入，建议限制生效范围"
        } else {
            ""
        };
        self.label(
            bind_y - if hint.is_empty() { 0. } else { 11. },
            "\u{e765}",
            "录音快捷键",
        );
        let name = if f.binding {
            "请按键…".to_owned()
        } else {
            s.hotkey.display_name()
        };
        let cap_width = (name
            .chars()
            .map(|c| if c.is_ascii() { 8. } else { 15. })
            .sum::<f32>()
            + 58.)
            .clamp(106., 205.);
        let cap = rect(right - cap_width, bind_y - 20., cap_width, 38.);
        self.c.text(
            rect(LEFT + 50., bind_y + 1., cap.x - LEFT - 58., 24.),
            hint,
            Font::Detail,
            if f.binding { ACCENT } else { WARN },
        );
        self.item(
            Bind,
            cap,
            format!("{name} · 点击后按下新的快捷键，Esc 取消"),
        );
        self.c
            .fill(rect(cap.x, cap.y + 3., cap.w, cap.h), 10., 0x161619);
        self.c.panel(
            cap,
            9.,
            if self.hover == Some(Bind) {
                0x45454a
            } else {
                0x37373b
            },
            if f.binding { ACCENT } else { self.border(Bind) },
        );
        self.c.text(
            rect(cap.x + 8., cap.y, cap.w - 43., cap.h),
            &name,
            Font::Primary,
            INK,
        );
        self.c.text(
            rect(cap.x + cap.w - 36., cap.y, 24., cap.h),
            "\u{e70f}",
            Font::Tool,
            SUB,
        );

        self.label(center(2), "wave", "录音方式");
        self.segment(
            center(2),
            Mode(s.mode),
            &[
                (Mode(TalkMode::Hold), "按住说话", "松开快捷键结束，Esc 取消"),
                (
                    Mode(TalkMode::Toggle),
                    "单击切换",
                    "再按一次快捷键结束，Esc 取消",
                ),
            ],
        );
        let format = center(3);
        self.label(
            format - if small { 0. } else { 11. },
            "\u{e8d6}",
            "音频格式",
        );
        if !small {
            self.c.text(
                rect(
                    LEFT + 50.,
                    format + 2.,
                    w - self.layout.segment_width() - 77.,
                    21.,
                ),
                s.format.description(),
                Font::Detail,
                SUB,
            );
        }
        self.formats(format, s.format, false);
    }

    pub(super) fn formats(&mut self, center: f32, selected: AudioFormat, exporting: bool) {
        let control = if exporting { ExportFormat } else { Format };
        self.segment(
            center,
            control(selected),
            &AudioFormat::ALL.map(|f| (control(f), f.name(), f.description())),
        );
    }

    pub(super) fn recorder(&mut self) {
        let r = self.layout.hero();
        let m = &self.form.meter;
        let mid = r.y + r.h / 2.;
        let right = r.x + r.w - 22.;
        let compact = self.layout.compact();
        let active = m.state.capturing();
        let testing = m.state == Activity::Testing;
        let on = active || testing;
        let busy = matches!(m.state, Activity::Processing | Activity::Exporting);
        let small = r.w < 500.;
        self.c.fill(r, 16., 0x55403e);
        self.c.backdrop(r.inset(1.));
        let x = r.x + 23.;
        let label = match m.state {
            Activity::Opening => "正在打开麦克风",
            Activity::Recording if m.local => "录音中 · 仅保存",
            Activity::Recording => "快捷键录音中",
            Activity::Paused => "录音已暂停",
            Activity::Testing => "麦克风测试",
            Activity::Processing => "正在处理录音",
            Activity::Exporting => "正在导出",
            Activity::Idle if m.tested => "测试完成",
            Activity::Idle => "仅保存到录音库",
        };
        let top = mid - if compact { 24. } else { 27. };
        self.c.fill(
            rect(x, top - 3.5, 7., 7.),
            3.5,
            if m.state == Activity::Paused {
                WARN
            } else if testing || m.tested {
                GREEN
            } else if active {
                0xff654f
            } else {
                0xba9087
            },
        );
        self.c.text(
            rect(x + 14., top - 12., 111., 24.),
            label,
            Font::Detail,
            if active { ACCENT } else { 0xdbc5bf },
        );
        let elapsed = if m.tested { 0 } else { m.elapsed.as_millis() };
        let time = format!("{:02}:{:02}", elapsed / 60_000, elapsed / 1_000 % 60);
        self.c.text(
            rect(x - 1., mid - 15., 142., 55.),
            &time,
            Font::Counter,
            INK,
        );
        let offset = 91. + 21. * (time.len() - 5) as f32;
        self.c.text(
            rect(x + offset, mid - 5., 34., 44.),
            &format!(".{}", elapsed / 100 % 10),
            Font::Decimal,
            0xc79e96,
        );

        let button_width = if small { 112. } else { 126. };
        let btn = rect(
            right - button_width,
            mid - if active { 37. } else { 22. },
            button_width,
            44.,
        );
        let tx = x + if small { 137. } else { 150. } + if time.len() > 5 { 16. } else { 0. };
        let pausable = matches!(m.state, Activity::Recording | Activity::Paused);
        let width = btn.x - tx - if small { 12. } else { 24. } - if pausable { 52. } else { 0. };
        if width > 44. {
            let count = (width / 4.5).floor().min(128.) as usize;
            let cy = mid - if on || m.tested { 4. } else { 0. };
            for i in 0..count {
                let x = tx + (i as f32 + 0.5) * width / count as f32;
                let val = if on || m.tested {
                    m.trace
                        .len()
                        .checked_sub(count - i)
                        .map_or(0., |i| m.trace[i])
                } else {
                    0.
                };
                let strength = ((20. * val.max(0.00001).log10() + 54.) / 54.).clamp(0., 1.);
                let h = 3. + strength * if compact { 46. } else { 64. };
                let color = if val >= 0.99 {
                    WARN
                } else if strength > 0. {
                    if testing || m.tested { GREEN } else { ACCENT }
                } else {
                    0x705956
                };
                self.c.fill(rect(x - 1.3, cy - h / 2., 2.6, h), 1.3, color);
                if !on && !m.tested {
                    let tick = if i % 5 == 0 { 8. } else { 3. };
                    for y in [cy - 26., cy + 26. - tick] {
                        self.c.fill(rect(x - 0.5, y, 1., tick), 0., 0x483838);
                    }
                }
            }
            if on || m.tested {
                self.c.text(
                    rect(tx, mid + if compact { 20. } else { 28. }, width, 22.),
                    &m.reading(),
                    Font::Mono,
                    if m.peak >= 0.99 { WARN } else { SUB },
                );
            }
        }
        if pausable {
            let paused = m.state == Activity::Paused;
            let pause = rect(btn.x - 52., btn.y, 44., 44.);
            self.item(
                PauseRecording,
                pause,
                if paused {
                    "继续录音"
                } else {
                    "暂停录音，暂停时不采集声音"
                },
            );
            self.c.panel(
                pause,
                11.,
                if self.hover == Some(PauseRecording) {
                    HOVER
                } else {
                    BG
                },
                self.border(PauseRecording),
            );
            self.c.text(
                pause,
                if paused { "\u{e768}" } else { "\u{e769}" },
                Font::Icon,
                if paused { ACCENT } else { INK },
            );
        }
        let id = if testing { StopTest } else { StartRecording };
        let action = if testing {
            "停止测试"
        } else if active {
            "完成录音"
        } else if busy {
            "处理中…"
        } else {
            "开始录音"
        };
        if !busy {
            self.item(
                id,
                btn,
                if active {
                    "结束本次录音"
                } else if testing {
                    "停止麦克风测试"
                } else {
                    "用所选麦克风和格式录音，保存到当前录音文件夹，不复制、不发送"
                },
            );
        }
        let color = if busy {
            HOVER
        } else if self.pressed == Some(id) {
            0xe36f58
        } else if self.hover == Some(id) {
            0xff9a82
        } else if testing {
            GREEN
        } else {
            ACCENT
        };
        if self.focus == Some(id) {
            self.c.fill(btn.inset(-2.), 13., INK);
        }
        self.c.fill(btn, 11., color);
        let fg = if busy { SUB } else { 0x281410 };
        self.c.fill(
            rect(btn.x + (btn.w - 79.) / 2., btn.y + 16., 12., 12.),
            if on { 2.5 } else { 6. },
            fg,
        );
        self.c.text(
            rect(btn.x + 20., btn.y, btn.w - 20., btn.h),
            action,
            Font::Primary,
            fg,
        );
        if active {
            let cancel = rect(btn.x, btn.y + 49., btn.w, 28.);
            self.item(CancelRecording, cancel, "放弃这次录音，Esc");
            self.c.text(
                cancel,
                "取消录音",
                Font::Button,
                if self.hover == Some(CancelRecording) || self.focus == Some(CancelRecording) {
                    ACCENT
                } else {
                    SUB
                },
            );
        }
    }
}
