//! Transient, event-driven Agent edit decorations.
//!
//! The decorations never become cursors or presence. Each range is tracked by
//! the shared document session so later user/Agent transactions and history
//! operations move it with the same coordinate mapping as every pane.

use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::{App, Context};
use pica_buffer::{BufferOffset, Selection, SelectionSet};
use pica_editor::TrackId;
use pica_mcp::AgentChange;

use super::{DirtyFlags, EditorView};

/// How long an Agent edit remains highlighted without changing document state.
pub(crate) const AGENT_DECORATION_TTL: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub(crate) struct AgentDecoration {
    pub track: TrackId,
    pub client: String,
    pub expires_at: Instant,
}

/// A read-only snapshot of one live decoration for status and regression tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentDecorationSnapshot {
    /// The real MCP client display name (or the review client for hunk reveal).
    pub client: String,
    /// The range after all transactions committed so far.
    pub range: Range<BufferOffset>,
}

impl EditorView {
    pub(super) fn show_agent_activity(&mut self, activity: &AgentChange, cx: &mut Context<Self>) {
        if !crate::shell::desktop_plugins::AGENT_REVIEW.enabled(cx) {
            return;
        }
        let Some(client) = activity.client() else {
            return;
        };
        self.add_agent_decorations(
            client,
            activity.edits.iter().map(|edit| edit.after.clone()),
            cx,
        );
    }

    /// Highlights a review hunk after the workbench opened its exact path.
    /// This is a navigation aid, not a persistent Agent selection.
    pub fn highlight_review_range(
        &mut self,
        client: &str,
        range: Range<BufferOffset>,
        cx: &mut Context<Self>,
    ) {
        if crate::shell::desktop_plugins::AGENT_REVIEW.enabled(cx) {
            self.add_agent_decorations(client, std::iter::once(range), cx);
        }
    }

    fn add_agent_decorations(
        &mut self,
        client: &str,
        ranges: impl IntoIterator<Item = Range<BufferOffset>>,
        cx: &mut Context<Self>,
    ) {
        let ranges: Vec<_> = ranges.into_iter().collect();
        if ranges.is_empty() {
            return;
        }
        let (doc, now) = (self.doc, Instant::now());
        let tracks = self.model.update(cx, |model, _| {
            model
                .configure_document(doc, |document| {
                    ranges
                        .into_iter()
                        .map(|range| {
                            document
                                .track(SelectionSet::single(Selection::new(range.start, range.end)))
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        });
        if tracks.is_empty() {
            return;
        }
        self.agent_decorations
            .extend(tracks.into_iter().map(|track| AgentDecoration {
                track,
                client: client.to_owned(),
                expires_at: now + AGENT_DECORATION_TTL,
            }));
        self.invalidate(DirtyFlags::DECORATIONS, cx);
    }

    /// Current mapped ranges, in creation order. Missing tracks (for example
    /// after an unrelated whole-document disk replacement) are omitted.
    #[must_use]
    pub fn agent_decorations(&self, cx: &App) -> Vec<AgentDecorationSnapshot> {
        let Some(document) = self.model.read(cx).document(self.doc) else {
            return Vec::new();
        };
        self.agent_decorations
            .iter()
            .filter_map(|decoration| {
                let range = document.tracked(decoration.track)?.primary().range();
                Some(AgentDecorationSnapshot {
                    client: decoration.client.clone(),
                    range,
                })
            })
            .collect()
    }

    /// Track identities used to verify that releasing a view releases its
    /// decorations from the shared document session.
    #[doc(hidden)]
    #[must_use]
    pub fn agent_decoration_tracks(&self) -> Vec<TrackId> {
        self.agent_decorations
            .iter()
            .map(|decoration| decoration.track)
            .collect()
    }

    /// Expires decorations at an explicit instant. This deterministic seam is
    /// also useful to hosts that already own a frame clock.
    #[doc(hidden)]
    pub fn expire_agent_decorations_at(&mut self, now: Instant, cx: &mut Context<Self>) -> bool {
        let expired: Vec<_> = self
            .agent_decorations
            .iter()
            .filter(|decoration| decoration.expires_at <= now)
            .map(|decoration| decoration.track)
            .collect();
        if expired.is_empty() {
            return false;
        }
        self.agent_decorations
            .retain(|decoration| decoration.expires_at > now);
        self.untrack(expired, cx);
        self.invalidate(DirtyFlags::DECORATIONS, cx);
        true
    }

    pub(super) fn expire_agent_decorations(&mut self, cx: &mut Context<Self>) {
        self.expire_agent_decorations_at(Instant::now(), cx);
    }

    pub(super) fn clear_agent_decorations(&mut self, cx: &mut Context<Self>) {
        if self.agent_decorations.is_empty() {
            return;
        }
        let tracks = self
            .agent_decorations
            .drain(..)
            .map(|decoration| decoration.track)
            .collect();
        self.untrack(tracks, cx);
        self.invalidate(DirtyFlags::DECORATIONS, cx);
    }

    fn untrack(&mut self, tracks: Vec<TrackId>, cx: &mut Context<Self>) {
        let doc = self.doc;
        self.model.update(cx, |model, _| {
            model.configure_document(doc, |document| {
                for track in tracks {
                    document.untrack(track);
                }
            });
        });
    }

    pub(super) fn release_agent_decorations(&mut self, cx: &mut App) {
        let tracks: Vec<_> = self
            .agent_decorations
            .drain(..)
            .map(|decoration| decoration.track)
            .collect();
        if tracks.is_empty() {
            return;
        }
        let doc = self.doc;
        self.model.update(cx, |model, _| {
            model.configure_document(doc, |document| {
                for track in tracks {
                    document.untrack(track);
                }
            });
        });
    }
}
