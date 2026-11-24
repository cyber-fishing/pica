//! The decorations a leaf's containers draw: quote and callout bars, bullets,
//! ordered numbers, task checkboxes and footnote labels. Computed from
//! [`Container`] data only; the text of a marker is never consulted.

use gpui::{Hsla, ShapedLine, SharedString, TextRun, WindowTextSystem, font, px};
use pica_editor::{Container, ListMarker};

use crate::canvas::geometry::Rect;
use crate::theme::Theme;

/// One thing to draw besides text, in block-local coordinates.
#[derive(Clone, Debug)]
pub enum Decoration {
    /// A filled, optionally rounded rectangle.
    Fill {
        /// Where.
        rect: Rect,
        /// The fill.
        color: Hsla,
        /// The corner radius.
        radius: f32,
    },
    /// A rounded outline.
    Outline {
        /// Where.
        rect: Rect,
        /// The line colour.
        color: Hsla,
        /// The line width.
        width: f32,
        /// The corner radius.
        radius: f32,
    },
    /// A shaped label, such as an ordered number.
    Label {
        /// Left edge.
        x: f32,
        /// Top edge of the label's line box.
        y: f32,
        /// The line height to paint it with.
        line_height: f32,
        /// The shaped text.
        line: Box<ShapedLine>,
    },
}

/// What the decorations of one leaf need to know about it.
pub struct DecorationInput<'a> {
    /// The theme.
    pub theme: &'a Theme,
    /// The text system, to shape labels.
    pub text_system: &'a WindowTextSystem,
    /// The width of the text column, for callout tints.
    pub width: f32,
    /// The containers of the leaf, outermost first.
    pub containers: &'a [Container],
    /// Whether the leaf's marker prefix is folded (Live mode, not revealed);
    /// when it is shown as syntax the bullet would repeat it.
    pub markers_folded: bool,
    /// For a container level, whether the next leaf of the block continues in
    /// the same container, so a bar runs on through the gap.
    pub continues: &'a dyn Fn(usize) -> bool,
    /// Top of the leaf box, block-local.
    pub top: f32,
    /// Height of the leaf box.
    pub height: f32,
    /// Top of the leaf's first text line.
    pub text_top: f32,
    /// Line height of the first text line.
    pub line_height: f32,
    /// Font size of the leaf's text.
    pub font_size: f32,
}

/// Computes the decorations of a leaf.
#[must_use]
pub fn decorations(input: &DecorationInput<'_>) -> Vec<Decoration> {
    let theme = input.theme;
    let unit = theme.container_indent;
    let mut out = Vec::new();
    for (level, container) in input.containers.iter().enumerate() {
        let left = level as f32 * unit;
        let height = input.height
            + if (input.continues)(level) {
                theme.leaf_spacing
            } else {
                0.0
            };
        match container {
            Container::Quote => out.push(bar(theme, left, input.top, height, theme.quote_bar)),
            Container::Callout { kind } => {
                let accent = theme.callout_accent(kind);
                out.push(Decoration::Fill {
                    rect: Rect {
                        x: left,
                        y: input.top,
                        w: (input.width - left).max(0.0),
                        h: height,
                    },
                    color: accent.opacity(0.09),
                    radius: 0.0,
                });
                out.push(bar(theme, left, input.top, height, accent));
            }
            Container::ListItem { marker, first } if *first && input.markers_folded => {
                out.extend(list_marker(input, marker, left + unit));
            }
            Container::Footnote { id, first } if *first && input.markers_folded => {
                let line = shape_label(input, &format!("{id}."), input.font_size * 0.85);
                out.push(Decoration::Label {
                    x: left + unit - 6.0 - f32::from(line.width),
                    y: input.text_top,
                    line_height: input.line_height,
                    line: Box::new(line),
                });
            }
            Container::ListItem { .. } | Container::Footnote { .. } => {}
        }
    }
    out
}

fn bar(theme: &Theme, left: f32, top: f32, height: f32, color: Hsla) -> Decoration {
    Decoration::Fill {
        rect: Rect {
            x: left + (theme.container_indent - theme.bar_width) / 2.0,
            y: top,
            w: theme.bar_width,
            h: height,
        },
        color,
        radius: theme.bar_width / 2.0,
    }
}

/// The marker of an item whose content starts at `content_left`.
fn list_marker(
    input: &DecorationInput<'_>,
    marker: &ListMarker,
    content_left: f32,
) -> Vec<Decoration> {
    let theme = input.theme;
    let lh = input.line_height;
    match marker {
        ListMarker::Bullet => {
            let d = input.font_size * 0.32;
            vec![Decoration::Fill {
                rect: Rect {
                    x: content_left - 8.0 - d,
                    y: input.text_top + (lh - d) / 2.0,
                    w: d,
                    h: d,
                },
                color: theme.marker,
                radius: d / 2.0,
            }]
        }
        ListMarker::Ordered { number } => {
            let line = shape_label(input, &format!("{number}."), input.font_size);
            vec![Decoration::Label {
                x: content_left - 6.0 - f32::from(line.width),
                y: input.text_top,
                line_height: lh,
                line: Box::new(line),
            }]
        }
        ListMarker::Task { checked, .. } => {
            let side = input.font_size * 0.9;
            let rect = Rect {
                x: content_left - 6.0 - side,
                y: input.text_top + (lh - side) / 2.0,
                w: side,
                h: side,
            };
            let radius = side * 0.22;
            if !checked {
                return vec![Decoration::Outline {
                    rect,
                    color: theme.marker,
                    width: 1.5,
                    radius,
                }];
            }
            let mut out = vec![Decoration::Fill {
                rect,
                color: theme.checkbox_fill,
                radius,
            }];
            let tick = shape_label_colored(input, "\u{2713}", side * 0.78, theme.editor_background);
            out.push(Decoration::Label {
                x: rect.x + (side - f32::from(tick.width)) / 2.0,
                y: rect.y,
                line_height: side,
                line: Box::new(tick),
            });
            out
        }
    }
}

fn shape_label(input: &DecorationInput<'_>, text: &str, size: f32) -> ShapedLine {
    shape_label_colored(input, text, size, input.theme.marker)
}

fn shape_label_colored(
    input: &DecorationInput<'_>,
    text: &str,
    size: f32,
    color: Hsla,
) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: font(input.theme.body_font.clone()),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    input
        .text_system
        .shape_line(SharedString::from(text.to_owned()), px(size), &[run], None)
}
