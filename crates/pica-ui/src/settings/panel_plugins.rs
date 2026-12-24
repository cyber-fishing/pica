//! Plugin doctor caching, technical-details disclosure, and Layer 1 sandbox UI
//! button action dispatch for [`SettingsPanel`].

use super::panel::SettingsPanel;

impl SettingsPanel {
    /// Dispatches a real interactive [`PluginUiNode::Button`] click into the
    /// Layer 1 sandbox plugin host and announces user-visible status feedback.
    pub(crate) fn trigger_sandbox_ui_button(
        &mut self,
        plugin_id: &str,
        action: &str,
        tx: &mut rune::Tx,
    ) {
        let snapshot = pica_workbench::plugin_host::DocumentSnapshot::new(
            "settings-preview.md",
            pica_buffer::Revision::default(),
            "",
        );
        match self.plugin_host.invoke(
            plugin_id,
            pica_workbench::plugin_host::PluginRequest::Action {
                action: action.to_owned(),
                snapshot,
            },
        ) {
            Ok(_) => {
                let msg = crate::i18n::tr_fmt!(
                    "plugins_runtime.plugin_button_triggered",
                    action => action;
                    "Plugin action invoked"
                );
                self.error = None;
                self.status = Some(msg.clone());
                tx.announce(msg, rune::LiveRegion::Polite);
            }
            Err(err) => {
                let msg = err.to_string();
                self.reject(msg.clone());
                tx.announce(msg, rune::LiveRegion::Assertive);
            }
        }
    }

    /// Whether technical details (raw permission IDs, paths, hashes) are expanded
    /// for external plugin `id` in Settings → Plugins.
    #[must_use]
    pub(crate) fn is_plugin_tech_expanded(&self, id: &str) -> bool {
        self.expanded_plugin_tech.contains(id)
    }

    /// Toggles technical details disclosure for external plugin `id`.
    pub(crate) fn toggle_plugin_tech_expanded(&mut self, id: &str) {
        if !self.expanded_plugin_tech.remove(id) {
            self.expanded_plugin_tech.insert(id.to_owned());
        }
    }

    /// Refreshes the cached single-source [`PluginDoctorReport`] shared with
    /// `pica plugins doctor --json` (using non-blocking cached runtime status).
    pub(crate) fn refresh_plugin_doctor(
        &mut self,
        config_dir: Option<&std::path::Path>,
        workspace_root: Option<&std::path::Path>,
    ) {
        let approval_path = config_dir.map_or_else(
            || pica_settings::user_data_dir().join("plugin-approvals.json"),
            |dir| dir.join("plugin-approvals.json"),
        );
        let approvals = if cfg!(test) && config_dir.is_none() {
            pica_workbench::plugin_security::PluginApprovalStore::in_memory()
        } else {
            pica_workbench::plugin_security::PluginApprovalStore::load(&approval_path)
                .unwrap_or_else(|_| {
                    pica_workbench::plugin_security::PluginApprovalStore::in_memory()
                })
        };
        let mut live = pica_workbench::plugin_doctor::LiveRuntimeSnapshot::default();
        if let super::forms::ExportHealthState::Checked(status) = &self.export_health {
            live.export_runtime_status = Some(status.clone());
        }
        for summary in self.plugin_host.summaries() {
            live.metrics.insert(summary.manifest.id, summary.metrics);
        }
        let report = pica_workbench::plugin_doctor::run_plugin_doctor(
            &self.draft.plugins,
            config_dir,
            workspace_root,
            &approvals,
            &live,
            crate::i18n::current_locale(),
        );
        self.plugin_doctor_cache = Some(report);
    }

    /// Cached plugin doctor report for read-only rendering in `view()`.
    #[must_use]
    pub(crate) fn plugin_doctor_report(
        &self,
    ) -> Option<&pica_workbench::plugin_doctor::PluginDoctorReport> {
        self.plugin_doctor_cache.as_ref()
    }
}
