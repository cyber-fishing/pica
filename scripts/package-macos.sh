#!/usr/bin/env bash
# Builds dist/Pica-<version>-<arch>.dmg on macOS: a release build of
# `pica-desktop` inside an ad-hoc signed `Pica.app` (with the `pica` CLI next
# to it), on a disk image that carries an /Applications link.
#
# The bundle is NOT notarised: on another Mac, Gatekeeper asks for
# "right-click > Open" the first time.
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "package-macos.sh only runs on macOS" >&2
  exit 2
fi

version="$(cargo pkgid --package pica-desktop | sed -E 's/.*[#@]//')"
arch="$(uname -m)"
app="dist/Pica.app"
staging="dist/dmg"
image="dist/Pica-${version}-${arch}.dmg"

cargo build --release --package pica-desktop --package pica-cli

rm -rf "${app}" "${staging}" "${image}"
mkdir -p "${app}/Contents/MacOS" "${app}/Contents/Resources"
cp target/release/pica-desktop "${app}/Contents/MacOS/pica-desktop"
cp target/release/pica "${app}/Contents/MacOS/pica"
cp docs/assets/pica.icns "${app}/Contents/Resources/pica.icns"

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

codesign --force --deep --sign - "${app}"
codesign --verify --deep --strict "${app}"

mkdir -p "${staging}"
cp -R "${app}" "${staging}/Pica.app"
ln -s /Applications "${staging}/Applications"
hdiutil create -volname "Pica" -srcfolder "${staging}" -ov -format UDZO "${image}" >/dev/null
rm -rf "${staging}"

echo "${image} ($(du -h "${image}" | cut -f1))"
