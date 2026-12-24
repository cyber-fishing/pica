//! Built-in endogenous custom syntax rules (`:::fold`, `:::proof`) active
//! without requiring a workspace `.pica-syntax.toml` file, yet cleanly
//! overridable by user rules in global settings or `.pica-syntax.toml`.

use super::schema::{BlockExportStrategy, CustomBlockKind, CustomBlockRule, CustomSyntaxRuleSet};

impl CustomBlockRule {
    /// Quiet `#583` editorial built-in rule for `:::fold 标题 ... :::`.
    ///
    /// Collapses by default to a single title line in Live/Reading modes and
    /// degrades to `<details><summary>` in HTML or portable blockquotes in
    /// Markdown/PDF export.
    #[must_use]
    pub fn builtin_fold() -> Self {
        Self {
            id: "builtin-fold".to_owned(),
            name: "折叠选读".to_owned(),
            enabled: true,
            kind: CustomBlockKind::Fenced,
            fence_type: "fold".to_owned(),
            background: None,
            border_color: None,
            border_radius: Some(0.0),
            accent_bar_color: Some("muted".to_owned()),
            top_bar: Some(false),
            collapsible: Some(true),
            default_collapsed: Some(true),
            margin_y: Some(6.0),
            padding_x: Some(14.0),
            padding_y: Some(4.0),
            max_width: None,
            columns: None,
            export: BlockExportStrategy::HtmlDetails,
            ..Self::preset_card()
        }
    }

    /// Quiet `#583` editorial built-in rule for `:::proof 标题 ... :::`.
    ///
    /// Designed for optional mathematical proofs and derivations: collapses by
    /// default to a single title line and degrades cleanly across HTML,
    /// Markdown, and PDF exports.
    #[must_use]
    pub fn builtin_proof() -> Self {
        Self {
            id: "builtin-proof".to_owned(),
            name: "证明".to_owned(),
            fence_type: "proof".to_owned(),
            ..Self::builtin_fold()
        }
    }
}

impl CustomSyntaxRuleSet {
    /// Pica's endogenous zero-config custom block rules (`:::fold`, `:::proof`).
    #[must_use]
    pub fn builtin_endogenous() -> Self {
        Self {
            inline: Vec::new(),
            block: vec![
                CustomBlockRule::builtin_fold(),
                CustomBlockRule::builtin_proof(),
            ],
        }
    }

    /// Returns a rule set that prepends Pica's built-in endogenous rules
    /// (`:::fold`, `:::proof`) unless `self` already defines a rule with the
    /// same `id` or an enabled rule targeting the same `fence_type`.
    #[must_use]
    pub fn with_builtin_defaults(&self) -> Self {
        let mut block = Vec::with_capacity(self.block.len() + 2);
        for builtin in Self::builtin_endogenous().block {
            let overridden = self.block.iter().any(|r| {
                r.id.eq_ignore_ascii_case(&builtin.id)
                    || (r.enabled
                        && r.kind == builtin.kind
                        && r.fence_type
                            .trim()
                            .eq_ignore_ascii_case(builtin.fence_type.trim()))
            });
            if !overridden {
                block.push(builtin);
            }
        }
        block.extend(self.block.iter().cloned());
        Self {
            inline: self.inline.clone(),
            block,
        }
    }
}
