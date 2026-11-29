#!/usr/bin/env bash
# Verification entry point for the Cargo dependency policy (ADR 0009).
set -euo pipefail
exec python3 -I "$(dirname "$0")/check-workspace-dependencies.py" "$@"
