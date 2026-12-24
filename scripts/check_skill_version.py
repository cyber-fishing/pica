#!/usr/bin/env python3
"""Pre-release and CI version-parity gate for Pica Skill, CLI, docs, and macOS plist (#597).

Compatible with macOS system Python 3.9+ (uses only stdlib modules; does not depend on tomllib).

Checks that five canonical locations agree on the exact workspace version:
  1. Cargo.toml ([workspace.package] version)
  2. skills/pica/SKILL.md (frontmatter version/pica_version/repository + Step 0 --expect-version)
  3. `pica skill --json` CLI output (when --pica-bin or --cargo-check-cli is supplied)
  4. website/agents/index.md and website/en/agents/index.md (--expect-version)
  5. apps/pica-desktop/macos/Info.plist (CFBundleShortVersionString and CFBundleVersion)
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
from typing import Dict, List, Optional, Sequence, Tuple

EXPECTED_REPOSITORY = "https://github.com/cyber-fishing/pica"
EXPECTED_RELEASES_URL = "https://github.com/cyber-fishing/pica/releases/latest"

SECTION_RE = re.compile(r"^\s*\[([^\]]+)\]\s*(?:#.*)?$")
VERSION_KV_RE = re.compile(r'^\s*version\s*=\s*"([^"]+)"\s*(?:#.*)?$')
EXPECT_VERSION_RE = re.compile(r"--expect-version\s+['\"]?([A-Za-z0-9.+_-]+)['\"]?")
SEMVER_RE = re.compile(r"^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$")


def parse_workspace_version(cargo_toml: Path) -> Tuple[Optional[str], List[str]]:
    """Extract [workspace.package] version from Cargo.toml without tomllib (Python 3.9 safe)."""
    if not cargo_toml.is_file():
        return None, [f"missing Cargo.toml at {cargo_toml}"]
    in_section = False
    for raw_line in cargo_toml.read_text(encoding="utf-8").splitlines():
        section_match = SECTION_RE.match(raw_line)
        if section_match:
            in_section = section_match.group(1).strip() == "workspace.package"
            continue
        if in_section:
            kv = VERSION_KV_RE.match(raw_line)
            if kv:
                version = kv.group(1).strip()
                if not SEMVER_RE.match(version):
                    return None, [
                        f"Cargo.toml [workspace.package] version '{version}' is not valid SemVer"
                    ]
                return version, []
    return None, ["Cargo.toml is missing [workspace.package] version"]


def parse_frontmatter(markdown: str) -> Tuple[Optional[Dict[str, str]], str, List[str]]:
    """Parse leading YAML frontmatter key: value pairs from a Markdown file."""
    lines = markdown.splitlines()
    if not lines or lines[0].strip() != "---":
        return None, markdown, ["missing leading YAML frontmatter (`---`)"]
    end_idx = None
    for idx in range(1, len(lines)):
        if lines[idx].strip() == "---":
            end_idx = idx
            break
    if end_idx is None:
        return None, markdown, ["unterminated YAML frontmatter (missing closing `---`)"]
    meta: Dict[str, str] = {}
    for line in lines[1:end_idx]:
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        if ":" not in stripped:
            continue
        key, raw_val = stripped.split(":", 1)
        val = raw_val.strip()
        if len(val) >= 2 and val[0] == val[-1] and val[0] in ('"', "'"):
            val = val[1:-1]
        meta[key.strip()] = val
    body = "\n".join(lines[end_idx + 1 :])
    return meta, body, []


def normalize_version_token(token: str) -> str:
    val = token.strip()
    if val.startswith("="):
        val = val[1:]
    if val.startswith("v"):
        val = val[1:]
    return val


def check_skill_markdown(
    content: str, expected_version: str, label: str, *, require_self_update: bool = True
) -> List[str]:
    errors: List[str] = []
    meta, body, fm_errors = parse_frontmatter(content)
    if fm_errors:
        return [f"{label}: {msg}" for msg in fm_errors]
    assert meta is not None

    fm_version = meta.get("version")
    if not fm_version:
        errors.append(f"{label}: frontmatter is missing required `version` field")
    elif normalize_version_token(fm_version) != expected_version:
        errors.append(
            f"{label}: frontmatter `version` is '{fm_version}', expected '{expected_version}'"
        )

    fm_pica_version = meta.get("pica_version")
    if not fm_pica_version:
        errors.append(f"{label}: frontmatter is missing required `pica_version` field")
    elif fm_pica_version != f"={expected_version}":
        errors.append(
            f"{label}: frontmatter `pica_version` is '{fm_pica_version}', expected '={expected_version}'"
        )

    fm_repo = meta.get("repository")
    if fm_repo != EXPECTED_REPOSITORY:
        errors.append(
            f"{label}: frontmatter `repository` is '{fm_repo}', expected '{EXPECTED_REPOSITORY}'"
        )

    expect_matches = EXPECT_VERSION_RE.findall(body)
    if not expect_matches:
        errors.append(f"{label}: body is missing Step 0 `--expect-version {expected_version}` check")
    else:
        for found in expect_matches:
            if normalize_version_token(found) != expected_version:
                errors.append(
                    f"{label}: found `--expect-version {found}`, expected `{expected_version}`"
                )

    if require_self_update:
        for needle, desc in (
            (EXPECTED_REPOSITORY, "project repository URL"),
            ("npx skills add cyber-fishing/pica", "skill reinstall command"),
            ("pica skill --install", "local binary skill install command"),
            (EXPECTED_RELEASES_URL, "Pica releases upgrade URL"),
        ):
            if needle not in body:
                errors.append(f"{label}: missing required self-update guidance ({desc}: `{needle}`)")

    return errors


def check_website_agents_doc(path: Path, expected_version: str, rel_label: str) -> List[str]:
    if not path.is_file():
        return [f"{rel_label}: file not found"]
    text = path.read_text(encoding="utf-8")
    matches = EXPECT_VERSION_RE.findall(text)
    if not matches:
        return [f"{rel_label}: missing `--expect-version {expected_version}`"]
    errors: List[str] = []
    for found in matches:
        if normalize_version_token(found) != expected_version:
            errors.append(
                f"{rel_label}: found `--expect-version {found}`, expected `{expected_version}`"
            )
    return errors


def check_macos_info_plist(path: Path, expected_version: str, rel_label: str) -> List[str]:
    if not path.is_file():
        return [f"{rel_label}: file not found"]
    try:
        info = plistlib.loads(path.read_bytes())
    except Exception as exc:
        return [f"{rel_label}: failed to parse plist: {exc}"]
    if not isinstance(info, dict):
        return [f"{rel_label}: plist root is not a dict"]
    errors: List[str] = []
    for key in ("CFBundleShortVersionString", "CFBundleVersion"):
        val = info.get(key)
        if not isinstance(val, str) or not val.strip():
            errors.append(f"{rel_label}: missing required key `{key}`")
        elif val.strip() != expected_version:
            errors.append(f"{rel_label}: `{key}` is '{val}', expected '{expected_version}'")
    return errors


def check_cli_skill_output(
    cmd_prefix: Sequence[str], expected_version: str, cwd: Path
) -> List[str]:
    env = dict(os.environ)
    env["PICA_ISOLATED"] = "1"
    cmd = list(cmd_prefix) + ["skill", "--expect-version", expected_version, "--json"]
    try:
        proc = subprocess.run(
            cmd,
            cwd=str(cwd),
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
    except OSError as exc:
        return [f"pica skill CLI check failed to launch ({cmd_prefix}): {exc}"]

    if proc.returncode != 0:
        detail = (proc.stderr or proc.stdout).strip()
        return [f"`{' '.join(cmd)}` exited with status {proc.returncode}: {detail}"]

    try:
        payload = json.loads(proc.stdout)
    except json.JSONDecodeError as exc:
        return [f"pica skill --json emitted invalid JSON: {exc}"]

    if not isinstance(payload, dict):
        return ["pica skill --json output root must be a JSON object"]

    errors: List[str] = []
    cli_version = payload.get("version")
    if cli_version != expected_version:
        errors.append(
            f"pica skill --json `version` is '{cli_version}', expected '{expected_version}'"
        )
    cli_pica_version = payload.get("pica_version")
    if cli_pica_version != f"={expected_version}":
        errors.append(
            f"pica skill --json `pica_version` is '{cli_pica_version}', expected '={expected_version}'"
        )
    cli_repo = payload.get("repository")
    if cli_repo != EXPECTED_REPOSITORY:
        errors.append(
            f"pica skill --json `repository` is '{cli_repo}', expected '{EXPECTED_REPOSITORY}'"
        )
    markdown = payload.get("markdown")
    if not isinstance(markdown, str) or not markdown.strip():
        errors.append("pica skill --json is missing `markdown` payload")
    else:
        errors.extend(
            check_skill_markdown(
                markdown,
                expected_version,
                "pica skill --json (markdown)",
                require_self_update=True,
            )
        )
    return errors


def check_repo(
    repo_root: Path,
    *,
    pica_bin: Optional[str] = None,
    cargo_check_cli: bool = False,
    tag: Optional[str] = None,
) -> Tuple[bool, List[str]]:
    version, cargo_errors = parse_workspace_version(repo_root / "Cargo.toml")
    if cargo_errors or version is None:
        return False, cargo_errors

    errors: List[str] = []
    if tag is not None:
        expected_tag = f"v{version}"
        if tag != expected_tag:
            errors.append(f"release tag '{tag}' does not match Cargo.toml version '{expected_tag}'")

    skill_path = repo_root / "skills" / "pica" / "SKILL.md"
    if not skill_path.is_file():
        errors.append("skills/pica/SKILL.md: file not found")
    else:
        errors.extend(
            check_skill_markdown(
                skill_path.read_text(encoding="utf-8"),
                version,
                "skills/pica/SKILL.md",
                require_self_update=True,
            )
        )

    for rel in ("website/agents/index.md", "website/en/agents/index.md"):
        errors.extend(check_website_agents_doc(repo_root / rel, version, rel))

    errors.extend(
        check_macos_info_plist(
            repo_root / "apps" / "pica-desktop" / "macos" / "Info.plist",
            version,
            "apps/pica-desktop/macos/Info.plist",
        )
    )

    cli_checked = "skipped"
    if pica_bin:
        errors.extend(check_cli_skill_output([pica_bin], version, repo_root))
        cli_checked = pica_bin
    elif cargo_check_cli:
        errors.extend(
            check_cli_skill_output(
                ["cargo", "run", "--locked", "--quiet", "-p", "pica-cli", "--"],
                version,
                repo_root,
            )
        )
        cli_checked = "cargo-pica-cli"

    if errors:
        return False, [f"FAIL  [skill-version] {msg}" for msg in errors]

    return True, [
        f"ok    skill & release version parity (version={version}, cli={cli_checked})"
    ]


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parents[1],
        help="Repository root directory",
    )
    parser.add_argument(
        "--pica-bin",
        default=None,
        help="Path to a built `pica` CLI binary to verify `pica skill --json` output",
    )
    parser.add_argument(
        "--cargo-check-cli",
        action="store_true",
        help="Run `cargo run --locked --quiet -p pica-cli -- skill --json` to verify live CLI output",
    )
    parser.add_argument(
        "--tag",
        default=None,
        help="Optional release git tag (e.g. v1.0.11) that must match Cargo.toml",
    )
    args = parser.parse_args(argv)
    ok, messages = check_repo(
        args.root,
        pica_bin=args.pica_bin,
        cargo_check_cli=args.cargo_check_cli,
        tag=args.tag,
    )
    for line in messages:
        print(line, file=sys.stderr if not ok else sys.stdout)
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
