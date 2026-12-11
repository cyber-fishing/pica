//! Headless review intelligence and `#425` Artifact history/diff service (Issue #505).
//!
//! Provides UI-framework-free review primitives shared across desktop and headless hosts:
//! - [`risk`]: Risk-first workspace path classification and deterministic queue sorting.
//! - [`verdicts`]: Revision-pinned verdicts that automatically invalidate on content change.
//! - [`viewport_read`]: Scroll-proven viewport-read coverage tracking with auto-reset.
//! - [`attribution`]: Agent identity normalization (`TaskActor`) and collision banner summaries.
//! - [`artifacts`]: `#425` Artifact revision history, arbitrary-pair diffing, and safe restore
//!   backed directly by [`pica_workspace::ArtifactStore`].

mod artifact_diff;
/// `#425` Artifact revision history, arbitrary-pair diffing, and safe restore service.
pub mod artifacts;
/// Agent identity normalization and multi-agent collision banner formatting.
pub mod attribution;
/// Risk-first file classification and deterministic review queue sorting.
pub mod risk;
mod verdict_json;
/// Revision-pinned review verdicts with automatic content-change invalidation.
pub mod verdicts;
/// Scroll-proven viewport-read coverage tracking.
pub mod viewport_read;

pub use artifacts::{
    ArtifactDiffLine, ArtifactDiffLineKind, ArtifactDiffReport, ArtifactHistoryService,
    ArtifactHistoryView, ArtifactRestorePlan, ArtifactRestoreResult, ArtifactRevisionDetail,
    ArtifactServiceError, ArtifactSummary,
};
pub use attribution::{
    AgentAttribution, AgentSourceKind, CollisionAlertSummary, CollisionScope,
    detect_workspace_collisions, summarize_collision_for_doc, summarize_collision_warnings,
};
pub use risk::{
    ReviewQueueItem, ReviewSortKey, RiskAssessment, RiskLevel, RiskReason, classify_path,
    classify_paths, compare_review_sort_keys, normalize_workspace_path, sort_review_queue,
    sort_review_queue_by,
};
pub use verdicts::{
    EffectiveVerdict, ReviewVerdict, VERDICT_STORE_SCHEMA_VERSION, VerdictInvalidation, VerdictPin,
    VerdictRecord, VerdictStore, VerdictStoreError, content_fingerprint, fingerprint_bytes,
};
pub use viewport_read::{ViewportReadProgress, ViewportReadStore, ViewportReadTracker};
