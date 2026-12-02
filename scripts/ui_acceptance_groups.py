#!/usr/bin/env python3
"""Turn the #295 harness log into the per-round CSV, with load per group.

Usage:
  ui_acceptance_groups.py executable CARGO_JSON   path of the `rendering` test binary
  ui_acceptance_groups.py merge LOG NCPU          CSV with load columns on stdout

ui_acceptance.sh measures one sample (a "group") per harness run and writes
`UI295_LOAD,<case>,before|after,<uptime output>` around each run into LOG.
A group counts as loaded when its 1-minute load, sampled right before or
right after the run, exceeds LOADED_FRACTION x NCPU.
Standard library only; reads nothing but the given files.
"""
import json
import re
import sys

LOADED_FRACTION = 0.5
LOAD_COLUMNS = ["load_before", "load_after", "ncpu", "loaded"]
_LOAD = re.compile(r"load averages?:\s*([0-9]+(?:[.,][0-9]+)?)")


class GroupError(ValueError):
    """The harness log or cargo output does not have the expected shape."""


def parse_load1(uptime: str) -> float:
    """The 1-minute load average from `uptime` output (macOS or Linux)."""
    match = _LOAD.search(uptime)
    if not match:
        raise GroupError(f"no load average in {uptime!r}")
    return float(match.group(1).replace(",", "."))


def is_loaded(before: float, after: float, ncpu: int) -> bool:
    if ncpu < 1:
        raise GroupError(f"ncpu must be positive, got {ncpu}")
    return max(before, after) > LOADED_FRACTION * ncpu


def executable(cargo_json_lines) -> str:
    """The `rendering` test executable named in `cargo test --no-run --message-format=json`."""
    for line in cargo_json_lines:
        line = line.strip()
        if not line.startswith("{"):
            continue
        message = json.loads(line)
        if message.get("target", {}).get("name") == "rendering" and message.get("executable"):
            return message["executable"]
    raise GroupError("cargo did not report the rendering test executable")


def _loads(lines) -> dict:
    loads = {}
    for line in lines:
        if line.startswith("UI295_LOAD,"):
            _, case, phase, uptime = line.rstrip("\n").split(",", 3)
            loads.setdefault(case, {})[phase] = parse_load1(uptime)
    return loads


def merge(lines, ncpu: int) -> list:
    """CSV lines: the harness header and rows, each row with its group's load."""
    lines = list(lines)
    loads = _loads(lines)
    header, rows = None, []
    for line in lines:
        line = line.rstrip("\n")
        if line.startswith("UI295_PATH_HEADER,"):
            header = line.split(",", 1)[1]
        elif line.startswith("UI295_PATH,"):
            rows.append(line.split(",", 1)[1])
    if header is None or not rows:
        raise GroupError("no measurement rows in the log")
    out = [header + "," + ",".join(LOAD_COLUMNS)]
    for row in rows:
        case = row.split(",", 1)[0]
        sample = loads.get(case, {})
        if "before" not in sample or "after" not in sample:
            raise GroupError(f"group {case} has no load sample before and after")
        before, after = sample["before"], sample["after"]
        loaded = str(is_loaded(before, after, ncpu)).lower()
        out.append(f"{row},{before:.2f},{after:.2f},{ncpu},{loaded}")
    return out


def main(argv=None) -> int:
    argv = sys.argv[1:] if argv is None else argv
    try:
        if len(argv) == 2 and argv[0] == "executable":
            with open(argv[1], encoding="utf-8") as handle:
                print(executable(handle))
            return 0
        if len(argv) == 3 and argv[0] == "merge":
            with open(argv[1], encoding="utf-8") as handle:
                print("\n".join(merge(handle, int(argv[2]))))
            return 0
    except (GroupError, ValueError, OSError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
