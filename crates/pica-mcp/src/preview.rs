//! Exact, bounded, non-mutating previews of pending Agent proposals.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::error::{ErrorCode, McpError, ToolFailure};
use crate::gate::DocGate;
use crate::proposal::{
    PendingAgentProposal, ProposalAction, ProposalId, ProposalReview, ReviewBase,
};
use crate::revision::RevisionToken;

const MAX_PREVIEW_TEXT: usize = 8 << 10;
const MAX_PREVIEW_HUNKS: usize = 64;
const CURSOR_VERSION: u8 = 1;
const CURSOR_BYTES: usize = 1 + 32 + 3 * size_of::<u64>();

/// Whether the preview is based on the exact text an accepted write will check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewStatus {
    /// The current document still has the proposal's base revision.
    Ready,
    /// The document changed; acceptance will reject this proposal until it is
    /// recreated from a fresh revision. The captured diff remains exact.
    Stale {
        /// The current opaque token, when the document is still open.
        current: Option<RevisionToken>,
    },
    /// No single open-document revision represents this file-level action.
    FileOperation,
}

impl PreviewStatus {
    pub(crate) fn from_revision(
        proposal: &PendingAgentProposal,
        current: Option<RevisionToken>,
    ) -> Self {
        let Some(base) = proposal.action.base_revision() else {
            return Self::FileOperation;
        };
        if current.map(RevisionToken::get) == Some(base) {
            Self::Ready
        } else {
            Self::Stale { current }
        }
    }

    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Stale { .. } => "stale",
            Self::FileOperation => "file_operation",
        }
    }
}

/// A complete lightweight description of a plan, without its diff text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposalManifest {
    /// Identifier shared by local and Live review.
    pub id: ProposalId,
    /// Agent that requested the change.
    pub client: String,
    /// Stable action category.
    pub kind: &'static str,
    /// Every affected path, sorted and deduplicated. A rename includes both
    /// its old and new names and every referencing document.
    pub paths: Vec<String>,
    /// Rename only: visible Markdown files the plan could not scan, so their
    /// links are not updated. Empty for a complete plan.
    pub skipped: Vec<String>,
    /// Number of affected pre-operation documents. Rename source and target
    /// names together identify one file.
    pub file_count: usize,
    /// Number of logical text replacements, before continuation chunking.
    pub edit_count: usize,
    /// Lowercase hexadecimal SHA-256 of the complete plan and exact diff base.
    pub plan_hash: String,
    /// Freshness of the underlying document.
    pub status: PreviewStatus,
}

impl ProposalManifest {
    pub(crate) fn build(proposal: &PendingAgentProposal, current: Option<RevisionToken>) -> Self {
        let mut paths = Vec::new();
        let mut skipped = Vec::new();
        let (kind, file_count, edit_count) = match &proposal.action {
            ProposalAction::Edits { path, edits, .. } => {
                paths.push(path.as_str().to_owned());
                ("edits", 1, edits.len())
            }
            ProposalAction::Create { path, .. } => {
                paths.push(path.as_str().to_owned());
                ("create", 1, 1)
            }
            ProposalAction::Export(action) => {
                paths.push(action.path.as_str().to_owned());
                paths.push(action.output_path.as_str().to_owned());
                ("export", 1, 0)
            }
            ProposalAction::Rename {
                from,
                to,
                references,
            } => {
                paths.push(from.as_str().to_owned());
                paths.push(to.as_str().to_owned());
                let mut files = BTreeSet::from([from.as_str()]);
                let mut edit_count = 0;
                if let Some(plan) = references {
                    skipped.extend(plan.skipped().iter().map(|path| path.as_str().to_owned()));
                    for update in plan.updates() {
                        files.insert(update.path.as_str());
                        paths.push(update.path.as_str().to_owned());
                        edit_count += update.edits.len();
                    }
                }
                ("rename", files.len(), edit_count)
            }
        };
        paths.sort();
        paths.dedup();
        Self {
            id: proposal.id,
            client: proposal.client.clone(),
            kind,
            paths,
            skipped,
            file_count,
            edit_count,
            plan_hash: proposal.review.plan_hash.clone(),
            status: PreviewStatus::from_revision(proposal, current),
        }
    }
}

/// One exact replacement chunk or file-level change to display. Continuation
/// records share an `edit_index`; concatenate each side in offset order across
/// pages to recover the complete before and after strings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewHunk {
    /// Zero-based logical edit index in the manifest's complete plan.
    pub edit_index: usize,
    /// Workspace-relative path in pre-operation coordinates.
    pub path: String,
    /// The start of the original range; zero for file creation.
    pub start: BufferOffset,
    /// Exact original source chunk. Empty for insertion/file creation.
    pub before: String,
    /// Exact replacement or new-file-content chunk.
    pub after: String,
    /// Byte offset of `before` relative to the original range's start.
    pub before_offset: BufferOffset,
    /// Byte offset of `after` relative to the replacement's start.
    pub after_offset: BufferOffset,
    /// Whether this record completes the logical edit's original text.
    pub before_complete: bool,
    /// Whether this record completes the logical edit's replacement.
    pub after_complete: bool,
}

/// One bounded page of a selected proposal's exact diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposalPreviewPage {
    /// The complete lightweight plan manifest.
    pub manifest: ProposalManifest,
    /// At most 64 records, carrying at most 8 KiB of combined before/after text.
    pub hunks: Vec<PreviewHunk>,
    /// Opaque hash-bound position for the next page, or `None` at the end.
    pub next_cursor: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct ReviewReads(HashMap<(u64, ProposalId), ReadPosition>);

#[derive(Debug)]
struct ReadPosition {
    plan_hash: String,
    next_cursor: Option<String>,
}

impl ReviewReads {
    pub(crate) fn observe(
        &mut self,
        session: u64,
        page: &ProposalPreviewPage,
        cursor: Option<&str>,
    ) {
        let key = (session, page.manifest.id);
        let plan_hash = &page.manifest.plan_hash;
        if self.is_complete(session, page.manifest.id, plan_hash) {
            return;
        }
        let follows_previous = self.0.get(&key).is_some_and(|position| {
            position.plan_hash == *plan_hash && position.next_cursor.as_deref() == cursor
        });
        if cursor.is_none() || follows_previous {
            self.0.insert(
                key,
                ReadPosition {
                    plan_hash: plan_hash.clone(),
                    next_cursor: page.next_cursor.clone(),
                },
            );
        }
    }

    pub(crate) fn is_complete(&self, session: u64, id: ProposalId, plan_hash: &str) -> bool {
        self.0.get(&(session, id)).is_some_and(|position| {
            position.plan_hash == plan_hash && position.next_cursor.is_none()
        })
    }

    pub(crate) fn finish(&mut self, id: ProposalId) {
        self.0.retain(|(_, proposal), _| *proposal != id);
    }

    pub(crate) fn disconnect(&mut self, session: u64) {
        self.0.retain(|(owner, _), _| *owner != session);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct StreamPosition {
    edit_index: usize,
    before_offset: usize,
    after_offset: usize,
}

struct LogicalEdit<'a> {
    path: &'a str,
    before: Option<(&'a Rope, Range<BufferOffset>)>,
    after: &'a str,
}

impl LogicalEdit<'_> {
    fn start(&self) -> BufferOffset {
        self.before
            .as_ref()
            .map_or(BufferOffset::ZERO, |(_, range)| range.start)
    }

    fn before_len(&self) -> usize {
        self.before
            .as_ref()
            .map_or(0, |(_, range)| BufferOffset::range_len(range))
    }

    fn valid_position(&self, position: StreamPosition) -> bool {
        if position.before_offset > self.before_len()
            || position.after_offset > self.after.len()
            || !self.after.is_char_boundary(position.after_offset)
        {
            return false;
        }
        self.before
            .as_ref()
            .is_none_or(|(text, range)| text.is_char_boundary(range.start + position.before_offset))
    }
}

impl ProposalPreviewPage {
    pub(crate) fn to_value(&self, proposal: &PendingAgentProposal) -> Value {
        let manifest = &self.manifest;
        let hunks = self
            .hunks
            .iter()
            .map(|hunk| {
                json!({
                    "edit_index": hunk.edit_index,
                    "path": hunk.path,
                    "start": hunk.start.get(),
                    "before": hunk.before,
                    "after": hunk.after,
                    "before_offset": hunk.before_offset.get(),
                    "after_offset": hunk.after_offset.get(),
                    "before_complete": hunk.before_complete,
                    "after_complete": hunk.after_complete,
                })
            })
            .collect::<Vec<_>>();
        json!({
            "proposal_id": manifest.id.get(),
            "author": manifest.client,
            "author_principal": proposal.owner.principal,
            "action": proposal.action.review_details(),
            "manifest": {
                "paths": manifest.paths,
                "skipped": manifest.skipped,
                "file_count": manifest.file_count,
                "edit_count": manifest.edit_count,
                "freshness": manifest.status.as_str(),
            },
            "plan_hash": manifest.plan_hash,
            "base_revisions": proposal.review.base_revisions,
            "hunks": hunks,
            "next_cursor": self.next_cursor,
        })
    }

    pub(crate) fn build(
        proposal: &PendingAgentProposal,
        current: Option<RevisionToken>,
        cursor: Option<&str>,
    ) -> Result<Self, McpError> {
        let manifest = ProposalManifest::build(proposal, current);
        let mut position = match cursor {
            Some(cursor) => decode_cursor(cursor, &manifest.plan_hash)
                .ok_or(McpError::PreviewCursorMismatch(proposal.id))?,
            None => StreamPosition::default(),
        };
        validate_position(proposal, &manifest, position)?;

        let mut hunks = Vec::new();
        let mut text_bytes = 0;
        while position.edit_index < manifest.edit_count
            && hunks.len() < MAX_PREVIEW_HUNKS
            && text_bytes < MAX_PREVIEW_TEXT
        {
            let edit = logical_edit(proposal, position.edit_index)
                .ok_or(McpError::ReviewUnavailable(proposal.id))?;
            let budget = MAX_PREVIEW_TEXT - text_bytes;
            let Some((hunk, next)) = continuation_chunk(&edit, position, budget) else {
                // Fewer than four unused bytes may not fit the next UTF-8
                // scalar. Continue on a fresh page rather than splitting it.
                break;
            };
            text_bytes += hunk.before.len() + hunk.after.len();
            hunks.push(hunk);
            position = next;
        }
        let next_cursor = if position.edit_index < manifest.edit_count {
            Some(
                encode_cursor(&manifest.plan_hash, position)
                    .ok_or(McpError::ReviewUnavailable(proposal.id))?,
            )
        } else {
            None
        };
        Ok(Self {
            manifest,
            hunks,
            next_cursor,
        })
    }
}

impl ProposalReview {
    /// Captures an exact review base only for `review_required` submissions.
    pub(crate) fn capture(
        gate: &mut DocGate<'_>,
        action: &ProposalAction,
    ) -> Result<Self, ToolFailure> {
        let mut base_revisions = std::collections::BTreeMap::new();
        let base = match action {
            ProposalAction::Edits {
                path,
                base_revision,
                edits,
            } => {
                let id = gate.workspace.find_open(path).ok_or_else(|| {
                    unavailable("the edited document is no longer open for exact capture")
                })?;
                let (revision, text) = {
                    let document = gate.workspace.document(id).ok_or_else(|| {
                        unavailable("the edited document vanished during exact capture")
                    })?;
                    (document.revision(), document.text().clone())
                };
                let current = gate.ledger.token(id, revision);
                if current != *base_revision {
                    return Err(unavailable(
                        "the edited document revision changed during exact capture",
                    ));
                }
                text.validate_edits(edits)
                    .map_err(|_| unavailable("the edits do not match their captured source"))?;
                base_revisions.insert(path.as_str().to_owned(), current.get());
                ReviewBase::Edits(text)
            }
            ProposalAction::Create { .. } => ReviewBase::FileOperation,
            ProposalAction::Export(action) => {
                let id = gate.workspace.find_open(&action.path).ok_or_else(|| {
                    unavailable("the export source is no longer open for exact capture")
                })?;
                let revision = gate
                    .workspace
                    .document(id)
                    .ok_or_else(|| unavailable("the export source vanished during capture"))?
                    .revision();
                if gate.ledger.token(id, revision) != action.base_revision {
                    return Err(unavailable(
                        "the export source revision changed during exact capture",
                    ));
                }
                base_revisions.insert(action.path.as_str().to_owned(), action.base_revision.get());
                ReviewBase::FileOperation
            }
            ProposalAction::Rename { references, .. } => {
                if let Some(plan) = references {
                    for update in plan.updates() {
                        if let Some((id, revision)) = update.document_revision() {
                            let token = gate.ledger.token(id, revision);
                            base_revisions.insert(update.path.as_str().to_owned(), token.get());
                        }
                        update
                            .original_text()
                            .validate_edits(&update.edits)
                            .map_err(|_| {
                                unavailable("a rename edit does not match its captured source")
                            })?;
                    }
                }
                ReviewBase::FileOperation
            }
        };
        let plan_hash = hash_plan(action, &base)?;
        Ok(Self {
            plan_hash,
            base_revisions,
            base,
        })
    }
}

fn unavailable(message: &'static str) -> ToolFailure {
    ToolFailure::new(ErrorCode::ReviewUnavailable, message)
}

fn validate_position(
    proposal: &PendingAgentProposal,
    manifest: &ProposalManifest,
    position: StreamPosition,
) -> Result<(), McpError> {
    if position.edit_index == manifest.edit_count {
        if position.before_offset == 0 && position.after_offset == 0 {
            return Ok(());
        }
        return Err(McpError::PreviewCursorMismatch(proposal.id));
    }
    if position.edit_index > manifest.edit_count {
        return Err(McpError::PreviewCursorMismatch(proposal.id));
    }
    let edit = logical_edit(proposal, position.edit_index)
        .ok_or(McpError::ReviewUnavailable(proposal.id))?;
    if edit.valid_position(position) {
        Ok(())
    } else {
        Err(McpError::PreviewCursorMismatch(proposal.id))
    }
}

fn logical_edit(proposal: &PendingAgentProposal, index: usize) -> Option<LogicalEdit<'_>> {
    match &proposal.action {
        ProposalAction::Edits { path, edits, .. } => {
            let edit = edits.get(index)?;
            let ReviewBase::Edits(text) = &proposal.review.base else {
                return None;
            };
            Some(LogicalEdit {
                path: path.as_str(),
                before: Some((text, edit.range.clone())),
                after: &edit.replacement,
            })
        }
        ProposalAction::Create { path, content } if index == 0 => Some(LogicalEdit {
            path: path.as_str(),
            before: None,
            after: content,
        }),
        ProposalAction::Create { .. } => None,
        ProposalAction::Export(_) => None,
        ProposalAction::Rename { references, .. } => {
            let plan = references.as_ref()?;
            let mut remaining = index;
            for update in plan.updates() {
                if let Some(edit) = update.edits.get(remaining) {
                    return Some(LogicalEdit {
                        path: update.path.as_str(),
                        before: Some((update.original_text(), edit.range.clone())),
                        after: &edit.replacement,
                    });
                }
                remaining = remaining.checked_sub(update.edits.len())?;
            }
            None
        }
    }
}

fn continuation_chunk(
    edit: &LogicalEdit<'_>,
    position: StreamPosition,
    budget: usize,
) -> Option<(PreviewHunk, StreamPosition)> {
    let before_len = edit.before_len();
    let before = edit
        .before
        .as_ref()
        .map_or_else(String::new, |(text, range)| {
            rope_prefix(text, range, position.before_offset, budget)
        });
    let after = string_prefix(
        edit.after,
        position.after_offset,
        budget.saturating_sub(before.len()),
    );
    let before_done = position.before_offset + before.len() == before_len;
    let after_done = position.after_offset + after.len() == edit.after.len();
    if before.is_empty() && after.is_empty() && (!before_done || !after_done) {
        return None;
    }

    let hunk = PreviewHunk {
        edit_index: position.edit_index,
        path: edit.path.to_owned(),
        start: edit.start(),
        before_offset: BufferOffset::new(position.before_offset),
        after_offset: BufferOffset::new(position.after_offset),
        before,
        after,
        before_complete: before_done,
        after_complete: after_done,
    };
    let next = if before_done && after_done {
        StreamPosition {
            edit_index: position.edit_index + 1,
            before_offset: 0,
            after_offset: 0,
        }
    } else {
        StreamPosition {
            edit_index: position.edit_index,
            before_offset: position.before_offset + hunk.before.len(),
            after_offset: position.after_offset + hunk.after.len(),
        }
    };
    Some((hunk, next))
}

fn rope_prefix(text: &Rope, range: &Range<BufferOffset>, offset: usize, budget: usize) -> String {
    let length = BufferOffset::range_len(range);
    if offset == length || budget == 0 {
        return String::new();
    }
    let start = range.start + offset;
    let mut size = budget.min(length - offset);
    while size > 0 && !text.is_char_boundary(start + size) {
        size -= 1;
    }
    text.slice(start..start + size).into_owned()
}

fn string_prefix(text: &str, offset: usize, budget: usize) -> String {
    if offset == text.len() || budget == 0 {
        return String::new();
    }
    let mut size = budget.min(text.len() - offset);
    while size > 0 && !text.is_char_boundary(offset + size) {
        size -= 1;
    }
    text.get(offset..offset + size)
        .unwrap_or_default()
        .to_owned()
}

fn hash_plan(action: &ProposalAction, base: &ReviewBase) -> Result<String, ToolFailure> {
    let mut hash = Sha256::new();
    hash.update(b"pica/agent-review-plan/v2\0");
    match action {
        ProposalAction::Edits {
            path,
            base_revision,
            edits,
        } => {
            let ReviewBase::Edits(text) = base else {
                return Err(unavailable("the exact edit source was not captured"));
            };
            text.validate_edits(edits)
                .map_err(|_| unavailable("the edits do not match their captured source"))?;
            hash.update(b"edits\0");
            hash_bytes(&mut hash, path.as_str().as_bytes());
            hash_u64(&mut hash, base_revision.get());
            hash_u64(&mut hash, edits.len() as u64);
            for edit in edits {
                hash_edit(&mut hash, text, edit);
            }
        }
        ProposalAction::Create { path, content } => {
            hash.update(b"create\0");
            hash_bytes(&mut hash, path.as_str().as_bytes());
            hash_bytes(&mut hash, content.as_bytes());
        }
        ProposalAction::Export(action) => {
            hash.update(b"export\0");
            hash_bytes(&mut hash, action.path.as_str().as_bytes());
            hash_u64(&mut hash, action.base_revision.get());
            hash_bytes(&mut hash, action.output_path.as_str().as_bytes());
            hash_bytes(&mut hash, action.format.as_pandoc_writer().as_bytes());
            hash.update([match action.theme {
                pica_export::ExportTheme::Light => 0,
                pica_export::ExportTheme::Dark => 1,
            }]);
            hash.update([u8::from(action.expected_output_fingerprint.is_some())]);
            if let Some(fingerprint) = &action.expected_output_fingerprint {
                hash_bytes(&mut hash, fingerprint.as_bytes());
            }
        }
        ProposalAction::Rename {
            from,
            to,
            references,
        } => {
            hash.update(b"rename\0");
            hash_bytes(&mut hash, from.as_str().as_bytes());
            hash_bytes(&mut hash, to.as_str().as_bytes());
            hash.update([u8::from(references.is_some())]);
            if let Some(plan) = references {
                hash.update([
                    u8::from(plan.is_resumed()),
                    u8::from(plan.incomplete_allowed()),
                ]);
                hash_u64(&mut hash, plan.skipped().len() as u64);
                for skipped in plan.skipped() {
                    hash_bytes(&mut hash, skipped.as_str().as_bytes());
                }
                hash_u64(&mut hash, plan.updates().len() as u64);
                for update in plan.updates() {
                    let text = update.original_text();
                    text.validate_edits(&update.edits).map_err(|_| {
                        unavailable("a rename edit does not match its captured source")
                    })?;
                    hash_bytes(&mut hash, update.path.as_str().as_bytes());
                    hash.update([u8::from(update.revision.is_some())]);
                    if let Some(revision) = update.revision {
                        hash_u64(&mut hash, revision.get());
                    }
                    if let Some(bytes) = update.original_disk_bytes() {
                        hash_bytes(&mut hash, bytes);
                    } else {
                        hash_u64(&mut hash, text.len() as u64);
                        for chunk in text.chunks() {
                            hash.update(chunk.as_bytes());
                        }
                    }
                    hash_u64(&mut hash, update.edits.len() as u64);
                    for edit in &update.edits {
                        hash_edit(&mut hash, text, edit);
                    }
                }
            }
        }
    }
    Ok(hex_encode(&hash.finalize()))
}

fn hash_edit(hash: &mut Sha256, text: &Rope, edit: &pica_buffer::TextEdit) {
    hash_u64(hash, edit.range.start.get() as u64);
    hash_u64(hash, edit.range.end.get() as u64);
    hash_u64(hash, BufferOffset::range_len(&edit.range) as u64);
    for chunk in text.chunks_in_range(edit.range.clone()) {
        hash.update(chunk.as_bytes());
    }
    hash_bytes(hash, edit.replacement.as_bytes());
}

fn hash_bytes(hash: &mut Sha256, bytes: &[u8]) {
    hash_u64(hash, bytes.len() as u64);
    hash.update(bytes);
}

fn hash_u64(hash: &mut Sha256, value: u64) {
    hash.update(value.to_be_bytes());
}

fn encode_cursor(plan_hash: &str, position: StreamPosition) -> Option<String> {
    let plan_hash = hex_decode(plan_hash)?;
    if plan_hash.len() != 32 {
        return None;
    }
    let mut bytes = Vec::with_capacity(CURSOR_BYTES);
    bytes.push(CURSOR_VERSION);
    bytes.extend(plan_hash);
    for value in [
        u64::try_from(position.edit_index).ok()?,
        u64::try_from(position.before_offset).ok()?,
        u64::try_from(position.after_offset).ok()?,
    ] {
        bytes.extend(value.to_be_bytes());
    }
    Some(hex_encode(&bytes))
}

fn decode_cursor(cursor: &str, plan_hash: &str) -> Option<StreamPosition> {
    if cursor.len() != CURSOR_BYTES * 2 {
        return None;
    }
    let bytes = hex_decode(cursor)?;
    let expected_hash = hex_decode(plan_hash)?;
    if bytes.len() != CURSOR_BYTES
        || bytes[0] != CURSOR_VERSION
        || bytes.get(1..33)? != expected_hash
    {
        return None;
    }
    let read = |at: usize| -> Option<usize> {
        let raw: [u8; 8] = bytes.get(at..at + 8)?.try_into().ok()?;
        usize::try_from(u64::from_be_bytes(raw)).ok()
    };
    Some(StreamPosition {
        edit_index: read(33)?,
        before_offset: read(41)?,
        after_offset: read(49)?,
    })
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        encoded.push(char::from(HEX[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    encoded
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Some((hex_nibble(pair[0])? << 4) | hex_nibble(pair[1])?))
        .collect()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use pica_buffer::{BufferOffset, Rope, TextEdit};

    use super::*;
    use crate::proposal::ProposalReview;

    fn proposal(base_revision: RevisionToken, source: &Rope) -> PendingAgentProposal {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("doc.md"), "placeholder").expect("write");
        let workspace = pica_workspace::WorkspaceSession::open(
            dir.path(),
            pica_workspace::WorkspaceConfig::default(),
        )
        .expect("workspace");
        let action = ProposalAction::Edits {
            path: workspace.resolve("doc.md").expect("resolve"),
            base_revision,
            edits: vec![TextEdit::replace(
                BufferOffset::new(6)..BufferOffset::new(18),
                "世界👋".to_owned(),
            )],
        };
        let base = ReviewBase::Edits(source.clone());
        let plan_hash = hash_plan(&action, &base).expect("hash");
        PendingAgentProposal {
            owner: crate::identity::ProposalOwner::default(),
            id: ProposalId::new(0),
            client: "test-agent".to_owned(),
            action,
            review: ProposalReview {
                plan_hash,
                base_revisions: std::collections::BTreeMap::new(),
                base,
            },
        }
    }

    #[test]
    fn ready_and_stale_pages_share_the_exact_immutable_source_and_hash() {
        let source = Rope::from("hello 中文🙂\r\n");
        let proposal = proposal(RevisionToken::new(1), &source);
        let page = ProposalPreviewPage::build(&proposal, Some(RevisionToken::new(1)), None)
            .expect("ready page");
        assert_eq!(page.manifest.status, PreviewStatus::Ready);
        assert_eq!(page.hunks[0].before, "中文🙂\r\n");
        assert_eq!(page.hunks[0].after, "世界👋");
        assert_eq!(source.to_string(), "hello 中文🙂\r\n");

        let stale = ProposalPreviewPage::build(&proposal, Some(RevisionToken::new(999)), None)
            .expect("stale page");
        assert!(matches!(stale.manifest.status, PreviewStatus::Stale { .. }));
        assert_eq!(stale.hunks, page.hunks);
        assert_eq!(stale.manifest.plan_hash, page.manifest.plan_hash);
    }

    #[test]
    fn continuation_chunks_never_split_utf8_or_exceed_either_page_bound() {
        let source = Rope::from("x");
        let replacement = "中🙂e\u{301}\r\n".repeat(3000);
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("doc.md"), "x").expect("write");
        let workspace = pica_workspace::WorkspaceSession::open(
            dir.path(),
            pica_workspace::WorkspaceConfig::default(),
        )
        .expect("workspace");
        let action = ProposalAction::Edits {
            path: workspace.resolve("doc.md").expect("resolve"),
            base_revision: RevisionToken::new(1),
            edits: vec![TextEdit::replace(
                BufferOffset::ZERO..BufferOffset::new(1),
                replacement.clone(),
            )],
        };
        let base = ReviewBase::Edits(source);
        let plan_hash = hash_plan(&action, &base).expect("hash");
        let proposal = PendingAgentProposal {
            owner: crate::identity::ProposalOwner::default(),
            id: ProposalId::new(0),
            client: "test".to_owned(),
            action,
            review: ProposalReview {
                plan_hash,
                base_revisions: std::collections::BTreeMap::new(),
                base,
            },
        };
        let mut cursor = None;
        let mut assembled = String::new();
        let mut pages = 0;
        loop {
            let page = ProposalPreviewPage::build(
                &proposal,
                Some(RevisionToken::new(1)),
                cursor.as_deref(),
            )
            .expect("page");
            assert!(page.hunks.len() <= MAX_PREVIEW_HUNKS);
            assert!(
                page.hunks
                    .iter()
                    .map(|hunk| hunk.before.len() + hunk.after.len())
                    .sum::<usize>()
                    <= MAX_PREVIEW_TEXT
            );
            for hunk in page.hunks {
                assembled.push_str(&hunk.after);
            }
            pages += 1;
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert!(pages > 2);
        assert_eq!(assembled, replacement);
    }

    #[test]
    fn exact_capture_fails_closed_when_the_source_is_not_open() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("doc.md"), "x").expect("write");
        let mut workspace = pica_workspace::WorkspaceSession::open(
            dir.path(),
            pica_workspace::WorkspaceConfig::default(),
        )
        .expect("workspace");
        let action = ProposalAction::Edits {
            path: workspace.resolve("doc.md").expect("resolve"),
            base_revision: RevisionToken::new(1),
            edits: Vec::new(),
        };
        let mut ledger = crate::revision::RevisionLedger::default();
        let mut cache = crate::cache::DocumentCache::default();
        let export = pica_export::BundledEnvironment::installed();
        let mut gate = DocGate {
            workspace: &mut workspace,
            ledger: &mut ledger,
            cache: &mut cache,
            export: &export,
        };
        let error = ProposalReview::capture(&mut gate, &action).unwrap_err();
        assert_eq!(error.code, ErrorCode::ReviewUnavailable);
        assert_eq!(error.code.as_str(), "REVIEW_UNAVAILABLE");
    }
}
