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
