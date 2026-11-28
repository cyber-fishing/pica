//! The decorations a leaf's containers draw: quote and callout bars, bullets,
//! ordered numbers, task checkboxes and footnote labels. Computed from
//! [`Container`] data only; the text of a marker is never consulted.

use gpui::{FontWeight, Hsla, ShapedLine, SharedString, TextRun, WindowTextSystem, font, px};
use pica_editor::{Container, Leaf, ListMarker};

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

/// One continuous callout card, attached to its first leaf for painting.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct CalloutBand {
    /// Index of the first leaf in the block.
    pub leaf: usize,
    /// Container depth, which fixes the card's left edge.
    pub level: usize,
    /// Lowercase source type.
    pub kind: String,
    /// First leaf's top.
    pub top: f32,
    /// Last leaf's bottom, including every intervening gap and blank line.
    pub bottom: f32,
    /// The card goes on above: this is the rest of one cut by a part.
    pub cut_top: bool,
    /// The card goes on below.
    pub cut_bottom: bool,
}

/// The leaves of a block that were laid out as one part of it (a group of a
/// block laid out by window): the first `own` leaves of the slice, with the
/// leaf before the part and the one after it (the slice's leaf `own`) there
/// to tell where a card goes on.
#[derive(Clone, Copy)]
pub(super) struct Part<'a> {
    /// The leaf before the part's first.
    pub before: Option<&'a Leaf>,
    /// How many leaves of the slice belong to the part.
    pub own: usize,
}

impl Part<'_> {
    /// A block laid out in one piece.
    pub(super) fn whole(leaves: usize) -> Self {
        Self {
            before: None,
            own: leaves,
        }
    }
}

/// Finds one band per callout source range among the leaves of `part`.
/// Container ranges distinguish adjacent callouts of the same type; geometry
/// is `(top, height)` per leaf. A card that goes on beyond the part ends at
/// the top of the next leaf, where the next part's piece of it begins, so
/// the pieces tile the card.
pub(super) fn callout_bands_of(
    leaves: &[Leaf],
    geometry: &[(f32, f32)],
    part: Part<'_>,
) -> Vec<CalloutBand> {
    assert_eq!(leaves.len(), geometry.len());
    let mut bands = Vec::new();
    for (leaf_index, leaf) in leaves.iter().enumerate().take(part.own) {
        for (level, container) in leaf.containers.iter().enumerate() {
            let Container::Callout { kind, .. } = container else {
                continue;
            };
            let previous = match leaf_index.checked_sub(1) {
                Some(at) => leaves.get(at),
                None => part.before,
            };
            let continued =
                previous.is_some_and(|leaf| leaf.containers.get(level) == Some(container));
            if continued && leaf_index > 0 {
                continue;
            }
            let mut last = leaf_index;
            while last + 1 < part.own
                && leaves
                    .get(last + 1)
                    .is_some_and(|next| next.containers.get(level) == Some(container))
            {
                last += 1;
            }
            let cut_bottom = last + 1 == part.own
                && leaves
                    .get(part.own)
                    .is_some_and(|next| next.containers.get(level) == Some(container));
            let (last_top, last_height) = geometry[last];
            let bottom = match geometry.get(last + 1) {
                Some((next_top, _)) if cut_bottom => *next_top,
                _ => last_top + last_height,
            };
            bands.push(CalloutBand {
                leaf: leaf_index,
                level,
                kind: kind.clone(),
                top: geometry[leaf_index].0,
                bottom,
                cut_top: continued,
                cut_bottom,
            });
        }
    }
    bands
}

/// The single tint and left bar of a continuous callout card. The corners are
/// square where a part cuts the card.
pub(super) fn callout_band_decorations(
    theme: &Theme,
    width: f32,
    band: &CalloutBand,
) -> Vec<Decoration> {
    let left = band.level as f32 * theme.container_indent;
    let accent = theme.callout_accent(&band.kind);
    let height = (band.bottom - band.top).max(0.0);
    let mut decorations = vec![
        Decoration::Fill {
            rect: Rect {
                x: left,
                y: band.top,
                w: (width - left).max(0.0),
                h: height,
            },
            color: accent.opacity(0.09),
            radius: theme.corner_radius,
        },
        bar(theme, left, band.top, height, accent),
    ];
    if band.cut_top || band.cut_bottom {
        for decoration in &mut decorations {
            if let Decoration::Fill { radius, .. } = decoration {
                *radius = 0.0;
            }
        }
    }
    decorations
}

/// Labels and the extra text offset of a folded callout title.
pub(super) struct CalloutTitleLayout {
    /// Room reserved for the icon before source-backed custom title text.
    pub text_offset: f32,
    /// The icon and, for an empty custom title, the synthesized type title.
    pub decorations: Vec<Decoration>,
}

/// Everything needed to shape a folded callout title.
pub(super) struct CalloutTitleInput<'a> {
    pub theme: &'a Theme,
    pub text_system: &'a WindowTextSystem,
    pub kind: &'a str,
    pub left: f32,
    pub text_top: f32,
    pub line_height: f32,
    pub font_size: f32,
    pub default_title: bool,
}

/// Shapes a folded callout title without changing the document's text map.
pub(super) fn callout_title(input: &CalloutTitleInput<'_>) -> CalloutTitleLayout {
    let theme = input.theme;
    let accent = theme.callout_accent(input.kind);
    let icon = shape_styled_label(
        input.text_system,
        theme,
        theme.callout_icon(input.kind),
        input.font_size,
        accent,
        true,
    );
    let text_offset = f32::from(icon.width) + input.font_size * 0.4;
    let mut decorations = vec![Decoration::Label {
        x: input.left,
        y: input.text_top,
        line_height: input.line_height,
        line: Box::new(icon),
    }];
    if input.default_title {
        let title = default_callout_title(input.kind);
        let line = shape_styled_label(
            input.text_system,
            theme,
            &title,
            input.font_size,
            accent,
            true,
        );
        decorations.push(Decoration::Label {
            x: input.left + text_offset,
            y: input.text_top,
            line_height: input.line_height,
            line: Box::new(line),
        });
    }
    CalloutTitleLayout {
        text_offset,
        decorations,
    }
}

fn default_callout_title(kind: &str) -> String {
    let kind = kind.to_lowercase();
    let mut characters = kind.chars();
    let Some(first) = characters.next() else {
        return "Note".to_owned();
    };
    first.to_uppercase().chain(characters).collect()
}

/// What the decorations of one leaf need to know about it.
pub struct DecorationInput<'a> {
    /// The theme.
    pub theme: &'a Theme,
    /// The text system, to shape labels.
    pub text_system: &'a WindowTextSystem,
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
            // Callout cards are emitted once per contiguous source container
            // after all leaf heights are known, not as overlapping leaf tint.
            Container::Callout { .. } => {}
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
    shape_styled_label(input.text_system, input.theme, text, size, color, false)
}

pub(super) fn shape_styled_label(
    text_system: &WindowTextSystem,
    theme: &Theme,
    text: &str,
    size: f32,
    color: Hsla,
    semibold: bool,
) -> ShapedLine {
    let mut face = font(theme.body_font.clone());
    if semibold {
        face.weight = FontWeight::SEMIBOLD;
    }
    let run = TextRun {
        len: text.len(),
        font: face,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    text_system.shape_line(SharedString::from(text.to_owned()), px(size), &[run], None)
}

#[cfg(test)]
mod tests {
    use pica_buffer::Rope;
    use pica_editor::{DisplayMap, ProjectionPolicy, present_block};
    use pica_markdown::{DialectFlags, SyntaxTree};

    use super::*;

    fn callout_bands(leaves: &[Leaf], geometry: &[(f32, f32)]) -> Vec<CalloutBand> {
        callout_bands_of(leaves, geometry, Part::whole(leaves.len()))
    }

    fn leaves(source: &str) -> Vec<Leaf> {
        let rope = Rope::from(source);
        let syntax = SyntaxTree::parse(&rope, DialectFlags::pica());
        let map = DisplayMap::build(&rope, &syntax, ProjectionPolicy::LiveWysiwyg, &[], None);
        present_block(&rope, &syntax, &map, 0)
            .expect("one top-level block")
            .leaves
    }

    #[test]
    fn one_callout_band_covers_gaps_blank_lines_and_paragraphs() {
        let leaves = leaves("> [!NOTE]\n> first\n>\n> second");
        assert_eq!(leaves.len(), 4);
        let geometry = [(0.0, 20.0), (24.0, 20.0), (44.0, 10.0), (54.0, 20.0)];
        let bands = callout_bands(&leaves, &geometry);
        assert_eq!(
            bands,
            vec![CalloutBand {
                leaf: 0,
                level: 0,
                kind: "note".to_owned(),
                top: 0.0,
                bottom: 74.0,
                cut_top: false,
                cut_bottom: false,
            }]
        );
        let decorations = callout_band_decorations(&Theme::light(), 400.0, &bands[0]);
        assert_eq!(decorations.len(), 2, "one tint and one bar");
        assert!(matches!(
            decorations[0],
            Decoration::Fill {
                rect: Rect {
                    y: 0.0,
                    h: 74.0,
                    ..
                },
                ..
            }
        ));
    }

    #[test]
    fn nested_and_adjacent_callouts_have_distinct_bands() {
        let nested = leaves("> > [!WARNING]\n> > body");
        let bands = callout_bands(&nested, &[(0.0, 20.0), (24.0, 20.0)]);
        assert_eq!(bands.len(), 1);
        assert_eq!(bands[0].level, 1);
        assert_eq!(bands[0].kind, "warning");

        let mut adjacent = leaves("> [!NOTE]\n> first");
        adjacent.extend(leaves("> [!NOTE]\n> second"));
        let bands = callout_bands(
            &adjacent,
            &[(0.0, 20.0), (24.0, 20.0), (48.0, 20.0), (72.0, 20.0)],
        );
        assert_eq!(bands.len(), 2, "source ranges separate equal types");
        assert_eq!(bands[0].leaf, 0);
        assert_eq!(bands[1].leaf, 2);
        assert_eq!((bands[0].top, bands[0].bottom), (0.0, 44.0));
        assert_eq!((bands[1].top, bands[1].bottom), (48.0, 92.0));
    }

    #[test]
    fn parts_of_a_callout_tile_the_card_and_are_cut_square() {
        let all = leaves("> [!NOTE]\n> first\n>\n> second\n>\n> third\n>\n> fourth");
        let n = all.len();
        assert!(n >= 6, "{n} leaves");
        let geometry: Vec<(f32, f32)> = (0..n).map(|at| (at as f32 * 24.0, 20.0)).collect();
        let whole = callout_bands(&all, &geometry);
        assert_eq!(whole.len(), 1);
        let cut = 3;
        // The first part holds `cut` leaves and sees the one after them.
        let first = callout_bands_of(
            &all[..=cut],
            &geometry[..=cut],
            Part {
                before: None,
                own: cut,
            },
        );
        // The second part is laid out from its own top (0).
        let local: Vec<(f32, f32)> = geometry[cut..]
            .iter()
            .map(|(top, height)| (top - geometry[cut].0, *height))
            .collect();
        let second = callout_bands_of(
            &all[cut..],
            &local,
            Part {
                before: Some(&all[cut - 1]),
                own: n - cut,
            },
        );
        assert_eq!((first.len(), second.len()), (1, 1));
        let (a, b) = (&first[0], &second[0]);
        assert!(!a.cut_top && a.cut_bottom && b.cut_top && !b.cut_bottom);
        assert_eq!((a.top, a.bottom), (whole[0].top, geometry[cut].0));
        assert_eq!(b.top, 0.0);
        assert_eq!(b.bottom + geometry[cut].0, whole[0].bottom);
        let theme = Theme::light();
        let radius = |band: &CalloutBand| match callout_band_decorations(&theme, 400.0, band)[0] {
            Decoration::Fill { radius, .. } => radius,
            _ => f32::NAN,
        };
        assert_eq!((radius(a), radius(b)), (0.0, 0.0));
        assert_eq!(radius(&whole[0]), theme.corner_radius);
    }

    #[test]
    fn default_titles_are_case_insensitive() {
        for (kind, title) in [
            ("note", "Note"),
            ("WARNING", "Warning"),
            ("tip", "Tip"),
            ("danger", "Danger"),
            ("custom_kind", "Custom_kind"),
            ("", "Note"),
        ] {
            assert_eq!(default_callout_title(kind), title);
        }
    }
}
