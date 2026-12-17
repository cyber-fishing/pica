//! Discovery-time `[state_graph]` SCC/permission enforcement and runtime `G6`
//! transition tracing for [`ExternalPluginRuntime`] (`#563`).

use pica_settings::{DiscoveredExternalPlugin, ExternalPluginLoadIssue};
#[cfg(test)]
use pica_workbench::state_graph::TransitionTrace;
use pica_workbench::state_graph::plugin_graph::{
    PluginLifecycleNode, record_plugin_transition, validate_plugin_manifest_graph,
};
use pica_workbench::state_graph::{StoreAccess, StoreId, StoreOp};

use super::ExternalPluginRuntime;

impl ExternalPluginRuntime {
    /// Validates a discovered plugin's `[state_graph]` contract (Tarjan SCC = 1,
    /// store-to-permission alignment, slot checks, and high-risk approval gate)
    /// BEFORE registering it into the runtime.
    ///
    /// Invalid plugins are rejected fail-closed into `discovery_issues` and
    /// recorded in `graph_trace` with zero VM memory allocated.
    pub(super) fn validate_and_register(
        &mut self,
        discovered: DiscoveredExternalPlugin,
        enabled: bool,
    ) -> bool {
        if let Err(violations) = validate_plugin_manifest_graph(&discovered.manifest) {
            let reason = violations
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ");
            let id = discovered.manifest.id.clone();
            self.record_g6(
                &id,
                PluginLifecycleNode::Disabled,
                "enable_plugin",
                PluginLifecycleNode::Disabled,
                Vec::new(),
                Some(reason.clone()),
            );
            self.discovery_issues.push(ExternalPluginLoadIssue {
                path: discovered.manifest_path,
                source: discovered.source,
                reason: format!("state_graph contract rejected '{id}': {reason}"),
            });
            return false;
        }
        self.register_discovered(discovered, enabled);
        true
    }

    /// Records one `G6` lifecycle transition for `plugin_id` in the bounded trace ring.
    pub(super) fn record_g6(
        &mut self,
        plugin_id: &str,
        from: PluginLifecycleNode,
        action: &str,
        to: PluginLifecycleNode,
        effects: Vec<StoreOp>,
        explicit_denial: Option<String>,
    ) {
        let _ = record_plugin_transition(
            &mut self.graph_trace,
            plugin_id,
            from,
            action,
            to,
            effects,
            explicit_denial,
        );
    }

    /// Records a user `DecisionCard` approval or denial transition in `G6`.
    pub(crate) fn record_approval_decision(&mut self, plugin_id: &str, approved: bool) {
        if approved {
            self.record_g6(
                plugin_id,
                PluginLifecycleNode::AwaitingApproval,
                "approve_hash",
                PluginLifecycleNode::AwakeIdle,
                vec![StoreOp::new(StoreAccess::Write, StoreId::S6SettingsSession)],
                None,
            );
        } else {
            self.record_g6(
                plugin_id,
                PluginLifecycleNode::AwaitingApproval,
                "deny_or_cancel",
                PluginLifecycleNode::Dormant,
                Vec::new(),
                None,
            );
        }
    }

    /// Read-only access to the bounded plugin `G6` transition trace (bug triage & tests).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn graph_trace(&self) -> &TransitionTrace {
        &self.graph_trace
    }

    /// Discovery-time validation errors including rejected `[state_graph]` bundles.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn discovery_issues(&self) -> &[ExternalPluginLoadIssue] {
        &self.discovery_issues
    }
}
