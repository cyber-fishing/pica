use std::collections::BTreeMap;

use pica_settings::{
    AccentPalette, AiPromptsSettings, AutoSaveMode, FileOpenGesture, FileOpenLocation, Language,
    LaunchBehavior, MarkdownViewMode, PromptTemplate, Settings, SettingsNotice, SpellCheckLevel,
    ThemeSetting,
};
use pica_workbench::actions::rebindable_actions;
use pica_workbench::plugin_host::PluginSummary;
use pica_workbench::plugin_packs::PackRegistry;
use rune::TextEdit;
use rune_kit::{NumberFieldState, ShortcutRecorderState};

use crate::keybindings::{KeybindingsHost, chord_to_rune_shortcut};
use crate::plugins::PluginTransition;

use super::forms::{PromptEditorForm, TypographyField, sync_number_state};
use super::panel::SettingsPanel;

impl SettingsPanel {
    /// Whether the draft differs from the committed settings on any section this
    /// page edits, including values another window saved since this panel last
    /// refreshed.
    pub(crate) fn dirty(&self) -> bool {
        let committed = self.committed();
        self.draft.general != committed.general
            || self.draft.appearance != committed.appearance
            || self.draft.typography != committed.typography
            || self.draft.styles != committed.styles
            || self.draft.custom_syntax != committed.custom_syntax
            || self.draft.editor != committed.editor
            || self.draft.files != committed.files
            || self.draft.git != committed.git
            || self.draft.mcp != committed.mcp
            || self.draft.feishu != committed.feishu
            || self.draft.ai_prompts != committed.ai_prompts
            || self.draft.plugins != committed.plugins
    }

    /// The last rejected draft or save, if any.
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The last successful save notice, if any.
    pub(crate) fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    /// Read-only `NumberFieldState` for one typography numeric field.
    pub(crate) fn number_state(&self, field: TypographyField) -> &NumberFieldState {
        &self.typography_form.numbers[field.index()]
    }

    /// Mutable `NumberFieldState` for one typography numeric field.
    pub(crate) fn number_state_mut(&mut self, field: TypographyField) -> &mut NumberFieldState {
        &mut self.typography_form.numbers[field.index()]
    }

    /// The settings currently applied, including this or another window's
    /// preview.
    pub(crate) fn applied_settings(&self) -> Settings {
        self.session.borrow().applied().clone()
    }

    /// Borrows the currently applied settings without cloning.
    pub(crate) fn with_applied<R>(&self, f: impl FnOnce(&Settings) -> R) -> R {
        let session = self.session.borrow();
        f(session.applied())
    }

    /// Monotonic revision of the currently applied settings for O(1) cache keys.
    #[must_use]
    pub(crate) fn applied_revision(&self) -> u64 {
        self.session.borrow().revision()
    }

    /// A short explanation of the applied preview, if any.
    pub(crate) fn preview_note(&self) -> Option<String> {
        let session = self.session.borrow();
        session.preview_owner().map(|owner| {
            if owner == self.owner {
                crate::i18n::tr("settings.previewing_unsaved")
            } else {
                crate::i18n::tr("settings.previewing_other_window")
            }
        })
    }

    /// The store's non-destructive load warning, if any.
    pub(crate) fn notice(&self) -> Option<SettingsNotice> {
        self.session.borrow().notice().cloned()
    }

    /// Selects an interface language and previews the draft.
    pub(crate) fn set_language(&mut self, language: Language) -> bool {
        self.draft.general.language = language;
        self.preview_draft()
    }

    /// Selects the startup / wake behavior when launched without an explicit path.
    pub(crate) fn set_launch_behavior(&mut self, behavior: LaunchBehavior) -> bool {
        self.draft.general.launch_behavior = behavior;
        self.preview_draft()
    }

    /// Updates the Quick Note inbox directory path from a folder picker and previews.
    pub(crate) fn set_inbox_directory(&mut self, path: Option<String>) -> bool {
        let value = path.unwrap_or_default();
        self.core_form.inbox_directory = TextEdit::new(value.clone());
        self.draft.general.inbox_directory = value;
        self.preview_draft()
    }

    /// Toggles the OS menu bar / system tray quick-summon icon.
    pub(crate) fn set_show_tray_icon(&mut self, enabled: bool) -> bool {
        self.draft.general.show_tray_icon = enabled;
        self.preview_draft()
    }

    /// Toggles keeping the single desktop host alive in the background after closing the last window.
    pub(crate) fn set_keep_running_in_background(&mut self, enabled: bool) -> bool {
        self.draft.general.keep_running_in_background = enabled;
        self.preview_draft()
    }

    /// Selects a theme choice and validates the whole draft as a preview.
    pub(crate) fn set_theme(&mut self, theme: ThemeSetting) -> bool {
        self.draft.appearance.theme = theme;
        self.preview_draft()
    }

    /// Selects a workbench accent palette and previews the draft live.
    pub(crate) fn set_accent(&mut self, accent: AccentPalette) -> bool {
        self.draft.appearance.accent = accent;
        self.preview_draft()
    }

    /// Sets the MCP write policy (`read_only`, `inline_review`, `review_required`, `auto_apply`)
    /// and previews the draft live.
    pub(crate) fn set_mcp_write_mode(&mut self, mode: pica_settings::McpWriteMode) -> bool {
        self.draft.mcp.write_mode = mode;
        self.preview_draft()
    }

    /// Body proportional font family chrome input.
    pub(crate) fn font_family_text(&self) -> &TextEdit {
        &self.typography_form.font_family
    }

    /// Mutable body proportional font family chrome input.
    pub(crate) fn font_family_edit(&mut self) -> &mut TextEdit {
        &mut self.typography_form.font_family
    }

    /// Monospace code font family chrome input.
    pub(crate) fn mono_font_family_text(&self) -> &TextEdit {
        &self.typography_form.mono_font_family
    }

    /// Mutable monospace code font family chrome input.
    pub(crate) fn mono_font_family_edit(&mut self) -> &mut TextEdit {
        &mut self.typography_form.mono_font_family
    }

    /// Sets a body proportional font family preset (or `None` for system default) and previews live.
    pub(crate) fn set_font_family(&mut self, family: Option<&str>) -> bool {
        self.typography_form.font_family = TextEdit::new(family.unwrap_or("").to_owned());
        self.preview_draft()
    }

    /// Sets a monospace code font family preset (or `None` for system default) and previews live.
    pub(crate) fn set_mono_font_family(&mut self, family: Option<&str>) -> bool {
        self.typography_form.mono_font_family = TextEdit::new(family.unwrap_or("").to_owned());
        self.preview_draft()
    }

    /// Mutates the draft's `[typography]` table and previews immediately.
    pub(crate) fn update_typography(
        &mut self,
        mutate: impl FnOnce(&mut pica_settings::TypographySettings),
    ) -> bool {
        mutate(&mut self.draft.typography);
        self.typography_form.sync(&self.draft.typography);
        self.preview_draft()
    }

    /// Updates `(page_margin, max_line_width)` on the draft + live preview, and optionally
    /// persists asynchronously to `settings.toml` when an interactive drag releases.
    pub(crate) fn set_page_column_geometry(
        &mut self,
        page_margin: f32,
        max_line_width: f32,
        commit: bool,
    ) {
        let pm = page_margin.round().clamp(
            pica_settings::PAGE_MARGIN_MIN,
            pica_settings::PAGE_MARGIN_MAX,
        );
        let mw = max_line_width.round().clamp(
            pica_settings::MAX_LINE_WIDTH_MIN,
            pica_settings::MAX_LINE_WIDTH_MAX,
        );
        self.draft.typography.page_margin = pm;
        self.draft.typography.max_line_width = mw;
        sync_number_state(
            &mut self.typography_form.numbers[TypographyField::PageMargin.index()],
            TypographyField::PageMargin.spec(),
            f64::from(pm),
        );
        sync_number_state(
            &mut self.typography_form.numbers[TypographyField::MaxLineWidth.index()],
            TypographyField::MaxLineWidth.spec(),
            f64::from(mw),
        );
        let _ = self.preview_draft();
        if commit {
            self.session.borrow_mut().persist_page_geometry(pm, mw);
        }
    }

    /// Selects the default Markdown projection mode and previews the draft.
    pub(crate) fn set_default_markdown_view(&mut self, mode: MarkdownViewMode) -> bool {
        self.draft.editor.default_markdown_view = mode;
        self.preview_draft()
    }

    /// Selects the document spellcheck & offline grammar tier and previews the draft.
    pub(crate) fn set_spell_check_level(&mut self, level: SpellCheckLevel) -> bool {
        self.draft.editor.spell_check = level;
        self.preview_draft()
    }

    /// Read-only snapshot of persisted custom dictionary words displayed in Settings → Editor.
    #[must_use]
    pub(crate) fn spell_dict_words(&self) -> &[String] {
        &self.spell_dict_words
    }

    /// Syncs the displayed custom dictionary word list from [`crate::spell_host::SpellHost`].
    pub(crate) fn sync_spell_dict_words(&mut self, words: Vec<String>) -> bool {
        if self.spell_dict_words == words {
            return false;
        }
        self.spell_dict_words = words;
        true
    }

    /// Submits the current custom-dictionary text field into [`SettingsHostRequests::spell_dict_add`].
    pub(crate) fn submit_spell_dict_add(&mut self) {
        let word = self.core_form.spell_dict_input.text.trim().to_owned();
        if !word.is_empty() {
            self.requests.spell_dict_add = Some(word);
            self.core_form.spell_dict_input = TextEdit::default();
        }
    }

    /// Selects the file-tree open gesture and previews the draft.
    pub(crate) fn set_file_open_gesture(&mut self, gesture: FileOpenGesture) -> bool {
        self.draft.files.open_gesture = gesture;
        self.preview_draft()
    }

    /// Selects the file-tree open location and previews the draft.
    pub(crate) fn set_file_open_location(&mut self, location: FileOpenLocation) -> bool {
        self.draft.files.open_location = location;
        self.preview_draft()
    }

    /// Selects the auto-save mode and previews the draft.
    pub(crate) fn set_auto_save_mode(&mut self, mode: AutoSaveMode) -> bool {
        self.draft.files.auto_save = mode;
        self.preview_draft()
    }

    /// Read-only access to the grouped AI publish template form fields.
    pub(crate) fn prompt_form(&self) -> &PromptEditorForm {
        &self.prompt_form
    }

    /// Mutable access to the grouped AI publish template form fields.
    pub(crate) fn prompt_form_mut(&mut self) -> &mut PromptEditorForm {
        &mut self.prompt_form
    }

    /// Selects an existing AI publish template by slug and loads its fields into the editor.
    pub(crate) fn select_prompt_template(&mut self, id: &str) {
        if self.draft.ai_prompts.find(id).is_some() {
            self.prompt_form.selected_id = Some(id.to_owned());
            self.prompt_form.sync(&self.draft.ai_prompts);
        }
    }

    /// Creates a new custom AI publish template and saves immediately to `settings.toml`.
    pub(crate) fn create_prompt_template(&mut self) -> bool {
        let mut next = self.draft.ai_prompts.clone();
        let new_id = next.next_unique_id("custom-template");
        next.templates.push(PromptTemplate {
            id: new_id.clone(),
            ..PromptTemplate::default()
        });
        if self.commit_ai_prompts_immediately(next) {
            self.prompt_form.selected_id = Some(new_id);
            self.prompt_form.sync(&self.draft.ai_prompts);
            true
        } else {
            false
        }
    }

    /// Duplicates the currently selected AI publish template and saves immediately to `settings.toml`.
    pub(crate) fn duplicate_selected_prompt_template(&mut self) -> bool {
        let Some(selected) = self.prompt_form.selected_id.clone() else {
            return false;
        };
        let mut next = self.draft.ai_prompts.clone();
        let Some(new_id) = next.duplicate(&selected) else {
            return false;
        };
        if self.commit_ai_prompts_immediately(next) {
            self.prompt_form.selected_id = Some(new_id);
            self.prompt_form.sync(&self.draft.ai_prompts);
            true
        } else {
            false
        }
    }

    /// Deletes the currently selected AI publish template and saves immediately to `settings.toml`.
    pub(crate) fn delete_selected_prompt_template(&mut self) -> bool {
        let Some(selected) = self.prompt_form.selected_id.clone() else {
            return false;
        };
        let mut next = self.draft.ai_prompts.clone();
        if !next.remove(&selected) {
            return false;
        }
        if self.commit_ai_prompts_immediately(next) {
            self.prompt_form.selected_id = self
                .draft
                .ai_prompts
                .templates
                .first()
                .map(|t| t.id.clone());
            self.prompt_form.sync(&self.draft.ai_prompts);
            true
        } else {
            false
        }
    }

    /// Restores the built-in default AI publish templates and saves immediately to `settings.toml`.
    pub(crate) fn reset_default_prompt_templates(&mut self) -> bool {
        if self.commit_ai_prompts_immediately(AiPromptsSettings::default()) {
            self.prompt_form.selected_id = self
                .draft
                .ai_prompts
                .templates
                .first()
                .map(|t| t.id.clone());
            self.prompt_form.sync(&self.draft.ai_prompts);
            true
        } else {
            false
        }
    }

    /// Validates the currently edited template inputs and saves immediately to `settings.toml`.
    pub(crate) fn apply_selected_prompt_edits(&mut self) -> bool {
        let Some(selected) = self.prompt_form.selected_id.clone() else {
            return false;
        };
        let edited = self.prompt_form.to_template();
        let mut next = self.draft.ai_prompts.clone();
        let Some(slot) = next.find_mut(&selected) else {
            return false;
        };
        let new_id = edited.id.clone();
        *slot = edited;
        if self.commit_ai_prompts_immediately(next) {
            self.prompt_form.selected_id = Some(new_id);
            true
        } else {
            false
        }
    }

    fn commit_ai_prompts_immediately(&mut self, next_prompts: AiPromptsSettings) -> bool {
        let mut next_settings = self.committed();
        next_settings.ai_prompts = next_prompts;
        match self.session.borrow_mut().save(next_settings) {
            Ok(change) => {
                self.draft.ai_prompts = change.current.ai_prompts;
                self.prompt_form.error = None;
                self.error = None;
                self.status = Some(crate::i18n::tr("settings.ai_prompts_saved"));
                true
            }
            Err(err) => {
                self.prompt_form.error = Some(err.to_string());
                false
            }
        }
    }

    /// Toggles an official plugin in the draft and previews it.
    pub(crate) fn set_plugin_enabled(&mut self, id: &str, enabled: bool) -> bool {
        self.draft.plugins.set_enabled(id, enabled);
        self.ensure_visible_section();
        self.preview_draft()
    }

    /// Read-only view of discovered Layer 0 declarative TOML extension packs.
    pub(crate) fn pack_registry(&self) -> &PackRegistry {
        &self.pack_registry
    }

    /// Mutable access to the Layer 0 declarative pack registry.
    #[cfg(test)]
    pub(crate) fn pack_registry_mut(&mut self) -> &mut PackRegistry {
        &mut self.pack_registry
    }

    /// Reloads Layer 0 declarative packs from `<config_dir>/packs/` and
    /// optional `<workspace>/.pica-packs/`.
    pub(crate) fn reload_plugin_packs(
        &mut self,
        config_dir: Option<&std::path::Path>,
        workspace_root: Option<&std::path::Path>,
    ) {
        let _ = self
            .pack_registry
            .reload(config_dir, workspace_root, &self.draft.plugins);
    }

    /// Toggles a Layer 0 declarative pack immediately (freeing memory on
    /// disable or hot-reloading on enable) and records the toggle in `[plugins]`.
    pub(crate) fn set_pack_enabled(&mut self, id: &str, enabled: bool) -> bool {
        if let Err(err) = self.pack_registry.set_enabled(id, enabled) {
            self.reject(err.to_string());
            return false;
        }
        self.draft.plugins.set_enabled(id, enabled);
        self.preview_draft()
    }

    /// Snapshots of all registered Layer 1 sandboxed plugins with live metrics.
    pub(crate) fn sandbox_plugin_summaries(&self) -> Vec<PluginSummary> {
        self.plugin_host.summaries()
    }

    /// Most recent declarative native UI output for Layer 1 plugin `id`, if any.
    pub(crate) fn sandbox_last_ui(
        &self,
        id: &str,
    ) -> Option<&pica_workbench::plugin_host::PluginUiNode> {
        self.plugin_host
            .last_response(id)
            .and_then(|res| res.ui.as_ref())
    }

    /// Mutable access to the Layer 1 sandbox host (for tests and live invokes).
    #[cfg(test)]
    pub(crate) fn plugin_host_mut(&mut self) -> &mut pica_workbench::plugin_host::PluginHost {
        &mut self.plugin_host
    }

    /// Toggles a Layer 1 sandbox plugin immediately (unloading its worker and
    /// freeing memory to `0 B` when disabled, or resetting pause state when
    /// re-enabled) and records the toggle in `[plugins]`.
    pub(crate) fn set_sandbox_plugin_enabled(&mut self, id: &str, enabled: bool) -> bool {
        if let Err(err) = self.plugin_host.set_enabled(id, enabled) {
            self.reject(err.to_string());
            return false;
        }
        self.draft.plugins.set_enabled(id, enabled);
        self.preview_draft()
    }

    /// Parses the short-text fields, sets them on the draft and validates and
    /// applies the result as a preview without writing the settings file.
    ///
    /// A non-numeric field or a value rejected by `pica-settings` leaves the
    /// applied preview and the committed settings untouched and records the
    /// error on this panel.
    pub(crate) fn preview_draft(&mut self) -> bool {
        let next = match self.draft_from_fields() {
            Ok(next) => next,
            Err(error) => {
                self.reject(error);
                return false;
            }
        };
        let owner = self.owner.clone();
        let result = self.session.borrow_mut().preview(owner, next.clone());
        match result {
            Ok(()) => {
                self.draft = next;
                self.error = None;
                self.status = None;
                true
            }
            Err(error) => {
                self.reject(error.to_string());
                false
            }
        }
    }

    /// Validates and atomically persists the draft through the shared store.
    ///
    /// Returns `true` only when the file and the committed value now hold the
    /// draft. A rejection keeps the committed value and the applied preview.
    pub(crate) fn save(&mut self) -> bool {
        let next = match self.draft_from_fields() {
            Ok(next) => next,
            Err(error) => {
                self.reject(error);
                return false;
            }
        };
        let previous_plugins = self.committed().plugins;
        // A save is a new baseline: rebuild the short-text models from the
        // persisted values rather than from stale intermediate text.
        let result = self.session.borrow_mut().save(next);
        match result {
            Ok(change) => {
                let transition =
                    PluginTransition::compute(&previous_plugins, &change.current.plugins);
                if transition.any_changed() {
                    self.last_plugin_transition = Some(transition);
                }
                self.draft = change.current;
                self.ensure_visible_section();
                self.refresh_fields();
                self.error = None;
                self.status = Some(crate::i18n::tr("settings.settings_saved"));
                true
            }
            Err(error) => {
                self.reject(error.to_string());
                false
            }
        }
    }

    /// Restores this panel's draft from the committed settings and releases
    /// only this panel's preview.
    pub(crate) fn reload(&mut self) {
        let committed = self.committed();
        self.session.borrow_mut().cancel_preview(&self.owner);
        self.draft = committed;
        self.ensure_visible_section();
        self.refresh_fields();
        self.error = None;
        self.status = None;
    }

    /// Synchronizes this panel's draft and chrome fields with externally reloaded
    /// committed settings without altering session state.
    pub(crate) fn sync_from_session(&mut self) {
        self.draft = self.committed();
        self.ensure_visible_section();
        self.refresh_fields();
        self.error = None;
        self.status = None;
    }

    /// Validates the page's owned values on top of the settings committed
    /// right now, so a save from another window is never reverted on the
    /// sections this page does not edit (such as `layout`).
    fn draft_from_fields(&self) -> Result<Settings, String> {
        let mut next = self.committed();
        next.general = self.draft.general.clone();
        next.general.inbox_directory = self.core_form.inbox_directory.text.trim().to_owned();
        next.appearance = self.draft.appearance;
        next.styles = self.draft.styles.clone();
        next.custom_syntax = self.draft.custom_syntax.clone();
        if !next.custom_syntax.is_empty() {
            let check = pica_markdown::check_syntax_rules(&next.custom_syntax);
            if let Some(first_err) = check.errors().next() {
                return Err(first_err.reason.clone());
            }
        }
        next.editor = self.draft.editor;
        next.files = self.draft.files.clone();
        let delay_raw = self.core_form.auto_save_delay.text().trim();
        next.files.auto_save_delay_ms = delay_raw.parse::<u32>().map_err(|_| {
            format!("files.auto_save_delay_ms must be an integer, got “{delay_raw}”")
        })?;
        next.files.asset_directory = pica_workspace::MANAGED_MEDIA_DIR.to_owned();
        next.git = self.draft.git;
        next.mcp = self.draft.mcp.clone();
        next.feishu.cli_path = self.core_form.feishu_cli_path.text.trim().to_owned();
        next.ai_prompts = self.draft.ai_prompts.clone();
        next.plugins = self.draft.plugins.clone();
        for field in TypographyField::ALL {
            let value = field.parse(self.typography_form.numbers[field.index()].text())?;
            field.set(&mut next.typography, value);
        }
        let sans = self.typography_form.font_family.text.trim();
        next.typography.font_family = (!sans.is_empty()).then(|| sans.to_owned());
        let mono = self.typography_form.mono_font_family.text.trim();
        next.typography.mono_font_family = (!mono.is_empty()).then(|| mono.to_owned());
        Ok(next)
    }

    fn refresh_fields(&mut self) {
        self.typography_form.sync(&self.draft.typography);
        self.core_form.sync(&self.draft);
        self.prompt_form.sync(&self.draft.ai_prompts);
    }

    pub(super) fn reject(&mut self, message: String) {
        self.error = Some(message);
        self.status = None;
    }
}

pub(super) fn build_recorders(kb: &KeybindingsHost) -> BTreeMap<String, ShortcutRecorderState> {
    let mut map = BTreeMap::new();
    for action in rebindable_actions() {
        let shortcut = kb.chord(action.id).and_then(chord_to_rune_shortcut);
        map.insert(action.id.to_owned(), ShortcutRecorderState::new(shortcut));
    }
    map
}

impl Drop for SettingsPanel {
    /// A closed window must not leave its preview applied with no owner left
    /// to cancel it; another window's preview is untouched.
    fn drop(&mut self) {
        if let Ok(mut session) = self.session.try_borrow_mut() {
            session.cancel_preview(&self.owner);
        }
    }
}

pub(super) fn parse_csv_list(raw: &str) -> Vec<String> {
    raw.split([',', '，'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
