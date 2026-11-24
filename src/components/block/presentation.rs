//! Width-aware presentation measurement for native blocks.
//!
//! Unmounted blocks provide cheap estimates for full-document scroll geometry.
//! Mounted row bounds remain authoritative and replace these estimates in the
//! editor's stride cache; measuring never mounts a GPUI element or reparses text.

use gpui::Window;

use super::{Block, BlockKind, InlineTextTree};
use crate::theme::Theme;

/// Layout inputs shared by block measurement and rendering.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BlockLayoutContext {
    /// Actual width of the centered document column, including block padding.
    pub(crate) content_width: f32,
    /// Window viewport width used only for viewport-capped diagrams.
    pub(crate) viewport_width: f32,
}

impl BlockLayoutContext {
    pub(crate) fn new(content_width: f32, viewport_width: f32) -> Self {
        Self {
            content_width: content_width.max(1.0),
            viewport_width: viewport_width.max(1.0),
        }
    }
}

/// A cheap block measurement used before the block is mounted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BlockMeasurement {
    /// Estimated outer height in logical pixels, excluding the row's top gap.
    pub(crate) height: f32,
}

/// Presentation contract implemented by every native block.
///
/// The available width is explicit because wrapping changes height. The same
/// context is also supplied to rendering so tables and media do not measure at
/// one width and paint at another.
pub(crate) trait BlockPresentation {
    fn measure(&self, context: BlockLayoutContext, theme: &Theme) -> BlockMeasurement;
}

/// Returns a width estimate in font-size units without shaping or mounting text.
fn estimated_text_width(text: &str) -> f32 {
    text.chars()
        .map(|ch| {
            if ch.is_ascii_whitespace() {
                0.32
            } else if ch.is_ascii_punctuation() {
                0.5
            } else if ch.is_ascii() {
                0.58
            } else if matches!(
                ch as u32,
                0x1100..=0x11ff
                    | 0x2e80..=0xa4cf
                    | 0xac00..=0xd7a3
                    | 0xf900..=0xfaff
                    | 0xfe10..=0xfe6f
                    | 0xff00..=0xff60
                    | 0xffe0..=0xffe6
            ) {
                1.0
            } else {
                0.85
            }
        })
        .sum()
}

/// Estimates hard and soft-wrapped rows for an unmounted text block.
pub(crate) fn estimated_wrapped_lines(text: &str, width: f32, font_size: f32) -> usize {
    let units_per_line = (width / font_size.max(1.0)).max(1.0);
    text.split('\n')
        .map(|line| {
            (estimated_text_width(line) / units_per_line)
                .ceil()
                .max(1.0) as usize
        })
        .sum::<usize>()
        .max(1)
}

impl Block {
    /// Supplies the real editor-column width for this block's next render.
    pub(crate) fn set_layout_context(&mut self, context: BlockLayoutContext) {
        self.layout_context = Some(context);
    }

    /// Uses the editor-supplied width, with a standalone-block test fallback.
    pub(crate) fn layout_context(&self, window: &Window, theme: &Theme) -> BlockLayoutContext {
        self.layout_context.unwrap_or_else(|| {
            let viewport_width = f32::from(window.viewport_size().width.max(gpui::px(1.0)));
            BlockLayoutContext::new(
                crate::components::Editor::centered_column_width(viewport_width, &theme.dimensions),
                viewport_width,
            )
        })
    }

    /// Height occupied by the optional block-level diagnostic summary.
    fn estimated_diagnostic_height(&self, theme: &Theme) -> f32 {
        if self.shows_diagnostic_ranges() || self.diagnostic_summary().is_none() {
            return 0.0;
        }
        let d = &theme.dimensions;
        let t = &theme.typography;
        let line_height = t.code_size.max(10.0) * t.text_line_height;
        let details = if self.diagnostics_expanded() {
            self.syntax_analysis()
                .diagnostics
                .iter()
                .map(|diagnostic| {
                    let suggestion_lines = usize::from(!diagnostic.suggestion.is_empty());
                    (1 + suggestion_lines) as f32 * line_height + d.block_gap
                })
                .sum()
        } else {
            0.0
        };
        line_height + d.block_padding_y * 2.0 + details
    }
}

impl BlockPresentation for Block {
    fn measure(&self, context: BlockLayoutContext, theme: &Theme) -> BlockMeasurement {
        let d = &theme.dimensions;
        let t = &theme.typography;
        let kind = self.kind();
        let font_size = match kind {
            BlockKind::Heading { level: 1 } => t.h1_size,
            BlockKind::Heading { level: 2 } => t.h2_size,
            BlockKind::Heading { level: 3 } => t.h3_size,
            BlockKind::Heading { level: 4 } => t.h4_size,
            BlockKind::Heading { level: 5 } => t.h5_size,
            BlockKind::Heading { level: 6 } => t.h6_size,
            BlockKind::CodeBlock { .. } => t.code_size,
            _ => t.text_size,
        };
        let horizontal_inset = d.block_padding_x * 2.0
            + d.nested_block_indent * self.render_depth as f32
            + d.quote_padding_left * self.visible_quote_depth as f32
            + if self.callout_depth > 0 {
                d.callout_padding_x * 2.0 + d.callout_border_width
            } else {
                0.0
            }
            + if kind.is_list_item() {
                d.list_marker_gap
                    + if kind.is_numbered_list_item() {
                        d.ordered_list_marker_width
                    } else {
                        d.list_marker_width.max(d.task_checkbox_size)
                    }
            } else {
                0.0
            };

        let content_height = if let BlockKind::Table = kind
            && let Some(table) = self.record.table.as_ref()
        {
            let cell_width = ((context.content_width - horizontal_inset)
                / table.column_count() as f32
                - d.table_cell_padding_x * 2.0
                - 2.0)
                .max(1.0);
            let row_height = |cells: &[InlineTextTree]| {
                cells
                    .iter()
                    .map(|cell| {
                        estimated_wrapped_lines(&cell.visible_text(), cell_width, t.text_size)
                            as f32
                            * t.text_size
                            * t.text_line_height
                    })
                    .fold(0.0, f32::max)
                    .max(d.table_cell_min_height)
            };
            let rows = std::iter::once(table.header.as_slice())
                .chain(table.rows.iter().map(Vec::as_slice));
            let table_height = rows.map(row_height).sum::<f32>()
                + d.table_append_activation_band
                + d.table_append_button_extent
                + d.table_append_button_inset;
            table_height.max(d.block_min_height)
        } else if kind.is_separator() {
            d.separator_thickness + d.separator_margin_y * 2.0
        } else if self.image_runtime().is_some() {
            d.image_root_placeholder_height + d.block_padding_y * 2.0
        } else {
            let lines = estimated_wrapped_lines(
                self.display_text(),
                (context.content_width - horizontal_inset).max(1.0),
                font_size,
            ) as f32;
            let padding_y = if kind.is_code_block() {
                d.code_block_padding_y * 2.0
            } else {
                d.block_padding_y * 2.0
            };
            let heading_extras = if matches!(kind, BlockKind::Heading { level: 1 | 2 }) {
                d.h1_padding_bottom + d.h1_margin_bottom + d.h1_border_width
            } else {
                0.0
            };
            (lines * font_size * t.text_line_height + padding_y + heading_extras)
                .max(d.block_min_height + heading_extras)
        };

        let editing_extras = if kind.is_code_block() && self.presentation_input_active() {
            d.code_language_input_height
                + d.code_language_input_padding_y * 2.0
                + d.code_language_input_border_width * 2.0
                + d.code_language_input_gap
        } else {
            0.0
        };
        BlockMeasurement {
            height: content_height + editing_extras + self.estimated_diagnostic_height(theme),
        }
    }
}
