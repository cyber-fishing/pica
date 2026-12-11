//! Verified space-padding quick-fix synthesis for `VMD006` CJK-adjacent
//! emphasis delimiter diagnostics.
//!
//! The fix inserts a space beside the delimiter, on the side that unblocks it:
//! after a run that cannot close, before one that cannot open. Which spaces
//! are needed is verified rather than predicted, because padding one run of a
//! chain can leave the others pairing across it. The original and padded
//! actual sources from the incremental parser's clean-restart block through
//! the owning block must also have the same block-node shape after inserted
//! spaces are mapped away: an inline-only check would miss a space that turns
//! `<div*（x*` into an HTML block, while parsing prefix-stripped virtual text
//! would lose quote tab stops and heading markers. Starting at the owning
//! block alone could also lose open-paragraph context or mistake a later BOM
//! for a document-start BOM. A fix is offered only when resolving the padded
//! text under the document's own dialect
//!
//! * resolves every emphasis that this delimiter is what blocks, and so uses
//!   the delimiter as the amendments use it,
//! * produces no node the amendments do not produce,
//! * changes nothing but emphasis, and
//! * keeps every emphasis the document already reads the amended way.
//!
//! Three candidates are tried in order: the delimiter's own space; the spaces
//! of the delimiter and of the delimiters it shares an emphasis with; and the
//! spaces of every reported delimiter of the content. Every candidate touches
//! the delimiter it is offered for, so a fix always removes its own
//! diagnostic; it resolves what that delimiter blocks, not necessarily every
//! emphasis of the content: an emphasis blocked by another delimiter keeps
//! that delimiter's diagnostic. When no candidate passes, the diagnostic
//! carries no fix rather than an edit that would make the document read worse.

use pica_buffer::{BufferOffset, TextEdit, TextSource};

use super::super::facts::Ctx;
use super::{Content, Run};
use crate::dialect::DialectFlags;
use crate::green::{GreenChild, GreenNode, NodeFlags};
use crate::inline::parse_inline;
use crate::lexer::tokenize;
use crate::red::RedNode;
use crate::refs::ReferenceIndex;
use crate::syntax_kind::SyntaxKind;
use crate::tree::SyntaxTree;

/// How much inline text the fix verification may resolve for one inline
/// content before it stops trying per-delimiter candidates. Verification
/// re-resolves the content's text, so a block with thousands of blocked
/// delimiters would otherwise cost a quadratic number of bytes. A joint
/// candidate of at most [`MAX_FIX_EDITS`] is verified once regardless of this
/// byte budget, so the bound only costs precision.
const VERIFY_BUDGET: usize = 1 << 20;

/// Total source bytes that VMD006 may reparse as clean-restart verification
/// spans while verifying fixes for one original top-level block. A span starts
/// at the most recent clean block, so it can retain open-paragraph context.
/// The budget is shared by every inline content in the owning block, so a
/// large list cannot reparse its whole source once per item. Unlike
/// [`VERIFY_BUDGET`], this also bounds collection and traversal of the
/// original block shape from the existing tree; both begin only after the
/// charge succeeds.
pub(in crate::diagnostics) const BLOCK_VERIFY_BUDGET: usize = 16 << 20;

/// Maximum number of insertions carried by one quick fix. In particular, the
/// joint candidate must not copy a paragraph-sized edit vector into every
/// diagnostic: that would make both the actions and every cache clone
/// quadratic. Longer candidates are withheld; independent local fixes remain.
const MAX_FIX_EDITS: usize = 64;

/// The kinds whose `OpenDelim` and `CloseDelim` children are emphasis
/// delimiters.
const FORMATTING: [SyntaxKind; 6] = [
    SyntaxKind::Emphasis,
    SyntaxKind::Strong,
    SyntaxKind::Strikethrough,
    SyntaxKind::Highlight,
    SyntaxKind::Superscript,
    SyntaxKind::Subscript,
];

/// The delimiter ranges of one formatting node: the start and end of its
/// opening delimiter, then of its closing one.
pub(super) type Pair = (usize, usize, usize, usize);

/// Chooses verified space-padding edits for every blocked delimiter run in
/// `blockers`, returning one optional edit list per blocker in order.
pub(super) fn choose_fixes<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    content: &Content,
    gained: &[(bool, bool)],
    amended: &Emphasis,
    strict: &Emphasis,
    blocked: &[Vec<Pair>],
    blockers: &[usize],
) -> Vec<Option<Vec<TextEdit>>> {
    let references = ctx.tree.references();
    let dialect = ctx.tree.dialect();
    let joint = merge(
        blockers
            .iter()
            .flat_map(|&index| pads_for(content, gained, index)),
    );

    let mut joint_reading: Option<Option<Emphasis>> = None;
    let mut joint_preserves = false;
    let mut joint_block_safe = false;
    let mut budget = VERIFY_BUDGET;
    let mut fixes = Vec::with_capacity(blockers.len());

    for &index in blockers {
        let own = merge(pads_for(content, gained, index));
        let with_partners = merge(
            own.iter().cloned().chain(
                amended.partners[index]
                    .iter()
                    .flat_map(|&partner| pads_for(content, gained, partner)),
            ),
        );
        let mut candidates: Vec<&[Pad]> = vec![&own];
        if !same_pads(&own, &with_partners) {
            candidates.push(&with_partners);
        }
        let mut tried: Vec<&[Pad]> = Vec::new();
        let mut chosen: Option<&[Pad]> = None;
        for &candidate in &candidates {
            if chosen.is_some() {
                break;
            }
            if candidate.len() > MAX_FIX_EDITS {
                continue;
            }
            if budget < content.text.len() {
                break;
            }
            budget -= content.text.len();
            tried.push(candidate);
            if let Some(padded) = padded_reading(content, candidate, references, dialect)
                && accepts(&padded, amended, strict, &blocked[index])
                && preserves_block(ctx, candidate)
            {
                chosen = Some(candidate);
            }
        }
        // Only candidates actually verified above may suppress the joint
        // fallback. If the budget stopped the loop before trying an identical
        // own candidate, the documented one-time joint verification remains.
        if chosen.is_none()
            && joint.len() <= MAX_FIX_EDITS
            && !tried.iter().any(|tried| same_pads(tried, &joint))
        {
            if joint_reading.is_none() {
                let reading = padded_reading(content, &joint, references, dialect);
                // The expensive whole-content invariants are shared by every
                // diagnostic that uses this same reading. Per-diagnostic work
                // below only checks that its own blocked pairs resolved.
                joint_preserves = reading
                    .as_ref()
                    .is_some_and(|padded| preserves(padded, amended, strict));
                joint_block_safe = joint_preserves && preserves_block(ctx, &joint);
                joint_reading = Some(reading);
            }
            if joint_preserves
                && joint_block_safe
                && let Some(Some(padded)) = &joint_reading
                && resolves_blocked(padded, &blocked[index])
            {
                chosen = Some(&joint);
            }
        }
        fixes.push(chosen.map(edits_of));
    }
    fixes
}

/// One space an emphasis needs.
#[derive(Clone)]
struct Pad {
    /// Where the space goes in the content's virtual text.
    at: usize,
    /// Where it goes in the document.
    offset: BufferOffset,
}

impl Pad {
    /// The space that lets `run` close.
    fn after(run: &Run) -> Self {
        Self {
            at: run.virtual_range.end,
            offset: run.range.end,
        }
    }

    /// The space that lets `run` open.
    fn before(run: &Run) -> Self {
        Self {
            at: run.virtual_range.start,
            offset: run.range.start,
        }
    }
}

/// The spaces that unblock the run at `index`: before it when the amendments
/// let it open where strict CommonMark does not, after it when they let it
/// close.
fn pads_for(content: &Content, gained: &[(bool, bool)], index: usize) -> Vec<Pad> {
    let run = &content.runs[index];
    let mut pads = Vec::new();
    if gained[index].0 {
        pads.push(Pad::before(run));
    }
    if gained[index].1 {
        pads.push(Pad::after(run));
    }
    pads
}

/// `pads` sorted by position and without duplicates: two adjacent runs can
/// need the same space, and one is enough.
fn merge(pads: impl IntoIterator<Item = Pad>) -> Vec<Pad> {
    let mut out: Vec<Pad> = pads.into_iter().collect();
    out.sort_by_key(|pad| pad.at);
    out.dedup_by_key(|pad| pad.at);
    out
}

/// Whether two sorted pad lists insert at the same positions.
fn same_pads(left: &[Pad], right: &[Pad]) -> bool {
    left.len() == right.len() && left.iter().zip(right).all(|(a, b)| a.at == b.at)
}

/// The document edits of `pads`, which are already sorted and disjoint.
fn edits_of(pads: &[Pad]) -> Vec<TextEdit> {
    pads.iter()
        .map(|pad| TextEdit::insert(pad.offset, " "))
        .collect()
}

/// How a text resolves as one inline content.
pub(super) struct Reading {
    /// Every node with its byte range, sorted by range.
    nodes: Vec<(SyntaxKind, usize, usize)>,
    /// The delimiter ranges of every formatting node, in document order.
    pairs: Vec<Pair>,
}

/// A block node in a shape comparison: its kind, structural flags and range.
/// Ranges are relative to the start of the verification span, with inserted
/// spaces mapped away.
type BlockShape = (SyntaxKind, NodeFlags, usize, usize);

/// Returns the source span and original top-level nodes needed to verify the
/// owning block. The forward diagnostic walk records the most recent clean
/// block, so this neither rescans a non-clean prefix nor allocates a baseline
/// before charging the source span to the shared budget. Retaining that clean
/// restart matters because a paragraph left after link-reference definitions
/// can have a non-clean start whose source must not be parsed as a fresh
/// document.
fn verification_blocks<S: TextSource + ?Sized>(ctx: &Ctx<'_, S>) -> Option<(usize, Vec<RedNode>)> {
    let index = ctx.tree.top_level_index_at(ctx.owning.start)?;
    if ctx.tree.top_level_range(index)? != ctx.owning {
        return None;
    }
    let first = ctx.inline_fix_restart;
    if first > index || ctx.tree.top_level_range(first)?.start != ctx.inline_fix_restart_offset {
        return None;
    }
    let start = ctx.inline_fix_restart_offset.get();
    let len = ctx.owning.end.get().checked_sub(start)?;
    let budget = ctx.inline_fix_block_budget.get();
    if budget < len {
        return None;
    }
    ctx.inline_fix_block_budget.set(budget - len);
    let blocks = (first..=index)
        .map(|index| ctx.tree.top_level_block(index))
        .collect::<Option<Vec<_>>>()?;
    Some((start, blocks))
}

/// Returns block nodes in document order, excluding the synthetic document
/// root. Both inputs contain exactly the verification span, so splitting a
/// block is visible. Inline content remains unresolved in a block parse.
fn shape_of(
    nodes: impl IntoIterator<Item = RedNode>,
    origin: Option<&[usize]>,
    base: usize,
) -> Option<Vec<BlockShape>> {
    let mut out = Vec::new();
    let mut stack: Vec<RedNode> = nodes.into_iter().collect();
    stack.reverse();
    while let Some(node) = stack.pop() {
        let range = node.range();
        let start = range.start.get().checked_sub(base)?;
        let end = range.end.get().checked_sub(base)?;
        let (start, end) = match origin {
            Some(origin) => original_node_range(origin, start, end)?,
            None => (start, end),
        };
        out.push((node.kind(), node.flags(), start, end));
        let mut children: Vec<RedNode> = node.child_nodes().collect();
        children.reverse();
        stack.extend(children);
    }
    Some(out)
}

/// Resolves `text` as one inline content under `dialect`. Block safety is
/// checked separately by [`preserves_block`]; this function records the inline
/// nodes and delimiter pairs used by the fix contract.
pub(super) fn resolves(text: &str, references: &ReferenceIndex, dialect: DialectFlags) -> Reading {
    let content = GreenNode::new(
        SyntaxKind::InlineContent,
        NodeFlags::default(),
        tokenize(text).map(GreenChild::Token).collect(),
    );
    let root = RedNode::new_root(parse_inline(
        text,
        &content,
        BufferOffset::ZERO,
        references,
        dialect,
    ));
    let mut reading = Reading {
        nodes: Vec::new(),
        pairs: Vec::new(),
    };
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let range = node.range();
        let kind = node.kind();
        reading
            .nodes
            .push((kind, range.start.get(), range.end.get()));
        if FORMATTING.contains(&kind) {
            let mut pair = (0, 0, 0, 0);
            for child in node.child_nodes() {
                let delimiter = child.range();
                match child.kind() {
                    SyntaxKind::OpenDelim => {
                        (pair.0, pair.1) = (delimiter.start.get(), delimiter.end.get());
                    }
                    SyntaxKind::CloseDelim => {
                        (pair.2, pair.3) = (delimiter.start.get(), delimiter.end.get());
                    }
                    _ => {}
                }
            }
            reading.pairs.push(pair);
        }
        let mut children: Vec<RedNode> = node.child_nodes().collect();
        children.reverse();
        stack.extend(children);
    }
    reading.nodes.sort_unstable_by_key(|node| (node.1, node.2));
    reading
}

/// What a reading means for the delimiter runs of one content.
pub(super) struct Emphasis {
    /// Every node of the reading, with its byte range in the content.
    pub(super) nodes: Vec<(SyntaxKind, usize, usize)>,
    /// The formatting nodes among them.
    em: Vec<(SyntaxKind, usize, usize)>,
    /// The delimiter ranges of every formatting node, sorted for lookup.
    pub(super) pairs: Vec<Pair>,
    /// For every run, the runs it shares a formatting node with.
    partners: Vec<Vec<usize>>,
}

impl Emphasis {
    pub(super) fn has_pair(&self, pair: &Pair) -> bool {
        self.pairs.binary_search(pair).is_ok()
    }
}

/// The run that holds the bytes `start..end`.
pub(super) fn run_containing(content: &Content, start: usize, end: usize) -> Option<usize> {
    let index = content
        .runs
        .partition_point(|run| run.virtual_range.start <= start);
    let run = content.runs.get(index.checked_sub(1)?)?;
    (end <= run.virtual_range.end).then(|| index - 1)
}

/// Reads `reading`, whose coordinates are the content's own, against the
/// content's runs.
pub(super) fn emphasis_of(content: &Content, reading: &Reading) -> Emphasis {
    let mut partners = vec![Vec::new(); content.runs.len()];
    for &(open_start, open_end, close_start, close_end) in &reading.pairs {
        let opener = run_containing(content, open_start, open_end);
        let closer = run_containing(content, close_start, close_end);
        if let (Some(opener), Some(closer)) = (opener, closer)
            && opener != closer
        {
            partners[opener].push(closer);
            partners[closer].push(opener);
        }
    }
    for adjacent in &mut partners {
        adjacent.sort_unstable();
        adjacent.dedup();
    }
    let mut pairs = reading.pairs.clone();
    pairs.sort_unstable();
    Emphasis {
        em: reading
            .nodes
            .iter()
            .copied()
            .filter(|node| FORMATTING.contains(&node.0))
            .collect(),
        nodes: reading.nodes.clone(),
        pairs,
        partners,
    }
}

/// Resolves `content` under `dialect` with a space inserted at every `pads`
/// position, and maps the reading back to the content's coordinates so the
/// inserted spaces are ignored. Returns `None` when a node would cover
/// nothing but inserted spaces. Block safety is checked separately against
/// the actual source by [`preserves_block`].
fn padded_reading(
    content: &Content,
    pads: &[Pad],
    references: &ReferenceIndex,
    dialect: DialectFlags,
) -> Option<Emphasis> {
    let at: Vec<usize> = pads.iter().map(|pad| pad.at).collect();
    let (padded, origin) = insert_spaces(&content.text, &at);
    let reading = resolves(&padded, references, dialect);
    let mapped = Reading {
        nodes: reading
            .nodes
            .iter()
            .map(|&(kind, start, end)| {
                original_range(&origin, start, end).map(|(start, end)| (kind, start, end))
            })
            .collect::<Option<Vec<_>>>()?,
        pairs: reading
            .pairs
            .iter()
            .map(|&(open_start, open_end, close_start, close_end)| {
                let (open, close) = (
                    original_range(&origin, open_start, open_end)?,
                    original_range(&origin, close_start, close_end)?,
                );
                Some((open.0, open.1, close.0, close.1))
            })
            .collect::<Option<Vec<_>>>()?,
    };
    Some(emphasis_of(content, &mapped))
}

/// Whether inserting `pads` preserves the block structure of the actual
/// source. The verification span starts where incremental reparsing would
/// restart, retaining preceding open-paragraph context, and a nonzero start
/// retains the not-at-document-start rule for BOM and frontmatter. Container
/// markers, heading markers, tabs, indentation and line endings stay intact.
fn preserves_block<S: TextSource + ?Sized>(ctx: &Ctx<'_, S>, pads: &[Pad]) -> bool {
    let Some((base, original_blocks)) = verification_blocks(ctx) else {
        return false;
    };
    let Some(original) = shape_of(original_blocks, None, base) else {
        return false;
    };
    let source = ctx.source.slice(BufferOffset::new(base)..ctx.owning.end);
    let mut at: Vec<usize> = Vec::with_capacity(pads.len());
    for pad in pads {
        let Some(position) = pad.offset.get().checked_sub(base) else {
            return false;
        };
        if position > source.len()
            || !source.is_char_boundary(position)
            || at.last().is_some_and(|&previous| previous >= position)
        {
            return false;
        }
        at.push(position);
    }
    let (padded, origin) = insert_spaces(&source, &at);
    let source = ResumeSource { base, text: padded };
    let tree = SyntaxTree::parse_from(&source, ctx.tree.dialect(), base);
    shape_of(tree.root().child_nodes(), Some(&origin), 0).is_some_and(|padded| padded == original)
}

/// A suffix whose `TextSource` offsets remain those of the original document.
/// `parse_from` reads no bytes before `base`, but uses that nonzero position to
/// disable grammar rules which apply only at the start of a document.
struct ResumeSource {
    base: usize,
    text: String,
}

impl TextSource for ResumeSource {
    fn len(&self) -> usize {
        self.base + self.text.len()
    }

    fn chunk_at(&self, offset: BufferOffset) -> &str {
        let Some(position) = offset.get().checked_sub(self.base) else {
            return "";
        };
        self.text.get(position..).unwrap_or("")
    }
}

/// Inserts one ASCII space at every sorted, disjoint byte position and keeps
/// an origin entry for every resulting byte. `INSERTED` marks the new spaces;
/// every other entry is the byte's position in the original string.
fn insert_spaces(text: &str, at: &[usize]) -> (String, Vec<usize>) {
    let mut padded = String::with_capacity(text.len() + at.len());
    let mut origin = Vec::with_capacity(text.len() + at.len());
    let mut cursor = 0;
    for &position in at {
        padded.push_str(&text[cursor..position]);
        origin.extend(cursor..position);
        padded.push(' ');
        origin.push(INSERTED);
        cursor = position;
    }
    padded.push_str(&text[cursor..]);
    origin.extend(cursor..text.len());
    (padded, origin)
}

/// The origin of a byte the fix inserted.
const INSERTED: usize = usize::MAX;

/// Maps a block node's range back to the source before padding. Empty nodes
/// such as table cells have no byte to inspect, but their boundary still has a
/// well-defined original position and remains part of the shape comparison.
fn original_node_range(origin: &[usize], start: usize, end: usize) -> Option<(usize, usize)> {
    if start == end {
        let boundary = original_boundary(origin, start)?;
        return Some((boundary, boundary));
    }
    original_range(origin, start, end)
}

/// Maps a boundary, including one in a run of inserted spaces or at EOF.
fn original_boundary(origin: &[usize], at: usize) -> Option<usize> {
    if at > origin.len() {
        return None;
    }
    if at < origin.len() && origin[at] != INSERTED {
        return Some(origin[at]);
    }
    if at > 0 && origin[at - 1] != INSERTED {
        return Some(origin[at - 1] + 1);
    }
    let before = (0..at)
        .rev()
        .find(|&index| origin[index] != INSERTED)
        .map(|index| origin[index] + 1);
    let after = (at..origin.len())
        .find(|&index| origin[index] != INSERTED)
        .map(|index| origin[index]);
    match (before, after) {
        (Some(before), Some(after)) if before == after => Some(before),
        (Some(before), None) => Some(before),
        (None, Some(after)) => Some(after),
        _ => None,
    }
}

/// The bytes of the content that the padded range `start..end` covers, or
/// `None` when it covers only inserted spaces.
fn original_range(origin: &[usize], start: usize, end: usize) -> Option<(usize, usize)> {
    if start >= end {
        return None;
    }
    let first = if origin.get(start).copied()? != INSERTED {
        start
    } else {
        (start + 1..end).find(|&index| origin[index] != INSERTED)?
    };
    let last = if origin.get(end - 1).copied()? != INSERTED {
        end - 1
    } else {
        (start..end - 1)
            .rev()
            .find(|&index| origin[index] != INSERTED)?
    };
    Some((origin[first], origin[last] + 1))
}

/// Returns `true` when the sorted `list` holds `needle`.
fn holds(list: &[(SyntaxKind, usize, usize)], needle: &(SyntaxKind, usize, usize)) -> bool {
    let key = (needle.1, needle.2);
    let index = list.partition_point(|node| (node.1, node.2) < key);
    list[index..]
        .iter()
        .take_while(|node| (node.1, node.2) == key)
        .any(|node| node == needle)
}

/// Whether a node belongs to the emphasis itself: a formatting node or one of
/// its delimiters. Everything else is structure the fix must leave alone.
fn is_emphasis_node(kind: SyntaxKind) -> bool {
    FORMATTING.contains(&kind) || matches!(kind, SyntaxKind::OpenDelim | SyntaxKind::CloseDelim)
}

/// Returns `true` when padding the content to `padded` is a fix for the run
/// whose amended emphases the document lacks are `blocked`: they resolve,
/// nothing the amendments do not read appears, nothing but emphasis changes,
/// and no emphasis the document already reads the amended way is lost.
fn accepts(padded: &Emphasis, amended: &Emphasis, strict: &Emphasis, blocked: &[Pair]) -> bool {
    resolves_blocked(padded, blocked) && preserves(padded, amended, strict)
}

/// Whether every emphasis blocked by one diagnostic resolves through the same
/// delimiters after padding.
fn resolves_blocked(padded: &Emphasis, blocked: &[Pair]) -> bool {
    blocked.iter().all(|pair| padded.has_pair(pair))
}

/// Whether padding adds no node absent from the amended reading, changes
/// nothing but emphasis, and loses no emphasis already read the amended way.
fn preserves(padded: &Emphasis, amended: &Emphasis, strict: &Emphasis) -> bool {
    if !padded.nodes.iter().all(|node| holds(&amended.nodes, node)) {
        return false;
    }
    if !amended
        .nodes
        .iter()
        .filter(|node| !is_emphasis_node(node.0))
        .all(|node| holds(&padded.nodes, node))
    {
        return false;
    }
    strict
        .em
        .iter()
        .filter(|node| holds(&amended.em, node))
        .all(|node| holds(&padded.em, node))
}
