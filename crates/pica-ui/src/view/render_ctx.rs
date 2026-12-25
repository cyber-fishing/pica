//! Per-frame document rendering context (`SharedDocMeta` + `BlockRenderCtx`)
//! shared between `semantic_document` and `virtualized_document`.

use std::ops::Range;
use std::rc::Rc;

use pica_buffer::BufferOffset;
use pica_editor::{FindHighlights, ProjectionPolicy};
use pica_workbench::plugins::ids as plugin_ids;
use pica_workspace::DocumentId;

use crate::layout_engine::{DocumentStyleSheet, ResolvedPageRail};
use crate::rich_islands::frontmatter::FrontmatterCard;
use crate::section_fold::{ActiveSectionFolds, scan_heading_sections};
use crate::state::{WinKey, WindowView, WorkbenchRead as _, WorkbenchState};
use crate::theme::WorkbenchTheme;

use super::chrome_tabs::fast_hash_bytes;
use super::document::available_frontmatter;
use super::inline_html::{HtmlDetailsBlock, scan_html_details_blocks};
use super::leaves::collect_math_block_numbers;
use super::{CaretDisplay, compute_glossary_signature};

/// Precomputed per-frame rendering context shared between `semantic_document`
/// and `virtualized_document` so large (> 64 block) documents keep 100% of
/// highlights, containers, rich islands, and diagnostics while staying O(visible).
pub(super) struct BlockRenderCtx<'a> {
    pub(super) host: &'a WorkbenchState,
    pub(super) state: &'a WindowView<'a>,
    pub(super) wk: &'a WinKey,
    pub(super) id: DocumentId,
    pub(super) pane_id: pica_editor::PaneId,
    pub(super) document: &'a pica_editor::DocumentSession,
    pub(super) pane: &'a pica_editor::PaneState,
    pub(super) policy: ProjectionPolicy,
    pub(super) is_live: bool,
    pub(super) reveal: &'a [Range<BufferOffset>],
    pub(super) theme: WorkbenchTheme,
    pub(super) sheet: DocumentStyleSheet,
    pub(super) scale: f32,
    pub(super) typography: &'a pica_settings::TypographySettings,
    pub(super) caret_buffer: BufferOffset,
    pub(super) caret: CaretDisplay,
    pub(super) selection_buffer: Range<BufferOffset>,
    pub(super) preedit: Option<crate::input_modality::PreeditDisplay<'a>>,
    pub(super) find_matches: &'a FindHighlights,
    pub(super) agent_ranges: &'a [Range<BufferOffset>],
    pub(super) comment_highlights: &'a [crate::sidecar_host::CommentHighlight],
    pub(super) inline_hunks: &'a [crate::agent_inline_review::InlineHunkSnapshot],
    pub(super) inline_conflicts: &'a [crate::agent_inline_review::InlineConflictSnapshot],
    pub(super) inline_proposals: &'a [crate::agent_inline_review::InlineProposalHunkSnapshot],
    pub(super) glossary: &'a std::rc::Rc<pica_markdown::GlossaryIndex>,
    pub(super) math_block_numbers: &'a std::collections::BTreeMap<usize, String>,
    pub(super) compiled_custom_syntax: &'a pica_markdown::CompiledSyntaxRules,
    pub(super) custom_blocks: &'a [pica_markdown::CustomBlockMatch],
    pub(super) protected_ranges: &'a [Range<usize>],
    pub(super) html_details_blocks: &'a [HtmlDetailsBlock],
    pub(super) collapsed_sections: &'a ActiveSectionFolds,
    pub(super) resolved_bookmarks: &'a [pica_workspace::ResolvedBookmark],
    pub(super) active_diags: &'a [crate::problems::ProblemRow],
    pub(super) spell_diags: &'a [pica_workbench::SpellDiagnostic],
    pub(super) doc_path: Option<&'a pica_workspace::WorkspacePath>,
    pub(super) doc_rel: &'a str,
    pub(super) note_media_enabled: bool,
    pub(super) frontmatter_card_shown: bool,
    pub(super) math_enabled: bool,
    pub(super) mermaid_enabled: bool,
    pub(super) highlight_enabled: bool,
    pub(super) table_ops_enabled: bool,
    pub(super) avail_width: f32,
    pub(super) page_rail: ResolvedPageRail,
    pub(super) key_prefix: &'a str,
}

/// Owned document-level rendering metadata computed ONCE per frame and shared
/// via `Rc` across every virtualized row built during that frame.
pub(super) struct SharedDocMeta {
    pub(super) typography: pica_settings::TypographySettings,
    pub(super) sheet: DocumentStyleSheet,
    pub(super) caret_buffer: BufferOffset,
    pub(super) selection_buffer: Range<BufferOffset>,
    pub(super) find_matches: FindHighlights,
    pub(super) agent_ranges: Vec<Range<BufferOffset>>,
    pub(super) comment_highlights: Vec<crate::sidecar_host::CommentHighlight>,
    pub(super) inline_hunks: Vec<crate::agent_inline_review::InlineHunkSnapshot>,
    pub(super) inline_conflicts: Vec<crate::agent_inline_review::InlineConflictSnapshot>,
    pub(super) inline_proposals: Vec<crate::agent_inline_review::InlineProposalHunkSnapshot>,
    pub(super) glossary: std::rc::Rc<pica_markdown::GlossaryIndex>,
    pub(super) glossary_sig: u64,
    pub(super) math_block_numbers: std::rc::Rc<std::collections::BTreeMap<usize, String>>,
    pub(super) math_num_sig: u64,
    pub(super) compiled_custom_syntax: std::rc::Rc<pica_markdown::CompiledSyntaxRules>,
    pub(super) custom_blocks: std::rc::Rc<Vec<pica_markdown::CustomBlockMatch>>,
    pub(super) protected_ranges: std::rc::Rc<Vec<Range<usize>>>,
    pub(super) html_details_blocks: std::rc::Rc<Vec<HtmlDetailsBlock>>,
    pub(super) collapsed_sections: ActiveSectionFolds,
    pub(super) resolved_bookmarks: std::rc::Rc<Vec<pica_workspace::ResolvedBookmark>>,
    pub(super) custom_syntax_sig: u64,
    pub(super) doc_path: Option<pica_workspace::WorkspacePath>,
    pub(super) doc_rel: String,
    pub(super) note_media_enabled: bool,
    pub(super) frontmatter: Option<Rc<FrontmatterCard>>,
    pub(super) math_enabled: bool,
    pub(super) mermaid_enabled: bool,
    pub(super) highlight_enabled: bool,
    pub(super) table_ops_enabled: bool,
    pub(super) avail_width: f32,
    pub(super) page_rail: ResolvedPageRail,
    pub(super) theme_epoch: u64,
    pub(super) math_epoch: u64,
    pub(super) mermaid_epoch: u64,
    pub(super) highlight_epoch: u64,
    pub(super) agent_sig: u64,
    pub(super) inline_review_gen: u64,
    pub(super) proposal_sig: u64,
    pub(super) diff_mode_tag: u8,
    pub(super) sidecar_tables_sig: u64,
    pub(super) sidecar_blocks_sig: u64,
    pub(super) sidecar_comments_sig: u64,
}

impl SharedDocMeta {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build(
        host: &WorkbenchState,
        state: &WindowView<'_>,
        id: DocumentId,
        pane_slot: Option<crate::dock::PaneSlotId>,
        document: &pica_editor::DocumentSession,
        pane: &pica_editor::PaneState,
        policy: ProjectionPolicy,
        reveal: &[Range<BufferOffset>],
    ) -> Self {
        let applied = state.window.settings_panel.applied_settings();
        let plugins = &applied.plugins;
        let is_live = policy.is_rendered();
        let is_read_only = policy.is_read_only();
        let typography = crate::settings_host::applied_typography(state);
        let studio = &state.window.syntax_studio;
        let sheet = if studio.is_open() {
            let theme = studio.preview_dark.map_or_else(
                || crate::settings_host::applied_theme(state, state.window.last_system_dark.get()),
                |dark| WorkbenchTheme::with_accent(dark, applied.appearance.accent),
            );
            crate::layout_engine::DocumentStyleSheet::resolve(
                theme,
                &typography,
                studio.preview_styles(),
            )
        } else {
            crate::settings_host::applied_stylesheet(state, state.window.last_system_dark.get())
        };

        let selection = pane.selections().primary();
        let caret_buffer = pane
            .marked_range()
            .as_ref()
            .map_or(selection.head, |range| range.start);
        let selection_buffer = selection.range();

        let find_matches = state
            .window
            .search_highlights(id, pane_slot, pane, document.revision());
        let inline_hunks = host.app.inline_review.snapshots_for_doc(id, document);
        let inline_conflicts = host
            .app
            .inline_review
            .conflict_snapshots_for_doc(id, document);
        let inline_review_gen = host.app.inline_review.generation();
        let diff_mode_tag = host.app.inline_review.view_mode_tag();
        let proposal_sig = crate::agent_inline_review::proposals_signature_for_doc(
            &host.workspace,
            id,
            host.app.inline_review.active_proposal_target(),
        );
        let inline_proposals = host.app.inline_review.cached_proposal_hunks_for_doc(
            &host.workspace,
            id,
            document,
            proposal_sig,
        );
        let ws_glossary = &state.window.sub.workspace_glossary;
        let (global_custom_rules, ws_custom_rules) = if state.window.syntax_studio.is_open() {
            (
                state.window.syntax_studio.preview_global_custom_syntax(),
                &state.window.syntax_studio.draft_workspace,
            )
        } else {
            (
                &applied.custom_syntax,
                &state.window.sub.workspace_custom_syntax,
            )
        };
        let effective_custom_rules =
            crate::custom_syntax::effective_custom_syntax(global_custom_rules, ws_custom_rules);
        let custom_rules_sig = effective_custom_rules.signature();
        let ws_glossary_epoch = state.window.sub.glossary_epoch as usize;
        let pane_id_opt = state.window.pane_id_for_slot(pane_slot, id);
        let rev_u64 = document.revision().get();
        let cached_meta = pane_id_opt.and_then(|pid| {
            let map = state.window.snapshot_cache.borrow();
            let entry = map
                .get(&(id, pid))
                .filter(|c| c.id == id && c.revision == rev_u64)?;
            let existing = entry
                .doc_meta
                .borrow()
                .as_ref()
                .filter(|m| {
                    m.ws_glossary_len == ws_glossary_epoch
                        && m.custom_syntax_sig == custom_rules_sig
                })
                .cloned();
            if existing.is_some() {
                return existing;
            }
            if !is_live {
                return None;
            }
            let glossary = pica_markdown::GlossaryIndex::extract(
                document.syntax(),
                document.text(),
                ws_glossary,
            );
            let g_sig = compute_glossary_signature(&glossary);
            let math_nums = collect_math_block_numbers(document.text(), document.syntax());
            let mut m_sig = math_nums.len() as u64;
            for (k, v) in &math_nums {
                m_sig = m_sig.wrapping_mul(0x0100_0000_01b3).wrapping_add(*k as u64);
                m_sig ^= fast_hash_bytes(v.as_bytes());
            }
            let compiled_custom =
                pica_markdown::CompiledSyntaxRules::compile(&effective_custom_rules);
            let custom_blocks = if compiled_custom.block_rules().is_empty() {
                Vec::new()
            } else {
                compiled_custom.scan_blocks(document.syntax(), document.text())
            };
            let protected_ranges = if compiled_custom.inline_rules().is_empty() {
                Vec::new()
            } else {
                pica_markdown::collect_protected_ranges(document.syntax(), document.text())
            };
            let html_details_blocks = scan_html_details_blocks(document.syntax(), document.text());
            let heading_sections = scan_heading_sections(document.syntax(), document.text());
            let built = crate::state::CachedDocMetadata {
                ws_glossary_len: ws_glossary_epoch,
                glossary: std::rc::Rc::new(glossary),
                glossary_base_sig: g_sig,
                math_block_numbers: std::rc::Rc::new(math_nums),
                math_num_sig: m_sig,
                custom_syntax_sig: custom_rules_sig,
                compiled_custom_syntax: std::rc::Rc::new(compiled_custom),
                custom_blocks: std::rc::Rc::new(custom_blocks),
                protected_ranges: std::rc::Rc::new(protected_ranges),
                html_details_blocks: std::rc::Rc::new(html_details_blocks),
                heading_sections: std::rc::Rc::new(heading_sections),
            };
            *entry.doc_meta.borrow_mut() = Some(built.clone());
            Some(built)
        });
        let (
            glossary,
            mut glossary_sig,
            math_block_numbers,
            math_num_sig,
            compiled_custom_syntax,
            custom_blocks,
            protected_ranges,
            html_details_blocks,
            heading_sections,
            custom_syntax_sig,
        ) = if is_live {
            if let Some(m) = cached_meta {
                let (mb, ms) = if plugins.enabled(plugin_ids::MATH_PREVIEW) {
                    (m.math_block_numbers, m.math_num_sig)
                } else {
                    (std::rc::Rc::new(std::collections::BTreeMap::new()), 0)
                };
                (
                    m.glossary,
                    m.glossary_base_sig,
                    mb,
                    ms,
                    m.compiled_custom_syntax,
                    m.custom_blocks,
                    m.protected_ranges,
                    m.html_details_blocks,
                    m.heading_sections,
                    m.custom_syntax_sig,
                )
            } else {
                let g = pica_markdown::GlossaryIndex::extract(
                    document.syntax(),
                    document.text(),
                    ws_glossary,
                );
                let g_sig = compute_glossary_signature(&g);
                let mb = if plugins.enabled(plugin_ids::MATH_PREVIEW) {
                    collect_math_block_numbers(document.text(), document.syntax())
                } else {
                    std::collections::BTreeMap::new()
                };
                let mut m_sig = mb.len() as u64;
                for (k, v) in &mb {
                    m_sig = m_sig.wrapping_mul(0x0100_0000_01b3).wrapping_add(*k as u64);
                    m_sig ^= fast_hash_bytes(v.as_bytes());
                }
                let compiled_custom =
                    pica_markdown::CompiledSyntaxRules::compile(&effective_custom_rules);
                let custom_blocks = if compiled_custom.block_rules().is_empty() {
                    Vec::new()
                } else {
                    compiled_custom.scan_blocks(document.syntax(), document.text())
                };
                let protected_ranges = if compiled_custom.inline_rules().is_empty() {
                    Vec::new()
                } else {
                    pica_markdown::collect_protected_ranges(document.syntax(), document.text())
                };
                let html_details_blocks =
                    scan_html_details_blocks(document.syntax(), document.text());
                let heading_sections = scan_heading_sections(document.syntax(), document.text());
                (
                    std::rc::Rc::new(g),
                    g_sig,
                    std::rc::Rc::new(mb),
                    m_sig,
                    std::rc::Rc::new(compiled_custom),
                    std::rc::Rc::new(custom_blocks),
                    std::rc::Rc::new(protected_ranges),
                    std::rc::Rc::new(html_details_blocks),
                    std::rc::Rc::new(heading_sections),
                    custom_rules_sig,
                )
            }
        } else {
            (
                std::rc::Rc::new(pica_markdown::GlossaryIndex::default()),
                0,
                std::rc::Rc::new(std::collections::BTreeMap::new()),
                0,
                std::rc::Rc::new(pica_markdown::CompiledSyntaxRules::default()),
                std::rc::Rc::new(Vec::new()),
                std::rc::Rc::new(Vec::new()),
                std::rc::Rc::new(Vec::new()),
                std::rc::Rc::new(Vec::new()),
                0,
            )
        };
        for &(doc_id, blk_idx) in &state.window.sub.expanded_glossary_blocks {
            if doc_id == id {
                glossary_sig ^= (blk_idx as u64).wrapping_add(1);
                glossary_sig = glossary_sig.wrapping_mul(0x0100_0000_01b3);
            }
        }
        let mut raw_agent_ranges: Vec<Range<BufferOffset>> = state
            .window
            .sub
            .agent_decorations
            .snapshots_for_doc(id, document)
            .into_iter()
            .map(|snap| snap.range)
            .collect();
        raw_agent_ranges.extend(host.app.inline_review.inserted_buffer_ranges_cached(
            id,
            rev_u64,
            &inline_hunks,
        ));
        // Merge overlapping/touching highlight ranges so translucent agent highlights
        // never stack on top of each other (#599 G2/T4).
        let agent_ranges =
            crate::editor_decorations::merge_non_overlapping_ranges(raw_agent_ranges);
        let doc_path = state.document_path(id).cloned();
        let doc_rel = doc_path.as_ref().map_or("", |p| p.as_str()).to_owned();

        let frontmatter = if is_live && plugins.enabled(plugin_ids::WORKSPACE_TOOLS) {
            pane_id_opt.and_then(|pid| {
                available_frontmatter(
                    state,
                    document,
                    (id, pid),
                    is_read_only,
                    reveal,
                    &find_matches,
                )
            })
        } else {
            None
        };

        let mut agent_sig: u64 = 0xcbf2_9ce4_8422_2325 ^ (agent_ranges.len() as u64);
        for r in &agent_ranges {
            agent_sig ^= (r.start.get() as u64)
                .wrapping_shl(16)
                .wrapping_add(r.end.get() as u64);
            agent_sig = agent_sig.wrapping_mul(0x0100_0000_01b3);
        }
        let pane_w = crate::workbench_chrome::estimated_pane_width(state.window, pane_slot);
        let editor_pane_w = pane_w.max(280.0);
        let page_rail = if state.window.syntax_studio.is_open() {
            ResolvedPageRail::solve(editor_pane_w, &typography, ProjectionPolicy::RawSource)
        } else {
            ResolvedPageRail::solve(editor_pane_w, &typography, policy)
        };
        let avail_width = if state.window.syntax_studio.is_open() {
            crate::syntax_studio::preview_width(pane_w, state.window.syntax_studio.focused_style)
        } else {
            page_rail.content_w
        };
        let highlight_enabled = crate::plugins::syntax_highlighting_active(plugins);
        if highlight_enabled {
            host.app
                .islands
                .highlight
                .advance_owner_revision(id, document.revision());
        }
        let sidecar_doc = state.window.sub.sidecar.for_document(id);
        let resolved_bookmarks = std::rc::Rc::new(
            crate::workbench_host::resolved_bookmarks_for_doc(state.window, id, document),
        );
        let collapsed_sections = ActiveSectionFolds::resolve(
            &heading_sections,
            is_live && !state.window.syntax_studio.is_open(),
            is_read_only,
            caret_buffer,
            &selection_buffer,
            find_matches.active_range(),
            |sec| {
                let r = BufferOffset::new(sec.heading_byte_range.start)
                    ..BufferOffset::new(sec.heading_byte_range.end);
                sidecar_doc
                    .and_then(|s| {
                        s.fold_for_range(&r, &[pica_workspace::FoldBlockKind::HeadingSection])
                    })
                    .map_or((None, None), |lk| {
                        (
                            Some(lk.fold_key.to_owned()),
                            lk.presentation.and_then(|p| p.folded),
                        )
                    })
            },
            |blk_idx| {
                state
                    .window
                    .sub
                    .toggled_heading_sections
                    .contains(&(id, blk_idx))
            },
        );
        let selected_comment = state.window.sub.comments_panel.selected_thread.as_deref();
        let comment_highlights = if is_live {
            sidecar_doc
                .map(|s| s.comment_highlights(selected_comment))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut sidecar_tables_sig = sidecar_doc.map_or(0, |s| s.tables_sig);
        if let Some((ref tk, col, w)) = state.window.sub.table_resize_preview {
            sidecar_tables_sig ^=
                fast_hash_bytes(tk.as_bytes()) ^ ((col as u64) << 32) ^ u64::from(w.to_bits());
        }
        let mut sidecar_blocks_sig = sidecar_doc.map_or(0, |s| s.blocks_sig);
        for &(did, (blk, offset)) in &state.window.sub.ephemeral_code_wrap {
            if did == id {
                sidecar_blocks_sig = sidecar_blocks_sig.wrapping_mul(0x0100_0000_01b3)
                    ^ (offset as u64).rotate_left(32)
                    ^ ((blk as u64) | 0x8000_0000);
            }
        }
        for &(did, (blk, offset)) in &state.window.sub.ephemeral_folded_code {
            if did == id {
                sidecar_blocks_sig = sidecar_blocks_sig.wrapping_mul(0x0100_0000_01b3)
                    ^ (offset as u64).rotate_left(32)
                    ^ ((blk as u64) | 0x4000_0000);
            }
        }
        let mut sidecar_comments_sig = sidecar_doc.map_or(0, |s| s.comments_sig);
        if let Some(sel_id) = selected_comment {
            sidecar_comments_sig ^= fast_hash_bytes(sel_id.as_bytes());
        }
        Self {
            typography,
            sheet,
            caret_buffer,
            selection_buffer,
            find_matches,
            agent_ranges,
            comment_highlights,
            inline_hunks,
            inline_conflicts,
            inline_proposals,
            glossary,
            glossary_sig,
            math_block_numbers,
            math_num_sig,
            compiled_custom_syntax,
            custom_blocks,
            protected_ranges,
            html_details_blocks,
            collapsed_sections,
            resolved_bookmarks,
            custom_syntax_sig,
            doc_path,
            doc_rel,
            note_media_enabled: is_live && plugins.enabled(plugin_ids::NOTE_MEDIA),
            frontmatter,
            math_enabled: is_live && plugins.enabled(plugin_ids::MATH_PREVIEW),
            mermaid_enabled: is_live && plugins.enabled(plugin_ids::MERMAID),
            highlight_enabled,
            table_ops_enabled: !is_read_only
                && state.window.pane.tabs().active() == Some(id)
                && state.window.active_pane_id(id) == pane_id_opt
                && !crate::workbench_chrome::actions::focused(state.window)
                && plugins.enabled(plugin_ids::TABLE_OPERATIONS),
            avail_width,
            page_rail,
            theme_epoch: state.window.sub.theme_epoch,
            math_epoch: host.app.islands.math.ready_epoch(),
            mermaid_epoch: host.app.islands.mermaid.ready_epoch(),
            highlight_epoch: host.app.islands.highlight.ready_epoch(),
            agent_sig,
            inline_review_gen,
            proposal_sig,
            diff_mode_tag,
            sidecar_tables_sig,
            sidecar_blocks_sig,
            sidecar_comments_sig,
        }
    }
}

impl<'a> BlockRenderCtx<'a> {
    /// Returns the monotonic `stable_id` of top-level block `block_index` in `self.id`.
    #[must_use]
    pub(super) fn block_stable_id(&self, block_index: usize) -> u64 {
        self.state
            .window
            .virtual_height_table
            .borrow()
            .stable_id(self.id, block_index)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn from_shared(
        host: &'a WorkbenchState,
        state: &'a WindowView<'a>,
        wk: &'a WinKey,
        id: DocumentId,
        pane_id: pica_editor::PaneId,
        document: &'a pica_editor::DocumentSession,
        pane: &'a pica_editor::PaneState,
        is_focused_pane: bool,
        key_prefix: &'a str,
        policy: ProjectionPolicy,
        reveal: &'a [Range<BufferOffset>],
        theme: WorkbenchTheme,
        scale: f32,
        shared: &'a SharedDocMeta,
    ) -> Self {
        let active_diags = if state.window.sub.problems.active_doc_id() == Some(id)
            && state
                .window
                .settings_panel
                .applied_settings()
                .plugins
                .enabled(plugin_ids::MARKDOWN_CHECKS)
        {
            state.window.sub.problems.active_rows()
        } else {
            &[]
        };
        let caret = CaretDisplay::from_window(
            is_focused_pane && !policy.is_read_only(),
            state.window,
            theme,
        );
        let preedit = if is_focused_pane && !policy.is_read_only() {
            state.composition_display_for(id, pane_id)
        } else {
            None
        };
        let spell_diags = if preedit.is_some() {
            &[]
        } else {
            state
                .window
                .sub
                .spell
                .diagnostics_for_doc(id, document.revision())
        };
        Self {
            host,
            state,
            wk,
            id,
            pane_id,
            document,
            pane,
            policy,
            is_live: policy.is_rendered(),
            reveal,
            theme,
            sheet: shared.sheet,
            scale,
            typography: &shared.typography,
            caret_buffer: shared.caret_buffer,
            caret,
            selection_buffer: shared.selection_buffer.clone(),
            preedit,
            find_matches: &shared.find_matches,
            agent_ranges: &shared.agent_ranges,
            comment_highlights: &shared.comment_highlights,
            inline_hunks: &shared.inline_hunks,
            inline_conflicts: &shared.inline_conflicts,
            inline_proposals: &shared.inline_proposals,
            glossary: &shared.glossary,
            math_block_numbers: &shared.math_block_numbers,
            compiled_custom_syntax: &shared.compiled_custom_syntax,
            custom_blocks: &shared.custom_blocks,
            protected_ranges: &shared.protected_ranges,
            html_details_blocks: &shared.html_details_blocks,
            collapsed_sections: &shared.collapsed_sections,
            resolved_bookmarks: &shared.resolved_bookmarks,
            active_diags,
            spell_diags,
            doc_path: shared.doc_path.as_ref(),
            doc_rel: &shared.doc_rel,
            note_media_enabled: shared.note_media_enabled,
            frontmatter_card_shown: shared.frontmatter.is_some(),
            math_enabled: shared.math_enabled,
            mermaid_enabled: shared.mermaid_enabled,
            highlight_enabled: shared.highlight_enabled,
            table_ops_enabled: shared.table_ops_enabled,
            avail_width: shared.avail_width,
            page_rail: shared.page_rail,
            key_prefix,
        }
    }
}
