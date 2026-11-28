#!/usr/bin/env python3
"""Create a desktop release archive or its SHA-256 sidecar without overwriting.

    release_artifact.py archive <package-dir> <output.tar.gz|output.zip>
    release_artifact.py checksum <artifact>

The wrappers build and verify the package contents first. This small standard-
library-only step gives every platform the same exclusive-create, archive-root
and checksum behavior. It performs no network access.
"""
import hashlib
import sys
import tarfile
import zipfile
from pathlib import Path


class ArtifactError(Exception):
    """The package layout or destination is unsafe."""


def files_below(root):
    """Yield directories and regular files in stable order; reject links."""
    if root.is_symlink():
        raise ArtifactError(f"package directory is a symlink: {root}")
    root = root.resolve()
    if not root.is_dir():
        raise ArtifactError(f"package directory is missing: {root}")
    entries = [root]
    for path in sorted(root.rglob("*")):
        if path.is_symlink() or not (path.is_dir() or path.is_file()):
            raise ArtifactError(f"package entry is not a regular file or directory: {path}")
        entries.append(path)
    return root, entries


def archive(root, output):
    """Archive `root` below its own directory name, exclusively creating output."""
    root, entries = files_below(root)
    output = output.resolve()
    output.parent.mkdir(parents=True, exist_ok=True)
    if output == root or root in output.parents:
        raise ArtifactError("the archive cannot be inside the package directory")
    is_tar = output.name.endswith(".tar.gz")
    if not is_tar and output.suffix != ".zip":
        raise ArtifactError("archive output must end in .tar.gz or .zip")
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


def main(argv):
    if len(argv) == 4 and argv[1] == "archive":
        print(archive(Path(argv[2]), Path(argv[3])))
    elif len(argv) == 3 and argv[1] == "checksum":
        print(checksum(Path(argv[2])))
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
