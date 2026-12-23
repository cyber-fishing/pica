#!/usr/bin/env bash
# Build dist/Pica-<version>-linux-<arch>.tar.gz and its SHA-256 sidecar.
# The archive contains bin/, share/ and opt-in user install/uninstall scripts.
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ "$(uname -s)" != "Linux" ]]; then
  echo "package-linux.sh only runs on Linux" >&2
  exit 2
fi

if [[ $# -gt 1 || ( $# -eq 1 && "$1" != --deb ) ]]; then
  echo "usage: package-linux.sh [--deb]" >&2
  exit 2
fi
version="$(cargo pkgid --package pica-desktop | sed -E 's/.*[#@]//')"
arch="$(uname -m)"
case "${arch}" in
  x86_64|aarch64) target="${arch}-unknown-linux-gnu" ;;
  *) echo "unsupported architecture ${arch}" >&2; exit 2 ;;
esac
package="Pica-${version}-linux-${arch}"
archive="dist/${package}.tar.gz"
if [[ -e "${archive}" || -e "${archive}.sha256" ]]; then
  echo "refusing to replace ${archive} or its checksum" >&2
  exit 1
fi

deb="dist/Pica-$version-linux-amd64.deb"
if [[ $# -eq 1 && ( "$arch" != x86_64 || -e "$deb" || -e "$deb.sha256" ) ]]; then
  echo "DEB requires an x86_64 build host and a new package path" >&2
  exit 1
fi

cargo build --locked --release --package pica-desktop
mkdir -p dist
staging="$(mktemp -d dist/.package-linux.XXXXXX)"
trap 'rm -rf "${staging}"' EXIT
root="${staging}/${package}"
mkdir -p "${root}/bin" "${root}/share/applications" \
  "${root}/share/icons/hicolor/scalable/apps" "${root}/share/pica"
cp target/release/pica-desktop "${root}/bin/pica-desktop"
ln -s pica-desktop "${root}/bin/pica"
cp docs/assets/pica.svg "${root}/share/icons/hicolor/scalable/apps/pica.svg"
cp LICENSE "$root/"
cp docs/desktop-release.zh-CN.md "${root}/RELEASE.md"
python3 -I scripts/fetch-export-runtime.py "${target}" "${root}/share/pica/export-runtime"

cp scripts/linux/pica.desktop "${root}/share/applications/pica.desktop"
install -Dm755 scripts/linux/install.sh "${root}/install.sh"
install -Dm755 scripts/linux/uninstall.sh "${root}/uninstall.sh"

python3 -I scripts/release_artifact.py archive "${root}" "${archive}"
python3 -I scripts/release_artifact.py checksum "${archive}"
printf '%s\n' "${archive}" "${archive}.sha256"

if [[ $# -eq 1 ]]; then
  bash scripts/linux/package-deb.sh "$root" "$version" "$deb"
  python3 -I scripts/release_artifact.py checksum "$deb"
fi
