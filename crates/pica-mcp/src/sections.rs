//! Heading sections derived from the document outline: the single place that
//! decides where a section starts and ends (docs §5.2).

use std::ops::Range;

use pica_buffer::BufferOffset;
use pica_editor::DocumentSession;
use pica_markdown::{OutlineItem, outline};
use serde_json::{Value, json};

use crate::error::{ErrorCode, ToolFailure};
use crate::revision::RevisionToken;

/// The most slugs listed in a `SECTION_NOT_FOUND` failure.
const MAX_LISTED_SLUGS: usize = 50;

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

/// The payload of `doc_outline` and of `pica://doc/{path}/outline`.
pub(crate) fn outline_value(
    path: &str,
    revision: RevisionToken,
    document: &DocumentSession,
) -> Value {
    let items = outline(document.syntax(), document.text());
    let all = sections(&items, document.text().end());
    let headings: Vec<Value> = items
        .iter()
        .zip(&all)
        .map(|(item, section)| {
            json!({
                "level": item.level,
                "title": item.title,
                "slug": item.slug,
                "range": range_json(&item.range),
                "title_range": range_json(&item.title_range),
                "line": line_of(document, item.range.start),
                "section_range": range_json(&section.range),
            })
        })
        .collect();
    json!({
        "path": path,
        "revision": revision.get(),
        "headings": headings,
    })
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
