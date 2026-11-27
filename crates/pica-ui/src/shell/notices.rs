//! Persistent, structured workbench notices. The collection is independent of
//! GPUI so identity, de-duplication and generation guards are deterministic.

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
    /// A condition that needs attention but preserves the user's work.
    Warning,
    /// An operation failed.
    Error,
}

/// Content supplied for one new or updated notice.
pub struct NoticeDraft<D> {
    pub(crate) document: Option<D>,
    pub(crate) kind: NoticeKind,
    pub(crate) severity: NoticeSeverity,
    pub(crate) path: Option<String>,
    pub(crate) summary: String,
    pub(crate) detail: String,
}

impl<D> NoticeDraft<D> {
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

/// One persistent notice. `generation` changes only when its content changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeEntry<D> {
    pub(crate) document: Option<D>,
    pub(crate) kind: NoticeKind,
    pub(crate) severity: NoticeSeverity,
    pub(crate) generation: u64,
    pub(crate) path: Option<String>,
    pub(crate) summary: String,
    pub(crate) detail: String,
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

    pub(crate) fn clipboard_text(&self) -> String {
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

/// The single source of truth for all notices shown by one status bar.
pub(crate) struct NoticeCollection<D> {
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
    /// Adds or replaces one identity. Identical content is a no-op; a changed
    /// notice becomes the latest entry and receives a fresh generation.
    pub(crate) fn upsert(&mut self, draft: NoticeDraft<D>) -> u64 {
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
        assert!(
            self.next_generation < u64::MAX,
            "notice generation exhausted"
        );
        self.next_generation += 1;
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

    /// The current generation for one identity, or zero when it is absent.
    pub(crate) fn generation(&self, document: D, kind: NoticeKind) -> u64 {
        self.entries
            .iter()
            .find(|entry| entry.document == Some(document) && entry.kind == kind)
            .map_or(0, |entry| entry.generation)
    }

    /// Clears only the generation captured when an operation began.
    pub(crate) fn clear_for(&mut self, document: D, kind: NoticeKind, generation: u64) -> bool {
        if generation == 0 || self.generation(document, kind) != generation {
            return false;
        }
        self.entries.retain(|entry| entry.generation != generation);
        true
    }

    /// Dismisses exactly the entry the user acted on.
    pub(crate) fn dismiss(&mut self, generation: u64) -> bool {
        let old_len = self.entries.len();
        self.entries.retain(|entry| entry.generation != generation);
        self.entries.len() != old_len
    }

    /// The latest summary retained for legacy status affordances.
    pub(crate) fn latest(&self) -> Option<&NoticeEntry<D>> {
        self.entries.last()
    }

    pub(crate) fn entries(&self) -> &[NoticeEntry<D>] {
        &self.entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(document: u8, kind: NoticeKind, summary: &str) -> NoticeDraft<u8> {
        NoticeDraft {
            document: Some(document),
            kind,
            severity: NoticeSeverity::Error,
            path: Some(format!("目录/{document}.md")),
            summary: summary.to_owned(),
            detail: summary.to_owned(),
        }
    }

    #[test]
    fn identities_coexist_and_identical_content_keeps_its_generation() {
        let mut notices = NoticeCollection::default();
        let first = notices.upsert(draft(1, NoticeKind::Save, "磁盘已满 🙂"));
        assert_eq!(
            notices.upsert(draft(1, NoticeKind::Save, "磁盘已满 🙂")),
            first
        );
        let other_doc = notices.upsert(draft(2, NoticeKind::Save, "磁盘已满 🙂"));
        let other_kind = notices.upsert(draft(1, NoticeKind::Conflict, "磁盘已改"));
        assert_eq!(notices.entries().len(), 3);
        assert_ne!(first, other_doc);
        assert_ne!(first, other_kind);
        assert_eq!(notices.latest().unwrap().generation(), other_kind);
    }

    #[test]
    fn stale_generations_cannot_clear_a_newer_failure() {
        let mut notices = NoticeCollection::default();
        let stale = notices.upsert(draft(1, NoticeKind::Save, "permission denied"));
        let current = notices.upsert(draft(1, NoticeKind::Save, "磁盘已满"));
        assert_ne!(stale, current);
        assert!(!notices.clear_for(1, NoticeKind::Save, stale));
        assert_eq!(notices.entries().len(), 1);
        assert!(!notices.clear_for(2, NoticeKind::Save, current));
        assert!(!notices.clear_for(1, NoticeKind::Conflict, current));
        assert!(notices.clear_for(1, NoticeKind::Save, current));
        assert!(notices.entries().is_empty());
        assert!(!notices.clear_for(1, NoticeKind::Save, 0));
    }

    #[test]
    fn dismissal_and_copy_use_the_exact_complete_entry() {
        let mut notices = NoticeCollection::default();
        let first = notices.upsert(draft(1, NoticeKind::Save, "first"));
        let second = notices.upsert(draft(2, NoticeKind::Save, "second"));
        assert!(notices.dismiss(first));
        assert!(!notices.dismiss(first));
        assert_eq!(notices.latest().unwrap().generation(), second);
        let copied = notices.latest().unwrap().clipboard_text();
        assert!(copied.contains("目录/2.md"));
        assert!(copied.contains("second"));
    }
}
