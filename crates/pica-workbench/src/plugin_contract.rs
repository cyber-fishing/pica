//! Single-source plugin contract metadata, budget constants, permission/op
//! lookup helpers, and `__guide()` serialization.
//!
//! All contract tables are generated from `crates/pica-workbench/plugin-contract.json`
//! via `scripts/check-plugin-contract.py --generate` and verified against drift
//! in `./scripts/check.sh`.

use std::fmt::Write as _;

include!("plugin_contract_gen.rs");

/// Looks up a declared permission specification by stable ID.
#[must_use]
pub fn permission_spec(id: &str) -> Option<&'static ContractPermission> {
    CONTRACT_PERMISSIONS.iter().find(|perm| perm.id == id)
}

/// Looks up an allowed `__pica(op, json)` semantic operation by ID.
#[must_use]
pub fn operation_spec(op: &str) -> Option<&'static ContractOperation> {
    CONTRACT_OPERATIONS.iter().find(|entry| entry.id == op)
}

/// Looks up a subscribable host event specification by ID.
#[must_use]
pub fn event_spec(id: &str) -> Option<&'static ContractEvent> {
    CONTRACT_EVENTS.iter().find(|entry| entry.id == id)
}

/// Looks up a UI contribution slot specification by ID.
#[must_use]
pub fn ui_slot_spec(id: &str) -> Option<&'static ContractUiSlot> {
    CONTRACT_UI_SLOTS.iter().find(|entry| entry.id == id)
}

/// Looks up a whitelisted `@rune/ui` native component by name.
#[must_use]
pub fn ui_component_spec(name: &str) -> Option<&'static ContractUiComponent> {
    CONTRACT_UI_COMPONENTS
        .iter()
        .find(|entry| entry.name == name)
}

/// Returns `true` when `id` is a high-risk permission requiring content-hash
/// bound user approval (or when `id` is unknown — fail closed!).
#[must_use]
pub fn requires_content_hash_trust(id: &str) -> bool {
    permission_spec(id).is_none_or(|perm| perm.requires_content_hash_trust)
}

/// Returns `true` iff `op` is a known contract operation and `granted_permissions`
/// includes its required permission.
#[must_use]
pub fn is_operation_permitted(op: &str, granted_permissions: &[String]) -> bool {
    let Some(spec) = operation_spec(op) else {
        return false;
    };
    granted_permissions
        .iter()
        .any(|perm| perm == spec.required_permission)
}

/// Renders a compact JSON payload returned by the sandbox `__guide()` primitive
/// directly from the compiled single-source contract tables.
#[must_use]
pub fn render_guide_json() -> String {
    let mut out = String::with_capacity(2048);
    let _ = write!(
        out,
        "{{\"schema_version\":{},\"contract_name\":\"{}\",\"budgets\":{{\"slice_ms\":{},\"thread_cpu_timeout_ms\":{},\"max_heap_bytes\":{},\"max_output_bytes\":{},\"max_print_bytes\":{},\"payload_max_depth\":{},\"payload_max_nodes\":{},\"payload_max_bytes\":{}}},\"operations\":[",
        CONTRACT_SCHEMA_VERSION,
        CONTRACT_NAME,
        SLICE_MS,
        THREAD_CPU_TIMEOUT_MS,
        MAX_HEAP_BYTES,
        MAX_OUTPUT_BYTES,
        MAX_PRINT_BYTES,
        PAYLOAD_MAX_DEPTH,
        PAYLOAD_MAX_NODES,
        PAYLOAD_MAX_BYTES,
    );
    for (idx, op) in CONTRACT_OPERATIONS.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"id\":\"{}\",\"permission\":\"{}\",\"mutating\":{},\"supports_dry_run\":{}}}",
            op.id, op.required_permission, op.mutating, op.supports_dry_run
        );
    }
    out.push_str("]}");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_contract_budgets_and_tables_match_spec() {
        assert_eq!(CONTRACT_SCHEMA_VERSION, 1);
        assert_eq!(SLICE_MS, 50);
        assert_eq!(THREAD_CPU_TIMEOUT_MS, 100);
        assert_eq!(MAX_HEAP_BYTES, 4 * 1024 * 1024);
        assert_eq!(MAX_OUTPUT_BYTES, 128 * 1024);
        assert_eq!(MAX_PRINT_BYTES, 2 * 1024 * 1024);
        assert_eq!(PAYLOAD_MAX_DEPTH, 16);
        assert_eq!(PAYLOAD_MAX_NODES, 4096);
        assert_eq!(PAYLOAD_MAX_BYTES, 256 * 1024);

        for op in CONTRACT_OPERATIONS {
            assert!(
                permission_spec(op.required_permission).is_some(),
                "operation {} references unknown permission {}",
                op.id,
                op.required_permission
            );
        }
        for slot in CONTRACT_UI_SLOTS {
            assert!(
                permission_spec(slot.required_permission).is_some(),
                "slot {} references unknown permission {}",
                slot.id,
                slot.required_permission
            );
        }

        assert!(requires_content_hash_trust("fs.read_dir"));
        assert!(requires_content_hash_trust("net.http"));
        assert!(requires_content_hash_trust("process.exec"));
        assert!(requires_content_hash_trust("secrets.proxy"));
        assert!(requires_content_hash_trust("unknown.permission"));
        assert!(!requires_content_hash_trust("doc.read"));

        let granted = vec!["doc.read".to_owned()];
        assert!(is_operation_permitted("doc.read", &granted));
        assert!(!is_operation_permitted("doc.apply_edits", &granted));
        assert!(!is_operation_permitted("nonexistent.op", &granted));

        let guide = render_guide_json();
        assert!(guide.contains("\"slice_ms\":50"));
        assert!(guide.contains("\"doc.read\""));
    }
}
