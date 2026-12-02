#!/usr/bin/env bash
# Issue #295 path measurement: find note -> edit -> review -> return.
# Usage: ui_acceptance.sh [OUT_CSV]   (default: ui-acceptance-path.csv in the cwd)
# Generates the synthetic samples, runs the release rendering harness (one
# discarded warm-up round, then three measured rounds per sample), writes the
# per-round CSV, OUT_CSV.meta (build, machine, load), OUT_CSV.log (raw harness
# output) and prints a Markdown summary.
set -euo pipefail

ROOT="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
OUT="${1:-ui-acceptance-path.csv}"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/pica-ui-acceptance.XXXXXX")"
trap 'rm -rf -- "$WORK"' EXIT

machine() {
    if [[ "$(uname -s)" == Darwin ]]; then
        echo "$(sysctl -n machdep.cpu.brand_string), $(($(sysctl -n hw.memsize) / 1073741824)) GiB, macOS $(sw_vers -productVersion)"
    else
        echo "$(uname -srm)"
    fi
}

python3 -I "$ROOT/scripts/ui_acceptance_samples.py" "$WORK/samples"
{
    echo "build=$(git -C "$ROOT" rev-parse --short HEAD)$(git -C "$ROOT" diff --quiet HEAD || echo '+dirty')"
    echo "machine=$(machine)"
    echo "rustc=$(rustc --version)"
    echo "settings=1200x800 light zh-CN zoom-reset headless-renderer"
    echo "date=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "load=$(uptime | sed "s/.*load averages*: //")"
} >"$OUT.meta"
cat "$OUT.meta" >&2
LOAD1="$(uptime | sed 's/.*load averages*: //' | awk '{gsub(",", ""); print $1}')"
if awk -v load="$LOAD1" 'BEGIN { exit !(load > 12) }'; then
    echo "warning: 1-min load $LOAD1 > 12; record these numbers as 高负载下测得，需重测" >&2
fi
PICA_UI_ACCEPTANCE_PATH="$WORK/samples" cargo test --manifest-path "$ROOT/Cargo.toml" \
    --release -p pica-ui --test rendering -- --nocapture 2>&1 \
    | tee "$OUT.log" \
    | sed -n 's/^UI295_PATH_HEADER,//p;s/^UI295_PATH,//p' >"$OUT"
echo "wrote $OUT" >&2
python3 -I "$ROOT/scripts/ui_acceptance_summary.py" "$OUT"
