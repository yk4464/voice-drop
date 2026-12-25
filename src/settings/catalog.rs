use super::*;
use crate::library2::{ClipQuery, SortBy};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Filter {
    #[default]
    All,
    Favorites,
    Pending,
}

#[derive(Default)]
pub(super) struct Listing {
    pub query: String,
    pub filter: Filter,
    pub rows: Vec<usize>,
    pub bytes: u64,
}

impl HistoryRow {
    pub(super) fn name(&self) -> &str {
        if self.title.is_empty() {
            &self.label
        } else {
            &self.title
        }
    }

    pub(super) fn duration_secs(&self) -> Option<f64> {
        self.duration
            .as_ref()
            .and_then(|d| d.as_ref().ok())
            .map(Duration::as_secs_f64)
    }

    /// 构造临时 Clip 供 `library2::ClipQuery::matches` 复用全部多维筛选规则。
    pub(super) fn as_clip(&self, folder: &std::path::Path) -> crate::storage::Clip {
        crate::storage::Clip {
            id: self.id.clone(),
            directory: folder.to_path_buf(),
            format: self.format,
            created_utc: self.created_utc,
            title: self.title.clone(),
            favorite: self.favorite,
            pending: self.pending,
            size: self.bytes,
            modified_ticks: 0,
            source_stamp: None,
            tags: self.tags.clone(),
            note: self.note.clone(),
            target_app: self.target_app.clone(),
            deleted_at: self.deleted_at,
            markers: self.markers.clone(),
            edit_doc: self.edit_doc.clone(),
        }
    }

    fn matches(&self, filter: Filter, terms: &[&str]) -> bool {
        if (filter == Filter::Favorites && !self.favorite)
            || (filter == Filter::Pending && !self.pending)
        {
            return false;
        }
        if terms.is_empty() {
            return true;
        }
        let text = format!(
            "{} {} {} {} {} {} {} {}",
            self.title,
            self.label,
            self.id,
            self.format.name(),
            self.format.extension(),
            self.tags.join(" "),
            self.note,
            self.target_app
        )
        .to_lowercase();
        terms.iter().all(|term| text.contains(term))
    }
}

impl Form {
    pub(super) fn row(&self, slot: usize) -> Option<&HistoryRow> {
        self.history.get(*self.list.rows.get(slot)?)
    }

    pub(super) fn rebuild(&mut self) {
        let mut query: ClipQuery = self.library_query.clone();
        // 文本词统一交给下方 `row.matches`（额外覆盖 label 与目标应用），避免 ClipQuery 重复过滤日期标签。
        query.text = String::new();
        let now = chrono::Utc::now();
        let q = self.list.query.to_lowercase();
        let terms = q.split_whitespace().collect::<Vec<_>>();
        let filter = self.list.filter;
        let folder = self.settings.folder.clone();
        let mut rows: Vec<usize> = self
            .history
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                if !row.matches(filter, &terms) {
                    return None;
                }
                let clip = row.as_clip(&folder);
                let dur = row.duration_secs();
                query.matches(&clip, dur, now).then_some(i)
            })
            .collect();
        let history = &self.history;
        rows.sort_by(|&a, &b| {
            let ra = &history[a];
            let rb = &history[b];
            let ord = match query.sort {
                SortBy::TimeDesc => rb.created_utc.cmp(&ra.created_utc),
                SortBy::TimeAsc => ra.created_utc.cmp(&rb.created_utc),
                SortBy::DurationDesc => rb
                    .duration_secs()
                    .unwrap_or(-1.)
                    .total_cmp(&ra.duration_secs().unwrap_or(-1.))
                    .then(rb.created_utc.cmp(&ra.created_utc)),
                SortBy::DurationAsc => {
                    let da = ra
                        .duration_secs()
                        .filter(|d| *d >= 0.)
                        .unwrap_or(f64::INFINITY);
                    let db = rb
                        .duration_secs()
                        .filter(|d| *d >= 0.)
                        .unwrap_or(f64::INFINITY);
                    da.total_cmp(&db).then(rb.created_utc.cmp(&ra.created_utc))
                }
                SortBy::SizeDesc => rb
                    .bytes
                    .cmp(&ra.bytes)
                    .then(rb.created_utc.cmp(&ra.created_utc)),
                SortBy::SizeAsc => ra
                    .bytes
                    .cmp(&rb.bytes)
                    .then(rb.created_utc.cmp(&ra.created_utc)),
            };
            ord.then(a.cmp(&b))
        });
        self.list.bytes = rows.iter().map(|&i| self.history[i].bytes).sum();
        self.list.rows = rows;
        self.seeking = None;
    }

    pub(super) fn tag_options(&self) -> Vec<(String, usize)> {
        let mut counts: std::collections::BTreeMap<String, (String, usize)> = Default::default();
        for row in &self.history {
            if row.deleted_at.is_some() {
                continue;
            }
            for tag in &row.tags {
                let key = tag.to_lowercase();
                let entry = counts.entry(key).or_insert_with(|| (tag.clone(), 0));
                entry.1 += 1;
            }
        }
        let mut list: Vec<(String, usize)> = counts.into_values().collect();
        list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        list
    }

    pub(super) fn target_app_options(&self) -> Vec<String> {
        let mut set = std::collections::BTreeSet::new();
        for row in &self.history {
            if row.deleted_at.is_none() && !row.target_app.trim().is_empty() {
                set.insert(row.target_app.clone());
            }
        }
        set.into_iter().collect()
    }

    pub(super) fn selected_ids_vec(&self) -> Vec<String> {
        self.list
            .rows
            .iter()
            .filter_map(|&i| {
                let id = &self.history[i].id;
                self.selected_ids.contains(id).then_some(id.clone())
            })
            .collect()
    }
}

impl SettingsWindow {
    pub fn set_metadata(&self, id: &str, title: &str, favorite: bool) {
        {
            let mut f = self.ui.form.borrow_mut();
            if let Some(row) = f.history.iter_mut().find(|r| r.id == id) {
                title.clone_into(&mut row.title);
                row.favorite = favorite;
            }
            f.rebuild();
        }
        self.ui.after_listing_change();
    }

    pub fn title_saved(&self, id: &str) {
        if self
            .ui
            .form
            .borrow()
            .studio
            .as_ref()
            .is_some_and(|s| s.id == id)
        {
            self.ui.cancel_rename();
        }
    }
}

impl Ui {
    pub fn list_key(&self, key: u16) -> bool {
        let focus = self.focus.get();
        let slot = focus.and_then(Control::row_index);
        let searching = focus == Some(Control::Edit(SEARCH));
        let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
        let f = self.form.borrow();
        let count = f.list.rows.len();
        if count == 0 {
            return false;
        }
        let layout = self.layout();
        let first = layout.row_slots(count).start.min(count - 1);
        let next = match key {
            VK_RETURN if searching => {
                drop(f);
                self.catalog_action(Control::Trim(0), 0);
                return true;
            }
            VK_DOWN if searching || slot.is_some() || focus.is_none() => {
                slot.map_or(first, |i| (i + 1).min(count - 1))
            }
            VK_UP if searching || slot.is_some() || focus.is_none() => {
                slot.map_or(first, |i| i.saturating_sub(1))
            }
            VK_HOME if slot.is_some() => 0,
            VK_END if slot.is_some() => count - 1,
            VK_C if ctrl && slot.is_some() => {
                let i = slot.unwrap();
                drop(f);
                self.catalog_action(Control::Copy(i), i);
                return true;
            }
            VK_RETURN if matches!(focus, Some(Control::Play(_))) && ctrl => {
                let i = slot.unwrap();
                drop(f);
                self.catalog_action(Control::Trim(i), i);
                return true;
            }
            _ => return false,
        };
        drop(f);
        let top = layout.row_y(next);
        let delta = if top < layout.page.y {
            top - layout.page.y
        } else {
            (top + 66. - (layout.page.y + layout.page.h)).max(0.)
        };
        if delta != 0. {
            self.scroll(layout.offset + delta);
        }
        if searching {
            unsafe {
                SetFocus(self.hwnd);
            }
        }
        self.focus.set(Some(Control::Play(next)));
        self.invalidate();
        true
    }

    pub(super) fn refilter(&self, filter: Filter, query: String) {
        {
            let mut f = self.form.borrow_mut();
            if f.list.query == query && f.list.filter == filter {
                return;
            }
            f.list.query = query;
            f.review = None;
            f.list.filter = filter;
            f.scroll = 0.;
            f.rebuild();
        }
        self.after_listing_change();
    }

    pub(super) fn after_listing_change(&self) {
        self.clear_input(Control::is_row);
        let stop = {
            let f = self.form.borrow();
            f.studio.is_none() && f.preview.is_some() && f.preview_index().is_none()
        };
        if stop {
            (self.callback)(Action::Stop);
        }
        self.update();
        self.request_visible();
    }

    pub(super) fn request_visible(&self) {
        let f = self.form.borrow();
        if f.page != Page::History || f.studio.is_some() || f.list.rows.is_empty() {
            return;
        }
        let layout = self.layout();
        let visible: Vec<_> = layout
            .row_slots(f.list.rows.len())
            .map(|slot| f.list.rows[slot])
            .filter(|&i| f.history[i].duration.is_none())
            .collect();
        if !visible.is_empty() {
            (self.callback)(Action::Inspect(visible));
        }
    }

    pub(super) fn focus_editor(&self, index: usize) {
        self.focus.set(Some(Control::Edit(index)));
        self.update();
        unsafe {
            SetFocus(self.editors[index]);
        }
    }

    pub(super) fn clear_search(&self) {
        native::set_text(self.editors[SEARCH], "");
        self.focus_editor(SEARCH);
    }

    pub(super) fn catalog_action(&self, control: Control, index: usize) {
        let f = self.form.borrow();
        let Some(row) = f.row(index) else { return };
        let id = row.id.clone();
        let action = match control {
            Control::Copy(_) if row.deleted_at.is_some() => Action::RestoreBatch(vec![id]),
            Control::Play(_) => Action::Play(id),
            Control::More(_) => Action::Choose(Picker::Recording(id)),
            Control::Favorite(_) => Action::Favorite(id, !row.favorite),
            Control::Trim(_) | Control::Details(_) => {
                drop(f);
                self.open_studio(id);
                return;
            }
            _ => Action::Copy(id),
        };
        (self.callback)(action);
    }
}
