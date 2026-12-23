//! Desktop UI CLI commands (`ui_open`, `ui_focus`, `ui_save`, `ui_close_tab`,
//! `ui_projection`, `ui_reload_settings`, `ui_audit`, `ui_changes_*`).

use std::path::Path;

use pica_editor::ProjectionPolicy;
use pica_settings::{McpWriteMode, Settings};
use pica_workspace::DocumentId;
use rune::Tx;

use super::inline_review::{
    inline_review_discard_cow_branches, inline_review_keep_all, inline_review_keep_file,
    inline_review_keep_hunks, inline_review_merge_cow_branches, inline_review_resolve_conflict,
    inline_review_revert_all, inline_review_revert_file, inline_review_revert_hunks,
};
use super::{
    CliResult, active_doc_projection, active_surface_slug, cli_err, opt_bool, opt_str,
    projection_slug, resolve_open_doc, theme_slug,
};
use crate::state::WorkbenchState;
use crate::workbench_host::{close_document_cleanly, open_recent_path, open_workspace_path};

pub(super) fn cli_ui_open(
    state: &mut WorkbenchState,
    window_key: &str,
    workspace_hint: Option<&Path>,
    args: &serde_json::Value,
    tx: &mut Tx,
) -> CliResult {
    let raw_path = opt_str(args, "path").ok_or_else(|| {
        cli_err(
            "invalid_argument",
            "ui_open requires a string `path` argument",
        )
    })?;
    let focus = args
        .get("focus")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    let bg = opt_bool(args, "bg");
    let anchor = opt_str(args, "anchor")
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let path = Path::new(raw_path);
    if path.is_absolute() {
        open_recent_path(state, window_key, path, tx);
    } else if state.has_workspace {
        open_workspace_path(state, window_key, raw_path, false, tx)
            .map_err(|err| cli_err("open_failed", err.to_string()))?;
    } else if let Some(hint) = workspace_hint {
        open_recent_path(state, window_key, &hint.join(path), tx);
    } else {
        return Err(cli_err(
            "no_workspace",
            "relative path requires an open workspace or --workspace",
        ));
    }
    if !bg {
        state.ensure_primary_window_shown(tx, focus);
    }
    let anchor_resolved = anchor.and_then(|raw_anchor| {
        resolve_and_highlight_open_anchor(state, window_key, raw_anchor, tx)
    });
    if let Some(toast_msg) = opt_str(args, "toast").filter(|s| !s.trim().is_empty()) {
        state.toast_success(window_key, toast_msg.trim().to_owned(), tx);
    }
    let active_doc = state
        .active_doc_id(window_key)
        .and_then(|id| state.workspace.document_path(id))
        .map(|p| p.as_str().to_owned());
    Ok(serde_json::json!({
        "opened": raw_path,
        "workspace": state.has_workspace.then(|| state.workspace.root().display().to_string()),
        "active_document": active_doc,
        "focus": focus && !bg,
        "bg": bg,
        "anchor": anchor,
        "anchor_resolved": anchor_resolved,
    }))
}

fn resolve_and_highlight_open_anchor(
    state: &mut WorkbenchState,
    window_key: &str,
    raw_anchor: &str,
    tx: &mut Tx,
) -> Option<serde_json::Value> {
    use crate::state::WindowHost as _;
    use pica_buffer::BufferOffset;
    use pica_markdown::{BlockIndex, BlockRef, BlockRefResolution};

    let doc_id = state.active_doc_id(window_key)?;
    let (kind, range) = {
        let doc = state.workspace.document(doc_id)?;
        let clean = raw_anchor.trim().trim_start_matches('#');
        if clean.contains('~') {
            let formatted = format!("#{clean}");
            let parsed = BlockRef::parse(&formatted).ok()?;
            let index = BlockIndex::build(doc.syntax(), doc.text());
            match index.resolve(&parsed) {
                BlockRefResolution::Exact(b) => ("block_ref", b.range.clone()),
                BlockRefResolution::Moved { block, .. } => ("block_ref_moved", block.range.clone()),
                BlockRefResolution::Stale(_) => return None,
            }
        } else if let Some(digits) = clean
            .strip_prefix('L')
            .or_else(|| clean.strip_prefix('l'))
            .filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
        {
            let line_1based = digits.parse::<usize>().ok()?.max(1);
            let target_row = line_1based - 1;
            let text_str = doc.text().to_string();
            let mut cur_start = 0usize;
            let mut found = None;
            for (idx, line) in text_str.split_inclusive('\n').enumerate() {
                let line_end = cur_start + line.trim_end_matches(['\r', '\n']).len();
                if idx == target_row {
                    found = Some(
                        BufferOffset::new(cur_start)..BufferOffset::new(line_end.max(cur_start)),
                    );
                    break;
                }
                cur_start += line.len();
            }
            let r = found.unwrap_or_else(|| doc.text().end()..doc.text().end());
            ("line", r)
        } else {
            let outline = pica_markdown::outline(doc.syntax(), doc.text());
            let target_slug = clean.to_ascii_lowercase();
            let entry = outline.iter().find(|h| {
                h.slug.eq_ignore_ascii_case(&target_slug)
                    || h.title.trim().eq_ignore_ascii_case(clean)
            })?;
            ("heading", entry.range.clone())
        }
    };

    let scroll_off = range.start;
    crate::workbench_host::unfold_enclosing_at_offset(state, window_key, doc_id, scroll_off);
    state.route(window_key, |w| {
        w.select_buffer_range(scroll_off..scroll_off, false);
    });
    if let Some(doc) = state.workspace.document_mut(doc_id)
        && let Some(window) = state.windows.get_mut(window_key)
    {
        window.sub.agent_decorations.add_ranges_for_doc(
            Some(doc_id),
            doc,
            "pica-open",
            [range.clone()],
        );
    }
    tx.wake_at(tx.clock() + 5.05);
    crate::view::scroll_to_caret_center_always(state, window_key, tx);
    Some(serde_json::json!({
        "kind": kind,
        "start": range.start.get(),
        "end": range.end.get(),
    }))
}

pub(super) fn cli_ui_focus(
    state: &mut WorkbenchState,
    window_key: &str,
    args: &serde_json::Value,
    tx: &mut Tx,
) -> CliResult {
    if let Some(rel) = opt_str(args, "path")
        && state.has_workspace
    {
        open_workspace_path(state, window_key, rel, false, tx)
            .map_err(|err| cli_err("open_failed", err.to_string()))?;
    }
    state.ensure_primary_window_visible(tx);
    tx.focus_window(window_key);
    Ok(serde_json::json!({ "focused": true }))
}

pub(super) fn cli_ui_save(
    state: &mut WorkbenchState,
    window_key: &str,
    args: &serde_json::Value,
) -> CliResult {
    let doc_ids: Vec<DocumentId> = if opt_bool(args, "all") {
        state
            .workspace
            .open_documents()
            .filter_map(|(id, _)| {
                state
                    .workspace
                    .document(id)
                    .is_some_and(pica_editor::DocumentSession::is_dirty)
                    .then_some(id)
            })
            .collect()
    } else if let Some(rel) = opt_str(args, "path") {
        vec![resolve_open_doc(state, rel)?]
    } else {
        vec![
            state
                .active_doc_id(window_key)
                .ok_or_else(|| cli_err("no_document", "no active document to save"))?,
        ]
    };
    let mut saved_paths = Vec::new();
    for id in doc_ids {
        state
            .workspace
            .save_document(id)
            .map_err(|err| cli_err("save_failed", err.to_string()))?;
        if let Some(path) = state.workspace.document_path(id) {
            saved_paths.push(path.as_str().to_owned());
        }
    }
    for window in state.windows.values_mut() {
        window.sub.files_panel.sync_open_documents(&state.workspace);
    }
    if !saved_paths.is_empty() {
        state.publish_host_event(
            "document_saved",
            serde_json::json!({ "paths": saved_paths }),
        );
    }
    Ok(serde_json::json!({ "saved": saved_paths }))
}

pub(super) fn cli_ui_close_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    args: &serde_json::Value,
) -> CliResult {
    let force = opt_bool(args, "force");
    let target_id = if let Some(rel) = opt_str(args, "path") {
        resolve_open_doc(state, rel)?
    } else {
        state
            .active_doc_id(window_key)
            .ok_or_else(|| cli_err("no_document", "no active document tab to close"))?
    };
    let dirty = state
        .workspace
        .document(target_id)
        .is_some_and(pica_editor::DocumentSession::is_dirty);
    if dirty && !force {
        return Err(cli_err(
            "unsaved_changes",
            "document has unsaved changes; pass force=true or save first",
        ));
    }
    close_document_cleanly(state, window_key, target_id, force);
    for window in state.windows.values_mut() {
        window.sub.files_panel.sync_open_documents(&state.workspace);
    }
    Ok(serde_json::json!({ "closed": true }))
}

pub(super) fn cli_ui_projection(
    state: &mut WorkbenchState,
    window_key: &str,
    args: &serde_json::Value,
) -> CliResult {
    let requested = opt_str(args, "mode").unwrap_or("toggle");
    let doc_id = state
        .active_doc_id(window_key)
        .ok_or_else(|| cli_err("no_document", "no active document"))?;
    let pane_id = state
        .with_window(window_key, |w| w.active_pane_id(doc_id))
        .flatten()
        .ok_or_else(|| cli_err("no_pane", "active document has no pane"))?;
    let next_policy = {
        let doc = state
            .workspace
            .document_mut(doc_id)
            .ok_or_else(|| cli_err("no_document", "active document missing"))?;
        let pane = doc
            .pane_mut(pane_id)
            .ok_or_else(|| cli_err("no_pane", "active document has no pane"))?;
        let target = match requested {
            "live" => ProjectionPolicy::LiveWysiwyg,
            "raw" | "source" => ProjectionPolicy::RawSource,
            "reading" | "readonly" | "read_only" | "lock" => ProjectionPolicy::Reading,
            "toggle" => match pane.projection() {
                ProjectionPolicy::LiveWysiwyg => ProjectionPolicy::RawSource,
                ProjectionPolicy::RawSource => ProjectionPolicy::Reading,
                ProjectionPolicy::Reading => ProjectionPolicy::LiveWysiwyg,
            },
            other => {
                return Err(cli_err(
                    "invalid_argument",
                    format!(
                        "unknown projection mode `{other}` (expected live, raw, reading, or toggle)"
                    ),
                ));
            }
        };
        pane.set_projection(target);
        target
    };
    state.with_window_mut(window_key, |w| w.snapshot_cache.borrow_mut().clear());
    Ok(serde_json::json!({ "projection": projection_slug(next_policy) }))
}

pub(super) fn cli_ui_reload_settings(
    state: &mut WorkbenchState,
    args: &serde_json::Value,
    tx: &mut Tx,
) -> CliResult {
    {
        let mut session = state.settings_session().borrow_mut();
        if session.has_disk_path() {
            session
                .reload_from_disk()
                .map_err(|err| cli_err("settings_reload_failed", err.to_string()))?;
        } else if let Some(raw_toml) = opt_str(args, "settings_toml") {
            let parsed = Settings::from_toml(raw_toml)
                .map_err(|err| cli_err("invalid_settings", err.to_string()))?;
            session
                .apply_external_settings(parsed)
                .map_err(|err| cli_err("settings_reload_failed", err.to_string()))?;
        }
    }
    let applied = state.settings_session().borrow().applied_snapshot();
    let sans = applied.typography.font_family.as_deref().unwrap_or("Inter");
    let mono = applied
        .typography
        .mono_font_family
        .as_deref()
        .unwrap_or("ui-monospace");
    let desired_fonts = (sans.to_owned(), mono.to_owned());
    if (state.app.last_font_families.is_some() || sans != "Inter" || mono != "ui-monospace")
        && state.app.last_font_families.as_ref() != Some(&desired_fonts)
    {
        tx.set_font_families(sans, mono);
        state.app.last_font_families = Some(desired_fonts);
    }
    for window in state.windows.values_mut() {
        window.settings_panel.sync_from_session();
        if !window.syntax_studio.is_dirty() {
            let ws_rules = window.sub.workspace_custom_syntax.clone();
            window.syntax_studio.sync_baselines(&applied, &ws_rules);
        }
        window.snapshot_cache.borrow_mut().clear();
        window.sub.last_theme_key = None;
        window.sub.theme_epoch = window.sub.theme_epoch.saturating_add(1);
        state.app.islands.sync_theme_epoch(window.sub.theme_epoch);
    }
    Ok(serde_json::json!({
        "reloaded": true,
        "theme": theme_slug(applied.appearance.theme),
        "accent": applied.appearance.accent.slug(),
        "font_size": applied.typography.font_size,
        "line_height": applied.typography.line_height,
        "font_family": applied.typography.font_family,
        "mono_font_family": applied.typography.mono_font_family,
        "styles_customized": !applied.styles.is_empty(),
    }))
}

pub(super) fn cli_ui_audit(state: &WorkbenchState, window_key: &str) -> CliResult {
    let applied = state.settings_session().borrow().applied_snapshot();
    let window = state.windows.get(window_key);
    let sys_dark = window.is_some_and(|w| w.last_system_dark.get());
    let dark = crate::settings::resolved_dark(applied.appearance.theme, sys_dark);
    let theme = crate::settings_host::theme_for_settings(&applied, sys_dark);
    let sheet = crate::layout_engine::DocumentStyleSheet::resolve(
        theme,
        &applied.typography,
        &applied.styles,
    );
    let mut violations = Vec::new();
    for (name, block) in [
        ("paragraph", sheet.paragraph),
        ("h1", sheet.h1),
        ("h2", sheet.h2),
        ("h3", sheet.h3),
        ("h4", sheet.h4),
        ("quote", sheet.quote),
        ("code_block", sheet.code_block),
        ("table", sheet.table),
        ("math_block", sheet.math_block),
    ] {
        if !block.font.size.is_finite() || block.font.size <= 0.0 {
            violations.push(format!(
                "{name}: non-positive font size {}",
                block.font.size
            ));
        }
        if !block.font.line_px().is_finite() || block.font.line_px() < block.font.size + 2.0 {
            violations.push(format!(
                "{name}: line_px {} too tight for font size {}",
                block.font.line_px(),
                block.font.size
            ));
        }
        if block.margin_top < 0.0
            || block.margin_bottom < 0.0
            || block.padding_x < 0.0
            || block.padding_y < 0.0
            || block.border_left < 0.0
            || block.border_bottom < 0.0
            || block.radius < 0.0
        {
            violations.push(format!("{name}: negative box geometry metric"));
        }
    }
    if sheet.h1.font.size < sheet.h2.font.size
        || sheet.h2.font.size < sheet.h3.font.size
        || sheet.h3.font.size < sheet.h4.font.size
    {
        violations.push(format!(
            "heading hierarchy non-monotonic: h1={} h2={} h3={} h4={}",
            sheet.h1.font.size, sheet.h2.font.size, sheet.h3.font.size, sheet.h4.font.size
        ));
    }
    let body_lh = sheet.paragraph.font.line_px();
    for (name, inline) in [
        ("strong", sheet.strong),
        ("emphasis", sheet.emphasis),
        ("inline_code", sheet.inline_code),
        ("link", sheet.link),
        ("strikethrough", sheet.strikethrough),
    ] {
        if !inline.font_scale.is_finite() || inline.font_scale <= 0.0 {
            violations.push(format!("{name}: invalid font_scale {}", inline.font_scale));
        }
        let r = inline.safe_radius(body_lh);
        if !r.is_finite() || r < 0.0 || r > body_lh * 0.45 + 0.01 {
            violations.push(format!("{name}: unsafe inline radius {r}"));
        }
    }

    let mut active_surface = "document".to_owned();
    let mut active_doc_path = None;
    let mut projection = None;
    let (mut doc_blocks, mut doc_bytes, mut doc_dirty) = (0_usize, 0_usize, false);
    let (mut open_tabs, mut pane_slots, mut theme_epoch, mut problems_count) =
        (0_usize, 0_usize, 0_u64, 0_usize);
    let (mut viewport_width, mut viewport_height, mut sidebar_width, mut sidebar_collapsed) =
        (0.0_f32, 0.0_f32, 0.0_f32, false);
    if let Some(w) = window {
        active_surface = active_surface_slug(&w.sub.active_surface);
        open_tabs = w.pane.tabs().tabs().len();
        pane_slots = w.sub.dock.pane_count();
        viewport_width = w.sub.viewport_width;
        viewport_height = w.editor_scroll_rect.map_or(0.0, |r| r[3]);
        sidebar_width = w.sub.sidebar_width;
        sidebar_collapsed = w.sub.sidebar_collapsed;
        theme_epoch = w.sub.theme_epoch;
        problems_count = w.sub.problems.counts().total;
        if let Some(doc_id) = w.pane.tabs().active() {
            active_doc_path = state
                .workspace
                .document_path(doc_id)
                .map(|p| p.as_str().to_owned());
            if let Some(doc) = state.workspace.document(doc_id) {
                doc_blocks = doc.syntax().top_level_count();
                doc_bytes = doc.text().len();
                doc_dirty = doc.is_dirty();
                projection = active_doc_projection(state, w, doc_id);
            }
        }
    }
    Ok(serde_json::json!({
        "live": true,
        "has_workspace": state.has_workspace,
        "workspace": state.has_workspace.then(|| state.workspace.root().display().to_string()),
        "active_surface": active_surface,
        "active_document": active_doc_path,
        "projection": projection,
        "viewport": {
            "width": viewport_width,
            "height": viewport_height,
            "sidebar_width": sidebar_width,
            "sidebar_collapsed": sidebar_collapsed,
        },
        "appearance": {
            "theme": theme_slug(applied.appearance.theme),
            "dark": dark,
            "accent": applied.appearance.accent.slug(),
        },
        "typography": {
            "font_size": applied.typography.font_size,
            "line_height": applied.typography.line_height,
            "paragraph_spacing": applied.typography.paragraph_spacing,
            "leaf_spacing": applied.typography.leaf_spacing,
            "letter_spacing": applied.typography.letter_spacing,
            "page_margin": applied.typography.page_margin,
            "max_line_width": applied.typography.max_line_width,
            "font_family": applied.typography.font_family,
            "mono_font_family": applied.typography.mono_font_family,
        },
        "stylesheet": {
            "body_size": sheet.paragraph.font.size,
            "body_line_px": sheet.paragraph.font.line_px(),
            "h1_size": sheet.h1.font.size,
            "h1_line_px": sheet.h1.font.line_px(),
            "h2_size": sheet.h2.font.size,
            "h2_line_px": sheet.h2.font.line_px(),
            "h3_size": sheet.h3.font.size,
            "h3_line_px": sheet.h3.font.line_px(),
            "styles_customized": !applied.styles.is_empty(),
            "invariants_ok": violations.is_empty(),
            "invariant_violations": violations,
        },
        "document": {
            "blocks": doc_blocks,
            "bytes": doc_bytes,
            "dirty": doc_dirty,
            "open_tabs": open_tabs,
            "pane_slots": pane_slots,
        },
        "islands": {
            "math_epoch": state.app.islands.math.ready_epoch(),
            "highlight_epoch": state.app.islands.highlight.ready_epoch(),
            "theme_epoch": theme_epoch,
            "problems_count": problems_count,
            "inline_changes": state.app.inline_review.total_count(),
            "pending_proposals": state.workspace.mcp().proposals().count(),
            "agent_read_only": applied.mcp.write_mode == McpWriteMode::ReadOnly,
        },
    }))
}

pub(super) fn cli_ui_changes_list(state: &WorkbenchState, window_key: &str) -> CliResult {
    let active_doc = state.active_doc_id(window_key);
    let summary = state
        .app
        .inline_review
        .summary(&state.workspace, active_doc);
    let hunks: Vec<_> = state
        .app
        .inline_review
        .all_snapshots(&state.workspace)
        .into_iter()
        .map(|h| {
            serde_json::json!({
                "id": h.id,
                "path": h.path.as_str(),
                "client": h.client,
                "start": h.range.start.get(),
                "end": h.range.end.get(),
                "before": h.before_text,
                "after": h.after_text,
                "unsaved_in_memory": h.unsaved_in_memory,
            })
        })
        .collect();
    let files: Vec<_> = summary
        .files
        .iter()
        .map(|(_, path, count)| serde_json::json!({ "path": path.as_str(), "count": count }))
        .collect();
    let conflicts: Vec<_> = state
        .app
        .inline_review
        .all_conflict_snapshots(&state.workspace)
        .into_iter()
        .map(|c| {
            serde_json::json!({
                "id": c.id,
                "path": c.path.as_str(),
                "start": c.range.start.get(),
                "end": c.range.end.get(),
                "ours": c.ours_text,
                "variants": c.variants.iter().map(|v| serde_json::json!({
                    "branch_id": v.branch_id,
                    "client": v.client,
                    "text": v.text,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let cow_branches = state.workspace.mcp().cow_summaries();
    Ok(serde_json::json!({
        "total_hunks": summary.total_hunks,
        "total_conflicts": summary.total_conflicts,
        "cow_branch_count": cow_branches.len(),
        "total_files": summary.total_files,
        "clients": summary.clients,
        "files": files,
        "hunks": hunks,
        "conflicts": conflicts,
        "cow_branches": cow_branches,
    }))
}

pub(super) fn cli_ui_conflict_resolve(
    state: &mut WorkbenchState,
    args: &serde_json::Value,
) -> CliResult {
    let id = args
        .get("id")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| {
            cli_err(
                "invalid_argument",
                "ui_conflict_resolve requires integer `id`",
            )
        })?;
    let choice = match opt_str(args, "choice").unwrap_or("keep_ours") {
        "keep_ours" | "ours" => pica_mcp::MergeChoice::KeepOurs,
        "keep_both" | "both" => pica_mcp::MergeChoice::KeepBoth,
        "take_variant" | "variant" => {
            let branch_id = args
                .get("branch_id")
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| {
                    cli_err(
                        "invalid_argument",
                        "take_variant requires integer `branch_id`",
                    )
                })?;
            pica_mcp::MergeChoice::TakeVariant { branch_id }
        }
        other => {
            return Err(cli_err(
                "invalid_argument",
                format!("unknown conflict choice `{other}`"),
            ));
        }
    };
    let resolved = inline_review_resolve_conflict(state, id, choice)
        .map_err(|err| cli_err("conflict_resolve_failed", err))?;
    Ok(serde_json::json!({
        "resolved": resolved,
        "remaining_conflicts": state.app.inline_review.total_conflicts(),
    }))
}

pub(super) fn cli_ui_cow_merge(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) -> CliResult {
    let report = inline_review_merge_cow_branches(state, window_key, tx)
        .map_err(|err| cli_err("cow_merge_failed", err))?;
    Ok(serde_json::json!({
        "merged": true,
        "report": report,
        "inline_hunks": state.app.inline_review.total_count(),
        "inline_conflicts": state.app.inline_review.total_conflicts(),
    }))
}

pub(super) fn cli_ui_cow_discard(state: &mut WorkbenchState) -> CliResult {
    let discarded = inline_review_discard_cow_branches(state);
    Ok(serde_json::json!({
        "discarded": discarded,
        "remaining_branches": state.workspace.mcp().cow_branch_count(),
    }))
}

pub(super) fn cli_ui_changes_apply(
    state: &mut WorkbenchState,
    args: &serde_json::Value,
    keep: bool,
) -> CliResult {
    let count = if let Some(id) = args.get("id").and_then(serde_json::Value::as_u64) {
        if keep {
            usize::from(inline_review_keep_hunks(state, &[id]) > 0)
        } else {
            inline_review_revert_hunks(state, &[id]).map_err(|err| cli_err("revert_failed", err))?
        }
    } else if let Some(rel) = opt_str(args, "path") {
        let doc_id = resolve_open_doc(state, rel)?;
        if keep {
            inline_review_keep_file(state, doc_id)
        } else {
            inline_review_revert_file(state, doc_id).map_err(|err| cli_err("revert_failed", err))?
        }
    } else if keep {
        inline_review_keep_all(state)
    } else {
        inline_review_revert_all(state).map_err(|err| cli_err("revert_failed", err))?
    };
    let field = if keep { "kept" } else { "reverted" };
    if count > 0 {
        state.publish_host_event(
            "review_updated",
            serde_json::json!({
                "action": field,
                "count": count,
                "remaining": state.app.inline_review.total_count(),
            }),
        );
    }
    Ok(serde_json::json!({
        field: count,
        "remaining": state.app.inline_review.total_count(),
    }))
}
