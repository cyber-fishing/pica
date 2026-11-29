#!/usr/bin/env bash
# Remove only Pica's installed entries; never notes, settings or the source tree.
set -euo pipefail
if (( $# > 1 )); then
  echo "usage: ./uninstall.sh [absolute-prefix]" >&2
  exit 2
fi
prefix="${1:-${HOME}/.local}"
case "${prefix}" in
  /*) ;;
  *) echo "the installation prefix must be absolute" >&2; exit 2 ;;
esac
rm -f "${prefix}/bin/pica-desktop" "${prefix}/bin/pica" \
  "${prefix}/share/applications/pica.desktop" \
  "${prefix}/share/icons/hicolor/scalable/apps/pica.svg"
rm -rf "${prefix}/share/pica/export-runtime"
printf 'Removed Pica entries from %s; notes and settings were left untouched.\n' "${prefix}"
