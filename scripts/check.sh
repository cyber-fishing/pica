#!/usr/bin/env bash
# The full verification gate. Every step must pass before a change is merged.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --package pica-ui --no-default-features --all-targets -- -D warnings
cargo test --locked --workspace
cargo test --locked --package pica-ui --no-default-features
scripts/check-boundaries.sh
python3 -I scripts/check-architecture-purity.py
python3 -I scripts/check-plugin-contract.py --check
python3 -I scripts/check-file-budget.py
python3 -I scripts/check-dsm.py
python3 -I scripts/check-ui-invariants.py
python3 -I scripts/check_skill_version.py --cargo-check-cli
python3 -I scripts/check_docs_parity.py
cargo run --locked --quiet -p pica-cli --features dev-tools -- state-graph verify
