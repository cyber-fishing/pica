#!/usr/bin/env python3
"""Directory-aggregated monotonic coverage ratchet with Agent-legible diagnostics.

Designed for Rust stable `cargo llvm-cov --json` (line/region coverage, plus
optional branch coverage when present in the report).

Key guardrails (per `graph-harness` 04-coverage-and-mutation):
  1. Protects only high-risk core directories (not the ~70% ordinary UI/glue layer),
     aggregating coverage per directory so file splits/refactors do not trigger
     spurious failures.
  2. Explicitly blocks any newly added 0%-covered production `.rs` file inside a
     protected directory (preventing bypass via splitting code into new files).
  3. Emits three-part Agent-legible diagnostics on every failure:
     (1) directory/file + exact uncovered line ranges,
     (2) actual coverage vs. baseline / zero-coverage policy,
     (3) concrete remediation guidance.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import json
import os
from pathlib import Path
import sys
from typing import Any

TEST_ONLY_DIRS = frozenset({"tests", "benches", "examples", "layout_audit"})
TEST_ONLY_FILES = frozenset({"tests.rs", "test_support.rs", "full_parity_tests.rs", "perf_tests.rs"})
GENERATED_FILES = frozenset({"plugin_contract_gen.rs", "entities_table.rs"})


@dataclass(frozen=True)
class FileCov:
    path: str
    lines_covered: int
    lines_total: int
    regions_covered: int
    regions_total: int
    branches_covered: int
    branches_total: int
    uncovered_lines: tuple[int, ...]

    @property
    def line_pct(self) -> float:
        return 100.0 if self.lines_total == 0 else round(self.lines_covered * 100.0 / self.lines_total, 2)

    @property
    def region_pct(self) -> float:
        return (
            100.0
            if self.regions_total == 0
            else round(self.regions_covered * 100.0 / self.regions_total, 2)
        )


def is_production_source(rel_path: str) -> bool:
    p = Path(rel_path)
    if p.suffix != ".rs":
        return False
    if any(part in TEST_ONLY_DIRS for part in p.parts):
        return False
    name = p.name
    if name in TEST_ONLY_FILES or name in GENERATED_FILES or name.endswith("_tests.rs"):
        return False
    return True


def normalize_path(raw_path: str, root: Path | None) -> str:
    candidate = raw_path.replace("\\", "/")
    if root is not None:
        root_resolved = root.resolve()
        try:
            p = Path(raw_path)
            resolved = p.resolve() if p.is_absolute() else (root_resolved / p).resolve()
            return resolved.relative_to(root_resolved).as_posix()
        except ValueError:
            pass
    while candidate.startswith("./"):
        candidate = candidate[2:]
    return candidate


def format_line_ranges(lines: tuple[int, ...] | list[int], max_ranges: int = 16) -> str:
    unique_sorted = sorted(set(lines))
    if not unique_sorted:
        return "(none)"
    ranges: list[str] = []
    start = prev = unique_sorted[0]
    for ln in unique_sorted[1:]:
        if ln == prev + 1:
            prev = ln
        else:
            ranges.append(f"L{start}" if start == prev else f"L{start}-L{prev}")
            start = prev = ln
    ranges.append(f"L{start}" if start == prev else f"L{start}-L{prev}")
    if len(ranges) > max_ranges:
        return ", ".join(ranges[:max_ranges]) + f", ... ({len(unique_sorted)} lines total)"
    return ", ".join(ranges)


def uncovered_lines_from_llvm_segments(segments: list[list[Any]]) -> tuple[int, ...]:
    if not segments:
        return ()
    by_line: dict[int, list[list[Any]]] = {}
    max_line = 0
    for seg in segments:
        if len(seg) < 5:
            continue
        ln = int(seg[0])
        by_line.setdefault(ln, []).append(seg)
        if ln > max_line:
            max_line = ln
    if max_line == 0:
        return ()

    uncovered: list[int] = []
    active_count: int | None = None
    for ln in range(min(by_line.keys()), max_line + 1):
        segs = by_line.get(ln)
        if not segs:
            if active_count == 0:
                uncovered.append(ln)
            continue
        line_counts: list[int] = []
        if int(segs[0][1]) > 1 and active_count is not None:
            line_counts.append(active_count)
        for seg in segs:
            count = int(seg[2])
            has_count = bool(seg[3])
            is_entry = bool(seg[4])
            is_gap = bool(seg[5]) if len(seg) >= 6 else False
            if has_count and not is_gap and is_entry:
                line_counts.append(count)
            if not has_count:
                active_count = None
            elif not is_gap:
                active_count = count
        if line_counts and max(line_counts) == 0:
            uncovered.append(ln)
    return tuple(uncovered)


def parse_llvm_cov_json(data: dict[str, Any], root: Path | None) -> dict[str, FileCov]:
    result: dict[str, FileCov] = {}
    for entry in data.get("data", []):
        for file_obj in entry.get("files", []):
            raw_name = file_obj.get("filename", "")
            if not raw_name:
                continue
            path = normalize_path(raw_name, root)
            summary = file_obj.get("summary", {})
            lines_info = summary.get("lines", {})
            regions_info = summary.get("regions", {})
            branches_info = summary.get("branches", {})
            result[path] = FileCov(
                path=path,
                lines_covered=int(lines_info.get("covered", 0)),
                lines_total=int(lines_info.get("count", 0)),
                regions_covered=int(regions_info.get("covered", 0)),
                regions_total=int(regions_info.get("count", 0)),
                branches_covered=int(branches_info.get("covered", 0)),
                branches_total=int(branches_info.get("count", 0)),
                uncovered_lines=uncovered_lines_from_llvm_segments(file_obj.get("segments", [])),
            )
    return result


def collect_disk_prod_files(root: Path | None, prefix: str) -> list[str]:
    if root is None:
        return []
    target = (root / prefix.rstrip("/")).resolve()
    root_resolved = root.resolve()
    if target.is_file():
        rel = target.relative_to(root_resolved).as_posix()
        return [rel] if is_production_source(rel) else []
    if not target.is_dir():
        return []
    found: list[str] = []
    for rs in sorted(target.rglob("*.rs")):
        rel = rs.relative_to(root_resolved).as_posix()
        if is_production_source(rel):
            found.append(rel)
    return found


def aggregate_dir(
    coverage: dict[str, FileCov],
    prefix: str,
    root: Path | None,
) -> tuple[float, float, list[FileCov], list[str]]:
    norm = prefix.replace("\\", "/").lstrip("./")
    matched = [
        fc
        for path, fc in sorted(coverage.items())
        if is_production_source(path) and (path == norm.rstrip("/") or path.startswith(norm))
    ]
    lines_cov = sum(f.lines_covered for f in matched)
    lines_tot = sum(f.lines_total for f in matched)
    reg_cov = sum(f.regions_covered for f in matched)
    reg_tot = sum(f.regions_total for f in matched)
    line_pct = 100.0 if lines_tot == 0 else round(lines_cov * 100.0 / lines_tot, 2)
    reg_pct = 100.0 if reg_tot == 0 else round(reg_cov * 100.0 / reg_tot, 2)

    # Detect production `.rs` files in `prefix` with 0 covered lines (including files
    # completely absent from the llvm-cov report because zero tests compiled/ran them).
    zero_files: list[str] = []
    seen_zero: set[str] = set()
    for fc in matched:
        if fc.lines_total > 0 and fc.lines_covered == 0:
            zero_files.append(fc.path)
            seen_zero.add(fc.path)
    for disk_rel in collect_disk_prod_files(root, norm):
        if disk_rel not in coverage and disk_rel not in seen_zero:
            # Skip tiny re-export-only `mod.rs` / `lib.rs` with zero executable statements
            # only if file has no `fn ` definitions.
            if root is not None:
                text = (root / disk_rel).read_text(encoding="utf-8", errors="replace")
                if "fn " not in text:
                    continue
            zero_files.append(disk_rel)
            seen_zero.add(disk_rel)

    return line_pct, reg_pct, matched, zero_files


def check_ratchet(
    coverage: dict[str, FileCov],
    baseline: dict[str, Any],
    *,
    root: Path | None,
    tolerance: float = 0.0,
) -> tuple[list[str], list[str]]:
    failures: list[str] = []
    improvements: list[str] = []
    protected: dict[str, Any] = baseline.get("protected_dirs", {})

    for prefix in sorted(protected.keys()):
        entry = protected[prefix]
        base_line = float(entry["line_pct"])
        base_region = float(entry["region_pct"]) if entry.get("region_pct") is not None else None
        line_pct, region_pct, matched, zero_files = aggregate_dir(coverage, prefix, root)

        if not matched:
            failures.append(
                "\n".join(
                    [
                        f"[COVERAGE-RATCHET FAIL] {prefix}",
                        "- actual: 0 production source files found in llvm-cov report",
                        "- remediation: ensure the crate/directory is included in `cargo llvm-cov -p ... --json` or update `scripts/coverage-ratchet.json` after explicit human review.",
                    ]
                )
            )
            continue

        if zero_files:
            failures.append(
                "\n".join(
                    [
                        f"[COVERAGE-RATCHET FAIL] {prefix} (zero-coverage file blocked)",
                        f"- actual: {len(zero_files)} production file(s) have 0% coverage: {', '.join(zero_files)}",
                        "- remediation: add graph walker edges / unit tests covering these new file(s), or delete unreachable dead code. Do not bypass coverage ratchets by splitting code into untested files.",
                    ]
                )
            )

        if line_pct + tolerance < base_line:
            drop = round(base_line - line_pct, 2)
            worst = sorted(
                (f for f in matched if f.uncovered_lines),
                key=lambda f: f.lines_total - f.lines_covered,
                reverse=True,
            )[:5]
            detail_lines = [
                f"  * {f.path} ({f.line_pct:.1f}%): {format_line_ranges(f.uncovered_lines)}"
                for f in worst
            ]
            msg = [
                f"[COVERAGE-RATCHET FAIL] {prefix}",
                f"- actual: directory line coverage {line_pct:.1f}% < baseline {base_line:.1f}% (dropped {drop:.1f}%)",
            ]
            if detail_lines:
                msg.append("- uncovered hot spots:\n" + "\n".join(detail_lines))
            msg.append(
                "- remediation: inspect the uncovered branches above; either add corresponding graph edges / fault injection in the walker, or delete unreachable dead code. Never lower `scripts/coverage-ratchet.json` without explicit human approval."
            )
            failures.append("\n".join(msg))
        elif line_pct > base_line:
            improvements.append(
                f"[COVERAGE-RATCHET UP] {prefix}: line coverage {base_line:.1f}% -> {line_pct:.1f}%"
            )

        if base_region is not None:
            if region_pct + tolerance < base_region:
                drop = round(base_region - region_pct, 2)
                failures.append(
                    "\n".join(
                        [
                            f"[COVERAGE-RATCHET FAIL] {prefix}",
                            f"- actual: directory region coverage {region_pct:.1f}% < baseline {base_region:.1f}% (dropped {drop:.1f}%)",
                            "- remediation: cover the missed control-flow branches via graph walker edges / fault tests or delete dead branches; never lower baselines without human approval.",
                        ]
                    )
                )
            elif region_pct > base_region:
                improvements.append(
                    f"[COVERAGE-RATCHET UP] {prefix}: region coverage {base_region:.1f}% -> {region_pct:.1f}%"
                )

    return failures, improvements


def build_updated_baseline(
    coverage: dict[str, FileCov],
    existing: dict[str, Any],
    *,
    root: Path | None,
    allow_decrease: bool,
) -> tuple[dict[str, Any], list[str]]:
    protected = dict(existing.get("protected_dirs", {}))
    regressions: list[str] = []
    next_dirs: dict[str, dict[str, float]] = {}

    for prefix in sorted(protected.keys()):
        entry = protected[prefix]
        base_line = float(entry["line_pct"])
        base_region = float(entry["region_pct"]) if entry.get("region_pct") is not None else None
        line_pct, region_pct, matched, zero_files = aggregate_dir(coverage, prefix, root)
        if not matched:
            regressions.append(f"{prefix}: missing from llvm-cov report")
            next_dirs[prefix] = entry
            continue
        if zero_files and not allow_decrease:
            regressions.append(f"{prefix}: zero-coverage file(s) present ({', '.join(zero_files)})")
        next_line = line_pct
        if line_pct < base_line and not allow_decrease:
            regressions.append(f"{prefix}: line {line_pct:.1f}% < baseline {base_line:.1f}%")
            next_line = base_line
        next_entry: dict[str, float] = {"line_pct": round(next_line, 2)}
        if base_region is not None:
            next_reg = region_pct
            if region_pct < base_region and not allow_decrease:
                regressions.append(f"{prefix}: region {region_pct:.1f}% < baseline {base_region:.1f}%")
                next_reg = base_region
            next_entry["region_pct"] = round(next_reg, 2)
        next_dirs[prefix] = next_entry

    updated = dict(existing)
    updated["protected_dirs"] = next_dirs
    return updated, regressions


def write_json_atomic(path: Path, payload: dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(f".{path.name}.{os.getpid()}.tmp")
    text = json.dumps(payload, indent=2, sort_keys=True, ensure_ascii=False) + "\n"
    with tmp.open("w", encoding="utf-8") as fh:
        fh.write(text)
        fh.flush()
        os.fsync(fh.fileno())
    os.replace(tmp, path)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--report", required=True, type=Path, help="Path to `cargo llvm-cov --json` file")
    parser.add_argument(
        "--baseline",
        type=Path,
        default=Path(__file__).resolve().parent / "coverage-ratchet.json",
        help="Path to directory coverage ratchet JSON",
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parents[1],
        help="Repository root directory",
    )
    parser.add_argument("--tolerance", type=float, default=0.0)
    parser.add_argument("--update", action="store_true", help="Ratchet baseline upward monotonically")
    parser.add_argument(
        "--allow-decrease",
        action="store_true",
        help="Explicitly allow lowering baseline (requires human approval)",
    )
    args = parser.parse_args(argv)

    try:
        report_data = json.loads(args.report.read_text(encoding="utf-8"))
        baseline_data = json.loads(args.baseline.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as err:
        print(
            f"[COVERAGE-RATCHET FAIL] unreadable input JSON\n"
            f"- actual: {err}\n"
            f"- remediation: regenerate the report via `cargo llvm-cov --json --output-path ...` and verify `{args.baseline}` is valid JSON.",
            file=sys.stderr,
        )
        return 1

    coverage = parse_llvm_cov_json(report_data, args.root)
    if args.update:
        updated, regressions = build_updated_baseline(
            coverage,
            baseline_data,
            root=args.root,
            allow_decrease=args.allow_decrease,
        )
        if regressions:
            for reg in regressions:
                print(f"[COVERAGE-RATCHET FAIL] {reg}", file=sys.stderr)
            print(
                "- remediation: restore coverage above baseline via graph edges / dead-code removal; only pass `--allow-decrease` after explicit human review.",
                file=sys.stderr,
            )
            return 1
        write_json_atomic(args.baseline, updated)
        print(f"[COVERAGE-RATCHET UPDATED] {len(updated['protected_dirs'])} protected core dir(s) ratcheted upward.")
        return 0

    failures, improvements = check_ratchet(
        coverage,
        baseline_data,
        root=args.root,
        tolerance=args.tolerance,
    )
    if failures:
        print("\n\n".join(failures), file=sys.stderr)
        return 1
    for line in improvements:
        print(line)
    if improvements:
        print("note  run `python3 -I scripts/check-coverage-ratchet.py --report <cov.json> --update` to ratchet upward.")
    print(f"[COVERAGE-RATCHET PASS] {len(baseline_data.get('protected_dirs', {}))} protected core dir(s) meet or exceed baseline.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
