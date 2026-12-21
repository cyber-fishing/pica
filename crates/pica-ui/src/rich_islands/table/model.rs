//! Projected 2D table data model and rich inline cell span extraction.

use std::ops::Range;

use pica_buffer::{BufferOffset, Revision, Rope, TextSource};
use pica_editor::{ColumnAlignment, PaneId, Run, RunStyle, SessionError, TableError, TableView};
#[cfg(test)]
use pica_editor::{Leaf, LeafKind};
use pica_markdown::{RedNode, SyntaxKind, SyntaxTree};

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
    /// Precomputed per-pane key shared by the table, its cells and the menu.
    key: String,
    /// Exact source byte range covering the entire table node.
    pub range: Range<BufferOffset>,
    /// Projected cells present in the header. Missing cells stay implicit.
    pub header: Vec<String>,
    /// Inline styles for each header cell, aligned with [`Self::header`].
    pub header_spans: Vec<Vec<CellRunSpan>>,
    /// Inline LaTeX math spans for each header cell, aligned with [`Self::header`].
    pub header_math: Vec<Vec<CellMathSpan>>,
    /// Inline image spans for each header cell, aligned with [`Self::header`].
    pub header_images: Vec<Vec<CellImageSpan>>,
    /// Safe inline HTML style spans for each header cell, aligned with [`Self::header`].
    pub header_safe_html: Vec<Vec<CellSafeHtmlSpan>>,
    /// Projected cells present in each row. Missing cells stay implicit.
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
    pub cell_ranges: Vec<Vec<Range<BufferOffset>>>,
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
        Some(Self::from_table(
            rope, syntax, &table, &leaf.runs, revision, "",
        ))
    }

    /// Builds a [`TableModel`] directly from a [`TableView`] and its projected `runs`.
    #[must_use]
    pub(crate) fn from_table(
        rope: &Rope,
        syntax: &SyntaxTree,
        table: &TableView,
        runs: &[Run],
        _revision: Revision,
        key_prefix: &str,
    ) -> Self {
        let columns = table.display_column_count();
        let schema_columns = table.column_count();
        let table_range = table.range();
        let table_math_spans = inline_math_spans(rope, runs);
        let body_count = table.body_row_count();
        let mut header = Vec::new();
        let mut header_spans = Vec::new();
        let mut header_math = Vec::new();
        let mut header_images = Vec::new();
        let mut header_safe_html = Vec::new();
        let mut body = Vec::with_capacity(body_count);
        let mut body_spans = Vec::with_capacity(body_count);
        let mut body_math = Vec::with_capacity(body_count);
        let mut body_images = Vec::with_capacity(body_count);
        let mut body_safe_html = Vec::with_capacity(body_count);
        let mut cell_ranges = Vec::with_capacity(body_count + 1);

        // Run ranges are ordered. Restrict projection to the runs touching
        // this cell, including any run shared by consecutive cells.
        for (r, (row, count)) in table.display_rows().enumerate() {
            let mut texts = Vec::with_capacity(count);
            let mut styles = Vec::with_capacity(count);
            let mut math = Vec::with_capacity(count);
            let mut images = Vec::with_capacity(count);
            let mut html = Vec::with_capacity(count);
            let mut ranges = Vec::with_capacity(count);
            for (c, cell) in row
                .child_nodes()
                .filter(|n| n.kind() == SyntaxKind::TableCell)
                .enumerate()
            {
                let Some(content) = table.cell_range(r, c) else {
                    continue;
                };
                let first = runs.partition_point(|run| run.range.end <= content.start);
                let used = runs[first..].partition_point(|run| run.range.start < content.end);
                let (txt, sp, formulas, imgs, tags) = projected_cell_rich(
                    rope,
                    syntax,
                    cell,
                    &runs[first..first + used],
                    &table_math_spans,
                    &content,
                );
                texts.push(txt);
                styles.push(sp);
                math.push(formulas);
                images.push(imgs);
                html.push(tags);
                ranges.push(content);
            }
            cell_ranges.push(ranges);
            if r == 0 {
                header = texts;
                header_spans = styles;
                header_math = math;
                header_images = images;
                header_safe_html = html;
            } else {
                body.push(texts);
                body_spans.push(styles);
                body_math.push(math);
                body_images.push(images);
                body_safe_html.push(html);
            }
        }
        Self {
            key: format!(
                "{key_prefix}{}",
                table_element_key(syntax, table_range.start)
            ),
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
    pub(crate) fn element_key(&self) -> &str {
        &self.key
    }

    /// Upgrades this table's element key to use `VirtualHeightTable`'s monotonic
    /// `stable_id` so even structural `Enter`/`Backspace` edits above the table
    /// never unmount and remount its Rune subtree.
    #[must_use]
    pub(crate) fn with_stable_block_id(
        mut self,
        stable_id: u64,
        syntax: &SyntaxTree,
        key_prefix: &str,
    ) -> Self {
        self.key = format!(
            "{key_prefix}{}",
            table_element_key_with_stable(syntax, self.range.start, Some(stable_id))
        );
        self
    }

    /// Pane key prefix (`""` or `"pane-N-"`) extracted from this table's key (#549).
    #[must_use]
    pub(crate) fn pane_prefix(&self) -> &str {
        self.key
            .find("rich-table-")
            .map_or("", |idx| &self.key[..idx])
    }
}

pub(crate) fn table_element_key(syntax: &SyntaxTree, start: BufferOffset) -> String {
    table_element_key_with_stable(syntax, start, None)
}

pub(crate) fn table_element_key_with_stable(
    syntax: &SyntaxTree,
    start: BufferOffset,
    stable_block_id: Option<u64>,
) -> String {
    let block_index = syntax.top_level_index_at(start).unwrap_or(0);
    let block_start = syntax
        .top_level_range(block_index)
        .map_or(0, |r| r.start.get());
    let rel = start.get().saturating_sub(block_start);
    match stable_block_id {
        Some(sid) => format!("rich-table-r-s{sid}-{rel}"),
        None => format!("rich-table-r-b{block_index}-{rel}"),
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn projected_cell_rich(
    rope: &Rope,
    syntax: &SyntaxTree,
    cell: RedNode,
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
    let math_start = table_math.partition_point(|span| span.body.end <= content.start);
    let math_len = table_math[math_start..].partition_point(|span| span.body.start < content.end);
    let table_math = &table_math[math_start..math_start + math_len];

    let mut annotations = if rope.slice(content.clone()).contains(['<', '&']) {
        collect_inline_rich_annotations_in_node(syntax, rope, cell.clone(), content, &[], true)
    } else {
        Default::default()
    };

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

    let cell_embeds = extract_table_cell_embeds(rope, syntax, &cell, content);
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
