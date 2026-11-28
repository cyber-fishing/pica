#!/usr/bin/env bash
# Tests that run a real `git push` to local bare repositories. They are kept out
# of scripts/check.sh because some machines' security monitors kill or flag any
# `git push`; run this where pushing is allowed (e.g. CI) before merging changes
# to pica-git or the Git panel.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo test --locked --package pica-git --features push-tests
cargo test --locked --package pica-ui --features push-tests --test git_panel
