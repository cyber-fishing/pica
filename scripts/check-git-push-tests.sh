#!/usr/bin/env bash
# The one test binary that runs a real `git push` to local bare repositories
# (pica-git's real_push: the pre-push hook and a publish). It is kept out of
# scripts/check.sh because some machines' security monitors kill or flag any
# `git push`; run this where pushing is allowed (e.g. CI) before merging changes
# to Pica's push path.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo test --locked --package pica-git --features push-tests --test real_push
cargo test --locked --package pica-cli --features push-tests --test publish_site
