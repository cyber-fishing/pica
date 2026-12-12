#!/usr/bin/env python3
"""Mechanical code-budget & hygiene guards for the Pica workspace (Issue #519).

Enforces four lightweight, deterministic invariants:
  1. Zero module-level `#[allow(dead_code)]` / `#![allow(dead_code)]` (including
     `cfg_attr(..., allow(dead_code))` on `mod` declarations), plus a monotonic
     ratchet on total item-level dead-code suppressions.
  2. Production `.rs` file line-budget ratchet: new production files must stay
     <= 700 lines; legacy files recorded in `scripts/file-budget-ratchet.json`
     may only shrink, never grow.
  3. Inline `#[cfg(test)]` volume red line: production `.rs` files may contain
     at most 200 lines of inline `#[cfg(test)] mod ... { ... }` blocks (larger
     suites must be externalized via `#[path = "..._tests.rs"] mod tests;`).
  4. Script Cargo target validity: every `cargo (test|run|build|bench)` target
     (`-p/--package`, `--test`, `--example`, `--bin`, `--bench`) referenced by
     scripts under `scripts/` must exist in `cargo metadata`.
"""

from __future__ import annotations

import argparse
import ast
import json
from pathlib import Path
import re
import shlex
import subprocess
import sys
from typing import Any

DEFAULT_MAX_LINES = 700
DEFAULT_MAX_INLINE_TEST_LINES = 200
DEFAULT_RATCHET_REL = Path("scripts/file-budget-ratchet.json")

TEST_ONLY_DIRS = frozenset({"tests", "benches", "examples", "layout_audit"})
TEST_ONLY_FILES = frozenset(
    {
        "tests.rs",
        "test_support.rs",
        "input_runtime.rs",
        "layout_audit.rs",
        "full_parity_tests.rs",
        "perf_tests.rs",
    }
)
GENERATED_FILES = frozenset({"plugin_contract_gen.rs", "entities_table.rs"})

CARGO_SUBCOMMANDS = frozenset({"test", "run", "build", "bench"})
TARGET_FLAGS = {
    "--test": "test",
    "--example": "example",
    "--bin": "bin",
    "--bench": "bench",
}

MOD_DECL_RE = re.compile(
    r"^(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+[A-Za-z_][A-Za-z0-9_]*\b"
)
DEAD_CODE_ALLOW_RE = re.compile(r"\ballow\s*\([^)]*\bdead_code\b", re.DOTALL)


def is_test_only_rust_file(path: Path) -> bool:
    """Return True for standalone test/bench/example/audit Rust sources."""
    if any(part in TEST_ONLY_DIRS for part in path.parts):
        return True
    name = path.name
    return name in TEST_ONLY_FILES or name.endswith("_tests.rs")


def is_generated_rust_file(path: Path) -> bool:
    """Return True for auto-generated lookup tables exempt from line budgets."""
    return path.name in GENERATED_FILES


def iter_production_rust_files(repo_root: Path, *, include_generated: bool = True) -> list[Path]:
    """Return sorted production `.rs` paths under `crates/*/src` and `apps/*/src`."""
    found: list[Path] = []
    for base_name in ("crates", "apps"):
        base = repo_root / base_name
        if not base.is_dir():
            continue
        for crate_dir in sorted(base.iterdir()):
            src_dir = crate_dir / "src"
            if not src_dir.is_dir():
                continue
            for path in sorted(src_dir.rglob("*.rs")):
                if is_test_only_rust_file(path):
                    continue
                if not include_generated and is_generated_rust_file(path):
                    continue
                found.append(path)
    return found


def strip_rust_comments_and_strings(src: str) -> str:
    """Replace Rust comments and string/char literals with spaces, preserving newlines.

    Line numbers and byte/character offsets in the returned string match `src` 1:1.
    """
    out: list[str] = []
    i = 0
    n = len(src)
    while i < n:
        ch = src[i]

        # Line comment `// ...`
        if ch == "/" and i + 1 < n and src[i + 1] == "/":
            while i < n and src[i] != "\n":
                out.append(" ")
                i += 1
            continue

        # Nested block comment `/* ... */`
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

        # Raw string / byte raw string / c raw string: r#"..."#, br#"..."#, cr#"..."#
        raw_prefix = 0
        prev_ident = i > 0 and (src[i - 1].isalnum() or src[i - 1] == "_")
        if not prev_ident:
            if ch == "r":
                raw_prefix = 1
            elif ch in ("b", "c") and i + 1 < n and src[i + 1] == "r":
                raw_prefix = 2
        if raw_prefix:
            j = i + raw_prefix
            hashes = 0
            while j < n and src[j] == "#":
                hashes += 1
                j += 1
            if j < n and src[j] == '"':
                end_pat = '"' + ("#" * hashes)
                end_idx = src.find(end_pat, j + 1)
                end_pos = n if end_idx == -1 else end_idx + len(end_pat)
                for k in range(i, end_pos):
                    out.append("\n" if src[k] == "\n" else " ")
                i = end_pos
                continue

        # Normal string `"..."` (including b"..." and c"...")
        if ch == '"':
            out.append(" ")
            i += 1
            while i < n:
                if src[i] == "\\" and i + 1 < n:
                    out.append(" ")
                    out.append("\n" if src[i + 1] == "\n" else " ")
                    i += 2
                elif src[i] == '"':
                    out.append(" ")
                    i += 1
                    break
                else:
                    out.append("\n" if src[i] == "\n" else " ")
                    i += 1
            continue

        # Char literal `'x'`, `'\n'`, `'\u{1234}'` (avoid matching lifetimes like `'a`)
        if ch == "'":
            if i + 2 < n and src[i + 1] == "\\":
                j = i + 2
                while j < n and src[j] != "'" and src[j] != "\n":
                    j += 1
                if j < n and src[j] == "'":
                    out.append(" " * (j + 1 - i))
                    i = j + 1
                    continue
            elif i + 2 < n and src[i + 2] == "'" and src[i + 1] != "\n":
                out.append("   ")
                i += 3
                continue
            out.append(ch)
            i += 1
            continue

        out.append(ch)
        i += 1

    return "".join(out)


def _find_matching_bracket(clean: str, open_idx: int, open_ch: str, close_ch: str) -> int:
    """Return index of matching `close_ch` for `clean[open_idx] == open_ch`, or -1."""
    depth = 0
    n = len(clean)
    i = open_idx
    while i < n:
        ch = clean[i]
        if ch == open_ch:
            depth += 1
        elif ch == close_ch:
            depth -= 1
            if depth == 0:
                return i
        i += 1
    return -1


def _skip_ws_and_outer_attrs(clean: str, idx: int) -> int:
    """Advance past whitespace and consecutive `#[...]` outer attributes."""
    n = len(clean)
    i = idx
    while i < n:
        while i < n and clean[i].isspace():
            i += 1
        if i + 1 < n and clean[i] == "#" and clean[i + 1] == "[":
            close = _find_matching_bracket(clean, i + 1, "[", "]")
            if close == -1:
                return n
            i = close + 1
            continue
        break
    return i


def _is_cfg_test_attr(attr_body: str) -> bool:
    """Return True if attribute body is `cfg(test)` or `cfg(all(..., test, ...))`."""
    compact = re.sub(r"\s+", "", attr_body)
    if compact == "cfg(test)":
        return True
    if not (compact.startswith("cfg(all(") and compact.endswith("))")):
        return False
    inner = compact[len("cfg(all(") : -2]
    # Split top-level comma-separated predicates inside `all(...)`.
    parts: list[str] = []
    depth = 0
    start = 0
    for idx, ch in enumerate(inner):
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth = max(0, depth - 1)
        elif ch == "," and depth == 0:
            parts.append(inner[start:idx])
            start = idx + 1
    parts.append(inner[start:])
    return "test" in parts


def find_inline_cfg_test_mod_spans(clean: str) -> list[tuple[int, int, int, int]]:
    """Return `(start_idx, end_idx, start_line, end_line)` for inline `#[cfg(test)] mod { ... }` blocks."""
    spans: list[tuple[int, int, int, int]] = []
    n = len(clean)
    i = 0
    while i < n:
        pos = clean.find("#[", i)
        if pos == -1:
            break
        close = _find_matching_bracket(clean, pos + 1, "[", "]")
        if close == -1:
            break
        attr_body = clean[pos + 2 : close]
        if not _is_cfg_test_attr(attr_body):
            i = close + 1
            continue

        after = _skip_ws_and_outer_attrs(clean, close + 1)
        if not MOD_DECL_RE.match(clean[after:]):
            i = close + 1
            continue

        # Distinguish inline `mod tests { ... }` from external `mod tests;`.
        k = after
        found: str | None = None
        while k < n:
            if clean[k] in (";", "{"):
                found = clean[k]
                break
            k += 1
        if found != "{":
            i = (k + 1) if k < n else n
            continue

        end_brace = _find_matching_bracket(clean, k, "{", "}")
        if end_brace == -1:
            end_brace = n - 1
        start_line = clean.count("\n", 0, pos) + 1
        end_line = clean.count("\n", 0, end_brace) + 1
        spans.append((pos, end_brace + 1, start_line, end_line))
        i = end_brace + 1

    return spans


def _in_any_span(idx: int, spans: list[tuple[int, int, int, int]]) -> bool:
    return any(start <= idx < end for start, end, _, _ in spans)


# ─────────────────────────────────────────────────────────────────────────────
# Guard 1: Zero module-level `allow(dead_code)` + item-level ratchet
# ─────────────────────────────────────────────────────────────────────────────
def scan_dead_code_allows(
    repo_root: Path,
) -> tuple[list[tuple[str, int, str]], list[tuple[str, int]]]:
    """Return `(module_level_violations, item_level_occurrences)` across production Rust files."""
    module_violations: list[tuple[str, int, str]] = []
    item_occurrences: list[tuple[str, int]] = []

    for path in iter_production_rust_files(repo_root, include_generated=False):
        rel = path.relative_to(repo_root).as_posix()
        src = path.read_text(encoding="utf-8")
        clean = strip_rust_comments_and_strings(src)
        test_mod_spans = find_inline_cfg_test_mod_spans(clean)

        n = len(clean)
        i = 0
        while i < n:
            pos = clean.find("#", i)
            if pos == -1:
                break
            is_inner = pos + 2 < n and clean[pos + 1] == "!" and clean[pos + 2] == "["
            is_outer = pos + 1 < n and clean[pos + 1] == "["
            if not (is_inner or is_outer):
                i = pos + 1
                continue

            bracket_idx = pos + 2 if is_inner else pos + 1
            close = _find_matching_bracket(clean, bracket_idx, "[", "]")
            if close == -1:
                break
            i = close + 1

            if _in_any_span(pos, test_mod_spans):
                continue

            attr_body = clean[bracket_idx + 1 : close]
            if not DEAD_CODE_ALLOW_RE.search(attr_body):
                continue

            line_no = clean.count("\n", 0, pos) + 1
            if is_inner:
                module_violations.append((rel, line_no, "inner crate/module `#![allow(dead_code)]`"))
                continue

            after = _skip_ws_and_outer_attrs(clean, close + 1)
            if MOD_DECL_RE.match(clean[after:]):
                module_violations.append(
                    (rel, line_no, "module-level `#[allow(dead_code)]` on `mod` declaration")
                )
            else:
                item_occurrences.append((rel, line_no))

    return module_violations, item_occurrences


def check_dead_code_guard(
    repo_root: Path, max_item_allow_dead_code: int
) -> tuple[list[str], list[str], int]:
    """Run Guard 1 and return `(errors, notes, current_item_count)`."""
    errors: list[str] = []
    notes: list[str] = []
    module_violations, item_occurrences = scan_dead_code_allows(repo_root)

    for rel, line_no, reason in module_violations:
        errors.append(
            f"[dead-code] {rel}:{line_no}: forbidden {reason} "
            "(delete unused code or narrow suppression to a justified item)"
        )

    item_count = len(item_occurrences)
    if item_count > max_item_allow_dead_code:
        counts_by_file: dict[str, int] = {}
        for rel, _ in item_occurrences:
            counts_by_file[rel] = counts_by_file.get(rel, 0) + 1
        top = ", ".join(
            f"{rel} ({cnt})"
            for rel, cnt in sorted(counts_by_file.items(), key=lambda kv: (-kv[1], kv[0]))[:8]
        )
        errors.append(
            f"[dead-code] item-level `allow(dead_code)` count is {item_count}, "
            f"exceeding ratchet cap {max_item_allow_dead_code} "
            f"(top files: {top}). Remove dead code instead of adding suppressions."
        )
    elif item_count < max_item_allow_dead_code:
        notes.append(
            f"[dead-code] item-level `allow(dead_code)` dropped to {item_count} "
            f"(ratchet {max_item_allow_dead_code}); tighten with "
            "`python3 -I scripts/check-file-budget.py --update-ratchet`"
        )

    return errors, notes, item_count


# ─────────────────────────────────────────────────────────────────────────────
# Guard 2: Production `.rs` file line-budget ratchet
# ─────────────────────────────────────────────────────────────────────────────
def scan_production_line_counts(repo_root: Path) -> dict[str, int]:
    """Return `{posix_rel_path: line_count}` for non-test, non-generated Rust sources."""
    counts: dict[str, int] = {}
    for path in iter_production_rust_files(repo_root, include_generated=False):
        rel = path.relative_to(repo_root).as_posix()
        counts[rel] = len(path.read_text(encoding="utf-8").splitlines())
    return counts


def check_file_line_budget_guard(
    repo_root: Path, ratchet: dict[str, Any]
) -> tuple[list[str], list[str], dict[str, int]]:
    """Run Guard 2 and return `(errors, notes, actual_counts)`."""
    errors: list[str] = []
    notes: list[str] = []
    default_max = int(ratchet.get("default_max_lines", DEFAULT_MAX_LINES))
    recorded: dict[str, int] = dict(ratchet.get("file_line_ratchets", {}))
    actual = scan_production_line_counts(repo_root)

    shrinkable: list[str] = []
    for rel, lines in sorted(actual.items()):
        if rel in recorded:
            cap = int(recorded[rel])
            if lines > cap:
                errors.append(
                    f"[file-budget] {rel}: {lines} lines exceeds ratchet cap {cap} "
                    f"(+{lines - cap} lines). Split into <= {default_max}-line submodules "
                    "instead of growing a legacy large file."
                )
            elif lines < cap:
                shrinkable.append(f"{rel} ({cap} -> {lines})")
        elif lines > default_max:
            errors.append(
                f"[file-budget] {rel}: {lines} lines exceeds new-file budget of "
                f"{default_max} lines (+{lines - default_max}). Split into <= {default_max}-line submodules."
            )

    removed = sorted(rel for rel in recorded if rel not in actual)
    if shrinkable or removed:
        notes.append(
            f"[file-budget] {len(shrinkable)} ratcheted file(s) shrunk and {len(removed)} removed; "
            "tighten with `python3 -I scripts/check-file-budget.py --update-ratchet`"
        )

    return errors, notes, actual


# ─────────────────────────────────────────────────────────────────────────────
# Guard 3: Inline `#[cfg(test)]` volume red line (`<= 200` lines)
# ─────────────────────────────────────────────────────────────────────────────
def check_inline_test_guard(
    repo_root: Path, max_inline_test_lines: int = DEFAULT_MAX_INLINE_TEST_LINES
) -> list[str]:
    """Run Guard 3 and return list of violations."""
    errors: list[str] = []
    for path in iter_production_rust_files(repo_root, include_generated=True):
        rel = path.relative_to(repo_root).as_posix()
        src = path.read_text(encoding="utf-8")
        clean = strip_rust_comments_and_strings(src)
        spans = find_inline_cfg_test_mod_spans(clean)
        total = sum(end_line - start_line + 1 for _, _, start_line, end_line in spans)
        if total > max_inline_test_lines:
            errors.append(
                f"[inline-tests] {rel}: {total} inline `#[cfg(test)]` lines exceeds "
                f"red line of {max_inline_test_lines} lines. Externalize to a sibling "
                '`#[cfg(test)] #[path = "..._tests.rs"] mod tests;` file.'
            )
    return errors


# ─────────────────────────────────────────────────────────────────────────────
# Guard 4: Script Cargo target validity guard
# ─────────────────────────────────────────────────────────────────────────────
def load_cargo_targets(repo_root: Path, metadata: dict[str, Any] | None = None) -> dict[str, dict[str, set[str]]]:
    """Return `{pkg_name: {target_kind: {target_name, ...}}}` from Cargo metadata."""
    if metadata is None:
        raw = subprocess.check_output(
            ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"],
            cwd=repo_root,
            text=True,
        )
        metadata = json.loads(raw)

    catalog: dict[str, dict[str, set[str]]] = {}
    for pkg in metadata.get("packages", []):
        by_kind: dict[str, set[str]] = {
            "test": set(),
            "example": set(),
            "bin": set(),
            "bench": set(),
        }
        for target in pkg.get("targets", []):
            name = target.get("name", "")
            for kind in target.get("kind", []):
                if kind in by_kind:
                    by_kind[kind].add(name)
        catalog[pkg["name"]] = by_kind
    return catalog


def _is_dynamic_token(token: str) -> bool:
    return (
        not token
        or token == "<expr>"
        or "$" in token
        or "{" in token
        or "}" in token
        or "*" in token
    )


def _extract_cargo_invocations_from_py(src: str) -> list[tuple[int, list[str]]]:
    invocations: list[tuple[int, list[str]]] = []
    try:
        tree = ast.parse(src)
    except SyntaxError:
        return invocations

    for node in ast.walk(tree):
        if isinstance(node, (ast.List, ast.Tuple)) and len(node.elts) >= 2:
            first, second = node.elts[0], node.elts[1]
            if not (isinstance(first, ast.Constant) and isinstance(first.value, str)):
                continue
            if not (isinstance(second, ast.Constant) and isinstance(second.value, str)):
                continue
            cmd = first.value.rsplit("/", 1)[-1]
            if cmd != "cargo" or second.value not in CARGO_SUBCOMMANDS:
                continue
            tokens: list[str] = []
            for elt in node.elts:
                if isinstance(elt, ast.Constant) and isinstance(elt.value, str):
                    tokens.append(elt.value)
                else:
                    tokens.append("<expr>")
            invocations.append((getattr(node, "lineno", 1), tokens))
    return invocations


def _extract_cargo_invocations_from_sh(src: str) -> list[tuple[int, list[str]]]:
    invocations: list[tuple[int, list[str]]] = []
    raw_lines = src.splitlines()
    logical_lines: list[tuple[int, str]] = []
    idx = 0
    while idx < len(raw_lines):
        start_line = idx + 1
        buf = raw_lines[idx]
        while buf.rstrip().endswith("\\") and idx + 1 < len(raw_lines):
            buf = buf.rstrip()[:-1] + " " + raw_lines[idx + 1]
            idx += 1
        logical_lines.append((start_line, buf))
        idx += 1

    for line_no, line in logical_lines:
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        # Split shell pipelines / compound lists cleanly.
        for segment in re.split(r"&&|\|\||;|\|", line):
            segment = segment.strip()
            if not segment or segment.startswith("#"):
                continue
            try:
                tokens = shlex.split(segment, comments=True)
            except ValueError:
                tokens = segment.split()
            if len(tokens) < 2:
                continue
            # Skip leading VAR=val env assignments.
            pos = 0
            while pos < len(tokens) and re.match(r"^[A-Za-z_][A-Za-z0-9_]*=", tokens[pos]):
                pos += 1
            if pos + 1 >= len(tokens):
                continue
            cmd = tokens[pos].rsplit("/", 1)[-1]
            if cmd in ("cargo", "$CARGO", "${CARGO}") and tokens[pos + 1] in CARGO_SUBCOMMANDS:
                invocations.append((line_no, tokens[pos:]))
    return invocations


def _extract_cargo_invocations_from_ps1(src: str) -> list[tuple[int, list[str]]]:
    invocations: list[tuple[int, list[str]]] = []
    for line_no, line in enumerate(src.splitlines(), 1):
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        m = re.search(r"\bcargo\s+@\(([^)]*)\)", line)
        if m:
            inner = m.group(1)
            args = [tok.strip("\"'") for tok in re.split(r"\s*,\s*", inner) if tok.strip()]
            if args and args[0] in CARGO_SUBCOMMANDS:
                invocations.append((line_no, ["cargo", *args]))
            continue
        m2 = re.search(r"\bcargo\s+(test|run|build|bench)\b(.*)", line)
        if m2:
            try:
                tail = shlex.split(m2.group(2), comments=True)
            except ValueError:
                tail = m2.group(2).split()
            invocations.append((line_no, ["cargo", m2.group(1), *tail]))
    return invocations


def _parse_cargo_target_refs(
    tokens: list[str],
) -> tuple[list[str], list[tuple[str, str]]]:
    """Extract `(packages, [(target_kind, target_name), ...])` from cargo argv."""
    packages: list[str] = []
    targets: list[tuple[str, str]] = []
    i = 2  # skip `cargo <subcommand>`
    while i < len(tokens):
        tok = tokens[i]
        if tok == "--":
            break
        if tok in ("-p", "--package"):
            if i + 1 < len(tokens):
                pkg = tokens[i + 1]
                if not _is_dynamic_token(pkg):
                    packages.append(pkg)
                i += 2
                continue
        elif tok.startswith("--package="):
            pkg = tok.split("=", 1)[1]
            if not _is_dynamic_token(pkg):
                packages.append(pkg)
            i += 1
            continue
        elif tok in TARGET_FLAGS:
            if i + 1 < len(tokens):
                name = tokens[i + 1]
                if not _is_dynamic_token(name):
                    targets.append((TARGET_FLAGS[tok], name))
                i += 2
                continue
        else:
            matched_eq = False
            for flag, kind in TARGET_FLAGS.items():
                prefix = f"{flag}="
                if tok.startswith(prefix):
                    name = tok[len(prefix) :]
                    if not _is_dynamic_token(name):
                        targets.append((kind, name))
                    matched_eq = True
                    break
            if matched_eq:
                i += 1
                continue
        i += 1
    return packages, targets


def check_script_cargo_targets_guard(
    repo_root: Path, metadata: dict[str, Any] | None = None
) -> list[str]:
    """Run Guard 4 and return list of invalid Cargo package/target references."""
    scripts_dir = repo_root / "scripts"
    if not scripts_dir.is_dir():
        return []

    catalog = load_cargo_targets(repo_root, metadata=metadata)
    all_by_kind: dict[str, set[str]] = {
        kind: set().union(*(pkg_targets[kind] for pkg_targets in catalog.values()))
        if catalog
        else set()
        for kind in ("test", "example", "bin", "bench")
    }

    errors: list[str] = []
    for path in sorted(scripts_dir.rglob("*")):
        if not path.is_file() or "__pycache__" in path.parts:
            continue
        if path.name.startswith("test_"):
            continue
        if path.suffix not in (".sh", ".py", ".ps1"):
            continue

        rel = path.relative_to(repo_root).as_posix()
        src = path.read_text(encoding="utf-8", errors="replace")
        if path.suffix == ".py":
            invocations = _extract_cargo_invocations_from_py(src)
        elif path.suffix == ".sh":
            invocations = _extract_cargo_invocations_from_sh(src)
        else:
            invocations = _extract_cargo_invocations_from_ps1(src)

        for line_no, tokens in invocations:
            packages, targets = _parse_cargo_target_refs(tokens)
            valid_pkgs: list[str] = []
            for pkg in packages:
                if pkg not in catalog:
                    errors.append(
                        f"[cargo-targets] {rel}:{line_no}: unknown workspace package `{pkg}` "
                        f"in `{' '.join(tokens)}`"
                    )
                else:
                    valid_pkgs.append(pkg)

            for kind, target_name in targets:
                if packages:
                    if not valid_pkgs:
                        continue
                    if not any(target_name in catalog[p][kind] for p in valid_pkgs):
                        avail = sorted(set().union(*(catalog[p][kind] for p in valid_pkgs)))
                        errors.append(
                            f"[cargo-targets] {rel}:{line_no}: `{kind}` target `{target_name}` "
                            f"does not exist in package(s) {', '.join(valid_pkgs)} "
                            f"(available: {', '.join(avail) or 'none'})"
                        )
                elif target_name not in all_by_kind[kind]:
                    avail = sorted(all_by_kind[kind])
                    errors.append(
                        f"[cargo-targets] {rel}:{line_no}: workspace `{kind}` target "
                        f"`{target_name}` does not exist (available: {', '.join(avail) or 'none'})"
                    )

    return errors


# ─────────────────────────────────────────────────────────────────────────────
# Ratchet load/update & CLI entry point
# ─────────────────────────────────────────────────────────────────────────────
def load_ratchet(ratchet_path: Path) -> dict[str, Any]:
    if not ratchet_path.is_file():
        return {
            "default_max_lines": DEFAULT_MAX_LINES,
            "max_inline_test_lines": DEFAULT_MAX_INLINE_TEST_LINES,
            "max_item_allow_dead_code": 0,
            "file_line_ratchets": {},
        }
    return json.loads(ratchet_path.read_text(encoding="utf-8"))


def update_ratchet(
    repo_root: Path,
    ratchet_path: Path,
    *,
    allow_increase: bool = False,
) -> tuple[bool, list[str], dict[str, Any]]:
    """Update ratchet JSON, refusing increases unless `allow_increase=True`."""
    existed = ratchet_path.is_file()
    existing = load_ratchet(ratchet_path)
    default_max = int(existing.get("default_max_lines", DEFAULT_MAX_LINES))
    max_inline = int(existing.get("max_inline_test_lines", DEFAULT_MAX_INLINE_TEST_LINES))
    old_dc = int(existing.get("max_item_allow_dead_code", 0)) if existed else None
    old_files: dict[str, int] = dict(existing.get("file_line_ratchets", {}))

    actual_lines = scan_production_line_counts(repo_root)
    _, item_allows = scan_dead_code_allows(repo_root)
    actual_dc = len(item_allows)

    errors: list[str] = []
    if old_dc is not None and actual_dc > old_dc and not allow_increase:
        errors.append(
            f"refusing to raise max_item_allow_dead_code ({old_dc} -> {actual_dc}) "
            "without --allow-increase"
        )
        new_dc = old_dc
    else:
        new_dc = actual_dc if (old_dc is None or allow_increase) else min(old_dc, actual_dc)

    new_files: dict[str, int] = {}
    for rel, lines in sorted(actual_lines.items()):
        if lines <= default_max:
            continue
        if rel in old_files:
            old_cap = int(old_files[rel])
            if lines > old_cap and not allow_increase:
                errors.append(
                    f"refusing to raise ratchet for {rel} ({old_cap} -> {lines}) "
                    "without --allow-increase"
                )
                new_files[rel] = old_cap
            else:
                new_files[rel] = lines if allow_increase else min(old_cap, lines)
        elif not existed or allow_increase:
            new_files[rel] = lines
        else:
            errors.append(
                f"refusing to add new >{default_max}-line file {rel} ({lines} lines) "
                "without --allow-increase"
            )

    updated = {
        "default_max_lines": default_max,
        "max_inline_test_lines": max_inline,
        "max_item_allow_dead_code": new_dc,
        "file_line_ratchets": new_files,
    }

    if errors:
        return False, errors, updated

    ratchet_path.parent.mkdir(parents=True, exist_ok=True)
    ratchet_path.write_text(json.dumps(updated, indent=2) + "\n", encoding="utf-8")
    return True, [], updated


def run_all_checks(
    repo_root: Path,
    ratchet_path: Path,
    *,
    metadata: dict[str, Any] | None = None,
) -> tuple[bool, list[str], list[str], dict[str, int]]:
    """Run all 4 mechanical guards and return `(ok, errors, notes, stats)`."""
    if not ratchet_path.is_file():
        return (
            False,
            [
                f"missing ratchet file: {ratchet_path.relative_to(repo_root).as_posix()} "
                "(generate with `python3 -I scripts/check-file-budget.py --update-ratchet --allow-increase`)"
            ],
            [],
            {},
        )

    ratchet = load_ratchet(ratchet_path)
    errors: list[str] = []
    notes: list[str] = []

    dc_errors, dc_notes, dc_count = check_dead_code_guard(
        repo_root, int(ratchet.get("max_item_allow_dead_code", 0))
    )
    errors.extend(dc_errors)
    notes.extend(dc_notes)

    fb_errors, fb_notes, line_counts = check_file_line_budget_guard(repo_root, ratchet)
    errors.extend(fb_errors)
    notes.extend(fb_notes)

    it_errors = check_inline_test_guard(
        repo_root, int(ratchet.get("max_inline_test_lines", DEFAULT_MAX_INLINE_TEST_LINES))
    )
    errors.extend(it_errors)

    ct_errors = check_script_cargo_targets_guard(repo_root, metadata=metadata)
    errors.extend(ct_errors)

    stats = {
        "production_files": len(line_counts),
        "ratcheted_files": len(ratchet.get("file_line_ratchets", {})),
        "ge_1500_files": sum(1 for n in line_counts.values() if n >= 1500),
        "item_allow_dead_code": dc_count,
    }
    return len(errors) == 0, errors, notes, stats


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=Path(__file__).resolve().parent.parent,
        help="Repository root directory (defaults to parent of scripts/)",
    )
    parser.add_argument(
        "--ratchet",
        type=Path,
        default=None,
        help="Path to ratchet JSON (defaults to <repo-root>/scripts/file-budget-ratchet.json)",
    )
    parser.add_argument(
        "--update-ratchet",
        action="store_true",
        help="Tighten ratchet JSON to current file line counts and dead-code count (never raises unless --allow-increase)",
    )
    parser.add_argument(
        "--allow-increase",
        action="store_true",
        help="Used with --update-ratchet to allow adding or raising ratchet entries",
    )
    args = parser.parse_args(argv)
    repo_root = args.repo_root.resolve()
    ratchet_path = (args.ratchet or (repo_root / DEFAULT_RATCHET_REL)).resolve()

    if args.update_ratchet:
        ok, errs, updated = update_ratchet(
            repo_root, ratchet_path, allow_increase=args.allow_increase
        )
        if not ok:
            for err in errs:
                print(f"FAIL  {err}", file=sys.stderr)
            return 1
        print(
            f"ok    updated {ratchet_path.relative_to(repo_root).as_posix()} "
            f"({len(updated['file_line_ratchets'])} files > {updated['default_max_lines']}L, "
            f"max_item_allow_dead_code={updated['max_item_allow_dead_code']})"
        )
        return 0

    ok, errors, notes, stats = run_all_checks(repo_root, ratchet_path)
    for note in notes:
        print(f"note  {note}")
    for err in errors:
        print(f"FAIL  {err}", file=sys.stderr)
    if not ok:
        print(f"FAIL  file-budget & hygiene guards failed ({len(errors)} violation(s))", file=sys.stderr)
        return 1

    print(
        f"ok    file-budget & hygiene guards "
        f"({stats['production_files']} prod files, {stats['ratcheted_files']} ratcheted > 700L, "
        f"{stats['ge_1500_files']} >= 1500L, {stats['item_allow_dead_code']} item allow(dead_code), "
        f"0 module allow(dead_code), 0 inline tests > 200L, all script cargo targets valid)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
