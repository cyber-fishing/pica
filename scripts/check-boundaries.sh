#!/usr/bin/env bash
# Verification entry point for the Cargo workspace dependency policy.
set -euo pipefail
exec python3 -I "$(dirname "$0")/check-workspace-dependencies.py" "$@"
