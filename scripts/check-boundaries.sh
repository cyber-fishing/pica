#!/usr/bin/env bash
# Asserts the compile-time isolation invariant: the headless core crates must
# never have `gpui` anywhere in their dependency tree
# (docs/architecture.zh-CN.md §12, CONTRIBUTING.md §3).
set -euo pipefail
cd "$(dirname "$0")/.."

core_crates=(pica-buffer pica-markdown pica-editor pica-workspace pica-export pica-mcp pica-ipc pica-settings pica-cli)
status=0
for crate in "${core_crates[@]}"; do
  if [[ ! -d "crates/${crate}" ]]; then
    echo "skip  ${crate} (not created yet)"
    continue
  fi
  if cargo tree --package "${crate}" --edges normal,build --prefix none | grep --quiet '^gpui '; then
    echo "FAIL  ${crate} depends on gpui"
    status=1
  else
    echo "ok    ${crate}"
  fi
done
exit "${status}"
