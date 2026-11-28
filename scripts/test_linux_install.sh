#!/usr/bin/env bash
# Offline install/uninstall smoke test with a fake package and no system writes.
set -euo pipefail
repo="$(cd "$(dirname "$0")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "${tmp}"' EXIT
package="${tmp}/Pica package"
prefix="${tmp}/prefix with space"
mkdir -p "${package}/bin" "${package}/share/pica/export-runtime/bin" \
  "${package}/share/icons/hicolor/scalable/apps" \
  "${package}/share/applications" "${prefix}/notes" "${tmp}/home/.config/pica"
printf 'fake desktop\n' > "${package}/bin/pica-desktop"
printf 'fake cli\n' > "${package}/bin/pica"
printf 'fake pandoc\n' > "${package}/share/pica/export-runtime/bin/pandoc"
printf 'fake icon\n' > "${package}/share/icons/hicolor/scalable/apps/pica.svg"
printf 'keep CJK emoji 🙂\n' > "${prefix}/notes/CJK-emoji.md"
printf 'keep settings\n' > "${tmp}/home/.config/pica/settings.toml"
cp "${repo}/scripts/linux/pica.desktop" "${package}/share/applications/"
cp "${repo}/scripts/linux/install.sh" "${repo}/scripts/linux/uninstall.sh" "${package}/"

if "${package}/install.sh" relative-prefix >/dev/null 2>&1; then
  echo "a relative installation prefix was accepted" >&2
  exit 1
fi
"${package}/install.sh" "${prefix}"
cmp "${package}/bin/pica-desktop" "${prefix}/bin/pica-desktop"
cmp "${package}/bin/pica" "${prefix}/bin/pica"
cmp "${package}/share/pica/export-runtime/bin/pandoc" \
  "${prefix}/share/pica/export-runtime/bin/pandoc"
grep -F "Exec=\"${prefix}/bin/pica-desktop\" %F" \
  "${prefix}/share/applications/pica.desktop" >/dev/null

"${package}/uninstall.sh" "${prefix}"
test ! -e "${prefix}/bin/pica-desktop"
test ! -e "${prefix}/bin/pica"
test ! -e "${prefix}/share/pica/export-runtime"
test ! -e "${prefix}/share/applications/pica.desktop"
test -f "${prefix}/notes/CJK-emoji.md"
test -f "${tmp}/home/.config/pica/settings.toml"
test -f "${package}/bin/pica-desktop"
printf 'Linux install/uninstall layout passed without touching notes or settings.\n'
