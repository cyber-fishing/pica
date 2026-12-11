//! Rune-native rich editor islands: LaTeX math, asynchronous Mermaid diagrams,
//! Tree-sitter fenced-code highlighting, interactive CST-backed 2D GFM tables,
//! YAML/TOML frontmatter cards, and multi-window-safe local images & embedded
//! cross-platform audio/video players.
//!
//! Every island derives its structure strictly from `pica-markdown`'s single CST
//! and `pica-editor`'s projections/rewrites — no second Markdown parser and no
//! `rune::TextEdit` document mirror is ever introduced.

pub(crate) mod budget;
pub(crate) mod frontmatter;
pub(crate) mod highlight;
#[cfg(feature = "syntax-highlighting")]
mod lex_highlight;
pub(crate) mod math;
pub(crate) mod media;
pub(crate) mod mermaid;
pub(crate) mod table;

#[allow(unused_imports)]
pub(crate) use budget::{
    BudgetAccount, BudgetSnapshot, CacheKind, DEFAULT_RICH_ISLAND_MEMORY_BUDGET_BYTES,
    RichIslandMemoryBudget,
};
#[allow(unused_imports)]
pub(crate) use frontmatter::{
    FrontmatterCard, FrontmatterFormatKind, FrontmatterToggleError, frontmatter_card_view,
    frontmatter_island_view, inspect_frontmatter, set_frontmatter_draft,
};
#[allow(unused_imports)]
pub(crate) use highlight::{
    BufferScopeSpan, CodeKey, CodeSegment, CodeSource, HighlightCacheStats, HighlightError,
    HighlightSlot, HighlightStore, MAX_CODE_BYTES, MAX_CODE_LINE_BYTES, ScopeSpan,
    canonical_language, code_body_range, highlight_sync,
};
#[allow(unused_imports)]
pub(crate) use math::{
    HeadingPiece, InlineMathSpan, MAX_SOURCE_BYTES as MAX_MATH_SOURCE_BYTES,
    MAX_VIEWPORT_PREFETCH_KEYS, MAX_WARMUP_SCAN_KEYS, MathError, MathKey, MathPriority, MathRaster,
    MathStore, RenderedMathSvg, TABLE_BODY_FONT_SIZE, TABLE_HEADER_FONT_SIZE, block_math_body,
    block_math_body_text, block_math_element_styled, extract_math_keys_with_sheet,
    heading_inline_pieces, inline_math_box_sized, inline_math_element,
    inline_math_image_sized_mode, inline_math_spans, outline_heading_style, rasterize_math_direct,
    render_math_svg, strip_latex_tag,
};
#[allow(unused_imports)]
pub(crate) use media::{
    EmbeddedPlayer, IMAGE_BOX_POINTS, ImageSizeSpec, MAX_DECODED_BYTES, MAX_ENCODED_IMAGE_BYTES,
    MediaCallbacks, MediaEmbed, MediaIslandStore, MediaKeyAction, MediaKeyOutcome, MediaSlot,
    decode_box_for_column, detect_media_embeds, handle_media_key, leaf_media_embeds,
    local_destination, map_media_key, media_element_key, media_instance_element_key,
    media_island_view, media_island_view_interactive, parse_alt_with_size_spec,
    rewrite_image_source_width, standalone_media_from_leaf,
};
#[allow(unused_imports)]
pub(crate) use mermaid::{
    MAX_MERMAID_CACHE_BYTES, MAX_SOURCE_BYTES as MAX_MERMAID_SOURCE_BYTES, MermaidStatus,
    MermaidStore, MermaidZoomMap, is_mermaid_language,
};
#[allow(unused_imports)]
pub(crate) use table::{
    ActiveCellDisplay, TableActionItem, TableApplyError, TableCallbacks, TableMathContext,
    TableMenuState, TableModel, apply_table_op, apply_table_op_at, enter_table_cell,
    mount_active_table_menu_overlay, navigate_table, table_action_items, table_island_view,
    table_island_view_configured, table_island_view_with_edit,
};

use rune::Waker;

use crate::plugins::PluginTransition;

/// Unified hub bundling all async and theme-aware rich editor island stores
/// under one shared process-wide [`RichIslandMemoryBudget`] (default 160 MiB).
///
/// Cheap to clone and thread-safe (`Arc`-backed interior mutability); every
/// window in a multi-window Rune session shares one [`RichIslandHub`] while
/// keeping per-window UI state (such as [`TableMenuState`] and
/// [`MermaidZoomMap`]) local to each window.
#[derive(Clone)]
pub(crate) struct RichIslandHub {
    /// Process-wide memory budget coordinator across media, math, Mermaid, and PDF caches.
    pub budget: RichIslandMemoryBudget,
    /// Asynchronous RaTeX math formula typesetter + Rune raster cache.
    pub math: MathStore,
    /// Asynchronous Mermaid diagram cache (`rune-mermaid` + `resvg`).
    pub mermaid: MermaidStore,
    /// Asynchronous Tree-sitter fenced-code syntax highlight cache.
    pub highlight: HighlightStore,
    /// Multi-window-safe bounded local image & audio/video player store.
    pub media: MediaIslandStore,
}

impl Default for RichIslandHub {
    fn default() -> Self {
        Self::new()
    }
}

impl RichIslandHub {
    /// Creates a new hub with empty stores sharing the default 160 MiB memory budget
    /// before `AppSpec::setup` installs a waker.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::with_memory_budget(DEFAULT_RICH_ISLAND_MEMORY_BUDGET_BYTES)
    }

    /// Creates a new hub coordinating all island caches under `limit_bytes`.
    #[must_use]
    pub(crate) fn with_memory_budget(limit_bytes: usize) -> Self {
        let budget = RichIslandMemoryBudget::new(limit_bytes);
        Self {
            math: MathStore::with_budget(&budget),
            mermaid: MermaidStore::with_budget(&budget),
            highlight: HighlightStore::new(),
            media: MediaIslandStore::with_budget(&budget),
            budget,
        }
    }

    #[cfg(test)]
    pub(crate) fn new_for_test() -> Self {
        Self::with_budget_for_test(DEFAULT_RICH_ISLAND_MEMORY_BUDGET_BYTES)
    }

    #[cfg(test)]
    pub(crate) fn with_budget_for_test(limit_bytes: usize) -> Self {
        let budget = RichIslandMemoryBudget::new(limit_bytes);
        let math = MathStore::with_budget(&budget);
        math.isolate_gate();
        Self {
            math,
            mermaid: MermaidStore::with_budget(&budget),
            highlight: HighlightStore::new(),
            media: MediaIslandStore::new_silent_with_budget_for_test(&budget),
            budget,
        }
    }

    /// Installs the Rune host waker across every asynchronous island store.
    pub(crate) fn install_waker(&self, waker: Waker) {
        self.math.install_waker(waker.clone());
        self.mermaid.install_waker(waker.clone());
        self.highlight.install_waker(waker.clone());
        self.media.install_waker(waker);
    }

    /// Polls every asynchronous island store without short-circuiting so ready
    /// math formulas, Mermaid diagrams, syntax highlights, and media decodes all
    /// advance together, then enforces the shared process memory budget.
    /// Returns `true` if any store changed visible state.
    pub(crate) fn poll(&self, scale: f32) -> bool {
        let math_changed = self.math.poll_deferred(true);
        let mermaid_changed = self.mermaid.poll_deferred(true);
        let highlight_changed = self.highlight.poll_deferred(true);
        let media_changed = self.media.poll(scale);
        let changed = math_changed | mermaid_changed | highlight_changed | media_changed;
        if changed || self.budget.over_budget_bytes() > 0 {
            self.enforce_memory_budget();
        }
        changed
    }

    /// Like [`Self::poll`], holding visual promotions when `allow_commit` is `false`
    /// (during an active scroll) while still keeping background workers fed.
    pub(crate) fn poll_deferred(&self, scale: f32, now: f64, allow_commit: bool) -> bool {
        let math_changed = self.math.poll_deferred(allow_commit);
        let mermaid_changed = self.mermaid.poll_deferred(allow_commit);
        let highlight_changed = self.highlight.poll_deferred(allow_commit);
        let media_changed = self.media.poll_deferred(scale, now, allow_commit);
        let changed = math_changed | mermaid_changed | highlight_changed | media_changed;
        if allow_commit && (changed || self.budget.over_budget_bytes() > 0) {
            self.enforce_memory_budget();
        }
        changed
    }

    /// Evicts oldest LRU entries across media, Mermaid, and math caches whenever
    /// combined resident bytes exceed [`RichIslandMemoryBudget::limit_bytes`].
    pub(crate) fn enforce_memory_budget(&self) -> usize {
        let mut evicted_total = 0_usize;
        let over = self.budget.over_budget_bytes();
        if over == 0 {
            return 0;
        }
        let mut remaining_excess = over;

        // Trim Mermaid diagrams, then math rasters, then media images in LRU order.
        if remaining_excess > 0 {
            let current = self.mermaid.resident_bytes();
            let target = current.saturating_sub(remaining_excess);
            let evicted = self.mermaid.trim_to_bytes(target);
            evicted_total = evicted_total.saturating_add(evicted);
            remaining_excess = self.budget.over_budget_bytes();
        }
        if remaining_excess > 0 {
            let current = self.math.resident_bytes();
            let target = current.saturating_sub(remaining_excess);
            let evicted = self.math.trim_to_bytes(target);
            evicted_total = evicted_total.saturating_add(evicted);
            remaining_excess = self.budget.over_budget_bytes();
        }
        if remaining_excess > 0 {
            let current = self.media.resident_bytes();
            let target = current.saturating_sub(remaining_excess);
            let evicted = self.media.trim_to_bytes(target);
            evicted_total = evicted_total.saturating_add(evicted);
        }
        evicted_total
    }

    /// Returns `true` when any island has visible in-flight or ready deferred work waiting
    /// to commit. Pure off-screen math prefetch/warmup work returns `false` so silent
    /// background pre-warming never schedules unnecessary UI wake timers.
    #[must_use]
    pub(crate) fn has_deferred_work(&self) -> bool {
        self.math.has_visible_work()
            || self.mermaid.has_deferred_work()
            || !self.highlight.is_settled()
            || self.highlight.has_deferred_ready()
            || !self.media.is_settled()
            || self.media.has_deferred_ready()
    }

    /// Propagates a theme or typography epoch change to visual caches whose
    /// output depends on colors, font size, or appearance.
    pub(crate) fn sync_theme_epoch(&self, epoch: u64) {
        self.math.sync_epoch(epoch);
        self.mermaid.sync_epoch(epoch);
    }

    /// Applies runtime plugin teardown effects immediately when official
    /// plugins are toggled in settings.
    pub(crate) fn apply_plugin_transition(&self, transition: &PluginTransition) {
        if transition.clear_math_cache {
            self.math.clear();
        }
        if transition.clear_mermaid_cache {
            self.mermaid.clear();
        }
        if transition.clear_syntax_cache {
            self.highlight.clear();
        }
        if transition.stop_media_players {
            self.media.stop_all_players();
        }
    }

    /// Releases per-window media tracking when a window closes.
    pub(crate) fn remove_window(&self, window_key: &str) -> bool {
        self.media.remove_window(window_key)
    }

    /// Releases per-document media slots and stops players when a document closes.
    pub(crate) fn remove_document(&self, document: &str) -> bool {
        let removed = self.media.remove_document(document);
        if self.budget.over_budget_bytes() > 0 {
            self.enforce_memory_budget();
        }
        removed
    }

    /// Releases cached math, Mermaid, highlight, and media resources once no
    /// Markdown documents remain open in the workspace.
    pub(crate) fn release_idle_caches(&self) {
        self.math.clear();
        self.mermaid.clear();
        self.highlight.clear();
        self.media.clear();
    }

    /// Stops active players and clears every rich island cache.
    pub(crate) fn clear_all(&self) {
        self.math.clear();
        self.mermaid.clear();
        self.highlight.clear();
        self.media.clear();
    }

    /// Returns `true` when no background math, Mermaid, highlight, or media work is pending.
    #[must_use]
    pub(crate) fn is_settled(&self) -> bool {
        self.math.is_settled()
            && self.mermaid.is_settled()
            && self.highlight.is_settled()
            && self.media.is_settled()
    }

    /// Trims excess idle scratch/map capacity across island stores without evicting
    /// active rendered entries (invoked from Rune's thread-rest hook).
    pub(crate) fn trim_idle_capacity(&self) {
        self.math.trim_idle_capacity();
        self.mermaid.trim_idle_capacity();
        self.highlight.trim_idle_capacity();
    }
}

std::thread_local! {
    /// Active UI-thread weak references to live [`RichIslandHub`] stores trimmed
    /// when Rune invokes `register_thread_rest_hook`.
    static REST_HUBS: std::cell::RefCell<Vec<std::sync::Weak<RichIslandHub>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

static REST_HOOK_RUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn on_rune_thread_rest() {
    REST_HOOK_RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let _ = REST_HUBS.try_with(|cell| {
        if let Ok(mut list) = cell.try_borrow_mut() {
            list.retain(|weak| {
                if let Some(hub) = weak.upgrade() {
                    hub.trim_idle_capacity();
                    true
                } else {
                    false
                }
            });
            let target = list.len().max(4);
            if list.capacity() > target.saturating_mul(2) {
                list.shrink_to(target);
            }
        }
    });
}

/// Registers `hub` with Rune's thread-rest memory reclamation hook
/// (`rune::register_thread_rest_hook`) and returns an owned keep-alive token.
///
/// Dropping the returned `Arc` automatically unregisters `hub` on the next rest pass.
pub(crate) fn register_rest_hook(hub: RichIslandHub) -> std::sync::Arc<RichIslandHub> {
    let token = std::sync::Arc::new(hub);
    let weak = std::sync::Arc::downgrade(&token);
    let _ = REST_HUBS.try_with(|cell| {
        if let Ok(mut list) = cell.try_borrow_mut() {
            list.retain(|w| w.strong_count() > 0);
            list.push(weak);
        }
    });
    rune::register_thread_rest_hook(on_rune_thread_rest);
    token
}

/// Number of times Pica's Rune thread-rest callback has run in this process.
#[cfg(test)]
pub(crate) fn rest_hook_invocations() -> u64 {
    REST_HOOK_RUNS.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::fs;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use pica_buffer::{BufferMetadata, BufferOffset, Revision, Rope, Selection, SelectionSet};
    use pica_editor::DocumentSession;
    use pica_workbench::render_queue::Slot;
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};

    use super::*;
    use crate::plugins::{PluginTransition, ids};
    use crate::theme::WorkbenchTheme;

    fn settle_hub(hub: &RichIslandHub) {
        let start = Instant::now();
        while !hub.is_settled() {
            hub.poll(1.0);
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "RichIslandHub did not settle in time"
            );
            thread::sleep(Duration::from_millis(4));
        }
        hub.poll(1.0);
    }

    fn wav_bytes(sample_rate: u32, frames: usize) -> Vec<u8> {
        let data_bytes = (frames * 2) as u32;
        let mut out = Vec::with_capacity(44 + data_bytes as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16_u32.to_le_bytes());
        out.extend_from_slice(&1_u16.to_le_bytes());
        out.extend_from_slice(&1_u16.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        out.extend_from_slice(&2_u16.to_le_bytes());
        out.extend_from_slice(&16_u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_bytes.to_le_bytes());
        out.resize(44 + data_bytes as usize, 0);
        out
    }

    #[test]
    fn hub_installs_waker_polls_all_stores_and_syncs_theme_epoch() {
        let hub = RichIslandHub::new_for_test();
        let wakes = Arc::new(AtomicUsize::new(0));
        hub.install_waker({
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            })
        });

        let theme = WorkbenchTheme::new(false);
        let math_key = MathKey::new("a^2 + b^2 = c^2", true, 18.0, theme.ink, 1.0);
        assert!(matches!(hub.math.lookup(&math_key), Slot::Pending));

        let _ = hub
            .mermaid
            .render_card("hub-m", "flowchart TD\n  A --> B", theme, 640.0);

        let code = CodeSource::from_plain(
            "fn add(a: i32, b: i32) -> i32 { a + b }",
            BufferOffset::ZERO,
        )
        .unwrap();
        let _ = hub.highlight.lookup(&code, "rust", Revision::new(1));

        settle_hub(&hub);
        assert!(wakes.load(Ordering::SeqCst) >= 1);
        assert!(matches!(hub.math.lookup(&math_key), Slot::Ready(_)));
        assert_eq!(hub.mermaid.cached_len(), 1);
        assert!(hub.budget.total_bytes() > 0);

        // Theme epoch update clears Mermaid outcomes without touching syntax highlight cache.
        hub.sync_theme_epoch(7);
        assert_eq!(hub.mermaid.cached_len(), 0);
        #[cfg(feature = "syntax-highlighting")]
        assert_eq!(hub.highlight.stats().ready, 1);
    }

    #[test]
    fn hub_shared_memory_budget_coordinates_eviction_and_idle_release() {
        let hub = RichIslandHub::with_budget_for_test(64 * 1024);
        let theme = WorkbenchTheme::new(false);

        let math_key = MathKey::new(
            "\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}",
            true,
            22.0,
            theme.ink,
            2.0,
        );
        let _ = hub.math.lookup(&math_key);
        let _ = hub.mermaid.render_card(
            "budget-m",
            "flowchart LR\n  A[Alpha] --> B[Beta] --> C[Gamma]",
            theme,
            640.0,
        );
        settle_hub(&hub);

        // Combined cache footprint is bounded by the shared 64 KiB cap after enforcement.
        assert!(
            hub.budget.total_bytes() <= hub.budget.limit_bytes(),
            "total_bytes {} exceeded limit {}",
            hub.budget.total_bytes(),
            hub.budget.limit_bytes()
        );

        // Releasing idle caches zeroes every subsystem account cleanly.
        hub.release_idle_caches();
        assert_eq!(hub.budget.total_bytes(), 0);
        assert_eq!(hub.math.resident_bytes(), 0);
        assert_eq!(hub.mermaid.resident_bytes(), 0);
    }

    #[test]
    fn hub_apply_plugin_transition_targets_only_disabled_subsystems() {
        let hub = RichIslandHub::new_for_test();
        let theme = WorkbenchTheme::new(false);

        // Populate Mermaid, Math, Highlight, and an active playing WAV audio embed.
        let math_key = MathKey::new("E = mc^2", true, 18.0, theme.ink, 1.0);
        let _ = hub.math.lookup(&math_key);
        let _ = hub
            .mermaid
            .render_card("hub-t", "flowchart LR\n  X --> Y", theme, 640.0);
        let code = CodeSource::from_plain("let x = 1;", BufferOffset::ZERO).unwrap();
        let _ = hub.highlight.lookup(&code, "rust", Revision::new(1));

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("ws");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("note.md"), "# note\n").unwrap();
        fs::write(root.join("sound.wav"), wav_bytes(8_000, 32_000)).unwrap();
        let ws = WorkspaceSession::open(&root, WorkspaceConfig::default()).unwrap();
        let note = ws.resolve("note.md").unwrap();
        let media = ws.media_files(&note);
        let src = "![voice](sound.wav)\n";
        let mut doc = DocumentSession::new(
            Rope::from(src),
            BufferMetadata::default(),
            WorkspaceConfig::default().dialect,
        );
        let pane = doc.attach_pane();
        doc.pane_mut(pane)
            .unwrap()
            .set_selections(SelectionSet::single(Selection::caret(BufferOffset::new(
                src.len(),
            ))));
        let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
        hub.media.sync_media(
            "win",
            "note.md",
            doc.revision(),
            &media,
            &embeds,
            IMAGE_BOX_POINTS,
        );

        settle_hub(&hub);
        assert_eq!(hub.mermaid.cached_len(), 1);
        let player = hub.media.player("note.md", "sound.wav").unwrap();
        player.play();
        assert!(player.is_playing());

        // Disabling only Mermaid and Media leaves Math and Highlight intact.
        let before = pica_workbench::plugins::all_plugins_enabled();
        let mut after = before.clone();
        after.set_enabled(ids::MERMAID, false);
        after.set_enabled(ids::MEDIA_PREVIEW, false);
        let diff = PluginTransition::compute(&before, &after);
        hub.apply_plugin_transition(&diff);

        assert_eq!(hub.mermaid.cached_len(), 0);
        assert!(
            !player.is_playing(),
            "media plugin disable must stop active players"
        );
        assert!(matches!(hub.math.lookup(&math_key), Slot::Ready(_)));
        #[cfg(feature = "syntax-highlighting")]
        assert_eq!(hub.highlight.stats().ready, 1);

        // Now disable Math and Code Highlighting.
        let mut after_more = after.clone();
        after_more.set_enabled(ids::MATH_PREVIEW, false);
        after_more.set_enabled(ids::CODE_HIGHLIGHTING, false);
        let diff2 = PluginTransition::compute(&after, &after_more);
        hub.apply_plugin_transition(&diff2);
        assert!(matches!(hub.math.lookup(&math_key), Slot::Pending));
        assert_eq!(hub.highlight.stats().ready, 0);

        // Clean up background work from the re-triggered lookup.
        hub.clear_all();
    }
}
