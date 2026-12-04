#!/usr/bin/env bash
# Issue #295 path measurement: find note -> edit -> review -> return.
# Usage: ui_acceptance.sh [OUT_CSV] [default|compact|zoomed]
#   (default: path.csv in a new pica-ui-acceptance-out.* directory under $TMPDIR)
# Generates the synthetic samples, builds the release rendering harness first
# (--no-run), then runs it once per sample group (one discarded warm-up round,
# then three measured rounds), sampling `uptime` right before and right after
# each group. Writes the per-round CSV (with each group's load), OUT_CSV.meta
# (build, machine), OUT_CSV.log (raw harness output) and prints a Markdown
# summary that marks groups whose 1-minute load exceeded 0.5 x CPU count.
# PICA_UI_ACCEPTANCE_CHECKS=off runs the same path without desktop diagnostics.
set -euo pipefail

ROOT="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
if [[ $# -ge 1 ]]; then
    OUT="$1"
else
    OUT="$(mktemp -d "${TMPDIR:-/tmp}/pica-ui-acceptance-out.XXXXXX")/path.csv"
fi
CASES=(small tree long)
LAYOUT="${2:-default}"
case "$LAYOUT" in
    default|compact|zoomed) ;;
    *) echo "unknown layout: $LAYOUT (expected default, compact, or zoomed)" >&2; exit 2 ;;
esac
WORK="$(mktemp -d "${TMPDIR:-/tmp}/pica-ui-acceptance.XXXXXX")"
trap 'rm -rf -- "$WORK"' EXIT

machine() {
    if [[ "$(uname -s)" == Darwin ]]; then
        echo "$(sysctl -n machdep.cpu.brand_string), $(($(sysctl -n hw.memsize) / 1073741824)) GiB, macOS $(sw_vers -productVersion)"
    else
        echo "$(uname -srm)"
    fi
}

ncpu() {
    if [[ "$(uname -s)" == Darwin ]]; then sysctl -n hw.ncpu; else nproc; fi
}

python3 -I "$ROOT/scripts/ui_acceptance_samples.py" "$WORK/samples"
cargo test --manifest-path "$ROOT/Cargo.toml" --locked --release -p pica-ui --test rendering \
    --no-run --message-format=json >"$WORK/build.json"
BIN="$(python3 -I "$ROOT/scripts/ui_acceptance_groups.py" executable "$WORK/build.json")"
NCPU="$(ncpu)"
{
    echo "build=$(git -C "$ROOT" rev-parse --short HEAD)$(git -C "$ROOT" diff --quiet HEAD || echo '+dirty')"
    echo "machine=$(machine)"
    echo "ncpu=$NCPU"
    echo "rustc=$(rustc --version)"
    echo "settings=$LAYOUT checks=${PICA_UI_ACCEPTANCE_CHECKS:-on} headless-renderer TestDispatcher"
    echo "date=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
} >"$OUT.meta"
cat "$OUT.meta" >&2

: >"$OUT.log"
for case in "${CASES[@]}"; do
    echo "UI295_LOAD,$case,before,$(uptime)" >>"$OUT.log"
    (cd "$ROOT/crates/pica-ui" && PICA_UI_ACCEPTANCE_PATH="$WORK/samples" \
        PICA_UI_ACCEPTANCE_CASES="$case" PICA_UI_ACCEPTANCE_LAYOUT="$LAYOUT" "$BIN") >>"$OUT.log" 2>&1
    echo "UI295_LOAD,$case,after,$(uptime)" >>"$OUT.log"
done
python3 -I "$ROOT/scripts/ui_acceptance_groups.py" merge "$OUT.log" "$NCPU" >"$OUT"
echo "wrote $OUT" >&2
awk -F, '/^UI393_INPUT_HEADER,/ && !header++ || /^UI393_INPUT,/ { sub(/^[^,]+,/, ""); print }' \
    "$OUT.log" >"$OUT.input.csv"
python3 -I "$ROOT/scripts/ui_acceptance_summary.py" "$OUT"
