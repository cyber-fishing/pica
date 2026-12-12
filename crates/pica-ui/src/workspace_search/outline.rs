use std::ops::Range;

use pica_buffer::{BufferOffset, Revision};
use pica_workspace::{SearchCancel, WorkspacePath, WorkspaceSnapshot};

use super::UNTITLED_HEADING;

/// The lifecycle of one outline build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutlinePhase {
    /// No document is tracked.
    Idle,
    /// A build is running.
    Loading,
    /// The entries belong to [`Outline::revision`].
    Ready,
    /// The build was stopped.
    Cancelled,
    /// The document could not be read from the snapshot.
    Failed(String),
}

/// One heading of the current document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineEntry {
    /// Heading level, `1` to `6`.
    pub level: u8,
    /// Plain title text with markup removed.
    pub title: String,
    /// Document-unique anchor.
    pub slug: String,
    /// Whole heading node, including markers and line ending.
    pub range: Range<BufferOffset>,
    /// Start of the heading's source title: the caret target.
    pub target: BufferOffset,
}

impl OutlineEntry {
    /// The empty range a host should select to reveal the heading without
    /// selecting its title.
    #[must_use]
    pub fn caret_range(&self) -> Range<BufferOffset> {
        self.target..self.target
    }

    /// The title as shown, with a placeholder for an empty heading.
    #[must_use]
    pub fn display_title(&self) -> &str {
        if self.title.trim().is_empty() {
            UNTITLED_HEADING
        } else {
            &self.title
        }
    }
}

/// One document's outline built from `WorkspaceIndex`'s CST-derived outline.
pub struct Outline {
    path: Option<WorkspacePath>,
    revision: Option<Revision>,
    entries: Vec<OutlineEntry>,
    phase: OutlinePhase,
    generation: u64,
    cancel: Option<SearchCancel>,
}

impl Default for Outline {
    fn default() -> Self {
        Self::new()
    }
}

impl Outline {
    /// Creates an outline with no tracked document.
    #[must_use]
    pub fn new() -> Self {
        Self {
            path: None,
            revision: None,
            entries: Vec::new(),
            phase: OutlinePhase::Idle,
            generation: 0,
            cancel: None,
        }
    }

    /// The document this outline belongs to.
    #[must_use]
    pub fn path(&self) -> Option<&WorkspacePath> {
        self.path.as_ref()
    }

    /// The open-document revision the entries were built from, or `None` for
    /// a disk-only document.
    #[must_use]
    pub fn revision(&self) -> Option<Revision> {
        self.revision
    }

    /// Headings in document order.
    #[must_use]
    pub fn entries(&self) -> &[OutlineEntry] {
        &self.entries
    }

    /// The lifecycle of the last build.
    #[must_use]
    pub fn phase(&self) -> &OutlinePhase {
        &self.phase
    }

    /// Starts building the outline of `path` from an already-open document's
    /// cheap `O(1)` cloned `Rope` and `SyntaxTree`, avoiding a whole-workspace scan.
    pub fn begin_open(
        &mut self,
        path: WorkspacePath,
        text: pica_buffer::Rope,
        syntax: pica_markdown::SyntaxTree,
        revision: Revision,
    ) -> OutlineTask {
        self.generation = self.generation.wrapping_add(1);
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        if self.path.as_ref() != Some(&path) {
            self.entries.clear();
            self.revision = None;
        }
        self.path = Some(path.clone());
        self.phase = OutlinePhase::Loading;
        let cancel = SearchCancel::new();
        self.cancel = Some(cancel.clone());
        OutlineTask {
            generation: self.generation,
            source: OutlineSource::Open {
                text,
                syntax,
                revision,
            },
            path,
            cancel,
        }
    }

    /// Starts building the outline of `path` from `snapshot`.
    ///
    /// A different path clears the previous entries immediately, so headings
    /// of one document are never shown under another. The returned task owns
    /// the snapshot and can run on a background executor.
    pub fn begin(&mut self, snapshot: WorkspaceSnapshot, path: WorkspacePath) -> OutlineTask {
        self.generation = self.generation.wrapping_add(1);
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        if self.path.as_ref() != Some(&path) {
            self.entries.clear();
            self.revision = None;
        }
        self.path = Some(path.clone());
        self.phase = OutlinePhase::Loading;
        let cancel = SearchCancel::new();
        self.cancel = Some(cancel.clone());
        OutlineTask {
            generation: self.generation,
            source: OutlineSource::Snapshot(snapshot),
            path,
            cancel,
        }
    }

    /// Cancels any build and forgets the document.
    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        self.path = None;
        self.revision = None;
        self.entries.clear();
        self.phase = OutlinePhase::Idle;
    }

    /// Publishes one worker result.
    ///
    /// `current_revision` must return the live revision of the open document
    /// at `path`, or `None` when it is not open. An outline built from an open
    /// document whose revision moved, or from disk text that has since been
    /// opened, is rejected as stale.
    pub fn publish(
        &mut self,
        run: OutlineRun,
        current_revision: impl Fn(&WorkspacePath) -> Option<Revision>,
    ) -> OutlinePublish {
        if run.generation != self.generation || self.path.as_ref() != Some(&run.path) {
            return OutlinePublish::Stale;
        }
        self.cancel = None;
        if run.cancelled {
            self.phase = OutlinePhase::Cancelled;
            return OutlinePublish::Cancelled;
        }
        let Some(document) = run.document else {
            self.phase =
                OutlinePhase::Failed("document is not readable in this workspace".to_owned());
            return OutlinePublish::Failed;
        };
        let current = current_revision(&run.path);
        let stale = match document.revision() {
            Some(revision) => current != Some(revision),
            None => current.is_some(),
        };
        if stale {
            self.phase = OutlinePhase::Loading;
            return OutlinePublish::Stale;
        }
        self.revision = document.revision();
        self.entries = document.entries().to_vec();
        self.phase = OutlinePhase::Ready;
        OutlinePublish::Applied
    }
}

/// What happened when an outline was published.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutlinePublish {
    /// The entries are now visible.
    Applied,
    /// The result belongs to an older generation, another path, or an open
    /// document that has moved; discard it.
    Stale,
    /// The build was stopped; no entries are shown.
    Cancelled,
    /// The document could not be read from the snapshot.
    Failed,
}

enum OutlineSource {
    Open {
        text: pica_buffer::Rope,
        syntax: pica_markdown::SyntaxTree,
        revision: Revision,
    },
    Snapshot(WorkspaceSnapshot),
}

/// An owned outline build over one immutable workspace snapshot or open CST.
pub struct OutlineTask {
    generation: u64,
    source: OutlineSource,
    path: WorkspacePath,
    cancel: SearchCancel,
}

impl OutlineTask {
    /// The generation this build belongs to.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The document being outlined.
    #[must_use]
    pub fn path(&self) -> &WorkspacePath {
        &self.path
    }

    /// Requests that the scan stop at its next safe boundary.
    #[cfg(test)]
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Whether a stop was requested.
    #[cfg(test)]
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// Extracts the target document's headings on the calling thread.
    ///
    /// For open documents this walks only the active document's shared CST via
    /// `pica_markdown::outline` (`O(headings)`), avoiding a whole-workspace scan.
    /// Disk-only documents fall back to `WorkspaceSnapshot::index_cancellable`.
    #[must_use]
    pub fn run(&self) -> OutlineRun {
        match &self.source {
            OutlineSource::Open {
                text,
                syntax,
                revision,
            } => {
                let cancelled = self.cancel.is_cancelled();
                let document = (!cancelled).then(|| OutlineDocument {
                    revision: Some(*revision),
                    entries: pica_markdown::outline(syntax, text)
                        .into_iter()
                        .map(|item| OutlineEntry {
                            level: item.level,
                            title: item.title,
                            slug: item.slug,
                            range: item.range,
                            target: item.title_range.start,
                        })
                        .collect(),
                });
                OutlineRun {
                    generation: self.generation,
                    path: self.path.clone(),
                    cancelled,
                    document,
                }
            }
            OutlineSource::Snapshot(snapshot) => {
                let index = snapshot.index_cancellable(&self.cancel, |_| {});
                let cancelled = self.cancel.is_cancelled();
                let document = index
                    .as_ref()
                    .and_then(|index| index.document(&self.path))
                    .map(|document| OutlineDocument {
                        revision: document.revision(),
                        entries: document
                            .outline()
                            .iter()
                            .map(|item| OutlineEntry {
                                level: item.level,
                                title: item.title.clone(),
                                slug: item.slug.clone(),
                                range: item.range.clone(),
                                target: item.title_range.start,
                            })
                            .collect(),
                    });
                OutlineRun {
                    generation: self.generation,
                    path: self.path.clone(),
                    cancelled,
                    document: if cancelled { None } else { document },
                }
            }
        }
    }
}

/// The result of one [`OutlineTask::run`].
pub struct OutlineRun {
    /// Generation shared with the originating [`Outline`].
    pub generation: u64,
    /// The document that was outlined.
    pub path: WorkspacePath,
    /// Whether a stop was requested before the index completed.
    pub cancelled: bool,
    /// The headings, or `None` when the document is not readable.
    pub document: Option<OutlineDocument>,
}

/// One document's extracted headings.
pub struct OutlineDocument {
    revision: Option<Revision>,
    entries: Vec<OutlineEntry>,
}

impl OutlineDocument {
    /// The open-document revision these headings describe.
    #[must_use]
    pub fn revision(&self) -> Option<Revision> {
        self.revision
    }

    /// The headings.
    #[must_use]
    pub fn entries(&self) -> &[OutlineEntry] {
        &self.entries
    }
}
