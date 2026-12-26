//! Lightweight stub for `ExternalPluginRuntime` when `script-plugins` is disabled.

use std::path::Path;

use pica_settings::{
    ExternalPluginLoadIssue, ExternalPluginSource, PluginSettings, discover_external_plugins,
};
use pica_workbench::plugin_security::PluginApprovalStore;
use pica_workbench::state_graph::TransitionTrace;
use pica_workbench::state_graph::g2_runtime::HostWriteContext;
use pica_workspace::{DocumentId, WorkspaceSession};
use rune::{El, Tx, col};

use crate::theme::WorkbenchTheme;

const DISABLED_MSG: &str = "script plugin runtime is disabled in this build (rebuild with --features pica-ui/script-plugins)";

pub(crate) mod bridge {
    use std::path::PathBuf;

    use pica_editor::DocumentSession;

    /// Minimal snapshot placeholder matching the `script-plugins` API surface.
    #[derive(Clone, Debug, Default)]
    pub(crate) struct PanelSnapshotContext;

    impl PanelSnapshotContext {
        #[must_use]
        pub(crate) fn from_document(
            _path: &str,
            _doc: &DocumentSession,
            _has_selection: bool,
            _read_only: bool,
            _workspace_root: Option<PathBuf>,
        ) -> Self {
            Self
        }
    }
}

/// Minimal outcome type returned when `script-plugins` is disabled.
#[derive(Clone, Debug)]
pub(crate) struct ExternalCommandOutcome {
    pub(crate) committed_docs: Vec<String>,
}

/// Errors raised by the stub [`ExternalPluginRuntime`].
#[derive(Debug)]
pub(crate) enum ExternalPluginRuntimeError {
    ExecutionFailed { plugin_id: String, message: String },
}

impl std::fmt::Display for ExternalPluginRuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ExecutionFailed { plugin_id, message } => {
                write!(f, "external plugin '{plugin_id}' failed: {message}")
            }
        }
    }
}

/// Dormant-only stub keeping native plugins, `plugin.toml` discovery, and
/// approval persistence intact without linking `rune-psychoscript`.
pub(crate) struct ExternalPluginRuntime {
    approvals: PluginApprovalStore,
    graph_trace: TransitionTrace,
    discovery_issues: Vec<ExternalPluginLoadIssue>,
}

impl ExternalPluginRuntime {
    fn with_approvals(approvals: PluginApprovalStore) -> Self {
        Self {
            approvals,
            graph_trace: TransitionTrace::default(),
            discovery_issues: Vec::new(),
        }
    }

    #[must_use]
    pub(crate) fn new_persistent() -> Self {
        let path = pica_settings::user_data_dir().join("plugin-approvals.json");
        match PluginApprovalStore::load(&path) {
            Ok(approvals) => Self::with_approvals(approvals),
            Err(err) => {
                let mut rt = Self::with_approvals(PluginApprovalStore::in_memory());
                rt.discovery_issues.push(ExternalPluginLoadIssue {
                    path,
                    source: ExternalPluginSource::UserConfig,
                    reason: format!("corrupt plugin-approvals.json preserved untouched: {err}"),
                });
                rt
            }
        }
    }

    #[must_use]
    pub(crate) fn new_in_memory() -> Self {
        Self::with_approvals(PluginApprovalStore::in_memory())
    }

    pub(crate) fn approvals_mut(&mut self) -> &mut PluginApprovalStore {
        &mut self.approvals
    }

    pub(crate) fn record_approval_decision(&mut self, _plugin_id: &str, _approved: bool) {}

    #[must_use]
    pub(crate) fn graph_trace(&self) -> &TransitionTrace {
        &self.graph_trace
    }

    pub(crate) fn discover(
        &mut self,
        config_dir: Option<&Path>,
        workspace_root: Option<&Path>,
        _settings: &PluginSettings,
    ) {
        self.discovery_issues = discover_external_plugins(config_dir, workspace_root).issues;
    }

    #[must_use]
    pub(crate) fn active_vm_count(&self) -> usize {
        0
    }

    #[must_use]
    pub(crate) fn has_panel_plugins(&self) -> bool {
        false
    }

    #[must_use]
    pub(crate) fn active_panel_id(&self) -> Option<&str> {
        None
    }

    pub(crate) fn ensure_booted(
        &mut self,
        plugin_id: &str,
    ) -> Result<String, ExternalPluginRuntimeError> {
        Err(ExternalPluginRuntimeError::ExecutionFailed {
            plugin_id: plugin_id.to_owned(),
            message: DISABLED_MSG.to_owned(),
        })
    }

    pub(crate) fn reload_plugin(&mut self, _plugin_id: &str) -> Result<(), String> {
        Err(DISABLED_MSG.to_owned())
    }

    pub(crate) fn set_enabled(&mut self, _plugin_id: &str, _enabled: bool) -> bool {
        false
    }

    pub(crate) fn push_event(&self, _event_id: &str, _payload_json: &str) -> usize {
        0
    }

    pub(crate) fn sync_panel_snapshot(&mut self, _snapshot: bridge::PanelSnapshotContext) {}

    pub(crate) fn poll(&mut self, _now: f64, _tx: &mut Tx) -> bool {
        false
    }

    pub(crate) fn invoke_command_checked(
        &mut self,
        plugin_id: &str,
        _command_id: &str,
        _workspace: &mut WorkspaceSession,
        _active_doc: Option<DocumentId>,
        _dry_run: bool,
        _write_ctx: Option<HostWriteContext>,
    ) -> Result<ExternalCommandOutcome, ExternalPluginRuntimeError> {
        Err(ExternalPluginRuntimeError::ExecutionFailed {
            plugin_id: plugin_id.to_owned(),
            message: DISABLED_MSG.to_owned(),
        })
    }

    pub(crate) fn render_active_panel_readonly<S: 'static>(
        &self,
        _dark: bool,
        _theme: WorkbenchTheme,
        _on_reload: impl Fn(&mut S, &mut Tx) + 'static,
        _on_disable: impl Fn(&mut S, &mut Tx) + 'static,
    ) -> El {
        col()
    }
}
