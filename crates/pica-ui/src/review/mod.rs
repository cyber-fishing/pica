//! Agent Review Center (`agent_review` plugin) for `pica-ui`.
//!
//! Wraps [`pica_workbench::ReviewSession`], [`pica_workbench::PanelGate`], and
//! [`crate::diff_ui::VirtualDiffState`] to present pending Live-Attached MCP proposals
//! with a virtualized Unified/Split diff view (`similar` + `El::virtual_rows`, word/CJK-level
//! highlights). Document text always remains in `pica-buffer::Rope` /
//! `DocumentSession`; only the current bounded [`ProposalPreviewPage`] is held.

mod queue;
mod state;
mod types;
mod view;
mod view_detail;
mod view_widgets;

/// Root element key for the Agent Review Center page.
pub(crate) const REVIEW_PAGE_KEY: &str = "agent-review-page";
/// Element key for the pending proposal list column.
pub(crate) const REVIEW_LIST_KEY: &str = "agent-proposals";
/// Element key for the Rune `DiffView` inside the detail pane.
pub(crate) const REVIEW_DIFF_KEY: &str = "agent-review-diff";

#[allow(unused_imports)]
pub(crate) use self::state::ReviewState;
#[allow(unused_imports)]
pub(crate) use self::types::{
    QueuedRereviewItem, RenameUpdateSummary, ReviewAction, ReviewCommand, file_diffs_for_page,
    partial_rename_notice, skipped_rename_notice,
};
#[allow(unused_imports)]
pub(crate) use self::view::view;

#[cfg(test)]
#[allow(unused_imports)]
use {
    crate::agent_inline_review::collision_alert_for_doc,
    crate::diff_ui::{
        DiffLayoutMode, VirtualDiffFile, VirtualDiffState, diff_mode_toggle, diff_stat_badges,
        virtual_diff_view_tracked,
    },
    crate::i18n::{SIMPLIFIED_CHINESE, current_locale, tr, tr_fmt},
    crate::theme::WorkbenchTheme,
    crate::ui_kit::{button_base, icon_button, sunken_card},
    pica_buffer::BufferOffset,
    pica_export::CancelToken,
    pica_mcp::{
        AgentTouch, DecisionActor, ExportApprovalResult, McpError, McpServer, PreviewHunk,
        PreviewStatus, ProposalAction, ProposalId, ProposalManifest, ProposalOutcome,
        ProposalPreviewPage, ProposalState, ReviewDecision,
    },
    pica_workbench::review_engine::{
        AgentAttribution, CollisionAlertSummary, EffectiveVerdict, ReviewSortKey, ReviewVerdict,
        RiskAssessment, RiskLevel, RiskReason, VerdictPin, VerdictStore, ViewportReadProgress,
        ViewportReadStore, classify_path, classify_paths, content_fingerprint,
        normalize_workspace_path, sort_review_queue_by,
    },
    pica_workbench::{PanelGate, ReviewError, ReviewSession},
    rune::{El, ScrollSpec, Tx, Waker, col, el, icon, row, spacer, text},
    rune_kit::{
        Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, Loader, ScrollBar as _,
        glyphs,
    },
    std::collections::{HashMap, HashSet},
    std::ops::Range,
    std::rc::Rc,
    std::sync::mpsc::{self, Receiver, Sender},
};

#[cfg(test)]
#[path = "../review_tests.rs"]
mod tests;
