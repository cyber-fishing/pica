//! Persistent, structured workbench notices with identity deduplication and
//! generation-guarded clearing.

/// The operation or condition a notice belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NoticeKind {
    /// A general workbench message not tied to one document.
    General,
    /// Writing a document to its current path failed.
    Save,
    /// Unsaved edits and the file on disk diverged.
    Conflict,
    /// The document could not be compared with its file.
    Compare,
    /// Crash recovery or loading a disk version failed.
    Recovery,
    /// Native file watching degraded.
    Watch,
}

/// How urgently a notice needs attention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeSeverity {
    /// Informational feedback.
    Info,
    /// A condition that needs attention while preserving the user's work.
    Warning,
    /// An operation failed.
    Error,
}

/// Content supplied for one new or updated notice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeDraft<D> {
    /// Associated document identity, if any.
    pub document: Option<D>,
    /// Operation or condition category.
    pub kind: NoticeKind,
    /// Severity level.
    pub severity: NoticeSeverity,
    /// Complete workspace-relative path, when applicable.
    pub path: Option<String>,
    /// Short summary shown in the status bar and header.
    pub summary: String,
    /// Full diagnostic or explanation shown in the notification center.
    pub detail: String,
}

impl<D> NoticeDraft<D> {
    /// Builds one general workbench notice not tied to a single document.
    #[must_use]
    pub fn general(severity: NoticeSeverity, summary: String, detail: String) -> Self {
        Self {
            document: None,
            kind: NoticeKind::General,
            severity,
            path: None,
            summary,
            detail,
        }
    }

    /// Builds one complete document notice.
    #[must_use]
    pub fn document(
        document: D,
        kind: NoticeKind,
        severity: NoticeSeverity,
        path: String,
        summary: String,
        detail: String,
    ) -> Self {
        Self {
            document: Some(document),
            kind,
            severity,
            path: Some(path),
            summary,
            detail,
        }
    }
}

/// One persistent notice whose `generation` changes only when its content changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeEntry<D> {
    document: Option<D>,
    kind: NoticeKind,
    severity: NoticeSeverity,
    generation: u64,
    path: Option<String>,
    summary: String,
    detail: String,
}

impl<D> NoticeEntry<D> {
    /// The associated document, if this is a document notice.
    #[must_use]
    pub fn document(&self) -> Option<&D> {
        self.document.as_ref()
    }

    /// The operation or condition identity.
    #[must_use]
    pub fn kind(&self) -> NoticeKind {
        self.kind
    }

    /// The notice severity.
    #[must_use]
    pub fn severity(&self) -> NoticeSeverity {
        self.severity
    }

    /// The generation used for guarded clearing and exact dismissal.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The complete workspace-relative path, when one exists.
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    /// The full summary, without status-bar truncation.
    #[must_use]
    pub fn summary(&self) -> &str {
        &self.summary
    }

    /// The complete underlying error or explanation.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// Full clipboard payload combining summary, path, and detail.
    #[must_use]
    pub fn clipboard_text(&self) -> String {
        let mut text = self.summary.clone();
        if let Some(path) = &self.path {
            text.push('\n');
            text.push_str(path);
        }
        if self.detail != self.summary {
            text.push('\n');
            text.push_str(&self.detail);
        }
        text
    }
}

/// The single source of truth for persistent workbench notices.
#[derive(Clone, Debug)]
pub struct NoticeCollection<D> {
    entries: Vec<NoticeEntry<D>>,
    next_generation: u64,
}

impl<D> Default for NoticeCollection<D> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            next_generation: 0,
        }
    }
}

impl<D: Copy + Eq> NoticeCollection<D> {
    /// Adds or replaces one `(document, kind)` identity. Identical content is a
    /// no-op; a changed notice becomes the latest entry with a fresh generation.
    pub fn upsert(&mut self, draft: NoticeDraft<D>) -> u64 {
        if let Some(index) = self.entries.iter().position(|entry| {
            entry.document == draft.document
                && entry.kind == draft.kind
                && entry.severity == draft.severity
                && entry.path == draft.path
                && entry.summary == draft.summary
                && entry.detail == draft.detail
        }) {
            return self.entries[index].generation;
        }
        self.entries
            .retain(|entry| entry.document != draft.document || entry.kind != draft.kind);
        self.next_generation = self.next_generation.saturating_add(1);
        let generation = self.next_generation;
        self.entries.push(NoticeEntry {
            document: draft.document,
            kind: draft.kind,
            severity: draft.severity,
            generation,
            path: draft.path,
            summary: draft.summary,
            detail: draft.detail,
        });
        generation
    }

    /// The current generation for `(document, kind)`, or zero when absent.
    #[must_use]
    pub fn generation(&self, document: D, kind: NoticeKind) -> u64 {
        self.entries
            .iter()
            .find(|entry| entry.document == Some(document) && entry.kind == kind)
            .map_or(0, |entry| entry.generation)
    }

    /// Clears only the generation captured when an operation began.
    pub fn clear_for(&mut self, document: D, kind: NoticeKind, generation: u64) -> bool {
        if generation == 0 || self.generation(document, kind) != generation {
            return false;
        }
        self.entries.retain(|entry| entry.generation != generation);
        true
    }

    /// Clears all notices for `document` of `kind`.
    pub fn clear_kind(&mut self, document: D, kind: NoticeKind) -> bool {
        let old = self.entries.len();
        self.entries
            .retain(|entry| entry.document != Some(document) || entry.kind != kind);
        self.entries.len() != old
    }

    /// Dismisses exactly the entry with `generation`.
    pub fn dismiss(&mut self, generation: u64) -> bool {
        let old_len = self.entries.len();
        self.entries.retain(|entry| entry.generation != generation);
        self.entries.len() != old_len
    }

    /// Clears all entries.
    pub fn clear_all(&mut self) {
        self.entries.clear();
    }

    /// The most recently added or updated notice.
    #[must_use]
    pub fn latest(&self) -> Option<&NoticeEntry<D>> {
        self.entries.last()
    }

    /// All active notices in chronological order.
    #[must_use]
    pub fn entries(&self) -> &[NoticeEntry<D>] {
        &self.entries
    }

    /// Whether there are no active notices.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(document: u8, kind: NoticeKind, summary: &str) -> NoticeDraft<u8> {
        NoticeDraft::document(
            document,
            kind,
            NoticeSeverity::Error,
            format!("目录/{document}.md"),
            summary.to_owned(),
            summary.to_owned(),
        )
    }

    #[test]
    fn deduplicates_identical_notices_and_guards_stale_clears() {
        let mut notices = NoticeCollection::default();
        let first = notices.upsert(draft(1, NoticeKind::Save, "磁盘已满 🙂"));
        assert_eq!(
            notices.upsert(draft(1, NoticeKind::Save, "磁盘已满 🙂")),
            first
        );
        let newer = notices.upsert(draft(1, NoticeKind::Save, "权限不足"));
        assert_ne!(first, newer);
        assert!(!notices.clear_for(1, NoticeKind::Save, first));
        assert!(notices.clear_for(1, NoticeKind::Save, newer));
        assert!(notices.is_empty());
    }
}
