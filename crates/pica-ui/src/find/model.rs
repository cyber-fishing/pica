//! Match navigation and revision-guarded edits for the search panel.
use super::*;

impl FindPanel {
    pub(crate) fn highlights(
        &self,
        pane: &PaneState,
        revision: Revision,
    ) -> pica_editor::FindHighlights {
        if self.visible && self.error.is_none() && !self.is_stale(pane, revision) {
            pane.find().highlights(revision)
        } else {
            pica_editor::FindHighlights::default()
        }
    }

    /// Searches for the current query and activates the first match at or
    /// after `caret` (wrapping to the document start), returning its range for
    /// the host to select and reveal.
    ///
    /// This re-scans whenever the pane's matches are not current for
    /// `revision` or were produced by another query. On an invalid regex the
    /// error is kept in [`FindPanel::error`], the previous matches stay in the
    /// pane, and `None` is returned. An empty query clears the matches.
    pub fn search(
        &mut self,
        pane: &mut PaneState,
        text: &Rope,
        revision: Revision,
        caret: BufferOffset,
    ) -> Option<Range<BufferOffset>> {
        if self.is_stale(pane, revision) || self.error.is_some() {
            self.refresh_matches(pane, text, revision);
        }
        if self.error.is_some() {
            return None;
        }
        let find = pane.find_mut();
        let range = find.select_next(caret);
        self.sync_counts(find);
        range
    }

    /// Activates the match starting at or after `from` (wrapping), searching
    /// again first when the matches are stale. The host passes the primary
    /// selection's end so repeated calls advance.
    pub fn next(
        &mut self,
        pane: &mut PaneState,
        text: &Rope,
        revision: Revision,
        from: BufferOffset,
    ) -> Option<Range<BufferOffset>> {
        if self.is_stale(pane, revision) {
            self.refresh_matches(pane, text, revision);
        }
        if self.error.is_some() {
            return None;
        }
        let find = pane.find_mut();
        let range = find.select_next(from);
        self.sync_counts(find);
        range
    }

    /// Activates the last match ending at or before `from` (wrapping),
    /// searching again first when the matches are stale. The host passes the
    /// primary selection's start.
    pub fn previous(
        &mut self,
        pane: &mut PaneState,
        text: &Rope,
        revision: Revision,
        from: BufferOffset,
    ) -> Option<Range<BufferOffset>> {
        if self.is_stale(pane, revision) {
            self.refresh_matches(pane, text, revision);
        }
        if self.error.is_some() {
            return None;
        }
        let find = pane.find_mut();
        let range = find.select_previous(from);
        self.sync_counts(find);
        range
    }

    /// Builds a transaction replacing the active match (activating the first
    /// one when none is active), or `None` when the current query has no match
    /// or does not compile.
    ///
    /// The transaction is valid for the `revision` argument; the host commits
    /// it with that revision as `expected_revision`.
    pub fn replace(
        &mut self,
        pane: &mut PaneState,
        text: &Rope,
        revision: Revision,
    ) -> Option<FindEdit> {
        if self.is_stale(pane, revision) {
            self.refresh_matches(pane, text, revision);
        }
        if self.error.is_some() {
            return None;
        }
        let replacement = self.replacement.text.clone();
        let find = pane.find_mut();
        if find.active().is_none() {
            find.select_next(BufferOffset::ZERO);
        }
        let transaction = find.replace_active(text, &replacement);
        self.sync_counts(find);
        transaction.map(|transaction| FindEdit {
            transaction,
            revision,
        })
    }

    /// Builds ONE transaction replacing every current match, or `None` when
    /// there is nothing to replace or the query does not compile. The host
    /// commits it as a single undo step with `expected_revision = revision`.
    pub fn replace_all(
        &mut self,
        pane: &mut PaneState,
        text: &Rope,
        revision: Revision,
    ) -> Option<FindEdit> {
        if self.is_stale(pane, revision) {
            self.refresh_matches(pane, text, revision);
        }
        if self.error.is_some() {
            return None;
        }
        let replacement = self.replacement.text.clone();
        let find = pane.find_mut();
        let transaction = find.replace_all(text, &replacement);
        self.sync_counts(find);
        transaction.map(|transaction| FindEdit {
            transaction,
            revision,
        })
    }

    /// Whether the pane's matches were produced by another query or another
    /// text revision.
    pub(super) fn is_stale(&self, pane: &PaneState, revision: Revision) -> bool {
        let find = pane.find();
        find.query() != self.query.text
            || find.options() != self.options
            || find.searched_revision() != Some(revision)
    }

    /// Compiles the query and installs freshly scanned matches without
    /// changing the active match.
    pub(super) fn refresh_matches(
        &mut self,
        pane: &mut PaneState,
        text: &Rope,
        revision: Revision,
    ) {
        let query = self.query.text.clone();
        let options = self.options;
        let find = pane.find_mut();
        self.error = None;
        if query.is_empty() {
            if let Err(error) = find.set_query("", options) {
                self.error = Some(error.to_string());
            }
            find.search(text, revision);
        } else {
            match find.begin_query(&query, options) {
                Ok(job) => {
                    let matches = job.scan(text, || false).unwrap_or_default();
                    find.publish(matches, revision);
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        self.sync_counts(find);
    }

    pub(super) fn sync_counts(&mut self, find: &FindState) {
        self.total = find.matches().len();
        self.active = find.active().map(|index| index + 1);
    }
}
