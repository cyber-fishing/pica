#!/usr/bin/env bash
# Builds dist/Pica-<version>-<arch>.dmg on macOS: a release build of
# `pica-desktop` inside an ad-hoc signed `Pica.app` (with the `pica` CLI next
# to it), on a disk image that carries an /Applications link.
#
# The bundle carries the pinned export runtime (Pandoc, Typst, fonts, templates,
# licences) in Contents/Resources/export-runtime, fetched and SHA-256-verified by
# scripts/fetch-export-runtime.py. The app resolves it relative to its own
# executable and never from PATH, settings or the network.
#
# Signing is ad-hoc ("-") unless PICA_CODESIGN_IDENTITY names a Developer ID
# identity. The bundle is NOT notarised: on another Mac, Gatekeeper asks for
# "right-click > Open" the first time. Notarisation needs a Developer ID
# identity, the hardened runtime and a secure timestamp on every nested
# executable (signed below, inside-out) and `xcrun notarytool submit`; the
# nested Haskell/Rust binaries have not been checked under the hardened runtime.
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "package-macos.sh only runs on macOS" >&2
  exit 2
fi

version="$(cargo pkgid --package pica-desktop | sed -E 's/.*[#@]//')"
host_arch="$(uname -m)"
arch="${host_arch}"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --arch)
      if [[ $# -lt 2 ]]; then
        echo "--arch requires an architecture (arm64 or x86_64)" >&2
        exit 2
      fi
      arch="$2"
      shift 2
      ;;
    --arch=*)
      arch="${1#*=}"
      shift
      ;;
    *)
      echo "usage: $0 [--arch arm64|x86_64]" >&2
      exit 2
      ;;
  esac
done
case "${arch}" in
  arm64) target="aarch64-apple-darwin" ;;
  x86_64) target="x86_64-apple-darwin" ;;
  *) echo "unsupported architecture ${arch}" >&2; exit 2 ;;
esac
identity="${PICA_CODESIGN_IDENTITY:--}"
app="dist/Pica.app"
runtime="${app}/Contents/Resources/export-runtime"
staging="dist/dmg"
image="dist/Pica-${version}-${arch}.dmg"
if [[ -e "${image}" || -e "${image}.sha256" ]]; then
  echo "refusing to replace ${image} or its checksum" >&2
  exit 1
fi

if [[ "${arch}" == "${host_arch}" ]]; then
  cargo build --locked --release --package pica-desktop --package pica-cli
  bin_dir="target/release"
else
  if command -v rustup >/dev/null 2>&1 && ! rustup target list --installed | grep -qx "${target}"; then
    echo "missing Rust target ${target}; run: rustup target add ${target}" >&2
    exit 2
  fi
  cargo build --locked --release --target "${target}" --package pica-desktop --package pica-cli
  bin_dir="target/${target}/release"
fi

rm -rf "${app}" "${staging}"
mkdir -p "${app}/Contents/MacOS" "${app}/Contents/Resources"
cp "${bin_dir}/pica-desktop" "${app}/Contents/MacOS/pica-desktop"
cp "${bin_dir}/pica" "${app}/Contents/MacOS/pica"
cp LICENSE "$app/Contents/Resources/LICENSE"
cp docs/assets/pica.icns "${app}/Contents/Resources/pica.icns"
python3 -I scripts/fetch-export-runtime.py "${target}" "${runtime}"

for executable in "${runtime}"/bin/* "${app}/Contents/MacOS/pica" "${app}/Contents/MacOS/pica-desktop"; do
  actual_archs="$(lipo -archs "${executable}")"
  if [[ " ${actual_archs} " != *" ${arch} "* ]]; then
    echo "expected ${executable} to contain Mach-O slice '${arch}', got '${actual_archs}'" >&2
    exit 1
  fi
done

cp apps/pica-desktop/macos/Info.plist "${app}/Contents/Info.plist"
plutil -replace CFBundleShortVersionString -string "${version}" "${app}/Contents/Info.plist"
plutil -replace CFBundleVersion -string "${version}" "${app}/Contents/Info.plist"
for locale in en zh_CN; do
  mkdir -p "${app}/Contents/Resources/${locale}.lproj"
  cp "apps/pica-desktop/macos/${locale}.lproj/InfoPlist.strings" \
    "${app}/Contents/Resources/${locale}.lproj/InfoPlist.strings"
  plutil -lint "${app}/Contents/Resources/${locale}.lproj/InfoPlist.strings"
done
# Validate the generated bundle itself, before any signature seals it.
python3 -I scripts/check_macos_info_plist.py "${app}/Contents/Info.plist"

# Inside-out: nested executables first, then the app that seals them.
for executable in "${runtime}"/bin/* "${app}/Contents/MacOS/pica" "${app}/Contents/MacOS/pica-desktop"; do
  codesign --force --sign "${identity}" "${executable}"
done
# Signing rewrites the executables, so the installed manifest is re-hashed
# from the signed files before the app seals its resources.
python3 -I scripts/fetch-export-runtime.py --seal "${target}" "${runtime}"
codesign --force --sign "${identity}" "${app}"
codesign --verify --deep --strict "${app}"

mkdir -p "${staging}"
cp -R "${app}" "${staging}/Pica.app"
ln -s /Applications "${staging}/Applications"
python3 -I scripts/macos_image.py create "$staging" "$image"
rm -rf "${staging}"
python3 -I scripts/release_artifact.py checksum "${image}"

echo "${image} ($(du -h "${image}" | cut -f1))"
echo "installed size: app $(du -sh "${app}" | cut -f1)," \
  "export-runtime $(du -sh "${runtime}" | cut -f1)" \
  "(bin $(du -sh "${runtime}/bin" | cut -f1), fonts $(du -sh "${runtime}/fonts" | cut -f1))"
