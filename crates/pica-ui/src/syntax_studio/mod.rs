//! Independent Syntax Studio combining built-in Markdown syntax styles
//! (`[styles.*]` in `settings.toml`) and custom syntax rules (`[custom_syntax]`
//! in `settings.toml` and workspace `.pica-syntax.toml`) over one canonical
//! Visual / File (TOML) draft.
//!
//! Zero second parser or schema: Visual and File modes serialize/validate
//! strictly through `pica_settings` and `pica_markdown::custom_syntax`.

mod draft;
mod draft_ops;
mod inspector;
mod inspector_builtin;
mod inspector_custom;
mod inspector_custom_block;
mod library;
mod model;
mod preview;
mod preview_blocks;
mod view;

#[cfg(test)]
#[path = "../syntax_studio_tests.rs"]
mod tests;

pub(crate) use self::draft::SyntaxStudioState;
#[cfg(test)]
pub(crate) use self::model::{
    CustomBlockPreset, GlobalSyntaxFileDoc, RuleProvenance, StudioNarrowTab, StudioViewMode,
};
pub(crate) use self::model::{
    PendingStudioGuard, StudioLaunchTarget, StudioPreviewSource, StudioScope, StudioSelection,
    save_workspace_rules_atomic,
};
pub(crate) use self::view::{
    StudioDispatch, StudioHostAction, StudioViewConfig, preview_width, view,
};

/// Minimum Studio surface width (points) for the 3-column wide layout; below
/// this threshold the Studio switches cleanly to tabbed sections without losing
/// selection, draft, scope, or preview state.
pub(crate) const WIDE_STUDIO_MIN_WIDTH: f32 = 900.0;

/// Stable root key of the independent Syntax Studio surface.
pub(crate) const STUDIO_ROOT_KEY: &str = "syntax-studio-root";
/// Stable key for the Global / Workspace scope `SegmentedControl`.
pub(crate) const STUDIO_SCOPE_KEY: &str = "syntax-studio-scope";
/// Stable key for the disabled Workspace scope explanation badge.
pub(crate) const STUDIO_WORKSPACE_DISABLED_KEY: &str = "syntax-studio-workspace-disabled-reason";
/// Stable key for the Visual / File mode `SegmentedControl`.
pub(crate) const STUDIO_MODE_KEY: &str = "syntax-studio-view-mode";
/// Stable key for the responsive narrow-mode `Preview / Library / Inspector` tabs.
pub(crate) const STUDIO_NARROW_TABS_KEY: &str = "syntax-studio-narrow-tabs";
/// Stable key for the primary Save button.
pub(crate) const STUDIO_SAVE_KEY: &str = "syntax-studio-save";
/// Stable key for the Cancel / Revert button.
pub(crate) const STUDIO_CANCEL_KEY: &str = "syntax-studio-cancel";
/// Stable key for the Close button.
pub(crate) const STUDIO_CLOSE_KEY: &str = "syntax-studio-close";
/// Stable key for the File (TOML) config draft editor (`rune::TextEdit`).
pub(crate) const STUDIO_FILE_EDITOR_KEY: &str = "syntax-studio-file-editor";
/// Stable key for the inline File (TOML) / validation error alert.
pub(crate) const STUDIO_FILE_ERROR_KEY: &str = "syntax-studio-file-error";
/// Stable key for the unsaved-changes scope-switch / close guard banner.
pub(crate) const STUDIO_GUARD_KEY: &str = "syntax-studio-unsaved-guard";
/// Stable key for "Save & Continue" inside the unsaved-changes guard.
pub(crate) const STUDIO_GUARD_SAVE_KEY: &str = "syntax-studio-guard-save";
/// Stable key for "Discard & Continue" inside the unsaved-changes guard.
pub(crate) const STUDIO_GUARD_DISCARD_KEY: &str = "syntax-studio-guard-discard";
/// Stable key for "Stay" / Cancel inside the unsaved-changes guard.
pub(crate) const STUDIO_GUARD_CANCEL_KEY: &str = "syntax-studio-guard-cancel";
/// Stable key for the spacious center-left live preview column.
pub(crate) const STUDIO_PREVIEW_COL_KEY: &str = "syntax-studio-preview-col";
/// Stable key for the right-1 Syntax Library column.
pub(crate) const STUDIO_LIBRARY_COL_KEY: &str = "syntax-studio-library-col";
/// Stable key for the right-2 Current Item Inspector column.
pub(crate) const STUDIO_INSPECTOR_COL_KEY: &str = "syntax-studio-inspector-col";
/// Stable keys for `+` custom rule preset creation actions.
pub(crate) const STUDIO_ADD_INLINE_KEY: &str = "syntax-studio-add-inline";
pub(crate) const STUDIO_ADD_FOLD_KEY: &str = "syntax-studio-add-fold";
pub(crate) const STUDIO_ADD_CARD_KEY: &str = "syntax-studio-add-card";
pub(crate) const STUDIO_ADD_COLUMNS_KEY: &str = "syntax-studio-add-columns";
/// Stable key for the Studio status / error banner.
pub(crate) const STUDIO_STATUS_KEY: &str = "syntax-studio-status";
/// Stable key for the Conflict & Safety Checker summary banner.
pub(crate) const STUDIO_CHECKER_KEY: &str = "syntax-studio-checker";
/// Stable key for switching preview between Sample Showcase and Current Open Note.
pub(crate) const STUDIO_PREVIEW_SOURCE_KEY: &str = "syntax-studio-preview-source";
