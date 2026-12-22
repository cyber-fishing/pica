#!/usr/bin/env bash
# Automated offline verification tests for scripts/install-macos.sh.
# Runs on Linux and macOS without touching the network or /Applications.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SCRIPT="${ROOT}/scripts/install-macos.sh"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/test-install-macos.XXXXXX")"
trap 'rm -rf "${TMP}"' EXIT

chmod +x "${SCRIPT}"

# 1. Syntax check + help output.
bash -n "${SCRIPT}"
"${SCRIPT}" --help | grep -Fq "Pica zero-cost macOS installer"

# 2. Rejects non-Darwin OS cleanly.
if PICA_INSTALL_OS=Linux bash "${SCRIPT}" --dry-run >/dev/null 2>&1; then
  echo "expected non-Darwin OS to fail" >&2
  exit 1
fi

# 3. Rejects malformed version tag.
if PICA_INSTALL_OS=Darwin PICA_INSTALL_ARCH=arm64 bash "${SCRIPT}" --version "1.0.4" --dry-run >/dev/null 2>&1; then
  echo "expected malformed version tag without v prefix to fail" >&2
  exit 1
fi

# 4. Prepare local mock fixtures and stub curl/hdiutil/ditto/codesign/xattr.
FAKE_BIN="${TMP}/bin"
FIXTURES="${TMP}/fixtures"
APP_DIR="${TMP}/Applications"
BIN_DIR="${TMP}/localbin"
mkdir -p "${FAKE_BIN}" "${FIXTURES}" "${APP_DIR}" "${BIN_DIR}"

printf 'mock-dmg-payload-v1.0.4\n' > "${FIXTURES}/Pica-1.0.4-arm64.dmg"
DMG_SHA="$(python3 -I -c 'import hashlib,sys; print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' "${FIXTURES}/Pica-1.0.4-arm64.dmg")"
printf '%s  Pica-1.0.4-arm64.dmg\n' "${DMG_SHA}" > "${FIXTURES}/Pica-1.0.4-arm64.dmg.sha256"

cat > "${FIXTURES}/release.json" <<EOF
{
  "tag_name": "v1.0.4",
  "draft": false,
  "prerelease": false,
  "assets": [
    {
      "name": "Pica-1.0.4-arm64.dmg",
      "digest": "sha256:${DMG_SHA}",
      "browser_download_url": "https://github.com/cyber-fishing/pica/releases/download/v1.0.4/Pica-1.0.4-arm64.dmg"
    },
    {
      "name": "Pica-1.0.4-arm64.dmg.sha256",
      "browser_download_url": "https://github.com/cyber-fishing/pica/releases/download/v1.0.4/Pica-1.0.4-arm64.dmg.sha256"
    }
  ]
}
EOF

cat > "${FAKE_BIN}/curl" <<EOF
#!/usr/bin/env bash
set -euo pipefail
out=""
url=""
while [[ \$# -gt 0 ]]; do
  case "\$1" in
    -o) out="\$2"; shift 2 ;;
    -H|--proto|--retry|--max-time) shift 2 ;;
    -*) shift ;;
    *) url="\$1"; shift ;;
  esac
done
case "\${url}" in
  */releases/latest|*/releases/tags/v1.0.4)
    cp "${FIXTURES}/release.json" "\${out}"
    ;;
  */Pica-1.0.4-arm64.dmg)
    cp "${FIXTURES}/Pica-1.0.4-arm64.dmg" "\${out}"
    ;;
  */Pica-1.0.4-arm64.dmg.sha256)
    cp "${FIXTURES}/Pica-1.0.4-arm64.dmg.sha256" "\${out}"
    ;;
  *)
    echo "unexpected curl url: \${url}" >&2
    exit 22
    ;;
esac
EOF

cat > "${FAKE_BIN}/hdiutil" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
cmd="$1"; shift
if [[ "${cmd}" == "attach" ]]; then
  mp=""
  while [[ $# -gt 0 ]]; do
    if [[ "$1" == "-mountpoint" ]]; then mp="$2"; shift 2; else shift; fi
  done
  mkdir -p "${mp}/Pica.app/Contents/MacOS"
  cat > "${mp}/Pica.app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleShortVersionString</key><string>1.0.4</string>
</dict></plist>
PLIST
  printf '#!/bin/sh\necho "pica 1.0.4"\n' > "${mp}/Pica.app/Contents/MacOS/pica"
  chmod +x "${mp}/Pica.app/Contents/MacOS/pica"
fi
EOF

cat > "${FAKE_BIN}/ditto" <<'EOF'
#!/usr/bin/env bash
cp -R "$1" "$2"
EOF

cat > "${FAKE_BIN}/codesign" <<'EOF'
#!/usr/bin/env bash
exit 0
EOF

cat > "${FAKE_BIN}/xattr" <<'EOF'
#!/usr/bin/env bash
exit 0
EOF

chmod +x "${FAKE_BIN}"/*

# 5. Dry-run resolves metadata without touching APP_DIR.
DRY_OUT="$(PATH="${FAKE_BIN}:${PATH}" PICA_INSTALL_OS=Darwin PICA_INSTALL_ARCH=arm64 PICA_INSTALL_SKIP_RUNNING_CHECK=1 \
  bash "${SCRIPT}" --app-dir "${APP_DIR}" --bin-dir "${BIN_DIR}" --dry-run)"
grep -Fq "Pica v1.0.4 (v1.0.4, arm64)" <<< "${DRY_OUT}"
[[ ! -e "${APP_DIR}/Pica.app" ]]

# 6. Full fresh install verifies SHA-256, installs Pica.app, and links pica CLI.
PATH="${FAKE_BIN}:${PATH}" PICA_INSTALL_OS=Darwin PICA_INSTALL_ARCH=arm64 PICA_INSTALL_SKIP_RUNNING_CHECK=1 \
  bash "${SCRIPT}" --app-dir "${APP_DIR}" --bin-dir "${BIN_DIR}"
[[ -x "${APP_DIR}/Pica.app/Contents/MacOS/pica" ]]
[[ -L "${BIN_DIR}/pica" ]]
[[ "$(readlink "${BIN_DIR}/pica")" == "${APP_DIR}/Pica.app/Contents/MacOS/pica" ]]

# 7. Second run detects already-installed version and exits cleanly without redownloading.
SECOND_OUT="$(PATH="${FAKE_BIN}:${PATH}" PICA_INSTALL_OS=Darwin PICA_INSTALL_ARCH=arm64 PICA_INSTALL_SKIP_RUNNING_CHECK=1 \
  bash "${SCRIPT}" --app-dir "${APP_DIR}" --bin-dir "${BIN_DIR}")"
grep -Fq "already installed" <<< "${SECOND_OUT}"

# 8. Corrupted DMG fails SHA-256 check and preserves existing installed app.
printf 'tampered-payload\n' > "${FIXTURES}/Pica-1.0.4-arm64.dmg"
if PATH="${FAKE_BIN}:${PATH}" PICA_INSTALL_OS=Darwin PICA_INSTALL_ARCH=arm64 PICA_INSTALL_SKIP_RUNNING_CHECK=1 \
  bash "${SCRIPT}" --app-dir "${APP_DIR}" --bin-dir "${BIN_DIR}" --force >/dev/null 2>&1; then
  echo "expected tampered DMG to fail SHA-256 verification" >&2
  exit 1
fi
[[ -x "${APP_DIR}/Pica.app/Contents/MacOS/pica" ]]

# 9. Uninstall removes app and managed CLI symlink cleanly.
PATH="${FAKE_BIN}:${PATH}" PICA_INSTALL_OS=Darwin PICA_INSTALL_ARCH=arm64 \
  bash "${SCRIPT}" --app-dir "${APP_DIR}" --bin-dir "${BIN_DIR}" --uninstall
[[ ! -e "${APP_DIR}/Pica.app" ]]
[[ ! -e "${BIN_DIR}/pica" ]]

echo "ok    install-macos.sh tests passed"
