#!/usr/bin/env bash
# Real-artifact acceptance of an installed export runtime (macOS).
#
#   scripts/accept-export-runtime.sh <export-runtime-dir>
#
# Runs the bundled Pandoc and Typst only, with an empty environment (no PATH,
# no PANDOC, a private HOME) and a dead HTTPS proxy so any attempted download
# fails, over export-runtime/acceptance/fixture.md (CJK, emoji, math, table,
# code, footnote, image, CRLF). Checks: --version equals runtime.toml, HTML /
# DOCX / EPUB / PDF are produced, the PDF has pages, embedded fonts and the
# expected extractable text, and an `@preview` import is refused.
#
# The AST here comes from Pandoc's own Markdown reader as a stand-in for Pica's
# `pica-markdown` JSON AST; the argv of the two PDF stages is the one the app
# uses. Re-run through `pica export` once the pipeline is integrated.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
runtime="$(cd "${1:?usage: accept-export-runtime.sh <export-runtime-dir>}" && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/pica-accept.XXXXXX")"
trap 'rm -rf "${work}"' EXIT
mkdir -p "${work}/home" "${work}/pkg" "${work}/cache" "${work}/stage" "${work}/out"

pandoc="${runtime}/bin/pandoc"
typst="${runtime}/bin/typst"
clean() { env -i HOME="${work}/home" TMPDIR="${work}" "$@"; }
offline() { clean HTTPS_PROXY=http://127.0.0.1:9 ALL_PROXY=http://127.0.0.1:9 \
  TYPST_PACKAGE_PATH="${work}/pkg" TYPST_PACKAGE_CACHE_PATH="${work}/cache" "$@"; }

expect_version() { # <name> <binary> <toml table>
  local want got
  want="$(awk -v t="[$3]" '$0==t{f=1;next} /^\[/{f=0} f&&$1=="version"{gsub(/"/,"",$3);print $3}' "${runtime}/runtime.toml")"
  got="$(clean "$2" --version | head -1 | awk '{print $2}')"
  [[ "${got}" == "${want}" ]] || { echo "FAIL ${1}: runtime.toml ${want}, binary ${got}" >&2; exit 1; }
  echo "ok   ${1} ${got}"
}
expect_version pandoc "${pandoc}" pandoc
expect_version typst "${typst}" typst

cp "${here}/export-runtime/acceptance/pic.png" "${work}/stage/"
clean "${pandoc}" --from=markdown --to=json -o "${work}/doc.json" "${here}/export-runtime/acceptance/fixture.md"
common=(--from=json --standalone --data-dir="${runtime}/pandoc-data" --resource-path="${work}/stage" --metadata=title=Acceptance)
clean "${pandoc}" "${common[@]}" --to=html --embed-resources -o "${work}/out/a.html" "${work}/doc.json"
clean "${pandoc}" "${common[@]}" --to=docx -o "${work}/out/a.docx" "${work}/doc.json"
clean "${pandoc}" "${common[@]}" --to=epub -o "${work}/out/a.epub" "${work}/doc.json"
clean "${pandoc}" "${common[@]}" --to=typst -V lang=zh-CN -o "${work}/stage/doc.typ" "${work}/doc.json"
offline "${typst}" compile --root "${work}/stage" --font-path "${runtime}/fonts" \
  --ignore-system-fonts "${work}/stage/doc.typ" "${work}/out/a.pdf"
for f in html docx epub pdf; do
  [[ -s "${work}/out/a.${f}" ]] || { echo "FAIL ${f}: empty output" >&2; exit 1; }
  echo "ok   ${f} $(stat -f %z "${work}/out/a.${f}") bytes"
done
grep -q "data:image/png" "${work}/out/a.html" || { echo "FAIL html lacks the embedded image" >&2; exit 1; }
[[ "$(unzip -Z1 "${work}/out/a.docx")" == *word/media/* ]] || { echo "FAIL docx lacks the image" >&2; exit 1; }
[[ "$(unzip -Z1 "${work}/out/a.epub")" == *EPUB/media/* ]] || { echo "FAIL epub lacks the image" >&2; exit 1; }
python3 -I "${here}/scripts/inspect-pdf.py" "${work}/out/a.pdf" \
  --expect 导出验收 --expect 脚注内容 --expect "fn main" --expect 粗体

printf '#import "@preview/cetz:0.3.0": canvas\n' > "${work}/stage/bad.typ"
if offline "${typst}" compile --root "${work}/stage" --font-path "${runtime}/fonts" \
  --ignore-system-fonts "${work}/stage/bad.typ" "${work}/out/bad.pdf" 2>/dev/null; then
  echo "FAIL @preview import was not refused" >&2; exit 1
fi
echo "ok   @preview refused offline"
