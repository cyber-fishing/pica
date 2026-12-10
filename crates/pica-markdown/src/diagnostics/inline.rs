//! Diagnostics read from resolved inline content: `VMD101` dangling
//! reference links, the undefined half of `VMD102`, and the inline HTML
//! hand-off for `VMD204`.
//!
//! The parser leaves a reference whose label is not defined as literal
//! bracket tokens, so a dangling reference is found by looking for bracket
//! groups in the resolved tree. Only the direct children of one inline node
//! are paired, which is what keeps code spans, math, autolinks, inline HTML
//! and escapes out of it: their brackets are never siblings of ours.

use std::ops::Range;

use pica_buffer::{BufferOffset, TextEdit, TextSource};

use super::facts::{Ctx, Facts, key_of};
use super::{CodeAction, CodeActionKind, Diagnostic, DiagnosticCode, html};
use crate::cst::{footnote_id, text_without_prefixes};
use crate::dialect::DialectFlags;
use crate::green::{GreenChild, GreenNode, NodeFlags};
use crate::inline::{cjk_adjacent, cjk_friendly_flanking, parse_inline, strict_flanking};
use crate::lexer::tokenize;
use crate::red::{RedElement, RedNode};
use crate::refs::{ReferenceIndex, normalize_label};
use crate::syntax_kind::{SyntaxKind, TokenKind};
use crate::tree::SyntaxTree;

/// The longest label CommonMark accepts, in characters.
const MAX_LABEL_CHARS: usize = 999;

/// Analyses one `InlineContent` node: resolves it and reports what it finds
/// at every nesting depth.
pub(super) fn analyse<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    content: &RedNode,
    out: &mut Vec<Diagnostic>,
    facts: &mut Facts,
) {
    let resolved = ctx.tree.inline(ctx.source, content);
    scan_cjk_emphasis_delimiters(ctx, &resolved, out);
    let mut stack = vec![resolved];
    while let Some(node) = stack.pop() {
        if matches!(node.kind(), SyntaxKind::Link | SyntaxKind::Image) {
            // Only the bracketed text can hold more inline content; the
            // destination, title and label are not prose.
            stack.extend(
                node.child_nodes()
                    .filter(|c| c.kind() == SyntaxKind::LinkText),
            );
            continue;
        }
        let elements: Vec<RedElement> = node.children().collect();
        scan_brackets(ctx, &elements, out);
        scan_unmatched_delimiters(ctx, &elements, out);
        for element in elements {
            let RedElement::Node(child) = element else {
                continue;
            };
            match child.kind() {
                SyntaxKind::FootnoteRef => {
                    if let Some(key) = footnote_id(ctx.source, &child).as_deref().and_then(key_of) {
                        facts.referenced_footnotes.insert(key);
                    }
                }
                SyntaxKind::InlineHtml => out.extend(html::analyse_node(ctx, &child)),
                SyntaxKind::Emphasis
                | SyntaxKind::Strong
                | SyntaxKind::Strikethrough
                | SyntaxKind::Highlight
                | SyntaxKind::Superscript
                | SyntaxKind::Subscript
                | SyntaxKind::Link
                | SyntaxKind::Image
                | SyntaxKind::LinkText => stack.push(child),
                _ => {}
            }
        }
    }
}

/// Reports only unmatched runs which can actually open inline code/math.
/// Runs inside matched code, math, links' destinations and raw HTML are nodes
/// or tokens below nodes this walk deliberately does not enter. A `$` directly
/// followed by a digit is treated as currency, matching the inline parser's
/// closing-delimiter rule and keeping amounts such as `$100` literal.
fn scan_unmatched_delimiters<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    elements: &[RedElement],
    out: &mut Vec<Diagnostic>,
) {
    for element in elements {
        let RedElement::Token(token) = element else {
            continue;
        };
        let code = match token.kind() {
            TokenKind::BacktickRun => DiagnosticCode::Vmd003,
            TokenKind::DollarRun if ctx.tree.dialect().math => DiagnosticCode::Vmd004,
            _ => continue,
        };
        let range = token.range();
        let run_len = BufferOffset::range_len(&range);
        if code == DiagnosticCode::Vmd004 && run_len > 2 {
            continue;
        }
        let next = ctx.source.chunk_at(range.end).chars().next();
        if next.is_none_or(char::is_whitespace)
            || (code == DiagnosticCode::Vmd004 && next.is_some_and(|c| c.is_ascii_digit()))
        {
            continue;
        }
        let delimiter = ctx.source.slice(range.clone()).into_owned();
        let (noun, message) = match code {
            DiagnosticCode::Vmd003 => (
                "code",
                format!("Unmatched inline-code delimiter `{delimiter}`"),
            ),
            _ => (
                "math",
                format!("Unmatched inline-math delimiter `{delimiter}`"),
            ),
        };
        let mut diagnostic = Diagnostic::new(
            code,
            range.clone(),
            ctx.owning.clone(),
            vec![("delimiter".to_owned(), delimiter)],
            message,
        );
        diagnostic.fixes.push(CodeAction {
            kind: CodeActionKind::EscapeInlineDelimiter,
            fallback_title: format!("Escape the unmatched inline-{noun} delimiter"),
            is_preferred: true,
            edits: vec![TextEdit::insert(range.start, "\\")],
        });
        out.push(diagnostic);
    }
}

/// Reports emphasis that CommonMark's flanking rules leave literal next to CJK
/// text, which is what makes `**内容（括号）**后面` render as plain text and,
/// worse, lets two runs pair across the text between them.
///
/// A delimiter is reported when it is the reason an emphasis the CJK-friendly
/// amendments (`DialectFlags::cjk_friendly_emphasis`) resolve is missing from
/// the document: the amendments would let it open or close where strict
/// CommonMark does not, and it delimits an emphasis the document does not
/// read. Nothing is reported for emphasis that already works, for a delimiter
/// that stays literal under both readings, or with the switch on. Only `*` and
/// `_` are considered: `~` is not an emphasis delimiter in strict CommonMark
/// and `^` is not part of the amendments.
///
/// The fix inserts a space beside the delimiter, on the side that unblocks it:
/// after a run that cannot close, before one that cannot open. Which spaces
/// are needed is verified rather than predicted, because padding one run of a
/// chain can leave the others pairing across it. The original and padded
/// actual sources from the incremental parser's clean-restart block through
/// the owning block must also have the same block-node shape after inserted
/// spaces are mapped away: an inline-only check would miss a space that turns
/// `<div*（x*` into an HTML block, while parsing prefix-stripped virtual text
/// would lose quote tab stops and heading markers. Starting at the owning
/// block alone could also lose open-paragraph context or mistake a later BOM
/// for a document-start BOM. A fix is offered only when resolving the padded
/// text under the document's own dialect
///
/// * resolves every emphasis that this delimiter is what blocks, and so uses
///   the delimiter as the amendments use it,
/// * produces no node the amendments do not produce,
/// * changes nothing but emphasis, and
/// * keeps every emphasis the document already reads the amended way.
///
/// Three candidates are tried in order: the delimiter's own space; the spaces
/// of the delimiter and of the delimiters it shares an emphasis with; and the
/// spaces of every reported delimiter of the content. Every candidate touches
/// the delimiter it is offered for, so a fix always removes its own
/// diagnostic; it resolves what that delimiter blocks, not necessarily every
/// emphasis of the content: an emphasis blocked by another delimiter keeps
/// that delimiter's diagnostic. When no candidate passes, the diagnostic
/// carries no fix rather than an edit that would make the document read worse.
fn scan_cjk_emphasis_delimiters<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    resolved: &RedNode,
    out: &mut Vec<Diagnostic>,
) {
    if ctx.tree.dialect().cjk_friendly_emphasis {
        return;
    }
    let content = read_content(ctx.source, resolved);
    // Flanking is judged against the virtual text of the whole inline
    // content, which is the text the inline parser judged it against, so a
    // run's verdict here is the parser's own.
    let mut gained: Vec<(bool, bool)> = Vec::with_capacity(content.runs.len());
    for run in &content.runs {
        let (start, end) = (run.virtual_range.start, run.virtual_range.end);
        let strict = strict_flanking(&content.text, run.ch, start, end);
        let friendly = cjk_friendly_flanking(&content.text, run.ch, start, end);
        // The amendments also redefine `_` around a non-CJK punctuation +
        // variation-selector sequence. That is a real parser difference, but
        // not the CJK-adjacent problem this diagnostic and its message name.
        let adjacent = cjk_adjacent(&content.text, start, end);
        gained.push((
            adjacent && friendly.0 && !strict.0,
            adjacent && friendly.1 && !strict.1,
        ));
    }
    if gained.iter().all(|&(open, close)| !open && !close) {
        return;
    }

    // The amended reading is what the author wrote; the strict one is what
    // the document shows.
    let references = ctx.tree.references();
    let dialect = ctx.tree.dialect();
    let mut friendly = dialect;
    friendly.cjk_friendly_emphasis = true;
    let amended = emphasis_of(&content, &resolves(&content.text, references, friendly));
    let strict = emphasis_of(&content, &resolves(&content.text, references, dialect));
    if amended.nodes == strict.nodes {
        return;
    }

    // For every run, the amended emphases it delimits and the document does
    // not read, when the run is what blocks them: it cannot open where the
    // amendments let it open, or cannot close where they let it close. A run
    // whose flanking changes without being the blocker is not reported: the
    // delimiter the author has to touch is the one that is blocked.
    let mut blocked: Vec<Vec<Pair>> = vec![Vec::new(); content.runs.len()];
    for &pair @ (open_start, open_end, close_start, close_end) in &amended.pairs {
        if strict.has_pair(&pair) {
            continue;
        }
        if let Some(opener) = run_containing(&content, open_start, open_end)
            && gained[opener].0
        {
            blocked[opener].push(pair);
        }
        if let Some(closer) = run_containing(&content, close_start, close_end)
            && gained[closer].1
        {
            blocked[closer].push(pair);
        }
    }
    let blockers: Vec<usize> = (0..content.runs.len())
        .filter(|&index| !blocked[index].is_empty())
        .collect();
    if blockers.is_empty() {
        return;
    }
    let joint = merge(
        blockers
            .iter()
            .flat_map(|&index| pads_for(&content, &gained, index)),
    );

    let mut joint_reading: Option<Option<Emphasis>> = None;
    let mut joint_preserves = false;
    let mut joint_block_safe = false;
    let mut budget = VERIFY_BUDGET;
    for &index in &blockers {
        let own = merge(pads_for(&content, &gained, index));
        let with_partners = merge(
            own.iter().cloned().chain(
                amended.partners[index]
                    .iter()
                    .flat_map(|&partner| pads_for(&content, &gained, partner)),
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
            if let Some(padded) = padded_reading(&content, candidate, references, dialect)
                && accepts(&padded, &amended, &strict, &blocked[index])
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
                let reading = padded_reading(&content, &joint, references, dialect);
                // The expensive whole-content invariants are shared by every
                // diagnostic that uses this same reading. Per-diagnostic work
                // below only checks that its own blocked pairs resolved.
                joint_preserves = reading
                    .as_ref()
                    .is_some_and(|padded| preserves(padded, &amended, &strict));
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

        let run = &content.runs[index];
        let delimiter = ctx.source.slice(run.range.clone()).into_owned();
        let mut diagnostic = Diagnostic::new(
            DiagnosticCode::Vmd006,
            run.range.clone(),
            ctx.owning.clone(),
            vec![("delimiter".to_owned(), delimiter.clone())],
            format!("Emphasis delimiter `{delimiter}` is not recognised next to CJK text"),
        );
        if let Some(pads) = chosen {
            diagnostic.fixes.push(CodeAction {
                kind: CodeActionKind::PadEmphasisDelimiter,
                fallback_title: format!("Add a space beside `{delimiter}`"),
                is_preferred: true,
                edits: edits_of(pads),
            });
        }
        out.push(diagnostic);
    }
}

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
pub(super) const BLOCK_VERIFY_BUDGET: usize = 16 << 20;

/// Maximum number of insertions carried by one quick fix. In particular, the
/// joint candidate must not copy a paragraph-sized edit vector into every
/// diagnostic: that would make both the actions and every cache clone
/// quadratic. Longer candidates are withheld; independent local fixes remain.
const MAX_FIX_EDITS: usize = 64;

/// The resolved kinds whose tokens the inline parser scanned as prose, so a
/// `*` or `_` run among them is a delimiter run it judged.
const PROSE: [SyntaxKind; 12] = [
    SyntaxKind::InlineContent,
    SyntaxKind::Emphasis,
    SyntaxKind::Strong,
    SyntaxKind::Strikethrough,
    SyntaxKind::Highlight,
    SyntaxKind::Superscript,
    SyntaxKind::Subscript,
    SyntaxKind::Link,
    SyntaxKind::Image,
    SyntaxKind::LinkText,
    SyntaxKind::OpenDelim,
    SyntaxKind::CloseDelim,
];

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
type Pair = (usize, usize, usize, usize);

/// One delimiter run of an inline content, in both coordinate spaces.
struct Run {
    /// The run in the document.
    range: Range<BufferOffset>,
    /// The run in the content's virtual text, the text without the container
    /// prefixes the block parser left between its lines.
    virtual_range: Range<usize>,
    /// `*` or `_`.
    ch: u8,
}

/// The virtual text of one inline content and the delimiter runs in it.
struct Content {
    text: String,
    runs: Vec<Run>,
}

/// Reads `resolved` in document order: its virtual text and its delimiter
/// runs. A run the parser split between an opener and a closer (`***` becomes
/// `*` and `**`) is put back together, because flanking is a property of the
/// whole run.
fn read_content<S: TextSource + ?Sized>(source: &S, resolved: &RedNode) -> Content {
    let mut text = String::new();
    let mut runs: Vec<Run> = Vec::new();
    // (element, whether the parser scanned it as prose)
    let mut stack: Vec<(RedElement, bool)> =
        resolved.children().map(|element| (element, true)).collect();
    stack.reverse();
    while let Some((element, prose)) = stack.pop() {
        match element {
            RedElement::Token(token) => {
                let range = token.range();
                let start = text.len();
                text.push_str(&source.slice(range.clone()));
                if !prose {
                    continue;
                }
                let ch = match token.kind() {
                    TokenKind::AsteriskRun => b'*',
                    TokenKind::UnderscoreRun => b'_',
                    _ => continue,
                };
                if let Some(last) = runs.last_mut().filter(|last| {
                    last.ch == ch
                        && last.range.end == range.start
                        && last.virtual_range.end == start
                }) {
                    last.range.end = range.end;
                    last.virtual_range.end = text.len();
                    continue;
                }
                runs.push(Run {
                    range,
                    virtual_range: start..text.len(),
                    ch,
                });
            }
            RedElement::Node(node) => {
                // A container prefix is not part of the virtual text the
                // inline parser judged the runs against.
                if node.kind() == SyntaxKind::ContainerPrefix {
                    continue;
                }
                let prose = prose && PROSE.contains(&node.kind());
                let mut children: Vec<RedElement> = node.children().collect();
                children.reverse();
                stack.extend(children.into_iter().map(|child| (child, prose)));
            }
        }
    }
    Content { text, runs }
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
struct Reading {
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
fn resolves(text: &str, references: &ReferenceIndex, dialect: DialectFlags) -> Reading {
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
struct Emphasis {
    /// Every node of the reading, with its byte range in the content.
    nodes: Vec<(SyntaxKind, usize, usize)>,
    /// The formatting nodes among them.
    em: Vec<(SyntaxKind, usize, usize)>,
    /// The delimiter ranges of every formatting node, sorted for lookup.
    pairs: Vec<Pair>,
    /// For every run, the runs it shares a formatting node with.
    partners: Vec<Vec<usize>>,
}

impl Emphasis {
    fn has_pair(&self, pair: &Pair) -> bool {
        self.pairs.binary_search(pair).is_ok()
    }
}

/// The run that holds the bytes `start..end`.
fn run_containing(content: &Content, start: usize, end: usize) -> Option<usize> {
    let index = content
        .runs
        .partition_point(|run| run.virtual_range.start <= start);
    let run = content.runs.get(index.checked_sub(1)?)?;
    (end <= run.virtual_range.end).then(|| index - 1)
}

/// Reads `reading`, whose coordinates are the content's own, against the
/// content's runs.
fn emphasis_of(content: &Content, reading: &Reading) -> Emphasis {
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

/// A matched `[` ... `]` pair among the siblings: indices of the brackets.
struct Group {
    open: usize,
    close: usize,
}

fn token_kind(element: Option<&RedElement>) -> Option<TokenKind> {
    match element? {
        RedElement::Token(token) => Some(token.kind()),
        RedElement::Node(_) => None,
    }
}

/// Pairs the bracket tokens among `elements` and reports the groups that are
/// dangling references or undefined footnotes.
fn scan_brackets<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    elements: &[RedElement],
    out: &mut Vec<Diagnostic>,
) {
    let mut open: Vec<usize> = Vec::new();
    let mut groups: Vec<Group> = Vec::new();
    for (index, element) in elements.iter().enumerate() {
        match token_kind(Some(element)) {
            Some(TokenKind::OpenBracket) => open.push(index),
            Some(TokenKind::CloseBracket) => {
                if let Some(start) = open.pop() {
                    groups.push(Group {
                        open: start,
                        close: index,
                    });
                }
            }
            _ => {}
        }
    }
    groups.sort_by_key(|group| group.open);
    let mut used_as_label: Option<usize> = None;
    for group in &groups {
        if ctx.tree.dialect().footnotes
            && token_kind(elements.get(group.open + 1)) == Some(TokenKind::Caret)
        {
            undefined_footnote(ctx, elements, group, out);
            continue;
        }
        if used_as_label == Some(group.open) {
            continue;
        }
        // The groups are sorted by their opening bracket, so the group that
        // starts right after this one's closing bracket is found by search.
        let wanted = group.close + 1;
        let first = groups.partition_point(|candidate| candidate.open < wanted);
        let Some(label_group) = groups
            .get(first)
            .filter(|candidate| candidate.open == wanted)
        else {
            continue;
        };
        used_as_label = Some(label_group.open);
        dangling_reference(ctx, elements, group, label_group, out);
    }
}

/// The text between a group's brackets.
fn inner_text<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    elements: &[RedElement],
    group: &Group,
) -> String {
    let mut text = String::new();
    for element in elements
        .get(group.open + 1..group.close)
        .unwrap_or_default()
    {
        match element {
            RedElement::Token(token) => text.push_str(&ctx.source.slice(token.range())),
            RedElement::Node(node) => text.push_str(&text_without_prefixes(ctx.source, node)),
        }
    }
    text
}

fn span_of(elements: &[RedElement], first: usize, last: usize) -> Option<Range<BufferOffset>> {
    Some(elements.get(first)?.range().start..elements.get(last)?.range().end)
}

/// Reports `[text][label]` and `[label][]` whose label has no definition.
fn dangling_reference<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    elements: &[RedElement],
    text_group: &Group,
    label_group: &Group,
    out: &mut Vec<Diagnostic>,
) {
    let label_is_plain = elements
        .get(label_group.open + 1..label_group.close)
        .unwrap_or_default()
        .iter()
        .all(|element| {
            !matches!(
                token_kind(Some(element)),
                Some(TokenKind::OpenBracket | TokenKind::CloseBracket)
            )
        });
    if !label_is_plain {
        // A label cannot contain brackets, so this is not a reference
        // (`[[a]][[b]]` is two wiki-style links, for instance).
        return;
    }
    let written = inner_text(ctx, elements, label_group);
    let collapsed =
        normalize_label(&written).is_empty() && label_group.close == label_group.open + 1;
    let label = if collapsed {
        inner_text(ctx, elements, text_group)
    } else {
        written
    };
    if normalize_label(&label).is_empty()
        || label.chars().count() > MAX_LABEL_CHARS
        || ctx.tree.references().link(&label).is_some()
    {
        return;
    }
    let Some(span) = span_of(elements, text_group.open, label_group.close) else {
        return;
    };
    let shown = label.split_whitespace().collect::<Vec<_>>().join(" ");
    out.push(Diagnostic::new(
        DiagnosticCode::Vmd101,
        span,
        ctx.owning.clone(),
        vec![("label".to_owned(), shown.clone())],
        format!("No link definition for `{shown}`"),
    ));
}

/// Reports a literal `[^id]`. The parser makes a `FootnoteRef` of every
/// reference to a defined footnote, so one left over is undefined.
fn undefined_footnote<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    elements: &[RedElement],
    group: &Group,
    out: &mut Vec<Diagnostic>,
) {
    let inside = elements
        .get(group.open + 2..group.close)
        .unwrap_or_default();
    let plain = inside.iter().all(|element| {
        !matches!(
            token_kind(Some(element)),
            None | Some(
                TokenKind::Whitespace
                    | TokenKind::LineEnding
                    | TokenKind::OpenBracket
                    | TokenKind::CloseBracket
            )
        )
    });
    if inside.is_empty() || !plain {
        return;
    }
    let id: String = inside
        .iter()
        .filter_map(|element| match element {
            RedElement::Token(token) => Some(ctx.source.slice(token.range()).into_owned()),
            RedElement::Node(_) => None,
        })
        .collect();
    if ctx.tree.references().footnote(&id).is_some() {
        return;
    }
    let Some(span) = span_of(elements, group.open, group.close) else {
        return;
    };
    out.push(Diagnostic::new(
        DiagnosticCode::Vmd102,
        span,
        ctx.owning.clone(),
        vec![
            ("kind".to_owned(), "undefined".to_owned()),
            ("id".to_owned(), id.clone()),
        ],
        format!("Footnote `{id}` is not defined"),
    ));
}
