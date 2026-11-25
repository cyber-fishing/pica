//! Bounded, non-mutating previews of pending Agent proposals.

use pica_buffer::{BufferOffset, Rope, TextSource};

use crate::proposal::{PendingAgentProposal, ProposalAction, ProposalId};
use crate::revision::RevisionToken;

const MAX_PREVIEW_TEXT: usize = 8 << 10;
const MAX_PREVIEW_HUNKS: usize = 64;

/// Whether the preview is based on the exact text an accepted write will check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewStatus {
    /// The current document still has the proposal's base revision.
    Ready,
    /// The document changed; acceptance will reject this proposal until it is
    /// recreated from a fresh revision.
    Stale {
        /// The current opaque token, when the document is still open.
        current: Option<RevisionToken>,
    },
    /// No exact base text is available for this file-only action.
    FileOperation,
}

/// One exact replacement or file-level change to display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewHunk {
    /// Workspace-relative path.
    pub path: String,
    /// The start of the original range; zero for file creation and renames.
    pub start: BufferOffset,
    /// Bounded original source text. Empty for stale previews when the base is
    /// unavailable, and for insertion/file creation.
    pub before: String,
    /// Bounded replacement or new file content.
    pub after: String,
}

/// Everything the review surface needs for one pending proposal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposalPreview {
    /// Human-only proposal id.
    pub id: ProposalId,
    /// Agent that requested the change.
    pub client: String,
    /// Stable action category.
    pub kind: &'static str,
    /// Every explicitly affected path, including rename reference updates.
    pub paths: Vec<String>,
    /// Bounded text/file diff rows.
    pub hunks: Vec<PreviewHunk>,
    /// Freshness of the underlying document.
    pub status: PreviewStatus,
}

impl ProposalPreview {
    /// Builds a preview without committing or dirtying the real document.
    /// `base` is the current text and opaque token when the edited document is
    /// open. A mismatch produces a stale preview, never edits against stale
    /// offsets.
    #[must_use]
    pub fn build(proposal: &PendingAgentProposal, base: Option<(&Rope, RevisionToken)>) -> Self {
        let mut paths = Vec::new();
        let mut hunks = Vec::new();
        let (kind, status) = match &proposal.action {
            ProposalAction::Edits {
                path,
                base_revision,
                edits,
            } => {
                paths.push(path.as_str().to_owned());
                let current = base.map(|(_, token)| token);
                let ready = current == Some(*base_revision);
                if let Some((text, _)) = base.filter(|_| ready) {
                    for edit in edits.iter().take(MAX_PREVIEW_HUNKS) {
                        hunks.push(PreviewHunk {
                            path: path.as_str().to_owned(),
                            start: edit.range.start,
                            before: bounded(text.slice(edit.range.clone()).as_ref()),
                            after: bounded(&edit.replacement),
                        });
                    }
                } else {
                    for edit in edits.iter().take(MAX_PREVIEW_HUNKS) {
                        hunks.push(PreviewHunk {
                            path: path.as_str().to_owned(),
                            start: edit.range.start,
                            before: String::new(),
                            after: bounded(&edit.replacement),
                        });
                    }
                }
                (
                    "edits",
                    if ready {
                        PreviewStatus::Ready
                    } else {
                        PreviewStatus::Stale { current }
                    },
                )
            }
            ProposalAction::Create { path, content } => {
                paths.push(path.as_str().to_owned());
                hunks.push(PreviewHunk {
                    path: path.as_str().to_owned(),
                    start: BufferOffset::ZERO,
                    before: String::new(),
                    after: bounded(content),
                });
                ("create", PreviewStatus::FileOperation)
            }
            ProposalAction::Rename {
                from,
                to,
                references,
            } => {
                paths.push(from.as_str().to_owned());
                paths.push(to.as_str().to_owned());
                if let Some(plan) = references {
                    for update in plan.updates().iter().take(MAX_PREVIEW_HUNKS) {
                        paths.push(update.path.as_str().to_owned());
                        for edit in &update.edits {
                            hunks.push(PreviewHunk {
                                path: update.path.as_str().to_owned(),
                                start: edit.range.start,
                                before: String::new(),
                                after: bounded(&edit.replacement),
                            });
                        }
                    }
                }
                paths.sort();
                paths.dedup();
                ("rename", PreviewStatus::FileOperation)
            }
        };
        Self {
            id: proposal.id,
            client: proposal.client.clone(),
            kind,
            paths,
            hunks,
            status,
        }
    }
}

fn bounded(text: &str) -> String {
    if text.len() <= MAX_PREVIEW_TEXT {
        return text.to_owned();
    }
    let mut end = MAX_PREVIEW_TEXT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n… [preview truncated]", &text[..end])
}

#[cfg(test)]
mod tests {
    use pica_buffer::{BufferOffset, Rope, TextEdit};

    use super::*;

    fn proposal(base_revision: RevisionToken) -> PendingAgentProposal {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("doc.md"), "hello 中文🙂\r\n").expect("write");
        let workspace = pica_workspace::WorkspaceSession::open(
            dir.path(),
            pica_workspace::WorkspaceConfig::default(),
        )
        .expect("workspace");
        PendingAgentProposal {
            id: ProposalId::new(0),
            client: "test-agent".to_owned(),
            action: ProposalAction::Edits {
                path: workspace.resolve("doc.md").expect("resolve"),
                base_revision,
                edits: vec![TextEdit::replace(
                    BufferOffset::new(6)..BufferOffset::new(18),
                    "世界👋".to_owned(),
                )],
            },
        }
    }

    #[test]
    fn ready_and_stale_previews_never_mutate_the_source_rope() {
        let source = Rope::from("hello 中文🙂\r\n");
        let proposal = proposal(RevisionToken::new(1));
        let ProposalAction::Edits { base_revision, .. } = proposal.action else {
            unreachable!();
        };
        let preview = ProposalPreview::build(&proposal, Some((&source, base_revision)));
        assert_eq!(preview.status, PreviewStatus::Ready);
        assert_eq!(preview.hunks[0].before, "中文🙂\r\n");
        assert_eq!(preview.hunks[0].after, "世界👋");
        assert_eq!(source.to_string(), "hello 中文🙂\r\n");
        let stale = ProposalPreview::build(&proposal, Some((&source, RevisionToken::new(999))));
        assert!(matches!(stale.status, PreviewStatus::Stale { .. }));
        assert!(stale.hunks[0].before.is_empty());
    }
}
