use super::*;
use crate::audio::render::EditDoc;
use crate::config::{ExportPreset, Marker};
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
    /// 源音频比例选区（0..1 相对原始录音），用于试听范围、挖除目标与导出范围。
    pub range: Range<f32>,
    /// 播放头/光标在源音频上的比例位置。
    pub cursor: f32,
    pub format: AudioFormat,
    pub boost: bool,
    pub wave: Option<Result<Vec<f32>, String>>,
    pub editing: Option<usize>,
    pub scroll: f32,
    pub viewport: Range<f32>,
    pub undo: VecDeque<Range<f32>>,
    pub redo: Vec<Range<f32>>,
    pub doc: EditDoc,
    pub initial_doc: EditDoc,
    pub undo_docs: Vec<EditDoc>,
    pub redo_docs: Vec<EditDoc>,
    pub ab_original: bool,
    pub loop_range: bool,
    pub preview_speed: f32,
    pub auto_follow: bool,
    pub preset_id: Option<String>,
    pub selected_marker_id: Option<String>,
    pub marker_page: usize,
    pub silence_preview: bool,
    /// 当前试听片段覆盖的区间：B 为渲染后输出比例，A 为原始源比例。
    pub play_range: Range<f32>,
    pub play_original: bool,
    drag_from: Option<Range<f32>>,
    selection_anchor: Option<f32>,
    undo_order: Vec<bool>,
    redo_order: Vec<bool>,
    doc_sel_undo: Vec<Range<f32>>,
    doc_sel_redo: Vec<Range<f32>>,
}

impl Studio {
    pub fn new(row: &HistoryRow, scroll: f32) -> Self {
        let mut doc = row.edit_doc.clone().unwrap_or_else(EditDoc::full);
        if doc.markers.is_empty() && !row.markers.is_empty() {
            doc.markers = row.markers.clone();
        }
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
            initial_doc: doc.clone(),
            doc,
            undo_docs: Vec::new(),
            redo_docs: Vec::new(),
            ab_original: false,
            loop_range: false,
            preview_speed: 1.0,
            auto_follow: true,
            preset_id: None,
            selected_marker_id: None,
            marker_page: 0,
            silence_preview: false,
            play_range: 0.0..1.0,
            play_original: false,
            drag_from: None,
            selection_anchor: None,
            undo_order: Vec::new(),
            redo_order: Vec::new(),
            doc_sel_undo: Vec::new(),
            doc_sel_redo: Vec::new(),
        }
    }

    pub fn source_secs(&self) -> f64 {
        self.duration.as_secs_f64()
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

    pub fn pan(&mut self, center: f32) {
        let span = self.span();
        let new_start = (center - span / 2.).clamp(0., 1. - span);
        self.viewport = new_start..new_start + span;
    }

    pub(super) fn zoom(&mut self, scale: f32, anchor: f32) {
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
        self.undo_order.push(false);
        self.redo_order.clear();
    }

    pub fn end_drag(&mut self) {
        self.selection_anchor = None;
        if let Some(before) = self.drag_from.take() {
            self.changed(before);
        }
    }

    /// 提交一次非破坏性文档变更：先把旧文档（含标记）压入快照栈，成功后清空 redo。
    pub fn commit_doc(&mut self, next: EditDoc) -> bool {
        if next == self.doc {
            return false;
        }
        if self.undo_docs.len() >= 100 {
            self.undo_docs.remove(0);
            self.doc_sel_undo.remove(0);
            if let Some(pos) = self.undo_order.iter().position(|&is_doc| is_doc) {
                self.undo_order.remove(pos);
            }
        }
        self.undo_docs.push(self.doc.clone());
        self.doc_sel_undo.push(self.range.clone());
        self.redo_docs.clear();
        self.doc_sel_redo.clear();
        self.undo_order.push(true);
        self.redo_order.clear();
        self.doc = next;
        true
    }

    fn recall(&mut self, undo: bool) -> bool {
        let from_undo = undo;
        let order = if from_undo {
            self.undo_order.pop()
        } else {
            self.redo_order.pop()
        };
        match order {
            Some(true) => {
                let next_doc = if from_undo {
                    self.undo_docs.pop()
                } else {
                    self.redo_docs.pop()
                };
                let next_range = if from_undo {
                    self.doc_sel_undo.pop()
                } else {
                    self.doc_sel_redo.pop()
                };
                let (Some(doc), Some(range)) = (next_doc, next_range) else {
                    return false;
                };
                if from_undo {
                    self.redo_docs.push(self.doc.clone());
                    self.doc_sel_redo.push(self.range.clone());
                } else {
                    self.undo_docs.push(self.doc.clone());
                    self.doc_sel_undo.push(self.range.clone());
                }
                self.doc = doc;
                self.range = range;
                if from_undo {
                    self.redo_order.push(true);
                } else {
                    self.undo_order.push(true);
                }
                self.cursor = self.cursor.clamp(0., 1.);
                true
            }
            Some(false) => {
                let next = if from_undo {
                    self.undo.pop_back()
                } else {
                    self.redo.pop()
                };
                let Some(range) = next else { return false };
                if from_undo {
                    self.redo.push(self.range.clone());
                } else {
                    self.undo.push_back(self.range.clone());
                }
                self.range = range;
                self.cursor = self.range.start;
                self.viewport = 0.0..1.0;
                if from_undo {
                    self.redo_order.push(false);
                } else {
                    self.undo_order.push(false);
                }
                true
            }
            None => self.recall_legacy(from_undo),
        }
    }

    fn recall_legacy(&mut self, undo: bool) -> bool {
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

    pub fn reset_range(&mut self) {
        let old = std::mem::replace(&mut self.range, 0.0..1.);
        self.changed(old);
        self.cursor = 0.;
        self.viewport = 0.0..1.;
        self.redo.clear();
        self.redo_docs.clear();
        self.doc_sel_redo.clear();
        self.redo_order.clear();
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

    /// 旧版按源选区的试听 Excerpt（保留给老接口与测试）。
    pub fn audio(&self) -> Excerpt {
        if self.boost
            && let Some(Ok(peaks)) = &self.wave
        {
            return Excerpt::boosted(self.range.clone(), peaks);
        }
        self.range.clone().into()
    }

    /// `selection` 参数在 `render_selection_pcm` 中切的是**渲染完成后的 PCM** 比例，
    /// 因此这里把源选区映射为 `doc` 渲染后输出的比例区间；全选时显式传 `Some(0..1)`，
    /// 避开 `Excerpt::with_edit(doc, None)` 默认取 `doc.range()` 导致二次裁切的陷阱。
    pub fn rendered_range(&self) -> Range<f32> {
        let secs = self.source_secs();
        if secs <= 0. || (self.range.start <= 0. && self.range.end >= 1.) {
            return 0.0..1.0;
        }
        let a = self
            .doc
            .source_to_timeline(self.range.start as f64, secs)
            .clamp(0., 1.) as f32;
        let b = self
            .doc
            .source_to_timeline(self.range.end as f64, secs)
            .clamp(0., 1.) as f32;
        if b - a < 1e-5 {
            return 0.0..1.0;
        }
        a..b
    }

    pub fn export_excerpt(&self) -> Excerpt {
        if self.doc.is_identity() {
            return self.audio();
        }
        let mut doc = self.doc.clone();
        if self.boost {
            doc.boost = true;
        }
        Excerpt::with_edit(doc, Some(self.rendered_range()))
    }

    pub fn preview_excerpt(&self) -> Excerpt {
        if self.ab_original {
            return self.range.clone().into();
        }
        self.export_excerpt()
    }

    pub fn selection(&self) -> Selection {
        Selection {
            id: self.id.clone(),
            format: self.format,
            audio: self.export_excerpt(),
        }
    }

    pub fn selection_timeline(&self) -> Option<Range<f64>> {
        let secs = self.source_secs();
        if secs <= 0. {
            return None;
        }
        let a = self.doc.source_to_timeline(self.range.start as f64, secs);
        let b = self.doc.source_to_timeline(self.range.end as f64, secs);
        (b - a >= 1e-5).then_some(a..b)
    }

    pub fn delete_selection_doc(&mut self) -> bool {
        let Some(tl) = self.selection_timeline() else {
            return false;
        };
        let mut next = self.doc.clone();
        if !next.delete_range(tl, self.source_secs()) {
            return false;
        }
        self.commit_doc(next);
        self.range = 0.0..1.0;
        self.cursor = 0.0;
        self.viewport = 0.0..1.0;
        true
    }

    pub fn keep_selection_doc(&mut self) -> bool {
        let Some(tl) = self.selection_timeline() else {
            return false;
        };
        if tl.end - tl.start >= 1. - 1e-5 {
            return false;
        }
        let mut next = self.doc.clone();
        if !next.keep_range(tl, self.source_secs()) {
            return false;
        }
        self.commit_doc(next);
        self.range = 0.0..1.0;
        self.cursor = 0.0;
        self.viewport = 0.0..1.0;
        true
    }

    pub fn reset_to_original(&mut self) -> bool {
        let mut next = EditDoc::full();
        next.markers = self.doc.markers.clone();
        self.range = 0.0..1.0;
        self.cursor = 0.0;
        self.viewport = 0.0..1.0;
        self.boost = false;
        self.preset_id = None;
        self.commit_doc(next)
    }

    pub fn apply_silence_shorten(
        &mut self,
        threshold_db: f32,
        min_ms: u32,
        target_ms: u32,
    ) -> usize {
        let secs = self.source_secs();
        if !(-65. ..=-20.).contains(&threshold_db)
            || !threshold_db.is_finite()
            || min_ms > 30_000
            || target_ms == 0
            || target_ms > 10_000
            || target_ms > min_ms
        {
            return 0;
        }
        let Some(Ok(peaks)) = &self.wave else {
            return 0;
        };
        if peaks.is_empty() || secs <= 0. {
            return 0;
        }
        let mut next = self.doc.clone();
        let count = next.shorten_silence(peaks, secs, threshold_db, min_ms, target_ms);
        if count > 0 {
            self.commit_doc(next);
            self.range = 0.0..1.0;
            self.silence_preview = false;
            self.viewport = 0.0..1.0;
        }
        count
    }

    pub fn set_doc_speed(&mut self, speed: f32) -> bool {
        if !speed.is_finite() || !(0.5..=2.0).contains(&speed) {
            return false;
        }
        let mut next = self.doc.clone();
        next.speed = speed;
        self.commit_doc(next)
    }

    pub fn set_gain_db(&mut self, db: f32) -> bool {
        if !db.is_finite() || !(-12. ..=18.).contains(&db) {
            return false;
        }
        let mut next = self.doc.clone();
        next.gain_db = db;
        self.commit_doc(next)
    }

    pub fn apply_export_preset(&mut self, preset: &ExportPreset) -> bool {
        let peaks: &[f32] = self
            .wave
            .as_ref()
            .and_then(|w| w.as_ref().ok())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut next = self.doc.clone();
        next.apply_preset(preset, peaks, self.source_secs());
        self.format = preset.format;
        self.preset_id = Some(preset.id.clone());
        self.range = 0.0..1.0;
        self.commit_doc(next) || true
    }

    pub fn mark_playback(&mut self) {
        self.play_original = self.ab_original;
        self.play_range = if self.ab_original {
            self.range.clone()
        } else {
            self.rendered_range()
        };
    }

    pub fn update_play_cursor(&mut self, progress_frac: f32) {
        let f = progress_frac.clamp(0., 1.);
        let pos = self.play_range.start + (self.play_range.end - self.play_range.start) * f;
        if self.play_original {
            self.cursor = pos.clamp(0., 1.);
        } else {
            let secs = self.source_secs();
            if secs > 0. {
                self.cursor = self.doc.timeline_to_source(pos as f64, secs).clamp(0., 1.) as f32;
            }
        }
        if self.auto_follow
            && (self.cursor < self.viewport.start || self.cursor > self.viewport.end)
        {
            self.pan(self.cursor);
        }
    }

    pub fn seek_fraction_for_cursor(&self) -> f32 {
        if self.play_original || self.doc.is_identity() {
            return self.cursor.clamp(0., 1.);
        }
        let tl = self
            .doc
            .source_to_timeline(self.cursor as f64, self.source_secs()) as f32;
        let span = (self.play_range.end - self.play_range.start).max(1e-4);
        ((tl - self.play_range.start) / span).clamp(0., 1.)
    }

    pub fn sorted_markers(&self) -> Vec<Marker> {
        let mut list = self.doc.markers.clone();
        list.sort_by(|a, b| {
            a.position
                .partial_cmp(&b.position)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        list
    }

    pub fn add_marker(&mut self, label: &str) -> Result<String> {
        let secs = self.source_secs();
        anyhow::ensure!(secs > 0., "录音时长尚未加载，请稍候再打标记。");
        let trimmed = label.trim();
        let label = if trimmed.is_empty() {
            format!("标记 {}", self.doc.markers.len() + 1)
        } else {
            trimmed.to_string()
        };
        let marker = Marker {
            id: uuid::Uuid::new_v4().simple().to_string()[..8].to_string(),
            position: (self.cursor as f64 * secs).clamp(0., secs),
            label,
        };
        marker.validate()?;
        let mut next = self.doc.clone();
        next.markers.push(marker.clone());
        next.markers.sort_by(|a, b| {
            a.position
                .partial_cmp(&b.position)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        self.commit_doc(next);
        self.selected_marker_id = Some(marker.id.clone());
        Ok(marker.id)
    }

    pub fn rename_marker(&mut self, id: &str, label: &str) -> Result<()> {
        let label = label.trim();
        anyhow::ensure!(!label.is_empty(), "标记名称不能为空。");
        let mut next = self.doc.clone();
        let Some(m) = next.markers.iter_mut().find(|m| m.id == id) else {
            anyhow::bail!("未找到要重命名的标记。");
        };
        m.label = label.to_string();
        m.validate()?;
        self.commit_doc(next);
        Ok(())
    }

    pub fn delete_marker(&mut self, id: &str) -> bool {
        let mut next = self.doc.clone();
        let before = next.markers.len();
        next.markers.retain(|m| m.id != id);
        if next.markers.len() == before {
            return false;
        }
        self.commit_doc(next);
        if self.selected_marker_id.as_deref() == Some(id) {
            self.selected_marker_id = None;
        }
        true
    }

    pub fn jump_to_marker(&mut self, id: &str) -> Option<f32> {
        let secs = self.source_secs();
        if secs <= 0. {
            return None;
        }
        let pos = self.doc.markers.iter().find(|m| m.id == id)?.position;
        self.cursor = (pos / secs).clamp(0., 1.) as f32;
        self.selected_marker_id = Some(id.to_string());
        if !(0.0..=1.0).contains(&self.position(self.cursor)) {
            self.pan(self.cursor);
        }
        Some(self.cursor)
    }

    pub fn step_marker(&mut self, next_step: bool) -> Option<String> {
        let secs = self.source_secs();
        if secs <= 0. || self.doc.markers.is_empty() {
            return None;
        }
        let mut list = self.sorted_markers();
        let cursor_secs = self.cursor as f64 * secs;
        let chosen = if next_step {
            list.iter()
                .find(|m| m.position > cursor_secs + 0.05)
                .or_else(|| list.last())
        } else {
            list.iter()
                .rev()
                .find(|m| m.position < cursor_secs - 0.05)
                .or_else(|| list.first())
        }?
        .clone();
        list.clear();
        self.cursor = (chosen.position / secs).clamp(0., 1.) as f32;
        self.selected_marker_id = Some(chosen.id.clone());
        if !(0.0..=1.0).contains(&self.position(self.cursor)) {
            self.pan(self.cursor);
        }
        Some(chosen.id)
    }

    pub fn split_marker_ranges(&self) -> Vec<Range<f32>> {
        let secs = self.source_secs();
        if secs <= 0. {
            return Vec::new();
        }
        crate::audio::render::split_ranges(&self.doc.markers, secs)
            .into_iter()
            .map(|r| (r.start as f32)..(r.end as f32))
            .collect()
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

    pub fn studio_auto_follow(&self) -> bool {
        self.ui
            .form
            .borrow()
            .studio
            .as_ref()
            .is_none_or(|s| s.auto_follow)
    }
}

impl Ui {
    /// 在释放 `Form` 借用后调用：同步列表缓存并向主循环发送剪辑方案与标记持久化动作。
    pub fn persist_studio_doc(&self, id: &str, doc: &crate::audio::render::EditDoc, force: bool) {
        {
            let mut f = self.form.borrow_mut();
            if let Some(row) = f.history.iter_mut().find(|r| r.id == id) {
                row.edit_doc = Some(doc.clone());
                row.markers = doc.markers.clone();
            }
        }
        if force || doc != &crate::audio::render::EditDoc::full() || !doc.markers.is_empty() {
            (self.callback)(Action::SetEditDoc(id.to_string(), Some(doc.clone())));
            (self.callback)(Action::SetMarkers(id.to_string(), doc.markers.clone()));
        }
    }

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
        let mut need_sync = false;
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
                    need_sync = true;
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
                s.reset_range();
            }
            _ => return,
        }
        drop(f);
        if need_sync {
            self.sync_studio_numeric_texts();
        }
        self.invalidate();
    }

    pub fn sync_studio_numeric_texts(&self) {
        let mut f = self.form.borrow_mut();
        let Some(s) = &f.studio else { return };
        let values = [
            (FieldId::GainDb, format!("{:.1}", s.doc.gain_db)),
            (FieldId::Speed, format!("{:.2}", s.doc.speed)),
        ];
        for (field, value) in values {
            if self.active_field.get() != Some(field) {
                f.texts.insert(field, value);
            }
        }
        drop(f);
        self.refresh_editor_hwnd_texts();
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

    pub fn wheel_wave(&self, x: f32, y: f32, delta: f32, _zoom: bool, pan: bool) -> bool {
        let r = self.layout().wave();
        if !r.contains(x, y) {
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
        if pan {
            s.pan(s.fraction(0.5 - 0.2 * delta));
        } else {
            s.zoom(2_f32.powf(delta), (x - r.x) / r.w);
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
        f.page = Page::History;
        f.scroll = 0.;
        f.preview = None;
        f.seeking = None;
        drop(f);
        self.sync_studio_initial_texts();
        (self.callback)(Action::Stop);
        (self.callback)(Action::Waveform(Some(id)));
        self.clear_input(|_| true);
        self.update();
    }

    pub fn sync_studio_initial_texts(&self) {
        let mut f = self.form.borrow_mut();
        let Some(s) = &f.studio else { return };
        let texts = [
            (FieldId::GainDb, format!("{:.1}", s.doc.gain_db)),
            (FieldId::Speed, format!("{:.2}", s.doc.speed)),
            (FieldId::SilenceDb, "-45".to_string()),
            (FieldId::SilenceMinMs, "800".to_string()),
            (FieldId::SilenceTargetMs, "250".to_string()),
            (FieldId::MarkerName, String::new()),
        ];
        for (field, value) in texts {
            f.texts.insert(field, value);
        }
        drop(f);
        self.refresh_editor_hwnd_texts();
    }

    pub fn close_studio(&self) {
        let mut f = self.form.borrow_mut();
        let Some(studio) = f.studio.take() else {
            return;
        };
        let should_save = studio.doc != studio.initial_doc || !studio.doc.markers.is_empty();
        if should_save {
            if let Some(row) = f.history.iter_mut().find(|r| r.id == studio.id) {
                row.edit_doc = Some(studio.doc.clone());
                row.markers = studio.doc.markers.clone();
            }
            (self.callback)(Action::SetEditDoc(
                studio.id.clone(),
                Some(studio.doc.clone()),
            ));
            (self.callback)(Action::SetMarkers(
                studio.id.clone(),
                studio.doc.markers.clone(),
            ));
        }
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
        self.set_native_text_guarded(self.editors[index], &value);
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
        let mut f = self.form.borrow_mut();
        let Some(s) = &mut f.studio else { return };
        if !s.ready() {
            return;
        }
        s.mark_playback();
        let req = StudioPlayRequest {
            id: s.id.clone(),
            excerpt: s.preview_excerpt(),
            loop_range: s.loop_range,
            speed: s.preview_speed,
        };
        drop(f);
        (self.callback)(Action::PlayStudio(req));
    }

    pub fn replay_studio_if_active(&self) {
        let f = self.form.borrow();
        let active = f.preview.is_some();
        let Some(s) = &f.studio else { return };
        if !s.ready() || !active {
            return;
        }
        let req = StudioPlayRequest {
            id: s.id.clone(),
            excerpt: s.preview_excerpt(),
            loop_range: s.loop_range,
            speed: s.preview_speed,
        };
        drop(f);
        (self.callback)(Action::PlayStudio(req));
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
            s.cursor = value.clamp(0.0, 1.0);
            if commit && active {
                let seek = s.seek_fraction_for_cursor();
                (self.callback)(Action::Seek(s.id.clone(), seek));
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
        let marker_draft = f
            .texts
            .get(&FieldId::MarkerName)
            .cloned()
            .unwrap_or_default();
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
            VK_M if s.ready() => match s.add_marker(&marker_draft) {
                Ok(_) => {
                    let (id, doc) = {
                        let st = f.studio.as_ref().unwrap();
                        (st.id.clone(), st.doc.clone())
                    };
                    f.texts.insert(FieldId::MarkerName, String::new());
                    if let Some(row) = f.history.iter_mut().find(|r| r.id == id) {
                        row.edit_doc = Some(doc.clone());
                        row.markers = doc.markers.clone();
                    }
                    drop(f);
                    (self.callback)(Action::SetEditDoc(id.clone(), Some(doc.clone())));
                    (self.callback)(Action::SetMarkers(id, doc.markers.clone()));
                    self.refresh_editor_hwnd_texts();
                    self.invalidate();
                }
                Err(e) => {
                    drop(f);
                    self.notice(&e.to_string(), true);
                }
            },
            VK_OEM_4 | VK_OEM_COMMA | VK_OEM_6 | VK_OEM_PERIOD if s.ready() => {
                let next_step = matches!(key, VK_OEM_6 | VK_OEM_PERIOD);
                s.step_marker(next_step);
                if !stopped {
                    let seek = s.seek_fraction_for_cursor();
                    (self.callback)(Action::Seek(s.id.clone(), seek));
                }
                drop(f);
                self.invalidate();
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
                    s.cursor = (s.cursor + step / s.duration.as_secs_f32()).clamp(0., 1.);
                    if !stopped {
                        let seek = s.seek_fraction_for_cursor();
                        (self.callback)(Action::Seek(s.id.clone(), seek));
                    }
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
