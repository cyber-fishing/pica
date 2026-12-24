#!/usr/bin/env python3
"""Mechanical UI-interaction & async-hygiene guards for Pica (#557).

Fast (< 50 ms), deterministic, zero-dependency static checks wired into
`scripts/check.sh` and `.github/workflows/ci.yml` (`governance` job).

Enforces monotonic ratchets so newly introduced anti-patterns fail CI before
compilation, while existing tracked sites shrink toward zero as issues close:

  1. Bare `"document-scroll"` in `scroll_to_*` calls inside production
     `crates/pica-ui/src/` (fixed in #546 / #549; ratchet: 0).
  2. Inline `.on_drag(...)` closures in production `crates/pica-ui/src/` that
     omit `Phase::Up` or `.cancelled()` handling (fixed in #550; ratchet: 0).
  3. Ignored `let _ = ...spawn(` calls in production `crates/pica-ui/src/`
     (tightened to 0 via `TaskSlot` and `spawn_cleanup_or_run`).
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
from pathlib import Path
import re
import sys

# Monotonic ratchets: all interaction, async, and #583 visual hygiene guards enforced at 0.
MAX_BARE_DOCUMENT_SCROLL = 0
MAX_INCOMPLETE_ON_DRAG = 0
MAX_IGNORED_SPAWN = 0
MAX_BACKDROP_BLUR = 0
MAX_POPOVER_VIBRANCY = 0
MAX_AI_SPARKLE_ICON = 0
MAX_RAW_BLOCK_INDEX_CANVAS_KEY = 0
MAX_SYNC_MATH_IN_BLOCKS = 0
MAX_SNAPSHOT_CACHE_CLEAR_IN_IPC = 0
MAX_UNCHECKED_REPLACE_FROM_DISK = 0
MAX_HOVER_SHADOWS_GROUP_OPACITY = 0

TEST_ONLY_DIRS = frozenset({"tests", "benches", "examples", "layout_audit"})
TEST_ONLY_FILES = frozenset(
    {
        "tests.rs",
        "test_support.rs",
        "input_runtime.rs",
        "full_parity_tests.rs",
        "perf_tests.rs",
    }
)

BARE_DOC_SCROLL_RE = re.compile(r'scroll_to_[a-z_]+\(\s*"document-scroll"')
IGNORED_SPAWN_RE = re.compile(r"\blet\s+_\s*=\s*(?:[A-Za-z0-9_]+::)*spawn\s*\(")
ON_DRAG_CLOSURE_RE = re.compile(r"\.on_drag\(\s*(?:move\s*)?\|")
BACKDROP_BLUR_RE = re.compile(r"\.backdrop_blur\s*\(")
POPOVER_VIBRANCY_RE = re.compile(r"\bSystemMaterial::Popover\b")
AI_SPARKLE_ICON_RE = re.compile(r"\bglyphs::SPARKLE\b")
LINE_COMMENT_RE = re.compile(r"//[^\n]*")

# #599 §6.5 static redlines
RAW_BLOCK_INDEX_KEY_RE = re.compile(
    r'\bindexed_leaf_key\s*\(|"[^"]*\bvrow-\{[^}]*\}-\{(?:index|block_index|blk_idx)\}"'
    r'|"[^"]*\bleaf-b\{|\bblock_key\s*\(\s*ctx\.id'
)
SYNC_MATH_IN_BLOCKS_RE = re.compile(
    r"\blookup_immediate\s*\(|\bblock_math_element_styled_immediate\s*\("
    r"|\bblock_math_preview_immediate\s*\("
    r"|\binline_math_(?:box|image)_sized_mode\s*\([^;]*,\s*true\s*,?\s*\)"
)
SNAPSHOT_CACHE_CLEAR_RE = re.compile(r"snapshot_cache\s*\.\s*borrow_mut\s*\(\s*\)\s*\.\s*clear\s*\(")
REPLACE_FROM_DISK_RE = re.compile(r"\.\s*replace_from_disk\s*\(")
HOVER_CALL_RE = re.compile(r"\.\s*hover\s*\(")
CHILD_CALL_RE = re.compile(r"\.\s*child(?:ren)?\s*\(")


@dataclass(frozen=True)
class Finding:
    rule: str
    rel_path: str
    line: int
    snippet: str


def is_test_only_file(path: Path) -> bool:
    if any(part in TEST_ONLY_DIRS for part in path.parts):
        return True
    name = path.name
    return name in TEST_ONLY_FILES or name.endswith("_tests.rs")


def strip_inline_test_tail(text: str) -> str:
    """Drop trailing `#[cfg(test)]` module sections so unit tests aren't flagged."""
    match = re.search(r"^\s*#\[cfg\(test\)\]\s*mod\s+", text, re.MULTILINE)
    if match:
        return text[: match.start()]
    return text


def line_number_at(text: str, offset: int) -> int:
    return text.count("\n", 0, offset) + 1


def extract_balanced_call(text: str, open_paren_idx: int) -> str:
    """Extract text from `(` at `open_paren_idx` through its matching `)`."""
    depth = 0
    in_str = False
    escape = False
    i = open_paren_idx
    n = len(text)
    while i < n:
        ch = text[i]
        if in_str:
            if escape:
                escape = False
            elif ch == "\\":
                escape = True
            elif ch == '"':
                in_str = False
        else:
            if ch == '"':
                in_str = True
            elif ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
                if depth == 0:
                    return text[open_paren_idx : i + 1]
        i += 1
    return text[open_paren_idx:]


def scan_source(rel_path: str, raw_text: str) -> list[Finding]:
    text = strip_inline_test_tail(raw_text)
    findings: list[Finding] = []
    lines = text.splitlines()

    for m in BARE_DOC_SCROLL_RE.finditer(text):
        ln = line_number_at(text, m.start())
        findings.append(
            Finding(
                rule="bare-document-scroll",
                rel_path=rel_path,
                line=ln,
                snippet=lines[ln - 1].strip() if ln <= len(lines) else "",
            )
        )

    for m in IGNORED_SPAWN_RE.finditer(text):
        ln = line_number_at(text, m.start())
        findings.append(
            Finding(
                rule="ignored-spawn",
                rel_path=rel_path,
                line=ln,
                snippet=lines[ln - 1].strip() if ln <= len(lines) else "",
            )
        )

    for m in ON_DRAG_CLOSURE_RE.finditer(text):
        open_paren = text.find("(", m.start())
        body = extract_balanced_call(text, open_paren)
        has_up = "Phase::Up" in body
        has_cancelled = ".cancelled()" in body
        if not (has_up and has_cancelled):
            ln = line_number_at(text, m.start())
            findings.append(
                Finding(
                    rule="incomplete-on-drag",
                    rel_path=rel_path,
                    line=ln,
                    snippet=lines[ln - 1].strip() if ln <= len(lines) else "",
                )
            )

    code_only = LINE_COMMENT_RE.sub("", text)
    for rule, pattern in (
        ("backdrop-blur", BACKDROP_BLUR_RE),
        ("popover-vibrancy", POPOVER_VIBRANCY_RE),
        ("ai-sparkle-icon", AI_SPARKLE_ICON_RE),
    ):
        for m in pattern.finditer(code_only):
            ln = line_number_at(code_only, m.start())
            findings.append(
                Finding(
                    rule=rule,
                    rel_path=rel_path,
                    line=ln,
                    snippet=lines[ln - 1].strip() if ln <= len(lines) else "",
                )
            )

    # #599 §6.5 static redline 1: document canvas modules must use stable_id key constructors.
    if (
        "crates/pica-ui/src/view/document/" in rel_path
        or "crates/pica-ui/src/view/blocks/" in rel_path
        or "crates/pica-ui/src/view/leaves/" in rel_path
    ):
        for m in RAW_BLOCK_INDEX_KEY_RE.finditer(code_only):
            ln = line_number_at(code_only, m.start())
            findings.append(
                Finding(
                    rule="raw-block-index-canvas-key",
                    rel_path=rel_path,
                    line=ln,
                    snippet=lines[ln - 1].strip() if ln <= len(lines) else "",
                )
            )

    # #599 §6.5 static redline 2: zero synchronous RaTeX rasterization in view/blocks/
    # (except the single active-caret live-edit floating popover in math_wrappers.rs).
    if "crates/pica-ui/src/view/blocks/" in rel_path and not rel_path.endswith(
        "math_wrappers.rs"
    ):
        for m in SYNC_MATH_IN_BLOCKS_RE.finditer(code_only):
            ln = line_number_at(code_only, m.start())
            findings.append(
                Finding(
                    rule="sync-math-in-blocks",
                    rel_path=rel_path,
                    line=ln,
                    snippet=lines[ln - 1].strip() if ln <= len(lines) else "",
                )
            )

    # #599 §6.5 static redline 3: ipc_save/ must never wipe the entire snapshot_cache.
    if "crates/pica-ui/src/workbench_host/ipc_save/" in rel_path:
        for m in SNAPSHOT_CACHE_CLEAR_RE.finditer(code_only):
            ln = line_number_at(code_only, m.start())
            findings.append(
                Finding(
                    rule="snapshot-cache-clear-in-ipc",
                    rel_path=rel_path,
                    line=ln,
                    snippet=lines[ln - 1].strip() if ln <= len(lines) else "",
                )
            )

    # #599 §6.5 static redline 4: every replace_from_disk path in pica-ui must clear tracked dependents.
    for m in REPLACE_FROM_DISK_RE.finditer(code_only):
        if (
            "invalidate_tracked_dependents(" not in code_only
            and "notify_windows_doc_reloaded(" not in code_only
        ):
            ln = line_number_at(code_only, m.start())
            findings.append(
                Finding(
                    rule="unchecked-replace-from-disk",
                    rel_path=rel_path,
                    line=ln,
                    snippet=lines[ln - 1].strip() if ln <= len(lines) else "",
                )
            )

    # #594 §7 #4 static guard: `.hover(...)` on an element shadows `.group_opacity(...)`
    # on any nested `.child(...)` / `.children(...)`; attach `.group_opacity(...)` directly
    # to the hovered node instead.
    for m in CHILD_CALL_RE.finditer(code_only):
        open_paren = code_only.find("(", m.start())
        child_body = extract_balanced_call(code_only, open_paren)
        if ".group_opacity(" not in child_body:
            continue
        # Check whether the same statement chain (from last `;` to next `;`) calls `.hover(`
        # outside the child call body.
        stmt_start = code_only.rfind(";", 0, m.start()) + 1
        stmt_end = code_only.find(";", open_paren + len(child_body))
        if stmt_end == -1:
            stmt_end = len(code_only)
        outer_prefix = code_only[stmt_start : m.start()]
        outer_suffix = code_only[open_paren + len(child_body) : stmt_end]
        if HOVER_CALL_RE.search(outer_prefix) or HOVER_CALL_RE.search(outer_suffix):
            ln = line_number_at(code_only, m.start())
            findings.append(
                Finding(
                    rule="hover-shadows-group-opacity",
                    rel_path=rel_path,
                    line=ln,
                    snippet=lines[ln - 1].strip() if ln <= len(lines) else "",
                )
            )

    return findings


def scan_ui_crate(repo_root: Path) -> list[Finding]:
    ui_src = repo_root / "crates" / "pica-ui" / "src"
    if not ui_src.is_dir():
        return []
    findings: list[Finding] = []
    for rs in sorted(ui_src.rglob("*.rs")):
        rel = rs.relative_to(repo_root)
        if is_test_only_file(rel):
            continue
        findings.extend(scan_source(rel.as_posix(), rs.read_text(encoding="utf-8")))
    return findings


def check_repo(
    repo_root: Path,
    *,
    max_bare_scroll: int = MAX_BARE_DOCUMENT_SCROLL,
    max_incomplete_drag: int = MAX_INCOMPLETE_ON_DRAG,
    max_ignored_spawn: int = MAX_IGNORED_SPAWN,
    max_backdrop_blur: int = MAX_BACKDROP_BLUR,
    max_popover_vibrancy: int = MAX_POPOVER_VIBRANCY,
    max_ai_sparkle_icon: int = MAX_AI_SPARKLE_ICON,
    max_raw_block_index_canvas_key: int = MAX_RAW_BLOCK_INDEX_CANVAS_KEY,
    max_sync_math_in_blocks: int = MAX_SYNC_MATH_IN_BLOCKS,
    max_snapshot_cache_clear_in_ipc: int = MAX_SNAPSHOT_CACHE_CLEAR_IN_IPC,
    max_unchecked_replace_from_disk: int = MAX_UNCHECKED_REPLACE_FROM_DISK,
    max_hover_shadows_group_opacity: int = MAX_HOVER_SHADOWS_GROUP_OPACITY,
) -> tuple[bool, list[str]]:
    findings = scan_ui_crate(repo_root)
    by_rule: dict[str, list[Finding]] = {
        "bare-document-scroll": [],
        "incomplete-on-drag": [],
        "ignored-spawn": [],
        "backdrop-blur": [],
        "popover-vibrancy": [],
        "ai-sparkle-icon": [],
        "raw-block-index-canvas-key": [],
        "sync-math-in-blocks": [],
        "snapshot-cache-clear-in-ipc": [],
        "unchecked-replace-from-disk": [],
        "hover-shadows-group-opacity": [],
    }
    for f in findings:
        by_rule[f.rule].append(f)

    limits = {
        "bare-document-scroll": (
            max_bare_scroll,
            "#546/#549",
            "Use pane-scoped `win.active_scroll_key()` instead of bare `\"document-scroll\"` so split panes stay isolated.",
        ),
        "incomplete-on-drag": (
            max_incomplete_drag,
            "#550",
            "Handle both `Phase::Up` and `drag.cancelled()` inside `.on_drag(...)` so drag gestures cannot leak.",
        ),
        "ignored-spawn": (
            max_ignored_spawn,
            "#551",
            "Route background tasks through generation-fenced `TaskSlot` / `ProgressTaskSlot` in `crates/pica-ui/src/async_slot.rs` (or explicitly handle spawn failure) instead of `let _ = ...spawn(...)`.",
        ),
        "backdrop-blur": (
            max_backdrop_blur,
            "#500/#583",
            "Keep every surface strictly opaque/tonal with zero `.backdrop_blur(...)` glassmorphism.",
        ),
        "popover-vibrancy": (
            max_popover_vibrancy,
            "#583/#588",
            "Use opaque `theme.raised` + 1px `theme.rule` in `frosted_surface` instead of `SystemMaterial::Popover`.",
        ),
        "ai-sparkle-icon": (
            max_ai_sparkle_icon,
            "#583/#588",
            "Use semantic editorial icons (`ICON_PENCIL`, `FILE_TEXT`) instead of decorative `glyphs::SPARKLE`.",
        ),
        "raw-block-index-canvas-key": (
            max_raw_block_index_canvas_key,
            "#599",
            "Use `stable_block_key`, `stable_leaf_key`, or `virtual_row_key_stable` driven by `DocStableIds` instead of bare `block_index` canvas keys.",
        ),
        "sync-math-in-blocks": (
            max_sync_math_in_blocks,
            "#599",
            "Use asynchronous `MathStore::lookup` / `block_math_element_styled_numbered` / `immediate = false` in `view/blocks/` to avoid main-thread RaTeX rasterization.",
        ),
        "snapshot-cache-clear-in-ipc": (
            max_snapshot_cache_clear_in_ipc,
            "#599",
            "Never call `snapshot_cache.borrow_mut().clear()` in `ipc_save/`; rely on incremental revision/reveal cache updates.",
        ),
        "unchecked-replace-from-disk": (
            max_unchecked_replace_from_disk,
            "#599",
            "Pair every `.replace_from_disk(...)` path with `invalidate_tracked_dependents` (or `notify_windows_doc_reloaded`) so TrackId-derived state never turns into zombies.",
        ),
        "hover-shadows-group-opacity": (
            max_hover_shadows_group_opacity,
            "#594",
            "Attach `.group_opacity(...)` directly to the node carrying `.hover(...)` instead of a nested `.child(...)` so hover never shadows group-opacity reveal.",
        ),
    }

    ok = True
    messages: list[str] = []
    for rule, (limit, issue, remediation) in limits.items():
        items = by_rule[rule]
        count = len(items)
        if count > limit:
            ok = False
            messages.append(
                f"FAIL  [{rule}] count {count} exceeds ratchet {limit} (tracked in {issue}):"
            )
            for item in items:
                messages.append(f"        {item.rel_path}:{item.line}: {item.snippet}")
            messages.append(f"      - remediation: {remediation}")
        elif count < limit:
            messages.append(
                f"note  [{rule}] count dropped to {count} (ratchet {limit}); tighten limit in scripts/check-ui-invariants.py"
            )

    if ok:
        messages.append(
            "ok    ui-invariant guards "
            f"(bare-document-scroll={len(by_rule['bare-document-scroll'])}/{max_bare_scroll}, "
            f"incomplete-on-drag={len(by_rule['incomplete-on-drag'])}/{max_incomplete_drag}, "
            f"ignored-spawn={len(by_rule['ignored-spawn'])}/{max_ignored_spawn}, "
            f"backdrop-blur={len(by_rule['backdrop-blur'])}/{max_backdrop_blur}, "
            f"popover-vibrancy={len(by_rule['popover-vibrancy'])}/{max_popover_vibrancy}, "
            f"ai-sparkle-icon={len(by_rule['ai-sparkle-icon'])}/{max_ai_sparkle_icon}, "
            f"raw-block-index-canvas-key={len(by_rule['raw-block-index-canvas-key'])}/{max_raw_block_index_canvas_key}, "
            f"sync-math-in-blocks={len(by_rule['sync-math-in-blocks'])}/{max_sync_math_in_blocks}, "
            f"snapshot-cache-clear-in-ipc={len(by_rule['snapshot-cache-clear-in-ipc'])}/{max_snapshot_cache_clear_in_ipc}, "
            f"unchecked-replace-from-disk={len(by_rule['unchecked-replace-from-disk'])}/{max_unchecked_replace_from_disk}, "
            f"hover-shadows-group-opacity={len(by_rule['hover-shadows-group-opacity'])}/{max_hover_shadows_group_opacity})"
        )
    return ok, messages


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parents[1],
        help="Repository root directory",
    )
    args = parser.parse_args(argv)
    ok, messages = check_repo(args.root)
    for line in messages:
        print(line, file=sys.stderr if not ok and line.startswith("FAIL") else sys.stdout)
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
