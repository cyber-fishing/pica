#!/usr/bin/env bash
# Wrap the exact tested portable payload in a Debian package.
set -euo pipefail
umask 022
src="$(realpath "$1")"
version="$2"
dest="$(realpath -m "$3")"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && "$(dpkg --print-architecture)" == amd64 ]]
if [[ -e "$dest" || -L "$dest" || -e "$dest.sha256" ]]; then
  echo "refusing to replace $dest or its checksum" >&2
  exit 1
fi
tmp="$(mktemp -d "$(dirname "$dest")/.deb.XXXXXXXX")"
trap 'rm -rf "$tmp"' EXIT
pkg="$tmp/package"
mkdir -p "$tmp/debian" "$pkg/DEBIAN" "$pkg/usr/lib/pica/share" "$pkg/usr/bin" \
  "$pkg/usr/share/doc/pica-desktop" "$pkg/usr/share/applications"
cp -RP "$src/bin" "$pkg/usr/lib/pica/bin"
cp -R "$src/share/pica" "$pkg/usr/lib/pica/share/"
printf 'deb\n' > "$pkg/usr/lib/pica/bin/pica-installed"
for exe in pica pica-desktop; do
  ln -s "../lib/pica/bin/$exe" "$pkg/usr/bin/$exe"
done
cp -R "$src/share/icons" "$pkg/usr/share/"
cp "$src/share/applications/pica.desktop" "$pkg/usr/share/applications/"
cp "$src/RELEASE.md" "$pkg/usr/share/doc/pica-desktop/"
cp "$src/LICENSE" "$pkg/usr/share/doc/pica-desktop/copyright"

# Resolve the minimum libc and linked library versions on the build host.
cat > "$tmp/debian/control" <<'CONTROL'
Source: pica-desktop
Section: editors
Priority: optional
Maintainer: Pica maintainers <cyber-fishing@users.noreply.github.com>

Package: pica-desktop
Architecture: amd64
Description: Pica Markdown workbench
CONTROL
shlib_targets=(-epackage/usr/lib/pica/bin/pica-desktop)
if [[ ! -L "$pkg/usr/lib/pica/bin/pica" ]]; then
  shlib_targets+=(-epackage/usr/lib/pica/bin/pica)
fi
deps="$(cd "$tmp" && dpkg-shlibdeps -O "${shlib_targets[@]}" | sed -n 's/^shlibs:Depends=//p')"
test -n "$deps"
cat > "$pkg/DEBIAN/control" <<CONTROL
Package: pica-desktop
Version: $version
Architecture: amd64
Section: editors
Priority: optional
Maintainer: Pica maintainers <cyber-fishing@users.noreply.github.com>
Homepage: https://github.com/cyber-fishing/pica
Installed-Size: $(du -sk "$pkg/usr" | cut -f1)
Depends: $deps, libx11-6, libx11-xcb1, libxcb1, libxkbcommon0, libxkbcommon-x11-0, libfontconfig1, libwayland-client0, libvulkan1
Recommends: xdg-utils, xdg-desktop-portal, fonts-noto-cjk
Description: Pica desktop Markdown workbench
 Native Markdown editor, command-line tools and offline export runtime.
CONTROL
# Package modes must be independent of the builder's umask and UID.
find "$pkg" -type d -exec chmod 0755 {} +
find "$pkg" -type f -exec chmod 0644 {} +
chmod 0755 "$pkg"/usr/lib/pica/bin/pica-desktop "$pkg"/usr/lib/pica/share/pica/export-runtime/bin/*
if [[ ! -L "$pkg/usr/lib/pica/bin/pica" ]]; then
  chmod 0755 "$pkg/usr/lib/pica/bin/pica"
fi
dpkg-deb --root-owner-group -Zxz -z4 --build "$pkg" "$tmp/Pica.deb"
ln "$tmp/Pica.deb" "$dest"
