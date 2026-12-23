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
mkdir -p "$prefix"
prefix="$(cd "$prefix" && pwd -P)"
if [[ "$prefix" == "$(cd "$source_dir" && pwd -P)" ]]; then
  echo "choose a destination outside the extracted package" >&2
  exit 2
fi
# Serialise installs into the same prefix without leaving a lock file.
exec 9<"$prefix"
flock -n 9 || { echo "another installation is in progress" >&2; exit 1; }
staging="$(mktemp -d "$prefix/.pica-install.XXXXXXXX")"
payload="$staging/new"
previous="$staging/previous"
entries=(share/pica/export-runtime share/icons/hicolor/scalable/apps/pica.svg
  share/applications/pica.desktop bin/pica bin/pica-desktop)
attempted=()
finish_install() {
  local result=$? entry failed=0
  trap - EXIT HUP INT TERM
  set +e
  if (( result != 0 )); then
    for entry in "${attempted[@]}"; do
      # Only move a new entry back if it left the staging area.
      if [[ ! -e "$payload/$entry" ]]; then
        mv -T "$prefix/$entry" "$payload/$entry" || failed=1
      fi
      if [[ -e "$previous/$entry" || -L "$previous/$entry" ]]; then
        mv -T "$previous/$entry" "$prefix/$entry" || failed=1
      fi
    done
  fi
  if (( failed )); then
    echo "could not complete rollback, retained backup in $previous" >&2
  else
    rm -rf "$staging"
  fi
  exit "$result"
}
trap finish_install EXIT
trap 'exit 1' HUP INT TERM
# Finish every copy before touching an existing installation.
for entry in "${entries[@]}"; do
  mkdir -p "$payload/${entry%/*}" "$previous/${entry%/*}" "$prefix/${entry%/*}"
done
install -m755 "$source_dir/bin/pica-desktop" "$payload/bin/pica-desktop"
if [[ -L "$source_dir/bin/pica" ]]; then
  cp -P "$source_dir/bin/pica" "$payload/bin/pica"
else
  install -m755 "$source_dir/bin/pica" "$payload/bin/pica"
fi
install -m644 "$source_dir/share/icons/hicolor/scalable/apps/pica.svg" \
  "$payload/share/icons/hicolor/scalable/apps/pica.svg"
cp -R "$source_dir/share/pica/export-runtime" "$payload/share/pica/export-runtime"
# Desktop Entry quoting, not shell evaluation: escape the four special characters.
escaped="${prefix//\\/\\\\}"
escaped="${escaped//\"/\\\"}"
escaped="${escaped//\`/\\\`}"
escaped="${escaped//\$/\\\$}"
cat > "$payload/share/applications/pica.desktop" <<DESKTOP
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
for entry in "${entries[@]}"; do
  if [[ -d "$prefix/$entry" && "$entry" != share/pica/export-runtime ]]; then
    echo "refusing to replace directory $prefix/$entry" >&2
    exit 1
  fi
  attempted+=("$entry")
  if [[ -e "$prefix/$entry" || -L "$prefix/$entry" ]]; then
    mv -T "$prefix/$entry" "$previous/$entry"
  fi
  mv -T "$payload/$entry" "$prefix/$entry"
done
printf 'Installed Pica in %s\n' "${prefix}"
