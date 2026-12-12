//! Interactive CST-backed 2D GFM table island renderer, anchored actions menu,
//! live geometric operation previews, and pure `pica-editor` table mutations.
//!
//! Every cell text, alignment, and source range comes exclusively from
//! [`pica_editor::TableView`] and projected `Run`s; this module never re-parses
//! Markdown and never stores editable table text outside `DocumentSession`.

use std::ops::Range;
use std::rc::Rc;

use pica_buffer::{BufferOffset, Revision, Rope, SelectionSet, TextSource, UndoPolicy};
use pica_editor::{
    ColumnAlignment, DocumentChange, DocumentSession, PaneId, PaneState, ProjectionPolicy, Run,
    RunStyle, SessionError, TableError, TableMove, TableNavPolicy, TableNavigation, TableOp,
    TableView, table_rewrite,
};
#[cfg(test)]
use pica_editor::{Leaf, LeafKind};
use pica_markdown::SyntaxTree;
use rune::{
    Align, Color, Cursor, El, GridTrack, InlineBox, Phase, PointerButton, Side, Span,
    TextHighlight, TextStyle, Tx, col, el, icon, row, spacer, text,
};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Menu, Placement};

use crate::i18n::tr;
use crate::layout_engine::DocumentStyleSheet;
#[cfg(test)]
use crate::rich_islands::math::inline_math_box_sized;
use crate::rich_islands::math::{MathStore, inline_math_box_sized_mode, inline_math_spans};
use crate::rich_islands::media::{MediaIslandStore, MediaSlot, extract_table_cell_embeds};
use crate::theme::{WorkbenchTheme, focus_color};
use crate::view::{
    RunProjection, SafeInlineHtmlKind, TextReplacement, apply_safe_html_style,
    collect_inline_rich_annotations_in_node, is_br_tag,
};

/// Thickness in logical points of the geometric insertion preview bar.
const INSERT_PREVIEW_BAR_PT: f32 = 3.0;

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
        format!(
            "rich-table-r{}-{}",
            self.revision.get(),
            self.range.start.get()
        )
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn projected_cell_rich(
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

/// Transient UI state for one window's interactive table actions menu and preview overlay.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TableMenuState {
    /// Whether the anchored `rune_kit::Menu` is currently open.
    pub open: bool,
    /// Source byte range of the table the menu / active cell belongs to.
    pub table_range: Option<Range<BufferOffset>>,
    /// Currently hovered or focused [`TableOp`] driving the live geometric preview.
    pub hovered_op: Option<TableOp>,
    /// Active `(row, column)` cell (`0` = header row).
    pub active_cell: Option<(usize, usize)>,
}

impl TableMenuState {
    /// Creates a closed, unfocused table menu state.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Whether the menu is currently open for `range`.
    #[must_use]
    pub(crate) fn is_open_for(&self, range: &Range<BufferOffset>) -> bool {
        self.open && self.table_range.as_ref() == Some(range)
    }

    /// Active `(row, column)` cell when anchored to `range`.
    #[must_use]
    pub(crate) fn active_cell_for(&self, range: &Range<BufferOffset>) -> Option<(usize, usize)> {
        (self.table_range.as_ref() == Some(range))
            .then_some(self.active_cell)
            .flatten()
    }

    /// Currently previewed [`TableOp`] when the menu is open for `range`.
    #[must_use]
    pub(crate) fn hovered_op_for(&self, range: &Range<BufferOffset>) -> Option<&TableOp> {
        self.is_open_for(range)
            .then_some(self.hovered_op.as_ref())
            .flatten()
    }

    /// Opens the menu anchored to `range` with `cell` as the reference cell.
    pub(crate) fn open_for(&mut self, range: Range<BufferOffset>, cell: (usize, usize)) {
        self.open = true;
        self.table_range = Some(range);
        self.active_cell = Some(cell);
        self.hovered_op = None;
    }

    /// Toggles the menu for `range` at `cell`.
    pub(crate) fn toggle_for(&mut self, range: Range<BufferOffset>, cell: (usize, usize)) {
        if self.is_open_for(&range) {
            self.close();
        } else {
            self.open_for(range, cell);
        }
    }

    /// Focuses `cell` inside `range` without opening the menu.
    #[cfg(test)]
    pub(crate) fn set_active_cell(&mut self, range: Range<BufferOffset>, cell: (usize, usize)) {
        let same_table = self.table_range.as_ref() == Some(&range);
        self.table_range = Some(range);
        self.active_cell = Some(cell);
        if !same_table {
            self.open = false;
            self.hovered_op = None;
        }
    }

    /// Updates the hovered/focused preview operation.
    #[cfg(test)]
    pub(crate) fn set_hovered(&mut self, op: Option<TableOp>) {
        self.hovered_op = op;
    }

    /// Closes the menu and clears any hovered preview operation.
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.hovered_op = None;
    }

    /// Synchronizes active table/cell tracking with `pane`'s primary caret.
    pub(crate) fn sync_from_pane(&mut self, document: &DocumentSession, pane: &PaneState) {
        if pane.projection().is_read_only() || !pane.projection().is_rendered() {
            self.table_range = None;
            self.active_cell = None;
            self.close();
            return;
        }
        let primary = pane.selections().primary();
        if primary.anchor != primary.head {
            self.close();
            return;
        }
        let Some(table) = TableView::at(document.syntax(), primary.head) else {
            self.table_range = None;
            self.active_cell = None;
            self.close();
            return;
        };
        let Some(cell) = table.cell_at(primary.head) else {
            self.close();
            return;
        };
        let range = table.range();
        if self.table_range.as_ref() != Some(&range) {
            self.open = false;
            self.hovered_op = None;
        }
        self.table_range = Some(range);
        self.active_cell = Some(cell);
    }
}

/// One action entry in the 10-item table operations menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TableActionItem {
    /// Optional section header preceding this item (`Rows`, `Columns`, `Column Alignment`).
    pub section: Option<String>,
    /// Localized label (including disabled explanation when guarded).
    pub label: String,
    /// Structural operation executed when picked.
    pub op: TableOp,
    /// Whether the operation is valid for the reference cell.
    pub enabled: bool,
    /// Whether this alignment item matches the current column alignment.
    pub checked: bool,
    /// Whether this item is destructive (`Delete Row` / `Delete Column`).
    pub danger: bool,
}

/// Builds all 10 [`TableOp`] menu entries for `(row, column)` with header and
/// last-column disable guards.
#[must_use]
pub(crate) fn table_action_items(
    row: usize,
    column: usize,
    schema_columns: usize,
    alignment: ColumnAlignment,
) -> [TableActionItem; 10] {
    let valid_col = column < schema_columns;
    let align_item =
        |target: ColumnAlignment, key: &str, section: Option<String>| TableActionItem {
            section,
            label: tr(key),
            op: TableOp::SetAlignment {
                column,
                alignment: target,
            },
            enabled: valid_col,
            checked: valid_col && alignment == target,
            danger: false,
        };

    [
        TableActionItem {
            section: Some(tr("table.rows")),
            label: tr(if row == 0 {
                "table.insert_row_above_header_disabled"
            } else {
                "table.insert_row_above"
            }),
            op: TableOp::InsertRow { at: row },
            enabled: row != 0,
            checked: false,
            danger: false,
        },
        TableActionItem {
            section: None,
            label: tr("table.insert_row"),
            op: TableOp::InsertRow { at: row + 1 },
            enabled: true,
            checked: false,
            danger: false,
        },
        TableActionItem {
            section: None,
            label: tr(if row == 0 {
                "table.delete_row_header_disabled"
            } else {
                "table.delete_row"
            }),
            op: TableOp::DeleteRow { row },
            enabled: row != 0,
            checked: false,
            danger: true,
        },
        TableActionItem {
            section: Some(tr("table.columns")),
            label: tr("table.insert_column_left"),
            op: TableOp::InsertColumn { at: column },
            enabled: valid_col,
            checked: false,
            danger: false,
        },
        TableActionItem {
            section: None,
            label: tr("table.insert_column"),
            op: TableOp::InsertColumn { at: column + 1 },
            enabled: valid_col,
            checked: false,
            danger: false,
        },
        TableActionItem {
            section: None,
            label: tr(if schema_columns <= 1 {
                "table.delete_column_last_disabled"
            } else {
                "table.delete_column"
            }),
            op: TableOp::DeleteColumn { column },
            enabled: valid_col && schema_columns > 1,
            checked: false,
            danger: true,
        },
        align_item(
            ColumnAlignment::None,
            "table.align_default",
            Some(tr("table.alignment")),
        ),
        align_item(ColumnAlignment::Left, "table.align_left", None),
        align_item(ColumnAlignment::Center, "table.align_center", None),
        align_item(ColumnAlignment::Right, "table.align_right", None),
    ]
}

/// Applies `op` to the table containing `pane`'s primary caret as a single undoable
/// boundary transaction on `document`.
#[cfg(test)]
pub(crate) fn apply_table_op(
    document: &mut DocumentSession,
    pane: PaneId,
    op: &TableOp,
) -> Result<DocumentChange, TableApplyError> {
    let head = document
        .pane(pane)
        .ok_or(TableApplyError::UnknownPane(pane))?
        .selections()
        .primary()
        .head;
    apply_table_op_at(document, pane, head, op)
}

/// Applies `op` to the table containing `table_offset` and commits it through `pane`.
pub(crate) fn apply_table_op_at(
    document: &mut DocumentSession,
    pane: PaneId,
    table_offset: BufferOffset,
    op: &TableOp,
) -> Result<DocumentChange, TableApplyError> {
    if document.pane(pane).is_none() {
        return Err(TableApplyError::UnknownPane(pane));
    }
    let table = TableView::at(document.syntax(), table_offset)
        .ok_or(TableApplyError::Table(TableError::NotATable))?;
    let tx = table_rewrite(document.text(), document.syntax(), &table, op)?
        .with_undo_policy(UndoPolicy::Boundary);
    let revision = document.revision();
    let change = document.commit(
        Some(pane),
        &tx,
        Some(revision),
        crate::state::monotonic_now_timestamp(),
    )?;
    document.break_undo_step();
    Ok(change)
}

/// Moves `pane`'s caret into cell `(row, column)` of the table at `table_start`
/// via [`TableNavPolicy::enter_cell`], committing a fill transaction when targeting
/// an omitted cell in a ragged short row.
pub(crate) fn enter_table_cell(
    document: &mut DocumentSession,
    pane: PaneId,
    table_start: BufferOffset,
    row: usize,
    column: usize,
) -> Result<bool, SessionError> {
    if document.pane(pane).is_none() {
        return Err(SessionError::UnknownPane(pane));
    }
    let Some(target) =
        TableNavPolicy::enter_cell(document.text(), document.syntax(), table_start, row, column)
    else {
        return Ok(false);
    };
    apply_table_move(document, pane, target)?;
    Ok(true)
}

/// Resolves one cell navigation key (`Tab`, `Shift+Tab`, `Up`, `Down`) at `pane`'s
/// caret via [`TableNavPolicy::resolve`].
///
/// Vertical (`Up` / `Down`) 2D table navigation is restricted strictly to editable
/// [`ProjectionPolicy::LiveWysiwyg`] panes so Raw Source keeps plain visual-line
/// motion without mutating ragged tables, and read-only panes never mutate.
pub(crate) fn navigate_table(
    document: &mut DocumentSession,
    pane: PaneId,
    direction: TableNavigation,
) -> Result<bool, SessionError> {
    let Some(pane_state) = document.pane(pane) else {
        return Err(SessionError::UnknownPane(pane));
    };
    let projection = pane_state.projection();
    if projection.is_read_only() {
        return Ok(false);
    }
    if matches!(direction, TableNavigation::Above | TableNavigation::Below)
        && projection != ProjectionPolicy::LiveWysiwyg
    {
        return Ok(false);
    }
    let primary = pane_state.selections().primary();
    if pane_state.selections().selections().len() != 1 || primary.anchor != primary.head {
        return Ok(false);
    }
    let Some(target) =
        TableNavPolicy::resolve(document.text(), document.syntax(), primary.head, direction)
    else {
        return Ok(false);
    };
    if matches!(target, TableMove::Caret(dest) if dest == primary.head) {
        return Ok(false);
    }
    apply_table_move(document, pane, target)?;
    Ok(true)
}

/// Tactile `Tab` / `Shift+Tab` inside a Live 2D table: pressing `Tab` in the
/// bottom-right cell appends a fresh blank row and lands the caret in its first
/// cell; every other cell delegates to [`navigate_table`].
pub(crate) fn table_tab_or_append_row(
    document: &mut DocumentSession,
    pane: PaneId,
    shift: bool,
) -> Result<bool, SessionError> {
    if !shift
        && let Some(pane_state) = document.pane(pane)
        && pane_state.selections().selections().len() == 1
        && pane_state.selections().primary().is_empty()
    {
        let head = pane_state.selections().primary().head;
        if let Some(table) = TableView::at(document.syntax(), head)
            && let Some((row, col)) = table.cell_at(head)
        {
            let total_rows = table.body_row_count() + 1;
            let cols = table.display_column_count();
            if cols > 0 && row + 1 == total_rows && col + 1 == cols {
                let table_start = table.range().start;
                if apply_table_op_at(
                    document,
                    pane,
                    table_start,
                    &TableOp::InsertRow { at: total_rows },
                )
                .is_ok()
                {
                    let _ = enter_table_cell(document, pane, table_start, total_rows, 0);
                    return Ok(true);
                }
            }
        }
    }
    let dir = if shift {
        TableNavigation::Previous
    } else {
        TableNavigation::Next
    };
    navigate_table(document, pane, dir)
}

/// Tactile `Enter` inside a Live 2D table cell: moves to the cell directly below,
/// appends a new blank row when pressing `Enter` on a non-empty last row, or exits
/// cleanly after the table when the last body row is already blank.
pub(crate) fn table_enter_row(
    document: &mut DocumentSession,
    pane: PaneId,
) -> Result<bool, SessionError> {
    let Some(pane_state) = document.pane(pane) else {
        return Err(SessionError::UnknownPane(pane));
    };
    let primary = pane_state.selections().primary();
    if pane_state.selections().selections().len() != 1 || !primary.is_empty() {
        return Ok(false);
    }
    let head = primary.head;
    let Some(table) = TableView::at(document.syntax(), head) else {
        return Ok(false);
    };
    let Some((row, col)) = table.cell_at(head) else {
        return Ok(false);
    };
    let total_rows = table.body_row_count() + 1;
    let table_start = table.range().start;
    if row + 1 < total_rows {
        return enter_table_cell(document, pane, table_start, row + 1, col);
    }
    let cols = table.display_column_count();
    let last_row_empty = row > 0
        && (0..cols).all(|c| {
            table
                .cell_range(row, c)
                .is_none_or(|r| document.text().slice(r).trim().is_empty())
        });
    if last_row_empty {
        let after_table = table.range().end;
        if let Some(state) = document.pane_mut(pane) {
            state.set_selections(SelectionSet::caret(after_table));
        }
        return Ok(true);
    }
    if apply_table_op_at(
        document,
        pane,
        table_start,
        &TableOp::InsertRow { at: total_rows },
    )
    .is_ok()
    {
        let _ = enter_table_cell(document, pane, table_start, total_rows, 0);
        return Ok(true);
    }
    Ok(false)
}

fn apply_table_move(
    document: &mut DocumentSession,
    pane: PaneId,
    target: TableMove,
) -> Result<(), SessionError> {
    match target {
        TableMove::Caret(offset) => {
            if let Some(state) = document.pane_mut(pane) {
                state.set_selections(SelectionSet::caret(offset));
            }
            document.break_undo_step();
        }
        TableMove::Fill(tx) => {
            let tx = tx.with_undo_policy(UndoPolicy::Boundary);
            let revision = document.revision();
            let _ = document.commit(
                Some(pane),
                &tx,
                Some(revision),
                crate::state::monotonic_now_timestamp(),
            )?;
            document.break_undo_step();
        }
    }
    Ok(())
}

type TableCellClickCb<S> = Rc<dyn Fn(&mut S, Range<BufferOffset>, usize, usize, &mut Tx)>;
type TableToggleMenuCb<S> = Rc<dyn Fn(&mut S, Range<BufferOffset>, (usize, usize), &mut Tx)>;
type TableCloseMenuCb<S> = Rc<dyn Fn(&mut S, &mut Tx)>;
type TableHoverOpCb<S> = Rc<dyn Fn(&mut S, Option<TableOp>, &mut Tx)>;
type TableApplyOpCb<S> = Rc<dyn Fn(&mut S, Range<BufferOffset>, TableOp, &mut Tx)>;
type TableOpenDefinitionCb<S> = Rc<dyn Fn(&mut S, crate::definitions::DefinitionPopover, &mut Tx)>;
type TableFollowLinkCb<S> = Rc<dyn Fn(&mut S, &str, &mut Tx)>;
type TablePresentationCb<S> =
    Rc<dyn Fn(&mut S, String, usize, usize, crate::sidecar_host::TableOverlayOp, &mut Tx)>;
type TableLiveResizeCb<S> = Rc<dyn Fn(&mut S, Option<(String, usize, f32)>, &mut Tx)>;

/// Event callbacks wired by the host view into [`table_island_view`].
pub(crate) struct TableCallbacks<S: 'static> {
    /// Fired when the user clicks a table cell `(table_range, row, column)`.
    pub on_cell_click: TableCellClickCb<S>,
    /// Fired when the user toggles the floating table actions trigger or right-clicks a cell.
    pub on_toggle_menu: TableToggleMenuCb<S>,
    /// Fired when the menu closes (Escape, outside press, or after selecting an action).
    pub on_close_menu: TableCloseMenuCb<S>,
    /// Fired when a menu item gains/loses hover or keyboard focus for live preview painting.
    pub on_hover_op: TableHoverOpCb<S>,
    /// Fired when an enabled [`TableOp`] is committed from the menu.
    pub on_apply_op: TableApplyOpCb<S>,
    /// Optional handler opening an anchored footnote/term popover from a table cell.
    pub on_open_definition: Option<TableOpenDefinitionCb<S>>,
    /// Optional handler following a Markdown link on `Cmd/Ctrl+Click` inside a non-active cell.
    pub on_follow_link: Option<TableFollowLinkCb<S>>,
    /// Optional handler persisting display-only presentation overlays (never mutates `.md`).
    pub on_presentation: Option<TablePresentationCb<S>>,
    /// Optional handler updating transient live column-resize preview during header drag.
    pub on_live_resize: Option<TableLiveResizeCb<S>>,
}

/// Live projected text, inline spans, caret, IME preedit, and highlights for the
/// single table cell currently containing the editor's caret/selection.
pub(crate) struct ActiveCellDisplay {
    /// Active `(row, column)` cell (`0` = header row).
    pub cell: (usize, usize),
    /// Projected visible text (including any revealed inline delimiters and IME preedit).
    pub text: String,
    /// Styled inline spans derived from CST runs and IME preedit.
    pub spans: Vec<Span>,
    /// Strikethrough byte ranges.
    pub strikes: Vec<(usize, usize, Option<Color>)>,
    /// Superscript / subscript vertical baseline offsets.
    pub baseline_offsets: Vec<(Range<usize>, f32)>,
    /// Keycap or inline box decorations (e.g. `<kbd>`).
    pub span_boxes: Vec<(Range<usize>, rune::SpanBox)>,
    /// Zero-width inline anchors (e.g. for live floating `$math$` edit micro-popovers).
    pub inline_anchors: Vec<(usize, f32, El)>,
    /// Caret byte offset within `text`, if inside this cell.
    pub caret_at: Option<usize>,
    /// Selection, find-match, inline-code, diagnostic, and agent highlights.
    pub highlights: Vec<(Range<usize>, Color)>,
    /// Caret mount and blink display state for this active table cell.
    pub caret: crate::view::CaretDisplay,
    /// Stable leaf-compatible element key (`leaf-{start}-{end}-{idx}`) for pointer offset hits.
    pub leaf_key: String,
}

/// Renders an interactive, accessible 2D CST-backed GFM table with:
/// - `role="table"`, `row_count`, `column_count`, `row_index`, `column_index`
/// - GFM alignments, header/zebra styling, cell click & right-click menu entry
/// - Live geometric preview highlight bars/tints for hovered/focused [`TableOp`]s
/// - Floating [`El::anchored_fit`] trigger button + [`rune_kit::Menu`] mounted in `overlay_layer`
#[cfg(test)]
#[must_use]
pub(crate) fn table_island_view<S: 'static>(
    model: &TableModel,
    menu_state: &TableMenuState,
    theme: WorkbenchTheme,
    callbacks: TableCallbacks<S>,
    overlay_layer: &mut Vec<El>,
) -> El {
    table_island_view_configured(model, menu_state, theme, callbacks, overlay_layer, true)
}

/// Renders an interactive 2D CST-backed GFM table, optionally omitting the
/// structural row/column operations trigger when `table_operations` is disabled.
#[cfg(test)]
#[must_use]
pub(crate) fn table_island_view_configured<S: 'static>(
    model: &TableModel,
    menu_state: &TableMenuState,
    theme: WorkbenchTheme,
    callbacks: TableCallbacks<S>,
    overlay_layer: &mut Vec<El>,
    show_ops_menu: bool,
) -> El {
    table_island_view_with_edit(
        model,
        menu_state,
        theme,
        callbacks,
        Some(overlay_layer),
        show_ops_menu,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
    )
}

/// Renders an interactive 2D GFM table that remains a crisp 2D grid even while
/// the caret or selection is actively editing one cell (`active_edit`).
#[must_use]
#[allow(clippy::too_many_arguments)]
pub(crate) fn table_island_view_with_edit<S: 'static>(
    model: &TableModel,
    menu_state: &TableMenuState,
    theme: WorkbenchTheme,
    callbacks: TableCallbacks<S>,
    overlay_layer: Option<&mut Vec<El>>,
    show_ops_menu: bool,
    active_edit: Option<&ActiveCellDisplay>,
    math_ctx: Option<TableMathContext<'_>>,
    media_ctx: Option<TableMediaContext<'_>>,
    glossary: Option<&pica_markdown::GlossaryIndex>,
    stylesheet: Option<&DocumentStyleSheet>,
    selection: Option<&Range<BufferOffset>>,
    pres_ctx: Option<TablePresentationContext<'_>>,
) -> El {
    let fallback_sheet;
    let sheet = match stylesheet {
        Some(s) => s,
        None => {
            fallback_sheet = DocumentStyleSheet::resolve(
                theme,
                &pica_settings::TypographySettings::default(),
                &pica_settings::SyntaxStylesSettings::default(),
            );
            &fallback_sheet
        }
    };
    let columns = model.columns.max(1);
    let rows = model.rows();
    let table_key = model.element_key();
    let menu_key = format!("{table_key}-actions");
    let is_open = menu_state.is_open_for(&model.range);
    let active_cell = active_edit
        .map(|edit| edit.cell)
        .or_else(|| menu_state.active_cell_for(&model.range));
    let preview_op = menu_state.hovered_op_for(&model.range);

    let outline_color = if is_open {
        theme.accent.alpha(0.55)
    } else {
        Color::TRANSPARENT
    };
    let merges = valid_merges(pres_ctx.as_ref(), rows, columns);
    let (col_widths, tracks, total_min_w, has_custom_sizing) =
        compute_column_tracks(model, pres_ctx.as_ref(), !merges.is_empty());
    let show_any_menu = show_ops_menu;
    let inline_corner_trigger = show_any_menu && overlay_layer.is_none();

    let header_font = sheet.table_header_font;
    let body_font = sheet.table_body_font;

    let mut grid = col().w_full();
    if total_min_w > 680.0 || has_custom_sizing {
        grid = grid.min_w(total_min_w);
    }

    if matches!(preview_op, Some(TableOp::InsertRow { at: 0 })) {
        grid = grid.child(insert_row_bar(&table_key, 0, theme));
    }

    let mut header_row = build_row(
        model,
        0,
        true,
        &model.header,
        &model.header_spans,
        &model.header_math,
        &model.header_images,
        &model.header_safe_html,
        columns,
        &col_widths,
        &tracks,
        &merges,
        pres_ctx.as_ref(),
        header_font,
        active_cell,
        active_edit,
        preview_op,
        inline_corner_trigger,
        theme,
        sheet,
        math_ctx,
        media_ctx,
        glossary,
        selection,
        &callbacks,
    );
    if model.body.len() >= 6 {
        header_row = header_row.sticky_top(0.0).stuck_shadow(rune::Shadow {
            x: 0.0,
            y: 1.0,
            blur: 4.0,
            spread: 0.0,
            color: Color::BLACK.alpha(if theme.dark { 0.28 } else { 0.08 }),
            inset: false,
        });
    }
    grid = grid.child(header_row);

    for (idx, cells) in model.body.iter().enumerate() {
        let row_idx = idx + 1;
        if matches!(preview_op, Some(TableOp::InsertRow { at }) if *at == row_idx) {
            grid = grid.child(insert_row_bar(&table_key, row_idx, theme));
        }
        let row_spans = model.body_spans.get(idx).map_or(&[][..], Vec::as_slice);
        let row_math = model.body_math.get(idx).map_or(&[][..], Vec::as_slice);
        let row_images = model.body_images.get(idx).map_or(&[][..], Vec::as_slice);
        let row_safe_html = model.body_safe_html.get(idx).map_or(&[][..], Vec::as_slice);
        grid = grid.child(build_row(
            model,
            row_idx,
            false,
            cells,
            row_spans,
            row_math,
            row_images,
            row_safe_html,
            columns,
            &col_widths,
            &tracks,
            &merges,
            pres_ctx.as_ref(),
            body_font,
            active_cell,
            active_edit,
            preview_op,
            false,
            theme,
            sheet,
            math_ctx,
            media_ctx,
            glossary,
            selection,
            &callbacks,
        ));
    }

    if matches!(preview_op, Some(TableOp::InsertRow { at }) if *at >= rows) {
        grid = grid.child(insert_row_bar(&table_key, rows, theme));
    }

    if inline_corner_trigger {
        let ref_cell = active_cell.unwrap_or((0, 0));
        let trigger =
            build_table_menu_trigger(model, &menu_key, ref_cell, is_open, theme, &callbacks);
        grid = grid.child(
            el().key(format!("{table_key}-corner-ops"))
                .pin(None, Some(4.0), Some(6.0), None)
                .child(trigger),
        );
    }

    let mut table = col()
        .key(table_key.clone())
        .role("table")
        .label(format!("Table: {rows} rows, {columns} columns"))
        .row_count(rows)
        .column_count(columns)
        .w_full()
        .fill(sheet.table.background.unwrap_or(theme.paper))
        .border(if is_open { 1.0 } else { 0.0 }, outline_color)
        .radius(sheet.table.radius)
        .clip_rounded(sheet.table.radius);

    table = table.child(el().w_full().min_w(0.0).scroll_x().child(grid));

    // Mount floating anchored trigger (`El::anchored_fit`) and `rune_kit::Menu` in `overlay_layer`.
    if show_any_menu && let Some(layer) = overlay_layer {
        let ref_cell = active_cell.unwrap_or((0, 0));
        mount_table_menu(
            model,
            &table_key,
            &menu_key,
            ref_cell,
            is_open,
            show_ops_menu,
            preview_op,
            pres_ctx.as_ref(),
            &col_widths,
            theme,
            &callbacks,
            layer,
        );
    }

    table
}

/// Mounts only the open `rune_kit::Menu` overlay for `model` (used by virtualized
/// documents where individual row builders do not own the top-level `overlays` vector).
#[allow(clippy::too_many_arguments)]
pub(crate) fn mount_active_table_menu_overlay<S: 'static>(
    model: &TableModel,
    menu_state: &TableMenuState,
    show_ops_menu: bool,
    pres_ctx: Option<TablePresentationContext<'_>>,
    theme: WorkbenchTheme,
    callbacks: &TableCallbacks<S>,
    overlay_layer: &mut Vec<El>,
) {
    if !menu_state.is_open_for(&model.range) {
        return;
    }
    let table_key = model.element_key();
    let menu_key = format!("{table_key}-actions");
    let ref_cell = menu_state.active_cell_for(&model.range).unwrap_or((0, 0));
    let preview_op = menu_state.hovered_op_for(&model.range);
    let merges = valid_merges(pres_ctx.as_ref(), model.rows(), model.columns.max(1));
    let (col_widths, _, _, _) = compute_column_tracks(model, pres_ctx.as_ref(), !merges.is_empty());
    mount_table_menu_overlay(
        model,
        &menu_key,
        ref_cell,
        show_ops_menu,
        preview_op,
        pres_ctx.as_ref(),
        &col_widths,
        theme,
        callbacks,
        overlay_layer,
    );
}

fn insert_row_bar(table_key: &str, at: usize, theme: WorkbenchTheme) -> El {
    el().key(format!("{table_key}-preview-insert-row-{at}"))
        .w_full()
        .h(INSERT_PREVIEW_BAR_PT)
        .fill(theme.accent)
        .a11y_hidden()
}

/// Validates persisted display-only cell merges against `(rows, columns)` and
/// drops any out-of-bounds or overlapping spans so display layout never glitches.
fn valid_merges(
    pres_ctx: Option<&TablePresentationContext<'_>>,
    rows: usize,
    columns: usize,
) -> Vec<pica_workspace::CellMerge> {
    let Some(pres) = pres_ctx.and_then(|p| p.presentation) else {
        return Vec::new();
    };
    let mut accepted: Vec<pica_workspace::CellMerge> = Vec::new();
    for m in &pres.merges {
        if m.row_span == 0
            || m.col_span == 0
            || (m.row_span == 1 && m.col_span == 1)
            || m.row + m.row_span > rows
            || m.col + m.col_span > columns
        {
            continue;
        }
        let overlaps = accepted.iter().any(|e| {
            e.row < m.row + m.row_span
                && m.row < e.row + e.row_span
                && e.col < m.col + m.col_span
                && m.col < e.col + e.col_span
        });
        if !overlaps {
            accepted.push(m.clone());
        }
    }
    accepted
}

/// Estimates proportional CSS grid tracks (`minmax(min, share fr)`) from cell
/// contents plus any fingerprint-guarded sidecar `widths` / `nowrap` overlays.
fn compute_column_tracks(
    model: &TableModel,
    pres_ctx: Option<&TablePresentationContext<'_>>,
    has_merges: bool,
) -> (Vec<f32>, Vec<GridTrack>, f32, bool) {
    let cols = model.columns.max(1);
    let mut max_ems = vec![4.0_f32; cols];
    let measure = |s: &str| -> f32 {
        s.split('\n')
            .map(|line| {
                let mut width = 0.0_f32;
                for ch in line.chars() {
                    width += if (ch as u32) >= 0x1100 { 1.85 } else { 0.95 };
                }
                width
            })
            .fold(0.0_f32, f32::max)
    };
    for (c, cell) in model.header.iter().enumerate() {
        if let Some(slot) = max_ems.get_mut(c) {
            *slot = slot.max(measure(cell));
            if model.header_images.get(c).is_some_and(|v| !v.is_empty()) {
                *slot = slot.max(10.0);
            }
        }
    }
    for (r_idx, row_cells) in model.body.iter().enumerate() {
        for (c, cell) in row_cells.iter().enumerate() {
            if let Some(slot) = max_ems.get_mut(c) {
                *slot = slot.max(measure(cell));
                if model
                    .body_images
                    .get(r_idx)
                    .and_then(|row| row.get(c))
                    .is_some_and(|v| !v.is_empty())
                {
                    *slot = slot.max(10.0);
                }
            }
        }
    }
    let min_cap = if cols >= 6 { 180.0 } else { 220.0 };
    let pres = pres_ctx.and_then(|p| p.presentation);
    let live_resize = pres_ctx.and_then(|p| p.live_resize);
    let mut has_custom = false;
    let mut col_widths = Vec::with_capacity(cols);
    for (c, &em) in max_ems.iter().enumerate() {
        let explicit = live_resize
            .filter(|(lc, _)| *lc == c)
            .map(|(_, w)| w)
            .or_else(|| pres.and_then(|p| p.widths.get(c).copied().flatten()));
        let is_nowrap = pres.is_some_and(|p| p.nowrap.get(c).copied().unwrap_or(false));
        let w = if let Some(ew) = explicit {
            has_custom = true;
            ew.clamp(
                crate::sidecar_host::TABLE_COL_WIDTH_MIN,
                crate::sidecar_host::TABLE_COL_WIDTH_MAX,
            )
        } else if is_nowrap {
            has_custom = true;
            (em * 8.4 + 34.0).clamp(96.0, 420.0)
        } else {
            (em * 7.8 + 28.0).clamp(72.0, min_cap)
        };
        col_widths.push(w);
    }
    let proportional = has_custom || has_merges;
    let mut tracks = Vec::with_capacity(cols);
    let mut total_min = 0.0_f32;
    for (&w, &em) in col_widths.iter().zip(max_ems.iter()) {
        total_min += w;
        let share = if proportional {
            (w / 10.0).max(1.0)
        } else {
            em.clamp(4.0, 32.0)
        };
        tracks.push(GridTrack::new(w, share));
    }
    (col_widths, tracks, total_min, has_custom)
}

#[allow(clippy::too_many_arguments)]
fn build_row<S: 'static>(
    model: &TableModel,
    row_idx: usize,
    is_header: bool,
    cells: &[String],
    row_spans: &[Vec<CellRunSpan>],
    row_math: &[Vec<CellMathSpan>],
    row_images: &[Vec<CellImageSpan>],
    row_safe_html: &[Vec<CellSafeHtmlSpan>],
    columns: usize,
    col_widths: &[f32],
    tracks: &[GridTrack],
    merges: &[pica_workspace::CellMerge],
    pres_ctx: Option<&TablePresentationContext<'_>>,
    font: TextStyle,
    active_cell: Option<(usize, usize)>,
    active_edit: Option<&ActiveCellDisplay>,
    preview_op: Option<&TableOp>,
    reserve_corner_trigger: bool,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    math_ctx: Option<TableMathContext<'_>>,
    media_ctx: Option<TableMediaContext<'_>>,
    glossary: Option<&pica_markdown::GlossaryIndex>,
    selection: Option<&Range<BufferOffset>>,
    callbacks: &TableCallbacks<S>,
) -> El {
    let delete_row_hit = matches!(preview_op, Some(TableOp::DeleteRow { row }) if *row == row_idx);
    let is_last_row = row_idx + 1 == model.rows();

    let row_fill = if delete_row_hit {
        theme.error.alpha(if theme.dark { 0.24 } else { 0.16 })
    } else if is_header {
        theme.ink.alpha(if theme.dark { 0.028 } else { 0.024 })
    } else {
        Color::TRANSPARENT
    };

    let bottom_rule = if is_last_row {
        0.0
    } else {
        sheet.table.border_bottom.max(0.0)
    };
    let left_accent = if delete_row_hit { 3.0 } else { 0.0 };

    let mut row_tracks: Vec<GridTrack> = Vec::with_capacity(columns);
    let mut row_children: Vec<El> = Vec::with_capacity(columns);
    let mut col_idx = 0_usize;
    while col_idx < columns {
        let cover = merges
            .iter()
            .find(|m| crate::sidecar_host::merge_covers(m, row_idx, col_idx));
        let (span, is_continuation, anchor_cell, merged_down) = match cover {
            Some(m) if m.col == col_idx => {
                let s = m.col_span.min(columns - col_idx).max(1);
                let cont = row_idx > m.row;
                let down = row_idx + 1 < m.row + m.row_span;
                (s, cont, (m.row, m.col), down)
            }
            Some(_) => {
                col_idx += 1;
                continue;
            }
            None => (1, false, (row_idx, col_idx), false),
        };
        if span == 1 {
            if let Some(t) = tracks.get(col_idx) {
                row_tracks.push(*t);
            }
        } else {
            let span_w: f32 = col_widths[col_idx..col_idx + span].iter().sum();
            row_tracks.push(GridTrack::new(span_w, (span_w / 10.0).max(1.0)));
        }

        if is_continuation {
            row_children.push(build_merged_continuation_cell(
                model,
                row_idx,
                col_idx,
                anchor_cell,
                font,
                theme,
                sheet,
                callbacks,
            ));
        } else {
            let value = cells.get(col_idx).map_or("", String::as_str);
            let spans = row_spans.get(col_idx).map_or(&[][..], Vec::as_slice);
            let cell_math = row_math.get(col_idx).map_or(&[][..], Vec::as_slice);
            let cell_images = row_images.get(col_idx).map_or(&[][..], Vec::as_slice);
            let cell_safe_html = row_safe_html.get(col_idx).map_or(&[][..], Vec::as_slice);
            let cell_edit = active_edit.filter(|e| e.cell == (row_idx, col_idx));
            let extra_pr = reserve_corner_trigger && col_idx + span >= columns;
            let cur_w = col_widths.get(col_idx).copied().unwrap_or(120.0);
            let col_nowrap = pres_ctx
                .and_then(|p| p.presentation)
                .is_some_and(|p| p.nowrap.get(col_idx).copied().unwrap_or(false));
            row_children.push(build_cell(
                model,
                row_idx,
                col_idx,
                is_header,
                value,
                spans,
                cell_math,
                cell_images,
                cell_safe_html,
                align_of(model.alignment(col_idx)),
                font,
                active_cell == Some((row_idx, col_idx)),
                cell_edit,
                preview_op,
                extra_pr,
                col_nowrap,
                span > 1 || merged_down,
                cur_w,
                pres_ctx,
                theme,
                sheet,
                math_ctx,
                media_ctx,
                glossary,
                selection,
                callbacks,
            ));
        }
        col_idx += span;
    }

    row()
        .key(format!("{}-row-{row_idx}", model.element_key()))
        .role("row")
        .row_index(row_idx + 1)
        .w_full()
        .grid_columns(&row_tracks)
        .fill(row_fill)
        .border_sides(
            [0.0, 0.0, bottom_rule, left_accent],
            if delete_row_hit {
                theme.error
            } else if is_header {
                sheet.table.accent_color.alpha(0.85)
            } else {
                sheet.table.accent_color.alpha(0.45)
            },
        )
        .children(row_children)
}

#[allow(clippy::too_many_arguments)]
fn build_merged_continuation_cell<S: 'static>(
    model: &TableModel,
    row_idx: usize,
    col_idx: usize,
    anchor: (usize, usize),
    font: TextStyle,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    callbacks: &TableCallbacks<S>,
) -> El {
    let cell_px = sheet.table.padding_x.max(8.0);
    let cell_py = sheet.table.padding_y.max(5.0);
    let range_click = model.range.clone();
    let on_click = Rc::clone(&callbacks.on_cell_click);
    let range_ctx = model.range.clone();
    let on_ctx = Rc::clone(&callbacks.on_toggle_menu);
    col()
        .key(format!(
            "{}-r{row_idx}-c{col_idx}-merged",
            model.element_key()
        ))
        .role("cell")
        .column_index(col_idx + 1)
        .label(format!(
            "Merged continuation of row {}, column {}",
            anchor.0 + 1,
            anchor.1 + 1
        ))
        .min_w(0.0)
        .min_h((font.line_px() + cell_py * 2.0).max(32.0))
        .px(cell_px)
        .py(cell_py)
        .fill(theme.accent.alpha(if theme.dark { 0.05 } else { 0.03 }))
        .hover(theme.hover)
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            on_click(s, range_click.clone(), anchor.0, anchor.1, tx);
        })
        .on_secondary_press(move |s: &mut S, _pos, tx: &mut Tx| {
            on_ctx(s, range_ctx.clone(), (row_idx, col_idx), tx);
        })
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn build_cell<S: 'static>(
    model: &TableModel,
    row_idx: usize,
    col_idx: usize,
    is_header: bool,
    value: &str,
    cell_spans: &[CellRunSpan],
    cell_math: &[CellMathSpan],
    cell_images: &[CellImageSpan],
    cell_safe_html: &[CellSafeHtmlSpan],
    align: Align,
    font: TextStyle,
    is_active: bool,
    cell_edit: Option<&ActiveCellDisplay>,
    preview_op: Option<&TableOp>,
    reserve_right_pad: bool,
    col_nowrap: bool,
    is_merged_anchor: bool,
    current_col_width: f32,
    pres_ctx: Option<&TablePresentationContext<'_>>,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    math_ctx: Option<TableMathContext<'_>>,
    media_ctx: Option<TableMediaContext<'_>>,
    glossary: Option<&pica_markdown::GlossaryIndex>,
    selection: Option<&Range<BufferOffset>>,
    callbacks: &TableCallbacks<S>,
) -> El {
    let label = if !value.is_empty() {
        value.to_owned()
    } else if let Some(img) = cell_images.first() {
        if !img.alt.is_empty() {
            img.alt.clone()
        } else {
            img.destination
                .rsplit('/')
                .next()
                .unwrap_or(&img.destination)
                .to_owned()
        }
    } else {
        format!("Empty cell, row {}, column {}", row_idx + 1, col_idx + 1)
    };

    let cell_buf_range = model
        .cell_ranges
        .get(row_idx)
        .and_then(|r| r.get(col_idx))
        .and_then(|o| o.as_ref());
    let inactive_sel = selection.filter(|sel| {
        cell_edit.is_none()
            && sel.start < sel.end
            && (cell_buf_range.is_some_and(|cr| sel.start < cr.end && sel.end > cr.start)
                || (sel.start <= model.range.start && sel.end >= model.range.end))
    });

    let col_tint = match preview_op {
        Some(TableOp::DeleteColumn { column }) if *column == col_idx => {
            Some(theme.error.alpha(if theme.dark { 0.26 } else { 0.18 }))
        }
        Some(TableOp::SetAlignment { column, .. }) if *column == col_idx => {
            Some(theme.accent.alpha(if theme.dark { 0.20 } else { 0.14 }))
        }
        _ => inactive_sel.map(|_| theme.selection.alpha(if theme.dark { 0.32 } else { 0.24 })),
    };

    let insert_left = matches!(preview_op, Some(TableOp::InsertColumn { at }) if *at == col_idx);
    let insert_right = matches!(
        preview_op,
        Some(TableOp::InsertColumn { at }) if *at == model.columns && col_idx + 1 == model.columns
    );

    let cell_key = format!("{}-r{row_idx}-c{col_idx}", model.element_key());
    let cell_text_key = format!("{cell_key}-text");
    let cell_links_raw: Vec<(Range<usize>, String)> = cell_spans
        .iter()
        .filter_map(|cs| cs.link.as_ref().map(|d| (cs.range.clone(), d.clone())))
        .collect();

    let range_click = model.range.clone();
    let on_click = Rc::clone(&callbacks.on_cell_click);
    let on_follow_for_press = callbacks.on_follow_link.clone();
    let single_link_dest = (cell_links_raw.len() == 1).then(|| cell_links_raw[0].1.clone());
    let has_multi_links = cell_links_raw.len() > 1;
    let range_ctx = model.range.clone();
    let on_ctx = Rc::clone(&callbacks.on_toggle_menu);

    let cell_px = sheet.table.padding_x.max(8.0);
    let cell_py = sheet.table.padding_y.max(5.0);
    let mut cell = col()
        .key(cell_key.clone())
        .role(if is_header { "columnheader" } else { "cell" })
        .column_index(col_idx + 1)
        .label(label)
        .min_w(0.0)
        .min_h((font.line_px() + cell_py * 2.0).max(32.0))
        .pl(cell_px)
        .pr(if reserve_right_pad {
            cell_px.max(34.0)
        } else {
            cell_px
        })
        .py(cell_py)
        .clip_soft(0.0)
        .hover(theme.hover)
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            let mods = tx.mods();
            let mod_down = if cfg!(any(target_os = "macos", target_os = "ios")) {
                mods.cmd && !mods.ctrl
            } else {
                mods.ctrl
            };
            if mod_down && let Some(follow) = &on_follow_for_press {
                if let Some(dest) = &single_link_dest {
                    follow(s, dest, tx);
                    return;
                }
                if has_multi_links {
                    return;
                }
            }
            on_click(s, range_click.clone(), row_idx, col_idx, tx);
        })
        .on_secondary_press(move |s: &mut S, _pos, tx: &mut Tx| {
            on_ctx(s, range_ctx.clone(), (row_idx, col_idx), tx);
        });
    if inactive_sel.is_some() {
        cell = cell.focus_selected(true).a11y_selected(true);
    }

    if let Some(tint) = col_tint {
        cell = cell.fill(tint);
    } else if is_merged_anchor {
        cell = cell.fill(theme.accent.alpha(if theme.dark { 0.06 } else { 0.04 }));
    }

    if insert_left {
        cell = cell.border_sides([0.0, 0.0, 0.0, INSERT_PREVIEW_BAR_PT], theme.accent);
    } else if insert_right {
        cell = cell.border_sides([0.0, INSERT_PREVIEW_BAR_PT, 0.0, 0.0], theme.accent);
    } else if is_active {
        cell = cell.outline(1.5, -1.5, focus_color(theme));
    }

    if let Some(edit) = cell_edit {
        let cjk_styles = crate::theme::cjk_punctuation_span_styles(&edit.text, &edit.spans, None);
        let mut t = text(edit.text.clone())
            .key(edit.leaf_key.clone())
            .font(font)
            .color(theme.ink)
            .align(align)
            .w_full()
            .wrap_anywhere()
            .spans(edit.spans.clone())
            .strikes(edit.strikes.iter().copied());
        if !cjk_styles.is_empty() {
            t = t.span_styles(cjk_styles);
        }
        if !edit.baseline_offsets.is_empty() {
            t = t.span_baseline_offsets(edit.baseline_offsets.clone());
        }
        if !edit.span_boxes.is_empty() {
            t = t.span_boxes(edit.span_boxes.clone());
        }
        for (at, ah, anchor_el) in &edit.inline_anchors {
            t = t.inline(
                *at,
                InlineBox::new(0.0, *ah).baseline(*ah * 0.82),
                anchor_el.clone(),
            );
        }
        if let Some(at) = edit.caret_at
            && let crate::view::CaretDisplay::Visible {
                blink_on,
                live_fill,
                onscreen,
                ..
            } = &edit.caret
        {
            let (slot, bar) = crate::view::caret_slot(
                theme,
                font,
                *blink_on,
                live_fill,
                std::rc::Rc::clone(onscreen),
            );
            t = t.inline(at, slot, bar);
        }
        for (range, color) in &edit.highlights {
            t = t.text_highlight(TextHighlight::new(range.clone(), *color));
        }
        cell = cell.child(t);
    } else if !value.is_empty() || !cell_images.is_empty() {
        // Resolve ready inline math widgets, inline image thumbnails, and clickable
        // footnote chips (`[^id]`) for this cell in ascending byte order.
        let mut ready_widgets: Vec<(Range<usize>, f32, f32, f32, El)> = Vec::new();
        if let Some(mc) = math_ctx
            && !cell_math.is_empty()
        {
            for (idx, m) in cell_math.iter().enumerate() {
                if let Some((w, h, baseline, el)) = inline_math_box_sized_mode(
                    mc.store,
                    &m.source,
                    m.display,
                    font.size,
                    sheet.table.color,
                    mc.scale,
                    false,
                ) {
                    let math_key =
                        format!("{}-r{row_idx}-c{col_idx}-math-{idx}", model.element_key());
                    ready_widgets.push((
                        m.range.clone(),
                        w + 4.0,
                        h,
                        baseline,
                        row().key(math_key).px(2.0).items_center().child(el),
                    ));
                }
            }
        }
        if !cell_images.is_empty() {
            for (img_idx, img) in cell_images.iter().enumerate() {
                let img_key = format!("{cell_key}-img-{img_idx}");
                let img_label = if !img.alt.is_empty() {
                    img.alt.clone()
                } else {
                    img.destination
                        .rsplit('/')
                        .next()
                        .unwrap_or(&img.destination)
                        .to_owned()
                };
                let slot = media_ctx.and_then(|mc| mc.store.snapshot(mc.doc_rel, &img.destination));
                let (w, h, baseline, widget) = match slot {
                    Some(MediaSlot::ImageReady { pixels, size, .. }) => {
                        let nat_w = (size[0] as f32).max(1.0);
                        let nat_h = (size[1] as f32).max(1.0);
                        let max_w = img
                            .width_px
                            .map_or(160.0_f32, |px| (px as f32).clamp(24.0, 240.0));
                        let max_h = 96.0_f32;
                        let scale = (max_w / nat_w).min(max_h / nat_h).min(1.0);
                        let tw = (nat_w * scale).max(20.0).round();
                        let th = (nat_h * scale).max(20.0).round();
                        let thumb = el()
                            .key(img_key)
                            .role("img")
                            .label(img_label)
                            .w(tw)
                            .h(th)
                            .radius(4.0)
                            .clip_rounded(4.0)
                            .pixels(&pixels);
                        (
                            tw + 4.0,
                            th,
                            th * 0.85,
                            row().px(2.0).items_center().child(thumb),
                        )
                    }
                    _ => {
                        let chip_text = format!("🖼 {img_label}");
                        let est_w = (chip_text
                            .chars()
                            .map(|c| if (c as u32) >= 0x1100 { 12.0 } else { 7.0 })
                            .sum::<f32>()
                            + 16.0)
                            .clamp(48.0, 180.0);
                        let chip_h = (font.line_px()).max(20.0);
                        let chip = row()
                            .key(img_key)
                            .role("img")
                            .label(img_label)
                            .w(est_w)
                            .h(chip_h)
                            .px(6.0)
                            .items_center()
                            .radius(4.0)
                            .fill(theme.sunken)
                            .border(1.0, theme.rule.alpha(0.8))
                            .child(
                                text(chip_text)
                                    .font(theme.caption)
                                    .color(theme.muted)
                                    .truncate()
                                    .min_w(0.0)
                                    .shrink()
                                    .a11y_hidden(),
                            );
                        (
                            est_w + 4.0,
                            chip_h,
                            chip_h * 0.82,
                            row().px(2.0).items_center().child(chip),
                        )
                    }
                };
                ready_widgets.push((img.range.clone(), w, h, baseline, widget));
            }
        }
        if let Some(open_def) = &callbacks.on_open_definition {
            let mut fn_groups: Vec<Range<usize>> = Vec::new();
            for cs in cell_spans {
                if !cs.style.contains(RunStyle::FOOTNOTE_REF) || cs.range.end > value.len() {
                    continue;
                }
                if ready_widgets
                    .iter()
                    .any(|(r, ..)| r.start < cs.range.end && r.end > cs.range.start)
                {
                    continue;
                }
                let raw_piece = &value[cs.range.clone()];
                let should_merge = fn_groups.last().is_some_and(|last_r| {
                    if last_r.end != cs.range.start {
                        return false;
                    }
                    let last_trimmed = value[last_r.clone()].trim();
                    let last_closed = last_trimmed.starts_with("[^") && last_trimmed.ends_with(']');
                    !last_closed && !raw_piece.starts_with("[^")
                });
                if should_merge && let Some(last_r) = fn_groups.last_mut() {
                    last_r.end = cs.range.end;
                } else {
                    fn_groups.push(cs.range.clone());
                }
            }
            for (fn_idx, fn_range) in fn_groups.into_iter().enumerate() {
                let anchor_key = format!(
                    "footnote-ref-{}-r{row_idx}-c{col_idx}-{fn_idx}",
                    model.element_key()
                );
                let cb = Rc::clone(open_def);
                if let Some((w, h, baseline, pill)) = crate::definitions::footnote_chip_for_raw(
                    &value[fn_range.clone()],
                    anchor_key,
                    glossary,
                    font.size,
                    theme,
                    move |s, pop, tx| cb(s, pop, tx),
                ) {
                    ready_widgets.push((fn_range, w, h, baseline, pill));
                }
            }
        }
        ready_widgets.sort_by_key(|(r, ..)| r.start);

        type RemappedCellWidgets = (
            String,
            Vec<(usize, InlineBox, El)>,
            Vec<CellRunSpan>,
            Vec<CellSafeHtmlSpan>,
        );
        let (display_text, mut inline_boxes, remapped_spans, remapped_safe_html): RemappedCellWidgets = if ready_widgets.is_empty() {
            (
                value.to_owned(),
                Vec::new(),
                cell_spans.to_vec(),
                cell_safe_html.to_vec(),
            )
        } else {
            let mut out = String::with_capacity(value.len());
            let mut boxes = Vec::with_capacity(ready_widgets.len());
            let mut removed: Vec<(usize, usize)> = Vec::with_capacity(ready_widgets.len());
            let mut cursor = 0_usize;
            for (range, w, h, baseline, widget_el) in ready_widgets {
                if range.start < cursor || range.end > value.len() {
                    continue;
                }
                out.push_str(&value[cursor..range.start]);
                let at = out.len();
                boxes.push((at, InlineBox::new(w, h).baseline(baseline), widget_el));
                if range.end > range.start {
                    removed.push((range.start, range.end - range.start));
                }
                cursor = range.end;
            }
            out.push_str(&value[cursor..]);
            let remap = |pos: usize| -> usize {
                let mut shift = 0_usize;
                for &(rstart, rlen) in &removed {
                    if pos >= rstart + rlen {
                        shift += rlen;
                    } else if pos > rstart {
                        shift += pos - rstart;
                    }
                }
                pos.saturating_sub(shift).min(out.len())
            };
            let shifted: Vec<CellRunSpan> = cell_spans
                .iter()
                .filter_map(|cs| {
                    let s = remap(cs.range.start);
                    let e = remap(cs.range.end);
                    (s < e).then(|| CellRunSpan {
                        range: s..e,
                        buf_range: cs.buf_range.clone(),
                        style: cs.style,
                        link: cs.link.clone(),
                    })
                })
                .collect();
            let shifted_html: Vec<CellSafeHtmlSpan> = cell_safe_html
                .iter()
                .filter_map(|hs| {
                    let s = remap(hs.range.start);
                    let e = remap(hs.range.end);
                    (s < e).then_some(CellSafeHtmlSpan {
                        range: s..e,
                        kind: hs.kind,
                    })
                })
                .collect();
            (out, boxes, shifted, shifted_html)
        };

        let mut spans = Vec::with_capacity(remapped_spans.len());
        let mut strikes = Vec::new();
        let mut baseline_offsets: Vec<(Range<usize>, f32)> = Vec::new();
        let mut span_boxes: Vec<(Range<usize>, rune::SpanBox)> = Vec::new();
        let mut glossary_hit_counter = 0_usize;
        let remapped_links: Vec<(Range<usize>, String)> = remapped_spans
            .iter()
            .filter_map(|cs| cs.link.as_ref().map(|d| (cs.range.clone(), d.clone())))
            .collect();

        for cs in &remapped_spans {
            let (sp, strike, baseline) = crate::view::styled_run_span(
                cs.style,
                None,
                cs.range.clone(),
                font.size,
                font.line_px(),
                false,
                false,
                theme,
                sheet,
                true,
            );
            if let Some(sk_color) = strike {
                strikes.push((cs.range.start, cs.range.end, Some(sk_color)));
            }
            if let Some(off) = baseline {
                baseline_offsets.push((cs.range.clone(), off));
            }
            spans.push(sp);

            // Glossary term chips (`[[term:...]]`) inside table cells with working popovers.
            if cs.style.contains(RunStyle::TERM_REF)
                && let Some(open_def) = &callbacks.on_open_definition
                && cs.range.end <= display_text.len()
            {
                let display_slice = &display_text[cs.range.clone()];
                let canonical = glossary
                    .and_then(|gl| gl.term_ref_at(cs.buf_range.start))
                    .map_or(display_slice, |occ| occ.term.as_str());
                let resolved = glossary
                    .and_then(|gl| gl.lookup(canonical))
                    .map(|(_, e)| e.clone());
                let fallback;
                let entry = match resolved.as_ref() {
                    Some(found) => found,
                    None => {
                        fallback = pica_markdown::GlossaryEntry::simple(
                            canonical.to_owned(),
                            String::new(),
                            pica_markdown::GlossarySource::Document,
                            None,
                        );
                        &fallback
                    }
                };
                let underline_color = if entry.mastered {
                    theme.muted.alpha(0.45)
                } else {
                    theme.accent.alpha(0.55)
                };
                spans.push(Span::new(cs.range.start, cs.range.end).underline(underline_color));
                let anchor = format!("glossary-term-{cell_key}-{glossary_hit_counter}");
                glossary_hit_counter += 1;
                let cb = Rc::clone(open_def);
                let (tw, th, trigger) = crate::definitions::glossary_trigger_widget::<S>(
                    anchor,
                    entry,
                    font.size,
                    theme,
                    move |s, pop, tx| cb(s, pop, tx),
                );
                inline_boxes.push((
                    cs.range.end,
                    InlineBox::new(tw, th).baseline(th * 0.85),
                    trigger,
                ));
            }
        }
        // Auto-matched workspace/document glossary terms inside plain cell text.
        if let Some(gl) = glossary
            && !gl.entries.is_empty()
            && let Some(open_def) = &callbacks.on_open_definition
            && !display_text.is_empty()
        {
            let skip_style = RunStyle::CODE
                | RunStyle::MATH
                | RunStyle::LINK
                | RunStyle::IMAGE
                | RunStyle::HTML
                | RunStyle::FOOTNOTE_REF
                | RunStyle::TERM_REF;
            for m in gl.find_term_matches(&display_text) {
                let blocked = remapped_spans.iter().any(|cs| {
                    cs.style.intersects(skip_style)
                        && cs.range.start < m.end
                        && cs.range.end > m.start
                });
                if blocked {
                    continue;
                }
                let entry = &gl.entries[m.entry_index];
                let underline_color = if entry.mastered {
                    theme.muted.alpha(0.42)
                } else {
                    theme.accent.alpha(0.52)
                };
                spans.push(Span::new(m.start, m.end).underline(underline_color));
                let anchor = format!("glossary-term-{cell_key}-{glossary_hit_counter}");
                glossary_hit_counter += 1;
                let cb = Rc::clone(open_def);
                let (tw, th, trigger) = crate::definitions::glossary_trigger_widget::<S>(
                    anchor,
                    entry,
                    font.size,
                    theme,
                    move |s, pop, tx| cb(s, pop, tx),
                );
                inline_boxes.push((m.end, InlineBox::new(tw, th).baseline(th * 0.85), trigger));
            }
        }
        for hs in &remapped_safe_html {
            apply_safe_html_style(
                hs.kind,
                hs.range.clone(),
                font.size,
                font.line_px(),
                sheet.table.color,
                theme,
                sheet,
                &mut spans,
                &mut baseline_offsets,
                &mut span_boxes,
            );
        }

        // For multi-link cells, attach precise pointer hit-testing via `tx.text_offset_at`
        // so `Cmd/Ctrl+Click` opens whichever specific link was clicked.
        if remapped_links.len() > 1
            && let Some(on_follow) = &callbacks.on_follow_link
        {
            let links_cb = remapped_links.clone();
            let follow_cb = Rc::clone(on_follow);
            let tkey_cb = cell_text_key.clone();
            cell = cell.on_any_press(move |_s: &mut S, button, ev, tx: &mut Tx| {
                if button != PointerButton::Primary {
                    return;
                }
                let inside = (0.0..=ev.w).contains(&ev.x) && (0.0..=ev.h).contains(&ev.y);
                if !inside {
                    return;
                }
                let mods = tx.mods();
                let mod_down = if cfg!(any(target_os = "macos", target_os = "ios")) {
                    mods.cmd && !mods.ctrl
                } else {
                    mods.ctrl
                };
                if !mod_down {
                    return;
                }
                let links_inner = links_cb.clone();
                let follow_inner = Rc::clone(&follow_cb);
                tx.text_offset_at(
                    tkey_cb.clone(),
                    ev.window_x,
                    ev.window_y,
                    move |s: &mut S, at, tx| {
                        let target = at
                            .and_then(|off| {
                                links_inner
                                    .iter()
                                    .find(|(r, _)| off >= r.start && off <= r.end)
                                    .map(|(_, d)| d.as_str())
                            })
                            .or_else(|| links_inner.first().map(|(_, d)| d.as_str()));
                        if let Some(dest) = target {
                            follow_inner(s, dest, tx);
                        }
                    },
                );
            });
        }
        if !remapped_links.is_empty() && callbacks.on_follow_link.is_some() {
            cell = cell.cursor(Cursor::Pointer);
        }

        if display_text.is_empty() && !inline_boxes.is_empty() {
            // Standalone image/math/widget cell with no text (e.g. empty-alt `![](img.png)`):
            // mount directly so the cell is crisp, non-blank, and never relies on dummy chars.
            let mut widget_row = row().w_full().min_w(0.0).gap(4.0).items_center();
            widget_row = match align {
                Align::Center => widget_row.justify_center(),
                Align::End => widget_row.justify_end(),
                Align::Start => widget_row.justify_start(),
            };
            for (_, _, widget) in inline_boxes {
                widget_row = widget_row.child(widget);
            }
            cell = cell.child(widget_row);
        } else {
            inline_boxes.sort_by_key(|(at, ..)| *at);
            let cjk_styles = crate::theme::cjk_punctuation_span_styles(&display_text, &spans, None);
            let mut t = text(display_text.clone())
                .key(cell_text_key)
                .font(font)
                .color(sheet.table.color)
                .align(align)
                .w_full();
            t = if col_nowrap {
                t.min_w(0.0).truncate()
            } else {
                t.wrap_anywhere()
            };
            if inline_boxes.is_empty() {
                t = t.a11y_hidden();
            }
            if !spans.is_empty() {
                t = t.spans(spans);
            }
            if !cjk_styles.is_empty() {
                t = t.span_styles(cjk_styles);
            }
            if !baseline_offsets.is_empty() {
                t = t.span_baseline_offsets(baseline_offsets);
            }
            if !span_boxes.is_empty() {
                t = t.span_boxes(span_boxes);
            }
            if !strikes.is_empty() {
                t = t.strikes(strikes);
            }
            if inactive_sel.is_some() && !display_text.is_empty() {
                t = t.text_highlight(TextHighlight::new(0..display_text.len(), theme.selection));
            }
            for (at, slot, widget) in inline_boxes {
                t = t.inline(at, slot, widget);
            }
            cell = cell.child(t);
        }
    }
    if is_header
        && let Some(pres) = pres_ctx.filter(|p| p.can_persist)
        && let Some(on_pres) = &callbacks.on_presentation
    {
        let grip = build_col_resize_grip(
            model,
            pres.table_key,
            col_idx,
            current_col_width,
            theme,
            on_pres,
            callbacks.on_live_resize.as_ref(),
        );
        cell = cell.child(
            el().key(format!("{}-col-resize-slot-{col_idx}", model.element_key()))
                .pin(None, Some(0.0), Some(0.0), Some(0.0))
                .w(6.0)
                .child(grip),
        );
    }
    cell
}

fn build_col_resize_grip<S: 'static>(
    model: &TableModel,
    table_key: &str,
    col_idx: usize,
    start_width: f32,
    theme: WorkbenchTheme,
    on_pres: &TablePresentationCb<S>,
    on_live_resize: Option<&TableLiveResizeCb<S>>,
) -> El {
    let tk_owned = table_key.to_owned();
    let cols = model.columns.max(1);
    let rows = model.rows();
    let pres_cb = Rc::clone(on_pres);
    let live_cb = on_live_resize.cloned();
    el().key(format!("{}-col-resize-{col_idx}", model.element_key()))
        .role("separator")
        .label(tr("table.resize_column"))
        .w(6.0)
        .h_full()
        .cursor(Cursor::ResizeEw)
        .hover(theme.accent.alpha(0.35))
        .on_drag(move |s: &mut S, drag, tx: &mut Tx| {
            let min_w = crate::sidecar_host::TABLE_COL_WIDTH_MIN;
            let max_w = crate::sidecar_host::TABLE_COL_WIDTH_MAX;
            match drag.phase {
                Phase::Down if drag.clicks >= 2 => {
                    if let Some(live) = &live_cb {
                        live(s, None, tx);
                    }
                    pres_cb(
                        s,
                        tk_owned.clone(),
                        cols,
                        rows,
                        crate::sidecar_host::TableOverlayOp::SetWidth {
                            col: col_idx,
                            width: None,
                        },
                        tx,
                    );
                }
                Phase::Down => {
                    drag.data = start_width.clamp(min_w, max_w);
                    tx.live_only();
                }
                Phase::Move => {
                    let next = (drag.data + drag.dx).round().clamp(min_w, max_w);
                    if let Some(live) = &live_cb {
                        live(s, Some((tk_owned.clone(), col_idx, next)), tx);
                    }
                }
                Phase::Up => {
                    if let Some(live) = &live_cb {
                        live(s, None, tx);
                    }
                    if !drag.cancelled() {
                        let final_w = (drag.data + drag.dx).round().clamp(min_w, max_w);
                        pres_cb(
                            s,
                            tk_owned.clone(),
                            cols,
                            rows,
                            crate::sidecar_host::TableOverlayOp::SetWidth {
                                col: col_idx,
                                width: Some(final_w),
                            },
                            tx,
                        );
                    }
                }
            }
        })
}

#[allow(clippy::too_many_arguments)]
fn build_table_menu_trigger<S: 'static>(
    model: &TableModel,
    menu_key: &str,
    ref_cell: (usize, usize),
    is_open: bool,
    theme: WorkbenchTheme,
    callbacks: &TableCallbacks<S>,
) -> El {
    let kit = theme.kit();
    let toggle_range = model.range.clone();
    let on_toggle = Rc::clone(&callbacks.on_toggle_menu);
    let trigger_btn = Button::new("⋯")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .expanded(is_open)
        .help(tr("table.current_scope"))
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            on_toggle(s, toggle_range.clone(), ref_cell, tx);
        })
        .build(&kit)
        .key(format!("{menu_key}-trigger"));

    Menu::new(menu_key)
        .trigger(trigger_btn)
        .open(is_open)
        .build_trigger(&kit)
}

#[allow(clippy::too_many_arguments)]
fn mount_table_menu_overlay<S: 'static>(
    model: &TableModel,
    menu_key: &str,
    ref_cell: (usize, usize),
    show_ops_menu: bool,
    preview_op: Option<&TableOp>,
    pres_ctx: Option<&TablePresentationContext<'_>>,
    col_widths: &[f32],
    theme: WorkbenchTheme,
    callbacks: &TableCallbacks<S>,
    overlay_layer: &mut Vec<El>,
) {
    let kit = theme.kit();
    let (ref_row, ref_col) = ref_cell;
    let on_close = Rc::clone(&callbacks.on_close_menu);
    let mut menu = Menu::new(menu_key)
        .label(tr("table.actions"))
        .open(true)
        .placement(Placement::BottomEnd)
        .min_width(256.0)
        .on_close_tx(move |s: &mut S, tx: &mut Tx| {
            on_close(s, tx);
        });

    if show_ops_menu {
        let items = table_action_items(
            ref_row,
            ref_col,
            model.schema_columns,
            model.alignment(ref_col),
        );
        for (idx, item) in items.into_iter().enumerate() {
            if let Some(ref section) = item.section {
                if idx > 0 {
                    menu = menu.separator();
                }
                menu = menu.group_label(section);
            }
            let is_previewed = preview_op == Some(&item.op);
            let row_el = menu_action_row(
                menu_key,
                idx,
                model.range.clone(),
                item,
                is_previewed,
                &kit,
                theme,
                callbacks,
            );
            menu = menu.custom(row_el);
        }
    }

    if let Some(pres) = pres_ctx.filter(|p| p.can_persist)
        && let Some(on_pres) = &callbacks.on_presentation
    {
        if show_ops_menu {
            menu = menu.separator();
        }
        menu = append_presentation_menu_items(
            menu,
            menu_key,
            model,
            ref_cell,
            pres,
            col_widths,
            &kit,
            theme,
            on_pres,
            &callbacks.on_close_menu,
        );
    }

    menu.build_overlay(&kit, overlay_layer);
}

#[allow(clippy::too_many_arguments)]
fn append_presentation_menu_items<S: 'static>(
    mut menu: Menu,
    menu_key: &str,
    model: &TableModel,
    ref_cell: (usize, usize),
    pres_ctx: &TablePresentationContext<'_>,
    col_widths: &[f32],
    kit: &Kit,
    theme: WorkbenchTheme,
    on_pres: &TablePresentationCb<S>,
    on_close: &TableCloseMenuCb<S>,
) -> Menu {
    use crate::sidecar_host::{TABLE_COL_WIDTH_MAX, TABLE_COL_WIDTH_MIN, TableOverlayOp};
    let (ref_row, ref_col) = ref_cell;
    let cols = model.columns.max(1);
    let rows = model.rows();
    let cur_w = col_widths.get(ref_col).copied().unwrap_or(140.0);
    let pres = pres_ctx.presentation;
    let is_nowrap = pres.is_some_and(|p| p.nowrap.get(ref_col).copied().unwrap_or(false));
    let is_merged = pres.is_some_and(|p| {
        p.merges
            .iter()
            .any(|m| crate::sidecar_host::merge_covers(m, ref_row, ref_col))
    });
    let has_overlay = pres.is_some_and(|p| !p.is_empty());

    menu = menu.group_label(tr("table.display_overlay"));
    let entries: Vec<(&str, String, bool, bool, TableOverlayOp)> = vec![
        (
            "widen",
            tr("table.widen_column"),
            ref_col < cols && cur_w < TABLE_COL_WIDTH_MAX,
            false,
            TableOverlayOp::SetWidth {
                col: ref_col,
                width: Some((cur_w + 48.0).clamp(TABLE_COL_WIDTH_MIN, TABLE_COL_WIDTH_MAX)),
            },
        ),
        (
            "narrow",
            tr("table.narrow_column"),
            ref_col < cols && cur_w > TABLE_COL_WIDTH_MIN,
            false,
            TableOverlayOp::SetWidth {
                col: ref_col,
                width: Some((cur_w - 48.0).clamp(TABLE_COL_WIDTH_MIN, TABLE_COL_WIDTH_MAX)),
            },
        ),
        (
            "nowrap",
            tr("table.nowrap_column"),
            ref_col < cols,
            is_nowrap,
            TableOverlayOp::ToggleNowrap { col: ref_col },
        ),
        (
            "merge-right",
            tr("table.merge_right"),
            ref_col + 1 < cols,
            false,
            TableOverlayOp::AddMerge(pica_workspace::CellMerge {
                row: ref_row,
                col: ref_col,
                row_span: 1,
                col_span: 2,
            }),
        ),
        (
            "merge-down",
            tr("table.merge_down"),
            ref_row + 1 < rows,
            false,
            TableOverlayOp::AddMerge(pica_workspace::CellMerge {
                row: ref_row,
                col: ref_col,
                row_span: 2,
                col_span: 1,
            }),
        ),
        (
            "unmerge",
            tr("table.unmerge_cell"),
            is_merged,
            false,
            TableOverlayOp::UnmergeCell {
                row: ref_row,
                col: ref_col,
            },
        ),
        (
            "reset-display",
            tr("table.reset_display"),
            has_overlay,
            false,
            TableOverlayOp::Reset,
        ),
    ];

    for (slug, label, enabled, checked, op) in entries {
        let tk = pres_ctx.table_key.to_owned();
        let cb = Rc::clone(on_pres);
        let close = Rc::clone(on_close);
        let is_check = slug == "nowrap";
        let mut r = row()
            .key(format!("{menu_key}-pres-{slug}"))
            .role(if is_check {
                "menuitemcheckbox"
            } else {
                "menuitem"
            })
            .label(label.clone())
            .min_h(28.0)
            .px(10.0)
            .py(4.0)
            .gap(8.0)
            .items_center()
            .radius(4.0)
            .disabled(!enabled)
            .focusable(enabled);
        if is_check {
            r = r.checked(checked);
        }
        if enabled {
            r = r
                .hover(theme.hover)
                .focus_ring(1.5, 1.0, theme.accent)
                .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                    cb(s, tk.clone(), cols, rows, op.clone(), tx);
                    close(s, tx);
                });
        } else {
            r = r.opacity(0.55);
        }
        r = r.child(
            text(label)
                .font(theme.ui)
                .color(if enabled { theme.ink } else { theme.muted })
                .shrink()
                .a11y_hidden(),
        );
        if checked {
            r = r.child(spacer()).child(
                icon(kit.glyph.check_small, 14.0)
                    .color(theme.accent)
                    .a11y_hidden(),
            );
        }
        menu = menu.custom(r);
    }
    menu
}

#[allow(clippy::too_many_arguments)]
fn mount_table_menu<S: 'static>(
    model: &TableModel,
    table_key: &str,
    menu_key: &str,
    ref_cell: (usize, usize),
    is_open: bool,
    show_ops_menu: bool,
    preview_op: Option<&TableOp>,
    pres_ctx: Option<&TablePresentationContext<'_>>,
    col_widths: &[f32],
    theme: WorkbenchTheme,
    callbacks: &TableCallbacks<S>,
    overlay_layer: &mut Vec<El>,
) {
    let trigger_anchor =
        build_table_menu_trigger(model, menu_key, ref_cell, is_open, theme, callbacks)
            .anchored_fit(table_key, Side::Top, Align::End, 4.0);
    overlay_layer.push(trigger_anchor);

    if is_open {
        mount_table_menu_overlay(
            model,
            menu_key,
            ref_cell,
            show_ops_menu,
            preview_op,
            pres_ctx,
            col_widths,
            theme,
            callbacks,
            overlay_layer,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn menu_action_row<S: 'static>(
    menu_key: &str,
    idx: usize,
    table_range: Range<BufferOffset>,
    item: TableActionItem,
    is_previewed: bool,
    kit: &Kit,
    theme: WorkbenchTheme,
    callbacks: &TableCallbacks<S>,
) -> El {
    let role = if matches!(item.op, TableOp::SetAlignment { .. }) {
        "menuitemradio"
    } else {
        "menuitem"
    };
    let ink = if !item.enabled {
        theme.muted
    } else if item.danger {
        theme.error
    } else {
        theme.ink
    };

    let mut row_el = row()
        .key(format!("{menu_key}-op-{idx}"))
        .role(role)
        .label(item.label.clone())
        .min_h(28.0)
        .px(10.0)
        .py(4.0)
        .gap(8.0)
        .items_center()
        .radius(4.0)
        .disabled(!item.enabled)
        .focusable(item.enabled);

    if matches!(item.op, TableOp::SetAlignment { .. }) {
        row_el = row_el.checked(item.checked);
    }

    if is_previewed && item.enabled {
        row_el = row_el.fill(theme.hover);
    } else if item.enabled {
        row_el = row_el.hover(theme.hover).focus_ring(1.5, 1.0, theme.accent);
    }

    if item.enabled {
        let focus_op = item.op.clone();
        let on_focus = Rc::clone(&callbacks.on_hover_op);
        let apply_op = item.op.clone();
        let on_apply = Rc::clone(&callbacks.on_apply_op);
        let on_close = Rc::clone(&callbacks.on_close_menu);

        // Paint hover purely via Rune `.hover(...)` without committing `view()` on every
        // menu item crossed by the pointer; keyboard focus keeps structural previews active.
        row_el = row_el
            .on_focus_change(move |s: &mut S, focused: bool, tx: &mut Tx| {
                on_focus(s, focused.then(|| focus_op.clone()), tx);
            })
            .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                on_apply(s, table_range.clone(), apply_op.clone(), tx);
                on_close(s, tx);
            });
    } else {
        row_el = row_el.opacity(0.55);
    }

    row_el = row_el.child(
        text(item.label)
            .font(theme.ui)
            .color(ink)
            .shrink()
            .a11y_hidden(),
    );

    if item.checked {
        row_el = row_el.child(spacer()).child(
            icon(kit.glyph.check_small, 14.0)
                .color(theme.accent)
                .a11y_hidden(),
        );
    }

    row_el
}

fn align_of(alignment: ColumnAlignment) -> Align {
    match alignment {
        ColumnAlignment::None | ColumnAlignment::Left => Align::Start,
        ColumnAlignment::Center => Align::Center,
        ColumnAlignment::Right => Align::End,
    }
}

#[cfg(test)]
#[path = "table_tests.rs"]
mod tests;
