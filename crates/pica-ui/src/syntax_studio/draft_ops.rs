//! Built-in style mutations, custom rule CRUD, form synchronization, and
//! field validation helpers on [`SyntaxStudioState`].

use pica_markdown::{CustomBlockKind, CustomBlockRule, CustomInlineRule};
use pica_settings::{
    BlockExportStrategySetting, InlineExportStrategySetting, StylePresetId, SyntaxStylesSettings,
    is_valid_color_spec,
};
use rune::TextEdit;

use super::draft::SyntaxStudioState;
use super::model::{
    CustomBlockPreset, SPEC_BLOCK_BORDER_BOTTOM, SPEC_BLOCK_BORDER_LEFT, SPEC_BLOCK_LH,
    SPEC_BLOCK_MARGIN, SPEC_BLOCK_PADDING_X, SPEC_BLOCK_PADDING_Y, SPEC_BLOCK_RADIUS,
    SPEC_BLOCK_SCALE, SPEC_CUSTOM_BLOCK_COLUMNS, SPEC_CUSTOM_BLOCK_MARGIN_Y,
    SPEC_CUSTOM_BLOCK_MAX_WIDTH, SPEC_CUSTOM_BLOCK_PADDING_X, SPEC_CUSTOM_BLOCK_PADDING_Y,
    SPEC_CUSTOM_BLOCK_RADIUS, SPEC_CUSTOM_INLINE_RADIUS, SPEC_CUSTOM_INLINE_SCALE,
    SPEC_INLINE_RADIUS, SPEC_INLINE_SCALE, StudioScope, StudioSelection, builtin_block_defaults,
    sync_num,
};
use crate::style_customizer::{StyleColorSlot, SyntaxStyleTarget};

impl SyntaxStudioState {
    pub(crate) fn apply_style_preset(&mut self, preset: StylePresetId) -> bool {
        if self.scope != StudioScope::Global {
            return false;
        }
        self.draft_global.accent = Some(preset.accent());
        self.draft_global.styles = preset.syntax_styles();
        self.error_message = None;
        self.status_message = None;
        self.sync_file_from_active_draft();
        self.sync_form_from_selection();
        true
    }

    pub(crate) fn update_styles_live(
        &mut self,
        mutate: impl FnOnce(&mut SyntaxStylesSettings),
    ) -> bool {
        if self.scope != StudioScope::Global {
            return false;
        }
        mutate(&mut self.draft_global.styles);
        self.error_message = None;
        self.status_message = None;
        self.sync_file_from_active_draft();
        true
    }

    pub(crate) fn update_styles(&mut self, mutate: impl FnOnce(&mut SyntaxStylesSettings)) -> bool {
        if !self.update_styles_live(mutate) {
            return false;
        }
        self.sync_form_from_selection();
        true
    }

    pub(crate) fn reset_selected_builtin_style(&mut self) -> bool {
        let StudioSelection::Builtin(target) = self.selection else {
            return false;
        };
        self.update_styles(|s| {
            if let Some(i) = target.inline_mut(s) {
                *i = Default::default();
            } else if let Some(b) = target.block_mut(s) {
                *b = Default::default();
            }
        })
    }

    pub(crate) fn reset_all_builtin_styles(&mut self) -> bool {
        self.update_styles(|s| *s = SyntaxStylesSettings::default())
    }

    pub(crate) fn add_custom_inline_preset(&mut self) {
        let id = self.merged_custom_rules().next_unique_id("focus-tag");
        let rule = CustomInlineRule {
            id: id.clone(),
            ..CustomInlineRule::default()
        };
        let rules = self.active_scope_rules_mut();
        let idx = rules.inline.len();
        rules.inline.push(rule);
        self.selection = StudioSelection::CustomInline {
            id,
            fallback_idx: idx,
        };
        self.ensure_sample_contains("@@", "示例行内标记：@@重点标记@@ 与 `@@代码内跳过@@`。");
        self.error_message = None;
        self.status_message = None;
        self.sync_file_from_active_draft();
        self.sync_form_from_selection();
    }

    pub(crate) fn add_custom_block_preset(&mut self, preset: CustomBlockPreset) {
        let (base_id, mut rule) = preset.build_rule();
        let id = self.merged_custom_rules().next_unique_id(base_id);
        rule.id = id.clone();
        let rules = self.active_scope_rules_mut();
        let idx = rules.block.len();
        rules.block.push(rule);
        self.selection = StudioSelection::CustomBlock {
            id,
            fallback_idx: idx,
        };
        self.ensure_sample_for_block_preset(preset);
        self.error_message = None;
        self.status_message = None;
        self.sync_file_from_active_draft();
        self.sync_form_from_selection();
    }

    pub(crate) fn duplicate_selected_custom_rule(&mut self) -> bool {
        let merged = self.merged_custom_rules();
        match self.selection.clone() {
            StudioSelection::CustomInline { id, fallback_idx } => {
                let Some(mut copy) = self.resolve_inline_rule(&id, fallback_idx).cloned() else {
                    return false;
                };
                let new_id = merged.next_unique_id(&copy.id);
                copy.id = new_id.clone();
                copy.name = format!("{} (Copy)", copy.name);
                let rules = self.active_scope_rules_mut();
                let idx = rules.inline.len();
                rules.inline.push(copy);
                self.selection = StudioSelection::CustomInline {
                    id: new_id,
                    fallback_idx: idx,
                };
            }
            StudioSelection::CustomBlock { id, fallback_idx } => {
                let Some(mut copy) = self.resolve_block_rule(&id, fallback_idx).cloned() else {
                    return false;
                };
                let new_id = merged.next_unique_id(&copy.id);
                copy.id = new_id.clone();
                copy.name = format!("{} (Copy)", copy.name);
                let rules = self.active_scope_rules_mut();
                let idx = rules.block.len();
                rules.block.push(copy);
                self.selection = StudioSelection::CustomBlock {
                    id: new_id,
                    fallback_idx: idx,
                };
            }
            StudioSelection::Builtin(_) => return false,
        }
        self.sync_file_from_active_draft();
        self.sync_form_from_selection();
        true
    }

    pub(crate) fn override_selected_in_workspace(&mut self, has_workspace: bool) -> bool {
        if !has_workspace || self.scope != StudioScope::Workspace {
            return false;
        }
        match self.selection.clone() {
            StudioSelection::CustomInline { id, .. } => {
                if self
                    .draft_workspace
                    .inline
                    .iter()
                    .any(|r| r.id.eq_ignore_ascii_case(&id))
                {
                    return false;
                }
                let Some(rule) = self
                    .draft_global
                    .custom_syntax
                    .inline
                    .iter()
                    .find(|r| r.id.eq_ignore_ascii_case(&id))
                    .cloned()
                else {
                    return false;
                };
                let idx = self.draft_workspace.inline.len();
                self.draft_workspace.inline.push(rule);
                self.selection = StudioSelection::CustomInline {
                    id,
                    fallback_idx: idx,
                };
            }
            StudioSelection::CustomBlock { id, .. } => {
                if self
                    .draft_workspace
                    .block
                    .iter()
                    .any(|r| r.id.eq_ignore_ascii_case(&id))
                {
                    return false;
                }
                let Some(rule) = self
                    .draft_global
                    .custom_syntax
                    .block
                    .iter()
                    .find(|r| r.id.eq_ignore_ascii_case(&id))
                    .cloned()
                else {
                    return false;
                };
                let idx = self.draft_workspace.block.len();
                self.draft_workspace.block.push(rule);
                self.selection = StudioSelection::CustomBlock {
                    id,
                    fallback_idx: idx,
                };
            }
            StudioSelection::Builtin(_) => return false,
        }
        self.sync_file_from_active_draft();
        self.sync_form_from_selection();
        true
    }

    pub(crate) fn toggle_custom_rule_by_id(&mut self, is_inline: bool, id: &str) -> bool {
        let rules = self.active_scope_rules_mut();
        let toggled = if is_inline {
            rules
                .inline
                .iter_mut()
                .find(|r| r.id.eq_ignore_ascii_case(id))
                .is_some_and(|r| {
                    r.enabled = !r.enabled;
                    true
                })
        } else {
            rules
                .block
                .iter_mut()
                .find(|r| r.id.eq_ignore_ascii_case(id))
                .is_some_and(|r| {
                    r.enabled = !r.enabled;
                    true
                })
        };
        if toggled {
            self.sync_file_from_active_draft();
        }
        toggled
    }

    pub(crate) fn delete_custom_rule_by_id(&mut self, is_inline: bool, id: &str) -> bool {
        let rules = self.active_scope_rules_mut();
        let before = if is_inline {
            rules.inline.len()
        } else {
            rules.block.len()
        };
        if is_inline {
            rules.inline.retain(|r| !r.id.eq_ignore_ascii_case(id));
        } else {
            rules.block.retain(|r| !r.id.eq_ignore_ascii_case(id));
        }
        let after = if is_inline {
            rules.inline.len()
        } else {
            rules.block.len()
        };
        if after == before {
            return false;
        }
        self.reconcile_selection_after_edit();
        self.sync_file_from_active_draft();
        self.sync_form_from_selection();
        true
    }

    #[must_use]
    pub(crate) fn editable_inline_index(&self, id: &str, fallback_idx: usize) -> Option<usize> {
        let list = &self.active_scope_rules().inline;
        list.iter()
            .position(|r| !id.is_empty() && r.id.eq_ignore_ascii_case(id))
            .or_else(|| (fallback_idx < list.len() && id.is_empty()).then_some(fallback_idx))
    }

    #[must_use]
    pub(crate) fn editable_block_index(&self, id: &str, fallback_idx: usize) -> Option<usize> {
        let list = &self.active_scope_rules().block;
        list.iter()
            .position(|r| !id.is_empty() && r.id.eq_ignore_ascii_case(id))
            .or_else(|| (fallback_idx < list.len() && id.is_empty()).then_some(fallback_idx))
    }

    #[must_use]
    pub(crate) fn resolve_inline_rule(
        &self,
        id: &str,
        fallback_idx: usize,
    ) -> Option<&CustomInlineRule> {
        if let Some(idx) = self.editable_inline_index(id, fallback_idx) {
            return self.active_scope_rules().inline.get(idx);
        }
        let other = match self.scope {
            StudioScope::Global => &self.draft_workspace.inline,
            StudioScope::Workspace => &self.draft_global.custom_syntax.inline,
        };
        other.iter().find(|r| r.id.eq_ignore_ascii_case(id))
    }

    #[must_use]
    pub(crate) fn resolve_block_rule(
        &self,
        id: &str,
        fallback_idx: usize,
    ) -> Option<&CustomBlockRule> {
        if let Some(idx) = self.editable_block_index(id, fallback_idx) {
            return self.active_scope_rules().block.get(idx);
        }
        let other = match self.scope {
            StudioScope::Global => &self.draft_workspace.block,
            StudioScope::Workspace => &self.draft_global.custom_syntax.block,
        };
        if let Some(found) = other.iter().find(|r| r.id.eq_ignore_ascii_case(id)) {
            return Some(found);
        }
        Self::builtin_endogenous_blocks()
            .iter()
            .find(|r| r.id.eq_ignore_ascii_case(id))
    }

    pub(crate) fn mutate_selected_inline(&mut self, f: impl FnOnce(&mut CustomInlineRule)) -> bool {
        let StudioSelection::CustomInline { id, fallback_idx } = self.selection.clone() else {
            return false;
        };
        let Some(idx) = self.editable_inline_index(&id, fallback_idx) else {
            return false;
        };
        let Some(rule) = self.active_scope_rules_mut().inline.get_mut(idx) else {
            return false;
        };
        f(rule);
        self.selection = StudioSelection::CustomInline {
            id: rule.id.clone(),
            fallback_idx: idx,
        };
        self.error_message = None;
        self.status_message = None;
        self.sync_file_from_active_draft();
        true
    }

    pub(crate) fn mutate_selected_block(&mut self, f: impl FnOnce(&mut CustomBlockRule)) -> bool {
        let StudioSelection::CustomBlock { id, fallback_idx } = self.selection.clone() else {
            return false;
        };
        let Some(idx) = self.editable_block_index(&id, fallback_idx) else {
            return false;
        };
        let Some(rule) = self.active_scope_rules_mut().block.get_mut(idx) else {
            return false;
        };
        f(rule);
        self.selection = StudioSelection::CustomBlock {
            id: rule.id.clone(),
            fallback_idx: idx,
        };
        self.error_message = None;
        self.status_message = None;
        self.sync_file_from_active_draft();
        true
    }

    pub(crate) fn apply_custom_text_fields(&mut self) -> bool {
        let opt_trim = |s: &str| {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_owned())
        };
        match self.selection.clone() {
            StudioSelection::CustomInline { .. } => {
                let id = self.form.rule_id.text.trim().to_owned();
                let name = self.form.rule_name.text.trim().to_owned();
                let start = opt_trim(&self.form.inline_start.text);
                let end = opt_trim(&self.form.inline_end.text);
                let pattern = opt_trim(&self.form.inline_pattern.text);
                let icon = (!self.form.inline_icon.text.is_empty())
                    .then(|| self.form.inline_icon.text.clone());
                self.mutate_selected_inline(|r| {
                    r.id = id;
                    r.name = name;
                    r.start = start;
                    r.end = end;
                    r.pattern = pattern;
                    r.icon_prefix = icon;
                })
            }
            StudioSelection::CustomBlock { .. } => {
                let id = self.form.rule_id.text.trim().to_owned();
                let name = self.form.rule_name.text.trim().to_owned();
                let fence_type = self.form.block_fence_type.text.trim().to_owned();
                self.mutate_selected_block(|r| {
                    r.id = id;
                    r.name = name;
                    r.fence_type = fence_type;
                })
            }
            StudioSelection::Builtin(_) => false,
        }
    }

    pub(crate) fn apply_color_input(&mut self, slot: StyleColorSlot, is_border: bool) -> bool {
        let raw = if is_border {
            self.form.hex_border.text.trim().to_owned()
        } else {
            match slot {
                StyleColorSlot::Foreground => self.form.hex_fg.text.trim().to_owned(),
                StyleColorSlot::Background => self.form.hex_bg.text.trim().to_owned(),
                StyleColorSlot::Accent => self.form.hex_accent.text.trim().to_owned(),
            }
        };
        let next_val = if raw.is_empty() {
            None
        } else if is_valid_color_spec(&raw) {
            Some(raw)
        } else {
            self.form.hex_error = Some(crate::i18n::tr("settings.style_hex_invalid"));
            return false;
        };
        self.form.hex_error = None;
        self.set_selected_color(slot, is_border, next_val)
    }

    pub(crate) fn set_selected_color(
        &mut self,
        slot: StyleColorSlot,
        is_border: bool,
        value: Option<String>,
    ) -> bool {
        self.form.hex_error = None;
        let ok = match self.selection.clone() {
            StudioSelection::Builtin(target) => self.update_styles(|s| {
                if let Some(i) = target.inline_mut(s) {
                    match slot {
                        StyleColorSlot::Foreground => i.color = value,
                        StyleColorSlot::Background => i.background = value,
                        StyleColorSlot::Accent => {}
                    }
                } else if let Some(b) = target.block_mut(s) {
                    match slot {
                        StyleColorSlot::Foreground => b.color = value,
                        StyleColorSlot::Background => b.background = value,
                        StyleColorSlot::Accent => b.accent_color = value,
                    }
                }
            }),
            StudioSelection::CustomInline { .. } => self.mutate_selected_inline(|r| match slot {
                StyleColorSlot::Foreground => r.color = value,
                StyleColorSlot::Background => r.background = value,
                StyleColorSlot::Accent => {}
            }),
            StudioSelection::CustomBlock { .. } => self.mutate_selected_block(|r| {
                if is_border {
                    r.border_color = value;
                } else {
                    match slot {
                        StyleColorSlot::Background => r.background = value,
                        StyleColorSlot::Accent => r.accent_bar_color = value,
                        StyleColorSlot::Foreground => {}
                    }
                }
            }),
        };
        if ok {
            self.sync_form_from_selection();
        }
        ok
    }

    #[must_use]
    pub(crate) fn active_numeric_error(&self) -> Option<String> {
        match &self.selection {
            StudioSelection::Builtin(target) if self.scope == StudioScope::Global => {
                if target.is_inline() {
                    SPEC_INLINE_SCALE
                        .live_error(&self.form.font_scale)
                        .or_else(|| SPEC_INLINE_RADIUS.live_error(&self.form.radius))
                } else {
                    SPEC_BLOCK_SCALE
                        .live_error(&self.form.font_scale)
                        .or_else(|| SPEC_BLOCK_LH.live_error(&self.form.line_height))
                        .or_else(|| SPEC_BLOCK_MARGIN.live_error(&self.form.margin_top))
                        .or_else(|| SPEC_BLOCK_MARGIN.live_error(&self.form.margin_bottom))
                        .or_else(|| SPEC_BLOCK_PADDING_X.live_error(&self.form.padding_x))
                        .or_else(|| SPEC_BLOCK_PADDING_Y.live_error(&self.form.padding_y))
                        .or_else(|| SPEC_BLOCK_BORDER_LEFT.live_error(&self.form.border_left))
                        .or_else(|| SPEC_BLOCK_BORDER_BOTTOM.live_error(&self.form.border_bottom))
                        .or_else(|| SPEC_BLOCK_RADIUS.live_error(&self.form.radius))
                }
            }
            StudioSelection::CustomInline { id, fallback_idx }
                if self.editable_inline_index(id, *fallback_idx).is_some() =>
            {
                SPEC_CUSTOM_INLINE_SCALE
                    .live_error(&self.form.font_scale)
                    .or_else(|| SPEC_CUSTOM_INLINE_RADIUS.live_error(&self.form.radius))
            }
            StudioSelection::CustomBlock { id, fallback_idx }
                if self.editable_block_index(id, *fallback_idx).is_some() =>
            {
                SPEC_CUSTOM_BLOCK_RADIUS
                    .live_error(&self.form.radius)
                    .or_else(|| SPEC_CUSTOM_BLOCK_MARGIN_Y.live_error(&self.form.margin_top))
                    .or_else(|| SPEC_CUSTOM_BLOCK_PADDING_X.live_error(&self.form.padding_x))
                    .or_else(|| SPEC_CUSTOM_BLOCK_PADDING_Y.live_error(&self.form.padding_y))
                    .or_else(|| SPEC_CUSTOM_BLOCK_MAX_WIDTH.live_error(&self.form.block_max_width))
                    .or_else(|| SPEC_CUSTOM_BLOCK_COLUMNS.live_error(&self.form.block_columns))
            }
            _ => None,
        }
    }

    pub(super) fn reconcile_selection_after_edit(&mut self) {
        match &self.selection {
            StudioSelection::Builtin(_) => {}
            StudioSelection::CustomInline { id, fallback_idx } => {
                if self.resolve_inline_rule(id, *fallback_idx).is_none() {
                    self.selection = StudioSelection::Builtin(SyntaxStyleTarget::Strong);
                }
            }
            StudioSelection::CustomBlock { id, fallback_idx } => {
                if self.resolve_block_rule(id, *fallback_idx).is_none() {
                    self.selection = StudioSelection::Builtin(SyntaxStyleTarget::Strong);
                }
            }
        }
    }

    pub(crate) fn sync_form_from_selection(&mut self) {
        self.form.hex_error = None;
        match self.selection.clone() {
            StudioSelection::Builtin(target) => self.sync_builtin_form(target),
            StudioSelection::CustomInline { id, fallback_idx } => {
                if let Some(r) = self.resolve_inline_rule(&id, fallback_idx).cloned() {
                    self.form.rule_id = TextEdit::new(r.id);
                    self.form.rule_name = TextEdit::new(r.name);
                    self.form.inline_start = TextEdit::new(r.start.unwrap_or_default());
                    self.form.inline_end = TextEdit::new(r.end.unwrap_or_default());
                    self.form.inline_pattern = TextEdit::new(r.pattern.unwrap_or_default());
                    self.form.inline_icon = TextEdit::new(r.icon_prefix.unwrap_or_default());
                    self.form.hex_fg = TextEdit::new(r.color.unwrap_or_default());
                    self.form.hex_bg = TextEdit::new(r.background.unwrap_or_default());
                    sync_num(
                        &mut self.form.font_scale,
                        SPEC_CUSTOM_INLINE_SCALE,
                        Some(f64::from(r.font_scale.unwrap_or(1.0))),
                    );
                    sync_num(
                        &mut self.form.radius,
                        SPEC_CUSTOM_INLINE_RADIUS,
                        Some(f64::from(r.border_radius.unwrap_or(4.0))),
                    );
                }
            }
            StudioSelection::CustomBlock { id, fallback_idx } => {
                if let Some(r) = self.resolve_block_rule(&id, fallback_idx).cloned() {
                    self.form.rule_id = TextEdit::new(r.id);
                    self.form.rule_name = TextEdit::new(r.name);
                    self.form.block_fence_type = TextEdit::new(r.fence_type);
                    self.form.hex_bg = TextEdit::new(r.background.unwrap_or_default());
                    self.form.hex_border = TextEdit::new(r.border_color.unwrap_or_default());
                    self.form.hex_accent = TextEdit::new(r.accent_bar_color.unwrap_or_default());
                    sync_num(
                        &mut self.form.radius,
                        SPEC_CUSTOM_BLOCK_RADIUS,
                        Some(f64::from(r.border_radius.unwrap_or(8.0))),
                    );
                    sync_num(
                        &mut self.form.margin_top,
                        SPEC_CUSTOM_BLOCK_MARGIN_Y,
                        Some(f64::from(r.margin_y.unwrap_or(10.0))),
                    );
                    sync_num(
                        &mut self.form.padding_x,
                        SPEC_CUSTOM_BLOCK_PADDING_X,
                        Some(f64::from(r.padding_x.unwrap_or(16.0))),
                    );
                    sync_num(
                        &mut self.form.padding_y,
                        SPEC_CUSTOM_BLOCK_PADDING_Y,
                        Some(f64::from(r.padding_y.unwrap_or(12.0))),
                    );
                    sync_num(
                        &mut self.form.block_max_width,
                        SPEC_CUSTOM_BLOCK_MAX_WIDTH,
                        r.max_width.map(f64::from),
                    );
                    sync_num(
                        &mut self.form.block_columns,
                        SPEC_CUSTOM_BLOCK_COLUMNS,
                        Some(f64::from(r.columns.unwrap_or(1))),
                    );
                }
            }
        }
    }

    fn sync_builtin_form(&mut self, target: SyntaxStyleTarget) {
        if let Some(i) = target.inline_ref(&self.draft_global.styles) {
            self.form.hex_fg = TextEdit::new(i.color.clone().unwrap_or_default());
            self.form.hex_bg = TextEdit::new(i.background.clone().unwrap_or_default());
            self.form.hex_accent = TextEdit::default();
            sync_num(
                &mut self.form.font_scale,
                SPEC_INLINE_SCALE,
                Some(f64::from(i.font_scale.unwrap_or(1.0))),
            );
            sync_num(
                &mut self.form.radius,
                SPEC_INLINE_RADIUS,
                Some(f64::from(i.radius.unwrap_or(3.0))),
            );
        } else if let Some(b) = target.block_ref(&self.draft_global.styles) {
            let (ds, dlh, dmt, dmb, dpx, dpy, dbl, dbb, dr) = builtin_block_defaults(target);
            self.form.hex_fg = TextEdit::new(b.color.clone().unwrap_or_default());
            self.form.hex_bg = TextEdit::new(b.background.clone().unwrap_or_default());
            self.form.hex_accent = TextEdit::new(b.accent_color.clone().unwrap_or_default());
            sync_num(
                &mut self.form.font_scale,
                SPEC_BLOCK_SCALE,
                Some(b.font_scale.map_or(ds, f64::from)),
            );
            sync_num(
                &mut self.form.line_height,
                SPEC_BLOCK_LH,
                Some(b.line_height.map_or(dlh, f64::from)),
            );
            sync_num(
                &mut self.form.margin_top,
                SPEC_BLOCK_MARGIN,
                Some(b.margin_top.map_or(dmt, f64::from)),
            );
            sync_num(
                &mut self.form.margin_bottom,
                SPEC_BLOCK_MARGIN,
                Some(b.margin_bottom.map_or(dmb, f64::from)),
            );
            sync_num(
                &mut self.form.padding_x,
                SPEC_BLOCK_PADDING_X,
                Some(b.padding_x.map_or(dpx, f64::from)),
            );
            sync_num(
                &mut self.form.padding_y,
                SPEC_BLOCK_PADDING_Y,
                Some(b.padding_y.map_or(dpy, f64::from)),
            );
            sync_num(
                &mut self.form.border_left,
                SPEC_BLOCK_BORDER_LEFT,
                Some(b.border_left.map_or(dbl, f64::from)),
            );
            sync_num(
                &mut self.form.border_bottom,
                SPEC_BLOCK_BORDER_BOTTOM,
                Some(b.border_bottom.map_or(dbb, f64::from)),
            );
            sync_num(
                &mut self.form.radius,
                SPEC_BLOCK_RADIUS,
                Some(b.radius.map_or(dr, f64::from)),
            );
        }
    }

    pub(crate) fn set_custom_inline_export(
        &mut self,
        strategy: InlineExportStrategySetting,
    ) -> bool {
        self.mutate_selected_inline(|r| r.export = strategy)
    }

    pub(crate) fn set_custom_block_kind(&mut self, kind: CustomBlockKind) -> bool {
        self.mutate_selected_block(|r| r.kind = kind)
    }

    pub(crate) fn set_custom_block_export(&mut self, strategy: BlockExportStrategySetting) -> bool {
        self.mutate_selected_block(|r| r.export = strategy)
    }
}
