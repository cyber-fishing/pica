# CLAUDE.md

This file provides up-to-date guidance for AI coding assistants working in this repository.

## Project overview

Pica is a native, local-first Markdown knowledge workbench built in Rust on **Rune** (`crates/pica-ui` + `apps/pica-desktop`; strictly zero Electron, Tauri, WebView, or GPUI). It combines:

- A **Buffer-First** core: immutable Copy-on-Write `Rope` (`pica-buffer`), a single lossless incremental Green/Red CST (`pica-markdown`), and shared `DocumentSession` / per-pane `PaneState` (`pica-editor`).
- A pure local folder workspace (`pica-workspace`) with a unified hidden media vault (`.pica-assets/{images,audio,video}/` + `ledger.json`), atomic saves, and embedded content-addressed backup/sync (`pica-sync`, replacing the old user-facing Git panel).
- A UI-framework-free application state core (`pica-workbench`) owning tabs, splits, navigation history, Task Registry with explicit `TaskActor` provenance, 16 official plugins, i18n (`locales/ui.yml`), and action metadata.
- A **Rune GPU desktop workbench** (`pica-ui` + `pica-desktop`) featuring a compact keyboard-first Launcher (`560×500`, Quick Note Inbox, Recent Workspaces, Single-File mode), 3-mode viewing (`源码 | 实时预览 | 只读`), `DocumentStyleSheet` anti-overlap layout engine + Style Studio, `El::virtual_rows` virtualization, async rich islands (RaTeX math, `rune-mermaid`, local media/SVG, Tree-sitter, 2D tables, `hayro` PDF), and a 3-tier granularity notification & compact Task Center hierarchy.
- A **CLI-First control plane** (`pica-cli` → `pica-ipc` local Unix socket → desktop `LiveWorkspace`, with automatic headless CST fallback and `skills/pica/SKILL.md`), defaulting to `inline-review` mode so agent edits stay in live memory with inline Keep/Revert controls until accepted.

## Source of truth documentation

Design docs live in `docs/` (Chinese-first) and are normative. Read the relevant docs before designing or modifying any crate:

- `docs/README.md` — Architecture index, 20-crate diagram, non-negotiable invariants, reading order, and ADR status table (`0001`–`0012`).
- `docs/core-contract.zh-CN.md` — Core capability boundary, user-visible invariants, current measurements (7.718 B/source-byte CST, 40k-word typing `< 4 ms`), and active gap list linked to `#419`–`#425`.
- `docs/architecture.zh-CN.md` — Full modern Rune-native architecture: `pica-buffer`, `pica-markdown`, `pica-editor`, `pica-workspace`, `pica-workbench`, `pica-ui`, `pica-sync`, `.pica-assets`, CLI control plane, and export/publish.
- `docs/markdown-frontend.zh-CN.md` — `pica-markdown` lossless lexer, `DialectFlags` (CommonMark 652/652 + GFM + Pica extensions incl. `highlight` & `glossary`), incremental Green/Red CST, diagnostics, and fuzzing.
- `docs/mcp-server.zh-CN.md` — `pica-workspace`, CLI-first control plane (`pica-cli` + `pica-ipc`), embedded `pica-mcp` semantic command engine, 4 write modes (`read-only` / `inline-review` / `review-required` / `auto-apply`), multimodal reading, and structured search.
- `docs/managed-assets.zh-CN.md` — Shipped `.pica-assets/{images,audio,video}/` media vault, `ledger.json` provenance, parallel CST consolidation (`media.collect`), orphan GC, portable Markdown export, and `pica-sync` backup.
- `docs/plugin-system.zh-CN.md` — 16 official bundled plugins in `pica-workbench` (`backup_sync` default-on) and third-party sandboxed plugin roadmap (`#422`).
- `docs/architecture-governance.zh-CN.md` — Per-crate state ownership, "where to change what" entry-point map, and mechanical guards.
- `docs/feature-status.zh-CN.md` — User-facing capability ledger (linked from Settings → About). Update whenever user-visible capability changes.
- `CONTRIBUTING.md` — Collaboration workflow, per-crate verification matrix, and PR checklist.

### Binding ADRs (`docs/adr/`)

| ADR | Status | Constraint |
| --- | --- | --- |
| 0001 | Superseded by 0012 | Historical GPUI chrome boundary; the principle "chrome widgets never replace Pica's document kernel" continues under Rune (`rune-kit` with `default-features = false`) |
| 0002 | Accepted | Single i18n language pack at `crates/pica-workbench/locales/ui.yml`; core crates emit `DiagnosticCode` + structured args + English fallback; checked by `crates/pica-ui/tests/i18n_keys.rs` |
| 0003 | Accepted | PDF is a read-only workspace resource (`pica-pdf`, pure Rust `hayro`); never enters `Rope` |
| 0004 | Accepted | Media embeds (`![alt](path)`): content-sniffed via `pica-media`, `VMD203` on mismatch, rendered via Rune `ImageCache` / `Player` / `AudioClipPlayer`; workspace enforces `unsafe_code = "forbid"` |
| 0005 | Accepted | Menus, context menus, keybindings, and command palette all consume closed `ActionRegistry` (`pica-workbench::actions`) |
| 0006 | Accepted | Non-Markdown export uses only the bundled Pandoc/Typst runtime (zero runtime download); portable Markdown export is pure Rust CST |
| 0007 | Partially superseded | User-facing Git panel removed (replaced by `pica-sync`); `pica-git` remains internal-only for site publish / `pica publish-site` (argv arrays, env allowlist, timeouts, single writer, no stored credentials) |
| 0008 | Accepted | GitHub tokens live only in OS credential store (or memory); REST limited to `github.com` / `api.github.com` |
| 0009 | Accepted | Strict one-way Cargo dependency policy enforced by `scripts/check-boundaries.sh` |
| 0010 | Accepted | Publish adapter layer (`pica-publish`): preview (offline) → plan (read-only) → publish, `.pica-publish/state.json` |
| 0011 | Accepted | UI-framework-free application state lives in `pica-workbench`; `pica-ui` adapts events, effects, and rendering without duplicating product rules |
| 0012 | Accepted (sole desktop host) | Rune and its 9 upstream patches pinned to one revision; zero GPUI anywhere; only `{pica-desktop, pica-ui}` link Rune; never use `rune::TextEdit` or external Markdown parsers for document bodies |

## Commands

### Full verification gate

`./scripts/check.sh` is the mandatory local gate (GitHub Actions workflows are manual `workflow_dispatch` only):

```bash
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --package pica-ui --no-default-features --all-targets -- -D warnings
cargo test --locked --workspace
cargo test --locked --package pica-ui --no-default-features
scripts/check-boundaries.sh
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

Criterion benches exist in `pica-buffer` (`buffer`), `pica-markdown` (`markdown`, `rope_read`), `pica-editor` (`display_map`, `find`, `height`, `presentation`), `pica-workspace` (`workspace`), and `pica-ui` (`layout_and_render`), plus standalone headless memory runner `cargo run --release --locked -p pica-editor --example memory_baseline -- one rich_10_mib`.

## Non-negotiable architectural invariants

1. **Single text truth (`Rope`) & single-instance sharing**: Immutable CoW `Rope` is the sole runtime and persistent text truth. Atomic disk writes preserve CRLF/LF, BOM, and untouched bytes. `DocumentRegistry` guarantees one `DocumentSession` per canonical file across split panes and windows; committed `Transaction`s broadcast `Vec<TextEdit>` to adjust all attached `PaneState`s.
2. **Two core coordinate spaces**: Use typed `BufferOffset` (UTF-8 byte offset in `Rope`) and `DisplayOffset` / `DisplayPoint`. Never pass raw `usize` across layers. UTF-16 exists only at the OS IME boundary via `Rope`'s `O(log N)` summary.
3. **One Markdown parser (`pica-markdown`)**: Live preview, Raw Source, Read-Only, structural commands, diagnostics, workspace outline/backlinks/search, Pandoc JSON AST export (`--from=json`), portable Markdown export, and CLI/Agent tools all consume the same incremental lossless Green/Red CST. Never add a second Markdown parser or regex preprocessor.
4. **Incremental equivalence**: Incremental CST reparse must match a fresh full reparse identically (Green tree, `ReferenceIndex`, `DiagnosticSet`).
5. **Unclosed fence/math contract**: Container-aware auto-closing pair transactions on input (frozen during IME composition) paired with strict spec parsing + single non-cascading `VMD001`/`VMD002` diagnostic + multi-strategy QuickFix `CodeAction`s.
6. **Direct Rune rendering, scroll coalescing & zero self-wake spins**: `pica-ui` renders document blocks directly from `DocumentSession` + CST runs (never `rune::TextEdit`), switching to `El::virtual_rows` for large documents (> 64 top-level blocks). Caret/click hit-testing uses `Spring::NONE` + `tx.instant()`. Async islands run off the paint path, coalesce commits during scroll, and **never call a Rune `Waker` synchronously inside `poll()`** (doing so causes 0 ms self-wake busy spins on occluded macOS frames).
7. **Single Source of Truth & notification granularity**: Instant completions route to the single-slot Top-Center frosted pill; Bottom-Right holds only active long-running task progress cards (hidden while Task Center is open) and Warning/Error alerts; every Task Center entry carries an explicit `TaskActor` and auto-cleans after viewing.
8. **CLI-First Agent safety**: All CLI/Agent writes require `expected_revision`, canonical workspace path sandboxing, and honor `read-only` / `inline-review` (default) / `review-required` / `auto-apply` with `TransactionOrigin::Agent`.
9. **Workspace boundaries & zero `unsafe`**: Enforced by `scripts/check-boundaries.sh` (`unsafe_code = "forbid"`, zero GPUI, zero external Markdown parsers, only `{pica-desktop, pica-ui}` link Rune, `rune-kit` keeps `default-features = false`, `pica-ui` compiles and passes tests under `--no-default-features`).

## Architecture (20 workspace crates)

```text
pica-buffer ──► pica-markdown ──► pica-editor ──► pica-workspace ──► pica-export ──► pica-mcp
                                                       │                  │
leaf crates (zero UI deps):                            │                  ▼
  pica-settings (v15), pica-ipc, pica-git (internal),  ├──► pica-sync  pica-publish
  pica-github, pica-pdf, pica-release, pica-media      │    (Local/S3/WebDAV backup)
                                                       ▼
pica-lark       = Feishu sync on buffer + editor + markdown
pica-cli        = `pica` CLI control plane & workspace tools over headless crates + pica-ipc + pica-sync
pica-workbench  = UI-framework-free application state, 16 official plugins, i18n, actions, TaskActor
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
- `#421`: Adopt untapped Rune `7e77045` capabilities (`Tracked`/`region`, `prewarm_gpu`/`on_ready`, PDF `positioned_text`, `rune-highlights`, native materials/print/overlay/sticky).
- `#422`: Third-party plugin metrics, non-blocking isolation & timeout circuit breaker, L0/L1-WASM/L2 protocol.
- `#423`: User-defined syntax rules, syntax conflict checker, and custom block layout attributes.
- `#424`: Upgraded Glossary vault (`.pica-glossary/`), inline annotation & note-taking, `pica glossary` CLI.
- `#425`: Magpie-style Markdown Artifact publishing (`pica artifact publish`) & configurable AI prompt templates in Settings (`pica prompt`).

## Conventions & verification discipline

- Code, comments, and commit messages are in English; docs and primary product copy are Chinese-first (`zh-CN` docs, English + 简体中文 UI).
- Keep `skills/pica/SKILL.md` and `docs/feature-status.zh-CN.md` synchronized whenever CLI or user-visible desktop behavior changes.
- Every bug fix or syntax change needs a regression test covering UTF-8 / CJK / emoji / CRLF boundaries where applicable.
- Never claim checks pass without running them; never weaken assertions or hide failures behind fallback hacks. Tests never touch real networks or live accounts.
