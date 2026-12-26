//! Headless review intelligence and `#425` Artifact history/diff service (Issue #505).
//!
//! Provides UI-framework-free review primitives shared across desktop and headless hosts:
//! - [`attribution`]: Agent identity normalization (`TaskActor`) and collision banner summaries.
//! - [`artifacts`]: `#425` Artifact revision history, arbitrary-pair diffing, and safe restore
//!   backed directly by [`pica_workspace::ArtifactStore`].

mod artifact_diff;
/// `#425` Artifact revision history, arbitrary-pair diffing, and safe restore service.
pub mod artifacts;
/// Agent identity normalization and multi-agent collision banner formatting.
pub mod attribution;

pub use artifacts::{
    ArtifactDiffLine, ArtifactDiffLineKind, ArtifactDiffReport, ArtifactHistoryService,
    ArtifactHistoryView, ArtifactRestorePlan, ArtifactRestoreResult, ArtifactRevisionDetail,
    ArtifactServiceError, ArtifactSummary,
};
pub use attribution::{
    AgentAttribution, AgentSourceKind, CollisionAlertSummary, CollisionScope,
    detect_workspace_collisions, normalize_workspace_path, summarize_collision_for_doc,
    summarize_collision_warnings,
};
