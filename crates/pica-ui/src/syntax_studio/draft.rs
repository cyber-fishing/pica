//! Canonical [`SyntaxStudioState`] draft controller backing both Visual and
//! File (TOML) views across explicit Global (`settings.toml`) and Workspace
//! (`.pica-syntax.toml`) scopes.

use std::collections::BTreeSet;
use std::sync::OnceLock;

use pica_markdown::{CustomBlockRule, CustomSyntaxRuleSet, SyntaxCheckReport, check_syntax_rules};
use pica_settings::{Settings, SettingsSectionModel as _};
use rune::TextEdit;

use super::model::{
    GlobalSyntaxFileDoc, LibraryRuleEntry, PendingStudioGuard, RuleProvenance, StudioFileError,
    StudioInspectorForm, StudioLaunchTarget, StudioNarrowTab, StudioPreviewSource, StudioScope,
    StudioSelection, StudioViewMode, check_rules_blocking, parse_workspace_toml,
};
use crate::style_customizer::SyntaxStyleTarget;

const DEFAULT_CUSTOM_SAMPLE: &str = "示例正文包含 **粗体**、$a^2 + b^2$ 与 `代码片段`。\n\n:::fold 展开详情\n折叠块中的正文，支持 **粗体**、行内公式 $E = mc^2$ 与列表。\n:::\n\n:::proof 定理证明\n由定义直接展开即可得证。\n:::";

/// Single per-window state owner for the independent Syntax Studio.
pub(crate) struct SyntaxStudioState {
    pub(crate) open: bool,
    pub(crate) focused_style: bool,
    pub(crate) color_slot: (crate::style_customizer::StyleColorSlot, bool),
    pub(crate) extras_open: bool,
    pub(crate) spacing_open: bool,
    pub(crate) comparing: bool,
    pub(crate) preview_dark: Option<bool>,
    pub(crate) scope: StudioScope,
    pub(crate) view_mode: StudioViewMode,
    pub(crate) narrow_tab: StudioNarrowTab,
    pub(crate) preview_source: StudioPreviewSource,
    pub(crate) selection: StudioSelection,
    pub(crate) baseline_global: GlobalSyntaxFileDoc,
    pub(crate) draft_global: GlobalSyntaxFileDoc,
    pub(crate) baseline_workspace: CustomSyntaxRuleSet,
    pub(crate) draft_workspace: CustomSyntaxRuleSet,
    pub(crate) file_edit: TextEdit,
    pub(crate) file_error: Option<StudioFileError>,
    pub(crate) file_dirty: bool,
    pub(crate) pending_guard: Option<PendingStudioGuard>,
    pub(crate) form: StudioInspectorForm,
    pub(crate) sample_markdown: TextEdit,
    pub(crate) preview_toggled_folds: BTreeSet<usize>,
    pub(crate) status_message: Option<String>,
    pub(crate) error_message: Option<String>,
}

impl Default for SyntaxStudioState {
    fn default() -> Self {
        Self::new(&Settings::default(), &CustomSyntaxRuleSet::default())
    }
}

impl SyntaxStudioState {
    #[must_use]
    pub(crate) fn new(settings: &Settings, workspace_rules: &CustomSyntaxRuleSet) -> Self {
        let global = GlobalSyntaxFileDoc::from_settings(settings);
        let mut s = Self {
            open: false,
            focused_style: false,
            color_slot: (crate::style_customizer::StyleColorSlot::Foreground, false),
            extras_open: false,
            spacing_open: false,
            comparing: false,
            preview_dark: None,
            scope: StudioScope::Global,
            view_mode: StudioViewMode::Visual,
            narrow_tab: StudioNarrowTab::Preview,
            preview_source: StudioPreviewSource::Showcase,
            selection: StudioSelection::Builtin(SyntaxStyleTarget::Strong),
            baseline_global: global.clone(),
            draft_global: global,
            baseline_workspace: workspace_rules.clone(),
            draft_workspace: workspace_rules.clone(),
            file_edit: TextEdit::default(),
            file_error: None,
            file_dirty: false,
            pending_guard: None,
            form: StudioInspectorForm::default(),
            sample_markdown: TextEdit::new(DEFAULT_CUSTOM_SAMPLE.to_owned()),
            preview_toggled_folds: BTreeSet::new(),
            status_message: None,
            error_message: None,
        };
        s.sync_file_from_active_draft();
        s.sync_form_from_selection();
        s
    }

    #[must_use]
    pub(crate) fn preview_styles(&self) -> &pica_settings::SyntaxStylesSettings {
        if self.comparing
            && self.scope == StudioScope::Global
            && self.draft_global.styles != self.baseline_global.styles
        {
            &self.baseline_global.styles
        } else {
            &self.draft_global.styles
        }
    }

    #[must_use]
    pub(crate) fn preview_global_custom_syntax(&self) -> &pica_markdown::CustomSyntaxRuleSet {
        if self.comparing && self.scope == StudioScope::Global {
            &self.baseline_global.custom_syntax
        } else {
            &self.draft_global.custom_syntax
        }
    }
    pub(crate) const fn is_open(&self) -> bool {
        self.open
    }

    /// Opens Syntax Studio synchronized with the latest committed global settings
    /// and workspace `.pica-syntax.toml` rules.
    pub(crate) fn open_with(
        &mut self,
        committed: &Settings,
        workspace_rules: &CustomSyntaxRuleSet,
        has_workspace: bool,
        target: StudioLaunchTarget,
    ) {
        if !self.open || !self.is_dirty() {
            self.sync_baselines(committed, workspace_rules);
        }
        self.open = true;
        self.preview_dark = None;
        self.pending_guard = None;
        self.error_message = None;
        self.status_message = None;
        if !has_workspace && self.scope == StudioScope::Workspace {
            self.scope = StudioScope::Global;
            self.sync_file_from_active_draft();
        }
        self.focused_style = false;
        self.extras_open = matches!(target, StudioLaunchTarget::CustomRules(_));
        self.spacing_open = false;
        self.color_slot = (crate::style_customizer::StyleColorSlot::Foreground, false);
        self.comparing = false;
        match target {
            StudioLaunchTarget::Default => {
                if !self.is_dirty() {
                    self.preview_source = StudioPreviewSource::ActiveNote;
                    self.selection = StudioSelection::Builtin(SyntaxStyleTarget::H1);
                }
            }
            StudioLaunchTarget::DocumentStyle(style) => {
                // Never replace pending TOML, validation errors or a workspace draft.
                if self.is_dirty() {
                    return;
                }
                self.focused_style = true;
                self.scope = StudioScope::Global;
                self.view_mode = StudioViewMode::Visual;
                self.selection = StudioSelection::Builtin(style);
                self.preview_source = StudioPreviewSource::ActiveNote;
                self.narrow_tab = StudioNarrowTab::Inspector;
                self.sync_file_from_active_draft();
            }
            StudioLaunchTarget::BuiltinStyles => {
                if !self.is_dirty() {
                    self.scope = StudioScope::Global;
                    self.sync_file_from_active_draft();
                }
                if !matches!(self.selection, StudioSelection::Builtin(_)) {
                    self.selection = StudioSelection::Builtin(SyntaxStyleTarget::Strong);
                }
            }
            StudioLaunchTarget::CustomRules(desired_scope) => {
                self.preview_source = StudioPreviewSource::Showcase;
                let effective = if desired_scope == StudioScope::Workspace && !has_workspace {
                    StudioScope::Global
                } else {
                    desired_scope
                };
                if !self.is_dirty() && self.scope != effective {
                    self.scope = effective;
                    self.sync_file_from_active_draft();
                }
                if let Some(first) = self.merged_inline_entries().first() {
                    self.selection = StudioSelection::CustomInline {
                        id: first.id.clone(),
                        fallback_idx: 0,
                    };
                } else if let Some(first) = self.merged_block_entries().first() {
                    self.selection = StudioSelection::CustomBlock {
                        id: first.id.clone(),
                        fallback_idx: 0,
                    };
                }
            }
        }
        self.sync_form_from_selection();
    }

    /// Refreshes clean baselines from committed settings & workspace rules.
    pub(crate) fn sync_baselines(
        &mut self,
        committed: &Settings,
        workspace_rules: &CustomSyntaxRuleSet,
    ) {
        let global = GlobalSyntaxFileDoc::from_settings(committed);
        self.baseline_global = global.clone();
        self.draft_global = global;
        self.baseline_workspace = workspace_rules.clone();
        self.draft_workspace = workspace_rules.clone();
        self.file_error = None;
        self.file_dirty = false;
        self.form.hex_error = None;
        self.sync_file_from_active_draft();
        self.sync_form_from_selection();
    }

    /// Whether the active scope has unsaved edits or invalid pending input.
    #[must_use]
    pub(crate) fn is_dirty(&self) -> bool {
        let draft_changed = match self.scope {
            StudioScope::Global => self.draft_global != self.baseline_global,
            StudioScope::Workspace => self.draft_workspace != self.baseline_workspace,
        };
        draft_changed
            || self.file_error.is_some()
            || self.form.hex_error.is_some()
            || self.active_numeric_error().is_some()
    }

    /// Effective merged custom syntax rules (global + workspace overrides) for live preview.
    #[must_use]
    pub(crate) fn merged_custom_rules(&self) -> CustomSyntaxRuleSet {
        CustomSyntaxRuleSet::merge(&self.draft_global.custom_syntax, &self.draft_workspace)
    }

    #[must_use]
    pub(crate) fn active_scope_rules(&self) -> &CustomSyntaxRuleSet {
        match self.scope {
            StudioScope::Global => &self.draft_global.custom_syntax,
            StudioScope::Workspace => &self.draft_workspace,
        }
    }

    pub(crate) fn active_scope_rules_mut(&mut self) -> &mut CustomSyntaxRuleSet {
        match self.scope {
            StudioScope::Global => &mut self.draft_global.custom_syntax,
            StudioScope::Workspace => &mut self.draft_workspace,
        }
    }

    #[must_use]
    pub(crate) fn merged_check_report(&self) -> SyntaxCheckReport {
        check_syntax_rules(&self.merged_custom_rules())
    }

    /// Lists all merged inline rules with explicit Global / Workspace / Override provenance.
    #[must_use]
    pub(crate) fn merged_inline_entries(&self) -> Vec<LibraryRuleEntry> {
        build_merged_entries(
            true,
            &self.draft_global.custom_syntax.inline,
            &self.draft_workspace.inline,
            &self.merged_check_report(),
            |r| (&r.id, &r.name, r.syntax_label(), r.enabled),
        )
    }

    pub(crate) fn builtin_endogenous_blocks() -> &'static [CustomBlockRule] {
        static BUILTINS: OnceLock<Vec<CustomBlockRule>> = OnceLock::new();
        BUILTINS.get_or_init(|| CustomSyntaxRuleSet::builtin_endogenous().block)
    }

    /// Returns `true` when `id` matches a Pica built-in endogenous rule (`builtin-fold` / `builtin-proof`).
    #[must_use]
    pub(crate) fn is_builtin_endogenous_block(id: &str) -> bool {
        Self::builtin_endogenous_blocks()
            .iter()
            .any(|r| r.id.eq_ignore_ascii_case(id))
    }

    /// Materializes a built-in endogenous rule into the active scope so the user
    /// can customize its style/export behavior directly in Syntax Studio (#598 M1.2).
    pub(crate) fn customize_builtin_block(&mut self, id: &str) -> bool {
        if self
            .active_scope_rules()
            .block
            .iter()
            .any(|r| r.id.eq_ignore_ascii_case(id))
        {
            return false;
        }
        let Some(rule) = Self::builtin_endogenous_blocks()
            .iter()
            .find(|r| r.id.eq_ignore_ascii_case(id))
            .cloned()
        else {
            return false;
        };
        let rules = self.active_scope_rules_mut();
        let idx = rules.block.len();
        rules.block.push(rule);
        self.selection = StudioSelection::CustomBlock {
            id: id.to_owned(),
            fallback_idx: idx,
        };
        self.error_message = None;
        self.status_message = None;
        self.sync_file_from_active_draft();
        self.sync_form_from_selection();
        true
    }

    /// Lists all merged block rules — including Pica's built-in endogenous rules
    /// (`:::fold`, `:::proof`, #598 M1.2) — with explicit provenance badges.
    #[must_use]
    pub(crate) fn merged_block_entries(&self) -> Vec<LibraryRuleEntry> {
        let report = self.merged_check_report();
        let mut entries = build_merged_entries(
            false,
            &self.draft_global.custom_syntax.block,
            &self.draft_workspace.block,
            &report,
            |r| (&r.id, &r.name, format!(":::{}", r.fence_type), r.enabled),
        );
        let builtins = CustomSyntaxRuleSet::builtin_endogenous().block;
        for builtin in builtins {
            let fence_match = format!(":::{}", builtin.fence_type);
            if let Some(existing) = entries.iter_mut().find(|e| {
                e.id.eq_ignore_ascii_case(&builtin.id)
                    || e.summary.eq_ignore_ascii_case(&fence_match)
            }) {
                existing.provenance = RuleProvenance::BuiltinOverride;
            } else {
                entries.push(LibraryRuleEntry {
                    is_inline: false,
                    id: builtin.id,
                    name: builtin.name,
                    summary: fence_match,
                    enabled: builtin.enabled,
                    provenance: RuleProvenance::BuiltinDefault,
                    has_error: false,
                });
            }
        }
        entries
    }

    /// Requests switching scope; when dirty, arms [`PendingStudioGuard::SwitchScope`]
    /// instead of silently discarding or mixing scopes.
    pub(crate) fn request_scope_switch(
        &mut self,
        target: StudioScope,
        has_workspace: bool,
    ) -> bool {
        if target == self.scope || (target == StudioScope::Workspace && !has_workspace) {
            return false;
        }
        if self.is_dirty() {
            self.pending_guard = Some(PendingStudioGuard::SwitchScope(target));
            return false;
        }
        self.apply_scope_switch_unchecked(target);
        true
    }

    pub(crate) fn apply_scope_switch_unchecked(&mut self, target: StudioScope) {
        self.scope = target;
        self.pending_guard = None;
        self.file_error = None;
        self.file_dirty = false;
        self.error_message = None;
        self.status_message = None;
        self.form.hex_error = None;
        self.sync_file_from_active_draft();
        self.sync_form_from_selection();
    }

    /// Switches between Visual and File views over the same canonical draft.
    /// Never overwrites user TOML text when `file_error.is_some()`.
    pub(crate) fn set_view_mode(&mut self, mode: StudioViewMode) {
        if self.view_mode == mode {
            return;
        }
        if mode == StudioViewMode::File && self.file_error.is_none() {
            self.sync_file_from_active_draft();
        }
        self.view_mode = mode;
        if mode == StudioViewMode::File {
            self.narrow_tab = StudioNarrowTab::Inspector;
        }
    }

    pub(crate) fn select(&mut self, selection: StudioSelection) {
        self.selection = selection;
        self.spacing_open = false;
        self.color_slot = (crate::style_customizer::StyleColorSlot::Foreground, false);
        self.comparing = false;
        self.form.hex_error = None;
        self.sync_form_from_selection();
    }

    #[must_use]
    pub(crate) fn active_scope_toml(&self) -> String {
        match self.scope {
            StudioScope::Global => self.draft_global.to_toml().unwrap_or_default(),
            StudioScope::Workspace => self.draft_workspace.to_toml().unwrap_or_default(),
        }
    }

    pub(crate) fn sync_file_from_active_draft(&mut self) {
        if self.file_error.is_some() {
            return;
        }
        self.file_edit = TextEdit::new(self.active_scope_toml());
        self.file_dirty = false;
    }

    /// Parses and validates `self.file_edit.text` strictly through Serde +
    /// `pica-settings` + `pica-markdown` conflict checker.
    pub(crate) fn on_file_text_changed(&mut self) -> bool {
        self.file_dirty = true;
        self.status_message = None;
        let raw = self.file_edit.text.clone();
        match self.scope {
            StudioScope::Global => match GlobalSyntaxFileDoc::from_toml(&raw) {
                Ok(parsed) => {
                    self.draft_global = parsed;
                    self.file_error = None;
                    self.error_message = None;
                    self.reconcile_selection_after_edit();
                    self.sync_form_from_selection();
                    true
                }
                Err(err) => {
                    self.error_message = Some(err.display_line());
                    self.file_error = Some(err);
                    false
                }
            },
            StudioScope::Workspace => match parse_workspace_toml(&raw) {
                Ok(parsed) => {
                    self.draft_workspace = parsed;
                    self.file_error = None;
                    self.error_message = None;
                    self.reconcile_selection_after_edit();
                    self.sync_form_from_selection();
                    true
                }
                Err(err) => {
                    self.error_message = Some(err.display_line());
                    self.file_error = Some(err);
                    false
                }
            },
        }
    }

    /// Validates the active scope before any disk write; blocks save on any
    /// TOML parse error, out-of-range numeric draft, invalid color, or conflict.
    pub(crate) fn validate_active_scope_for_save(&self, has_workspace: bool) -> Result<(), String> {
        if let Some(err) = &self.file_error {
            return Err(err.display_line());
        }
        if let Some(err) = &self.form.hex_error {
            return Err(err.clone());
        }
        if let Some(err) = self.active_numeric_error() {
            return Err(err);
        }
        match self.scope {
            StudioScope::Global => {
                self.draft_global
                    .styles
                    .validate()
                    .map_err(|e| e.to_string())?;
                self.draft_global
                    .custom_syntax
                    .validate()
                    .map_err(|e| e.to_string())?;
                check_rules_blocking(&self.draft_global.custom_syntax).map_err(|e| e.message)?;
            }
            StudioScope::Workspace => {
                if !has_workspace {
                    return Err(crate::i18n::tr("syntax_studio.workspace_disabled_reason"));
                }
                self.draft_workspace.validate().map_err(|e| e.to_string())?;
                check_rules_blocking(&self.draft_workspace).map_err(|e| e.message)?;
            }
        }
        let active_ids: BTreeSet<String> = self
            .active_scope_rules()
            .inline
            .iter()
            .map(|r| r.id.to_ascii_lowercase())
            .chain(
                self.active_scope_rules()
                    .block
                    .iter()
                    .map(|r| r.id.to_ascii_lowercase()),
            )
            .collect();
        if let Some(conflict) = self.merged_check_report().errors().find(|c| {
            active_ids.contains(&c.rule_id.to_ascii_lowercase())
                || c.other_rule_id
                    .as_deref()
                    .is_some_and(|o| active_ids.contains(&o.to_ascii_lowercase()))
        }) {
            return Err(format!("[{}] {}", conflict.rule_id, conflict.reason));
        }
        Ok(())
    }

    pub(crate) fn mark_active_scope_saved(&mut self, committed_global: Option<&Settings>) {
        match self.scope {
            StudioScope::Global => {
                if let Some(s) = committed_global {
                    let g = GlobalSyntaxFileDoc::from_settings(s);
                    self.baseline_global = g.clone();
                    self.draft_global = g;
                } else {
                    self.baseline_global = self.draft_global.clone();
                }
            }
            StudioScope::Workspace => self.baseline_workspace = self.draft_workspace.clone(),
        }
        self.file_error = None;
        self.file_dirty = false;
        self.error_message = None;
        self.form.hex_error = None;
        self.sync_file_from_active_draft();
        self.sync_form_from_selection();
        self.status_message = Some(match self.scope {
            StudioScope::Global => crate::i18n::tr("syntax_studio.saved_global"),
            StudioScope::Workspace => crate::i18n::tr("syntax_studio.saved_workspace"),
        });
    }

    pub(crate) fn discard_active_scope(&mut self) {
        match self.scope {
            StudioScope::Global => self.draft_global = self.baseline_global.clone(),
            StudioScope::Workspace => self.draft_workspace = self.baseline_workspace.clone(),
        }
        self.file_error = None;
        self.file_dirty = false;
        self.error_message = None;
        self.status_message = None;
        self.form.hex_error = None;
        self.pending_guard = None;
        self.reconcile_selection_after_edit();
        self.sync_file_from_active_draft();
        self.sync_form_from_selection();
    }

    pub(crate) fn ensure_sample_contains(&mut self, needle: &str, snippet: &str) {
        if self.sample_markdown.text.contains(needle) {
            return;
        }
        let mut next = self.sample_markdown.text.trim_end().to_owned();
        if !next.is_empty() {
            next.push_str("\n\n");
        }
        next.push_str(snippet);
        self.sample_markdown = TextEdit::new(next);
    }

    pub(crate) fn ensure_sample_for_block_preset(
        &mut self,
        preset: super::model::CustomBlockPreset,
    ) {
        let (needle, snippet) = match preset {
            super::model::CustomBlockPreset::Fold => (
                ":::fold",
                ":::fold 展开详情\n折叠块中的正文，支持 **粗体** 与公式。\n:::",
            ),
            super::model::CustomBlockPreset::Card => (
                ":::card",
                ":::card 信息卡片\n自定义排版块内容，支持圆角、边框与导出降级。\n:::",
            ),
            super::model::CustomBlockPreset::Columns => (
                ":::columns",
                ":::columns 双栏对比\n左栏说明内容。\n---\n右栏补充内容。\n:::",
            ),
        };
        self.ensure_sample_contains(needle, snippet);
    }
}

fn build_merged_entries<T>(
    is_inline: bool,
    global: &[T],
    workspace: &[T],
    report: &SyntaxCheckReport,
    extract: impl Fn(&T) -> (&str, &str, String, bool),
) -> Vec<LibraryRuleEntry> {
    let err_ids: BTreeSet<String> = report
        .errors()
        .map(|c| c.rule_id.to_ascii_lowercase())
        .collect();
    let mut out = Vec::new();
    for g in global {
        let (gid, _, _, _) = extract(g);
        if let Some(w) = workspace
            .iter()
            .find(|r| extract(r).0.eq_ignore_ascii_case(gid))
        {
            let (id, name, summary, enabled) = extract(w);
            out.push(LibraryRuleEntry {
                is_inline,
                id: id.to_owned(),
                name: name.to_owned(),
                summary,
                enabled,
                provenance: RuleProvenance::WorkspaceOverride,
                has_error: err_ids.contains(&id.to_ascii_lowercase()),
            });
        } else {
            let (id, name, summary, enabled) = extract(g);
            out.push(LibraryRuleEntry {
                is_inline,
                id: id.to_owned(),
                name: name.to_owned(),
                summary,
                enabled,
                provenance: RuleProvenance::Global,
                has_error: err_ids.contains(&id.to_ascii_lowercase()),
            });
        }
    }
    for w in workspace {
        let (wid, name, summary, enabled) = extract(w);
        if !global
            .iter()
            .any(|g| extract(g).0.eq_ignore_ascii_case(wid))
        {
            out.push(LibraryRuleEntry {
                is_inline,
                id: wid.to_owned(),
                name: name.to_owned(),
                summary,
                enabled,
                provenance: RuleProvenance::Workspace,
                has_error: err_ids.contains(&wid.to_ascii_lowercase()),
            });
        }
    }
    out
}
