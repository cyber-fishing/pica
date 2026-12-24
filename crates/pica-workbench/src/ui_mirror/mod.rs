//! Pure-Rust Backend Canonical UI Mirror (`pica-workbench::ui_mirror`, #598 M2.1).
//!
//! Zero Rune dependency. Models Pica's 8 fixed [`SurfaceRegion`]s, interactive
//! [`ControlSpec`] descriptors, [`DuplicatePolicy`] governance, Fitts's Law
//! [`click_depth`](ControlSpec::click_depth) priors, and business-path tags as
//! one canonical source of truth driving:
//! - `docs/ui-action-matrix.zh-CN.md` (auto-generated & CI zero-drift verified),
//! - `layout_audit` `H7` / `H8` / `H9` reconciliation & Fitts reachability scoring,
//! - L6 Dual-Route Differential Simulation (Mirror vs Real Rune clicks),
//! - Milestone 3 Agent Visual Co-Pilot (`pica ui targets` / `spotlight` / `act`).

mod catalog;
mod matrix;

pub use self::catalog::CANONICAL_UI_MIRROR;
pub use self::matrix::{
    MirrorDuplicateConflict, audit_mirror_duplicates, render_ui_action_matrix_markdown,
};

/// One of the 8 fixed workbench surface regions defined in `#598`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SurfaceRegion {
    /// Window titlebar (left navigation controls, centered tabs/title, right inspector toggles).
    Titlebar,
    /// Document and singleton tool tab strip (`×` is the sole close authority for tabs).
    TabStrip,
    /// Narrow 42px left activity rail (`Files`, `Search`, `Publish`, `Artifacts`, `Studio`, `Settings`).
    ActivityBar,
    /// Collapsible left sidebar (`Files`, `Search`, `Publish`, `Inbox`).
    LeftSidebar,
    /// Primary content canvas (`Document`, `FolderBrowser`, `PDF`, `Resource`, `Tasks`, `Problems`, `Review`, `Artifacts`).
    MainCanvas,
    /// Collapsible right inspector (`Actions`, `Outline`, `Comments`, `PluginPanel`).
    RightInspector,
    /// Bottom status bar (read-only indicators + single-entry jump triggers).
    StatusBar,
    /// Transient overlays, spotlights, command palette, quick open, and modals.
    ActiveOverlay,
}

impl SurfaceRegion {
    /// All 8 regions in canonical reading order.
    pub const ALL: [Self; 8] = [
        Self::Titlebar,
        Self::TabStrip,
        Self::ActivityBar,
        Self::LeftSidebar,
        Self::MainCanvas,
        Self::RightInspector,
        Self::StatusBar,
        Self::ActiveOverlay,
    ];

    /// Stable machine-readable snake_case slug.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Titlebar => "titlebar",
            Self::TabStrip => "tab_strip",
            Self::ActivityBar => "activity_bar",
            Self::LeftSidebar => "left_sidebar",
            Self::MainCanvas => "main_canvas",
            Self::RightInspector => "right_inspector",
            Self::StatusBar => "status_bar",
            Self::ActiveOverlay => "active_overlay",
        }
    }

    /// Human-readable Chinese + English label for generated documentation.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Titlebar => "1. Titlebar（顶部标题栏）",
            Self::TabStrip => "2. TabStrip（标签栏）",
            Self::ActivityBar => "3. ActivityBar（左侧活动轨）",
            Self::LeftSidebar => "4. LeftSidebar（左侧边栏）",
            Self::MainCanvas => "5. MainCanvas（主舞台画布）",
            Self::RightInspector => "6. RightInspector（右侧检视栏）",
            Self::StatusBar => "7. StatusBar（底部状态栏）",
            Self::ActiveOverlay => "8. ActiveOverlay（浮层与弹窗）",
        }
    }

    /// Recommended resident primary control budget cap for this region (`H8`).
    #[must_use]
    pub const fn control_budget(self) -> usize {
        match self {
            Self::Titlebar => 8,
            Self::TabStrip => 6,
            Self::ActivityBar => 7,
            Self::LeftSidebar => 6,
            Self::MainCanvas => 10,
            Self::RightInspector => 6,
            Self::StatusBar => 8,
            Self::ActiveOverlay => 6,
        }
    }
}

/// Logical object targeted by an interactive control.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetScope {
    /// Whole application window.
    Window,
    /// Currently active document or tool tab.
    ActiveTab,
    /// Active Markdown document buffer.
    ActiveDocument,
    /// Left collapsible sidebar rail.
    LeftSidebar,
    /// Right collapsible inspector rail.
    RightInspector,
    /// Active modal, spotlight, or popover overlay.
    ActiveOverlay,
    /// Background task center page.
    TaskCenter,
    /// Workspace diagnostics / problems page.
    ProblemsPanel,
    /// Unified Agent inline review surface.
    ReviewFlow,
}

impl TargetScope {
    /// Stable snake_case identifier.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Window => "window",
            Self::ActiveTab => "active_tab",
            Self::ActiveDocument => "active_document",
            Self::LeftSidebar => "left_sidebar",
            Self::RightInspector => "right_inspector",
            Self::ActiveOverlay => "active_overlay",
            Self::TaskCenter => "task_center",
            Self::ProblemsPanel => "problems_panel",
            Self::ReviewFlow => "review_flow",
        }
    }
}

/// Core 80/20 business path classification for de-identified telemetry (#598 M2.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BusinessPathId {
    /// Opening workspaces, documents, tabs, and switching surfaces.
    OpenAndNavigate,
    /// Writing, editing, saving, and formatting Markdown.
    WriteAndFormat,
    /// Folding sections/blocks, source line refs, and reading bookmarks.
    FoldAndBookmark,
    /// Quick Open, full-text search, command palette, and side-by-side compare.
    UnifiedSearch,
    /// Reviewing Agent edits, comments, and visual Co-Pilot guidance.
    ReviewAgentChanges,
    /// Document export and static site publishing.
    ExportAndPublish,
    /// Syntax Studio rules, typography, and settings preferences.
    CustomizeSyntax,
    /// Background tasks and workspace diagnostic health checks.
    ManageTasksAndHealth,
}

impl BusinessPathId {
    /// Stable snake_case identifier.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::OpenAndNavigate => "open_and_navigate",
            Self::WriteAndFormat => "write_and_format",
            Self::FoldAndBookmark => "fold_and_bookmark",
            Self::UnifiedSearch => "unified_search",
            Self::ReviewAgentChanges => "review_agent_changes",
            Self::ExportAndPublish => "export_and_publish",
            Self::CustomizeSyntax => "customize_syntax",
            Self::ManageTasksAndHealth => "manage_tasks_and_health",
        }
    }
}

/// Whether multiple controls may bind the same `(action_id, scope)` simultaneously.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DuplicatePolicy {
    /// Strictly unique on screen; same-frame duplicates fail `H7`.
    Forbidden,
    /// Explicitly exempted multi-entry alias with documented UX rationale.
    IntentionalAlias(&'static str),
}

/// Window session modes where a control can appear.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirrorModeMask {
    /// Available across Workspace, SingleFile, and QuickNote windows.
    All,
    /// Available only in full Workspace mode.
    WorkspaceOnly,
    /// Available only when an active document is open.
    DocumentOnly,
}

impl MirrorModeMask {
    /// Human-readable mode summary.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "Workspace / SingleFile / QuickNote",
            Self::WorkspaceOnly => "Workspace",
            Self::DocumentOnly => "Document Active",
        }
    }
}

/// Canonical backend descriptor for one interactive UI control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlSpec {
    /// Stable Rune element key (or key prefix ending with `-` for per-item controls).
    pub key: &'static str,
    /// Canonical semantic action identifier (aligned with `actions.rs`).
    pub action_id: &'static str,
    /// Short English label for CLI / Agent targeting.
    pub label_en: &'static str,
    /// Short Chinese label for generated documentation.
    pub label_zh: &'static str,
    /// Target object scope.
    pub scope: TargetScope,
    /// Owning workbench surface region.
    pub region: SurfaceRegion,
    /// Core business path for 80/20 telemetry.
    pub business_path: BusinessPathId,
    /// Same-frame duplicate policy.
    pub duplicate_policy: DuplicatePolicy,
    /// Interaction click depth (`0` = always visible, `1` = one click, `2+` = nested).
    pub click_depth: u8,
    /// Session modes where this control is eligible.
    pub modes: MirrorModeMask,
}

/// Looks up a mirrored control by exact key or prefix match.
#[must_use]
pub fn lookup_control_by_key(key: &str) -> Option<&'static ControlSpec> {
    CANONICAL_UI_MIRROR.iter().find(|c| {
        if c.key.ends_with('-') {
            key.starts_with(c.key)
        } else {
            c.key == key
        }
    })
}

/// Looks up a mirrored control by canonical `action_id`.
#[must_use]
pub fn lookup_control_by_action(action_id: &str) -> Option<&'static ControlSpec> {
    CANONICAL_UI_MIRROR
        .iter()
        .find(|c| c.action_id.eq_ignore_ascii_case(action_id))
}

/// Iterates all canonical controls assigned to `region`.
pub fn controls_for_region(region: SurfaceRegion) -> impl Iterator<Item = &'static ControlSpec> {
    CANONICAL_UI_MIRROR
        .iter()
        .filter(move |c| c.region == region)
}
