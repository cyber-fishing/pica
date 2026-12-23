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

# A failed upgrade must roll back already replaced files and the runtime.
printf 'new desktop\n' > "$package/bin/pica-desktop"
printf 'new cli\n' > "$package/bin/pica"
printf 'new pandoc\n' > "$package/share/pica/export-runtime/bin/pandoc"
mkdir -p "$tmp/fault"
cat > "$tmp/fault/mv" <<'FAULT'
#!/usr/bin/env bash
if [[ "$2" == */new/bin/pica-desktop ]]; then exit 1; fi
exec /usr/bin/mv "$@"
FAULT
chmod +x "$tmp/fault/mv"
if PATH="$tmp/fault:$PATH" "$package/install.sh" "$prefix"; then
  echo "failed replacement unexpectedly succeeded" >&2
  exit 1
fi
grep -Fx 'fake desktop' "$prefix/bin/pica-desktop"
grep -Fx 'fake cli' "$prefix/bin/pica"
grep -Fx 'fake pandoc' "$prefix/share/pica/export-runtime/bin/pandoc"
"$package/install.sh" "$prefix"
grep -Fx 'new desktop' "$prefix/bin/pica-desktop"
grep -Fx 'new cli' "$prefix/bin/pica"
grep -Fx 'new pandoc' "$prefix/share/pica/export-runtime/bin/pandoc"
test -z "$(find "$prefix" -name '.pica-install.*' -print -quit)"
"$package/uninstall.sh" "$prefix"
test ! -e "${prefix}/bin/pica-desktop"
test ! -e "${prefix}/bin/pica"
test ! -e "${prefix}/share/pica/export-runtime"
test ! -e "${prefix}/share/applications/pica.desktop"
test -f "${prefix}/notes/CJK-emoji.md"
test -f "${tmp}/home/.config/pica/settings.toml"
test -f "${package}/bin/pica-desktop"

# Verify unified single-binary relative symlink (`bin/pica -> pica-desktop`) is preserved.
rm -f "${package}/bin/pica"
ln -s pica-desktop "${package}/bin/pica"
"${package}/install.sh" "${prefix}"
test -L "${prefix}/bin/pica"
test "$(readlink "${prefix}/bin/pica")" = "pica-desktop"
"${package}/uninstall.sh" "${prefix}"
test ! -L "${prefix}/bin/pica"
test ! -e "${prefix}/bin/pica-desktop"
printf 'Linux install/uninstall layout passed without touching notes or settings.\n'
