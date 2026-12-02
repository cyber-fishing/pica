#!/usr/bin/env python3
"""Deterministic synthetic samples for the #295 workbench acceptance run.

Usage: ui_acceptance_samples.py OUT_DIR

Writes three flat workspaces under OUT_DIR, each with the note `00-target.md`
that the measurement harness opens first:

  small/  five short notes
  tree/   10,000 short notes
  long/   one note of 1,000,000 characters (mixed Chinese and English)

All text is generated from fixed sentences; no real documents are involved.
Running it twice produces byte-identical trees.
"""
import sys
from pathlib import Path

SENTENCES = [
    "江水向东，沿岸的灯一盏一盏亮起来。",
    "The river turns east and the lamps come on one by one.",
    "今天把第三节的结论重新写了一遍，保留了原来的例子。",
    "A short paragraph can still hold a surprising amount of context.",
    "他说：“先放一放，明天再看。” 于是我们合上了笔记本。",
    "Draft two moves the argument before the evidence, not after it.",
]
LONG_CHARS = 1_000_000
TREE_FILES = 10_000
SMALL_FILES = 5


def short_note(index: int) -> str:
    a = SENTENCES[index % len(SENTENCES)]
    b = SENTENCES[(index * 7 + 3) % len(SENTENCES)]
    return f"# 记录 {index:05}\n\n{a}\n\n- {b}\n"


def long_note() -> str:
    parts = ["# 长文 Long document\n\n"]
    size = len(parts[0])
    index = 0
    while size < LONG_CHARS:
        if index % 40 == 0:
            chunk = f"## 第 {index // 40 + 1} 节 Section {index // 40 + 1}\n\n"
        else:
            chunk = SENTENCES[index % len(SENTENCES)] + SENTENCES[(index + 1) % len(SENTENCES)] + "\n\n"
        parts.append(chunk)
        size += len(chunk)
        index += 1
    return "".join(parts)[:LONG_CHARS]


def write_notes(directory: Path, count: int) -> None:
    directory.mkdir(parents=True, exist_ok=True)
    for index in range(count):
        name = "00-target.md" if index == 0 else f"note-{index:05}.md"
        (directory / name).write_bytes(short_note(index).encode("utf-8"))


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    out = Path(sys.argv[1])
    write_notes(out / "small", SMALL_FILES)
    write_notes(out / "tree", TREE_FILES)
    (out / "long").mkdir(parents=True, exist_ok=True)
    (out / "long" / "00-target.md").write_bytes(long_note().encode("utf-8"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
