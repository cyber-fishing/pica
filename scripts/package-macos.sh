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
arch="$(uname -m)"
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

cargo build --locked --release --package pica-desktop --package pica-cli

rm -rf "${app}" "${staging}"
mkdir -p "${app}/Contents/MacOS" "${app}/Contents/Resources"
cp target/release/pica-desktop "${app}/Contents/MacOS/pica-desktop"
cp target/release/pica "${app}/Contents/MacOS/pica"
cp docs/assets/pica.icns "${app}/Contents/Resources/pica.icns"
python3 -I scripts/fetch-export-runtime.py "${target}" "${runtime}"

cat > "${app}/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Pica</string>
  <key>CFBundleDisplayName</key><string>Pica</string>
  <key>CFBundleIdentifier</key><string>io.github.shihuaidexianyu.pica</string>
  <key>CFBundleExecutable</key><string>pica-desktop</string>
  <key>CFBundleIconFile</key><string>pica</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
PLIST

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
hdiutil create -volname "Pica" -srcfolder "${staging}" -format ULMO "${image}" >/dev/null
rm -rf "${staging}"
python3 -I scripts/release_artifact.py checksum "${image}"

echo "${image} ($(du -h "${image}" | cut -f1))"
echo "installed size: app $(du -sh "${app}" | cut -f1)," \
  "export-runtime $(du -sh "${runtime}" | cut -f1)" \
  "(bin $(du -sh "${runtime}/bin" | cut -f1), fonts $(du -sh "${runtime}/fonts" | cut -f1))"
