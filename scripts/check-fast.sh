#!/usr/bin/env bash
# Fast (~10-15s) pre-push local shift-left gate: static architecture/hygiene guards +
# cross-platform chrome profile (Linux / macOS traffic-light / macOS fullscreen / Retina 2x)
# and concurrent Toast × Overlay Z-order/occlusion matrix.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo fmt --all -- --check
python3 -I scripts/check-file-budget.py
python3 -I scripts/check-architecture-purity.py
python3 -I scripts/check-workspace-dependencies.py
python3 -I scripts/check-dsm.py
python3 -I scripts/check-plugin-contract.py --check
python3 -I scripts/check-ui-invariants.py
python3 -I scripts/check_skill_version.py
python3 -I scripts/check_docs_parity.py
cargo test --locked -p pica-ui --lib cross_platform_profiles_and_concurrent_toast_overlay_collision_matrix
cargo test --locked -p pica-ui --lib planted_bug_toast_above_popover_caught_by_z_order_oracle
cargo test --locked -p pica-ui --lib full_ui_overlay_collision_matrix_enforces_single_layer
cargo test --locked -p pica-ui --lib self_test_succeeds_from_1mib_windows_sized_caller_stack
cargo test --locked -p pica-ui --lib text_free_svg_skips_system_font_lookup_while_text_svg_requests_fonts
