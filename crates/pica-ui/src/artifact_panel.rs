//! Desktop `#425` Artifact revision history, virtualized diff, safe restore, and
//! re-review assignment panel for `pica-ui`.
//!
//! Backed directly by [`pica_workbench::review_engine::ArtifactHistoryService`]
//! reading `<workspace>/.pica-cache/artifacts/` (`ledger.json` + snapshots) and
//! rendered with [`crate::diff_ui::VirtualDiffState`] (`similar` + `El::virtual_rows`,
//! zero `rune_kit::diff::FileDiff::between`, zero `.backdrop_blur`).

#[path = "artifact_panel_view.rs"]
mod view_impl;

use std::path::PathBuf;

use pica_workbench::review_engine::{ArtifactHistoryService, ArtifactHistoryView, ArtifactSummary};
use rune::Waker;

use crate::async_slot::{TaskSlot, WakerSlot};
use crate::diff_ui::{DiffLayoutMode, VirtualDiffFile, VirtualDiffState};
use crate::i18n::tr_fmt;

pub(crate) use self::view_impl::view;

/// Root element key for the `#425` Artifact history & diff surface.
pub(crate) const ARTIFACT_PAGE_KEY: &str = "artifact-history-page";
/// Element key for the published artifact list column.
pub(crate) const ARTIFACT_LIST_KEY: &str = "artifact-list";
/// Element key for the virtualized diff viewport inside the Artifact detail pane.
pub(crate) const ARTIFACT_DIFF_KEY: &str = "artifact-diff-view";

/// Comparison target for the selected artifact revision diff.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ArtifactDiffCompareTarget {
    /// Diff the selected revision against its immediate predecessor (`v(K-1) -> vK`).
    #[default]
    PreviousRevision,
    /// Diff the selected revision against the current live file/buffer (`vK -> live`).
    LiveFile,
}

/// Interactive UI commands dispatched from [`view`] into [`ArtifactPanelState::handle_command`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ArtifactCommand {
    /// Reload the artifact ledger and active diff snapshot from disk.
    Refresh,
    /// Select a published artifact by ID.
    SelectArtifact(String),
    /// Select a historical revision number (`v1`, `v2`, ...) for the active artifact.
    SelectRevision(u32),
    /// Switch diff comparison target (`vs Previous` vs `vs Live file`).
    SetCompareTarget(ArtifactDiffCompareTarget),
    /// Switch virtual diff layout (`Unified` vs `Split`).
    SetDiffMode(DiffLayoutMode),
    /// Toggle soft line wrapping in the virtual diff viewer.
    ToggleDiffWrap,
    /// Restore the selected revision onto disk as a new monotonic `v(N+1)` revision.
    RestoreSelected,
    /// Queue the active artifact path into the desktop Agent Review surface for re-review.
    AssignRereview,
    /// Open the artifact's target Markdown file in the workbench editor.
    OpenTargetFile,
}

/// Host effects emitted by [`ArtifactPanelState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ArtifactAction {
    /// Open the artifact's workspace-relative Markdown path in the editor.
    OpenDocument(String),
    /// A prior revision was restored to disk as monotonic `next_version`.
    Restored {
        id: String,
        path: String,
        from_version: u32,
        next_version: u32,
        content: String,
    },
    /// Queue the artifact target path in the desktop Review Center and switch to it.
    AssignRereview {
        id: String,
        path: String,
        title: String,
        version: u32,
        content: String,
    },
    /// Informational or error toast notice.
    Notice(String),
}

struct ArtifactLoadOutput {
    summaries: Vec<ArtifactSummary>,
    history: Option<ArtifactHistoryView>,
    selected_id: Option<String>,
    selected_version: Option<u32>,
    compare_target: ArtifactDiffCompareTarget,
    diff_file: Option<VirtualDiffFile>,
    selected_content: Option<String>,
    error: Option<String>,
}

/// Stateful desktop panel for browsing, diffing, restoring, and queuing re-review
/// of `#425` published artifacts.
pub(crate) struct ArtifactPanelState {
    workspace_root: PathBuf,
    prefer_sync: bool,
    visible: bool,
    loaded_once: bool,
    pub(crate) summaries: Vec<ArtifactSummary>,
    pub(crate) history: Option<ArtifactHistoryView>,
    pub(crate) selected_id: Option<String>,
    pub(crate) selected_version: Option<u32>,
    pub(crate) compare_target: ArtifactDiffCompareTarget,
    selected_content: Option<String>,
    pub(crate) diff: VirtualDiffState,
    pub(super) error: Option<String>,
    waker: WakerSlot,
    load_slot: TaskSlot<ArtifactLoadOutput>,
}

impl ArtifactPanelState {
    /// Creates an artifact history panel bound to `workspace_root`.
    #[must_use]
    pub(crate) fn new(workspace_root: PathBuf, prefer_sync: bool) -> Self {
        let waker = WakerSlot::new();
        let load_slot = TaskSlot::with_waker(waker.clone());
        let mut diff = VirtualDiffState::default();
        diff.set_show_file_headers(false);
        Self {
            workspace_root,
            prefer_sync,
            visible: false,
            loaded_once: false,
            summaries: Vec::new(),
            history: None,
            selected_id: None,
            selected_version: None,
            compare_target: ArtifactDiffCompareTarget::PreviousRevision,
            selected_content: None,
            diff,
            error: None,
            waker,
            load_slot,
        }
    }

    /// Installs the Rune runtime waker for C-9-safe off-thread artifact loading.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker.install(waker.clone());
        self.diff.set_waker(waker);
    }

    /// Updates panel visibility and kicks off an initial refresh when shown.
    pub(crate) fn set_visible(&mut self, visible: bool, live_override: Option<String>) {
        let becoming_visible = visible && !self.visible;
        self.visible = visible;
        if becoming_visible || (visible && !self.loaded_once) {
            self.trigger_load(live_override);
        }
    }

    /// Whether an asynchronous ledger/diff load is currently in flight.
    #[must_use]
    pub(crate) fn is_loading(&self) -> bool {
        self.load_slot.is_running()
    }

    /// Workspace-relative Markdown target path of the currently selected artifact, if any.
    #[must_use]
    pub(crate) fn selected_target_path(&self) -> Option<&str> {
        self.history
            .as_ref()
            .map(|h| h.record.path.as_str())
            .or_else(|| {
                let id = self.selected_id.as_deref()?;
                self.summaries
                    .iter()
                    .find(|s| s.id == id)
                    .map(|s| s.path.as_str())
            })
    }

    /// Polls any completed off-thread artifact load without invoking wakers (Invariant C-9).
    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = self.diff.poll_background();
        if let Some(output) = self.load_slot.poll() {
            self.apply_load_output(output);
            changed = true;
        }
        changed
    }

    /// Executes an interactive [`ArtifactCommand`] and returns host actions.
    pub(crate) fn handle_command(
        &mut self,
        command: ArtifactCommand,
        live_override: Option<String>,
    ) -> Vec<ArtifactAction> {
        match command {
            ArtifactCommand::Refresh => self.trigger_load(live_override),
            ArtifactCommand::SelectArtifact(id) => {
                if self.selected_id.as_deref() != Some(id.as_str()) {
                    self.selected_id = Some(id);
                    self.selected_version = None;
                    self.trigger_load(live_override);
                }
            }
            ArtifactCommand::SelectRevision(ver) => {
                if self.selected_version != Some(ver) {
                    self.selected_version = Some(ver);
                    self.trigger_load(live_override);
                }
            }
            ArtifactCommand::SetCompareTarget(target) => {
                if self.compare_target != target {
                    self.compare_target = target;
                    self.trigger_load(live_override);
                }
            }
            ArtifactCommand::SetDiffMode(mode) => self.diff.set_mode(mode),
            ArtifactCommand::ToggleDiffWrap => self.diff.toggle_wrap(),
            ArtifactCommand::RestoreSelected => return self.restore_selected(),
            ArtifactCommand::AssignRereview => return self.assign_rereview(live_override),
            ArtifactCommand::OpenTargetFile => {
                return self
                    .selected_target_path()
                    .map(|p| ArtifactAction::OpenDocument(p.to_owned()))
                    .into_iter()
                    .collect();
            }
        }
        Vec::new()
    }

    fn restore_selected(&mut self) -> Vec<ArtifactAction> {
        let (Some(id), Some(version)) = (self.selected_id.clone(), self.selected_version) else {
            return Vec::new();
        };
        let service = ArtifactHistoryService::new(&self.workspace_root);
        match service.restore_revision_to_disk(&id, version) {
            Ok(result) => {
                let path = result.plan.target_path.as_str().to_owned();
                let next_version = result.updated_record.version;
                let content = result.plan.restored_content;
                self.selected_version = Some(next_version);
                self.error = None;
                self.trigger_load(Some(content.clone()));
                let notice = tr_fmt!(
                    "artifacts.restored_notice",
                    path => path.clone(),
                    from => version,
                    to => next_version
                );
                vec![
                    ArtifactAction::Restored {
                        id,
                        path,
                        from_version: version,
                        next_version,
                        content,
                    },
                    ArtifactAction::Notice(notice),
                ]
            }
            Err(err) => {
                let msg = err.to_string();
                self.error = Some(msg.clone());
                vec![ArtifactAction::Notice(msg)]
            }
        }
    }

    fn assign_rereview(&self, live_override: Option<String>) -> Vec<ArtifactAction> {
        let Some(history) = &self.history else {
            return Vec::new();
        };
        let path = history.record.path.clone();
        let version = self.selected_version.unwrap_or(history.record.version);
        let content = live_override
            .or_else(|| std::fs::read_to_string(self.workspace_root.join(&path)).ok())
            .or_else(|| self.selected_content.clone())
            .unwrap_or_default();
        vec![ArtifactAction::AssignRereview {
            id: history.record.id.clone(),
            path,
            title: history.record.title.clone(),
            version,
            content,
        }]
    }

    fn trigger_load(&mut self, live_override: Option<String>) {
        let (root, req_id, req_ver, target) = (
            self.workspace_root.clone(),
            self.selected_id.clone(),
            self.selected_version,
            self.compare_target,
        );
        if self.prefer_sync || cfg!(test) || rune::is_headless() {
            let output = load_artifact_snapshot(root, req_id, req_ver, target, live_override);
            self.apply_load_output(output);
        } else {
            self.load_slot.spawn("pica-artifacts-load", move || {
                load_artifact_snapshot(root, req_id, req_ver, target, live_override)
            });
        }
    }

    fn apply_load_output(&mut self, output: ArtifactLoadOutput) {
        self.loaded_once = true;
        self.summaries = output.summaries;
        self.history = output.history;
        self.selected_id = output.selected_id;
        self.selected_version = output.selected_version;
        self.compare_target = output.compare_target;
        self.selected_content = output.selected_content;
        self.error = output.error;
        self.diff.set_files(output.diff_file.into_iter().collect());
    }
}

fn load_artifact_snapshot(
    workspace_root: PathBuf,
    requested_id: Option<String>,
    requested_version: Option<u32>,
    compare_target: ArtifactDiffCompareTarget,
    live_override: Option<String>,
) -> ArtifactLoadOutput {
    let mut out = ArtifactLoadOutput {
        summaries: Vec::new(),
        history: None,
        selected_id: None,
        selected_version: None,
        compare_target,
        diff_file: None,
        selected_content: None,
        error: None,
    };
    let service = ArtifactHistoryService::new(&workspace_root);
    let summaries = match service.list_artifacts() {
        Ok(list) => list,
        Err(err) => {
            out.error = Some(err.to_string());
            return out;
        }
    };
    let selected_id = requested_id
        .filter(|id| summaries.iter().any(|s| s.id == *id))
        .or_else(|| summaries.first().map(|s| s.id.clone()));
    out.summaries = summaries;
    let Some(id) = selected_id else {
        return out;
    };
    out.selected_id = Some(id.clone());
    let history = match service.inspect_history(&id) {
        Ok(h) => h,
        Err(err) => {
            out.error = Some(err.to_string());
            return out;
        }
    };
    let selected_version = requested_version
        .filter(|v| {
            history
                .revisions_newest_first
                .iter()
                .any(|r| r.version == *v)
        })
        .or_else(|| history.revisions_newest_first.first().map(|r| r.version));
    let Some(version) = selected_version else {
        out.history = Some(history);
        return out;
    };
    out.selected_version = Some(version);
    let selected_content = match service.read_revision(&id, version) {
        Ok(detail) => detail.content,
        Err(err) => {
            out.history = Some(history);
            out.error = Some(err.to_string());
            return out;
        }
    };
    let (before, after) = match compare_target {
        ArtifactDiffCompareTarget::PreviousRevision => {
            let prev = history
                .revisions_newest_first
                .iter()
                .find(|r| r.version < version)
                .and_then(|r| service.read_revision(&id, r.version).ok())
                .map(|d| d.content)
                .unwrap_or_default();
            (prev, selected_content.clone())
        }
        ArtifactDiffCompareTarget::LiveFile => {
            let live = live_override
                .or_else(|| std::fs::read_to_string(workspace_root.join(&history.record.path)).ok())
                .unwrap_or_default();
            (selected_content.clone(), live)
        }
    };
    out.diff_file = (before != after)
        .then(|| VirtualDiffFile::from_texts(history.record.path.clone(), &before, &after, 3));
    out.selected_content = Some(selected_content);
    out.history = Some(history);
    out
}
