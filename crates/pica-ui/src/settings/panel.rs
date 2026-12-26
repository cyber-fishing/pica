use std::collections::BTreeMap;
use std::rc::Rc;

use pica_export::{ExportRuntime, RuntimeStatus};
use pica_lark::{CancelToken as LarkCancelToken, FeishuMarkdownCli, LarkEnv, LarkTransport as _};
use pica_settings::{Settings, SettingsError};
use pica_workbench::keybindings::KeyChord;
use pica_workbench::plugin_host::PluginHost;
use pica_workbench::plugin_packs::PackRegistry;
use rune::{ShortcutError, TextEdit, Waker};
use rune_kit::ShortcutRecorderState;

use crate::async_slot::{TaskSlot, WakerSlot};
use crate::i18n::tr_fmt;
use crate::keybindings::{KeybindingsHost, RebindError, SharedKeybindings};
use crate::plugins::PluginTransition;
use crate::settings_sections::SettingsSection;

use super::forms::{
    CoreSettingsForm, ExportHealthState, FeishuProbeState, PromptEditorForm, SettingsHostRequests,
    TypographyForm,
};
use super::panel_actions::build_recorders;
use super::session::SharedSettings;

/// One window's editable settings draft covering all visible Settings sections.
///
/// The draft starts from the committed settings. A draft edit is validated and
/// previewed through the shared session; Save persists it atomically and
/// Cancel (or [`Self::reload`]) restores the committed value and releases only
/// this panel's preview.
pub(crate) struct SettingsPanel {
    pub(super) owner: String,
    pub(super) session: SharedSettings,
    /// Whether this window currently shows the settings page.
    pub(super) open: bool,
    pub(crate) show_files: bool,
    pub(crate) show_media_first: bool,
    pub(crate) stats_maintenance: bool,
    pub(crate) stats_scope: bool,
    pub(crate) stats_time: bool,
    pub(crate) typography_preview_guides: bool,
    // Shared until the first edit. A save in another window is not a local edit.
    pub(super) baseline: Rc<Settings>,
    pub(super) draft: Rc<Settings>,
    pub(super) seen_revision: u64,
    pub(super) typography_form: Box<TypographyForm>,
    pub(super) core_form: Box<CoreSettingsForm>,
    pub(super) prompt_form: Box<PromptEditorForm>,
    pub(super) search: TextEdit,
    pub(super) active_section: SettingsSection,
    pub(super) keybindings: SharedKeybindings,
    pub(super) recorders: BTreeMap<String, ShortcutRecorderState>,
    pub(super) recorders_generation: u64,
    pub(super) pending_conflict: Option<(String, KeyChord, String)>,
    pub(super) expanded_plugin: Option<&'static str>,
    pub(super) expanded_plugin_tech: std::collections::BTreeSet<String>,
    pub(super) pack_registry: PackRegistry,
    pub(super) plugin_host: PluginHost,
    pub(super) plugin_doctor_cache: Option<pica_workbench::plugin_doctor::PluginDoctorReport>,
    // Runtime state can differ from the stored default, especially for sandbox workers.
    pub(super) preview_plugins: BTreeMap<String, bool>,
    pub(super) export_health: ExportHealthState,
    pub(super) updates: super::updates::Updates,
    pub(super) feishu_probe: FeishuProbeState,
    pub(super) feishu_probe_cancel: Option<LarkCancelToken>,
    pub(super) last_publish_summary: Option<String>,
    pub(super) usage_insights: crate::usage_stats::UsageInsightsSnapshot,
    pub(super) media_collect_keep_originals: bool,
    pub(super) spell_dict_words: Vec<String>,
    pub(super) requests: SettingsHostRequests,
    pub(super) waker: WakerSlot,
    pub(super) export_health_task: TaskSlot<RuntimeStatus>,
    pub(super) feishu_probe_task: TaskSlot<Result<String, String>>,
    pub(super) last_plugin_transition: Option<PluginTransition>,
    pub(super) error: Option<String>,
    pub(super) status: Option<String>,
}

impl SettingsPanel {
    /// Creates a draft for the Rune window key `owner`.
    #[cfg(test)]
    pub(crate) fn new(owner: impl Into<String>, session: SharedSettings) -> Self {
        let keybindings = if cfg!(test) {
            KeybindingsHost::shared_in_memory()
        } else {
            KeybindingsHost::shared_user()
        };
        Self::new_with_keybindings(owner, session, keybindings)
    }

    /// Creates a draft sharing a process-wide [`SharedKeybindings`] handle across all windows.
    pub(crate) fn new_with_keybindings(
        owner: impl Into<String>,
        session: SharedSettings,
        keybindings: SharedKeybindings,
    ) -> Self {
        let committed = Rc::new(session.borrow().settings().clone());
        let seen_revision = session.borrow().revision();
        let typography_form = Box::new(TypographyForm::from_settings(&committed.typography));
        let core_form = Box::new(CoreSettingsForm::from_settings(&committed));
        let prompt_form = Box::new(PromptEditorForm::from_prompts(&committed.ai_prompts));
        let (recorders, recorders_generation) = {
            let kb = keybindings.borrow();
            (build_recorders(&kb), kb.generation())
        };
        let mut pack_registry = PackRegistry::new();
        if !cfg!(test) {
            let _ = pack_registry.reload(None, None, &committed.plugins);
        }
        let plugin_host = PluginHost::new();
        let waker = WakerSlot::new();
        Self {
            owner: owner.into(),
            session,
            open: false,
            show_files: false,
            show_media_first: false,
            stats_maintenance: false,
            stats_scope: false,
            stats_time: true,
            typography_preview_guides: true,
            baseline: Rc::clone(&committed),
            seen_revision,
            draft: committed,
            typography_form,
            core_form,
            prompt_form,
            search: TextEdit::default(),
            active_section: SettingsSection::Appearance,
            keybindings,
            recorders,
            recorders_generation,
            pending_conflict: None,
            expanded_plugin: None,
            expanded_plugin_tech: std::collections::BTreeSet::new(),
            pack_registry,
            plugin_host,
            plugin_doctor_cache: None,
            preview_plugins: BTreeMap::new(),
            export_health: ExportHealthState::Unchecked,
            updates: super::updates::Updates::new(waker.clone()),
            feishu_probe: FeishuProbeState::Idle,
            feishu_probe_cancel: None,
            last_publish_summary: None,
            usage_insights: crate::usage_stats::UsageInsightsSnapshot::default(),
            media_collect_keep_originals: true,
            spell_dict_words: Vec::new(),
            requests: SettingsHostRequests::default(),
            export_health_task: TaskSlot::with_waker(waker.clone()),
            feishu_probe_task: TaskSlot::with_waker(waker.clone()),
            waker,
            last_plugin_transition: None,
            error: None,
            status: None,
        }
    }

    /// Latest read-only usage & workspace statistics snapshot for the Statistics section.
    pub(crate) fn usage_insights(&self) -> &crate::usage_stats::UsageInsightsSnapshot {
        &self.usage_insights
    }

    /// Replaces the displayed usage & workspace statistics snapshot, returning
    /// `true` only when visible content changed.
    pub(crate) fn set_usage_insights(
        &mut self,
        snapshot: crate::usage_stats::UsageInsightsSnapshot,
    ) -> bool {
        if self.usage_insights == snapshot {
            return false;
        }
        self.usage_insights = snapshot;
        true
    }

    /// Mutable access to pending host actions drained by `workbench_host::poll`.
    pub(crate) fn requests_mut(&mut self) -> &mut SettingsHostRequests {
        &mut self.requests
    }

    /// Toggles whether consolidating scattered media keeps original files instead of moving them to Trash.
    pub(crate) fn toggle_media_collect_keep_originals(&mut self) {
        self.media_collect_keep_originals = !self.media_collect_keep_originals;
        self.usage_insights.media_collect_keep_originals = self.media_collect_keep_originals;
    }

    /// Whether scattered-media consolidation should keep original files untouched.
    #[must_use]
    pub(crate) const fn media_collect_keep_originals(&self) -> bool {
        self.media_collect_keep_originals
    }

    /// Flags that the user clicked Consolidate Scattered Media inside Settings → Statistics.
    pub(crate) fn request_media_collect(&mut self) {
        let disposition = if self.media_collect_keep_originals {
            pica_workspace::CollectDisposition::KeepOriginals
        } else {
            pica_workspace::CollectDisposition::TrashOriginals
        };
        self.requests.media_collect = Some(disposition);
    }

    /// Installs the Rune waker for background health, update, and Feishu probes.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.session.borrow().install_waker(waker.clone());
        self.waker.install(waker);
    }

    /// Drains background Export health, Update check, and Feishu probe replies,
    /// and keeps shortcut recorders synchronized with cross-window keybinding edits.
    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = self.refresh_clean_draft();
        let kb_gen = self.keybindings.borrow().generation();
        if kb_gen != self.recorders_generation {
            let kb = self.keybindings.borrow();
            self.recorders = build_recorders(&kb);
            self.recorders_generation = kb_gen;
            self.pending_conflict = None;
            changed = true;
        }
        if let Some(status) = self.export_health_task.poll() {
            self.export_health = ExportHealthState::Checked(status);
            changed = true;
        }
        changed |= self.updates.poll();
        if let Some(result) = self.feishu_probe_task.poll() {
            self.feishu_probe_cancel = None;
            self.feishu_probe = FeishuProbeState::Done(result);
            changed = true;
        }
        changed
    }

    /// Takes the most recent committed plugin transition so the host can react.
    pub(crate) fn take_plugin_transition(&mut self) -> Option<PluginTransition> {
        self.last_plugin_transition.take()
    }

    /// Requests closing Settings and opening the independent Syntax Studio
    /// focused on `target`.
    pub(crate) fn request_open_syntax_studio(
        &mut self,
        target: crate::syntax_studio::StudioLaunchTarget,
    ) {
        self.set_open(false);
        self.requests.open_syntax_studio = Some(target);
    }

    /// Undo live toggles on Cancel, using newer explicit settings if another
    /// window has committed changes in the meantime.
    pub(super) fn restore_plugin_previews(&mut self) {
        for (id, original) in std::mem::take(&mut self.preview_plugins) {
            let enabled = self.draft.plugins.explicit_enabled(&id).unwrap_or(original);
            let result = if self.plugin_host.metrics(&id).is_some() {
                self.plugin_host
                    .set_enabled(&id, enabled)
                    .map_err(|e| e.to_string())
            } else {
                self.pack_registry
                    .set_enabled(&id, enabled)
                    .map_err(|e| e.to_string())
            };
            if let Err(message) = result {
                self.reject(message);
            }
        }
    }

    /// Whether this window shows the settings page instead of its document.
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Shows or hides the settings page. Closing auto-persists a valid dirty draft
    /// so previewed choices are never silently lost on app exit, while keeping
    /// invalid drafts in memory for correction on reopen.
    pub(crate) fn set_open(&mut self, open: bool) {
        if open && !self.open {
            self.refresh_clean_draft();
        }
        let was_open = self.open;
        self.open = open;
        if was_open && !open {
            self.clear_search();
            self.status = None;
            self.show_files = false;
            self.show_media_first = false;
            self.stats_maintenance = false;
            self.stats_scope = false;
        }
        if was_open && !open && self.dirty() && self.error.is_none() && self.save() {
            self.status = None;
        }
    }

    /// Returns `true` while any keybinding recorder box is actively capturing a chord.
    #[must_use]
    pub(crate) fn is_recording_shortcut(&self) -> bool {
        self.recorders
            .values()
            .any(ShortcutRecorderState::is_recording)
    }

    /// The committed settings as the shared session holds them now, so a save
    /// from another window is visible immediately.
    pub(super) fn committed(&self) -> Settings {
        self.session.borrow().settings().clone()
    }

    /// The draft settings, including edits not yet saved.
    pub(crate) fn draft(&self) -> &Settings {
        &self.draft
    }

    /// Filters and in-progress shortcut capture belong to the visible page.
    pub(crate) fn clear_search(&mut self) {
        self.cancel_recording();
        if !self.search.text.is_empty() {
            self.search = TextEdit::new(String::new());
        }
    }

    fn cancel_recording(&mut self) {
        self.clear_keybinding_conflict();
        for recorder in self.recorders.values_mut().filter(|r| r.is_recording()) {
            recorder.cancel();
        }
    }

    /// Live search query text.
    pub(crate) fn search_query(&self) -> &str {
        &self.search.text
    }

    /// Mutable search query `TextEdit`.
    pub(crate) fn search_edit(&mut self) -> &mut TextEdit {
        &mut self.search
    }

    /// Currently active concrete Settings section (always visible; never an aggregate page).
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn active_section(&self) -> SettingsSection {
        self.active_section
    }

    /// Switches to a concrete Settings section, falling back to `General` if the
    /// requested section is hidden by plugin visibility gates.
    pub(crate) fn set_active_section(&mut self, section: SettingsSection) {
        if self.active_section != section {
            self.cancel_recording();
            self.status = None;
        }
        if !section.matches_panel(self) {
            self.clear_search();
        }
        self.show_media_first = false;
        self.active_section = if section.is_visible_for(&self.draft.plugins) {
            section
        } else {
            SettingsSection::General
        };
    }

    /// Ensures `active_section` always points to a currently visible concrete section.
    pub(super) fn ensure_visible_section(&mut self) {
        if !self.active_section.is_visible_for(&self.draft.plugins) {
            self.active_section = SettingsSection::General;
        }
    }

    /// Resolves the single concrete section to display for the active search query.
    ///
    /// Returns `None` only when a non-empty search query matches zero visible sections.
    /// Never flattens multiple sections into an aggregate view.
    #[must_use]
    pub(crate) fn effective_section(&self) -> Option<SettingsSection> {
        let plugins = &self.draft.plugins;
        let query = self.search.text.trim();
        let active = if self.active_section.is_visible_for(plugins) {
            self.active_section
        } else {
            SettingsSection::General
        };
        if query.is_empty() || active.matches_panel(self) {
            return Some(active);
        }
        SettingsSection::ALL
            .into_iter()
            .find(|sec| sec.is_visible_for(plugins) && sec.matches_panel(self))
    }

    /// Jumps `active_section` directly to the first matching visible section when
    /// a live search query no longer matches the current section.
    pub(crate) fn sync_active_section_for_search(&mut self) {
        self.cancel_recording();
        if let Some(sec) = self.effective_section()
            && self.active_section != sec
        {
            self.status = None;
            self.show_media_first = false;
            self.active_section = sec;
        }
    }

    /// Read-only access to grouped General / Files / Feishu form fields.
    pub(crate) fn core_form(&self) -> &CoreSettingsForm {
        &self.core_form
    }

    /// Mutable access to grouped General / Files / Feishu form fields.
    pub(crate) fn core_form_mut(&mut self) -> &mut CoreSettingsForm {
        &mut self.core_form
    }

    /// Current shared keybindings host.
    pub(crate) fn keybindings(&self) -> std::cell::Ref<'_, KeybindingsHost> {
        self.keybindings.borrow()
    }

    /// Snapshot of one action's `ShortcutRecorderState`.
    pub(crate) fn recorder_state(&self, action_id: &str) -> ShortcutRecorderState {
        self.recorders.get(action_id).cloned().unwrap_or_default()
    }

    /// Mutable access to one action's `ShortcutRecorderState`.
    pub(crate) fn recorder_state_mut(&mut self, action_id: &str) -> &mut ShortcutRecorderState {
        self.recorders.entry(action_id.to_owned()).or_default()
    }

    /// Pending rebindable-action conflict awaiting Replace/Cancel confirmation.
    pub(crate) fn pending_keybinding_conflict(&self) -> Option<(&str, &KeyChord, &str)> {
        self.pending_conflict
            .as_ref()
            .map(|(a, c, b)| (a.as_str(), c, b.as_str()))
    }

    pub(crate) fn shortcut_title(id: &str) -> String {
        pica_workbench::actions::action_by_id(id)
            .map_or_else(|| id.to_owned(), |action| action.title())
    }

    /// Attempts to rebind `action_id` to `chord`.
    pub(crate) fn rebind_action(
        &mut self,
        action_id: &str,
        chord: KeyChord,
    ) -> Result<(), ShortcutError> {
        self.pending_conflict = None;
        let res = self
            .keybindings
            .borrow_mut()
            .rebind(action_id, chord.clone(), false);
        match res {
            Ok(()) => {
                self.pending_conflict = None;
                let kb = self.keybindings.borrow();
                self.recorders = build_recorders(&kb);
                self.recorders_generation = kb.generation();
                drop(kb);
                self.error = None;
                self.status = Some(tr_fmt!(
                    "settings.kb_updated",
                    action => Self::shortcut_title(action_id);
                    "Updated shortcut."
                ));
                Ok(())
            }
            Err(RebindError::RebindableConflict {
                action_id: conflict_id,
            }) => {
                self.pending_conflict = Some((action_id.to_owned(), chord, conflict_id));
                Err(ShortcutError::Conflict)
            }
            Err(RebindError::BuiltinConflict { owner }) => {
                self.reject(tr_fmt!("keybindings.reserved", name => owner; "Reserved shortcut"));
                Err(ShortcutError::Conflict)
            }
            Err(RebindError::InvalidChord(err)) => {
                let message = format!("{err:?}");
                self.reject(message.clone());
                Err(ShortcutError::InvalidAccelerator(message))
            }
            Err(RebindError::Persist(err)) => {
                self.reject(err.to_string());
                Err(ShortcutError::PermissionDenied)
            }
        }
    }

    /// Confirms replacing the pending rebindable conflict.
    pub(crate) fn confirm_keybinding_conflict(&mut self) {
        let Some((action_id, chord, _)) = self.pending_conflict.take() else {
            return;
        };
        let res = self
            .keybindings
            .borrow_mut()
            .rebind(&action_id, chord, true);
        match res {
            Ok(()) => {
                let kb = self.keybindings.borrow();
                self.recorders = build_recorders(&kb);
                self.recorders_generation = kb.generation();
                drop(kb);
                self.error = None;
                self.status = Some(tr_fmt!(
                    "settings.kb_reassigned",
                    action => Self::shortcut_title(&action_id);
                    "Reassigned shortcut."
                ));
            }
            Err(err) => self.reject(format!("Failed to update shortcut: {err:?}")),
        }
    }

    /// Clears any pending conflict banner.
    pub(crate) fn clear_keybinding_conflict(&mut self) {
        if let Some((id, _, _)) = self.pending_conflict.take()
            && let Some(recorder) = self.recorders.get_mut(&id)
        {
            recorder.cancel();
        }
    }

    /// Unbinds `action_id`.
    pub(crate) fn unbind_action(&mut self, action_id: &str) -> Result<(), SettingsError> {
        let result = self.keybindings.borrow_mut().unbind(action_id);
        if let Err(error) = result {
            self.reject(error.to_string());
            return Err(error);
        }
        let kb = self.keybindings.borrow();
        self.recorders = build_recorders(&kb);
        self.recorders_generation = kb.generation();
        drop(kb);
        self.pending_conflict = None;
        self.status = Some(tr_fmt!(
            "settings.kb_cleared",
            action => Self::shortcut_title(action_id);
            "Cleared shortcut."
        ));
        Ok(())
    }

    /// Resets `action_id` to its default shortcut.
    pub(crate) fn reset_action_binding(&mut self, action_id: &str) {
        let res = self.keybindings.borrow_mut().reset(action_id);
        if let Err(err) = res {
            self.reject(err.to_string());
            return;
        }
        let kb = self.keybindings.borrow();
        self.recorders = build_recorders(&kb);
        self.recorders_generation = kb.generation();
        drop(kb);
        self.pending_conflict = None;
        self.status = Some(tr_fmt!(
            "settings.kb_reset_one",
            action => Self::shortcut_title(action_id);
            "Reset shortcut."
        ));
    }

    /// Resets every custom keybinding back to defaults.
    pub(crate) fn reset_all_keybindings(&mut self) {
        let res = self.keybindings.borrow_mut().reset_all();
        if let Err(err) = res {
            self.reject(err.to_string());
            return;
        }
        let kb = self.keybindings.borrow();
        self.recorders = build_recorders(&kb);
        self.recorders_generation = kb.generation();
        drop(kb);
        self.pending_conflict = None;
        self.status = Some(crate::i18n::tr("settings.kb_reset_all_done"));
    }

    /// Currently expanded plugin config card ID, if any.
    pub(crate) fn expanded_plugin(&self) -> Option<&'static str> {
        self.expanded_plugin
    }

    /// Toggles an inline plugin configuration card.
    pub(crate) fn toggle_expanded_plugin(&mut self, id: &'static str) {
        self.expanded_plugin = if self.expanded_plugin == Some(id) {
            None
        } else {
            Some(id)
        };
    }

    /// Persists sidebar width and collapsed state into `Settings.layout`.
    pub(crate) fn persist_layout(&mut self, sidebar_width: f32, sidebar_collapsed: bool) {
        let clamped = sidebar_width.clamp(
            pica_settings::SIDEBAR_WIDTH_MIN,
            pica_settings::SIDEBAR_WIDTH_MAX,
        );
        // Layout belongs to the session, not the draft saved by this page.
        self.session
            .borrow_mut()
            .persist_layout(clamped, sidebar_collapsed);
    }

    /// Last recorded static-site publish summary shown in Settings → Git.
    pub(crate) fn last_publish_summary(&self) -> Option<&str> {
        self.last_publish_summary.as_deref()
    }

    /// Updates the last recorded static-site publish summary shown in Settings → Git.
    pub(crate) fn set_last_publish_summary(&mut self, summary: Option<String>) {
        self.last_publish_summary = summary;
    }

    /// Export runtime health state.
    pub(crate) fn export_health(&self) -> &ExportHealthState {
        &self.export_health
    }

    /// Starts an asynchronous bundled Pandoc/Typst runtime digest check.
    pub(crate) fn start_export_health_check(&mut self) {
        self.export_health = ExportHealthState::Checking;
        if !self
            .export_health_task
            .spawn("pica-settings-export-health", || {
                ExportRuntime::installed().status()
            })
        {
            self.export_health = ExportHealthState::Unchecked;
        }
    }

    /// Starts the bundled runtime digest check once while still `Unchecked`.
    pub(crate) fn ensure_export_health_checked(&mut self) {
        if matches!(self.export_health, ExportHealthState::Unchecked) {
            self.start_export_health_check();
        }
    }

    /// Feishu CLI connection probe state.
    pub(crate) fn feishu_probe(&self) -> &FeishuProbeState {
        &self.feishu_probe
    }

    /// Starts an asynchronous `lark-cli --version` + account verification probe.
    pub(crate) fn start_feishu_probe(&mut self) {
        if let Some(prev) = self.feishu_probe_cancel.take() {
            prev.cancel();
        }
        let cancel = LarkCancelToken::new();
        self.feishu_probe_cancel = Some(cancel.clone());
        self.feishu_probe = FeishuProbeState::Checking;
        let cli_path = self.core_form.feishu_cli_path.text.trim().to_owned();
        if !self
            .feishu_probe_task
            .spawn("pica-settings-feishu-probe", move || {
                let mut cli = if cli_path.is_empty() {
                    FeishuMarkdownCli::system()
                } else {
                    FeishuMarkdownCli::new(cli_path, LarkEnv::from_process())
                };
                cli.check_version(&cancel)
                    .and_then(|version| {
                        let account = cli.current_account(&cancel)?;
                        Ok(format!("{version} · {}", account.as_str()))
                    })
                    .map_err(|err| err.to_string())
            })
        {
            self.feishu_probe_cancel = None;
            self.feishu_probe =
                FeishuProbeState::Done(Err("could not start background Feishu probe".to_owned()));
        }
    }

    /// Cancels an in-flight Feishu CLI connection & account probe.
    pub(crate) fn cancel_feishu_probe(&mut self) {
        if let Some(cancel) = self.feishu_probe_cancel.take() {
            cancel.cancel();
        }
        self.feishu_probe_task.cancel();
        self.feishu_probe = FeishuProbeState::Idle;
    }
}
