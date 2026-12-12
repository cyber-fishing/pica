//! Projected 2D table data model and rich inline cell span extraction.

use std::ops::Range;

use pica_buffer::{BufferOffset, Revision, Rope, TextSource};
use pica_editor::{ColumnAlignment, PaneId, Run, RunStyle, SessionError, TableError, TableView};
#[cfg(test)]
use pica_editor::{Leaf, LeafKind};
use pica_markdown::SyntaxTree;

use crate::rich_islands::math::{MathStore, inline_math_spans};
use crate::rich_islands::media::{MediaIslandStore, extract_table_cell_embeds};
use crate::view::{
    RunProjection, SafeInlineHtmlKind, TextReplacement, collect_inline_rich_annotations_in_node,
    is_br_tag,
};

/// Why applying a [`TableOp`] to a [`DocumentSession`] failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum TableApplyError {
    /// The requested pane does not exist on the document session.
    #[error("unknown pane {0:?}")]
    UnknownPane(PaneId),
    /// The table rewrite was rejected by `pica-editor`.
    #[error(transparent)]
    Table(#[from] TableError),
    /// The session rejected the transaction (revision conflict or edit bounds).
    #[error(transparent)]
    Session(#[from] SessionError),
}

/// Lightweight styled span inside a projected read-only table cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CellRunSpan {
    /// UTF-8 byte range inside the cell's projected text.
    pub range: Range<usize>,
    /// Exact source buffer range for glossary term lookup and partial selection mapping.
    pub buf_range: Range<BufferOffset>,
    /// Inline Markdown presentation style (`STRONG`, `EMPHASIS`, `CODE`, `LINK`, `STRIKETHROUGH`, `SUPERSCRIPT`, `SUBSCRIPT`, `TERM_REF`, etc.).
    pub style: RunStyle,
    /// Optional resolved Markdown link destination (`[text](url)` / reference link).
    pub link: Option<String>,
}

/// Inline LaTeX math span (`$...$` / `$$...$$`) inside a projected read-only table cell,
/// extracted strictly from `pica-editor` CST runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CellMathSpan {
    /// UTF-8 byte range inside the cell's projected text.
    pub range: Range<usize>,
    /// Trimmed LaTeX body source.
    pub source: String,
    /// Whether this formula uses display-style (`$$...$$`) typesetting.
    pub display: bool,
}

/// Inline image embed (`![alt](img.png)`, empty-alt `![](img.png)`, or `<img ...>`)
/// inside a projected read-only table cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CellImageSpan {
    /// UTF-8 byte range inside the cell's projected text (`start == end` for empty-alt images).
    pub range: Range<usize>,
    /// Resolved image source path or URL.
    pub destination: String,
    /// Clean alt text (may be empty).
    pub alt: String,
    /// Optional user-specified pixel width override (`![alt|120](img.png)`).
    pub width_px: Option<u32>,
}

/// Optional math rendering context passed into [`table_island_view_with_edit`].
#[derive(Clone, Copy)]
pub(crate) struct TableMathContext<'a> {
    /// Shared asynchronous RaTeX math raster store.
    pub store: &'a MathStore,
    /// Window display scale factor (`tx.scale()`).
    pub scale: f32,
}

/// Optional media store context for rendering inline image thumbnails inside table cells.
#[derive(Clone, Copy)]
pub(crate) struct TableMediaContext<'a> {
    /// Shared asynchronous media decoding store.
    pub store: &'a MediaIslandStore,
    /// Workspace-relative path of the owning Markdown document.
    pub doc_rel: &'a str,
}

/// Optional fingerprint-guarded display overlay context from `pica_workspace::SidecarStore`.
#[derive(Clone, Copy)]
pub(crate) struct TablePresentationContext<'a> {
    /// Deterministic CST table fingerprint key (`tbl:<hash>#<occ>`).
    pub table_key: &'a str,
    /// Resolved display-only presentation (`widths`, `nowrap`, `merges`).
    pub presentation: Option<&'a pica_workspace::TablePresentation>,
    /// Active drag-resize live preview `(col_idx, width_pt)` for this table.
    pub live_resize: Option<(usize, f32)>,
    /// Whether this window can persist display overlays (`true` only in Workspace mode).
    pub can_persist: bool,
}

/// Safe inline HTML style range inside a projected table cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CellSafeHtmlSpan {
    /// UTF-8 byte range inside the cell's projected text.
    pub range: Range<usize>,
    /// Safe HTML tag styling (`<kbd>`, `<u>`, `<mark>`, `<sup>`, `<sub>`).
    pub kind: SafeInlineHtmlKind,
}

/// Read-only 2D projection of one CST `Table` leaf at a single document revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TableModel {
    /// Session revision this model was built from.
    pub revision: Revision,
    /// Exact source byte range covering the entire table node.
    pub range: Range<BufferOffset>,
    /// Projected header cell strings, padded to [`Self::columns`].
    pub header: Vec<String>,
    /// Inline styles for each header cell, aligned with [`Self::header`].
    pub header_spans: Vec<Vec<CellRunSpan>>,
    /// Inline LaTeX math spans for each header cell, aligned with [`Self::header`].
    pub header_math: Vec<Vec<CellMathSpan>>,
    /// Inline image spans for each header cell, aligned with [`Self::header`].
    pub header_images: Vec<Vec<CellImageSpan>>,
    /// Safe inline HTML style spans for each header cell, aligned with [`Self::header`].
    pub header_safe_html: Vec<Vec<CellSafeHtmlSpan>>,
    /// Projected body cell strings row-by-row, each padded to [`Self::columns`].
    pub body: Vec<Vec<String>>,
    /// Inline styles for each body cell, aligned with [`Self::body`].
    pub body_spans: Vec<Vec<Vec<CellRunSpan>>>,
    /// Inline LaTeX math spans for each body cell, aligned with [`Self::body`].
    pub body_math: Vec<Vec<Vec<CellMathSpan>>>,
    /// Inline image spans for each body cell, aligned with [`Self::body`].
    pub body_images: Vec<Vec<Vec<CellImageSpan>>>,
    /// Safe inline HTML style spans for each body cell, aligned with [`Self::body`].
    pub body_safe_html: Vec<Vec<Vec<CellSafeHtmlSpan>>>,
    /// Column alignments parsed from the delimiter row.
    pub alignments: Vec<ColumnAlignment>,
    /// Number of displayed columns (widest row across header and body).
    pub columns: usize,
    /// Number of GFM schema columns (header cell count, used to validate [`TableOp`]s).
    pub schema_columns: usize,
    /// Exact content ranges for each `(row, column)` cell (`0` = header, `1..` = body).
    pub cell_ranges: Vec<Vec<Option<Range<BufferOffset>>>>,
}

impl TableModel {
    /// Builds a [`TableModel`] from a `Table` presentation leaf.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn from_leaf(
        rope: &Rope,
        syntax: &SyntaxTree,
        leaf: &Leaf,
        revision: Revision,
    ) -> Option<Self> {
        if !matches!(leaf.kind, LeafKind::Table) {
            return None;
        }
        let table = TableView::at(syntax, leaf.content_range.start)?;
        Some(Self::from_table(rope, syntax, &table, &leaf.runs, revision))
    }

    /// Builds a [`TableModel`] directly from a [`TableView`] and its projected `runs`.
    #[must_use]
    pub(crate) fn from_table(
        rope: &Rope,
        syntax: &SyntaxTree,
        table: &TableView,
        runs: &[Run],
        revision: Revision,
    ) -> Self {
        let columns = table.display_column_count();
        let schema_columns = table.column_count();
        let table_range = table.range();
        let table_math_spans = inline_math_spans(rope, runs);
        let table_cst = syntax.top_level_block_at(table_range.start);
        let cell_rich = |row_idx: usize, col_idx: usize| {
            table.cell_range(row_idx, col_idx).map_or_else(
                || {
                    (
                        String::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                    )
                },
                |content| {
                    projected_cell_rich(
                        rope,
                        syntax,
                        table_cst.clone(),
                        &table_range,
                        runs,
                        &table_math_spans,
                        &content,
                    )
                },
            )
        };
        let mut header = Vec::with_capacity(columns);
        let mut header_spans = Vec::with_capacity(columns);
        let mut header_math = Vec::with_capacity(columns);
        let mut header_images = Vec::with_capacity(columns);
        let mut header_safe_html = Vec::with_capacity(columns);
        for col in 0..columns {
            let (txt, sp, math, imgs, shtml) = cell_rich(0, col);
            header.push(txt);
            header_spans.push(sp);
            header_math.push(math);
            header_images.push(imgs);
            header_safe_html.push(shtml);
        }
        let body_count = table.body_row_count();
        let mut body = Vec::with_capacity(body_count);
        let mut body_spans = Vec::with_capacity(body_count);
        let mut body_math = Vec::with_capacity(body_count);
        let mut body_images = Vec::with_capacity(body_count);
        let mut body_safe_html = Vec::with_capacity(body_count);
        for r in 1..=body_count {
            let mut row_texts = Vec::with_capacity(columns);
            let mut row_spans = Vec::with_capacity(columns);
            let mut row_math = Vec::with_capacity(columns);
            let mut row_images = Vec::with_capacity(columns);
            let mut row_safe_html = Vec::with_capacity(columns);
            for c in 0..columns {
                let (txt, sp, math, imgs, shtml) = cell_rich(r, c);
                row_texts.push(txt);
                row_spans.push(sp);
                row_math.push(math);
                row_images.push(imgs);
                row_safe_html.push(shtml);
            }
            body.push(row_texts);
            body_spans.push(row_spans);
            body_math.push(row_math);
            body_images.push(row_images);
            body_safe_html.push(row_safe_html);
        }
        let cell_ranges: Vec<Vec<Option<Range<BufferOffset>>>> = (0..=body_count)
            .map(|r| (0..columns).map(|c| table.cell_range(r, c)).collect())
            .collect();
        Self {
            revision,
            range: table_range,
            header,
            header_spans,
            header_math,
            header_images,
            header_safe_html,
            body,
            body_spans,
            body_math,
            body_images,
            body_safe_html,
            alignments: table.alignments().to_vec(),
            columns,
            schema_columns,
            cell_ranges,
        }
    }

    /// Total rendered rows including the header row.
    #[must_use]
    pub(crate) fn rows(&self) -> usize {
        1 + self.body.len()
    }

    /// Alignment of `column`, defaulting to [`ColumnAlignment::None`].
    #[must_use]
    pub(crate) fn alignment(&self, column: usize) -> ColumnAlignment {
        self.alignments.get(column).copied().unwrap_or_default()
    }

    /// Stable Rune element key for this table at its revision and start offset.
    #[must_use]
    pub(crate) fn element_key(&self) -> String {
        table_element_key(self.revision, self.range.start)
    }
}

pub(crate) fn table_element_key(revision: Revision, start: BufferOffset) -> String {
    format!("rich-table-r{}-{}", revision.get(), start.get())
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn projected_cell_rich(
    rope: &Rope,
    syntax: &SyntaxTree,
    table_cst: Option<pica_markdown::RedNode>,
    table_range: &Range<BufferOffset>,
    runs: &[Run],
    table_math: &[crate::rich_islands::math::InlineMathSpan],
    content: &Range<BufferOffset>,
) -> (
    String,
    Vec<CellRunSpan>,
    Vec<CellMathSpan>,
    Vec<CellImageSpan>,
    Vec<CellSafeHtmlSpan>,
) {
    let mut out = String::new();
    let mut spans = Vec::new();
    let mut math_spans: Vec<CellMathSpan> = Vec::new();
    let mut safe_html_spans: Vec<CellSafeHtmlSpan> = Vec::new();
    let mut active_math_idx: Option<usize> = None;

    let mut annotations = table_cst
        .map(|node| collect_inline_rich_annotations_in_node(syntax, rope, node, content, &[], true))
        .unwrap_or_default();

    // Ensure GFM `<br>` / `<br/>` / `<br />` inside table cells always render as real
    // visual line breaks even if a custom dialect toggled `safe_inline_html` off.
    if !syntax.dialect().safe_inline_html {
        for run in runs {
            if !run.style.contains(RunStyle::HTML) || run.style.contains(RunStyle::SYNTAX) {
                continue;
            }
            let s = run.range.start.max(content.start);
            let e = run.range.end.min(content.end);
            if s < e && is_br_tag(&rope.slice(s..e)) {
                annotations.replacements.push(TextReplacement {
                    range: s..e,
                    display: "\n".to_owned(),
                });
            }
        }
        annotations
            .replacements
            .sort_by_key(|r| (r.range.start, r.range.end));
    }

    let cell_embeds = extract_table_cell_embeds(rope, syntax, table_range, content);
    let mut embed_ranges: Vec<Option<Range<usize>>> = vec![None; cell_embeds.len()];
    let mut embed_placed: Vec<bool> = vec![false; cell_embeds.len()];

    for run in runs {
        if run.style.contains(RunStyle::SYNTAX) {
            continue;
        }
        let start = run.range.start.max(content.start);
        let end = run.range.end.min(content.end);
        if start < end {
            // Any earlier empty-alt image whose source ended at or before this run
            // anchors cleanly at `out.len()` right before this run starts.
            for (ei, emb) in cell_embeds.iter().enumerate() {
                if !embed_placed[ei] && emb.node_range.end <= start {
                    embed_ranges[ei] = Some(out.len()..out.len());
                    embed_placed[ei] = true;
                }
            }

            let slice = rope.slice(start..end);
            let local_start = out.len();
            let run_range = start..end;
            let html_proj = (!annotations.replacements.is_empty())
                .then(|| {
                    RunProjection::build(&run_range, &slice, local_start, &annotations.replacements)
                })
                .flatten();
            if let Some(proj) = &html_proj {
                out.push_str(&proj.rendered_text);
            } else {
                out.push_str(&slice);
            }
            let local_end = out.len();

            // Record text range occupied by any CST image node overlapping this run.
            for (ei, emb) in cell_embeds.iter().enumerate() {
                if start >= emb.node_range.start && end <= emb.node_range.end {
                    match &mut embed_ranges[ei] {
                        Some(r) => r.end = local_end,
                        slot @ None => *slot = Some(local_start..local_end),
                    }
                    embed_placed[ei] = true;
                }
            }

            if run.style.contains(RunStyle::MATH)
                && let Some((math_idx, sp)) = table_math
                    .iter()
                    .enumerate()
                    .find(|(_, sp)| start >= sp.body.start && end <= sp.body.end)
            {
                let trimmed = rope.slice(sp.body.clone()).trim().to_owned();
                if !trimmed.is_empty() {
                    if active_math_idx == Some(math_idx)
                        && let Some(prev) = math_spans.last_mut()
                    {
                        prev.range.end = local_end;
                    } else {
                        math_spans.push(CellMathSpan {
                            range: local_start..local_end,
                            source: trimmed,
                            display: sp.display,
                        });
                        active_math_idx = Some(math_idx);
                    }
                    continue;
                }
            }
            active_math_idx = None;

            if local_end > local_start {
                let is_inside_image = cell_embeds
                    .iter()
                    .any(|emb| start >= emb.node_range.start && end <= emb.node_range.end);
                if !is_inside_image
                    && (run.link.is_some()
                        || run.style.intersects(
                            RunStyle::STRONG
                                | RunStyle::EMPHASIS
                                | RunStyle::CODE
                                | RunStyle::LINK
                                | RunStyle::STRIKETHROUGH
                                | RunStyle::HIGHLIGHT
                                | RunStyle::FOOTNOTE_REF
                                | RunStyle::SUPERSCRIPT
                                | RunStyle::SUBSCRIPT
                                | RunStyle::TERM_REF,
                        ))
                {
                    spans.push(CellRunSpan {
                        range: local_start..local_end,
                        buf_range: run_range.clone(),
                        style: run.style,
                        link: run.link.as_ref().map(|l| l.destination.clone()),
                    });
                }
                if !annotations.styles.is_empty() {
                    for st in &annotations.styles {
                        if st.range.end <= start || st.range.start >= end {
                            continue;
                        }
                        let mapped = if let Some(proj) = &html_proj {
                            proj.map_source_range(&st.range, &out)
                        } else {
                            let ov_s = st.range.start.max(start);
                            let ov_e = st.range.end.min(end);
                            if ov_s < ov_e {
                                let s_off = local_start
                                    + (ov_s.get() - start.get()).min(local_end - local_start);
                                let e_off = local_start
                                    + (ov_e.get() - start.get()).min(local_end - local_start);
                                (s_off < e_off
                                    && out.is_char_boundary(s_off)
                                    && out.is_char_boundary(e_off))
                                .then_some(s_off..e_off)
                            } else {
                                None
                            }
                        };
                        if let Some(r) = mapped {
                            safe_html_spans.push(CellSafeHtmlSpan {
                                range: r,
                                kind: st.kind,
                            });
                        }
                    }
                }
            }
        }
    }

    let mut image_spans = Vec::with_capacity(cell_embeds.len());
    for (ei, emb) in cell_embeds.into_iter().enumerate() {
        let range = embed_ranges[ei].clone().unwrap_or(out.len()..out.len());
        image_spans.push(CellImageSpan {
            range,
            destination: emb.destination,
            alt: emb.alt,
            width_px: emb.size_spec.and_then(|s| match s {
                crate::rich_islands::media::ImageSizeSpec::Pixels(px) => {
                    Some(px.round().max(1.0) as u32)
                }
                crate::rich_islands::media::ImageSizeSpec::Percent(_) => None,
            }),
        });
    }

    (out, spans, math_spans, image_spans, safe_html_spans)
}
