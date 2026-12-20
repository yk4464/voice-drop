use super::*;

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
            "{} {} {} {} {}",
            self.title,
            self.label,
            self.id,
            self.format.name(),
            self.format.extension()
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
        let q = self.list.query.to_lowercase();
        let terms = q.split_whitespace().collect::<Vec<_>>();
        self.list.rows.clear();
        self.list.rows.extend(
            self.history
                .iter()
                .enumerate()
                .filter_map(|(i, row)| row.matches(self.list.filter, &terms).then_some(i)),
        );
        self.list.bytes = self.list.rows.iter().map(|&i| self.history[i].bytes).sum();
        self.seeking = None;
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
