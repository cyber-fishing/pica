//! Rune-native rich editor islands: LaTeX math, asynchronous Mermaid diagrams,
//! pure-Rust `rune-highlights` fenced-code highlighting, interactive CST-backed
//! 2D GFM tables, YAML/TOML frontmatter cards, and multi-window-safe local
//! images & embedded cross-platform audio/video players.
//!
//! Every island derives its structure strictly from `pica-markdown`'s single CST
//! and `pica-editor`'s projections/rewrites — no second Markdown parser and no
//! `rune::TextEdit` document mirror is ever introduced.

pub(crate) mod async_store;
pub(crate) mod budget;
pub(crate) mod frontmatter;
pub(crate) mod highlight;
pub(crate) mod math;
pub(crate) mod media;
pub(crate) mod mermaid;
pub(crate) mod svg_raster;
pub(crate) mod table;

#[allow(unused_imports)]
pub(crate) use budget::BudgetSnapshot;
#[allow(unused_imports)]
pub(crate) use budget::{
    BudgetAccount, CacheKind, DEFAULT_RICH_ISLAND_MEMORY_BUDGET_BYTES, RichIslandMemoryBudget,
};
#[allow(unused_imports)]
pub(crate) use frontmatter::{
    FrontmatterCard, FrontmatterFormatKind, FrontmatterToggleError, frontmatter_card_view,
    inspect_frontmatter, set_frontmatter_draft,
};
#[allow(unused_imports)]
pub(crate) use highlight::{
    BufferScopeSpan, CodeKey, CodeSegment, CodeSource, HighlightError, HighlightSlot,
    HighlightStore, MAX_CODE_BYTES, MAX_CODE_LINE_BYTES, ScopeSpan, canonical_language,
};
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use highlight::{HighlightCacheStats, code_body_range, highlight_sync};
#[allow(unused_imports)]
pub(crate) use math::{
    HeadingPiece, InlineMathSpan, MAX_SOURCE_BYTES as MAX_MATH_SOURCE_BYTES,
    MAX_VIEWPORT_PREFETCH_KEYS, MAX_WARMUP_SCAN_KEYS, MathError, MathKey, MathPriority, MathRaster,
    MathStore, block_math_body_text, extract_math_keys_with_sheet, heading_inline_pieces,
    inline_math_box_sized, inline_math_image_sized_mode, inline_math_spans, outline_heading_style,
    rasterize_math_direct, render_math_svg, strip_latex_tag,
};
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use math::{
    TABLE_BODY_FONT_SIZE, TABLE_HEADER_FONT_SIZE, block_math_body, block_math_element_styled,
    inline_math_element,
};
#[allow(unused_imports)]
pub(crate) use media::{
    EmbeddedPlayer, IMAGE_BOX_POINTS, ImageSizeSpec, MAX_DECODED_BYTES, MAX_ENCODED_IMAGE_BYTES,
    MediaCallbacks, MediaEmbed, MediaIslandStore, MediaKeyAction, MediaKeyOutcome, MediaSlot,
    decode_box_for_column, detect_for_projection, detect_in_range, detect_media_embeds,
    handle_media_key, leaf_media_embeds, local_destination, map_media_key, media_element_key,
    media_instance_element_key, media_instance_element_key_stable, media_island_view_scoped,
    parse_alt_with_size_spec, resolve_image_layout_box, rewrite_image_source_width,
    slice_may_contain_media, standalone_media_from_leaf,
};
#[cfg(test)]
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use media::{media_island_view, media_island_view_interactive};
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use mermaid::MermaidStatus;
#[allow(unused_imports)]
pub(crate) use mermaid::{
    MAX_MERMAID_CACHE_BYTES, MAX_SOURCE_BYTES as MAX_MERMAID_SOURCE_BYTES, MermaidStore,
    MermaidZoomMap, is_mermaid_language, render_mermaid_svg,
};
#[allow(unused_imports)]
pub(crate) use table::{
    ActiveCellDisplay, TableActionItem, TableApplyError, TableCallbacks, TableMathContext,
    TableMediaContext, TableMenuState, TableModel, TablePresentationContext, apply_table_op_at,
    enter_table_cell, mount_active_table_menu_overlay, navigate_table, table_action_items,
    table_island_view_with_edit,
};
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use table::{apply_table_op, table_island_view, table_island_view_configured};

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
    /// Asynchronous `rune-highlights` fenced-code syntax highlight cache.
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
            highlight: HighlightStore::with_budget(&budget),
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
        Self {
            math,
            mermaid: MermaidStore::with_budget(&budget),
            highlight: HighlightStore::with_budget(&budget),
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
            let current = self.highlight.resident_bytes();
            let target = current.saturating_sub(remaining_excess);
            let evicted = self.highlight.trim_to_bytes(target);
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
        self.media.trim_idle_capacity();
    }
}

std::thread_local! {
    /// Active UI-thread weak references to live [`RichIslandHub`] stores trimmed
    /// when Rune invokes `register_thread_rest_hook`.
    static REST_HUBS: std::cell::RefCell<Vec<std::sync::Weak<RichIslandHub>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn on_rune_thread_rest() {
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

#[cfg(test)]
mod tests;
