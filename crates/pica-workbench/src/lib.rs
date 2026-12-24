//! UI-framework-free application state and transitions for Pica workbench hosts.
//!
//! Desktop UI hosts own platform events, rendering and effect execution.
//! This crate owns product rules that must behave identically in every host.
//! It deliberately contains no window, text-rendering or UI executor types.

rust_i18n::i18n!("locales", fallback = "en");

/// Closed product-action metadata registry.
pub mod actions;
/// Single-document export state, options, and path checks.
pub mod export_model;
mod history;
/// Shared localization over `crates/pica-workbench/locales/ui.yml`.
pub mod i18n;
/// Keyboard chord parsing, validation, and user override resolution.
pub mod keybindings;
/// Safe external/workspace link resolution and PDF fragment parsing.
pub mod links;
/// Persistent structured workbench notices with generation guards.
pub mod notices;
/// Deferred derived-work gate for hidden sidebar panels.
pub mod panel_gate;
/// Single-source plugin contract metadata, budget constants, and `__guide()` helpers.
pub mod plugin_contract;
/// Single-source plugin health diagnostics and capability summaries shared by UI and CLI.
pub mod plugin_doctor;
/// Layer 1 isolated background sandbox plugin host, backend trait, native UI protocol, and examples.
pub mod plugin_host;
mod plugin_json;
/// Layer 0 declarative TOML extension pack loader, action execution engine, and registry.
pub mod plugin_packs;
/// Manifest vs user approval store, SHA-256 content-hash trust gate, and `{{secret:name}}` proxy.
pub mod plugin_security;
/// Official bundled plugin catalog and activation gating.
pub mod plugins;
/// 1-based scalar line and column position calculation.
pub mod position;
/// Double-press quit confirmation guard.
pub mod quit;
/// Byte-budgeted single-flight LRU cache for async sub-renderers.
pub mod render_queue;
mod review;
/// Headless review intelligence: risk-first queue sorting, revision-pinned verdicts,
/// viewport-read coverage tracking, agent attribution, and `#425` artifact history/diff.
pub mod review_engine;
/// Session tab restoration budget distribution.
pub mod session_cap;
/// Static-site document visibility tree model.
pub mod site_visibility;
/// Compact offline English lexicon and persistent user custom dictionary.
pub mod spell_dict;
/// Pure-Rust offline English spelling and deterministic grammar linter over CST prose spans.
pub mod spell_grammar;
/// Debounced off-thread spell & grammar worker with `(doc_id, revision)` fencing.
pub mod spell_worker;
/// Strongly-connected state-node graph kernel (`G1`–`G6`), `G2` overlay runtime,
/// Tarjan SCC verifier, and plugin graph compliance validator.
pub mod state_graph;
mod tabs;
/// Task lifecycle state shared by UI hosts.
pub mod tasks;
/// Pure-Rust Backend Canonical UI Mirror (`State × 8 SurfaceRegion -> ControlSpec`, #598).
pub mod ui_mirror;
mod workspace;

pub use history::{CLOSED_CAP, ClosedStack, HISTORY_CAP, History, Place};
pub use notices::{NoticeCollection, NoticeDraft, NoticeEntry, NoticeKind, NoticeSeverity};
pub use panel_gate::{PanelGate, Pending};
pub use position::{LineColumn, line_column};
pub use quit::{QuitAttempt, QuitConfirmation, QuitDecision, QuitInput};
pub use review::{ReviewError, ReviewSession};
pub use review_engine::{
    AgentAttribution, AgentSourceKind, ArtifactDiffLine, ArtifactDiffLineKind, ArtifactDiffReport,
    ArtifactHistoryService, ArtifactHistoryView, ArtifactRestorePlan, ArtifactRestoreResult,
    ArtifactRevisionDetail, ArtifactServiceError, ArtifactSummary, CollisionAlertSummary,
    CollisionScope, EffectiveVerdict, ReviewQueueItem, ReviewSortKey, ReviewVerdict,
    RiskAssessment, RiskLevel, RiskReason, VERDICT_STORE_SCHEMA_VERSION, VerdictInvalidation,
    VerdictPin, VerdictRecord, VerdictStore, VerdictStoreError, ViewportReadProgress,
    ViewportReadStore, ViewportReadTracker, classify_path, classify_paths,
    compare_review_sort_keys, content_fingerprint, detect_workspace_collisions, fingerprint_bytes,
    normalize_workspace_path, sort_review_queue, sort_review_queue_by, summarize_collision_for_doc,
    summarize_collision_warnings,
};
pub use session_cap::{MAX_RESTORED_TABS, tabs_to_restore};
pub use spell_dict::{EnglishLexicon, MAX_USER_DICT_WORD_BYTES, UserDictionary};
pub use spell_grammar::{SpellDiagKind, SpellDiagSource, SpellDiagnostic, check_prose_span};
pub use spell_worker::{
    DEFAULT_SPELL_DEBOUNCE, PlannedBlockPayload, SpellCheckRequest, SpellCheckResult, SpellWorker,
    build_request_from_plan, check_request_sync,
};
pub use tabs::TabStrip;
pub use workspace::{WorkspacePane, WorkspacePaneError};
