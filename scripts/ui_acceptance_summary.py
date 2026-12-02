#!/usr/bin/env python3
"""Summarise the #295 path CSV written by ui_acceptance.sh.

Usage: ui_acceptance_summary.py PATH_CSV

Prints one Markdown row per sample: the min-max range of each per-round
statistic and the over-budget frame counts summed over all rounds.
Standard library only; reads nothing but the given file.
"""
import csv
import sys

RANGES = [
    "first_ms",
    "interactive_ms",
    "review_ms",
    "return_ms",
    "p50_ms",
    "p95_ms",
    "edit_p95_ms",
    "prepare_p95_ms",
]


def span(rows: list, column: str) -> str:
    values = [float(row[column]) for row in rows]
    low, high = min(values), max(values)
    return f"{low:.1f}" if f"{low:.1f}" == f"{high:.1f}" else f"{low:.1f}–{high:.1f}"


def summarise(rows: list) -> list:
    cases = list(dict.fromkeys(row["case"] for row in rows))
    header = ["case", "rounds", "chars", "files", *RANGES, "caret_restored", "over_16_7", "over_8_3"]
    lines = ["| " + " | ".join(header) + " |", "|" + " --- |" * len(header)]
    for case in cases:
        picked = [row for row in rows if row["case"] == case]
        frames = sum(int(row["frames"]) for row in picked)
        restored = sum(row["caret_restored"] == "true" for row in picked)
        cells = [case, str(len(picked)), picked[0]["chars"], picked[0]["files"]]
        cells += [span(picked, column) for column in RANGES]
        cells.append(f"{restored}/{len(picked)}")
        for column in ("over_16_7", "over_8_3"):
            cells.append(f"{sum(int(row[column]) for row in picked)}/{frames}")
        lines.append("| " + " | ".join(cells) + " |")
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
