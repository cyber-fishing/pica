#!/usr/bin/env bash
# Unified local CI entrypoint for Linux workstations / servers.
# Runs as much of GitHub Actions CI locally as the host supports before pushing.
set -euo pipefail
cd "$(dirname "$0")/.."

TIER="pr"
MODE="run"
REQUIRE_WINDOWS=0
RUN_DOCS=0
FETCH_RUNTIME=0
TIMINGS=()

usage() {
  cat <<'EOF'
Usage: scripts/ci-local.sh [OPTIONS]

Options:
  --tier fast|pr|nightly|all   Verification tier to run (default: pr)
  --doctor                     Inspect local CI tools, native libs, and print install hints
  --windows                    Require Windows cross-check via cargo-xwin
  --docs                       Force VitePress docs site build
  --fetch-runtime              Allow downloading pinned Linux export-runtime for export checks
  -h, --help                   Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --doctor)
      MODE="doctor"
      shift
      ;;
    --tier)
      if [[ $# -lt 2 ]]; then
        echo "--tier requires one of: fast, pr, nightly, all" >&2
        exit 2
      fi
      TIER="$2"
      shift 2
      ;;
    --tier=*)
      TIER="${1#*=}"
      shift
      ;;
    --windows)
      REQUIRE_WINDOWS=1
      shift
      ;;
    --docs)
      RUN_DOCS=1
      shift
      ;;
    --fetch-runtime)
      FETCH_RUNTIME=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

case "$TIER" in
  fast|pr|nightly|all) ;;
  *)
    echo "invalid --tier '$TIER' (expected: fast, pr, nightly, all)" >&2
    exit 2
    ;;
esac

run_step() {
  local label="$1"
  shift
  local start end elapsed
  start="$(date +%s)"
  echo ""
  echo "==> ${label}"
  "$@"
  end="$(date +%s)"
  elapsed=$((end - start))
  TIMINGS+=("$(printf '%-44s %4ss' "$label" "$elapsed")")
}

print_summary() {
  if [[ ${#TIMINGS[@]} -eq 0 ]]; then
    return
  fi
  echo ""
  echo "=== Local CI Summary (tier: ${TIER}) ==="
  for row in "${TIMINGS[@]}"; do
    echo "  ${row}"
  done
}

xwin_cache_dir() {
  printf '%s\n' "${XDG_CACHE_HOME:-$HOME/.cache}/cargo-xwin"
}

configure_local_accelerators() {
  local active=()
  if [[ "${PICA_NO_MOLD:-0}" != "1" ]] \
    && command -v mold >/dev/null 2>&1 \
    && command -v clang >/dev/null 2>&1 \
    && [[ -z "${CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS:-}" ]]; then
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=clang
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold"
    active+=("mold")
  fi
  if [[ "${PICA_NO_SCCACHE:-0}" != "1" ]] \
    && command -v sccache >/dev/null 2>&1 \
    && [[ -z "${RUSTC_WRAPPER:-}" ]]; then
    sccache --start-server >/dev/null 2>&1 || true
    if ! sccache --show-stats 2>&1 | grep -q "no server responded"; then
      export RUSTC_WRAPPER
      RUSTC_WRAPPER="$(command -v sccache)"
      active+=("sccache")
    fi
  fi
  if command -v cargo-nextest >/dev/null 2>&1; then
    active+=("cargo-nextest")
  fi
  if command -v cargo-xwin >/dev/null 2>&1; then
    active+=("cargo-xwin")
  fi
  if [[ ${#active[@]} -gt 0 ]]; then
    local joined="${active[0]}"
    local item
    for item in "${active[@]:1}"; do
      joined+=" + ${item}"
    done
    echo "Accelerators: ${joined}"
  fi
}

run_doctor() {
  echo "=== Local CI Environment Doctor ==="
  echo "CPU cores: $(nproc 2>/dev/null || echo unknown)"
  if command -v free >/dev/null 2>&1; then
    free -h | awk 'NR==2 {print "Memory: " $2 " total, " $7 " available"}'
  fi
  echo "Rust: $(rustc --version 2>/dev/null || echo MISSING)"
  echo ""
  echo "--- Rust targets ---"
  if command -v rustup >/dev/null 2>&1; then
    rustup target list --installed | sed 's/^/  /'
  else
    echo "  rustup MISSING"
  fi
  echo ""
  echo "--- Tools ---"
  local missing_opt=()
  for tool in cargo-llvm-cov cargo-mutants cargo-nextest cargo-xwin sccache mold clang clang-cl ld.lld llvm-rc xvfb-run node npm python3 dpkg-deb; do
    if command -v "$tool" >/dev/null 2>&1; then
      printf "  %-18s OK (%s)\n" "$tool" "$(command -v "$tool")"
    elif [[ "$tool" == "clang-cl" ]] && command -v clang >/dev/null 2>&1; then
      printf "  %-18s AUTO-SHIM (via %s)\n" "$tool" "$(command -v clang)"
    else
      printf "  %-18s MISSING\n" "$tool"
      missing_opt+=("$tool")
    fi
  done
  echo ""
  echo "--- cargo-xwin cache ---"
  local xwin_cache
  xwin_cache="$(xwin_cache_dir)"
  if [[ -f "$xwin_cache/windows-msvc-sysroot/DONE" ]]; then
    echo "  $xwin_cache/windows-msvc-sysroot  OK (clang backend)"
  elif [[ -f "$xwin_cache/xwin/DONE" ]]; then
    echo "  $xwin_cache/xwin  OK (clang-cl backend)"
  else
    echo "  $xwin_cache  MISSING/INCOMPLETE (run: cargo xwin cache windows-msvc-sysroot)"
  fi
  echo ""
  echo "--- Linux native libs (CI parity) ---"
  local missing_libs=()
  if command -v dpkg-query >/dev/null 2>&1; then
    for pkg in \
      libfontconfig1-dev libfreetype6-dev libx11-dev libx11-xcb-dev \
      libxcb1-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
      libxcb-xkb-dev libxi-dev libxkbcommon-dev libxkbcommon-x11-dev \
      libxrandr-dev libwayland-dev libdbus-1-dev pkg-config dpkg-dev; do
      if dpkg-query -W -f='${Status}' "$pkg" 2>/dev/null | grep -q "install ok installed"; then
        printf "  %-26s OK\n" "$pkg"
      else
        printf "  %-26s MISSING\n" "$pkg"
        missing_libs+=("$pkg")
      fi
    done
  else
    echo "  (non-dpkg host; skipped apt check)"
  fi
  echo ""
  echo "--- Export runtime ---"
  if [[ -x "target/debug/export-runtime/bin/pandoc" && -x "target/debug/export-runtime/bin/typst" ]]; then
    echo "  target/debug/export-runtime  OK"
  else
    echo "  target/debug/export-runtime  MISSING (run with --fetch-runtime or python3 -I scripts/fetch-export-runtime.py x86_64-unknown-linux-gnu target/debug/export-runtime)"
  fi
  echo ""
  if [[ ${#missing_libs[@]} -gt 0 ]]; then
    echo "Install missing Linux libs:"
    echo "  sudo apt-get update && sudo apt-get install -y --no-install-recommends ${missing_libs[*]}"
  fi
  if [[ ${#missing_opt[@]} -gt 0 ]]; then
    echo "Optional speed/cross-check accelerators:"
    echo "  sudo apt-get install -y --no-install-recommends mold lld llvm"
    echo "  cargo install --locked cargo-nextest cargo-xwin sccache"
  fi
}

run_governance_scripts() {
  python3 -I -m unittest discover -s scripts -p 'test_*.py' -v
  bash scripts/test_install_macos.sh
}

run_windows_clippy_impl() {
  local xwin_cache backend shim_dir=""
  xwin_cache="$(xwin_cache_dir)"
  if [[ -n "${PICA_XWIN_COMPILER:-}" ]]; then
    backend="$PICA_XWIN_COMPILER"
  elif [[ -f "$xwin_cache/windows-msvc-sysroot/DONE" ]]; then
    backend="clang"
  elif [[ -f "$xwin_cache/xwin/DONE" ]]; then
    backend="clang-cl"
  elif ! command -v clang-cl >/dev/null 2>&1; then
    backend="clang"
  else
    backend="clang-cl"
  fi

  if [[ "$backend" == "clang-cl" ]] && ! command -v clang-cl >/dev/null 2>&1 && command -v clang >/dev/null 2>&1; then
    shim_dir="$(mktemp -d)"
    ln -s "$(command -v clang)" "${shim_dir}/clang-cl"
  fi
  (
    if [[ -n "$shim_dir" ]]; then
      trap 'rm -rf "$shim_dir"' EXIT
      export PATH="${shim_dir}:${PATH}"
    fi
    if command -v llvm-rc >/dev/null 2>&1; then
      local llvm_rc
      llvm_rc="$(command -v llvm-rc)"
      if [[ -z "${RC_PATH:-}" ]]; then
        export RC_PATH="$llvm_rc"
      fi
      if [[ -z "${RC:-}" ]]; then
        export RC="$llvm_rc"
      fi
    fi
    if [[ "$backend" == "clang" ]]; then
      cargo xwin clippy --locked --workspace --all-targets \
        --target x86_64-pc-windows-msvc --cross-compiler clang -- -D warnings
    else
      cargo xwin clippy --locked --workspace --all-targets \
        --target x86_64-pc-windows-msvc --xwin-arch x86_64 -- -D warnings
    fi
  )
}

run_windows_cross_check() {
  local xwin_cache
  xwin_cache="$(xwin_cache_dir)"
  if command -v cargo-xwin >/dev/null 2>&1; then
    if [[ "$REQUIRE_WINDOWS" -eq 0 ]] \
      && [[ ! -f "$xwin_cache/windows-msvc-sysroot/DONE" ]] \
      && [[ ! -f "$xwin_cache/xwin/DONE" ]]; then
      echo ""
      echo "==> Skipping Windows cross-check (cache not primed; run: cargo xwin cache windows-msvc-sysroot, or pass --windows)"
      return
    fi
    run_step "Windows cross-check (cargo-xwin clippy)" run_windows_clippy_impl
  elif [[ "$REQUIRE_WINDOWS" -eq 1 ]]; then
    echo "ERROR: --windows requested but cargo-xwin is not installed" >&2
    exit 1
  else
    echo ""
    echo "==> Skipping Windows cross-check (install cargo-xwin + lld + llvm to enable)"
  fi
}

run_docs_check() {
  local should_build="$RUN_DOCS"
  if [[ "$should_build" -eq 0 ]] && command -v git >/dev/null 2>&1; then
    if git diff --name-only HEAD 2>/dev/null | grep -q '^website/'; then
      should_build=1
    fi
  fi
  if [[ "$should_build" -eq 1 ]]; then
    if command -v npm >/dev/null 2>&1 && [[ -d website/node_modules ]]; then
      run_step "Docs site build (VitePress)" npm --prefix website run docs:build
    else
      echo "ERROR: website build requested but npm or website/node_modules is missing" >&2
      exit 1
    fi
  fi
}

run_linux_full_check() {
  if command -v cargo-nextest >/dev/null 2>&1; then
    run_step "fmt + clippy (workspace)" bash -euo pipefail -c '
      cargo fmt --all -- --check
      cargo clippy --locked --workspace --all-targets -- -D warnings
      cargo clippy --locked --package pica-ui --no-default-features --all-targets -- -D warnings
    '
    run_step "tests (workspace, nextest)" cargo nextest run --locked --workspace \
      --no-fail-fast --failure-output immediate-final --status-level fail --final-status-level fail
    run_step "tests (pica-ui --no-default-features)" cargo nextest run --locked --package pica-ui --no-default-features \
      --no-fail-fast --failure-output immediate-final --status-level fail --final-status-level fail
    run_step "doctests (workspace)" cargo test --locked --workspace --doc
    run_step "static architecture & state-graph guards" bash -euo pipefail -c '
      scripts/check-boundaries.sh
      python3 -I scripts/check-architecture-purity.py
      python3 -I scripts/check-plugin-contract.py --check
      python3 -I scripts/check-file-budget.py
      python3 -I scripts/check-dsm.py
      python3 -I scripts/check-ui-invariants.py
      python3 -I scripts/check_skill_version.py --cargo-check-cli
      python3 -I scripts/check_docs_parity.py
      cargo run --locked --quiet -p pica-cli --features dev-tools -- state-graph verify
    '
  else
    run_step "Full Linux verification (scripts/check.sh)" bash scripts/check.sh
  fi
}

run_nightly_checks() {
  run_step "Deep deterministic UI fuzz" bash -euo pipefail -c '
    PICA_FUZZ_SEEDS="${PICA_FUZZ_SEEDS:-120}" PICA_FUZZ_STEPS="${PICA_FUZZ_STEPS:-400}" \
      cargo test --locked -p pica-ui --lib interaction_audit_tests::fuzz_deep_nightly -- --ignored --nocapture
  '
  run_step "Multi-seed SCC state-graph monkey" bash -euo pipefail -c '
    for seed in 573001 573002 573003 573004; do
      PICA_MONKEY_SEED=$seed PICA_MONKEY_STEPS=600 \
        cargo test --locked -p pica-ui --features script-plugins --lib state_graph_monkey_tests::scc_monkey_stress_from_env -- --ignored --nocapture
    done
    PICA_UI_AUDIT_SEEDS=16 PICA_UI_AUDIT_STEPS=100 \
      cargo test --locked -p pica-ui --lib ui_full_audit_tests::model_based_stateful_ui_explorer_nightly -- --ignored --nocapture
  '
  if command -v cargo-llvm-cov >/dev/null 2>&1; then
    run_step "Tier-3 core coverage ratchet" bash -euo pipefail -c '
      env -u RUSTC_WRAPPER cargo llvm-cov --locked -p pica-workbench -p pica-sync -p pica-workspace -p pica-ipc \
        --json --output-path /tmp/pica-core-cov.json
      python3 -I scripts/check-coverage-ratchet.py --report /tmp/pica-core-cov.json
    '
  else
    echo "==> Skipping coverage ratchet (cargo-llvm-cov not installed)"
  fi
  if command -v cargo-mutants >/dev/null 2>&1; then
    run_step "State-graph mutation spot-check" bash -euo pipefail -c '
      cargo mutants --cargo-arg=--locked -p pica-sync --file crates/pica-sync/src/state_graph.rs --timeout 60
      cargo mutants --cargo-arg=--locked -p pica-workbench --file crates/pica-workbench/src/state_graph/write_gate.rs --timeout 60
    '
  else
    echo "==> Skipping mutation spot-check (cargo-mutants not installed)"
  fi
  if [[ ! -x "target/debug/export-runtime/bin/typst" && "$FETCH_RUNTIME" -eq 1 ]]; then
    run_step "Fetch Linux export-runtime" \
      python3 -I scripts/fetch-export-runtime.py x86_64-unknown-linux-gnu target/debug/export-runtime
  fi
  if [[ -x "target/debug/export-runtime/bin/typst" ]]; then
    run_step "Kitchen-sink PDF/HTML/Typst export check" bash -euo pipefail -c '
      cargo build --locked --package pica-cli
      rm -rf /tmp/pica-export-visuals
      mkdir -p /tmp/pica-export-visuals/stage /tmp/pica-export-visuals/pages
      cp export-runtime/acceptance/pic.png /tmp/pica-export-visuals/stage/
      cp export-runtime/acceptance/fixture.md /tmp/pica-export-visuals/stage/
      ./target/debug/pica export /tmp/pica-export-visuals/stage/fixture.md --to pdf -o /tmp/pica-export-visuals/fixture.pdf
      ./target/debug/pica export /tmp/pica-export-visuals/stage/fixture.md --to html --standalone -o /tmp/pica-export-visuals/fixture.html
      ./target/debug/pica export /tmp/pica-export-visuals/stage/fixture.md --to typst --standalone -o /tmp/pica-export-visuals/stage/fixture.typ
      HTTPS_PROXY=http://127.0.0.1:9 ALL_PROXY=http://127.0.0.1:9 \
        target/debug/export-runtime/bin/typst compile \
          --format=png --ppi=144 \
          --root /tmp/pica-export-visuals/stage \
          --font-path target/debug/export-runtime/fonts \
          --ignore-system-fonts \
          /tmp/pica-export-visuals/stage/fixture.typ \
          /tmp/pica-export-visuals/pages/page-{p}.png
    '
  else
    echo "==> Skipping export visual check (pass --fetch-runtime to download target/debug/export-runtime)"
  fi
}

if [[ "$MODE" == "doctor" ]]; then
  run_doctor
  exit 0
fi

trap print_summary EXIT
configure_local_accelerators

case "$TIER" in
  fast)
    run_step "Fast shift-left gate (scripts/check-fast.sh)" bash scripts/check-fast.sh
    run_step "Script unit tests" run_governance_scripts
    ;;
  pr)
    run_step "Script unit tests" run_governance_scripts
    run_linux_full_check
    run_windows_cross_check
    run_docs_check
    ;;
  nightly)
    run_nightly_checks
    ;;
  all)
    run_step "Script unit tests" run_governance_scripts
    run_linux_full_check
    run_windows_cross_check
    run_docs_check
    run_nightly_checks
    ;;
esac
