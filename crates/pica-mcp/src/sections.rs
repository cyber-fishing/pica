//! Heading sections derived from the document outline: the single place that
//! decides where a section starts and ends (docs §5.2).

use std::ops::Range;

use pica_buffer::BufferOffset;
use pica_editor::DocumentSession;
use pica_markdown::{
    BlockIndex, BlockRefResolution, IndexedBlock, OutlineItem, SyntaxKind, format_path, outline,
};
use serde_json::{Value, json};

use crate::error::{ErrorCode, ToolFailure};
use crate::revision::RevisionToken;

/// The most slugs listed in a `SECTION_NOT_FOUND` failure.
const MAX_LISTED_SLUGS: usize = 50;

/// Maximum number of block entries serialized in one `doc_read` or `doc_outline` payload.
pub(crate) const MAX_LISTED_BLOCKS: usize = 512;

/// One `block_ref` that was auto-tracked to a new structural path after a move.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TrackedBlockRef {
    /// Original reference supplied by the caller.
    pub(crate) requested: String,
    /// Updated reference at the block's current structural path.
    pub(crate) resolved: String,
}

impl TrackedBlockRef {
    pub(crate) fn to_value(&self) -> Value {
        json!({
            "requested": self.requested,
            "resolved": self.resolved,
        })
    }
}

/// The extent of one heading's section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Section {
    /// From the heading's start to the start of the next heading of the same
    /// or a higher level, or to the end of the document.
    pub(crate) range: Range<BufferOffset>,
    /// The end of the heading itself (its line ending included): where the
    /// section's body starts.
    pub(crate) heading_end: BufferOffset,
}

/// Computes the section of every heading; the result is index-aligned with
/// `items`.
///
/// A section contains the sections of its deeper headings. `document_end` is
/// the end of the last section.
pub(crate) fn sections(items: &[OutlineItem], document_end: BufferOffset) -> Vec<Section> {
    let mut ends = vec![document_end; items.len()];
    // Headings whose section is still open, as (index, level).
    let mut open: Vec<(usize, u8)> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        while let Some(&(top, level)) = open.last() {
            if level < item.level {
                break;
            }
            if let Some(end) = ends.get_mut(top) {
                *end = item.range.start;
            }
            open.pop();
        }
        open.push((index, item.level));
    }
    items
        .iter()
        .zip(ends)
        .map(|(item, end)| Section {
            range: item.range.start..end,
            heading_end: item.range.end,
        })
        .collect()
}

/// Finds the section whose heading has `slug`.
///
/// # Errors
///
/// Returns [`ErrorCode::SectionNotFound`], listing up to 50 existing slugs.
pub(crate) fn locate(document: &DocumentSession, slug: &str) -> Result<Section, ToolFailure> {
    let items = outline(document.syntax(), document.text());
    let all = sections(&items, document.text().end());
    items
        .iter()
        .zip(all)
        .find(|(item, _)| item.slug == slug)
        .map(|(_, section)| section)
        .ok_or_else(|| {
            let available: Vec<&str> = items
                .iter()
                .take(MAX_LISTED_SLUGS)
                .map(|item| item.slug.as_str())
                .collect();
            ToolFailure::new(
                ErrorCode::SectionNotFound,
                format!("no section has the slug {slug:?}"),
            )
            .with("available_slugs", json!(available))
        })
}

/// A byte range as the JSON object `{start, end}`.
pub(crate) fn range_json(range: &Range<BufferOffset>) -> Value {
    json!({ "start": range.start.get(), "end": range.end.get() })
}

/// The 1-based line of `offset`.
pub(crate) fn line_of(document: &DocumentSession, offset: BufferOffset) -> u64 {
    u64::from(document.text().offset_to_point(offset).row).saturating_add(1)
}

/// Locates a heading section by self-verifying `block_ref`.
///
/// # Errors
///
/// Returns [`ErrorCode::InvalidArgument`] for malformed references or non-heading
/// targets, or [`ErrorCode::StaleRef`] when the block changed or moved ambiguously.
pub(crate) fn locate_by_block_ref(
    document: &DocumentSession,
    raw_ref: &str,
) -> Result<(Section, Option<TrackedBlockRef>), ToolFailure> {
    let index = BlockIndex::build(document.syntax(), document.text());
    let resolution = index
        .resolve_str(raw_ref)
        .map_err(|err| ToolFailure::new(ErrorCode::InvalidArgument, err.message))?;
    let (block, tracked) = match resolution {
        BlockRefResolution::Exact(block) => (block, None),
        BlockRefResolution::Moved { block, from_path } => (
            block,
            Some(TrackedBlockRef {
                requested: format!("#{}~{}", format_path(&from_path), block.fingerprint),
                resolved: block.block_ref.clone(),
            }),
        ),
        BlockRefResolution::Stale(stale) => return Err(ToolFailure::stale_ref(stale)),
    };
    if block.kind != SyntaxKind::Heading {
        return Err(ToolFailure::new(
            ErrorCode::InvalidArgument,
            format!(
                "block_ref {} targets a {}, not a heading; use doc_apply_edits for non-heading blocks",
                block.block_ref, block.kind_name
            ),
        ));
    }
    let items = outline(document.syntax(), document.text());
    let all = sections(&items, document.text().end());
    let section = items
        .iter()
        .zip(all)
        .find(|(item, _)| item.range == block.range)
        .map(|(_, section)| section)
        .ok_or_else(|| {
            ToolFailure::new(
                ErrorCode::SectionNotFound,
                format!(
                    "heading {} is nested inside a container and is not a top-level section",
                    block.block_ref
                ),
            )
        })?;
    Ok((section, tracked))
}

/// Serializes indexed CST blocks as compact JSON objects with `block_ref`, kind,
/// byte range, 1-based line, and excerpt.
pub(crate) fn blocks_json(
    document: &DocumentSession,
    blocks: &[&IndexedBlock],
) -> (Vec<Value>, bool) {
    let truncated = blocks.len() > MAX_LISTED_BLOCKS;
    let items = blocks
        .iter()
        .take(MAX_LISTED_BLOCKS)
        .map(|block| {
            json!({
                "block_ref": block.block_ref,
                "path": format_path(&block.path),
                "fingerprint": block.fingerprint,
                "kind": block.kind_name,
                "depth": block.depth,
                "range": range_json(&block.range),
                "line": line_of(document, block.range.start),
                "excerpt": block.excerpt,
            })
        })
        .collect();
    (items, truncated)
}

/// The payload of `doc_outline`.
pub(crate) fn outline_value(
    path: &str,
    revision: RevisionToken,
    document: &DocumentSession,
) -> Value {
    let items = outline(document.syntax(), document.text());
    let all = sections(&items, document.text().end());
    let block_index = BlockIndex::build(document.syntax(), document.text());
    let headings: Vec<Value> = items
        .iter()
        .zip(&all)
        .map(|(item, section)| {
            let block_ref = block_index
                .by_range(&item.range)
                .map(|block| block.block_ref.as_str());
            json!({
                "level": item.level,
                "title": item.title,
                "slug": item.slug,
                "block_ref": block_ref,
                "range": range_json(&item.range),
                "title_range": range_json(&item.title_range),
                "line": line_of(document, item.range.start),
                "section_range": range_json(&section.range),
            })
        })
        .collect();
    let all_refs: Vec<&IndexedBlock> = block_index.blocks().iter().collect();
    let (blocks, blocks_truncated) = blocks_json(document, &all_refs);
    let mut payload = json!({
        "path": path,
        "revision": revision.get(),
        "headings": headings,
        "blocks": blocks,
    });
    if blocks_truncated && let Some(obj) = payload.as_object_mut() {
        obj.insert("blocks_truncated".to_owned(), Value::Bool(true));
    }
    payload
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(level: u8, start: usize, end: usize) -> OutlineItem {
        OutlineItem {
            level,
            range: BufferOffset::new(start)..BufferOffset::new(end),
            title_range: BufferOffset::new(start)..BufferOffset::new(end),
            title: String::new(),
            slug: String::new(),
        }
    }

    #[test]
    fn sections_nest_and_close_on_same_or_higher_level() {
        // h1 -> h3 -> h2 -> h1
        let items = [
            item(1, 0, 5),
            item(3, 10, 15),
            item(2, 20, 25),
            item(1, 30, 35),
        ];
        let ranges: Vec<(usize, usize)> = sections(&items, BufferOffset::new(40))
            .iter()
            .map(|s| (s.range.start.get(), s.range.end.get()))
            .collect();
        assert_eq!(ranges, [(0, 30), (10, 20), (20, 30), (30, 40)]);
    }

    #[test]
    fn no_headings_no_sections() {
        assert!(sections(&[], BufferOffset::new(3)).is_empty());
    }
}
