#!/usr/bin/env python3
"""Fetch, verify and install Pica's export runtime (build/packaging time only).

    fetch-export-runtime.py <target> <dest-dir>
    fetch-export-runtime.py --dev
    fetch-export-runtime.py --seal <target> <installed-dir>

Reads export-runtime/manifest.toml, downloads only the pinned official archives
the target needs, refuses any SHA-256 or size mismatch, extracts only the listed
members and writes `<dest-dir>/runtime.toml` with the SHA-256 of every installed
file. `--dev` installs for the host into target/debug/export-runtime and
target/release/export-runtime (next to the binaries `cargo run` produces).

`--seal` rewrites `runtime.toml` from the files as they are on disk. Packaging
runs it after code signing, because signing changes the bytes of the
executables and `runtime.toml` must describe the shipped files, not the
upstream ones.

The app never runs this: it has no download path at run time. The installed
tree is built in a sibling directory and moved into place, so a failed run
leaves any previous install untouched. Needs Python 3.9+ and curl (Python's own TLS stack is
not used: the system Python on macOS cannot negotiate with github.com).
"""
import hashlib
import lzma  # noqa: F401  (tarfile needs it for .tar.xz; fail early if missing)
import os
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path, PurePosixPath

ROOT = Path(__file__).resolve().parent.parent
MANIFEST = ROOT / "export-runtime" / "manifest.toml"
ALLOWED_URL_PREFIXES = (
    "https://github.com/jgm/pandoc/releases/download/",
    "https://github.com/typst/typst/releases/download/",
    "https://github.com/notofonts/",
)
BINARIES = ("pandoc", "typst")


class FetchError(Exception):
    """A pin did not hold or the manifest is malformed; nothing was installed."""


def parse_manifest(text):
    """Parse the manifest's TOML subset into {"schema": 1, "table.name": {...}}."""
    tables = {}
    current = tables.setdefault("", {})
    for number, raw in enumerate(text.splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("[") and line.endswith("]") and not line.startswith("[["):
            current = tables.setdefault(line[1:-1].strip(), {})
            continue
        key, sep, value = (part.strip() for part in line.partition("="))
        if not sep or not key:
            raise FetchError(f"manifest line {number}: expected key = value")
        if value.startswith('"') and value.endswith('"') and len(value) >= 2:
            current[key] = value[1:-1]
        elif value.isdigit():
            current[key] = int(value)
        else:
            raise FetchError(f"manifest line {number}: unsupported value {value}")
    return tables


def section(tables, prefix):
    """The `[prefix.<id>]` tables as {id: table}."""
    start = prefix + "."
    return {name[len(start):]: body for name, body in tables.items() if name.startswith(start)}


def host_target():
    machine = {"arm64": "aarch64", "aarch64": "aarch64", "x86_64": "x86_64", "AMD64": "x86_64"}
    arch = machine.get(platform.machine())
    system = {"Darwin": "apple-darwin", "Linux": "unknown-linux-gnu", "Windows": "pc-windows-msvc"}
    os_part = system.get(platform.system())
    if arch is None or os_part is None:
        raise FetchError(f"unsupported host {platform.system()} {platform.machine()}")
    return f"{arch}-{os_part}"


def relative_path(value, what):
    path = PurePosixPath(value)
    if path.is_absolute() or ".." in path.parts or not path.parts:
        raise FetchError(f"{what} {value!r} must be a relative path without '..'")
    return path


def sha256_of(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def download(url, size, sha256, cache):
    """Return the cached, digest-verified archive for `url`, downloading if needed."""
    if not url.startswith(ALLOWED_URL_PREFIXES):
        raise FetchError(f"{url} is not an allowed official release URL")
    cache.mkdir(parents=True, exist_ok=True)
    target = cache / f"{sha256}-{PurePosixPath(url).name}"
    if target.exists() and sha256_of(target) == sha256:
        return target
    part = target.with_suffix(target.suffix + ".part")
    curl = ["curl", "--fail", "--silent", "--show-error", "--location",
            "--retry", "3", "--retry-max-time", "180", "--connect-timeout", "20",
            "--max-time", "600", "--proto", "=https", "--proto-redir", "=https",
            "--output", str(part), url]
    if subprocess.run(curl).returncode != 0:
        part.unlink(missing_ok=True)
        raise FetchError(f"downloading {url} failed")
    actual_size, actual = part.stat().st_size, sha256_of(part)
    if actual != sha256 or actual_size != size:
        part.unlink()
        raise FetchError(
            f"{url}: expected sha256 {sha256} ({size} bytes), got {actual} ({actual_size} bytes)"
        )
    os.replace(part, target)
    return target


def open_member(archive, member):
    """A binary stream of one archive member (zip or tar), or FetchError."""
    name = str(archive)
    try:
        if name.endswith(".zip"):
            return zipfile.ZipFile(archive).open(member)
        stream = tarfile.open(archive).extractfile(member)
    except KeyError:
        stream = None
    if stream is None:
        raise FetchError(f"{archive.name}: member {member} not found or not a regular file")
    return stream


def copy_hashing(stream, destination, mode):
    digest = hashlib.sha256()
    destination.parent.mkdir(parents=True, exist_ok=True)
    with stream, open(destination, "wb") as out:
        for chunk in iter(lambda: stream.read(1 << 20), b""):
            digest.update(chunk)
            out.write(chunk)
    destination.chmod(0o755 if mode == "executable" else 0o644)
    return digest.hexdigest()


def runtime_toml(target, versions, installed):
    """The installed manifest: binaries as tables, everything else as [[file]]."""
    lines = ["schema = 1", f'target = "{target}"']
    others = []
    for dest, (sha, mode) in sorted(installed.items()):
        name = PurePosixPath(dest).stem
        if mode == "executable" and name in BINARIES:
            lines += ["", f"[{name}]", f'version = "{versions[name]}"', f'path = "{dest}"', f'sha256 = "{sha}"']
        else:
            others.append(["", "[[file]]", f'path = "{dest}"', f'sha256 = "{sha}"'])
    for entry in others:
        lines += entry
    return "\n".join(lines) + "\n"


def install(tables, target, dest, cache, fetch=download, root=ROOT):
    """Install the runtime for `target` into `dest` (replacing it on success)."""
    if tables.get("", {}).get("schema") != 1:
        raise FetchError("manifest schema must be 1")
    if f"target.{target}" not in tables:
        raise FetchError(f"target {target} is not in the manifest")
    archives, installs = section(tables, "archive"), section(tables, "install")
    wanted = {
        name: body for name, body in installs.items() if body["target"] in (target, "*")
    }
    versions = {name: tables[f"component.{name}"]["version"] for name in BINARIES}
    dest = Path(dest)
    dest.parent.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix=".export-runtime-", dir=dest.parent))
    try:
        fetched, installed = {}, {}
        for name, body in sorted(wanted.items()):
            relative = relative_path(body["dest"], f"install.{name}.dest")
            out = work / relative
            if "archive" in body:
                pin = archives[body["archive"]]
                if body["archive"] not in fetched:
                    fetched[body["archive"]] = fetch(pin["url"], pin["size"], pin["sha256"], cache)
                member = relative_path(body["member"], f"install.{name}.member")
                sha = copy_hashing(open_member(fetched[body["archive"]], str(member)), out, body["mode"])
            else:
                source = root / relative_path(body["source"], f"install.{name}.source")
                sha = copy_hashing(open(source, "rb"), out, body["mode"])
            if "sha256" in body and sha != body["sha256"]:
                raise FetchError(f"install.{name}: expected sha256 {body['sha256']}, got {sha}")
            installed[str(relative)] = (sha, body["mode"])
        missing = [b for b in BINARIES if f"bin/{b}" not in installed and f"bin/{b}.exe" not in installed]
        if missing:
            raise FetchError(f"manifest installs no executable for {missing} on {target}")
        (work / "runtime.toml").write_text(runtime_toml(target, versions, installed))
        # mkdtemp creates a private 0700 directory. After installation the
        # owner may be root (DEB) or another user (a shared Mac). Only the
        # complete, hash-checked payload is made readable by all users.
        if os.name == "posix":
            (work / "runtime.toml").chmod(0o644)
            for item in work.rglob("*"):
                if item.is_dir():
                    item.chmod(0o755)
            work.chmod(0o755)
        if dest.exists():
            shutil.rmtree(dest)
        os.replace(work, dest)
    except BaseException:
        shutil.rmtree(work, ignore_errors=True)
        raise
    return dest / "runtime.toml"


def seal(tables, target, installed_dir):
    """Rewrite runtime.toml from the files now in `installed_dir` (after signing)."""
    root = Path(installed_dir)
    versions = {name: tables[f"component.{name}"]["version"] for name in BINARIES}
    files = {}
    for path in sorted(p for p in root.rglob("*") if p.is_file() and p.name != "runtime.toml"):
        relative = path.relative_to(root).as_posix()
        mode = "executable" if relative.startswith("bin/") else "data"
        files[relative] = (sha256_of(path), mode)
    (root / "runtime.toml").write_text(runtime_toml(target, versions, files))
    return root / "runtime.toml"


def main(argv):
    cache = ROOT / "target" / "export-runtime-cache"
    tables = parse_manifest(MANIFEST.read_text())
    if argv[1:] == ["--dev"]:
        target = host_target()
        for profile in ("release", "debug"):
            print(install(tables, target, ROOT / "target" / profile / "export-runtime", cache))
    elif len(argv) == 4 and argv[1] == "--seal":
        print(seal(tables, argv[2], argv[3]))
    elif len(argv) == 3 and not argv[1].startswith("-"):
        print(install(tables, argv[1], argv[2], cache))
    else:
        print(__doc__, file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv))
    except FetchError as error:
        print(f"fetch-export-runtime: {error}", file=sys.stderr)
        sys.exit(1)
