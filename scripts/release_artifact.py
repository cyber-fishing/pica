#!/usr/bin/env python3
"""Create a desktop release archive or its SHA-256 sidecar without overwriting.

    release_artifact.py archive <package-dir> <output.tar.gz|output.zip>
    release_artifact.py checksum <artifact>
    release_artifact.py verify <tag> <directory> [draft|published <release.json>]

The wrappers build and verify the package contents first. This small standard-
library-only step gives every platform the same exclusive-create, archive-root
and checksum behavior. It performs no network access.
"""
import hashlib
import json
import re
import sys
import tarfile
import zipfile
from pathlib import Path


class ArtifactError(Exception):
    """The package layout or destination is unsafe."""


def files_below(root, *, allow_relative_symlinks=False):
    """Yield directories, regular files, and optional intra-package relative symlinks."""
    if root.is_symlink():
        raise ArtifactError(f"package directory is a symlink: {root}")
    root = root.resolve()
    if not root.is_dir():
        raise ArtifactError(f"package directory is missing: {root}")
    entries = [root]
    for path in sorted(root.rglob("*")):
        if path.is_symlink():
            if not allow_relative_symlinks:
                raise ArtifactError(f"package entry is a symlink: {path}")
            target_raw = path.readlink()
            if target_raw.is_absolute():
                raise ArtifactError(f"absolute symlink is not allowed: {path} -> {target_raw}")
            resolved = (path.parent / target_raw).resolve()
            if not resolved.is_relative_to(root) or not resolved.exists():
                raise ArtifactError(
                    f"symlink escapes package or target is missing: {path} -> {target_raw}"
                )
            entries.append(path)
            continue
        if not (path.is_dir() or path.is_file()):
            raise ArtifactError(f"package entry is not a regular file or directory: {path}")
        entries.append(path)
    return root, entries


def archive(root, output):
    """Archive `root` below its own directory name, exclusively creating output."""
    output = output.resolve()
    is_tar = output.name.endswith(".tar.gz")
    if not is_tar and output.suffix != ".zip":
        raise ArtifactError("archive output must end in .tar.gz or .zip")
    root, entries = files_below(root, allow_relative_symlinks=is_tar)
    output.parent.mkdir(parents=True, exist_ok=True)
    if output == root or root in output.parents:
        raise ArtifactError("the archive cannot be inside the package directory")
    created = False
    try:
        with open(output, "xb") as handle:
            created = True
            if is_tar:
                with tarfile.open(fileobj=handle, mode="w:gz", format=tarfile.PAX_FORMAT) as bundle:
                    for path in entries:
                        bundle.add(path, arcname=path.relative_to(root.parent), recursive=False)
            else:
                with zipfile.ZipFile(handle, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as bundle:
                    for path in entries:
                        if path.is_file():
                            bundle.write(path, path.relative_to(root.parent))
    except BaseException:
        if created:
            output.unlink(missing_ok=True)
        raise
    return output


def sha256_of(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def checksum(artifact):
    """Write `<artifact>.sha256`, refusing to replace an existing sidecar."""
    if artifact.is_symlink():
        raise ArtifactError(f"artifact is a symlink: {artifact}")
    artifact = artifact.resolve()
    if not artifact.is_file():
        raise ArtifactError(f"artifact is missing: {artifact}")
    sidecar = artifact.with_name(artifact.name + ".sha256")
    with open(sidecar, "x", encoding="utf-8") as handle:
        handle.write(f"{sha256_of(artifact)}  {artifact.name}\n")
    return sidecar


def package_names(tag):
    """Match the native target names accepted by pica-github."""
    if not re.fullmatch(r"v(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", tag):
        raise ArtifactError("expected a stable vMAJOR.MINOR.PATCH tag")
    return {f"Pica-{tag[1:]}-{suffix}" for suffix in (
        "arm64.dmg", "x86_64.dmg",
        "windows-x86_64.msi", "windows-x86_64.zip",
        "linux-amd64.deb", "linux-x86_64.tar.gz",
    )}


def verify_release(tag, directory, remote=None, state=None):
    """Check for missing, extra, corrupt or substituted assets before publishing."""
    packages = package_names(tag)
    expected = packages | {name + ".sha256" for name in packages}
    files = {entry.name: entry for entry in directory.iterdir()}
    if expected != files.keys():
        raise ArtifactError(f"release asset mismatch: {sorted(expected ^ files.keys())}")
    digests = {}
    for name, path in files.items():
        if path.is_symlink() or not path.is_file():
            raise ArtifactError(f"invalid release file: {name}")
        size = path.stat().st_size
        if not 0 < size <= (512 * 1024 * 1024 if name in packages else 1024):
            raise ArtifactError(f"invalid release file size: {name}")
        digests[name] = sha256_of(path)
    for name in packages:
        sidecar = files[name + ".sha256"].read_text(encoding="ascii")
        if sidecar != f"{digests[name]}  {name}\n":
            raise ArtifactError(f"incorrect SHA-256 sidecar: {name}")
    if remote is None and state is None:
        return
    if (state not in ("draft", "published") or not isinstance(remote, dict)
            or remote.get("draft") is not (state == "draft")
            or remote.get("prerelease") is not False or remote.get("tag_name") != tag):
        raise ArtifactError("unexpected release identity or visibility")
    assets = remote.get("assets", [])
    if len(assets) != len(expected) or {a["name"] for a in assets} != expected:
        raise ArtifactError("missing, extra or duplicated GitHub assets")
    for asset in assets:
        name = asset["name"]
        if (asset.get("state") != "uploaded" or asset.get("size") != files[name].stat().st_size
                or asset.get("digest") != "sha256:" + digests[name]):
            raise ArtifactError(f"GitHub did not confirm the package bytes: {name}")
        if state == "published":
            url = f"https://github.com/cyber-fishing/pica/releases/download/{tag}/{name}"
            if asset.get("browser_download_url") != url:
                raise ArtifactError(f"unexpected download URL: {name}")


def main(argv):
    if len(argv) == 4 and argv[1] == "archive":
        print(archive(Path(argv[2]), Path(argv[3])))
    elif len(argv) == 3 and argv[1] == "checksum":
        print(checksum(Path(argv[2])))
    elif len(argv) in (4, 6) and argv[1] == "verify":
        if len(argv) == 4:
            verify_release(argv[2], Path(argv[3]))
        else:
            record = json.loads(Path(argv[5]).read_text(encoding="utf-8"))
            verify_release(argv[2], Path(argv[3]), record, argv[4])
        print(f"Verified all packages and SHA-256 sidecars for {argv[2]}")
    else:
        print(__doc__, file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv))
    except (ArtifactError, FileExistsError) as error:
        print(f"release-artifact: {error}", file=sys.stderr)
        sys.exit(1)
