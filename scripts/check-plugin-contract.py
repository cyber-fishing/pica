#!/usr/bin/env python3
"""Generate and drift-check Pica's single-source plugin contract artifacts.

Reads `crates/pica-workbench/plugin-contract.json` and produces:
1. `crates/pica-workbench/pica.d.ts` (TypeScript SDK & `@rune/ui` declarations)
2. `crates/pica-workbench/src/plugin_contract_gen.rs` (Rust contract metadata & budgets)
"""

from __future__ import annotations

import argparse
import difflib
import json
from pathlib import Path
import sys
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_CONTRACT = REPO_ROOT / "crates/pica-workbench/plugin-contract.json"
DEFAULT_DTS = REPO_ROOT / "crates/pica-workbench/pica.d.ts"
DEFAULT_RUST = REPO_ROOT / "crates/pica-workbench/src/plugin_contract_gen.rs"

REQUIRED_BUDGET_KEYS = (
    "slice_ms",
    "thread_cpu_timeout_ms",
    "max_heap_bytes",
    "max_output_bytes",
    "max_print_bytes",
    "payload_max_depth",
    "payload_max_nodes",
    "payload_max_bytes",
    "dormant_queue_max_bytes",
    "max_consecutive_failures",
)

ALLOWED_RISKS = {"low", "medium", "high"}


def rust_str(value: str) -> str:
    """Format a Python string as a Rust string literal."""
    return json.dumps(value, ensure_ascii=False)


def rust_int_literal(value: int) -> str:
    """Format an integer with rustfmt-style underscores for readability when large."""
    if value >= 10_000:
        return f"{value:_}"
    return str(value)


def validate_contract(contract: dict[str, Any]) -> list[str]:
    """Validate internal consistency of plugin-contract.json."""
    errors: list[str] = []
    if not isinstance(contract.get("schema_version"), int) or contract["schema_version"] < 1:
        errors.append("schema_version must be a positive integer")
    if not isinstance(contract.get("contract_name"), str) or not contract["contract_name"].strip():
        errors.append("contract_name must be a non-empty string")

    budgets = contract.get("budgets")
    if not isinstance(budgets, dict):
        errors.append("budgets must be an object")
    else:
        for key in REQUIRED_BUDGET_KEYS:
            val = budgets.get(key)
            if not isinstance(val, int) or val <= 0:
                errors.append(f"budgets.{key} must be a positive integer")

    backends = contract.get("backends")
    if not isinstance(backends, list) or not backends or not all(isinstance(b, str) and b for b in backends):
        errors.append("backends must be a non-empty list of strings")

    permissions = contract.get("permissions")
    perm_ids: set[str] = set()
    if not isinstance(permissions, list) or not permissions:
        errors.append("permissions must be a non-empty list")
    else:
        for entry in permissions:
            pid = entry.get("id")
            risk = entry.get("risk")
            if not isinstance(pid, str) or not pid:
                errors.append("permission entry missing string id")
                continue
            if pid in perm_ids:
                errors.append(f"duplicate permission id '{pid}'")
            perm_ids.add(pid)
            if risk not in ALLOWED_RISKS:
                errors.append(f"permission '{pid}' has invalid risk '{risk}'")
            if not isinstance(entry.get("requires_content_hash_trust"), bool):
                errors.append(f"permission '{pid}' missing bool requires_content_hash_trust")
            if risk == "high" and not entry.get("requires_content_hash_trust"):
                errors.append(f"high-risk permission '{pid}' must set requires_content_hash_trust=true")

    operations = contract.get("operations")
    op_ids: set[str] = set()
    if not isinstance(operations, list) or not operations:
        errors.append("operations must be a non-empty list")
    else:
        for entry in operations:
            oid = entry.get("id")
            if not isinstance(oid, str) or not oid:
                errors.append("operation entry missing string id")
                continue
            if oid in op_ids:
                errors.append(f"duplicate operation id '{oid}'")
            op_ids.add(oid)
            req_perm = entry.get("required_permission")
            if req_perm not in perm_ids:
                errors.append(f"operation '{oid}' references unknown permission '{req_perm}'")
            if not isinstance(entry.get("mutating"), bool):
                errors.append(f"operation '{oid}' missing bool mutating")
            if not isinstance(entry.get("supports_dry_run"), bool):
                errors.append(f"operation '{oid}' missing bool supports_dry_run")

    events = contract.get("events")
    event_ids: set[str] = set()
    if not isinstance(events, list) or not events:
        errors.append("events must be a non-empty list")
    else:
        for entry in events:
            eid = entry.get("id")
            if not isinstance(eid, str) or not eid:
                errors.append("event entry missing string id")
                continue
            if eid in event_ids:
                errors.append(f"duplicate event id '{eid}'")
            event_ids.add(eid)

    slots = contract.get("ui_slots")
    slot_ids: set[str] = set()
    if not isinstance(slots, list) or not slots:
        errors.append("ui_slots must be a non-empty list")
    else:
        for entry in slots:
            sid = entry.get("id")
            if not isinstance(sid, str) or not sid:
                errors.append("ui_slots entry missing string id")
                continue
            if sid in slot_ids:
                errors.append(f"duplicate ui_slot id '{sid}'")
            slot_ids.add(sid)
            req_perm = entry.get("required_permission")
            if req_perm not in perm_ids:
                errors.append(f"ui_slot '{sid}' references unknown permission '{req_perm}'")

    components = contract.get("ui_components")
    comp_names: set[str] = set()
    if not isinstance(components, list) or not components:
        errors.append("ui_components must be a non-empty list")
    else:
        for entry in components:
            name = entry.get("name")
            if not isinstance(name, str) or not name:
                errors.append("ui_components entry missing string name")
                continue
            if name in comp_names:
                errors.append(f"duplicate ui_component name '{name}'")
            comp_names.add(name)

    manifest_fields = contract.get("manifest_fields")
    field_names: set[str] = set()
    if not isinstance(manifest_fields, list) or not manifest_fields:
        errors.append("manifest_fields must be a non-empty list")
    else:
        for entry in manifest_fields:
            fname = entry.get("name")
            if not isinstance(fname, str) or not fname:
                errors.append("manifest_fields entry missing string name")
                continue
            if fname in field_names:
                errors.append(f"duplicate manifest field '{fname}'")
            field_names.add(fname)

    return errors


def render_dts(contract: dict[str, Any]) -> str:
    """Render TypeScript declaration file `pica.d.ts` from contract JSON."""
    budgets = contract["budgets"]
    backends = contract["backends"]
    permissions = contract["permissions"]
    operations = contract["operations"]
    events = contract["events"]
    slots = contract["ui_slots"]
    components = contract["ui_components"]
    primitives = contract["primitives"]
    manifest_fields = contract["manifest_fields"]

    lines: list[str] = [
        "// @generated by scripts/check-plugin-contract.py from plugin-contract.json — DO NOT EDIT.",
        "// Regenerate with: python3 scripts/check-plugin-contract.py --generate",
        "",
        f"export const PICA_CONTRACT_SCHEMA_VERSION = {contract['schema_version']} as const;",
        "",
        "export const PICA_BUDGETS = {",
    ]
    for key in REQUIRED_BUDGET_KEYS:
        lines.append(f"  {key}: {budgets[key]},")
    lines.append("} as const;")
    lines.append("")

    backend_union = " | ".join(json.dumps(b) for b in backends)
    lines.append(f"export type PluginBackendKind = {backend_union};")
    lines.append("")

    lines.append("export type PicaPermission =")
    for idx, perm in enumerate(permissions):
        suffix = ";" if idx == len(permissions) - 1 else ""
        lines.append(f"  | {json.dumps(perm['id'])}{suffix}")
    lines.append("")

    lines.append("export type PicaOp =")
    for idx, op in enumerate(operations):
        suffix = ";" if idx == len(operations) - 1 else ""
        lines.append(f"  | {json.dumps(op['id'])}{suffix}")
    lines.append("")

    lines.append("export type PicaEvent =")
    for idx, ev in enumerate(events):
        suffix = ";" if idx == len(events) - 1 else ""
        lines.append(f"  | {json.dumps(ev['id'])}{suffix}")
    lines.append("")

    lines.append("export type PicaUiSlot =")
    for idx, slot in enumerate(slots):
        suffix = ";" if idx == len(slots) - 1 else ""
        lines.append(f"  | {json.dumps(slot['id'])}{suffix}")
    lines.append("")

    lines.append('export type PicaUiTone = "default" | "muted" | "accent" | "success" | "warning" | "danger";')
    lines.append("")

    lines.append("export type PicaUiComponentName =")
    for idx, comp in enumerate(components):
        suffix = ";" if idx == len(components) - 1 else ""
        lines.append(f"  | {json.dumps(comp['name'])}{suffix}")
    lines.append("")

    lines.append("export interface PicaUiComponentPropsMap {")
    for comp in components:
        lines.append(f"  {comp['name']}: {comp['props_ts']};")
    lines.append("}")
    lines.append("")

    lines.append("export type PicaUiElement = {")
    lines.append("  [K in PicaUiComponentName]: { type: K; props: PicaUiComponentPropsMap[K] };")
    lines.append("}[PicaUiComponentName];")
    lines.append("")

    lines.append('export type PicaStoreId = "S1" | "S2" | "S3" | "S4" | "S5" | "S6" | "S7" | "S8";')
    lines.append("")
    lines.append("export interface PicaStateGraphNode {")
    lines.append("  id: string;")
    lines.append("  label: string;")
    lines.append("  host_slot?: PicaUiSlot | \"\";")
    lines.append("  allowed_actions: string[];")
    lines.append("  stores?: string[];")
    lines.append("  on_exit?: string;")
    lines.append("}")
    lines.append("")
    lines.append("export interface PicaStateGraphEdge {")
    lines.append("  from: string;")
    lines.append("  action: string;")
    lines.append("  to: string;")
    lines.append("  guard?: string;")
    lines.append("  effects?: string[];")
    lines.append("  requires_approval?: boolean;")
    lines.append("}")
    lines.append("")
    lines.append("export interface PicaPluginStateGraph {")
    lines.append("  initial: string;")
    lines.append("  nodes: PicaStateGraphNode[];")
    lines.append("  edges: PicaStateGraphEdge[];")
    lines.append("}")
    lines.append("")

    lines.append("export interface PicaPluginManifest {")
    ts_type_map = {
        "string": "string",
        "u8": "number",
        "string[]": "string[]",
        "PluginBackendKind": "PluginBackendKind",
        "PicaPluginStateGraph": "PicaPluginStateGraph",
    }
    for field in manifest_fields:
        opt = "" if field["required"] else "?"
        ts_ty = ts_type_map.get(field["field_type"], "unknown")
        lines.append(f"  /** {field['description']} */")
        lines.append(f"  {field['name']}{opt}: {ts_ty};")
    lines.append("}")
    lines.append("")

    lines.append("export interface PicaOpArgsMap {")
    for op in operations:
        lines.append(f"  {json.dumps(op['id'])}: {op['args_ts']};")
    lines.append("}")
    lines.append("")

    lines.append("export interface PicaOpResultMap {")
    for op in operations:
        lines.append(f"  {json.dumps(op['id'])}: {op['result_ts']};")
    lines.append("}")
    lines.append("")

    lines.append("export interface PicaEventPayloadMap {")
    for ev in events:
        lines.append(f"  {json.dumps(ev['id'])}: {ev['payload_ts']};")
    lines.append("}")
    lines.append("")

    lines.append("declare global {")
    for prim in primitives:
        lines.append(f"  /** {prim['description']} */")
        lines.append(f"  function {prim['signature']};")
    lines.append("}")
    lines.append("")

    lines.append('declare module "@rune/ui" {')
    for comp in components:
        lines.append(f"  /** {comp['description']} */")
        lines.append(
            f"  export function {comp['name']}(props: PicaUiComponentPropsMap[{json.dumps(comp['name'])}]): PicaUiElement;"
        )
    lines.append("}")
    lines.append("")

    return "\n".join(lines)


def _format_rust_struct_fields(indent: str, fields: list[tuple[str, str]]) -> list[str]:
    return [f"{indent}{name}: {value}," for name, value in fields]


def render_rust(contract: dict[str, Any]) -> str:
    """Render rustfmt-clean Rust contract table `plugin_contract_gen.rs`."""
    budgets = contract["budgets"]
    backends = contract["backends"]
    permissions = contract["permissions"]
    operations = contract["operations"]
    events = contract["events"]
    slots = contract["ui_slots"]
    components = contract["ui_components"]
    manifest_fields = contract["manifest_fields"]

    risk_variant = {
        "low": "PermissionRisk::Low",
        "medium": "PermissionRisk::Medium",
        "high": "PermissionRisk::High",
    }

    lines: list[str] = [
        "// @generated by scripts/check-plugin-contract.py from plugin-contract.json — DO NOT EDIT.",
        "// Regenerate with: python3 scripts/check-plugin-contract.py --generate",
        "",
        "/// Schema version of `crates/pica-workbench/plugin-contract.json`.",
        f"pub const CONTRACT_SCHEMA_VERSION: u32 = {contract['schema_version']};",
        "/// Canonical contract identifier.",
        f"pub const CONTRACT_NAME: &str = {rust_str(contract['contract_name'])};",
        "",
        "/// Single JS/TS execution slice budget in milliseconds (`slice_ms`).",
        f"pub const SLICE_MS: u64 = {rust_int_literal(budgets['slice_ms'])};",
        "/// Per-invocation `Clock::ThreadCpu` timeout in milliseconds.",
        f"pub const THREAD_CPU_TIMEOUT_MS: u64 = {rust_int_literal(budgets['thread_cpu_timeout_ms'])};",
        "/// Hard per-plugin VM heap ceiling in bytes (4 MiB).",
        f"pub const MAX_HEAP_BYTES: usize = {rust_int_literal(budgets['max_heap_bytes'])};",
        "/// Maximum serialized output envelope size per invocation in bytes (128 KiB).",
        f"pub const MAX_OUTPUT_BYTES: usize = {rust_int_literal(budgets['max_output_bytes'])};",
        "/// Maximum accumulated `__print` log bytes per invocation (2 MiB).",
        f"pub const MAX_PRINT_BYTES: usize = {rust_int_literal(budgets['max_print_bytes'])};",
        "/// Hard maximum JSON/UI nesting depth for JS->host payloads.",
        f"pub const PAYLOAD_MAX_DEPTH: usize = {rust_int_literal(budgets['payload_max_depth'])};",
        "/// Hard maximum JSON/UI node count for JS->host payloads.",
        f"pub const PAYLOAD_MAX_NODES: usize = {rust_int_literal(budgets['payload_max_nodes'])};",
        "/// Hard maximum JS->host payload size in bytes (256 KiB).",
        f"pub const PAYLOAD_MAX_BYTES: usize = {rust_int_literal(budgets['payload_max_bytes'])};",
        "/// Hard cap for events queued while a plugin VM is dormant (64 KiB).",
        f"pub const DORMANT_QUEUE_MAX_BYTES: usize = {rust_int_literal(budgets['dormant_queue_max_bytes'])};",
        "/// Consecutive failures/timeouts before the circuit breaker pauses a plugin.",
        f"pub const CONTRACT_MAX_CONSECUTIVE_FAILURES: u32 = {rust_int_literal(budgets['max_consecutive_failures'])};",
        "",
        "/// Allowed execution backend identifiers declared in `plugin-contract.json`.",
        f"pub const CONTRACT_BACKENDS: &[&str] = &[{', '.join(rust_str(b) for b in backends)}];",
        "",
        "/// Risk classification of a declared plugin permission.",
        "#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]",
        "pub enum PermissionRisk {",
        "    /// Read-only or strictly scoped UI/private storage capability.",
        "    Low,",
        "    /// Document edit proposals, atomic transactions, or event subscriptions.",
        "    Medium,",
        "    /// Host filesystem, outbound HTTPS, external processes, or secret proxy.",
        "    High,",
        "}",
        "",
        "/// Static metadata for one `plugin.toml` manifest field.",
        "#[derive(Clone, Copy, Debug, PartialEq, Eq)]",
        "pub struct ContractManifestField {",
        "    /// TOML field name.",
        "    pub name: &'static str,",
        "    /// Declared schema type.",
        "    pub field_type: &'static str,",
        "    /// Whether the field is required in `plugin.toml`.",
        "    pub required: bool,",
        "    /// Human-readable field description.",
        "    pub description: &'static str,",
        "}",
        "",
        "/// Static metadata for one declared plugin permission.",
        "#[derive(Clone, Copy, Debug, PartialEq, Eq)]",
        "pub struct ContractPermission {",
        "    /// Stable permission identifier.",
        "    pub id: &'static str,",
        "    /// Risk tier.",
        "    pub risk: PermissionRisk,",
        "    /// Whether grants MUST be bound to the plugin script/bundle SHA-256 hash.",
        "    pub requires_content_hash_trust: bool,",
        "    /// Human-readable capability description.",
        "    pub description: &'static str,",
        "}",
        "",
        "/// Static metadata for one allowed `__pica(op, json)` semantic operation.",
        "#[derive(Clone, Copy, Debug, PartialEq, Eq)]",
        "pub struct ContractOperation {",
        "    /// Stable operation name passed to `__pica(op, json)`.",
        "    pub id: &'static str,",
        "    /// Permission required to invoke this operation.",
        "    pub required_permission: &'static str,",
        "    /// Whether the operation mutates document or host state.",
        "    pub mutating: bool,",
        "    /// Whether the operation supports transactional `dry_run` preview.",
        "    pub supports_dry_run: bool,",
        "    /// Human-readable operation summary.",
        "    pub description: &'static str,",
        "}",
        "",
        "/// Static metadata for one subscribable host event.",
        "#[derive(Clone, Copy, Debug, PartialEq, Eq)]",
        "pub struct ContractEvent {",
        "    /// Stable event identifier.",
        "    pub id: &'static str,",
        "    /// Human-readable description.",
        "    pub description: &'static str,",
        "}",
        "",
        "/// Static metadata for one UI contribution slot.",
        "#[derive(Clone, Copy, Debug, PartialEq, Eq)]",
        "pub struct ContractUiSlot {",
        "    /// Stable slot identifier.",
        "    pub id: &'static str,",
        "    /// Permission required to contribute to this slot.",
        "    pub required_permission: &'static str,",
        "    /// Human-readable slot description.",
        "    pub description: &'static str,",
        "}",
        "",
        "/// Static metadata for one whitelisted `@rune/ui` native component.",
        "#[derive(Clone, Copy, Debug, PartialEq, Eq)]",
        "pub struct ContractUiComponent {",
        "    /// Component identifier.",
        "    pub name: &'static str,",
        "    /// Whether the component dispatches host-mediated user interaction.",
        "    pub interactive: bool,",
        "    /// Human-readable component description.",
        "    pub description: &'static str,",
        "}",
        "",
        "/// Canonical `plugin.toml` manifest schema fields.",
        "pub const CONTRACT_MANIFEST_FIELDS: &[ContractManifestField] = &[",
    ]

    for field in manifest_fields:
        lines.append("    ContractManifestField {")
        lines.extend(
            _format_rust_struct_fields(
                "        ",
                [
                    ("name", rust_str(field["name"])),
                    ("field_type", rust_str(field["field_type"])),
                    ("required", "true" if field["required"] else "false"),
                    ("description", rust_str(field["description"])),
                ],
            )
        )
        lines.append("    },")
    lines.append("];")
    lines.append("")

    lines.append("/// Canonical plugin permission catalog.")
    lines.append("pub const CONTRACT_PERMISSIONS: &[ContractPermission] = &[")
    for perm in permissions:
        lines.append("    ContractPermission {")
        lines.extend(
            _format_rust_struct_fields(
                "        ",
                [
                    ("id", rust_str(perm["id"])),
                    ("risk", risk_variant[perm["risk"]]),
                    (
                        "requires_content_hash_trust",
                        "true" if perm["requires_content_hash_trust"] else "false",
                    ),
                    ("description", rust_str(perm["description"])),
                ],
            )
        )
        lines.append("    },")
    lines.append("];")
    lines.append("")

    lines.append("/// Canonical `__pica(op, json)` semantic operation catalog.")
    lines.append("pub const CONTRACT_OPERATIONS: &[ContractOperation] = &[")
    for op in operations:
        lines.append("    ContractOperation {")
        lines.extend(
            _format_rust_struct_fields(
                "        ",
                [
                    ("id", rust_str(op["id"])),
                    ("required_permission", rust_str(op["required_permission"])),
                    ("mutating", "true" if op["mutating"] else "false"),
                    ("supports_dry_run", "true" if op["supports_dry_run"] else "false"),
                    ("description", rust_str(op["description"])),
                ],
            )
        )
        lines.append("    },")
    lines.append("];")
    lines.append("")

    lines.append("/// Canonical host event subscription catalog.")
    lines.append("pub const CONTRACT_EVENTS: &[ContractEvent] = &[")
    for ev in events:
        lines.append("    ContractEvent {")
        lines.extend(
            _format_rust_struct_fields(
                "        ",
                [
                    ("id", rust_str(ev["id"])),
                    ("description", rust_str(ev["description"])),
                ],
            )
        )
        lines.append("    },")
    lines.append("];")
    lines.append("")

    lines.append("/// Canonical UI contribution slot catalog.")
    lines.append("pub const CONTRACT_UI_SLOTS: &[ContractUiSlot] = &[")
    for slot in slots:
        lines.append("    ContractUiSlot {")
        lines.extend(
            _format_rust_struct_fields(
                "        ",
                [
                    ("id", rust_str(slot["id"])),
                    ("required_permission", rust_str(slot["required_permission"])),
                    ("description", rust_str(slot["description"])),
                ],
            )
        )
        lines.append("    },")
    lines.append("];")
    lines.append("")

    lines.append("/// Canonical whitelisted `@rune/ui` native component catalog.")
    lines.append("pub const CONTRACT_UI_COMPONENTS: &[ContractUiComponent] = &[")
    for comp in components:
        lines.append("    ContractUiComponent {")
        lines.extend(
            _format_rust_struct_fields(
                "        ",
                [
                    ("name", rust_str(comp["name"])),
                    ("interactive", "true" if comp["interactive"] else "false"),
                    ("description", rust_str(comp["description"])),
                ],
            )
        )
        lines.append("    },")
    lines.append("];")
    lines.append("")

    return "\n".join(lines)


def check_or_generate(
    contract_path: Path,
    dts_path: Path,
    rust_path: Path,
    generate: bool,
) -> tuple[bool, list[str]]:
    """Run validation plus either code generation or drift check."""
    messages: list[str] = []
    contract = json.loads(contract_path.read_text(encoding="utf-8"))
    errors = validate_contract(contract)
    if errors:
        return False, [f"FAIL  invalid contract: {err}" for err in errors]

    expected_dts = render_dts(contract)
    expected_rust = render_rust(contract)
    targets = [
        (dts_path, expected_dts),
        (rust_path, expected_rust),
    ]

    if generate:
        for path, content in targets:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content, encoding="utf-8", newline="\n")
            messages.append(f"gen   {path}")
        return True, messages

    ok = True
    for path, expected in targets:
        if not path.exists():
            ok = False
            messages.append(f"FAIL  missing generated file {path}; run --generate")
            continue
        actual = path.read_text(encoding="utf-8")
        if actual != expected:
            ok = False
            diff = "".join(
                difflib.unified_diff(
                    actual.splitlines(keepends=True),
                    expected.splitlines(keepends=True),
                    fromfile=str(path),
                    tofile=f"{path} (expected)",
                    n=2,
                )
            )
            messages.append(
                f"FAIL  plugin contract drift in {path}; run `python3 scripts/check-plugin-contract.py --generate`\n{diff}"
            )
    if not ok:
        messages.append(
            "      - remediation: update `crates/pica-workbench/plugin-contract.json` only after reviewing "
            "high-risk permission/budget impacts, then run `python3 -I scripts/check-plugin-contract.py --generate`."
        )
    if ok:
        messages.append(
            f"ok    plugin contract ({len(contract['permissions'])} permissions, "
            f"{len(contract['operations'])} ops, {len(contract['ui_components'])} UI components)"
        )
    return ok, messages


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument(
        "--generate",
        action="store_true",
        help="regenerate pica.d.ts and plugin_contract_gen.rs from plugin-contract.json",
    )
    mode.add_argument(
        "--check",
        action="store_true",
        help="verify generated files match plugin-contract.json with zero drift",
    )
    parser.add_argument("--contract", type=Path, default=DEFAULT_CONTRACT)
    parser.add_argument("--dts", type=Path, default=DEFAULT_DTS)
    parser.add_argument("--rust", type=Path, default=DEFAULT_RUST)
    options = parser.parse_args(argv)

    ok, messages = check_or_generate(
        options.contract,
        options.dts,
        options.rust,
        generate=options.generate,
    )
    stream = sys.stdout if ok else sys.stderr
    for line in messages:
        print(line, file=stream)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
