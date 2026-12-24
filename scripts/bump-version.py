#!/usr/bin/env python3
"""Deterministic one-command release version bumper (Python 3.9+ stdlib only).

Updates every canonical version location atomically in place:
  - Cargo.toml ([workspace.package] version)
  - apps/pica-desktop/macos/Info.plist (CFBundleShortVersionString / CFBundleVersion)
  - README.md (version badge & alt text)
  - website/package.json (root version)
  - website/package-lock.json (root version & packages[""].version ONLY; never touches deps)
  - website/{,en/}agents/index.md (--expect-version)
  - website/{,en/}getting-started.md (--version vX.Y.Z & Pica-X.Y.Z-)
  - docs/desktop-release.zh-CN.md (latest release link & Linux DEB example)
  - Cargo.lock (via `cargo check -p pica-cli`, unless --skip-cargo)
  - skills/pica/SKILL.md (via `pica skill`, unless --skip-cargo)
  - docs/releases/vX.Y.Z.md (scaffolds bilingual template if absent, unless --no-release-notes)
"""

from __future__ import annotations

import argparse
from pathlib import Path
import re
import subprocess
import sys
from typing import List, Optional, Sequence, Tuple

SEMVER_RE = re.compile(r"^[0-9]+\.[0-9]+\.[0-9]+$")
SECTION_RE = re.compile(r"^\s*\[([^\]]+)\]\s*(?:#.*)?$")
VERSION_KV_RE = re.compile(r'^(\s*version\s*=\s*")([^"]+)(".*)$')

PACKAGE_SUFFIXES = (
    ("macOS · Apple 芯片", "DMG · arm64", "arm64.dmg", "打开镜像，将 Pica 拖入“应用程序”，或执行 `brew upgrade --cask pica`"),
    ("macOS · Intel", "DMG · x86_64", "x86_64.dmg", "在“关于本机”中确认处理器类型"),
)


def write_utf8_lf(path: Path, text: str) -> None:
    """Write UTF-8 text with LF newlines (Python 3.9 compatible)."""
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="\n") as handle:
        handle.write(text)


def read_workspace_version(cargo_toml: Path) -> str:
    in_section = False
    for line in cargo_toml.read_text(encoding="utf-8").splitlines():
        section = SECTION_RE.match(line)
        if section:
            in_section = section.group(1).strip() == "workspace.package"
            continue
        if in_section:
            kv = VERSION_KV_RE.match(line)
            if kv:
                return kv.group(2)
    raise ValueError(f"Could not find [workspace.package] version in {cargo_toml}")


def update_cargo_toml(text: str, new_version: str) -> Tuple[str, bool]:
    in_section = False
    changed = False
    out: List[str] = []
    for line in text.splitlines():
        section = SECTION_RE.match(line)
        if section:
            in_section = section.group(1).strip() == "workspace.package"
        elif in_section:
            kv = VERSION_KV_RE.match(line)
            if kv and kv.group(2) != new_version:
                line = f"{kv.group(1)}{new_version}{kv.group(3)}"
                changed = True
                in_section = False
        out.append(line)
    return "\n".join(out) + ("\n" if text.endswith("\n") else ""), changed


def update_info_plist(text: str, new_version: str) -> Tuple[str, bool]:
    updated = text
    for key in ("CFBundleShortVersionString", "CFBundleVersion"):
        pattern = re.compile(rf"(<key>{key}</key><string>)([^<]+)(</string>)")
        updated = pattern.sub(rf"\g<1>{new_version}\g<3>", updated)
    return updated, updated != text


def update_readme(text: str, new_version: str) -> Tuple[str, bool]:
    updated = re.sub(
        r"(img\.shields\.io/badge/version-)([0-9]+\.[0-9]+\.[0-9]+)(-)",
        rf"\g<1>{new_version}\g<3>",
        text,
    )
    updated = re.sub(
        r'(alt="Version\s+)([0-9]+\.[0-9]+\.[0-9]+)(")',
        rf"\g<1>{new_version}\g<3>",
        updated,
    )
    return updated, updated != text


def update_package_json(text: str, new_version: str) -> Tuple[str, bool]:
    updated, count = re.subn(
        r'^(\s*"version"\s*:\s*")([^"]+)(")',
        rf"\g<1>{new_version}\g<3>",
        text,
        count=1,
        flags=re.MULTILINE,
    )
    if count == 0:
        raise ValueError("Could not find top-level version field in website/package.json")
    return updated, updated != text


def update_package_lock_header(text: str, new_version: str) -> Tuple[str, bool]:
    """Update ONLY root `"version"` and `packages[""]["version"]` before `node_modules/`."""
    marker = '"node_modules/'
    split_idx = text.find(marker)
    if split_idx == -1:
        header, tail = text, ""
    else:
        header, tail = text[:split_idx], text[split_idx:]
    updated_header, count = re.subn(
        r'^(\s*"version"\s*:\s*")([0-9]+\.[0-9]+\.[0-9]+)(")',
        rf"\g<1>{new_version}\g<3>",
        header,
        flags=re.MULTILINE,
    )
    if count < 2:
        raise ValueError(
            f"Expected at least 2 root version entries in website/package-lock.json header, found {count}"
        )
    return updated_header + tail, updated_header != header


def update_agents_doc(text: str, new_version: str) -> Tuple[str, bool]:
    updated = re.sub(
        r"(--expect-version\s+)([0-9]+\.[0-9]+\.[0-9]+)",
        rf"\g<1>{new_version}",
        text,
    )
    return updated, updated != text


def update_getting_started(text: str, new_version: str) -> Tuple[str, bool]:
    updated = re.sub(
        r"(--version\s+v)([0-9]+\.[0-9]+\.[0-9]+)",
        rf"\g<1>{new_version}",
        text,
    )
    updated = re.sub(
        r"(\bPica-)([0-9]+\.[0-9]+\.[0-9]+)(-)",
        rf"\g<1>{new_version}\g<3>",
        updated,
    )
    return updated, updated != text


def update_desktop_release_doc(text: str, old_version: str, new_version: str) -> Tuple[str, bool]:
    updated = text.replace(f"最新版 v{old_version} 说明", f"最新版 v{new_version} 说明")
    updated = updated.replace(f"(releases/v{old_version}.md)", f"(releases/v{new_version}.md)")
    updated = updated.replace(
        f"Pica-{old_version}-linux-amd64.deb",
        f"Pica-{new_version}-linux-amd64.deb",
    )
    return updated, updated != text


def recent_commits_since_last_tag(repo_root: Path) -> List[str]:
    try:
        tag_proc = subprocess.run(
            ["git", "describe", "--tags", "--abbrev=0", "--match", "v*"],
            cwd=str(repo_root),
            capture_output=True,
            text=True,
            check=False,
        )
        rev_range = (
            f"{tag_proc.stdout.strip()}..HEAD" if tag_proc.returncode == 0 and tag_proc.stdout.strip() else "HEAD~15..HEAD"
        )
        log_proc = subprocess.run(
            ["git", "log", "--oneline", "--no-merges", rev_range],
            cwd=str(repo_root),
            capture_output=True,
            text=True,
            check=False,
        )
        if log_proc.returncode != 0:
            return []
        return [line.strip() for line in log_proc.stdout.splitlines() if line.strip()]
    except OSError:
        return []


def render_release_notes_scaffold(version: str, commits: Sequence[str]) -> str:
    bullets = "\n".join(f"- {line}" for line in commits) if commits else "- TODO: summarize user-visible changes"
    return f"""# Pica {version}

Pica {version} 发布说明草稿（请补充重点变更摘要与英文对照）。

## 新特性与修复 / What's New & Fixes

{bullets}

**English**: TODO: concise summary of changes in Pica {version}.

## 下载 / Downloads

| 系统 | 安装包 | 使用方式 |
| --- | --- | --- |
| macOS · Apple 芯片 | [DMG · arm64](https://github.com/cyber-fishing/pica/releases/download/v{version}/Pica-{version}-arm64.dmg) | 打开镜像，将 Pica 拖入“应用程序”，或执行 `brew upgrade --cask pica` |
| macOS · Intel | [DMG · x86_64](https://github.com/cyber-fishing/pica/releases/download/v{version}/Pica-{version}-x86_64.dmg) | 在“关于本机”中确认处理器类型 |
| Windows · x64 | [MSI 安装版](https://github.com/cyber-fishing/pica/releases/download/v{version}/Pica-{version}-windows-x86_64.msi) · [ZIP 便携版](https://github.com/cyber-fishing/pica/releases/download/v{version}/Pica-{version}-windows-x86_64.zip) | 通常选 MSI。便携版解压后运行 `pica-desktop.exe` |
| Linux · x86_64 | [DEB 安装版](https://github.com/cyber-fishing/pica/releases/download/v{version}/Pica-{version}-linux-amd64.deb) · [tar.gz 便携版](https://github.com/cyber-fishing/pica/releases/download/v{version}/Pica-{version}-linux-x86_64.tar.gz) | Debian / Ubuntu 优先选 DEB。压缩包解压后运行 `bin/pica-desktop` 或 `./install.sh` |

每个文件都有同名的 `.sha256` 校验文件。macOS 使用 ad-hoc 签名，未做 Apple 公证。Windows 安装包未做 Authenticode 签名。系统可能提示无法验证开发者，请确认文件来源和校验值。

## 后续更新 / Updates

打开 **设置 → 关于 → 检查更新**，或在 macOS 使用 `brew upgrade --cask pica`。Pica 从 GitHub Releases 查询稳定版并自动校验 SHA-256。

Use **Settings → About → Check for updates** (or `brew upgrade --cask pica` on macOS) to get the next stable release. macOS builds are ad-hoc signed and unnotarized. Windows builds are unsigned.

[安装、校验与卸载说明](https://github.com/cyber-fishing/pica/blob/v{version}/docs/desktop-release.zh-CN.md) · [CLI 使用示例](https://github.com/cyber-fishing/pica/blob/v{version}/README.md)
"""


def bump_repo(
    repo_root: Path,
    new_version: str,
    *,
    dry_run: bool = False,
    skip_cargo: bool = False,
    no_release_notes: bool = False,
) -> List[str]:
    if not SEMVER_RE.match(new_version):
        raise ValueError(f"Expected X.Y.Z version, got '{new_version}'")
    old_version = read_workspace_version(repo_root / "Cargo.toml")
    actions: List[str] = []

    file_updates = [
        ("Cargo.toml", lambda t: update_cargo_toml(t, new_version)),
        ("apps/pica-desktop/macos/Info.plist", lambda t: update_info_plist(t, new_version)),
        ("README.md", lambda t: update_readme(t, new_version)),
        ("website/package.json", lambda t: update_package_json(t, new_version)),
        ("website/package-lock.json", lambda t: update_package_lock_header(t, new_version)),
        ("website/agents/index.md", lambda t: update_agents_doc(t, new_version)),
        ("website/en/agents/index.md", lambda t: update_agents_doc(t, new_version)),
        ("website/getting-started.md", lambda t: update_getting_started(t, new_version)),
        ("website/en/getting-started.md", lambda t: update_getting_started(t, new_version)),
        (
            "docs/desktop-release.zh-CN.md",
            lambda t: update_desktop_release_doc(t, old_version, new_version),
        ),
    ]

    for rel, transform in file_updates:
        path = repo_root / rel
        if not path.is_file():
            raise FileNotFoundError(f"Expected file missing: {path}")
        original = path.read_text(encoding="utf-8")
        updated, changed = transform(original)
        if changed:
            actions.append(f"{'would update' if dry_run else 'updated'} {rel} ({old_version} -> {new_version})")
            if not dry_run:
                write_utf8_lf(path, updated)

    notes_path = repo_root / "docs" / "releases" / f"v{new_version}.md"
    if not no_release_notes and not notes_path.exists():
        actions.append(f"{'would create' if dry_run else 'created'} docs/releases/v{new_version}.md")
        if not dry_run:
            commits = recent_commits_since_last_tag(repo_root)
            write_utf8_lf(notes_path, render_release_notes_scaffold(new_version, commits))

    if not skip_cargo:
        if dry_run:
            actions.append("would run `cargo check -p pica-cli` to refresh Cargo.lock")
            actions.append("would regenerate `skills/pica/SKILL.md` via `pica skill`")
        else:
            subprocess.run(["cargo", "check", "-p", "pica-cli"], cwd=str(repo_root), check=True)
            skill_proc = subprocess.run(
                ["cargo", "run", "--locked", "--quiet", "-p", "pica-cli", "--", "skill"],
                cwd=str(repo_root),
                capture_output=True,
                text=True,
                check=True,
            )
            write_utf8_lf(repo_root / "skills" / "pica" / "SKILL.md", skill_proc.stdout)
            actions.append("refreshed Cargo.lock and regenerated skills/pica/SKILL.md")

    return actions


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version", help="Target SemVer version (X.Y.Z)")
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parents[1],
        help="Repository root directory",
    )
    parser.add_argument("--dry-run", action="store_true", help="Print planned changes without writing")
    parser.add_argument("--skip-cargo", action="store_true", help="Skip Cargo.lock refresh & SKILL.md regen")
    parser.add_argument("--no-release-notes", action="store_true", help="Do not scaffold docs/releases/vX.Y.Z.md")
    args = parser.parse_args(argv)
    try:
        actions = bump_repo(
            args.root,
            args.version,
            dry_run=args.dry_run,
            skip_cargo=args.skip_cargo,
            no_release_notes=args.no_release_notes,
        )
    except (ValueError, FileNotFoundError, subprocess.CalledProcessError) as exc:
        print(f"bump-version: {exc}", file=sys.stderr)
        return 1
    for line in actions:
        print(line)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
