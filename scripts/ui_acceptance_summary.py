#!/usr/bin/env python3
"""Summarise the #295 path CSV written by ui_acceptance.sh.

Usage: ui_acceptance_summary.py PATH_CSV

Prints one Markdown row per sample group: the min-max range of each per-round
statistic, the over-budget frame counts summed over all rounds (scroll and
interaction frames separately) and the group's load. Groups measured under
load (see ui_acceptance_groups.py) are marked and listed after the table.
Standard library only; reads nothing but the given file.
"""
import csv
import sys

RANGES = [
    "open_ms",
    "first_ms",
    "interactive_ms",
    "review_ms",
    "return_ms",
    "scroll_p95_ms",
    "scroll_paint_p95_ms",
    "interaction_p95_ms",
    "input_p95_ms",
    "input_paint_p95_ms",
    "review_frame_ms",
    "return_frame_ms",
    "prepare_p95_ms",
]
OVER = [
    ("scroll_over_16_7", "scroll_frames"),
    ("scroll_over_8_3", "scroll_frames"),
    ("interaction_over_16_7", "interaction_frames"),
    ("interaction_over_8_3", "interaction_frames"),
]
LOADED_MARK = "高负载，需重测"


def span(rows: list, column: str) -> str:
    """The min-max range of a column; an em dash when no round measured it."""
    values = [float(row[column]) for row in rows if row[column] != ""]
    if not values:
        return "—"
    low, high = f"{min(values):.1f}", f"{max(values):.1f}"
    return low if low == high else f"{low}–{high}"


def over_budget(rows: list, column: str, total: str) -> str:
    frames = sum(int(row[total]) for row in rows)
    if frames == 0:
        return "—"
    return f"{sum(int(row[column]) for row in rows)}/{frames}"


def group_load(rows: list) -> tuple:
    """(\"before→after\" 1-min loads, whether any round of the group was loaded)."""
    before = max(float(row["load_before"]) for row in rows)
    after = max(float(row["load_after"]) for row in rows)
    return f"{before:.1f}→{after:.1f}", any(row["loaded"] == "true" for row in rows)


def summarise(rows: list) -> list:
    cases = list(dict.fromkeys(row["case"] for row in rows))
    header = ["case", "load", "rounds", "chars", "files", *RANGES, "caret_restored"]
    header += [column for column, _ in OVER]
    lines = ["| " + " | ".join(header) + " |", "|" + " --- |" * len(header)]
    loaded_cases = []
    for case in cases:
        picked = [row for row in rows if row["case"] == case]
        load, loaded = group_load(picked)
        if loaded:
            loaded_cases.append(case)
        name = f"{case} {LOADED_MARK}" if loaded else case
        cells = [name, load, str(len(picked)), picked[0]["chars"], picked[0]["files"]]
        cells += [span(picked, column) for column in RANGES]
        restored = sum(row["caret_restored"] == "true" for row in picked)
        cells.append(f"{restored}/{len(picked)}")
        cells += [over_budget(picked, column, total) for column, total in OVER]
        lines.append("| " + " | ".join(cells) + " |")
    if loaded_cases:
        lines.append("")
        lines.append(f"{LOADED_MARK}：{', '.join(loaded_cases)}（1 分钟负载超过 0.5×CPU 数），不作基线。")
    return lines


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    with open(sys.argv[1], newline="", encoding="utf-8") as handle:
        rows = list(csv.DictReader(handle))
    if not rows:
        print("no measurement rows", file=sys.stderr)
        return 1
    print("\n".join(summarise(rows)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
