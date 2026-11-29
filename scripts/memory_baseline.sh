#!/usr/bin/env bash
# Independent-process issue #129 baseline. UI sampling is opt-in because it
# links the full GPUI test host; it still uses the deterministic test shaper.
set -euo pipefail

ROOT="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
CARGO="${CARGO:-cargo}"
TARGET_DIR="${CARGO_TARGET_DIR:-${ROOT}/target}"
MANIFEST="${ROOT}/Cargo.toml"

# A baseline worktree can be invoked from any current directory. Never let
# Cargo silently select the caller's checkout instead of ROOT.
"$CARGO" build --manifest-path "$MANIFEST" --release -p pica-editor --example memory_baseline
BASELINE="${TARGET_DIR}/release/examples/memory_baseline"
"$BASELINE" all

if [[ "${PICA_MEMORY_UI:-0}" == "1" ]]; then
    "$CARGO" test --manifest-path "$MANIFEST" --release -p pica-ui --test memory_baseline --no-run
    WORK="$(mktemp -d "${TMPDIR:-/tmp}/pica-memory-baseline.XXXXXX")"
    trap 'rm -rf -- "$WORK"' EXIT
    for CASE in rich_10_mib 500_tables 50_nested_containers dense_cjk_emoji single_block_edits; do
        CASE_DIR="${WORK}/${CASE}"
        mkdir "$CASE_DIR"
        FIXTURE="${CASE_DIR}/${CASE}.md"
        "$BASELINE" fixture "$CASE" "$FIXTURE"
        PICA_MEMORY_BASELINE_FILE="$FIXTURE" "$CARGO" test \
            --manifest-path "$MANIFEST" --release -p pica-ui --test memory_baseline -- \
            --ignored --exact gpui_first_frame_memory --nocapture --test-threads=1
    done
fi
