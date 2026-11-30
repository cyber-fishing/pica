//! Laying a presented block out: shaping its text and placing its leaves.

use std::sync::Arc;

use gpui::WindowTextSystem;
use pica_buffer::{BufferOffset, Revision, Rope};
use pica_editor::{BlockPresentation, Container, Leaf, LeafKind};
use pica_markdown::SyntaxTree;

use crate::canvas::decor::{
    CalloutTitleInput, Decoration, DecorationInput, Part, callout_band_decorations,
    callout_bands_of, callout_title, decorations as leaf_decorations, shape_styled_label,
};
use crate::canvas::geometry::Rect;
use crate::canvas::grid_build::layout_table;
use crate::canvas::layout::{
    BlockLayout, FrontmatterDep, HighlightDep, LeafLayout, MathBox, MathDep, MediaBox, MediaDep,
    MermaidBox, MermaidDep, PlayerBox,
};
use crate::canvas::shape::{RowMetrics, TextSpec, shape_rows, shape_text, tail_range};
use crate::canvas::style::{Mode, SizeRole, leaf_style};
use crate::canvas::textmap::BlockOffset;
use crate::highlight::{BufferScopeSpan, CodeSource, HighlightSlot, HighlightStore};
use crate::math::inline::{self, Formula};
use crate::math::leaf::{self, BlockMath};
use crate::math::{MathContext, MathImage};
use crate::media::{self, MediaBlock, MediaContext};
use crate::mermaid::leaf::{self as mermaid_leaf, MermaidBlock};
use crate::mermaid::{MermaidContext, MermaidImage};
use crate::theme::Theme;

/// The narrowest text area a leaf is shaped for.
const MIN_TEXT_WIDTH: f32 = 48.0;

/// Everything shaping needs besides the block.
pub struct BuildContext<'a> {
    /// The theme.
    pub theme: &'a Theme,
    /// The text system to shape with.
    pub text_system: &'a WindowTextSystem,
    /// The width of the text column.
    pub width: f32,
    /// How the block is presented.
    pub mode: Mode,
    /// Where typeset formulas come from.
    pub math: MathContext<'a>,
    /// Where decoded local Markdown images come from.
    pub media: MediaContext<'a>,
    /// Where statically rendered Mermaid diagrams come from.
    pub mermaid: MermaidContext<'a>,
    /// The bounded Tree-sitter scope cache.
    pub highlighting: &'a HighlightStore,
    /// The document revision queued jobs must belong to.
    pub revision: Revision,
    /// The syntax tree of the document, for the structure of tables.
    pub syntax: &'a SyntaxTree,
}

/// Lays out `block`, which starts at `origin` in `text`. `at_document_end`
/// marks the last block of the document, whose final line break is shown as an
/// empty last line. `code_body` is the CST body range when this is a fenced
/// code block.
#[must_use]
pub fn layout_block(
    cx: &BuildContext<'_>,
    text: &Rope,
    origin: BufferOffset,
    block: &BlockPresentation,
    at_document_end: bool,
    code_body: Option<std::ops::Range<BufferOffset>>,
) -> BlockLayout {
    let part = Part::whole(block.leaves.len());
    layout_part(cx, text, origin, block, at_document_end, code_body, part)
}

/// Lays out `block` of which only `part` is wanted: the leaves of the part and
/// the one after it, which supplies the gap and the container continuation.
/// Callout cards are cut at the part's edges, see [`Part`].
#[must_use]
pub(super) fn layout_part(
    cx: &BuildContext<'_>,
    text: &Rope,
    origin: BufferOffset,
    block: &BlockPresentation,
    at_document_end: bool,
    code_body: Option<std::ops::Range<BufferOffset>>,
    part: Part<'_>,
) -> BlockLayout {
    let live = cx.mode == Mode::Live;
    let (highlight_scopes, highlight) = highlight_block(cx, text, block, code_body.as_ref());
    let gap = if live { cx.theme.leaf_spacing } else { 0.0 };
    let mut y = 0.0;
    let mut math = Vec::new();
    let mut media = Vec::new();
    let mut mermaid = Vec::new();
    let mut leaves = Vec::with_capacity(block.leaves.len());
    for (at, leaf) in block.leaves.iter().enumerate() {
        let next = block.leaves.get(at + 1);
        let last_of_document = at_document_end && next.is_none();
        let site = Site {
            origin,
            top: y,
            next,
            last_of_document,
        };
        let laid = layout_leaf(
            cx,
            text,
            leaf,
            site,
            LeafExtras {
                math: &mut math,
                media: &mut media,
                mermaid: &mut mermaid,
                highlight_scopes: &highlight_scopes,
            },
        );
        y += laid.height;
        if let Some(next) = next
            && !is_blank(leaf)
            && !is_blank(next)
        {
            y += gap;
        }
        leaves.push(laid);
    }
    if live {
        let geometry: Vec<(f32, f32)> = leaves.iter().map(|leaf| (leaf.top, leaf.height)).collect();
        let mut groups: Vec<Vec<Decoration>> = std::iter::repeat_with(Vec::new)
            .take(leaves.len())
            .collect();
        for band in callout_bands_of(&block.leaves, &geometry, part) {
            groups[band.leaf].extend(callout_band_decorations(cx.theme, cx.width, &band));
        }
        for (target, mut group) in leaves.iter_mut().zip(groups) {
            if group.is_empty() {
                continue;
            }
            // Bands arrive outermost first; preserve that order so nested
            // callouts paint over, rather than underneath, their parent.
            group.append(&mut target.decorations);
            target.decorations = group;
        }
    }
    let all_blank = block.leaves.iter().all(is_blank);
    let spacing = if live && !all_blank {
        cx.theme.block_spacing
    } else {
        0.0
    };
    let len = BufferOffset::range_len(&block.range);
    BlockLayout {
        height: y + spacing,
        leaves,
        range: BlockOffset::ZERO..BlockOffset::relative(origin, origin + len),
        math,
        media,
        mermaid,
        highlight,
        windowed: false,
    }
}

fn highlight_block(
    cx: &BuildContext<'_>,
    text: &Rope,
    block: &BlockPresentation,
    body: Option<&std::ops::Range<BufferOffset>>,
) -> (Vec<BufferScopeSpan>, Option<HighlightDep>) {
    let Some(body) = body else {
        return (Vec::new(), None);
    };
    let Some(leaf) = block.leaves.first() else {
        return (Vec::new(), None);
    };
    let LeafKind::CodeBlock {
        language: Some(language),
    } = &leaf.kind
    else {
        return (Vec::new(), None);
    };
    let Some(source) = CodeSource::from_runs(text, body, &leaf.runs) else {
        return (Vec::new(), None);
    };
    let Some((key, slot)) = cx.highlighting.lookup(&source, language, cx.revision) else {
        return (Vec::new(), None);
    };
    match slot {
        HighlightSlot::Pending => (Vec::new(), Some(HighlightDep { key })),
        HighlightSlot::Failed => (Vec::new(), None),
        HighlightSlot::Ready(scopes) => {
            let mut mapped = Vec::new();
            for span in scopes.iter() {
                mapped.extend(source.map_scope(&span.range, span.scope));
            }
            (mapped, None)
        }
    }
}

fn is_blank(leaf: &Leaf) -> bool {
    matches!(leaf.kind, LeafKind::Blank)
}

/// Where a leaf sits: the start of its block, its top in the block, the leaf
/// after it and whether it ends the document.
#[derive(Clone, Copy)]
struct Site<'a> {
    origin: BufferOffset,
    top: f32,
    next: Option<&'a Leaf>,
    last_of_document: bool,
}

/// What a leaf draws instead of, or besides, its text.
#[derive(Default)]
struct Formulas {
    /// The typeset block formula that replaces the leaf's source.
    rendered: Option<Arc<MathImage>>,
    /// The leaf shows no source at all (typeset, or waiting for the render).
    hides_source: bool,
    /// The typeset formula shown below the revealed source.
    preview: Option<Arc<MathImage>>,
    /// The formula is broken.
    failed: bool,
    /// Inline formulas drawn over their placeholders.
    inline: Vec<Formula>,
}

fn formulas_of(
    cx: &BuildContext<'_>,
    text: &Rope,
    origin: BufferOffset,
    leaf: &Leaf,
    font_size: f32,
    deps: &mut Vec<MathDep>,
) -> Formulas {
    let mut formulas = Formulas::default();
    if cx.mode != Mode::Live {
        return formulas;
    }
    match leaf::present(&cx.math, cx.theme, text, origin, leaf, deps) {
        Some(BlockMath::Rendered(image)) => {
            formulas.rendered = Some(image);
            formulas.hides_source = true;
        }
        Some(BlockMath::Placeholder) => formulas.hides_source = true,
        Some(BlockMath::Source { preview, failed }) => {
            formulas.preview = preview;
            formulas.failed = failed;
        }
        None if !matches!(leaf.kind, LeafKind::MathBlock) => {
            let at = (font_size, cx.theme.text);
            formulas.inline = inline::plan(&cx.math, text, origin, leaf, at, deps);
        }
        None => {}
    }
    formulas
}

/// The size of `image` painted into `available` logical pixels of width.
fn fit(image: &MathImage, available: f32) -> (f32, f32) {
    fit_size(image.width, image.height, available)
}

fn fit_mermaid(image: &MermaidImage, available: f32) -> (f32, f32) {
    fit_size(image.width, image.height, available)
}

fn fit_size(width: f32, height: f32, available: f32) -> (f32, f32) {
    if width > available && width > 0.0 {
        (available, height * available / width)
    } else {
        (width, height)
    }
}

/// Dependency collectors and CST-derived source data shared by a block's leaves.
struct LeafExtras<'a> {
    math: &'a mut Vec<MathDep>,
    media: &'a mut Vec<MediaDep>,
    mermaid: &'a mut Vec<MermaidDep>,
    highlight_scopes: &'a [BufferScopeSpan],
}

fn layout_leaf(
    cx: &BuildContext<'_>,
    text: &Rope,
    leaf: &Leaf,
    site: Site<'_>,
    extras: LeafExtras<'_>,
) -> LeafLayout {
    let LeafExtras {
        math: deps,
        media: media_deps,
        mermaid: mermaid_deps,
        highlight_scopes,
    } = extras;
    let Site {
        origin,
        top,
        next,
        last_of_document,
    } = site;
    let theme = cx.theme;
    let live = cx.mode == Mode::Live;
    let style = leaf_style(&leaf.kind, cx.mode);
    let font_size = match style.size {
        SizeRole::Body => theme.base_font_size,
        SizeRole::Heading(level) => theme.heading_size(level),
    };
    let line_height = font_size * theme.line_height_ratio;
    let indent = if live {
        leaf.containers.len() as f32 * theme.container_indent
    } else {
        0.0
    };
    let (grid, table) = layout_table(cx, text, (origin, leaf), top, indent, deps);
    let frontmatter = if live && matches!(leaf.kind, LeafKind::Frontmatter) {
        pica_editor::frontmatter_metadata(cx.syntax, text)
            .map(|metadata| pica_editor::frontmatter_summary(&metadata))
    } else {
        None
    };
    let media_block = if live && grid.is_none() && frontmatter.is_none() {
        media::present(&cx.media, text, cx.syntax, origin, leaf, media_deps)
    } else {
        None
    };
    let has_media = media_block.is_some();
    let mermaid_block = if live && grid.is_none() && frontmatter.is_none() && !has_media {
        mermaid_leaf::present(&cx.mermaid, theme, text, origin, leaf, mermaid_deps)
    } else {
        None
    };
    let has_mermaid = mermaid_block.is_some();
    let mermaid_hides_source = matches!(
        &mermaid_block,
        Some(MermaidBlock::Rendered(_) | MermaidBlock::Placeholder)
    );
    let formulas = if grid.is_some() || frontmatter.is_some() || has_media || has_mermaid {
        Formulas::default()
    } else {
        formulas_of(cx, text, origin, leaf, font_size, deps)
    };
    let surface = if formulas.rendered.is_some()
        || matches!(&mermaid_block, Some(MermaidBlock::Rendered(_)))
        || grid.is_some()
        || has_media
    {
        None
    } else {
        style.surface
    };
    let pad = if surface.is_some() {
        theme.surface_padding
    } else {
        0.0
    };
    let text_top = top + pad;
    let title = match &leaf.kind {
        LeafKind::CalloutTitle { marker, title }
            if live
                && !leaf
                    .runs
                    .iter()
                    .any(|run| run.range.start < marker.end && run.range.end > marker.start) =>
        {
            leaf.containers
                .iter()
                .rev()
                .find_map(|container| match container {
                    Container::Callout { kind, .. } => Some(kind.as_str()),
                    _ => None,
                })
                .map(|kind| {
                    callout_title(&CalloutTitleInput {
                        theme,
                        text_system: cx.text_system,
                        kind,
                        left: indent + pad,
                        text_top,
                        line_height,
                        font_size,
                        default_title: title.is_none(),
                    })
                })
        }
        _ => None,
    };
    let title_offset = title.as_ref().map_or(0.0, |title| title.text_offset);
    let text_left = indent + pad + title_offset;
    let available = (cx.width - text_left - pad).max(MIN_TEXT_WIDTH);

    let shows_text = !formulas.hides_source
        && !mermaid_hides_source
        && grid.is_none()
        && frontmatter.is_none()
        && !has_media;
    let tail = if last_of_document && shows_text {
        tail_range(text, leaf)
    } else {
        None
    };
    let shaped = shape_text(
        cx,
        text,
        TextSpec {
            origin,
            fallback: leaf.content_range.start,
            runs: if shows_text { &leaf.runs } else { &[] },
            formulas: &formulas.inline,
            scopes: highlight_scopes,
            tail,
            strip_syntax: false,
        },
        (&style, font_size),
    );
    let placeholders = inline::placeholders(&shaped, origin, &formulas.inline);
    let metrics = RowMetrics {
        font_size,
        line_height,
        width: available,
        blank_row: (live && is_blank(leaf)).then_some(line_height * theme.blank_line_ratio),
    };
    let (rows, row_top) = if formulas.rendered.is_some()
        || matches!(&mermaid_block, Some(MermaidBlock::Rendered(_)))
        || grid.is_some()
        || frontmatter.is_some()
        || has_media
    {
        (Vec::new(), 0.0)
    } else {
        shape_rows(cx, &shaped, &style, &metrics, &placeholders)
    };
    let room = cx.width - indent;
    let centred = |width: f32| indent + ((room - width) / 2.0).max(0.0);
    let mut height = row_top + 2.0 * pad;
    if let Some(grid) = &grid {
        height = grid.row_edges.last().map_or(0.0, |bottom| bottom - top);
    }
    if let Some(summary) = &frontmatter {
        height = crate::canvas::frontmatter::card_height(theme, summary);
    }
    let mut math = Vec::new();
    if let Some(image) = &formulas.rendered {
        let (w, h) = fit(image, room.max(MIN_TEXT_WIDTH));
        height = h + 2.0 * theme.math_block_padding;
        math.push(MathBox {
            image: Arc::clone(image),
            x: centred(w),
            y: top + theme.math_block_padding,
            w,
            h,
        });
    } else if let Some(image) = &formulas.preview {
        let (w, h) = fit(image, room.max(MIN_TEXT_WIDTH));
        let gap = theme.math_block_padding;
        math.push(MathBox {
            image: Arc::clone(image),
            x: centred(w),
            y: top + pad + row_top + gap,
            w,
            h,
        });
        height += gap + h;
    }
    let mut mermaid_images = Vec::new();
    match &mermaid_block {
        Some(MermaidBlock::Rendered(image)) => {
            let (w, h) = fit_mermaid(image, room.max(MIN_TEXT_WIDTH));
            height = h + 2.0 * theme.math_block_padding;
            mermaid_images.push(MermaidBox {
                image: Arc::clone(image),
                x: centred(w),
                y: top + theme.math_block_padding,
                w,
                h,
            });
        }
        Some(MermaidBlock::Source {
            preview: Some(image),
            ..
        }) => {
            let (w, h) = fit_mermaid(image, room.max(MIN_TEXT_WIDTH));
            let gap = theme.math_block_padding;
            mermaid_images.push(MermaidBox {
                image: Arc::clone(image),
                x: centred(w),
                y: top + pad + row_top + gap,
                w,
                h,
            });
            height += gap + h;
        }
        _ => {}
    }
    let mut media_images = Vec::new();
    let mut players = Vec::new();
    let media_placeholder = matches!(media_block, Some(MediaBlock::Placeholder));
    match media_block {
        Some(MediaBlock::Rendered(image)) => {
            let (w, h) = fit_size(image.width, image.height, room.max(MIN_TEXT_WIDTH));
            height = h;
            media_images.push(MediaBox {
                image,
                x: centred(w),
                y: top,
                w,
                h,
            });
        }
        Some(MediaBlock::Placeholder) => height = theme.base_font_size * 10.0,
        Some(MediaBlock::Player { key, view }) => {
            let (w, h) = crate::media::player_size(&view, room.max(MIN_TEXT_WIDTH));
            height = h;
            players.push(PlayerBox {
                key,
                kind: view.kind,
                x: centred(w),
                y: top,
                w,
                h,
            });
        }
        None => {}
    }
    let markers_folded = live
        && leaf
            .runs
            .first()
            .is_none_or(|run| run.range.start >= leaf.content_range.start);
    let continues = |level: usize| {
        next.is_some_and(|next| {
            next.containers.get(level).is_some()
                && next.containers.get(level) == leaf.containers.get(level)
        })
    };
    let mut decorations = title.map(|title| title.decorations).unwrap_or_default();
    if live {
        decorations.extend(leaf_decorations(&DecorationInput {
            theme,
            text_system: cx.text_system,
            containers: &leaf.containers,
            markers_folded,
            continues: &continues,
            top,
            height,
            text_top,
            line_height,
            font_size,
        }));
    }
    if media_placeholder {
        decorations.push(Decoration::Outline {
            rect: Rect {
                x: indent,
                y: top,
                w: room.max(0.0),
                h: height,
            },
            color: theme.rule,
            width: 1.0,
            radius: theme.corner_radius,
        });
    }
    let mermaid_error = match &mermaid_block {
        Some(MermaidBlock::Source {
            error: Some(error), ..
        }) => Some(error),
        _ => None,
    };
    if let Some(error) = mermaid_error {
        let mut message = format!("{}: {error}", crate::i18n::tr("mermaid.render_failed"));
        if message.chars().count() > 180 {
            message = message.chars().take(177).collect();
            message.push('…');
        }
        let error_height = theme.base_font_size * theme.line_height_ratio;
        let error_top = top + height;
        height += error_height + pad;
        decorations.push(Decoration::Label {
            x: text_left,
            y: error_top,
            line_height: error_height,
            line: Box::new(shape_styled_label(
                cx.text_system,
                theme,
                &message,
                theme.base_font_size * 0.85,
                theme.math_error,
                false,
            )),
        });
        decorations.push(Decoration::Outline {
            rect: Rect {
                x: indent,
                y: top,
                w: room.max(0.0),
                h: height,
            },
            color: theme.math_error,
            width: 1.0,
            radius: theme.corner_radius,
        });
    } else if formulas.failed {
        decorations.push(Decoration::Outline {
            rect: Rect {
                x: indent,
                y: top,
                w: room.max(0.0),
                h: height,
            },
            color: theme.math_error,
            width: 1.0,
            radius: theme.corner_radius,
        });
    }
    let end = BlockOffset::relative(origin, leaf.range.end);
    let mut laid = LeafLayout {
        range: BlockOffset::relative(origin, leaf.range.start)..end,
        top,
        height,
        box_left: indent,
        text_left,
        text_top,
        surface,
        rule: live
            && matches!(leaf.kind, LeafKind::ThematicBreak)
            && shaped.text.chars().all(|c| matches!(c, '\r' | '\n')),
        decorations,
        rows,
        map: shaped.map,
        math,
        media: media_images,
        players,
        mermaid: mermaid_images,
        grid,
        table,
        frontmatter: frontmatter.map(|summary| FrontmatterDep {
            summary,
            row_height: crate::canvas::frontmatter::row_height(theme),
            width: room.max(0.0),
        }),
        newline_width: font_size * 0.4,
        at_document_end: last_of_document,
    };
    let inline_boxes = laid.place_inline(&placeholders);
    laid.math.extend(inline_boxes);
    laid
}
