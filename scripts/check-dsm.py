#!/usr/bin/env python3
"""Design Structure Matrix (DSM) architecture guard for `crates/pica-ui`.

Analyzes internal `crate::<module>` dependencies across every top-level module
declared in `crates/pica-ui/src/lib.rs`, enforces a 6-layer architectural
ordering (`L0_foundation` .. `L5_verification_and_benches`), and ratchets:

1. Zero unclassified top-level modules in `crates/pica-ui/src/lib.rs`.
2. Zero upward dependency edges leaving `L0_foundation`.
3. Zero new upward dependency edges `(src, dst)` beyond `scripts/dsm-baseline.json`.
4. Tarjan strongly-connected component (`len > 1`) count and max SCC size ratchets.
5. Transitive propagation cost (MacCormack-Rusnak-Baldwin 2006) ceiling.

Usage:
    python3 -I scripts/check-dsm.py
    python3 -I scripts/check-dsm.py --update-baseline
    python3 -I scripts/check-dsm.py --svg target/pica-ui-dsm.svg
"""

from __future__ import annotations

import argparse
from collections import defaultdict
import json
from pathlib import Path
import re
import sys

LAYERS: tuple[tuple[str, tuple[str, ...]], ...] = (
    (
        "L0_foundation",
        (
            "async_slot",
            "elevation",
            "i18n",
            "pending_writes",
            "perf_monitor",
            "preview_text",
            "text_bounds",
            "theme",
            "ui_kit",
            "ui_kit_dialogs",
        ),
    ),
    (
        "L1_widgets_and_styling",
        (
            "diff_ui",
            "dock",
            "editor_decorations",
            "input_modality",
            "input_modality_probe",
            "keybindings",
            "menus",
            "plugins",
            "setting_item",
            "settings_sections",
            "style_customizer",
            "ui_layers",
        ),
    ),
    (
        "L2_domain_panels_and_islands",
        (
            "agent_inline_review",
            "app_icon",
            "artifact_panel",
            "bookmarks",
            "commands",
            "comments_panel",
            "comparison",
            "copilot_spotlight",
            "custom_syntax",
            "definitions",
            "document_location",
            "export_panel",
            "feishu_panel",
            "files_panel",
            "find",
            "folders",
            "github_panel",
            "glossary_panel",
            "inbox_panel",
            "layout_engine",
            "local_history",
            "media_import",
            "native_export",
            "pdf_viewer",
            "persistence",
            "plugin_approval_ui",
            "plugin_runtime",
            "problems",
            "publish_panel",
            "quick_open",
            "resource_viewer",
            "review",
            "rich_islands",
            "search_host",
            "section_fold",
            "settings",
            "sidecar_host",
            "site_export",
            "site_visibility",
            "spell_host",
            "spell_popover",
            "starter_guide",
            "status_chrome",
            "sync_panel",
            "syntax_studio",
            "tray_host",
            "usage_stats",
            "workspace_search",
        ),
    ),
    (
        "L3_state_and_subsystems",
        (
            "clipboard",
            "document",
            "editor_motion",
            "ipc_mcp_host",
            "pointer",
            "pointer_autoscroll",
            "rich_editor",
            "serve_host",
            "settings_host",
            "slash_menu",
            "state",
            "workbench_host",
        ),
    ),
    (
        "L4_workbench_views_and_routing",
        (
            "component_gallery",
            "input",
            "self_test",
            "view",
            "window",
            "workbench_chrome",
            "workbench_editorial",
        ),
    ),
    (
        "L5_verification_and_benches",
        (
            "bench_support",
            "folder_nav_tests",
            "full_parity_tests",
            "input_modality_tests",
            "input_runtime",
            "interaction_audit_tests",
            "layout_audit",
            "markdown_matrix_tests",
            "perf_tests",
            "plugin_runtime_tests",
            "review_artifact_tests",
            "rich_editor_tests",
            "section_fold_bookmarks_tests",
            "sidecar_ui_tests",
            "single_host_tests",
            "spell_ui_tests",
            "state_graph_monkey_tests",
            "test_support",
            "ui_behavioral_invariants_tests",
            "ui_full_audit_tests",
        ),
    ),
)

LAYER_RANK: dict[str, int] = {}
LAYER_NAME: dict[str, str] = {}
for _rank, (_layer, _mods) in enumerate(LAYERS):
    for _m in _mods:
        LAYER_RANK[_m] = _rank
        LAYER_NAME[_m] = _layer

MOD_DECL_RE = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;", re.MULTILINE)
CRATE_REF_RE = re.compile(r"\bcrate::([A-Za-z_][A-Za-z0-9_]*)\b")
CRATE_GROUP_RE = re.compile(r"\buse\s+crate::\{([^}]*)\}", re.DOTALL)
IDENT_HEAD_RE = re.compile(r"([A-Za-z_][A-Za-z0-9_]*)")
CFG_TEST_RE = re.compile(r"^\s*#\[cfg\(test\)\]\s*(?:#\[[^\]]*\]\s*)*mod\s+", re.MULTILINE)
PROPAGATION_TOLERANCE = 0.005


def strip_comments_and_strings(src: str) -> str:
    """Remove Rust comments and string/raw-string literals while keeping code tokens."""
    out: list[str] = []
    i = 0
    n = len(src)
    while i < n:
        ch = src[i]
        if ch == "/" and i + 1 < n and src[i + 1] == "/":
            while i < n and src[i] != "\n":
                i += 1
            continue
        if ch == "/" and i + 1 < n and src[i + 1] == "*":
            depth = 1
            i += 2
            while i < n and depth > 0:
                if src[i] == "/" and i + 1 < n and src[i + 1] == "*":
                    depth += 1
                    i += 2
                elif src[i] == "*" and i + 1 < n and src[i + 1] == "/":
                    depth -= 1
                    i += 2
                else:
                    if src[i] == "\n":
                        out.append("\n")
                    i += 1
            out.append(" ")
            continue
        if ch == "r" and i + 1 < n and src[i + 1] in ('"', "#"):
            j = i + 1
            hashes = 0
            while j < n and src[j] == "#":
                hashes += 1
                j += 1
            if j < n and src[j] == '"':
                j += 1
                closing = '"' + ("#" * hashes)
                end = src.find(closing, j)
                if end == -1:
                    break
                i = end + len(closing)
                out.append(" ")
                continue
        if ch == '"':
            i += 1
            while i < n:
                if src[i] == "\\" and i + 1 < n:
                    i += 2
                elif src[i] == '"':
                    i += 1
                    break
                else:
                    i += 1
            out.append(" ")
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def strip_cfg_test_tail(src: str) -> str:
    m = CFG_TEST_RE.search(src)
    return src[: m.start()] if m else src


def discover_top_level_mods(ui_src: Path) -> list[str]:
    lib_rs = ui_src / "lib.rs"
    text = strip_comments_and_strings(lib_rs.read_text(encoding="utf-8"))
    return sorted(set(MOD_DECL_RE.findall(text)))


def module_source_files(ui_src: Path, mod_name: str, *, include_tests: bool) -> list[Path]:
    files: list[Path] = []
    single = ui_src / f"{mod_name}.rs"
    if single.is_file():
        files.append(single)
    subdir = ui_src / mod_name
    if subdir.is_dir():
        for rs in sorted(subdir.rglob("*.rs")):
            if not include_tests and (rs.name == "tests.rs" or rs.name.endswith("_tests.rs")):
                continue
            files.append(rs)
    return files


def extract_crate_deps(src: str, known_mods: set[str], self_mod: str, *, strip_tests: bool) -> set[str]:
    code = strip_cfg_test_tail(src) if strip_tests else src
    code = strip_comments_and_strings(code)
    deps: set[str] = set()
    for target in CRATE_REF_RE.findall(code):
        if target in known_mods and target != self_mod:
            deps.add(target)
    for group in CRATE_GROUP_RE.findall(code):
        for item in group.split(","):
            m = IDENT_HEAD_RE.match(item.strip())
            if m:
                target = m.group(1)
                if target in known_mods and target != self_mod:
                    deps.add(target)
    return deps


def tarjan_sccs(nodes: list[str], graph: dict[str, set[str]]) -> list[list[str]]:
    index_counter = 0
    indices: dict[str, int] = {}
    lowlink: dict[str, int] = {}
    stack: list[str] = []
    on_stack: set[str] = set()
    sccs: list[list[str]] = []

    def strongconnect(v: str) -> None:
        nonlocal index_counter
        indices[v] = index_counter
        lowlink[v] = index_counter
        index_counter += 1
        stack.append(v)
        on_stack.add(v)
        for w in sorted(graph.get(v, set())):
            if w not in indices:
                strongconnect(w)
                lowlink[v] = min(lowlink[v], lowlink[w])
            elif w in on_stack:
                lowlink[v] = min(lowlink[v], indices[w])
        if lowlink[v] == indices[v]:
            comp: list[str] = []
            while True:
                w = stack.pop()
                on_stack.remove(w)
                comp.append(w)
                if w == v:
                    break
            if len(comp) > 1:
                sccs.append(sorted(comp))

    for node in sorted(nodes):
        if node not in indices:
            strongconnect(node)
    return sorted(sccs, key=lambda c: (-len(c), c[0]))


def compute_propagation_cost(nodes: list[str], graph: dict[str, set[str]]) -> float:
    n = len(nodes)
    if n == 0:
        return 0.0
    total_reachable = 0
    for start in nodes:
        seen = {start}
        work = [start]
        while work:
            cur = work.pop()
            for nxt in graph.get(cur, set()):
                if nxt not in seen:
                    seen.add(nxt)
                    work.append(nxt)
        total_reachable += len(seen)
    return round(total_reachable / (n * n), 6)


def analyze_ui_dsm(repo_root: Path) -> dict:
    ui_src = repo_root / "crates" / "pica-ui" / "src"
    declared = discover_top_level_mods(ui_src)
    declared_set = set(declared)
    unclassified = sorted(m for m in declared if m not in LAYER_RANK)

    prod_mods = sorted(m for m in declared if LAYER_RANK.get(m, 5) < 5)
    prod_set = set(prod_mods)

    graph: dict[str, set[str]] = defaultdict(set)
    for mod in prod_mods:
        for rs in module_source_files(ui_src, mod, include_tests=False):
            deps = extract_crate_deps(
                rs.read_text(encoding="utf-8"),
                prod_set,
                mod,
                strip_tests=True,
            )
            graph[mod].update(deps)

    upward_edges: list[list[str]] = []
    l0_upward_edges: list[list[str]] = []
    for src in prod_mods:
        src_rank = LAYER_RANK[src]
        for dst in sorted(graph.get(src, set())):
            dst_rank = LAYER_RANK[dst]
            if src_rank < dst_rank:
                edge = [src, dst]
                upward_edges.append(edge)
                if src_rank == 0:
                    l0_upward_edges.append(edge)

    sccs = tarjan_sccs(prod_mods, graph)
    max_scc_size = max((len(c) for c in sccs), default=1)
    prop_cost = compute_propagation_cost(prod_mods, graph)
    edge_count = sum(len(graph[m]) for m in prod_mods)

    return {
        "declared_count": len(declared),
        "prod_module_count": len(prod_mods),
        "edge_count": edge_count,
        "unclassified": unclassified,
        "l0_upward_edges": l0_upward_edges,
        "upward_edges": upward_edges,
        "scc_count": len(sccs),
        "max_scc_size": max_scc_size,
        "sccs": sccs,
        "propagation_cost": prop_cost,
        "graph": {m: sorted(graph[m]) for m in prod_mods},
    }


def render_svg(report: dict, out_path: Path) -> None:
    ordered: list[str] = []
    for rank, (_, mods) in enumerate(LAYERS):
        if rank >= 5:
            continue
        for m in mods:
            if m in report["graph"]:
                ordered.append(m)
    cell = 11
    margin = 180
    n = len(ordered)
    size = margin + n * cell + 24
    idx = {m: i for i, m in enumerate(ordered)}
    upward_set = {(a, b) for a, b in report["upward_edges"]}

    lines = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 {size} {size}">',
        f'  <rect width="{size}" height="{size}" fill="#111318"/>',
        '  <style>text{font-family:monospace;font-size:9px;fill:#c9d1d9;}</style>',
    ]
    for i, m in enumerate(ordered):
        y = margin + i * cell + 9
        lines.append(f'  <text x="{margin - 6}" y="{y}" text-anchor="end">{m}</text>')
        x = margin + i * cell + 8
        lines.append(
            f'  <text x="{x}" y="{margin - 6}" transform="rotate(-90 {x},{margin - 6})">{m}</text>'
        )
        lines.append(
            f'  <rect x="{margin + i * cell}" y="{margin + i * cell}" width="{cell - 1}" height="{cell - 1}" fill="#2b313c"/>'
        )
    for src, targets in report["graph"].items():
        if src not in idx:
            continue
        r = idx[src]
        for dst in targets:
            if dst not in idx:
                continue
            c = idx[dst]
            color = "#e06c75" if (src, dst) in upward_set else "#61afef"
            lines.append(
                f'  <rect x="{margin + c * cell}" y="{margin + r * cell}" width="{cell - 1}" height="{cell - 1}" fill="{color}"/>'
            )
    lines.append("</svg>")
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def baseline_payload(report: dict) -> dict:
    return {
        "prod_module_count": report["prod_module_count"],
        "edge_count": report["edge_count"],
        "scc_count": report["scc_count"],
        "max_scc_size": report["max_scc_size"],
        "propagation_cost": report["propagation_cost"],
        "upward_edges": report["upward_edges"],
    }


def check_against_baseline(report: dict, baseline: dict) -> list[str]:
    errors: list[str] = []
    if report["unclassified"]:
        errors.append(
            f"unclassified top-level modules in crates/pica-ui/src/lib.rs: {report['unclassified']} "
            "(assign each module a layer in scripts/check-dsm.py)"
        )
    if report["l0_upward_edges"]:
        errors.append(
            f"L0_foundation must have 0 upward edges, found: {report['l0_upward_edges']}"
        )
    base_upward = {tuple(e) for e in baseline.get("upward_edges", [])}
    cur_upward = {tuple(e) for e in report["upward_edges"]}
    new_upward = sorted(cur_upward - base_upward)
    if new_upward:
        errors.append(
            f"new upward layer dependency edge(s) introduced: {[list(e) for e in new_upward]}"
        )
    if report["scc_count"] > baseline.get("scc_count", 0):
        errors.append(
            f"SCC cycle count regressed: {report['scc_count']} > baseline {baseline.get('scc_count')}"
        )
    if report["max_scc_size"] > baseline.get("max_scc_size", 1):
        errors.append(
            f"max SCC size regressed: {report['max_scc_size']} > baseline {baseline.get('max_scc_size')}"
        )
    max_prop = float(baseline.get("propagation_cost", 1.0)) + PROPAGATION_TOLERANCE
    if report["propagation_cost"] > max_prop:
        errors.append(
            f"propagation cost regressed: {report['propagation_cost']:.4f} > baseline "
            f"{baseline.get('propagation_cost'):.4f} + {PROPAGATION_TOLERANCE:.3f}"
        )
    return errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parents[1],
        help="Repository root directory",
    )
    parser.add_argument(
        "--baseline",
        type=Path,
        default=None,
        help="Path to dsm-baseline.json (defaults to <root>/scripts/dsm-baseline.json)",
    )
    parser.add_argument(
        "--update-baseline",
        action="store_true",
        help="Write current DSM metrics to scripts/dsm-baseline.json",
    )
    parser.add_argument(
        "--svg",
        type=Path,
        default=None,
        help="Optional output path for a standalone DSM SVG heatmap",
    )
    args = parser.parse_args(argv)
    baseline_path = args.baseline or (args.root / "scripts" / "dsm-baseline.json")
    report = analyze_ui_dsm(args.root)

    if args.svg is not None:
        render_svg(report, args.svg)

    if args.update_baseline:
        if report["unclassified"]:
            print(f"FAIL  unclassified modules: {report['unclassified']}", file=sys.stderr)
            return 1
        if report["l0_upward_edges"]:
            print(f"FAIL  L0_foundation upward edges: {report['l0_upward_edges']}", file=sys.stderr)
            return 1
        baseline_path.write_text(
            json.dumps(baseline_payload(report), indent=2, sort_keys=True) + "\n",
            encoding="utf-8",
        )
        print(
            f"updated {baseline_path} ({report['prod_module_count']} prod mods, "
            f"{report['edge_count']} edges, {len(report['upward_edges'])} upward, "
            f"{report['scc_count']} SCCs, max_scc={report['max_scc_size']}, "
            f"prop={report['propagation_cost']:.4f})"
        )
        return 0

    if not baseline_path.is_file():
        print(f"FAIL  missing DSM baseline {baseline_path}; run --update-baseline", file=sys.stderr)
        return 1
    baseline = json.loads(baseline_path.read_text(encoding="utf-8"))
    errors = check_against_baseline(report, baseline)
    if errors:
        for err in errors:
            print(f"FAIL  [dsm] {err}", file=sys.stderr)
        return 1

    print(
        f"ok    pica-ui DSM guard ({report['prod_module_count']} prod mods, "
        f"{report['edge_count']} edges, 0 L0 upward, {len(report['upward_edges'])} upward, "
        f"{report['scc_count']} SCCs [max {report['max_scc_size']}], "
        f"propagation_cost={report['propagation_cost']:.4f})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
