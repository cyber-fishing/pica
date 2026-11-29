#!/usr/bin/env bash
# Asserts the compile-time isolation invariants (docs/architecture.zh-CN.md
# §12, CONTRIBUTING.md §3, docs/adr/0001-ui-component-layer.zh-CN.md):
#
# - the headless core crates never have any GPUI crate (`gpui-pre`, the
#   `gpui-kit` / `gpui-component` / `gpui-base` component stack, ...) anywhere
#   in their dependency tree;
# - they never link a third-party Markdown parser: pica-markdown is the only
#   one (invariant 3). pica-ui links markdown-rs only because gpui-base depends
#   on it unconditionally; clippy.toml and
#   crates/pica-ui/tests/component_boundary.rs keep it unreachable from Pica
#   code.
set -euo pipefail
cd "$(dirname "$0")/.."

gpui_crates='^gpui(-[a-z0-9-]+)? v'
markdown_parsers='^(markdown|pulldown-cmark|comrak|markdown-it|cmark-gfm) v'

deps() {
  cargo tree --package "$1" --edges normal,build --prefix none
}

status=0

# Positive control: pica-ui does depend on GPUI. If the pattern stops
# matching it, the GPUI crates were renamed and every check below would pass
# vacuously.
if ! deps pica-ui | grep --quiet --extended-regexp "${gpui_crates}"; then
  echo "FAIL  the GPUI pattern no longer matches pica-ui's dependencies; update ${0}"
  status=1
fi

core_crates=(pica-buffer pica-markdown pica-editor pica-workspace pica-export pica-git pica-github pica-lark pica-mcp pica-ipc pica-settings pica-pdf pica-release pica-media pica-media-avf pica-cli)
for crate in "${core_crates[@]}"; do
  if [[ ! -d "crates/${crate}" ]]; then
    echo "skip  ${crate} (not created yet)"
    continue
  fi
  tree="$(deps "${crate}")"
  failed=0
  if grep --quiet --extended-regexp "${gpui_crates}" <<<"${tree}"; then
    echo "FAIL  ${crate} depends on GPUI: $(grep --extended-regexp "${gpui_crates}" <<<"${tree}" | sort -u | head -3 | tr '\n' ' ')"
    failed=1
  fi
  if grep --quiet --extended-regexp "${markdown_parsers}" <<<"${tree}"; then
    echo "FAIL  ${crate} links a second Markdown parser: $(grep --extended-regexp "${markdown_parsers}" <<<"${tree}" | sort -u | tr '\n' ' ')"
    failed=1
  fi
  if [[ "${failed}" -eq 0 ]]; then
    echo "ok    ${crate}"
  else
    status=1
  fi
done
exit "${status}"
