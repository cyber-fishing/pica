//! Read-only rendered block & inline-math diff primitives for Agent visual review.
//!
//! Renders individual top-level blocks (`Heading`, `Paragraph`, `List`, `Callout`,
//! `MathBlock`, `Mermaid`, `Table`, `CodeBlock`, `Image`) using Pica's native
//! RaTeX, Mermaid, and typography pipeline—never raw truncated Markdown/LaTeX—
//! while strictly avoiding `leaf-*` keys and duplicate interactive keys.

use std::collections::HashSet;

use pica_buffer::{Revision, Rope, TextSource as _};
use pica_editor::{
    Container, Leaf, LeafKind, ListMarker, ProjectionPolicy, TableView, ViewportProjection,
};
use pica_markdown::SyntaxTree;
use rune::{Color, El, InlineBox, Span, TextHighlight, col, row, text};

use crate::agent_inline_review::block_diff::{
    BlockFamily, ParsedReviewBlock, diff_inline_atoms, project_leaf_atoms,
};
use crate::diff_ui::EditorialDiffStyle;
use crate::layout_engine::DocumentStyleSheet;
use crate::rich_islands::math::{
    block_math_body_text, block_math_element_styled_numbered, extract_latex_tag,
    inline_math_box_sized_mode, inline_math_image_sized_mode,
};
use crate::rich_islands::table::TableModel;
use crate::state::WorkbenchState;
use crate::theme::{CalloutFamily, WorkbenchTheme, cjk_punctuation_span_styles};

use super::super::leaves::styled_run_span;
use super::table_code::callout_default_title;
use super::visual_diff_controls::{
    extract_fenced_inner, extract_fenced_lang_and_body, render_visual_code, render_visual_image,
};

/// Which side of a visual diff is being rendered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DiffSide {
    Neutral,
    Before,
    After,
}

/// Shared rendering context passed into visual block diff builders.
pub(super) struct VisualDiffEnv<'a> {
    pub host: &'a WorkbenchState,
    pub sheet: &'a DocumentStyleSheet,
    pub theme: WorkbenchTheme,
    pub scale: f32,
    pub avail_width: f32,
    pub key_prefix: &'a str,
}

/// Renders one projected prose/heading/list/callout leaf with real typography,
/// inline RaTeX `$...$` math, and semantic word/formula diff highlights.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_projected_leaf_diff(
    env: &VisualDiffEnv<'_>,
    scope_key: &str,
    rope: &Rope,
    leaf: &Leaf,
    changed_atoms: Option<&HashSet<usize>>,
    side: DiffSide,
    pane_width: f32,
    style: EditorialDiffStyle,
) -> El {
    let (visible, styled_runs, math_mounts, atoms) = project_leaf_atoms(rope, leaf);
    let is_heading = matches!(leaf.kind, LeafKind::Heading { .. });
    let is_code_block = matches!(leaf.kind, LeafKind::CodeBlock { .. });
    let block_style = env.sheet.block_for_leaf(&leaf.kind);
    let host_font = block_style.font;
    let host_color = match side {
        DiffSide::Before => env.theme.ink.alpha(0.90),
        DiffSide::After | DiffSide::Neutral => block_style.color,
    };
    let host_size = host_font.size;
    let host_lh = host_font.line_px();

    let mut spans: Vec<Span> = Vec::new();
    let mut strikes: Vec<(usize, usize, Option<Color>)> = Vec::new();
    let mut baseline_offsets: Vec<(std::ops::Range<usize>, f32)> = Vec::new();
    let mut highlights: Vec<TextHighlight> = Vec::new();

    for (range, run_style, class) in &styled_runs {
        let (span, strike_color, baseline_off) = styled_run_span(
            *run_style,
            *class,
            range.clone(),
            host_size,
            host_lh,
            is_heading,
            is_code_block,
            env.theme,
            env.sheet,
            true,
        );
        if let Some(off) = baseline_off {
            baseline_offsets.push((range.clone(), off));
        }
        spans.push(span);
        if let Some(sc) = strike_color {
            strikes.push((range.start, range.end, Some(sc)));
        }
    }

    let mut changed_math: HashSet<usize> = HashSet::new();
    if let Some(changed) = changed_atoms {
        let (bg, strike) = match side {
            DiffSide::Before => (style.del_bg, Some(style.del_color)),
            DiffSide::After => (style.ins_bg, None),
            DiffSide::Neutral => (Color::TRANSPARENT, None),
        };
        if side != DiffSide::Neutral {
            for &atom_idx in changed {
                let Some(atom) = atoms.get(atom_idx) else {
                    continue;
                };
                if let Some(m_idx) = atom.math_index {
                    changed_math.insert(m_idx);
                } else if !atom.rendered_range.is_empty() {
                    let r = &atom.rendered_range;
                    highlights.push(TextHighlight::new(r.clone(), bg).radius(2.5));
                    if let Some(sc) = strike {
                        strikes.push((r.start, r.end, Some(sc)));
                    }
                }
            }
        }
    }

    let cjk_spans = cjk_punctuation_span_styles(&visible, &spans, None);

    let mut txt = text(if visible.is_empty() {
        " ".to_owned()
    } else {
        visible.clone()
    })
    .key(format!("{scope_key}-prose"))
    .w_full()
    .min_w(0.0)
    .font(host_font)
    .color(host_color)
    .wrap_anywhere();

    if !spans.is_empty() {
        txt = txt.spans(spans);
    }
    if !cjk_spans.is_empty() {
        txt = txt.span_styles(cjk_spans);
    }
    if !strikes.is_empty() {
        txt = txt.strikes(strikes);
    }
    if !baseline_offsets.is_empty() {
        txt = txt.span_baseline_offsets(baseline_offsets);
    }
    for hl in highlights {
        txt = txt.text_highlight(hl);
    }

    let math_size = env.sheet.inline_math_size(&leaf.kind);
    let max_inline_w = (pane_width - 12.0).max(72.0);
    for (m_idx, (byte_pos, m_span)) in math_mounts.iter().enumerate() {
        let latex = rope.slice(m_span.body.clone());
        let is_changed = side != DiffSide::Neutral && changed_math.contains(&m_idx);
        let box_opt = inline_math_box_sized_mode(
            &env.host.app.islands.math,
            latex.as_ref(),
            m_span.display,
            math_size,
            host_color,
            env.scale,
            false,
        );
        if is_changed {
            let tint = if side == DiffSide::Before {
                style.del_bg
            } else {
                style.ins_bg
            };
            if let Some((w, h, baseline, widget)) = box_opt {
                let total_w = (w + 4.0).min(max_inline_w);
                let inner = if w + 4.0 > max_inline_w {
                    row()
                        .w((total_w - 4.0).max(40.0))
                        .max_w((total_w - 4.0).max(40.0))
                        .scroll_x()
                        .items_center()
                        .child(widget)
                } else {
                    widget
                };
                let boxed = row()
                    .w(total_w)
                    .px(2.0)
                    .radius(3.0)
                    .fill(tint)
                    .items_center()
                    .child(inner);
                txt = txt.inline(
                    *byte_pos,
                    InlineBox::new(total_w, h).baseline(baseline),
                    boxed,
                );
            } else {
                let fallback = row().px(3.0).radius(3.0).fill(tint).child(
                    text(format!("${}$", latex.trim()))
                        .font(env.theme.mono_xs)
                        .color(host_color),
                );
                txt = txt.inline(
                    *byte_pos,
                    InlineBox::new(48.0, host_lh).baseline(host_size),
                    fallback,
                );
            }
        } else if let Some((w, h, baseline, widget)) = box_opt {
            if w > max_inline_w {
                let lane = row()
                    .w(max_inline_w)
                    .max_w(max_inline_w)
                    .scroll_x()
                    .items_center()
                    .child(widget);
                txt = txt.inline(
                    *byte_pos,
                    InlineBox::new(max_inline_w, h).baseline(baseline),
                    lane,
                );
            } else if let Some(img) = inline_math_image_sized_mode(
                &env.host.app.islands.math,
                latex.as_ref(),
                m_span.display,
                math_size,
                host_color,
                env.scale,
                false,
            ) {
                txt = txt.inline_image(*byte_pos..(*byte_pos + '\u{FFFC}'.len_utf8()), img);
            }
        }
    }

    wrap_leaf_containers(txt, leaf, env.theme, env.sheet)
}

fn wrap_leaf_containers(
    mut node: El,
    leaf: &Leaf,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
) -> El {
    for container in leaf.containers.iter().rev() {
        match container {
            Container::ListItem { marker, first, .. } => {
                let marker_el = if *first {
                    match marker {
                        ListMarker::Bullet => text("•").font(theme.ui).color(theme.muted).w(14.0),
                        ListMarker::Ordered { number, delimiter } => {
                            text(format!("{number}{delimiter}"))
                                .font(theme.caption)
                                .color(theme.muted)
                                .min_w(18.0)
                        }
                        ListMarker::Task { checked, .. } => {
                            text(if *checked { "☑" } else { "☐" })
                                .font(theme.ui)
                                .color(if *checked { theme.accent } else { theme.muted })
                                .w(16.0)
                        }
                    }
                } else {
                    text(" ").w(14.0)
                };
                node = row()
                    .w_full()
                    .min_w(0.0)
                    .items_start()
                    .gap(6.0)
                    .child(marker_el)
                    .child(col().grow(1.0).shrink().min_w(0.0).child(node));
            }
            Container::Quote => {
                node = col()
                    .w_full()
                    .min_w(0.0)
                    .pl(10.0)
                    .border_sides([0.0, 0.0, 0.0, 2.0], sheet.quote.accent_color)
                    .child(node);
            }
            Container::Callout { kind, .. } => {
                let family = CalloutFamily::from_kind(kind);
                let (bg, accent) = theme.callout_colors(family);
                node = col()
                    .w_full()
                    .min_w(0.0)
                    .px(10.0)
                    .py(6.0)
                    .gap(3.0)
                    .radius(4.0)
                    .fill(bg)
                    .border_sides([0.0, 0.0, 0.0, 2.5], accent)
                    .child(
                        text(callout_default_title(kind))
                            .font(theme.caption_strong)
                            .color(accent),
                    )
                    .child(node);
            }
            Container::Footnote { id, first } => {
                let marker = if *first {
                    text(format!("[^{id}]"))
                        .font(theme.caption_strong)
                        .color(theme.muted)
                } else {
                    text(" ").w(18.0)
                };
                node = row()
                    .w_full()
                    .min_w(0.0)
                    .items_start()
                    .gap(6.0)
                    .child(marker)
                    .child(col().grow(1.0).shrink().min_w(0.0).child(node));
            }
        }
    }
    node
}

/// Renders one complete top-level block visually (prose, math, Mermaid, table,
/// code, or image), optionally diffing against a paired counterpart block.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_single_visual_block(
    env: &VisualDiffEnv<'_>,
    scope_key: &str,
    rope: &Rope,
    tree: &SyntaxTree,
    block: &ParsedReviewBlock,
    counterpart: Option<(&Rope, &SyntaxTree, &ParsedReviewBlock)>,
    side: DiffSide,
    pane_width: f32,
    style: EditorialDiffStyle,
) -> El {
    let vp = ViewportProjection::new(rope, tree, ProjectionPolicy::Reading, &[], None);
    let leaves = pica_editor::present_block(rope, tree, &vp, block.tree_index)
        .map(|p| p.leaves)
        .unwrap_or_default();
    match block.family {
        BlockFamily::Math => {
            let raw_body = leaves
                .iter()
                .find_map(|l| block_math_body_text(rope, &l.runs))
                .unwrap_or_else(|| {
                    block
                        .norm_src
                        .trim_start_matches("$$")
                        .trim_end_matches("$$")
                        .trim()
                        .to_owned()
                });
            let eq_tag = extract_latex_tag(&raw_body);
            let math_el = block_math_element_styled_numbered(
                &env.host.app.islands.math,
                &raw_body,
                env.theme,
                env.sheet,
                env.scale,
                eq_tag.as_deref(),
                None,
                Some((pane_width - 16.0).max(160.0)),
            );
            wrap_rich_diff_wash(math_el, side, style)
        }
        BlockFamily::Mermaid => {
            let code = extract_fenced_inner(&block.norm_src);
            let el = env.host.app.islands.mermaid.render_static_preview(
                &format!("mermaid-review-{scope_key}"),
                &code,
                env.theme,
                (pane_width - 16.0).max(180.0),
            );
            wrap_rich_diff_wash(el, side, style)
        }
        BlockFamily::Table => render_visual_table(
            env,
            scope_key,
            rope,
            tree,
            &leaves,
            counterpart,
            side,
            pane_width,
            style,
        ),
        BlockFamily::Code => {
            let (lang, code) = extract_fenced_lang_and_body(&block.norm_src);
            render_visual_code(
                env,
                scope_key,
                lang.as_deref(),
                &code,
                counterpart,
                side,
                style,
            )
        }
        BlockFamily::ThematicBreak => col()
            .w_full()
            .py(6.0)
            .child(row().w_full().h(1.0).fill(env.theme.rule)),
        BlockFamily::Image => render_visual_image(env, scope_key, &block.norm_src, side, style),
        BlockFamily::Heading
        | BlockFamily::Paragraph
        | BlockFamily::List
        | BlockFamily::QuoteOrCallout
        | BlockFamily::Html => render_visual_prose_block(
            env,
            scope_key,
            rope,
            &leaves,
            counterpart,
            side,
            pane_width,
            style,
        ),
    }
}

pub(super) fn wrap_rich_diff_wash(inner: El, side: DiffSide, style: EditorialDiffStyle) -> El {
    match side {
        DiffSide::Neutral => inner,
        DiffSide::Before => col()
            .w_full()
            .min_w(0.0)
            .pl(8.0)
            .py(4.0)
            .pr(6.0)
            .radius(4.0)
            .fill(style.del_bg.alpha(0.32))
            .border_sides([0.0, 0.0, 0.0, 2.0], style.del_color.alpha(0.75))
            .child(inner),
        DiffSide::After => col()
            .w_full()
            .min_w(0.0)
            .pl(8.0)
            .py(4.0)
            .pr(6.0)
            .radius(4.0)
            .fill(style.ins_bg.alpha(0.32))
            .border_sides([0.0, 0.0, 0.0, 2.0], style.ins_color.alpha(0.75))
            .child(inner),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_visual_prose_block(
    env: &VisualDiffEnv<'_>,
    scope_key: &str,
    rope: &Rope,
    leaves: &[Leaf],
    counterpart: Option<(&Rope, &SyntaxTree, &ParsedReviewBlock)>,
    side: DiffSide,
    pane_width: f32,
    style: EditorialDiffStyle,
) -> El {
    let other_leaves: Vec<Leaf> = counterpart
        .and_then(|(orope, otree, ob)| {
            let vp = ViewportProjection::new(orope, otree, ProjectionPolicy::Reading, &[], None);
            pica_editor::present_block(orope, otree, &vp, ob.tree_index).map(|p| p.leaves)
        })
        .unwrap_or_default();

    let mut stack = col().w_full().min_w(0.0).gap(4.0);
    for (idx, leaf) in leaves.iter().enumerate() {
        let changed = match (counterpart, other_leaves.get(idx)) {
            (Some((orope, _, _)), Some(other_leaf)) => {
                let (_, _, _, my_atoms) = project_leaf_atoms(rope, leaf);
                let (_, _, _, other_atoms) = project_leaf_atoms(orope, other_leaf);
                let (del, ins) = match side {
                    DiffSide::Before => diff_inline_atoms(&my_atoms, &other_atoms),
                    DiffSide::After => diff_inline_atoms(&other_atoms, &my_atoms),
                    DiffSide::Neutral => (HashSet::new(), HashSet::new()),
                };
                Some(if side == DiffSide::Before { del } else { ins })
            }
            (Some(_), None) | (None, _) if side != DiffSide::Neutral => {
                let (_, _, _, my_atoms) = project_leaf_atoms(rope, leaf);
                Some((0..my_atoms.len()).collect())
            }
            _ => None,
        };
        stack = stack.child(render_projected_leaf_diff(
            env,
            &format!("{scope_key}-l{idx}"),
            rope,
            leaf,
            changed.as_ref(),
            side,
            pane_width,
            style,
        ));
    }
    stack
}

#[allow(clippy::too_many_arguments)]
fn render_visual_table(
    env: &VisualDiffEnv<'_>,
    scope_key: &str,
    rope: &Rope,
    tree: &SyntaxTree,
    leaves: &[Leaf],
    counterpart: Option<(&Rope, &SyntaxTree, &ParsedReviewBlock)>,
    side: DiffSide,
    pane_width: f32,
    style: EditorialDiffStyle,
) -> El {
    let Some(leaf) = leaves.first() else {
        return col();
    };
    let Some(tv) = TableView::at(tree, leaf.content_range.start) else {
        return text(rope.slice(leaf.range.clone()).into_owned())
            .w_full()
            .min_w(0.0)
            .font(env.theme.ui)
            .color(env.theme.ink)
            .wrap_anywhere();
    };
    let model = TableModel::from_table(rope, tree, &tv, &leaf.runs, Revision::default(), scope_key);
    let other_model = counterpart.and_then(|(orope, otree, ob)| {
        let ovp = ViewportProjection::new(orope, otree, ProjectionPolicy::Reading, &[], None);
        let op = pica_editor::present_block(orope, otree, &ovp, ob.tree_index)?;
        let oleaf = op.leaves.first()?;
        let otv = TableView::at(otree, oleaf.content_range.start)?;
        Some(TableModel::from_table(
            orope,
            otree,
            &otv,
            &oleaf.runs,
            Revision::default(),
            "other",
        ))
    });

    let cols = model.header.len().max(1);
    let cell_w = ((pane_width - 20.0) / cols as f32).clamp(90.0, 260.0);
    let total_w = cell_w * cols as f32;
    let tint_bg = match side {
        DiffSide::Before => style.del_bg.alpha(0.55),
        DiffSide::After => style.ins_bg.alpha(0.55),
        DiffSide::Neutral => Color::TRANSPARENT,
    };

    let mut grid = col()
        .w(total_w.max(pane_width - 16.0))
        .border_sides([1.0, 0.0, 1.0, 0.0], env.theme.rule.alpha(0.6));

    // Header row
    let mut hrow = row()
        .w_full()
        .fill(env.theme.sunken.alpha(0.65))
        .border_sides([0.0, 0.0, 1.0, 0.0], env.theme.rule.alpha(0.65));
    for (ci, cell_text) in model.header.iter().enumerate() {
        let changed = side != DiffSide::Neutral
            && other_model
                .as_ref()
                .is_none_or(|om| om.header.get(ci).map(String::as_str) != Some(cell_text.as_str()));
        let mut cell = col()
            .grow(1.0)
            .shrink()
            .min_w(cell_w)
            .px(8.0)
            .py(5.0)
            .child(
                text(cell_text.clone())
                    .w_full()
                    .min_w(0.0)
                    .font(env.theme.caption_strong)
                    .color(env.theme.ink)
                    .wrap_anywhere(),
            );
        if changed {
            cell = cell.fill(tint_bg);
        }
        hrow = hrow.child(cell);
    }
    grid = grid.child(hrow);

    // Body rows
    for (ri, rcells) in model.body.iter().enumerate() {
        let mut brow = row()
            .w_full()
            .border_sides([0.0, 0.0, 1.0, 0.0], env.theme.rule.alpha(0.30));
        for ci in 0..cols {
            let val = rcells.get(ci).map(String::as_str).unwrap_or("");
            let changed = side != DiffSide::Neutral
                && other_model.as_ref().is_none_or(|om| {
                    om.body.get(ri).and_then(|r| r.get(ci)).map(String::as_str) != Some(val)
                });
            let mut cell = col()
                .grow(1.0)
                .shrink()
                .min_w(cell_w)
                .px(8.0)
                .py(5.0)
                .child(
                    text(if val.is_empty() { " " } else { val })
                        .w_full()
                        .min_w(0.0)
                        .font(env.theme.detail)
                        .color(env.theme.ink)
                        .wrap_anywhere(),
                );
            if changed {
                cell = cell.fill(tint_bg);
            }
            brow = brow.child(cell);
        }
        grid = grid.child(brow);
    }

    if total_w > pane_width - 12.0 {
        col()
            .key(format!("{scope_key}-table-scroll-x"))
            .w_full()
            .min_w(0.0)
            .scroll_x()
            .child(grid)
    } else {
        col().w_full().min_w(0.0).child(grid)
    }
}
