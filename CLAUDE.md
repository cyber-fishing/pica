# CLAUDE.md

This file provides up-to-date guidance for AI coding assistants working in this repository.

## Project overview

Pica is a native, local-first Markdown knowledge workbench built in Rust on **Rune** (`crates/pica-ui` + `apps/pica-desktop`; strictly zero Electron, Tauri, WebView, or GPUI). It combines:

- A **Buffer-First** core: immutable Copy-on-Write `Rope` (`pica-buffer`), a single lossless incremental Green/Red CST (`pica-markdown`), and shared `DocumentSession` / per-pane `PaneState` (`pica-editor`).
- A pure local folder workspace (`pica-workspace`) with a unified hidden media vault (`.pica-assets/{images,audio,video}/` + `ledger.json`), atomic saves, and embedded content-addressed backup/sync (`pica-sync`, replacing the old user-facing Git panel).
- A UI-framework-free application state core (`pica-workbench`) owning tabs, splits, navigation history, Task Registry with explicit `TaskActor` provenance, 6 official plugins, i18n (`locales/ui.yml`), and action metadata.
- A **Rune GPU desktop workbench** (`pica-ui` + `pica-desktop`) featuring a compact keyboard-first Launcher (`560×500`, Quick Note Inbox, Recent Workspaces, Single-File mode), 3-mode viewing (`源码 | 实时预览 | 只读`), `DocumentStyleSheet` anti-overlap layout engine + Style Studio, `El::virtual_rows` virtualization, async rich islands (RaTeX math, `rune-mermaid`, local media/SVG, `rune-highlights`, 2D tables, `hayro` PDF), and a 3-tier granularity notification & compact Task Center hierarchy.
- A **CLI-First control plane** (`pica-cli` → `pica-ipc` local Unix socket → desktop `LiveWorkspace`, with automatic headless CST fallback and `skills/pica/SKILL.md`), defaulting to `inline-review` mode so agent edits stay in live memory with inline Keep/Revert controls until accepted.

## Source of truth documentation

Design docs live in `docs/` (Chinese-first) and are normative. Read the relevant docs before designing or modifying any crate:

- `docs/README.md` — Architecture index, 20-crate diagram, non-negotiable invariants, and reading order.
- `docs/core-contract.zh-CN.md` — Core capability boundary, user-visible invariants, current measurements (7.718 B/source-byte CST, 40k-word typing `< 4 ms`), and active gap list linked to `#419`–`#425`.
- `docs/architecture.zh-CN.md` — Full modern Rune-native architecture: `pica-buffer`, `pica-markdown`, `pica-editor`, `pica-workspace`, `pica-workbench`, `pica-ui`, `pica-sync`, `.pica-assets`, CLI control plane, and export/publish.
- `docs/markdown-frontend.zh-CN.md` — `pica-markdown` lossless lexer, `DialectFlags` (CommonMark 652/652 + GFM + Pica extensions incl. `highlight` & `glossary`), incremental Green/Red CST, diagnostics, and fuzzing.
- `docs/mcp-server.zh-CN.md` — `pica-workspace`, CLI-first control plane (`pica-cli` + `pica-ipc`), embedded `pica-mcp` semantic command engine, 4 write modes (`read-only` / `inline-review` / `review-required` / `auto-apply`), multimodal reading, and structured search.
- `docs/managed-assets.zh-CN.md` — Shipped `.pica-assets/{images,audio,video}/` media vault, `ledger.json` provenance, parallel CST consolidation (`media.collect`), orphan GC, portable Markdown export, and `pica-sync` backup.
- `docs/plugin-system.zh-CN.md` — 6 official bundled plugins in `pica-workbench` (`backup_sync`, `github`, `github_manager` default-on; `site_publishing`, `feishu`, `ai_prompts` opt-in) and third-party sandboxed plugin roadmap (`#422`).
- `docs/architecture-governance.zh-CN.md` — Per-crate state ownership, "where to change what" entry-point map, and mechanical guards.
- `docs/state-graph-design.zh-CN.md` — Canonical strongly-connected state-node graphs (`G1`–`G6`, Tarjan `SCC == 1`, `S1`–`S8` store permissions, third-party plugin `[state_graph]` contract, and `pica state-graph` CLI).
- `docs/feature-status.zh-CN.md` — User-facing capability ledger (linked from Settings → About). Update whenever user-visible capability changes.
- `CONTRIBUTING.md` — Collaboration workflow, per-crate verification matrix, and PR checklist.

### Key module & security contracts

| Area | Contract |
| --- | --- |
| **Desktop UI (`pica-ui`)** | Rune `5829e585` (`default-features = false`, first-party `rune-gpu`/`rune-window`/`rune-font`/`rune-audio`/`rune-hunspell`, zero MPL-2.0, zero `[patch.crates-io]`), `rune-kit-core` (`default-features = false`), `rune-mermaid`, optional `rune-highlights`, and `rune-psychoscript` pinned to one revision; zero GPUI anywhere; only `{pica-desktop, pica-ui}` link Rune; never use `rune::TextEdit` or external Markdown parsers for document bodies |
| **Application core (`pica-workbench`)** | Zero UI framework deps; owns tabs, splits, navigation history, Task Registry + `TaskActor`, 6 official plugins, closed `ActionRegistry`, and single i18n pack `crates/pica-workbench/locales/ui.yml` (checked by `crates/pica-ui/tests/i18n_keys.rs`) |
| **PDF (`pica-pdf`)** | Read-only workspace resource (pure Rust `hayro`); never enters `Rope` |
| **Media (`pica-media`)** | Content-sniffed embeds (`![alt](path)`), `VMD203` on mismatch, Rune `ImageCache`/`Player`/`AudioClipPlayer`; workspace enforces `unsafe_code = "forbid"` |
| **Export (`pica-export`)** | Non-Markdown export uses only the bundled Pandoc/Typst runtime (zero runtime download); portable Markdown export is pure Rust CST |
| **Site publish & Git (`pica-publish`, `pica-git`)** | User-facing Git panel removed (replaced by `pica-sync`); `pica-git` is internal-only for site publishing (argv arrays, env allowlist, `core.hooksPath=/dev/null`, timeouts, single writer, no stored credentials); `pica-publish` follows `preview → plan → publish` with `.pica-publish/state.json` |
| **GitHub (`pica-github`)** | OAuth device flow; tokens only in OS credential store (or memory); HTTPS-only allowlist (`github.com` / `api.github.com`), 30s timeout, 1 MiB cap, no cookies/redirects; single-child `PICA_GIT_ASKPASS` bridge |
| **Dependencies** | Strict one-way 20-crate DAG enforced by `scripts/check-boundaries.sh` (`pica-input-source` is the sole isolated platform FFI leaf crate; all other 19 crates forbid `unsafe`) |

## Commands

### Full verification gate

`./scripts/check.sh` is the mandatory local gate (prefer `bash scripts/ci-local.sh --tier fast|pr|nightly|all` locally on Linux workstations, including optional `cargo-xwin` Windows cross-checks). In the cloud, `.github/workflows/ci.yml` runs on a **daily schedule**, **`v*` release tags**, and manual `workflow_dispatch` (no per-push/PR run), auto-syncs failure logs into a deduplicated `ci-failure` issue, and dispatches macOS ARM64 (`macos-15`) first with automatic queue-timeout fallback to `macos-15-intel` cross-compilation. `.github/workflows/nightly-fuzz.yml` runs nightly stress, coverage ratchet, mutation spot-checks, and export visual acceptance, also reporting failures to `ci-failure`:

```bash
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --package pica-ui --no-default-features --all-targets -- -D warnings
cargo test --locked --workspace
cargo test --locked --package pica-ui --no-default-features
scripts/check-boundaries.sh
python3 -I scripts/check-architecture-purity.py
python3 -I scripts/check-plugin-contract.py --check
python3 -I scripts/check-file-budget.py
python3 -I scripts/check-ui-invariants.py
cargo run --locked --quiet -p pica-cli -- state-graph verify
```

### State-node graph diagnostics & model-based tests

```bash
# Verify Tarjan SCC == 1 and S1..S8 store permissions on all host subgraphs (G1-G6)
cargo run --locked -p pica-cli -- state-graph verify --json

# Offline-verify a third-party plugin's [state_graph] before loading/publishing
cargo run --locked -p pica-cli -- state-graph verify-plugin examples/plugins/doc-insights-panel --json

# Export zero-drift Mermaid diagrams or inspect live desktop state-graph traces
cargo run --locked -p pica-cli -- state-graph mermaid --graph g2
cargo run --locked -p pica-cli -- state-graph live --tail 16

# Model-based 5-layer SCC state-graph testing suite (L1-L5, #573):
#   L2 Sans-IO coupled G1..G6 product model checker + ddmin shrinker
cargo test --locked -p pica-workbench state_graph
#   L3+L4+L5 live headless ShadowModel monkey + fault/crash injection + Rune layout audits
cargo test --locked -p pica-ui --lib graph_model_tests
cargo test --locked -p pica-ui --lib state_graph_monkey_tests
#   Long-running multi-seed stress campaign (customizable seed & step budget)
PICA_MONKEY_SEED=573001 PICA_MONKEY_STEPS=600 cargo test --locked -p pica-ui --lib state_graph_monkey_tests::scc_monkey_stress_from_env -- --ignored --nocapture
```

### Targeted tests, layout audit & GPU visual check

```bash
# Headless layout geometry & zero-overlap audit
cargo test --locked -p pica-ui --lib layout_audit

# Deterministic headless performance & live-value regression tests
cargo test --locked -p pica-ui --lib perf_tests

# Full-parity UI integration tests
cargo test --locked -p pica-ui --lib full_parity_tests

# 8-scenario real GPU headless visual, pixel-integrity & macOS chrome audit
python3 scripts/pica-visual-check.py --build

# Resolved workspace dependency graph
scripts/check-boundaries.sh --graph
```

### Opt-in / manual checks

| What | Command | Needs |
| --- | --- | --- |
| Real `git push` tests (`pica-git`, `pica-cli` `publish-site`) | `scripts/check-git-push-tests.sh` | Environment allowing `git push` |
| Real Pandoc/Typst export | `PICA_TEST_EXPORT_RUNTIME=<dir> cargo test -p pica-export --test real_pandoc --locked -- --ignored --test-threads=1` | Installed `export-runtime` |
| Live review flow against real desktop | `xvfb-run -a python3 scripts/check-live-review.py <dir-with-binaries>` | Built `pica-desktop` + `pica` |
| Bundled export runtime fetch / accept | `scripts/fetch-export-runtime.py --dev` / `scripts/accept-export-runtime.sh <dir>` | Network / macOS |
| Python helper unit tests | `python3 -I -m unittest discover -s scripts -p 'test_*.py'` | — |

### Running locally

```bash
# Desktop app (no args -> compact keyboard-first Launcher; dir -> Workspace; file -> Single-File)
cargo run -p pica-desktop -- /path/to/notes      # PICA_THEME=light|dark

# CLI control plane & batch tools (16 top-level subcommands):
# status, open, ui, style, doc, proposal, call, check, format, search,
# export, export-site, publish-site, backup, media, clean
cargo run -p pica-cli -- status --json
cargo run -p pica-cli -- doc read note.md --multimodal --workspace /path/to/notes --json
```

### Benchmarks

Criterion benches exist in `pica-buffer` (`buffer`), `pica-markdown` (`markdown`, `rope_read`), `pica-editor` (`display_map`, `find`, `presentation`), `pica-workspace` (`workspace`), and `pica-ui` (`layout_and_render`), plus standalone headless memory runner `cargo run --release --locked -p pica-editor --example memory_baseline -- one rich_10_mib`.

## Non-negotiable architectural invariants

1. **Single text truth (`Rope`) & single-instance sharing**: Immutable CoW `Rope` is the sole runtime and persistent text truth. Atomic disk writes preserve CRLF/LF, BOM, and untouched bytes. `DocumentRegistry` guarantees one `DocumentSession` per canonical file across split panes and windows; committed `Transaction`s broadcast `Vec<TextEdit>` to adjust all attached `PaneState`s.
2. **Typed buffer coordinates & lazy projection**: Use typed `BufferOffset` (UTF-8 byte offset in `Rope`) across core and UI layers with lazy per-block `ViewportProjection` folds/runs; never pass raw `usize` across layers. UTF-16 exists only at the OS IME boundary via `Rope`'s `O(log N)` summary.
3. **One Markdown parser (`pica-markdown`)**: Live preview, Raw Source, Read-Only, structural commands, diagnostics, workspace outline/backlinks/search, Pandoc JSON AST export (`--from=json`), portable Markdown export, and CLI/Agent tools all consume the same incremental lossless Green/Red CST. Never add a second Markdown parser or regex preprocessor.
4. **Incremental equivalence**: Incremental CST reparse must match a fresh full reparse identically (Green tree, `ReferenceIndex`, `DiagnosticSet`).
5. **Unclosed fence/math contract**: Container-aware auto-closing pair transactions on input (frozen during IME composition) paired with strict spec parsing + single non-cascading `VMD001`/`VMD002` diagnostic + multi-strategy QuickFix `CodeAction`s.
6. **Direct Rune rendering, scroll coalescing & zero self-wake spins**: `pica-ui` renders document blocks directly from `DocumentSession` + CST runs (never `rune::TextEdit`), switching to `El::virtual_rows` for large documents (> 64 top-level blocks). Caret/click hit-testing uses `Spring::NONE` + `tx.instant()`. Async islands run off the paint path, coalesce commits during scroll, and **never call a Rune `Waker` synchronously inside `poll()`** (doing so causes 0 ms self-wake busy spins on occluded macOS frames).
7. **Single Source of Truth & notification granularity**: Instant completions route to the single-slot Top-Center frosted pill; Bottom-Right holds only active long-running task progress cards (hidden while Task Center is open) and Warning/Error alerts; every Task Center entry carries an explicit `TaskActor` and auto-cleans after viewing.
8. **CLI-First Agent safety**: All CLI/Agent writes require `expected_revision`, canonical workspace path sandboxing, and honor `read-only` / `inline-review` (default) / `review-required` / `auto-apply` with `TransactionOrigin::Agent`.
9. **Workspace boundaries & zero `unsafe`**: Enforced by `scripts/check-boundaries.sh` (`unsafe_code = "forbid"`, zero GPUI, zero external Markdown parsers, only `{pica-desktop, pica-ui}` link Rune, `rune-kit` keeps `default-features = false`, `pica-ui` compiles and passes tests under `--no-default-features`).
10. **Strongly-connected state-node graphs (`G1`–`G6` + plugins)**: Any change to window/surface modes (`G1`), overlay z-order or Escape routing (`G2`), IME/pointer/tab/table micro-interactions (`G3`), document persistence/recovery/conflict (`G4`), Agent write modes/review (`G5`), or plugin lifecycle/contracts (`G6`) must stay consistent with `crates/pica-workbench/src/state_graph/` (`SCC == 1`, explicit `S1`–`S8` store permissions, zero-drift Mermaid in `docs/state-graph-design.zh-CN.md`). Run `PICA_UPDATE_STATE_GRAPH_DOC=1 cargo test --locked -p pica-workbench design_doc_mermaid_diagrams_have_zero_drift` after updating canonical graph specs.

## Architecture (20 workspace crates)

```text
pica-buffer ──► pica-markdown ──► pica-editor ──► pica-workspace ──► pica-export ──► pica-mcp
                                                       │                  │
leaf crates (zero UI deps):                            │                  ▼
  pica-settings (v15), pica-ipc, pica-git (internal),  ├──► pica-sync  pica-publish
  pica-github (incl. release), pica-pdf, pica-media    │    (Local/S3/WebDAV backup)
                                                       ▼
pica-lark       = Feishu sync on buffer + editor + markdown
pica-cli        = `pica` CLI control plane & workspace tools over headless crates + pica-ipc + pica-sync
pica-workbench  = UI-framework-free application state, 6 official plugins, i18n, actions, TaskActor
pica-ui         = sole Rune GPU desktop host (Launcher, Shell, Style Studio, direct doc + islands)
pica-desktop    = thin desktop binary entry over pica-ui
```

### Mechanical guards

- **Lints**: `unsafe_code = "forbid"`, `missing_docs`, and clippy `unwrap_used` / `expect_used` / `panic` / `todo` / `unimplemented` / `dbg_macro` (allowed in tests via `clippy.toml`), checked with `-D warnings`.
- **Dependencies**: `scripts/check-boundaries.sh` (`scripts/check-workspace-dependencies.py`).
- **i18n keys**: `crates/pica-ui/tests/i18n_keys.rs` validates every referenced key across all locales in `crates/pica-workbench/locales/ui.yml`.
- **CommonMark ratchet**: `crates/pica-markdown/tests/spec_html.rs` (652/652 passing, 0 known failures).
- **Environment overrides**: `PICA_CONFIG_DIR`, `PICA_DATA_DIR`, `PICA_IPC_DIR`, `PICA_THEME=light|dark`.

## Active roadmap issues

Open engineering issues driving current work on `main`:
- `#419`: Benchmark against `quiet-md` and reduce large-doc latency & memory footprint (CST ≤ 4 B/char, remove unused `HeightSumTree`, shared math system font, process-wide cache budget, off-thread Mermaid).
- `#420`: `pica daemon`, Windows IPC transport, unified `--dry-run`/`--json`, `pica watch`, tag-reuse helpers.
- `#421`: Adopt Rune `21b8b99` native capabilities (`Tracked`/`region`, `prewarm_gpu`/`on_ready`, PDF `positioned_text`, `rune-highlights`, native materials/print/overlay/sticky, `WideColorDepth::Compact`, `MallocLargeCache=0`).
- `#422`: Third-party plugin metrics, non-blocking isolation & timeout circuit breaker, L0/L1-WASM/L2 protocol.
- `#423`: User-defined syntax rules, syntax conflict checker, and custom block layout attributes.
- `#424`: Upgraded Glossary vault (`.pica-glossary/`), inline annotation & note-taking, `pica glossary` CLI.
- `#425`: Magpie-style Markdown Artifact publishing (`pica artifact publish`) & configurable AI prompt templates in Settings (`pica prompt`).

## Conventions & verification discipline

- Code, comments, and commit messages are in English; docs and primary product copy are Chinese-first (`zh-CN` docs, English + 简体中文 UI).
- Keep `skills/pica/SKILL.md`, `docs/feature-status.zh-CN.md`, `README.md`, and bilingual `website/` docs synchronized whenever CLI or user-visible desktop behavior changes (enforced by `scripts/check_docs_parity.py` and CI `Check PR documentation sync`, or label purely internal PRs `no-docs-needed`). Use `python3 -I scripts/bump-version.py X.Y.Z` for releases.
- Every bug fix or syntax change needs a regression test covering UTF-8 / CJK / emoji / CRLF boundaries where applicable.
- Never claim checks pass without running them; never weaken assertions or hide failures behind fallback hacks. Tests never touch real networks or live accounts.
- **Anti-collusion human-approval redline (per `graph-harness`)**: implementation code may be freely refactored, but **four change classes require explicit human confirmation before landing** (guarded by `.github/CODEOWNERS`): (1) modifying canonical state-graph topology (`crates/pica-workbench/src/state_graph/catalog/`, `crates/pica-sync/src/state_graph.rs`), (2) loosening `observe()` projections (`crates/pica-ui/src/state/graph_bridge.rs`, `overlay_graph.rs`), (3) lowering coverage/file/UI ratchets (`scripts/coverage-ratchet.json`, `scripts/file-budget-ratchet.json`, `scripts/check-ui-invariants.py`), and (4) deleting or weakening safety invariants.
