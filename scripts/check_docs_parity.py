#!/usr/bin/env python3
"""Repository-wide documentation & release parity gate (Python 3.9+ stdlib only).

Checks four invariants without touching the network:
  1. Version parity across Cargo.toml, README.md badge, website/package.json,
     website/package-lock.json (root only), website/{,en/}getting-started.md,
     and docs/releases/vX.Y.Z.md (including all 6 native download URLs).
  2. Code-derived count parity (OFFICIAL_PLUGINS.len() and workspace crate count)
     across README.md, CONTRIBUTING.md, CLAUDE.md, docs/README.md,
     docs/feature-status.zh-CN.md, and website/ guide & architecture pages.
  3. docs/*.md index completeness inside docs/README.md.
  4. Relative Markdown link integrity across core user/maintainer docs.
"""

from __future__ import annotations

import argparse
import glob
import json
from pathlib import Path
import re
import sys
from typing import List, Optional, Sequence, Tuple

RELEASE_BASE_URL = "https://github.com/cyber-fishing/pica/releases/download"
PACKAGE_SUFFIXES = (
    "arm64.dmg",
    "x86_64.dmg",
    "windows-x86_64.msi",
    "windows-x86_64.zip",
    "linux-amd64.deb",
    "linux-x86_64.tar.gz",
)

SECTION_RE = re.compile(r"^\s*\[([^\]]+)\]\s*(?:#.*)?$")
VERSION_KV_RE = re.compile(r'^\s*version\s*=\s*"([^"]+)"\s*(?:#.*)?$')
MEMBERS_KV_RE = re.compile(r"^\s*members\s*=\s*\[([^\]]*)\]\s*(?:#.*)?$")
SEMVER_RE = re.compile(r"^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$")

README_BADGE_RE = re.compile(r"img\.shields\.io/badge/version-([0-9]+\.[0-9]+\.[0-9]+)-")
README_ALT_RE = re.compile(r'alt="Version\s+([0-9]+\.[0-9]+\.[0-9]+)"')
CLI_VERSION_FLAG_RE = re.compile(r"--version\s+v([0-9]+\.[0-9]+\.[0-9]+)")
PACKAGE_PREFIX_RE = re.compile(r"\bPica-([0-9]+\.[0-9]+\.[0-9]+)-")

OFFICIAL_PLUGIN_COUNT_RE = re.compile(
    r"(?i)(?<![A-Za-z0-9_.])(\d+)\s*(?:个(?:内置)?官方(?:内置)?插件|official(?:\s+bundled|\s+built-in)?\s+plugins?)"
)
WORKSPACE_CRATE_COUNT_RE = re.compile(
    r"(?i)(?<![A-Za-z0-9_.])(\d+)\s*(?:个(?:\s*严格单向分层的\s*Rust\s*)?(?:Workspace\s*)?Crate|workspace\s+crates?|-crate\b)"
)

MD_LINK_RE = re.compile(r"\]\(([^)]+)\)")
INLINE_CODE_RE = re.compile(r"`[^`\n]*`")

COUNT_SCAN_FILES = (
    "README.md",
    "CONTRIBUTING.md",
    "CLAUDE.md",
    "docs/README.md",
    "docs/feature-status.zh-CN.md",
    "website/guide/customization.md",
    "website/en/guide/customization.md",
    "website/architecture.md",
    "website/en/architecture.md",
)

LINK_SCAN_FILES = (
    "README.md",
    "CONTRIBUTING.md",
    "docs/README.md",
    "docs/feature-status.zh-CN.md",
    "docs/desktop-release.zh-CN.md",
)


def parse_workspace_version(cargo_toml: Path) -> Tuple[Optional[str], List[str]]:
    """Extract [workspace.package] version from Cargo.toml without tomllib."""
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


def parse_workspace_crate_count(repo_root: Path) -> Tuple[Optional[int], List[str]]:
    """Count workspace member crates declared in Cargo.toml [workspace] members."""
    cargo_toml = repo_root / "Cargo.toml"
    if not cargo_toml.is_file():
        return None, [f"missing Cargo.toml at {cargo_toml}"]
    in_section = False
    patterns: List[str] = []
    for raw_line in cargo_toml.read_text(encoding="utf-8").splitlines():
        section_match = SECTION_RE.match(raw_line)
        if section_match:
            in_section = section_match.group(1).strip() == "workspace"
            continue
        if in_section:
            kv = MEMBERS_KV_RE.match(raw_line)
            if kv:
                patterns = re.findall(r'"([^"]+)"', kv.group(1))
                break
    if not patterns:
        return None, ["Cargo.toml is missing single-line [workspace] members = [...]"]
    found = set()
    for pat in patterns:
        for match in glob.glob(str(repo_root / pat)):
            path = Path(match)
            if path.is_dir() and (path / "Cargo.toml").is_file():
                found.add(path.resolve())
    if not found:
        return None, ["no workspace member Cargo.toml files found from [workspace] members"]
    return len(found), []


def parse_official_plugin_count(repo_root: Path) -> Tuple[Optional[int], List[str]]:
    """Count PluginDescriptor entries inside OFFICIAL_PLUGINS."""
    src_path = repo_root / "crates" / "pica-settings" / "src" / "official_plugins.rs"
    if not src_path.is_file():
        return None, [f"missing {src_path}"]
    text = src_path.read_text(encoding="utf-8")
    marker = "pub const OFFICIAL_PLUGINS:"
    start = text.find(marker)
    if start == -1:
        return None, ["official_plugins.rs is missing `pub const OFFICIAL_PLUGINS:`"]
    end = text.find("\n];", start)
    if end == -1:
        return None, ["official_plugins.rs OFFICIAL_PLUGINS slice terminator not found"]
    block = text[start:end]
    count = len(re.findall(r"\bPluginDescriptor\s*\{", block))
    if count == 0:
        return None, ["official_plugins.rs OFFICIAL_PLUGINS contains 0 PluginDescriptor entries"]
    return count, []


def strip_code_spans_and_fences(markdown: str) -> List[Tuple[int, str]]:
    """Return (1-based line_no, text) lines with fenced blocks and inline code removed."""
    result: List[Tuple[int, str]] = []
    in_fence = False
    fence_char = ""
    fence_len = 0
    for idx, line in enumerate(markdown.splitlines(), start=1):
        stripped = line.lstrip()
        fence_match = re.match(r"^(`{3,}|~{3,})", stripped)
        if fence_match:
            token = fence_match.group(1)
            if not in_fence:
                in_fence = True
                fence_char = token[0]
                fence_len = len(token)
            elif token[0] == fence_char and len(token) >= fence_len:
                in_fence = False
            continue
        if in_fence:
            continue
        result.append((idx, INLINE_CODE_RE.sub("", line)))
    return result


def check_version_parity(repo_root: Path, version: str) -> List[str]:
    errors: List[str] = []

    readme_path = repo_root / "README.md"
    if not readme_path.is_file():
        errors.append("README.md: file not found")
    else:
        readme_text = readme_path.read_text(encoding="utf-8")
        badges = README_BADGE_RE.findall(readme_text)
        if not badges:
            errors.append(
                f"README.md: missing version badge `img.shields.io/badge/version-{version}-`"
            )
        else:
            for found in badges:
                if found != version:
                    errors.append(
                        f"README.md: version badge is '{found}', expected '{version}'"
                    )
        alts = README_ALT_RE.findall(readme_text)
        if not alts:
            errors.append(f'README.md: missing badge alt text `alt="Version {version}"`')
        else:
            for found in alts:
                if found != version:
                    errors.append(
                        f"README.md: version badge alt text is '{found}', expected '{version}'"
                    )

    pkg_json_path = repo_root / "website" / "package.json"
    if not pkg_json_path.is_file():
        errors.append("website/package.json: file not found")
    else:
        try:
            pkg = json.loads(pkg_json_path.read_text(encoding="utf-8"))
        except json.JSONDecodeError as exc:
            errors.append(f"website/package.json: invalid JSON: {exc}")
        else:
            if pkg.get("version") != version:
                errors.append(
                    f"website/package.json: `version` is '{pkg.get('version')}', expected '{version}'"
                )

    lock_path = repo_root / "website" / "package-lock.json"
    if not lock_path.is_file():
        errors.append("website/package-lock.json: file not found")
    else:
        try:
            lock = json.loads(lock_path.read_text(encoding="utf-8"))
        except json.JSONDecodeError as exc:
            errors.append(f"website/package-lock.json: invalid JSON: {exc}")
        else:
            if lock.get("version") != version:
                errors.append(
                    f"website/package-lock.json: root `version` is '{lock.get('version')}', expected '{version}'"
                )
            root_pkg = lock.get("packages", {}).get("", {})
            if root_pkg.get("version") != version:
                errors.append(
                    f"website/package-lock.json: packages[''].version is '{root_pkg.get('version')}', expected '{version}'"
                )

    for rel in ("website/getting-started.md", "website/en/getting-started.md"):
        doc_path = repo_root / rel
        if not doc_path.is_file():
            errors.append(f"{rel}: file not found")
            continue
        text = doc_path.read_text(encoding="utf-8")
        flags = CLI_VERSION_FLAG_RE.findall(text)
        pkgs = PACKAGE_PREFIX_RE.findall(text)
        if not flags and not pkgs:
            errors.append(f"{rel}: missing versioned install/checksum examples for {version}")
        for found in flags:
            if found != version:
                errors.append(f"{rel}: found `--version v{found}`, expected `v{version}`")
        for found in pkgs:
            if found != version:
                errors.append(f"{rel}: found `Pica-{found}-`, expected `Pica-{version}-`")

    release_notes = repo_root / "docs" / "releases" / f"v{version}.md"
    if not release_notes.is_file():
        errors.append(f"docs/releases/v{version}.md: file not found")
    else:
        notes_text = release_notes.read_text(encoding="utf-8")
        for suffix in PACKAGE_SUFFIXES:
            url = f"{RELEASE_BASE_URL}/v{version}/Pica-{version}-{suffix}"
            if url not in notes_text:
                errors.append(f"docs/releases/v{version}.md: missing download URL `{url}`")

    return errors


def check_count_parity(
    repo_root: Path, official_plugin_count: int, workspace_crate_count: int
) -> List[str]:
    errors: List[str] = []
    for rel in COUNT_SCAN_FILES:
        path = repo_root / rel
        if not path.is_file():
            continue
        for line_no, line in enumerate(path.read_text(encoding="utf-8").splitlines(), start=1):
            for m in OFFICIAL_PLUGIN_COUNT_RE.finditer(line):
                found = int(m.group(1))
                if found != official_plugin_count:
                    errors.append(
                        f"{rel}:{line_no}: official plugin count '{m.group(0)}' != {official_plugin_count}"
                    )
            for m in WORKSPACE_CRATE_COUNT_RE.finditer(line):
                found = int(m.group(1))
                if found != workspace_crate_count:
                    errors.append(
                        f"{rel}:{line_no}: workspace crate count '{m.group(0)}' != {workspace_crate_count}"
                    )
    return errors


def check_docs_index(repo_root: Path) -> Tuple[int, List[str]]:
    errors: List[str] = []
    docs_dir = repo_root / "docs"
    index_path = docs_dir / "README.md"
    if not index_path.is_file():
        return 0, ["docs/README.md: file not found"]
    index_text = index_path.read_text(encoding="utf-8")
    doc_files = sorted(
        p for p in docs_dir.glob("*.md") if p.is_file() and p.name != "README.md"
    )
    for doc in doc_files:
        if doc.name not in index_text:
            errors.append(
                f"docs/README.md: missing index reference to `docs/{doc.name}`"
            )
    return len(doc_files), errors


def check_relative_links(repo_root: Path, version: str) -> List[str]:
    errors: List[str] = []
    targets = list(LINK_SCAN_FILES) + [f"docs/releases/v{version}.md"]
    for rel in targets:
        path = repo_root / rel
        if not path.is_file():
            continue
        text = path.read_text(encoding="utf-8")
        for line_no, line in strip_code_spans_and_fences(text):
            for m in MD_LINK_RE.finditer(line):
                raw_target = m.group(1).strip()
                if not raw_target:
                    continue
                if raw_target.startswith(("<", "http://", "https://", "mailto:", "#", "/")):
                    continue
                # Strip optional markdown link title (e.g. `path.md "title"`) and #anchor / ?query.
                dest = raw_target.split()[0].split("#", 1)[0].split("?", 1)[0]
                if not dest:
                    continue
                resolved = (path.parent / dest).resolve()
                if not resolved.exists():
                    errors.append(
                        f"{rel}:{line_no}: broken relative link `{raw_target}`"
                    )
    return errors


def check_repo(repo_root: Path, *, tag: Optional[str] = None) -> Tuple[bool, List[str]]:
    version, v_errors = parse_workspace_version(repo_root / "Cargo.toml")
    if v_errors or version is None:
        return False, [f"FAIL  [docs-parity] {err}" for err in v_errors]

    errors: List[str] = []
    if tag is not None and tag != f"v{version}":
        errors.append(
            f"release tag '{tag}' does not match Cargo.toml version 'v{version}'"
        )

    plugin_count, p_errors = parse_official_plugin_count(repo_root)
    crate_count, c_errors = parse_workspace_crate_count(repo_root)
    errors.extend(p_errors)
    errors.extend(c_errors)

    errors.extend(check_version_parity(repo_root, version))
    if plugin_count is not None and crate_count is not None:
        errors.extend(check_count_parity(repo_root, plugin_count, crate_count))
    doc_count, idx_errors = check_docs_index(repo_root)
    errors.extend(idx_errors)
    errors.extend(check_relative_links(repo_root, version))

    if errors:
        return False, [f"FAIL  [docs-parity] {msg}" for msg in errors]

    return True, [
        f"ok    docs parity (version={version}, plugins={plugin_count}, crates={crate_count}, docs={doc_count})"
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
        "--tag",
        default=None,
        help="Optional release git tag (e.g. v1.1.0) that must match Cargo.toml",
    )
    args = parser.parse_args(argv)
    ok, messages = check_repo(args.root, tag=args.tag)
    for line in messages:
        print(line, file=sys.stderr if not ok else sys.stdout)
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
