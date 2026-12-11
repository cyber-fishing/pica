#!/usr/bin/env bash
# Independent-process issue #129 headless editor memory baseline.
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
