//! Leaf key parsing, omitted inline widget spans, rendered block cache lookup,
//! and O(1) rendered-byte-to-`BufferOffset` resolution.

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use pica_buffer::{BufferOffset, TextSource as _};
use pica_editor::{ProjectionPolicy, ViewportProjection};
use pica_workbench::plugins::ids as plugin_ids;
use rune::Picked;

use crate::pointer_autoscroll::{is_opaque_above_leaf, split_pane_prefix};
use crate::rich_islands::math::inline_math_spans;
use crate::state::{WindowHost, WindowViewMut, WorkbenchRead};

/// Parsed identity of a rendered document leaf element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum LeafHit {
    /// Stable monotonic `leaf-s{stable_id}-{leaf}` key bound to `DocStableIds`
    /// so structural edits above never shift surviving leaf identities (#599 G1).
    Stable { stable_id: u64, leaf: usize },
    /// Legacy offset-invariant `leaf-b{block}-{leaf}` key kept for unit tests.
    Indexed { block: usize, leaf: usize },
    /// Range-clipped `leaf-{start}-{end}-{index}` key used by active 2D table cell
    /// editors (which slice one cell out of a multi-cell table leaf).
    Range {
        range: Range<BufferOffset>,
        index: usize,
    },
    /// Dedicated trailing empty visual line at `document.text().end()` after a
    /// final stripped line ending (or empty document).
    Trailing,
}

/// Walks `picks` topmost-first and returns the first document `leaf-*` unless
/// an interactive widget or floating overlay sits visually above it.
pub(super) fn pick_target_leaf(picks: &[Picked]) -> Option<(String, LeafHit)> {
    for pick in picks {
        let Some(key) = pick.key() else {
            continue;
        };
        if let Some(leaf_hit) = parse_leaf_key(key) {
            return Some((key.to_owned(), leaf_hit));
        }
        if is_opaque_above_leaf(key) {
            return None;
        }
    }
    None
}

/// Computes the exact inline-math buffer ranges currently replaced by zero-byte
/// `InlineBox` widgets inside `leaf_hit`, matching `view::render_semantic_block`.
pub(super) fn resolve_ready_inline_math<S: WindowHost>(
    state: &S,
    window_key: &str,
    leaf_hit: &LeafHit,
) -> Vec<Range<BufferOffset>> {
    let Some(view) = state.view(Some(window_key)) else {
        return Vec::new();
    };
    let Some(id) = view.active_document() else {
        return Vec::new();
    };
    let Some((document, pane)) = view.document_and_pane(id) else {
        return Vec::new();
    };
    if pane.marked_range().is_some() {
        return Vec::new();
    }
    let policy = view.projection().unwrap_or(ProjectionPolicy::RawSource);
    let applied = view.window.settings_panel.applied_settings();
    if !policy.is_rendered() || !applied.plugins.enabled(plugin_ids::MATH_PREVIEW) {
        return Vec::new();
    }
    let Some(block_idx) = (match leaf_hit {
        LeafHit::Stable { stable_id, .. } => view
            .window
            .virtual_height_table
            .borrow()
            .block_index_of(id, *stable_id),
        LeafHit::Indexed { block, .. } => Some(*block),
        LeafHit::Range { range, .. } => document.syntax().top_level_index_at(range.start),
        LeafHit::Trailing => None,
    }) else {
        return Vec::new();
    };
    let reveal = crate::document::effective_reveal_ranges(
        pane,
        policy,
        view.window.pointer_reveal_frozen.as_deref(),
    );
    if let LeafHit::Range { range, .. } = leaf_hit
        && crate::document::range_touches_reveal(range, &reveal)
    {
        return Vec::new();
    }
    let Some(block) =
        resolve_rendered_block(view.window, id, document, pane, policy, block_idx, &reveal)
    else {
        return Vec::new();
    };
    let Some(leaf) = find_matching_leaf(&block, leaf_hit) else {
        return Vec::new();
    };
    let sheet = crate::settings_host::applied_stylesheet(&view, view.window.last_system_dark.get());
    let scale = view.window.display_scale.max(1.0);
    omitted_inline_spans_for_leaf(
        state,
        document,
        block.index,
        leaf,
        policy,
        &reveal,
        true,
        &sheet,
        scale,
    )
}

/// Returns the sorted buffer ranges omitted from Rune's rendered text for `leaf`
/// because they were replaced inline by a ready math widget (`$...$` / `$$...$$`)
/// or an unrevealed footnote chip (`[^id]`).
///
/// Shared by pointer hit-testing and visual keyboard navigation so both resolve
/// identical rendered bytes to identical source [`BufferOffset`]s.
#[allow(clippy::too_many_arguments)]
pub(crate) fn omitted_inline_spans_for_leaf<S: WindowHost>(
    state: &S,
    document: &pica_editor::DocumentSession,
    block_index: usize,
    leaf: &crate::document::LeafSnapshot,
    policy: ProjectionPolicy,
    reveal: &[Range<BufferOffset>],
    math_enabled: bool,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    scale: f32,
) -> Vec<Range<BufferOffset>> {
    if !policy.is_rendered() {
        return Vec::new();
    }
    let mut replaced: Vec<Range<BufferOffset>> = if math_enabled {
        let raw_runs = leaf.to_editor_runs();
        let math_size = sheet.inline_math_size(&leaf.kind);
        let math_color = sheet.block_for_leaf(&leaf.kind).color;
        inline_math_spans(document.text(), &raw_runs)
            .into_iter()
            .filter_map(|sp| {
                if !policy.is_read_only()
                    && crate::document::range_touches_reveal(&sp.range, reveal)
                {
                    return None;
                }
                // Single-line inline math uses Rune's native `El::inline_image`
                // (preserving the span's bytes 1:1 in the leaf text); only rare
                // multi-line inline math still omits its bytes via `InlineBox`.
                if !document.text().slice(sp.range.clone()).contains('\n') {
                    return None;
                }
                let body_src = document.text().slice(sp.body).to_string();
                state
                    .math_inline_ready(&body_src, sp.display, math_size, math_color, scale)
                    .then_some(sp.range)
            })
            .collect()
    } else {
        Vec::new()
    };
    // Footnote references (`[^id]`) are also replaced inline by superscript pills in
    // unrevealed rendered spans; skip those exact buffer spans so pointer and visual
    // motion offsets match.
    if leaf
        .runs
        .iter()
        .any(|r| r.style.contains(pica_editor::RunStyle::FOOTNOTE_REF))
    {
        let cst_fn_ranges = crate::view::footnote_ref_node_ranges(
            document.syntax(),
            document.text(),
            block_index,
            &leaf.range,
        );
        for (fn_range, _) in crate::view::group_footnote_ref_runs(&leaf.runs, &cst_fn_ranges) {
            if policy.is_read_only() || !crate::document::range_touches_reveal(&fn_range, reveal) {
                replaced.push(fn_range);
            }
        }
    }
    replaced.sort_by_key(|r| r.start.get());
    replaced
}

fn find_matching_leaf<'a>(
    block: &'a crate::document::BlockSnapshot,
    leaf_hit: &LeafHit,
) -> Option<&'a crate::document::LeafSnapshot> {
    match leaf_hit {
        LeafHit::Stable { leaf, .. } | LeafHit::Indexed { leaf, .. } => block
            .leaves
            .iter()
            .find(|l| l.index == *leaf)
            .or_else(|| block.leaves.get(*leaf)),
        LeafHit::Range { range, index } => block
            .leaves
            .iter()
            .find(|l| l.index == *index && l.range == *range)
            .or_else(|| {
                block.leaves.iter().find(|l| {
                    l.index == *index && range.start >= l.range.start && range.end <= l.range.end
                })
            })
            .or_else(|| block.leaves.iter().find(|l| l.range == *range))
            .or_else(|| {
                block
                    .leaves
                    .iter()
                    .find(|l| range.start < l.range.end && range.end > l.range.start)
            }),
        LeafHit::Trailing => None,
    }
}

/// Returns the exact [`crate::document::BlockSnapshot`] that was rendered on
/// the current frame for `block_idx`, preferring cached rendered snapshots
/// (including `rendered_oversized` and non-virtualized `snapshot.blocks`) and
/// falling back to caret-aware projection when the cache misses.
pub(super) fn resolve_rendered_block(
    window_state: &crate::state::WindowState,
    id: pica_workspace::DocumentId,
    document: &pica_editor::DocumentSession,
    pane: &pica_editor::PaneState,
    policy: ProjectionPolicy,
    block_idx: usize,
    reveal: &[Range<BufferOffset>],
) -> Option<Arc<crate::document::BlockSnapshot>> {
    let caret_buffer = pane
        .marked_range()
        .as_ref()
        .map_or(pane.selections().primary().head, |range| range.start);
    let pane_id = window_state.active_pane_id(id);
    let cached_block = {
        let cache = window_state.snapshot_cache.borrow();
        pane_id
            .and_then(|pid| cache.get(&(id, pid)))
            .filter(|c| c.id == id && c.revision == document.revision().get() && c.policy == policy)
            .and_then(|c| {
                c.rendered_oversized
                    .borrow()
                    .get(&block_idx)
                    .cloned()
                    .or_else(|| {
                        c.snapshot
                            .as_ref()
                            .and_then(|s| s.blocks.get(block_idx))
                            .map(|b| Arc::new(b.clone()))
                    })
                    .or_else(|| c.block_cache.borrow().get(&block_idx).cloned())
                    .or_else(|| {
                        crate::document::block_snapshot_projected_for_caret(
                            document,
                            &c.viewport,
                            block_idx,
                            Some(caret_buffer),
                        )
                        .map(Arc::new)
                    })
            })
    };
    if let Some(hit) = cached_block {
        return Some(hit);
    }
    let vp = ViewportProjection::new(document.text(), document.syntax(), policy, reveal, None);
    crate::document::block_snapshot_projected_for_caret(
        document,
        &vp,
        block_idx,
        Some(caret_buffer),
    )
    .map(Arc::new)
}

type CustomInlineContext = (
    Rc<pica_markdown::CompiledSyntaxRules>,
    Rc<Vec<Range<usize>>>,
);

/// Resolves the active compiled custom inline syntax rules and protected ranges
/// for `document`, reusing [`crate::state::CachedDocMetadata`] when warm.
fn resolve_custom_inline_context(
    window_state: &crate::state::WindowState,
    id: pica_workspace::DocumentId,
    document: &pica_editor::DocumentSession,
    policy: ProjectionPolicy,
) -> Option<CustomInlineContext> {
    if !policy.is_rendered() {
        return None;
    }
    let applied = window_state.settings_panel.applied_settings();
    let effective = crate::custom_syntax::effective_custom_syntax(
        &applied.custom_syntax,
        &window_state.sub.workspace_custom_syntax,
    );
    if effective.inline.is_empty() {
        return None;
    }
    let sig = effective.signature();
    let rev = document.revision().get();
    if let Some(pane_id) = window_state.active_pane_id(id) {
        let cache = window_state.snapshot_cache.borrow();
        if let Some(entry) = cache
            .get(&(id, pane_id))
            .filter(|c| c.id == id && c.revision == rev)
            && let Some(meta) = entry
                .doc_meta
                .borrow()
                .as_ref()
                .filter(|m| m.custom_syntax_sig == sig)
        {
            if meta.compiled_custom_syntax.inline_rules().is_empty() {
                return None;
            }
            return Some((
                Rc::clone(&meta.compiled_custom_syntax),
                Rc::clone(&meta.protected_ranges),
            ));
        }
    }
    let compiled = pica_markdown::CompiledSyntaxRules::compile(&effective);
    if compiled.inline_rules().is_empty() {
        return None;
    }
    let protected = pica_markdown::collect_protected_ranges(document.syntax(), document.text());
    Some((Rc::new(compiled), Rc::new(protected)))
}

/// Maps a leaf hit to an exact [`BufferOffset`] directly through the single
/// block's projected runs (O(1) — never rebuilds a full-document `DisplayMap`),
/// mirroring `leaf_display`'s inline math, footnote, and custom inline syntax
/// projection and snapping to legal document grapheme cluster boundaries.
pub(super) fn resolve(
    window: &WindowViewMut<'_>,
    leaf_hit: &LeafHit,
    local: usize,
    ready_inline_math: &[Range<BufferOffset>],
) -> Option<BufferOffset> {
    let id = window.active_document()?;
    let (document, pane) = window.document_and_pane(id)?;
    if pane.marked_range().is_some() {
        return None;
    }
    if matches!(leaf_hit, LeafHit::Trailing) {
        return Some(document.text().end());
    }
    let policy = window.projection().unwrap_or(ProjectionPolicy::RawSource);
    let block_idx = match leaf_hit {
        LeafHit::Stable { stable_id, .. } => window
            .window
            .virtual_height_table
            .borrow()
            .block_index_of(id, *stable_id)?,
        LeafHit::Indexed { block, .. } => *block,
        LeafHit::Range { range, .. } => document.syntax().top_level_index_at(range.start)?,
        LeafHit::Trailing => unreachable!("handled above"),
    };
    let reveal = {
        let pane_id = window.window.active_pane_id(id);
        let cache = window.window.snapshot_cache.borrow();
        pane_id
            .and_then(|pid| cache.get(&(id, pid)))
            .filter(|c| c.id == id && c.revision == document.revision().get() && c.policy == policy)
            .map(|c| c.reveal.clone())
    }
    .unwrap_or_else(|| {
        crate::document::effective_reveal_ranges(
            pane,
            policy,
            window.window.pointer_reveal_frozen.as_deref(),
        )
    });
    let block = resolve_rendered_block(
        window.window,
        id,
        document,
        pane,
        policy,
        block_idx,
        &reveal,
    )?;
    let leaf = find_matching_leaf(&block, leaf_hit)?;
    let clip = match leaf_hit {
        LeafHit::Stable { .. } | LeafHit::Indexed { .. } => &leaf.range,
        LeafHit::Range { range, .. } => range,
        LeafHit::Trailing => unreachable!("handled above"),
    };
    let leaf_revealed = !policy.is_read_only()
        && crate::document::leaf_touches_reveal(&leaf.range, document.text(), &reveal);
    let custom_inline_ctx = if matches!(leaf_hit, LeafHit::Stable { .. } | LeafHit::Indexed { .. })
        && policy.is_rendered()
        && !leaf_revealed
        && crate::custom_syntax::leaf_supports_custom_inline(&leaf.kind)
    {
        resolve_custom_inline_context(window.window, id, document, policy)
    } else {
        None
    };

    let inline_annotations = if policy.is_rendered()
        && !matches!(
            leaf.kind,
            pica_editor::LeafKind::CodeBlock { .. }
                | pica_editor::LeafKind::MathBlock
                | pica_editor::LeafKind::Frontmatter
                | pica_editor::LeafKind::HtmlBlock
                | pica_editor::LeafKind::Table
                | pica_editor::LeafKind::Blank
        ) {
        let ann = crate::view::collect_inline_rich_annotations(
            document.syntax(),
            document.text(),
            block_idx,
            &leaf.range,
            &reveal,
            policy.is_read_only(),
        );
        (!ann.replacements.is_empty()).then_some(ann)
    } else {
        None
    };

    let mut emitted = 0usize;
    let mut last_end: Option<BufferOffset> = None;
    for run in &leaf.runs {
        if ready_inline_math
            .iter()
            .any(|m| m.start <= run.range.start && run.range.end <= m.end)
        {
            continue;
        }
        let ov_start = run.range.start.max(clip.start);
        let ov_end = run.range.end.min(clip.end);
        if ov_start >= ov_end {
            continue;
        }
        if ov_start == run.range.start
            && ov_end == run.range.end
            && let Some(ann) = inline_annotations.as_ref()
            && let Some(proj) =
                crate::view::RunProjection::build(&run.range, &run.text, emitted, &ann.replacements)
        {
            if local <= proj.rendered_range.end
                && let Some(raw_buf) = proj.map_rendered_offset(local)
            {
                return Some(crate::editor_motion::snap_to_nearest_grapheme(
                    document.text(),
                    raw_buf,
                ));
            }
            emitted = proj.rendered_range.end;
            last_end = Some(ov_end);
            continue;
        }
        if ov_start == run.range.start
            && ov_end == run.range.end
            && crate::custom_syntax::run_supports_custom_inline(run.style)
            && let Some((compiled, protected)) = custom_inline_ctx.as_ref()
        {
            let hits = compiled.scan_inline(&run.text, run.range.start.get(), protected);
            if !hits.is_empty() {
                let map = crate::custom_syntax::build_custom_inline_run_map(
                    run.range.start,
                    &run.text,
                    emitted,
                    compiled,
                    &hits,
                );
                if let Some(raw_buf) = map.map_rendered_offset(local) {
                    return Some(crate::editor_motion::snap_to_nearest_grapheme(
                        document.text(),
                        raw_buf,
                    ));
                }
                emitted = map.rendered_range.end;
                last_end = Some(ov_end);
                continue;
            }
        }
        let len = ov_end.get() - ov_start.get();
        let next = emitted + len;
        if local <= next {
            let delta = (local - emitted).min(len);
            let buf = (ov_start.get() + delta).min(document.text().end().get());
            return Some(crate::editor_motion::snap_to_nearest_grapheme(
                document.text(),
                BufferOffset::new(buf),
            ));
        }
        emitted = next;
        last_end = Some(ov_end);
    }
    let fallback = last_end.unwrap_or_else(|| leaf.content_range.start.max(clip.start));
    Some(crate::editor_motion::snap_to_nearest_grapheme(
        document.text(),
        fallback,
    ))
}

/// Finds the link destination covering `hit` in the active document, if any
/// (projects only the single block containing `hit` using the exact rendered
/// window identity).
pub(super) fn link_target_at(window: &WindowViewMut<'_>, hit: BufferOffset) -> Option<String> {
    let id = window.active_document()?;
    let (document, pane) = window.document_and_pane(id)?;
    let policy = window.projection().unwrap_or(ProjectionPolicy::RawSource);
    let block_idx = document.syntax().top_level_index_at(hit)?;
    let reveal = crate::document::effective_reveal_ranges(
        pane,
        policy,
        window.window.pointer_reveal_frozen.as_deref(),
    );
    let block = resolve_rendered_block(
        window.window,
        id,
        document,
        pane,
        policy,
        block_idx,
        &reveal,
    )?;
    for leaf in &block.leaves {
        for run in &leaf.runs {
            if hit >= run.range.start
                && hit <= run.range.end
                && let Some(link) = &run.link
            {
                return Some(link.destination.clone());
            }
        }
    }
    None
}

/// Parses a leaf element key back into a [`LeafHit`], supporting both
/// offset-invariant indexed keys (`[pane-N-]leaf-b{block}-{leaf}`) and
/// range-clipped keys (`[pane-N-]leaf-{start}-{end}-{index}`).
pub(super) fn parse_leaf_key(key: &str) -> Option<LeafHit> {
    let (_, base) = split_pane_prefix(key);
    if base == crate::view::TRAILING_CARET_KEY {
        return Some(LeafHit::Trailing);
    }
    let rest = key
        .strip_prefix("leaf-")
        .or_else(|| key.rsplit_once("-leaf-").map(|(_, tail)| tail))?;
    if let Some(stable) = rest.strip_prefix('s') {
        let (sid_s, leaf_s) = stable.split_once('-')?;
        let stable_id: u64 = sid_s.parse().ok()?;
        let leaf: usize = leaf_s.parse().ok()?;
        return Some(LeafHit::Stable { stable_id, leaf });
    }
    if let Some(indexed) = rest.strip_prefix('b') {
        let (block_s, leaf_s) = indexed.split_once('-')?;
        let block: usize = block_s.parse().ok()?;
        let leaf: usize = leaf_s.parse().ok()?;
        return Some(LeafHit::Indexed { block, leaf });
    }
    let mut parts = rest.split('-');
    let start: usize = parts.next()?.parse().ok()?;
    let end: usize = parts.next()?.parse().ok()?;
    let index: usize = parts.next()?.parse().ok()?;
    if parts.next().is_some() || start > end {
        return None;
    }
    Some(LeafHit::Range {
        range: BufferOffset::new(start)..BufferOffset::new(end),
        index,
    })
}
