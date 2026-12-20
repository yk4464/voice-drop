use super::*;
use std::collections::VecDeque;
use std::ops::Range;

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
    pub boost: bool,
    pub wave: Option<Result<Vec<f32>, String>>,
    pub editing: Option<usize>,
    pub scroll: f32,
    pub viewport: Range<f32>,
    pub undo: VecDeque<Range<f32>>,
    pub redo: Vec<Range<f32>>,
    drag_from: Option<Range<f32>>,
    selection_anchor: Option<f32>,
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
            boost: false,
            wave: None,
            editing: None,
            scroll,
            viewport: 0.0..1.0,
            undo: VecDeque::new(),
            redo: Vec::new(),
            drag_from: None,
            selection_anchor: None,
        }
    }

    pub fn time(&self, fraction: f32) -> Duration {
        self.duration.mul_f64(fraction as f64)
    }

    pub fn ready(&self) -> bool {
        !self.duration.is_zero() && matches!(&self.wave, Some(Ok(peaks)) if !peaks.is_empty())
    }

    pub fn span(&self) -> f32 {
        self.viewport.end - self.viewport.start
    }

    pub fn position(&self, fraction: f32) -> f32 {
        (fraction - self.viewport.start) / self.span()
    }

    pub fn fraction(&self, position: f32) -> f32 {
        self.viewport.start + self.span() * position
    }

    fn pan(&mut self, center: f32) {
        let span = self.span();
        let new_start = (center - span / 2.).clamp(0., 1. - span);
        self.viewport = new_start..new_start + span;
    }

    fn zoom(&mut self, scale: f32, anchor: f32) {
        let anchor = anchor.clamp(0., 1.);
        let time = self.fraction(anchor);
        let span = (self.span() / scale).clamp(1. / 16., 1.);
        let start = (time - span * anchor).clamp(0., 1. - span);
        self.viewport = start..start + span;
    }

    fn changed(&mut self, previous: Range<f32>) {
        if self.range == previous {
            return;
        }
        if self.undo.len() == 32 {
            self.undo.pop_front();
        }
        self.undo.push_back(previous);
        self.redo.clear();
    }

    pub fn end_drag(&mut self) {
        self.selection_anchor = None;
        if let Some(before) = self.drag_from.take() {
            self.changed(before);
        }
    }

    fn recall(&mut self, undo: bool) -> bool {
        let next = if undo {
            self.undo.pop_back()
        } else {
            self.redo.pop()
        };
        let Some(range) = next else { return false };
        if undo {
            self.redo.push(self.range.clone());
        } else {
            self.undo.push_back(self.range.clone());
        }
        self.range = range;
        self.cursor = self.range.start;
        self.viewport = 0.0..1.0;
        true
    }

    fn trim_silence(&mut self) -> bool {
        let Some(Ok(peaks)) = &self.wave else {
            return false;
        };
        let total = peaks.len() as f32;
        let first = (self.range.start * total).floor() as usize;
        let last = (self.range.end * total).ceil() as usize;
        let levels = &peaks[first..last.min(peaks.len())];
        if levels.len() < 3 {
            return false;
        }
        // 低于约 −50 dBFS 的片段才视作静音。保留两侧各 150 毫秒和边界所在整格，
        // 避免裁掉轻声开头、尾韵和短停顿。这里只改变选区，不会重写文件。
        let audible = |level: &f32| *level >= 0.003;
        let Some(from) = levels.iter().position(audible) else {
            return false;
        };
        let to = levels.iter().rposition(audible).unwrap() + 1;
        let pad = 0.15 / self.duration.as_secs_f32();
        let start = ((first + from) as f32 / total - pad).max(self.range.start);
        let end = ((first + to) as f32 / total + pad).min(self.range.end);
        let old = self.range.clone();
        if end - start < self.min_span()
            || start - old.start + old.end - end < 0.05 / self.duration.as_secs_f32()
        {
            return false;
        }
        self.range = start..end;
        self.cursor = start;
        self.changed(old);
        self.viewport = 0.0..1.0;
        true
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
        let old = self.range.clone();
        self.set_boundary(
            if index == START {
                Boundary::Start
            } else {
                Boundary::End
            },
            fraction,
        );
        self.changed(old);
        if !(0.0..=1.0).contains(&self.position(fraction)) {
            self.pan(fraction);
        }
        Ok(())
    }

    pub fn audio(&self) -> Excerpt {
        if self.boost
            && let Some(Ok(peaks)) = &self.wave
        {
            return Excerpt::boosted(self.range.clone(), peaks);
        }
        self.range.clone().into()
    }

    pub fn selection(&self) -> Selection {
        Selection {
            id: self.id.clone(),
            format: self.format,
            audio: self.audio(),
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
    pub fn studio_command(&self, control: Control) {
        use Control::*;
        let mut f = self.form.borrow_mut();
        let Some(s) = f
            .studio
            .as_mut()
            .filter(|s| s.ready() && s.editing.is_none())
        else {
            return;
        };
        match control {
            ZoomIn | ZoomOut => {
                let center = s.position(s.cursor);
                s.zoom(
                    if control == ZoomIn { 2. } else { 0.5 },
                    if (0.0..=1.0).contains(&center) {
                        center
                    } else {
                        0.5
                    },
                );
            }
            FitWave => s.viewport = 0.0..1.0,
            Boost => {
                s.boost = !s.boost;
                if s.boost && s.audio().gain() == 1. {
                    s.boost = false;
                    drop(f);
                    self.notice("选区为静音或峰值已足够高，音量保持不变。", false);
                    return;
                }
                (self.callback)(Action::Stop);
            }
            Undo | Redo => {
                if s.recall(control == Undo) {
                    (self.callback)(Action::Stop);
                }
            }
            TrimSilence => {
                if s.trim_silence() {
                    (self.callback)(Action::Stop);
                } else {
                    drop(f);
                    self.notice("未找到可去除的首尾静音，选区保持不变。", false);
                    return;
                }
            }
            ResetRange => {
                (self.callback)(Action::Stop);
                let old = std::mem::replace(&mut s.range, 0.0..1.);
                s.changed(old);
                s.cursor = 0.;
                s.viewport = 0.0..1.;
            }
            _ => return,
        }
        drop(f);
        self.invalidate();
    }

    pub fn begin_handle(&self, boundary: Boundary, x: f32) {
        let track = self.layout().wave();
        let mut f = self.form.borrow_mut();
        if let Some(s) = f.studio.as_mut() {
            let edge = if boundary == Boundary::Start {
                s.range.start
            } else {
                s.range.end
            };
            s.drag_from = Some(s.range.clone());
            self.drag.set(x - (track.x + track.w * s.position(edge)));
        }
    }

    pub fn begin_selection(&self, x: f32) {
        let track = self.layout().wave();
        if let Some(s) = self.form.borrow_mut().studio.as_mut() {
            s.drag_from = Some(s.range.clone());
            s.selection_anchor = Some(s.fraction(((x - track.x) / track.w).clamp(0., 1.)));
        }
    }

    pub fn wheel_wave(&self, x: f32, y: f32, delta: f32, zoom: bool, pan: bool) -> bool {
        let r = self.layout().wave();
        if !r.contains(x, y) || (!zoom && !pan) {
            return false;
        }
        let mut f = self.form.borrow_mut();
        let Some(s) = f
            .studio
            .as_mut()
            .filter(|s| s.ready() && s.editing.is_none())
        else {
            return false;
        };
        if zoom {
            s.zoom(2_f32.powf(delta), (x - r.x) / r.w);
        } else {
            s.pan(s.fraction(0.5 - 0.2 * delta));
        }
        drop(f);
        self.invalidate();
        true
    }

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
        if f.meter.state != Activity::Idle {
            drop(f);
            self.notice("请先结束当前录音或处理。", true);
            return;
        }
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
        (self.callback)(Action::PlayRange(s.id.clone(), s.audio()));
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
        let offset = if matches!(target, Control::Handle(_)) && s.drag_from.is_some() {
            self.drag.get()
        } else {
            0.
        };
        let value = s.fraction(((x - offset - track.x) / track.w).clamp(0., 1.));
        let mut selecting = false;
        if let Control::Handle(boundary) = target {
            let previous = s.range.clone();
            s.set_boundary(boundary, value);
            if commit {
                let old = s.drag_from.take().unwrap_or(previous);
                s.changed(old);
            }
        } else if target == Control::Pan {
            s.pan((x - track.x) / (track.w - 110.));
        } else if let Some(anchor) = s.selection_anchor {
            selecting = true;
            let span = s.min_span();
            let start = value.min(anchor).min(1. - span);
            s.range = start..value.max(anchor).max(start + span).min(1.);
            s.cursor = s.range.start;
            if commit {
                s.end_drag();
            }
        } else {
            s.cursor = value.clamp(s.range.start, s.range.end);
            if commit && active {
                (self.callback)(Action::Seek(s.id.clone(), s.cursor));
            }
        }
        drop(f);
        if selecting || matches!(target, Control::Handle(_) | Control::Pan) {
            self.invalidate();
        } else {
            self.invalidate_progress();
        }
    }

    pub fn studio_key(&self, key: u16) -> bool {
        let mut f = self.form.borrow_mut();
        if f.meter.state.capturing() && key == VK_ESCAPE {
            return false;
        }
        let stopped = f.preview.is_none();
        let Some(s) = &mut f.studio else { return false };
        if s.editing.is_some() {
            drop(f);
            match key {
                VK_ESCAPE => self.cancel_rename(),
                VK_RETURN | VK_SPACE if self.focus.get() == Some(Control::CancelValue) => {
                    self.cancel_rename()
                }
                VK_SPACE if self.focus.get() == Some(Control::ApplyValue) => self.apply_value(),
                VK_RETURN => self.apply_value(),
                VK_TAB => return false,
                _ => {}
            }
            return true;
        }
        if unsafe { GetKeyState(VK_CONTROL as i32) } < 0 {
            let control = match key {
                VK_C | VK_S if s.ready() => {
                    drop(f);
                    self.click(if key == VK_C {
                        Control::CopySelection
                    } else {
                        Control::Export
                    });
                    return true;
                }
                VK_Z if unsafe { GetKeyState(VK_SHIFT as i32) } < 0 => Control::Redo,
                VK_Z => Control::Undo,
                VK_Y => Control::Redo,
                VK_ADD | VK_OEM_PLUS => Control::ZoomIn,
                VK_SUBTRACT | VK_OEM_MINUS => Control::ZoomOut,
                VK_0 => Control::FitWave,
                _ => return false,
            };
            drop(f);
            self.studio_command(control);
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
                let old = s.range.clone();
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
                s.changed(old);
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
