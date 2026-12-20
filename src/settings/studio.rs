use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Boundary {
    Start,
    End,
}

#[derive(Debug)]
pub(super) struct Studio {
    pub id: String,
    pub duration: Duration,
    pub range: Range<f32>,
    pub cursor: f32,
    pub format: AudioFormat,
    pub wave: Option<Result<Vec<f32>, String>>,
    pub editing: Option<usize>,
    pub scroll: f32,
}

impl Studio {
    pub fn new(row: &HistoryRow, scroll: f32) -> Self {
        Self {
            id: row.id.clone(),
            duration: row
                .duration
                .as_ref()
                .and_then(|d| d.as_ref().ok())
                .copied()
                .unwrap_or_default(),
            range: 0.0..1.0,
            cursor: 0.,
            format: row.format,
            wave: None,
            editing: None,
            scroll,
        }
    }

    pub fn time(&self, fraction: f32) -> Duration {
        self.duration.mul_f64(fraction as f64)
    }

    pub fn ready(&self) -> bool {
        !self.duration.is_zero() && matches!(self.wave, Some(Ok(_)))
    }

    fn min_span(&self) -> f32 {
        (0.05 / self.duration.as_secs_f32()).min(1.)
    }

    pub fn set_boundary(&mut self, which: Boundary, value: f32) {
        let span = self.min_span();
        match which {
            Boundary::Start => self.range.start = value.clamp(0., (self.range.end - span).max(0.)),
            Boundary::End => self.range.end = value.clamp((self.range.start + span).min(1.), 1.),
        }
        self.cursor = self.range.start;
    }

    fn set_time(&mut self, index: usize, text: &str) -> Result<()> {
        let time = parse_time(text)?;
        anyhow::ensure!(
            time <= self.duration + Duration::from_micros(500),
            "时间超出录音长度。"
        );
        let fraction = (time.as_secs_f64() / self.duration.as_secs_f64()).min(1.) as f32;
        let minimum = self.min_span();
        let valid = if index == START {
            self.range.end - fraction
        } else {
            fraction - self.range.start
        };
        anyhow::ensure!(
            valid > 0. && valid + f32::EPSILON >= minimum,
            "终点应比起点至少晚 0.05 秒。"
        );
        self.set_boundary(
            if index == START {
                Boundary::Start
            } else {
                Boundary::End
            },
            fraction,
        );
        Ok(())
    }

    pub fn selection(&self) -> Selection {
        Selection {
            id: self.id.clone(),
            format: self.format,
            range: self.range.clone(),
        }
    }
}

pub(super) fn precise(time: Duration) -> String {
    let ms = (time.as_micros() + 500) / 1_000;
    format!("{:02}:{:02}.{:03}", ms / 60_000, ms / 1000 % 60, ms % 1000)
}

fn parse_time(text: &str) -> Result<Duration> {
    const HINT: &str = "请输入秒数，或输入 分:秒.毫秒。";
    let text = text.trim();
    let (min, sec) = text.split_once(':').unwrap_or(("0", text));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    anyhow::ensure!(digits(min) && min.len() <= 5, HINT);
    let (sec, frac) = match sec.split_once('.') {
        Some((sec, frac)) => {
            anyhow::ensure!(digits(frac) && frac.len() <= 3, HINT);
            (sec, frac.parse::<u64>()? * 10u64.pow(3 - frac.len() as u32))
        }
        None => (sec, 0),
    };
    anyhow::ensure!(digits(sec) && sec.len() <= 7, HINT);
    let seconds = sec.parse::<u64>()?;
    anyhow::ensure!(!text.contains(':') || seconds < 60, HINT);
    Ok(Duration::from_millis(
        (min.parse::<u64>()? * 60 + seconds) * 1_000 + frac,
    ))
}

impl Form {
    pub fn selected(&self) -> Option<&HistoryRow> {
        let id = &self.studio.as_ref()?.id;
        self.history.iter().find(|row| row.id == *id)
    }
}

impl SettingsWindow {
    pub fn set_waveform(&self, id: &str, result: Result<(Duration, Vec<f32>)>) {
        let mut f = self.ui.form.borrow_mut();
        let Some(s) = f.studio.as_mut().filter(|s| s.id == id) else {
            return;
        };
        match result {
            Ok((duration, peaks)) => {
                s.duration = duration;
                s.wave = Some(Ok(peaks));
                if let Some(row) = f.history.iter_mut().find(|r| r.id == id) {
                    row.duration = Some(Ok(duration));
                }
            }
            Err(e) => s.wave = Some(Err(format!("{e:#}"))),
        }
        drop(f);
        self.ui.update();
    }

    pub fn pending_wave(&self) -> Option<String> {
        let f = self.ui.form.borrow();
        f.studio
            .as_ref()
            .filter(|s| s.wave.is_none())
            .map(|s| s.id.clone())
    }

    pub fn editing_clip(&self, id: &str) -> bool {
        self.viewing_history()
            && self
                .ui
                .form
                .borrow()
                .studio
                .as_ref()
                .is_some_and(|s| s.id == id)
    }
}

impl Ui {
    pub fn open_studio(&self, id: String) {
        if self.form.borrow().meter.state != Activity::Idle {
            self.notice("请先结束当前录音或处理。", true);
            return;
        }
        let mut f = self.form.borrow_mut();
        let Some(row) = f.history.iter().find(|row| row.id == id) else {
            return;
        };
        f.studio = Some(Studio::new(row, f.scroll));
        f.scroll = 0.;
        f.preview = None;
        f.seeking = None;
        drop(f);
        (self.callback)(Action::Stop);
        (self.callback)(Action::Waveform(Some(id)));
        self.clear_input(|_| true);
        self.update();
    }

    pub fn close_studio(&self) {
        let mut f = self.form.borrow_mut();
        let Some(studio) = f.studio.take() else {
            return;
        };
        f.scroll = studio.scroll;
        f.preview = None;
        f.seeking = None;
        drop(f);
        (self.callback)(Action::Stop);
        (self.callback)(Action::Waveform(None));
        self.clear_input(|_| true);
        self.update();
        self.request_visible();
    }

    pub fn edit_value(&self, index: usize) {
        let mut f = self.form.borrow_mut();
        let Some(row) = f.selected() else { return };
        let title = row.title.clone();
        let Some(s) = f.studio.as_mut() else { return };
        let value = match index {
            TITLE => title,
            START if s.ready() => precise(s.time(s.range.start)),
            END if s.ready() => precise(s.time(s.range.end)),
            _ => return,
        };
        s.editing = Some(index);
        drop(f);
        (self.callback)(Action::Stop);
        native::set_text(self.editors[index], &value);
        self.focus_editor(index);
        unsafe {
            SendMessageW(
                self.editors[index],
                windows_sys::Win32::UI::Controls::EM_SETSEL,
                0,
                -1,
            )
        };
    }

    pub fn cancel_rename(&self) {
        if let Some(s) = &mut self.form.borrow_mut().studio {
            s.editing = None;
        }
        unsafe { SetFocus(self.hwnd) };
        self.clear_input(|c| matches!(c, Control::Edit(TITLE..=END) | Control::ApplyValue));
        self.update();
    }

    pub fn apply_value(&self) {
        let current = self.form.borrow().studio.as_ref().and_then(|s| s.editing);
        let Some(index) = current else { return };
        let text = native::text(self.editors[index]);
        let mut f = self.form.borrow_mut();
        let Some(studio) = f.studio.as_mut() else {
            return;
        };
        if index == TITLE {
            (self.callback)(Action::Rename(studio.id.clone(), text));
            return;
        }
        let result = studio.set_time(index, &text);
        drop(f);
        match result {
            Ok(()) => {
                self.notice("", false);
                self.cancel_rename();
            }
            Err(e) => {
                self.notice(&e.to_string(), true);
                self.focus_editor(index);
            }
        }
    }

    pub fn studio_play(&self) {
        let f = self.form.borrow();
        let Some(s) = &f.studio else { return };
        if !s.ready() {
            return;
        }
        (self.callback)(Action::PlayRange(s.id.clone(), s.range.clone()));
        if f.preview.is_none() && s.cursor > s.range.start && s.cursor < s.range.end {
            (self.callback)(Action::Seek(s.id.clone(), s.cursor));
        }
    }

    pub fn drag_wave(&self, target: Control, x: f32, commit: bool) {
        let track = self.layout().wave();
        let mut f = self.form.borrow_mut();
        let active = f.preview.is_some();
        let Some(s) = f.studio.as_mut().filter(|s| s.ready()) else {
            return;
        };
        let value = ((x - track.x) / track.w).clamp(0., 1.);
        if let Control::Handle(boundary) = target {
            s.set_boundary(boundary, value);
        } else {
            s.cursor = value.clamp(s.range.start, s.range.end);
            if commit && active {
                (self.callback)(Action::Seek(s.id.clone(), s.cursor));
            }
        }
        drop(f);
        if matches!(target, Control::Handle(_)) {
            self.invalidate();
        } else {
            self.invalidate_progress();
        }
    }

    pub fn studio_key(&self, key: u16) -> bool {
        let mut f = self.form.borrow_mut();
        let stopped = f.preview.is_none();
        let Some(s) = &mut f.studio else { return false };
        if s.editing.is_some() {
            drop(f);
            match key {
                VK_ESCAPE => self.cancel_rename(),
                VK_RETURN => self.apply_value(),
                VK_TAB => return false,
                _ => {}
            }
            return true;
        }
        match key {
            VK_ESCAPE if stopped => {
                drop(f);
                self.close_studio();
            }
            VK_F2 => {
                drop(f);
                self.edit_value(TITLE);
            }
            VK_SPACE => {
                drop(f);
                self.studio_play();
            }
            VK_I | VK_O | VK_LEFT | VK_RIGHT if s.ready() => {
                let step = if unsafe { GetKeyState(VK_SHIFT as i32) } < 0 {
                    1.
                } else {
                    0.01
                };
                let delta = if key == VK_LEFT { -step } else { step } / s.duration.as_secs_f32();
                if matches!(key, VK_I | VK_O) {
                    s.set_boundary(
                        if key == VK_I {
                            Boundary::Start
                        } else {
                            Boundary::End
                        },
                        s.cursor,
                    );
                    (self.callback)(Action::Stop);
                } else if let Some(Control::Handle(boundary)) = self.focus.get() {
                    let start = match boundary {
                        Boundary::Start => s.range.start,
                        Boundary::End => s.range.end,
                    };
                    s.set_boundary(boundary, start + delta);
                    (self.callback)(Action::Stop);
                } else {
                    let step = if key == VK_LEFT { -1. } else { 1. };
                    s.cursor = (s.cursor + step / s.duration.as_secs_f32())
                        .clamp(s.range.start, s.range.end);
                    (self.callback)(Action::Seek(s.id.clone(), s.cursor));
                }
                drop(f);
                self.invalidate();
            }
            _ => return false,
        }
        true
    }

    pub fn export_dialog(&self, id: &str) -> Result<()> {
        let (source, selection) = {
            let f = self.form.borrow();
            let Some(s) = f.studio.as_ref().filter(|s| s.id == id && s.ready()) else {
                return Ok(());
            };
            let Some(row) = f.selected() else {
                return Ok(());
            };
            let name = row.title.trim_end_matches([' ', '.']);
            let stem = if name.is_empty() { &row.id } else { name };
            let stem = stem.replace(['<', '>', ':', '"', '/', '\\', '|', '?', '*'], "_");
            let name = format!("{stem}.{}", s.format.extension());
            (PathBuf::from(name), s.selection())
        };
        if let Some(destination) = native::save_as(self.hwnd, &source, true)? {
            (self.callback)(Action::Export(selection, destination));
        }
        Ok(())
    }
}
