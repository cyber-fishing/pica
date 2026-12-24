//! Deterministic paper-matrix generator (`docs/ui-action-matrix.zh-CN.md`) and
//! duplicate-policy auditor over [`super::CANONICAL_UI_MIRROR`] (#598 M2.1).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::{
    CANONICAL_UI_MIRROR, DuplicatePolicy, SurfaceRegion, TargetScope, controls_for_region,
};

/// One illegal duplicate `(action_id, scope)` binding inside [`CANONICAL_UI_MIRROR`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirrorDuplicateConflict {
    /// Conflicting semantic action ID.
    pub action_id: &'static str,
    /// Conflicting target scope.
    pub scope: TargetScope,
    /// Element keys sharing the conflicting `(action_id, scope)` pair.
    pub keys: Vec<&'static str>,
}

/// Checks that no two `DuplicatePolicy::Forbidden` entries in [`CANONICAL_UI_MIRROR`]
/// share the same `(action_id, scope)`.
#[must_use]
pub fn audit_mirror_duplicates() -> Vec<MirrorDuplicateConflict> {
    let mut grouped: BTreeMap<(&'static str, TargetScope), Vec<(&'static str, DuplicatePolicy)>> =
        BTreeMap::new();
    for spec in CANONICAL_UI_MIRROR {
        grouped
            .entry((spec.action_id, spec.scope))
            .or_default()
            .push((spec.key, spec.duplicate_policy));
    }
    let mut conflicts = Vec::new();
    for ((action_id, scope), entries) in grouped {
        if entries.len() > 1
            && entries
                .iter()
                .any(|(_, p)| matches!(p, DuplicatePolicy::Forbidden))
        {
            conflicts.push(MirrorDuplicateConflict {
                action_id,
                scope,
                keys: entries.into_iter().map(|(k, _)| k).collect(),
            });
        }
    }
    conflicts
}

/// Generates the canonical human-auditable Markdown matrix written to
/// `docs/ui-action-matrix.zh-CN.md` (verified byte-for-byte in CI tests).
#[must_use]
pub fn render_ui_action_matrix_markdown() -> String {
    let mut out = String::new();
    out.push_str("# Pica 交互控件与语义动作总表（UI Action Matrix）\n\n");
    out.push_str("> **自动生成 · 单一事实源**：本表直接由 `crates/pica-workbench/src/ui_mirror/catalog.rs` 确定性生成，并由 CI 零漂移校验守护（详见 [#598](https://github.com/cyber-fishing/pica/issues/598)）。\n\n");
    let _ = writeln!(
        out,
        "总计登记 **{}** 个核心交互控件，覆盖全部 **{}** 个固定区域（`SurfaceRegion`）。\n",
        CANONICAL_UI_MIRROR.len(),
        SurfaceRegion::ALL.len()
    );

    for region in SurfaceRegion::ALL {
        let items: Vec<_> = controls_for_region(region).collect();
        let _ = writeln!(
            out,
            "## {}（常驻预算上限 ≤ {}，当前 {} 项）\n",
            region.title(),
            region.control_budget(),
            items.len()
        );
        out.push_str(
            "| Key | Action ID | 作用域 | 业务路径 | 点击深度 | 重复策略 | 适用模式 | 说明 |\n",
        );
        out.push_str("| --- | --- | --- | --- | :---: | --- | --- | --- |\n");
        for c in items {
            let policy = match c.duplicate_policy {
                DuplicatePolicy::Forbidden => "`Forbidden`".to_owned(),
                DuplicatePolicy::IntentionalAlias(reason) => {
                    format!("`IntentionalAlias` ({reason})")
                }
            };
            let _ = writeln!(
                out,
                "| `{}` | `{}` | `{}` | `{}` | {} | {} | {} | {} |",
                c.key,
                c.action_id,
                c.scope.slug(),
                c.business_path.slug(),
                c.click_depth,
                policy,
                c.modes.label(),
                c.label_zh,
            );
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_ui_mirror_has_zero_forbidden_duplicates_and_covers_all_8_regions() {
        let conflicts = audit_mirror_duplicates();
        assert!(
            conflicts.is_empty(),
            "forbidden duplicate controls in CANONICAL_UI_MIRROR: {conflicts:?}"
        );
        for region in SurfaceRegion::ALL {
            assert!(
                controls_for_region(region).next().is_some(),
                "region {region:?} must declare at least one canonical control"
            );
        }
    }

    #[test]
    fn docs_ui_action_matrix_matches_canonical_mirror_without_drift() {
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let doc_path = manifest_dir
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root")
            .join("docs/ui-action-matrix.zh-CN.md");
        let on_disk = std::fs::read_to_string(&doc_path)
            .unwrap_or_else(|e| panic!("missing generated matrix {}: {e}", doc_path.display()));
        let expected = render_ui_action_matrix_markdown();
        assert_eq!(
            on_disk, expected,
            "docs/ui-action-matrix.zh-CN.md drifted from pica-workbench::ui_mirror::catalog"
        );
    }
}
