#!/usr/bin/env python3
"""Mechanical Zero-Principle architecture guards for Pica:

1. Pure Sans-IO Core Guard: forbids direct filesystem, network, process, thread,
   or wall-clock calls inside designated pure Sans-IO core directories.
2. Persisted-File Single-Writer Ownership Guard: ensures every critical persisted
   state/config file is written exclusively by its declared owner module.

All violations emit three-part Agent-legible diagnostics (location, actual vs.
contract, concrete remediation).
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
from pathlib import Path
import re
import sys

# Strictly I/O-free and wall-clock-free Sans-IO cores.
PURE_SANS_IO_TARGETS: tuple[str, ...] = (
    "crates/pica-buffer/src/",
    "crates/pica-editor/src/",
    "crates/pica-workbench/src/state_graph/",
    "crates/pica-sync/src/state_graph.rs",
)

FORBIDDEN_IO_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("std::fs", re.compile(r"\bstd::fs\b")),
    ("std::net", re.compile(r"\bstd::net\b")),
    ("std::process", re.compile(r"\bstd::process\b")),
    ("std::thread", re.compile(r"\bstd::thread\b")),
    ("Instant::now", re.compile(r"\bInstant::now\s*\(")),
    ("SystemTime::now", re.compile(r"\bSystemTime::now\s*\(")),
)

# Persisted file name -> exact set of allowed writer `.rs` files (relative POSIX paths).
SINGLE_WRITER_OWNERS: dict[str, frozenset[str]] = {
    "settings.toml": frozenset({"crates/pica-settings/src/store.rs"}),
    "state.toml": frozenset({"crates/pica-settings/src/state.rs"}),
    "session.toml": frozenset({"crates/pica-settings/src/session.rs"}),
    "usage_stats.json": frozenset({"crates/pica-ui/src/usage_stats/host.rs"}),
    "notebook_window.json": frozenset({"crates/pica-ui/src/persistence.rs"}),
    "plugin-approvals.json": frozenset({"crates/pica-workbench/src/plugin_security/store.rs"}),
    ".pica-sync.toml": frozenset({"crates/pica-sync/src/model.rs"}),
    "sync-state.json": frozenset({"crates/pica-sync/src/engine.rs"}),
    "sync-index.json": frozenset({"crates/pica-sync/src/engine.rs"}),
}

WRITE_CALL_RE = re.compile(
    r"\b(?:write_atomic|try_write_atomic|write_atomic_synced|write_atomic_checked|"
    r"std::fs::write|fs::write|File::create|OpenOptions::new)\b"
)

TEST_ONLY_DIRS = frozenset({"tests", "benches", "examples", "layout_audit"})
TEST_ONLY_FILES = frozenset({"tests.rs", "test_support.rs", "full_parity_tests.rs", "perf_tests.rs"})


@dataclass(frozen=True)
class Violation:
    kind: str
    rel_path: str
    line: int
    actual: str
    remediation: str


def is_test_only_file(path: Path) -> bool:
    if any(part in TEST_ONLY_DIRS for part in path.parts):
        return True
    return path.name in TEST_ONLY_FILES or path.name.endswith("_tests.rs")


def strip_cfg_test_tail(src: str) -> str:
    m = re.search(r"^\s*#\[cfg\(test\)\]\s*mod\s+", src, re.MULTILINE)
    return src[: m.start()] if m else src


def strip_comments_keep_strings(src: str) -> str:
    """Strip Rust line/block comments while preserving line numbers and string literals."""
    out: list[str] = []
    i = 0
    n = len(src)
    while i < n:
        ch = src[i]
        if ch == "/" and i + 1 < n and src[i + 1] == "/":
            while i < n and src[i] != "\n":
                out.append(" ")
                i += 1
            continue
        if ch == "/" and i + 1 < n and src[i + 1] == "*":
            depth = 1
            out.append("  ")
            i += 2
            while i < n and depth > 0:
                if src[i] == "/" and i + 1 < n and src[i + 1] == "*":
                    depth += 1
                    out.append("  ")
                    i += 2
                elif src[i] == "*" and i + 1 < n and src[i + 1] == "/":
                    depth -= 1
                    out.append("  ")
                    i += 2
                else:
                    out.append("\n" if src[i] == "\n" else " ")
                    i += 1
            continue
        if ch == '"':
            out.append(ch)
            i += 1
            while i < n:
                if src[i] == "\\" and i + 1 < n:
                    out.append(src[i])
                    out.append(src[i + 1])
                    i += 2
                elif src[i] == '"':
                    out.append('"')
                    i += 1
                    break
                else:
                    out.append(src[i])
                    i += 1
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def strip_comments_and_strings(src: str) -> str:
    no_comments = strip_comments_keep_strings(src)
    out: list[str] = []
    i = 0
    n = len(no_comments)
    while i < n:
        ch = no_comments[i]
        if ch == '"':
            out.append(" ")
            i += 1
            while i < n:
                if no_comments[i] == "\\" and i + 1 < n:
                    out.append(" ")
                    out.append("\n" if no_comments[i + 1] == "\n" else " ")
                    i += 2
                elif no_comments[i] == '"':
                    out.append(" ")
                    i += 1
                    break
                else:
                    out.append("\n" if no_comments[i] == "\n" else " ")
                    i += 1
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def scan_pure_core_source(rel_path: str, raw_src: str) -> list[Violation]:
    code = strip_comments_and_strings(strip_cfg_test_tail(raw_src))
    violations: list[Violation] = []
    for label, pattern in FORBIDDEN_IO_PATTERNS:
        for match in pattern.finditer(code):
            ln = code.count("\n", 0, match.start()) + 1
            violations.append(
                Violation(
                    kind="pure-core-io",
                    rel_path=rel_path,
                    line=ln,
                    actual=f"forbidden `{label}` inside pure Sans-IO core",
                    remediation=(
                        "move filesystem/network/thread/wall-clock calls to the outer host shell "
                        "and pass external events or explicit virtual clock values as parameters."
                    ),
                )
            )
    return violations


def scan_single_writer_source(
    rel_path: str,
    raw_src: str,
    owners: dict[str, frozenset[str]] = SINGLE_WRITER_OWNERS,
) -> list[Violation]:
    """Flag files that both construct a literal persisted filename AND invoke a write primitive."""
    text = strip_comments_keep_strings(strip_cfg_test_tail(raw_src))
    if not WRITE_CALL_RE.search(text):
        return []
    violations: list[Violation] = []
    lines = text.splitlines()
    for filename, allowed_owners in owners.items():
        if rel_path in allowed_owners:
            continue
        needle = f'"{filename}"'
        for idx, line in enumerate(lines, start=1):
            if needle not in line:
                continue
            # Check a small surrounding window (+/- 12 lines) for an actual disk write call
            # to avoid flagging pure read-only path lookups or UI status strings.
            lo = max(0, idx - 13)
            hi = min(len(lines), idx + 12)
            window = "\n".join(lines[lo:hi])
            if WRITE_CALL_RE.search(window):
                owner_list = ", ".join(sorted(allowed_owners))
                violations.append(
                    Violation(
                        kind="single-writer",
                        rel_path=rel_path,
                        line=idx,
                        actual=f"direct write near `{filename}` outside declared single writer ({owner_list})",
                        remediation=(
                            f"route all writes to `{filename}` exclusively through {owner_list} "
                            "so atomic temp-file + fsync + corrupt-file immunity stays centralized."
                        ),
                    )
                )
    return violations


def check_repo(repo_root: Path) -> tuple[bool, list[str]]:
    violations: list[Violation] = []

    for target in PURE_SANS_IO_TARGETS:
        path = repo_root / target.rstrip("/")
        candidates = [path] if path.is_file() else (sorted(path.rglob("*.rs")) if path.is_dir() else [])
        for rs in candidates:
            rel = rs.relative_to(repo_root)
            if is_test_only_file(rel):
                continue
            violations.extend(scan_pure_core_source(rel.as_posix(), rs.read_text(encoding="utf-8")))

    for base_name in ("crates", "apps"):
        base = repo_root / base_name
        if not base.is_dir():
            continue
        for rs in sorted(base.rglob("*.rs")):
            rel = rs.relative_to(repo_root)
            if "src" not in rel.parts or is_test_only_file(rel):
                continue
            violations.extend(scan_single_writer_source(rel.as_posix(), rs.read_text(encoding="utf-8")))

    if not violations:
        return True, [
            f"ok    architecture-purity guards ({len(PURE_SANS_IO_TARGETS)} pure Sans-IO cores, {len(SINGLE_WRITER_OWNERS)} single-writer files)"
        ]

    messages: list[str] = []
    for v in violations:
        messages.append(
            f"[PURITY FAIL:{v.kind}] {v.rel_path}:{v.line}\n"
            f"- actual: {v.actual}\n"
            f"- remediation: {v.remediation}"
        )
    return False, messages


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
    for msg in messages:
        print(msg, file=sys.stderr if not ok else sys.stdout)
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
