#!/usr/bin/env python3
"""Check Pica's workspace dependency policy against Cargo's resolved graph."""

import argparse
from collections import defaultdict
import json
from pathlib import Path
import subprocess
import sys

# See docs/architecture.zh-CN.md §6. Allowed edges are an upper bound. Cargo manifests own the graph.
PRODUCTION = {
    "pica-buffer": set(),
    "pica-cli": {
        "pica-buffer", "pica-editor", "pica-export", "pica-git", "pica-github", "pica-ipc",
        "pica-markdown", "pica-mcp", "pica-settings", "pica-sync", "pica-workbench",
        "pica-workspace",
    },
    "pica-desktop": {"pica-cli", "pica-ui"},
    "pica-editor": {"pica-buffer", "pica-markdown"},
    "pica-export": {"pica-buffer", "pica-markdown", "pica-media", "pica-workspace"},
    "pica-git": set(),
    "pica-github": set(),
    "pica-input-source": set(),
    "pica-ipc": set(),
    "pica-lark": {"pica-buffer", "pica-editor", "pica-markdown"},
    "pica-markdown": {"pica-buffer"},
    "pica-mcp": {"pica-buffer", "pica-editor", "pica-export", "pica-markdown", "pica-workspace"},
    "pica-media": set(),
    "pica-workbench": {
        "pica-buffer", "pica-editor", "pica-export", "pica-markdown",
        "pica-mcp", "pica-settings", "pica-workspace",
    },
    "pica-pdf": set(),
    "pica-publish": {"pica-export", "pica-git", "pica-settings", "pica-workspace"},
    "pica-ui": {
        "pica-buffer", "pica-editor", "pica-export", "pica-git", "pica-github",
        "pica-input-source", "pica-ipc", "pica-lark", "pica-markdown", "pica-mcp",
        "pica-media", "pica-pdf", "pica-publish", "pica-settings", "pica-sync",
        "pica-workbench", "pica-workspace",
    },
    "pica-settings": {"pica-markdown"},
    "pica-sync": set(),
    "pica-workspace": {"pica-buffer", "pica-editor", "pica-markdown", "pica-media"},
}

# The self edges enable test-only fixtures. Cross-layer edges exercise the
# editor's formatted AST and PDF exports.
DEV_ONLY = {
    "pica-editor": {"pica-export"},
    "pica-export": {"pica-export", "pica-pdf"},
    "pica-git": {"pica-git"},
    "pica-lark": {"pica-lark"},
}

RUNE_HOSTS = {"pica-desktop", "pica-ui"}
MARKDOWN_PARSERS = {"markdown", "pulldown-cmark", "comrak", "markdown-it", "cmark-gfm"}
FORBIDDEN_MPL2_PREFIXES = ("symphonia", "opuscule", "spellbook", "hunspell")


def is_gpui(name):
    return name == "gpui" or name.startswith("gpui-")


def is_rune(name):
    return name == "rune" or name.startswith("rune-")


def is_forbidden_mpl2_crate(name):
    return any(
        name == prefix or name.startswith(f"{prefix}-") or name.startswith(f"{prefix}_")
        for prefix in FORBIDDEN_MPL2_PREFIXES
    )


def workspace_edges(members, nodes):
    for source in sorted(members, key=members.get):
        for dep in sorted(nodes[source], key=lambda dep: dep["pkg"]):
            target = dep["pkg"]
            if target in members:
                for edge in dep["dep_kinds"]:
                    yield members[source], members[target], edge["kind"] or "normal", edge["target"]


def dependency_edges(root, nodes):
    pending = [root]
    seen = {root}
    while pending:
        source = pending.pop()
        for dep in nodes[source]:
            target = dep["pkg"]
            # Cargo only enables the dev dependencies of the package under test.
            if source != root and all(edge["kind"] == "dev" for edge in dep["dep_kinds"]):
                continue
            yield source, target
            if target not in seen:
                seen.add(target)
                pending.append(target)


def direct_dependency_conflicts(members, names, versions, nodes):
    by_name = defaultdict(lambda: defaultdict(set))
    for member, owner in members.items():
        for dep in nodes[member]:
            target = dep["pkg"]
            if target not in members:
                by_name[names[target]][target].add(owner)
    for name, packages in sorted(by_name.items()):
        if len(packages) > 1:
            details = ", ".join(
                f"{versions[package]} ({', '.join(sorted(owners))})"
                for package, owners in sorted(packages.items())
            )
            yield f"direct dependencies resolve to multiple packages for {name}: {details}"


def check(members, names, versions, nodes, licenses=None):
    actual = set(members.values())
    for name in sorted(actual - PRODUCTION.keys()):
        yield f"missing dependency policy for workspace member {name}"
    for name in sorted(PRODUCTION.keys() - actual):
        yield f"dependency policy names an absent workspace member {name}"

    for source, target, kind, condition in workspace_edges(members, nodes):
        allowed = PRODUCTION.get(source, set())
        if kind == "dev":
            allowed = allowed | DEV_ONLY.get(source, set())
        if target not in allowed:
            on_target = f" on {condition}" if condition else ""
            yield f"{source} -> {target} is not an allowed {kind} dependency{on_target}"

    yield from direct_dependency_conflicts(members, names, versions, nodes)

    for root, name in sorted(members.items(), key=lambda member: member[1]):
        raw_edges = list(dependency_edges(root, nodes))
        edges = {(names[source], names[target]) for source, target in raw_edges}
        gpui = {target for _, target in edges if is_gpui(target)}
        if gpui:
            yield f"{name} links forbidden legacy GPUI crates: {', '.join(sorted(gpui))}"
        rune = {target for _, target in edges if is_rune(target)}
        if name == "pica-ui" and not rune:
            yield "the Rune check no longer recognises pica-ui's Rune dependencies"
        if name not in RUNE_HOSTS and rune:
            yield f"{name} links forbidden Rune crates: {', '.join(sorted(rune))}"
        for source, target in sorted(edges):
            if target in MARKDOWN_PARSERS:
                yield f"{name} links forbidden Markdown parser via {source} -> {target}"
            if is_forbidden_mpl2_crate(target):
                yield f"{name} links forbidden MPL-2.0 crate via {source} -> {target}"
        if licenses is not None:
            reported_mpl = set()
            for source_id, target_id in raw_edges:
                target_license = licenses.get(target_id, "")
                if "MPL" in target_license.upper():
                    pair = (names[source_id], names[target_id], target_license)
                    if pair not in reported_mpl:
                        reported_mpl.add(pair)
                        yield (
                            f"{name} links forbidden MPL-licensed crate via "
                            f"{pair[0]} -> {pair[1]} ({pair[2]})"
                        )


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--graph", action="store_true", help="print direct workspace edges")
    options = args.parse_args()
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--all-features", "--format-version", "1"],
        cwd=Path(__file__).resolve().parent.parent,
    ))
    names = {p["id"]: p["name"] for p in metadata["packages"]}
    versions = {p["id"]: p["version"] for p in metadata["packages"]}
    licenses = {p["id"]: p.get("license") or "" for p in metadata["packages"]}
    members = {p: names[p] for p in metadata["workspace_members"]}
    nodes = {node["id"]: node["deps"] for node in metadata["resolve"]["nodes"]}
    if options.graph:
        print("Workspace members:", ", ".join(sorted(members.values())))
        for source, target, kind, condition in workspace_edges(members, nodes):
            on_target = f", {condition}" if condition else ""
            print(f"{source} -> {target} [{kind}{on_target}]")

    errors = list(check(members, names, versions, nodes, licenses))
    for error in errors:
        print(f"FAIL  {error}", file=sys.stderr)
    if errors:
        print(
            "      - remediation: keep the 20-crate one-way DAG in `scripts/check-workspace-dependencies.py`, "
            "link Rune only from `{pica-desktop, pica-ui}`, avoid external Markdown parsers / MPL-2.0 / GPUI, "
            "and obtain explicit human approval before expanding `PRODUCTION` edges.",
            file=sys.stderr,
        )
        return 1
    print(f"ok    workspace dependency boundaries ({len(members)} crates)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
