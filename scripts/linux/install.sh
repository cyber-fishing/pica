#!/usr/bin/env bash
# Install this unpacked Pica tree into an absolute per-user prefix.
set -euo pipefail
if (( $# > 1 )); then
  echo "usage: ./install.sh [absolute-prefix]" >&2
  exit 2
fi
prefix="${1:-${HOME}/.local}"
case "${prefix}" in
  /*) ;;
  *) echo "the installation prefix must be absolute" >&2; exit 2 ;;
esac
case "${prefix}" in
  *$'\n'*|*$'\r'*) echo "the installation prefix contains a newline" >&2; exit 2 ;;
esac
source_dir="$(cd "$(dirname "$0")" && pwd)"
install -Dm755 "${source_dir}/bin/pica-desktop" "${prefix}/bin/pica-desktop"
install -Dm755 "${source_dir}/bin/pica" "${prefix}/bin/pica"
install -Dm644 "${source_dir}/share/icons/hicolor/scalable/apps/pica.svg" \
  "${prefix}/share/icons/hicolor/scalable/apps/pica.svg"
mkdir -p "${prefix}/share/pica"
rm -rf "${prefix}/share/pica/export-runtime"
cp -R "${source_dir}/share/pica/export-runtime" "${prefix}/share/pica/export-runtime"
# Desktop Entry quoting, not shell evaluation: escape the four special characters.
escaped="${prefix//\\/\\\\}"
escaped="${escaped//\"/\\\"}"
escaped="${escaped//\`/\\\`}"
escaped="${escaped//\$/\\\$}"
mkdir -p "${prefix}/share/applications"
cat > "${prefix}/share/applications/pica.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Pica
Comment=Lightweight AI-native Markdown notes workbench
Exec="${escaped}/bin/pica-desktop" %F
Icon=pica
Terminal=false
Categories=Office;TextEditor;
MimeType=text/markdown;text/x-markdown;
DESKTOP
printf 'Installed Pica in %s\n' "${prefix}"
