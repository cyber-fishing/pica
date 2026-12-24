#!/usr/bin/env python3
"""PR-level docs synchronization guard (Python 3.9+ stdlib only).

Requires documentation updates when a PR title indicates a feature (`feat...:`)
or when changed files touch user-facing entry points (CLI grammar, settings,
official plugin catalog, macOS Info.plist). Purely internal PRs may opt out by
applying the `no-docs-needed` label.
"""

from __future__ import annotations

import argparse
from pathlib import Path
import re
import subprocess
import sys
from typing import List, Optional, Sequence, Tuple

FEAT_TITLE_RE = re.compile(r"^feat(?:\([^)]*\))?!?:", re.IGNORECASE)

EXEMPT_LABEL = "no-docs-needed"

USER_FACING_PREFIXES = (
    "crates/pica-cli/src/cli/",
    "crates/pica-settings/src/",
    "crates/pica-workbench/src/plugins.rs",
    "apps/pica-desktop/macos/Info.plist",
)

DOC_EXACT_FILES = frozenset(
    {
        "README.md",
        "docs/feature-status.zh-CN.md",
        "docs/README.md",
        "docs/desktop-release.zh-CN.md",
        "skills/pica/SKILL.md",
    }
)
DOC_PREFIXES = (
    "website/",
    "docs/releases/",
)


def is_doc_file(path: str) -> bool:
    norm = path.replace("\\", "/").lstrip("./")
    return norm in DOC_EXACT_FILES or norm.startswith(DOC_PREFIXES)


def is_user_facing_change(path: str) -> bool:
    norm = path.replace("\\", "/").lstrip("./")
    return any(
        norm == prefix if not prefix.endswith("/") else norm.startswith(prefix)
        for prefix in USER_FACING_PREFIXES
    )


def evaluate(
    *,
    pr_title: str,
    labels: Sequence[str],
    changed_files: Sequence[str],
) -> Tuple[bool, List[str]]:
    lower_labels = {label.strip().lower() for label in labels if label.strip()}
    if EXEMPT_LABEL in lower_labels:
        return True, [f"ok    pr-docs-sync (exempt via label `{EXEMPT_LABEL}`)"]

    reasons: List[str] = []
    if FEAT_TITLE_RE.match(pr_title.strip()):
        reasons.append(f"PR title starts with `feat:` (`{pr_title.strip()}`)")
    touched_surfaces = sorted({f for f in changed_files if is_user_facing_change(f)})
    if touched_surfaces:
        reasons.append(f"user-facing path(s) modified: {', '.join(touched_surfaces[:5])}")

    if not reasons:
        return True, ["ok    pr-docs-sync (no feature/user-facing trigger)"]

    doc_hits = sorted({f for f in changed_files if is_doc_file(f)})
    if doc_hits:
        return True, [f"ok    pr-docs-sync (docs updated: {', '.join(doc_hits[:5])})"]

    return False, [
        "FAIL  [pr-docs-sync] Documentation update required for this PR:",
        *(f"  - trigger: {r}" for r in reasons),
        "  - Update at least one of: README.md, docs/feature-status.zh-CN.md, docs/README.md, "
        "docs/desktop-release.zh-CN.md, skills/pica/SKILL.md, website/**, or docs/releases/**.",
        f"  - If this change has zero user-visible impact, add the `{EXEMPT_LABEL}` PR label.",
    ]


def git_changed_files(repo_root: Path, base_sha: str, head_sha: str) -> List[str]:
    proc = subprocess.run(
        ["git", "diff", "--name-only", f"{base_sha}...{head_sha}"],
        cwd=str(repo_root),
        capture_output=True,
        text=True,
        check=True,
    )
    return [line.strip() for line in proc.stdout.splitlines() if line.strip()]


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--pr-title", default="")
    parser.add_argument("--labels", default="", help="Comma-separated PR labels")
    parser.add_argument("--changed-files", nargs="*", default=None)
    parser.add_argument("--base-sha", default=None)
    parser.add_argument("--head-sha", default=None)
    args = parser.parse_args(argv)

    labels = [s for s in args.labels.split(",") if s.strip()]
    if args.changed_files is not None:
        files = list(args.changed_files)
    elif args.base_sha and args.head_sha:
        files = git_changed_files(args.root, args.base_sha, args.head_sha)
    else:
        print("pr-docs-sync: supply --changed-files or both --base-sha and --head-sha", file=sys.stderr)
        return 2

    ok, messages = evaluate(pr_title=args.pr_title, labels=labels, changed_files=files)
    for line in messages:
        print(line, file=sys.stderr if not ok else sys.stdout)
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
