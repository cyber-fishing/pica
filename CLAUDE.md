# CLAUDE.md

This file provides guidance to AI coding assistants working with this repository.

## Project overview

Pica is a lightweight, AI-native Markdown notes workbench built in Rust with **Rune** (`crates/pica-rune-ui`, launched by `apps/pica-desktop`; no Electron, Tauri, WebView, or GPUI). It uses a **Buffer-First** architecture centered on an immutable Copy-on-Write `Rope`, an incremental lossless Green/Red CST (`pica-markdown`), a unified `DisplayMap` projection pipeline, a direct-painted Rune editor & workbench, a folder workspace (`pica-workspace`), and a local CLI Live Control Plane (`pica` CLI → `pica-ipc` Unix socket → desktop `LiveWorkspace`, with automatic headless CST fallback and `skills/pica/SKILL.md`).

## Source of truth documentation

Design docs are written in Chinese and are normative. Read these before designing or implementing any crate:

- `docs/README.md` — Architecture index, system diagram, non-negotiable invariants, reading order, and the ADR list (0001–0012).
- `docs/core-contract.zh-CN.md` — What the core is: capability scope with every plugin off, user-visible invariants, the all-plugins-off regression requirement, measured values against the performance budgets, the plugin seam, and the prioritized gap list with closing criteria. Read it before touching core code or performance.
- `docs/architecture.zh-CN.md` — Full editor architecture: `DocumentSession` / `PaneState` multi-pane sync, `Rope` (`SumTree`), `Transaction`, CoW Undo + `saved_revision`, `DisplayMap`, pure structural commands, `EditorCanvasElement` direct painting, `DirtyFlags`, `HeightSumTree` + `ScrollAnchor`, async sub-renderers, layered diagnostics/QuickFix, atomic I/O, unified Pandoc export, observability, and workspace DAG (§12).
- `docs/markdown-frontend.zh-CN.md` — `pica-markdown` specification: span-based lossless lexer, CommonMark 0.31.2 + GFM + Pica + Frontmatter `DialectFlags`, Appendix A open-container-stack incremental Green/Red CST, Heading Slug, `ReferenceIndex` + `reference_epoch`, lazy inline parsing, diagnostics, and incremental equivalence fuzzing.
- `docs/mcp-server.zh-CN.md` — `pica-workspace` (Single-Instance `DocumentRegistry`, `.gitignore` file tree, cross-file search, backlink/frontmatter index) and `pica-mcp` (Live-Attached + Headless dual mode, Resources/Tools, `expected_revision` optimistic locking, human-in-the-loop review, workspace sandboxing).
- `docs/architecture-governance.zh-CN.md` — Per-module state ownership, the "where to change what" entry-point table, and known implementation gaps.
- `docs/feature-status.zh-CN.md` — User-facing capability ledger (implemented / partial / unimplemented / proposed / missed performance target / known defect). Update it when a PR changes user-visible capability.
- `CONTRIBUTING.md` — Collaboration workflow, the per-crate verification matrix, and PR checklist.

Each accepted ADR in `docs/adr/` is binding for its area. The ones that come up most often:

| ADR | Constraint |
| --- | --- |
| 0001 | Chrome component layer behind the `pica_ui::components` facade (see invariant 9) |
| 0002 | i18n: one language pack `crates/pica-workbench/locales/ui.yml`; core crates emit `DiagnosticCode` + structured args + English fallback, never translated strings |
| 0003 | PDF is a read-only workspace resource; it never enters the `Rope` |
| 0004 | Media embeds: `MediaBackend` trait; entire workspace enforces `unsafe_code = "forbid"` |
| 0005 | Menus, context menus, keybindings, and the command palette all consume the closed `ActionRegistry`; no other command source |
| 0006 | Export uses only the bundled Pandoc/Typst runtime; there is no runtime download path |
| 0007 | Workspace Git runs the system `git` (argv arrays, env allowlist, timeouts, single writer); never stores credentials |
| 0008 | GitHub tokens live only in the OS credential store (or memory); REST is limited to `github.com` / `api.github.com` |
| 0009 | Cargo dependency policy, enforced by `scripts/check-boundaries.sh` |
| 0010 | Publish adapter layer (`pica-publish`): preview (offline) → plan (read-only) → publish |
| 0011 | Headless application state lives in `pica-workbench`; `pica-rune-ui` adapts events, effects and rendering without duplicating product rules |
| 0012 | The Rune host pins every upstream patch to one revision; only `pica-desktop` and `pica-rune-ui` link Rune, never its TextEdit or Markdown parser for document text |

## Commands

### Verification gate

`./scripts/check.sh` is the full gate and must pass before merge. It runs, in order:

```bash
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --package pica-rune-ui --no-default-features --all-targets -- -D warnings
cargo test --locked --workspace
cargo test --locked --package pica-rune-ui --no-default-features
scripts/check-boundaries.sh
```

CI does not run this gate. `.github/workflows/` only has a manual `workspace-boundaries.yml` (boundary check) and `desktop-release.yml` (three-platform packaging + artifact smoke tests), both `workflow_dispatch`. Run the gate locally.

### Targeted runs

```bash
# One integration test target
cargo test --locked -p pica-markdown --test incremental

# Library unit tests only
cargo test --locked -p pica-buffer --lib

# One test by name
cargo test --locked -p pica-editor --test session -- <name>

# A crate without the optional Tree-sitter highlighting backend
cargo test --locked -p pica-rune-ui --no-default-features

# Automated headless Rune visual & macOS chrome check
python3 scripts/rune-visual-check.py --build

# Dependency graph as the policy checker sees it
scripts/check-boundaries.sh --graph
```

### Opt-in and manual checks (not part of the gate)

| What | Command | Needs |
| --- | --- | --- |
| Real `git push` path (`pica-git` `real_push`, `pica-cli` `publish_site`) | `scripts/check-git-push-tests.sh` | An environment where `git push` is allowed |
| Real Pandoc/Typst export | `PICA_TEST_EXPORT_RUNTIME=<dir> cargo test -p pica-export --test real_pandoc --locked -- --ignored --test-threads=1` (and `cargo test -p pica-mcp --test export --locked -- --include-ignored --test-threads=1`) | An installed `export-runtime` directory |
| M4 performance acceptance | `cargo test -p pica-ui --test m4_performance --release --locked -- --ignored --nocapture --test-threads=1` | Release build |
| GPUI first-frame memory baseline | `scripts/memory_baseline.sh` (`PICA_MEMORY_UI=1` adds the UI pass) | — |
| Workbench screenshots / UI path timings | `PICA_SCREENSHOT_DIR=<dir> cargo test -p pica-ui --test rendering`; `scripts/ui_acceptance.sh [OUT_CSV] [default\|compact\|zoomed]` | macOS or Linux (headless GPUI renderer) |
| Live MCP review flow against a real window | `xvfb-run -a python3 scripts/check-live-review.py <dir-with-pica-desktop-and-pica>` | Built `pica-desktop` + `pica` |
| AVFoundation playback | `PICA_AVF_TEST=1 cargo test -p pica-media-avf --test playback` | macOS with audio services |
| Bundled export runtime | `scripts/fetch-export-runtime.py --dev` (fetch/verify/install); `scripts/accept-export-runtime.sh <dir>` (real-artifact acceptance) | Network for fetch; macOS for acceptance |
| Python helpers | `python3 -I -m unittest discover -s scripts -p 'test_*.py'` | — |

### Running the app

```bash
# Desktop workbench on a notes folder (or a Markdown file, or Welcome screen)
cargo run -p pica-desktop -- /path/to/notes          # PICA_THEME=light|dark

# CLI control plane & workspace tools: status, open, ui, doc, proposal, call, check, format, search, export, export-site, publish-site
cargo run -p pica-cli -- status --json
cargo run -p pica-cli -- doc read note.md --workspace /path/to/notes --json
cargo run -p pica-cli -- check --workspace /path/to/notes --format json note.md
```

### Benchmarks

Criterion benches exist for `pica-buffer` (`buffer`), `pica-markdown` (`markdown`, `rope_read`), `pica-editor` (`display_map`, `find`, `height`, `presentation`), and `pica-workspace` (`workspace`). The fixed acceptance form is:

```bash
cargo bench -p pica-buffer --bench buffer --locked -- --measurement-time 1 --warm-up-time 0.2 --sample-size 10
```

## Non-negotiable architectural invariants

1. **Single source of truth (`Rope`) & single-instance sharing**: The immutable Copy-on-Write `Rope` buffer is the sole persistent and runtime text truth. Saving writes `Rope` bytes atomically (preserving CRLF/LF and untouched formatting). `DocumentRegistry` ensures the same canonical file shares one `DocumentSession`; every committed `Transaction` broadcasts its `Vec<TextEdit>` to adjust selections/anchors across all attached `PaneState`s, and `dirty` is derived from `saved_revision`.
2. **Two core coordinate spaces**: Use strong newtypes `BufferOffset` (UTF-8 byte offset in `Rope`) and `DisplayOffset` / `DisplayPoint` (post-`DisplayMap` projection). Never pass raw `usize` across layers. UTF-16 exists **only** at the OS/GPUI `EntityInputHandler` boundary via `Rope`'s `O(log N)` UTF-16 summary.
3. **One parser across the whole product (`pica-markdown`)**: Live WYSIWYG, source mode, structural editing commands, diagnostics, workspace outline/backlinks, Pandoc JSON AST export (for all file formats: HTML, PDF, DOCX, EPUB, etc.), and `pica-mcp` must all consume the same incremental lossless Green/Red CST. Never add a second Markdown parser or regex preprocessor; Pandoc only receives JSON AST via `--from=json` and never parses Markdown.
4. **Incremental equivalence**: Incremental CST reparsing must produce a Green Tree, `ReferenceIndex`, and `DiagnosticSet` 100% identical to a full reparse from scratch. Verify with property-based random-edit fuzzing.
5. **Unclosed fence/math contract**: Combine **container-aware auto-closing pair transactions** (frozen during IME composition, with guardrails against duplicate closing fences) on input with **strict spec parsing + single non-cascading `VMD001`/`VMD002` diagnostic + multi-strategy QuickFix `CodeAction`s** when malformed. Never mutate standard grammar rules to hide errors.
6. **Direct-painted single `EditorView`, `DirtyFlags`, and Scroll Anchoring**: One `EditorView` owns one `FocusHandle` and one `EntityInputHandler`, painting the document viewport through a single custom `EditorCanvasElement` (bypassing Taffy for document body blocks). Use `DirtyFlags` + `BlockLayoutCache` keyed by `GreenNode` identity + `HeightSumTree` with `ScrollAnchor` compensation so cursor blinks cost < 0.1ms and variable-height/async updates never jump the viewport. Run LaTeX, Mermaid, bounded image decoding, and timeout-guarded scope-cached Tree-sitter highlighting asynchronously off the paint thread, and chunk overlong single lines (> 4 KB). Remote image fetching with SSRF protection is still design-only; only the local image pipeline exists.
7. **IME, security, search, and AI/MCP safety**: Freeze auto-pairing, Markdown shortcuts, and delimiter folding while IME `marked_range` is active; step carets by UAX #29 grapheme clusters; enforce URI scheme allowlists on clicked links. All MCP write tools must require `expected_revision`, enforce canonical workspace path sandboxing, use `stdio` or per-user local IPC only, and support `read_only` / `review_required` / `auto_apply` modes with `TransactionOrigin::Agent`.
8. **Workspace compilation boundaries**: Follow [ADR 0009](docs/adr/0009-workspace-dependency-policy.zh-CN.md) and `scripts/check-boundaries.sh` for allowed Cargo edges and GPUI isolation. Keep core logic, workspace indexing, and MCP tools headlessly testable in Rust. Keep optional Tree-sitter features compiling under `--no-default-features`.
9. **Chrome-only component layer** (`docs/adr/0001-ui-component-layer.zh-CN.md`): Window chrome (buttons, dialogs, menus, tooltips, fields, toggles, selects, toasts) uses gpui-component only through the `pica_ui::components` facade; nothing outside `crates/pica-ui/src/components/` names `gpui_kit` / `gpui_component` / `gpui_base`. Never use the library's rich-text / Markdown / HTML views, syntax highlighter, or multi-line / code-editor inputs (enforced by `clippy.toml` and `crates/pica-ui/tests/component_boundary.rs`). Every window's root view is `components::WindowRoot` (open windows with `components::open_window`), and chrome colours/sizes come from `ShellTheme` tokens, derived one way into the component theme.

## Architecture

### Crate graph

The workspace is a strict one-way DAG. `scripts/check-workspace-dependencies.py` holds the allow-list (add a new member there or the gate fails), and `--graph` prints the resolved edges. Only `pica-ui` and `pica-desktop` may link GPUI.

```text
pica-buffer ──► pica-markdown ──► pica-editor ──► pica-workspace ──► pica-export ──► pica-mcp
   (Rope,        (CST, diag,       (session,        (registry, tree,   (Pandoc JSON    (MCP server)
    Transaction,  QuickFix)         panes,           search, index,     AST, site)
    Undo)                           DisplayMap,      save, sandbox)
                                    commands)

leaf crates (no GPUI, no internal deps):  pica-settings, pica-ipc, pica-git, pica-github,
                                          pica-pdf, pica-release, pica-media
pica-media-avf  = macOS AVFoundation backend for pica-media
pica-lark       = Feishu sync on buffer + editor + markdown
pica-publish    = publish adapters on export + git + settings + workspace
pica-cli        = `pica` binary over the headless crates
pica-workbench  = UI-framework-free application state on pica-mcp
pica-rune-ui    = experimental Rune host; no GPUI, Rune TextEdit or second Markdown parser
pica-ui         = the only GPUI crate; depends on nearly everything
pica-desktop    = thin app entry over pica-settings + pica-ui
```

### Data flow

```text
User input / key / pointer / IME            External agents (MCP)
        │                                            │
        ▼                                            ▼
pica-editor commands → Transaction(User)     pica-mcp (stdio / local IPC) → Transaction(Agent)
        └────────────────────┬───────────────────────┘
                             ▼
pica-workspace  WorkspaceSession + DocumentRegistry (single instance per canonical file)
                             ▼
pica-editor     DocumentSession  = Rope + UndoHistory + incremental CST + diagnostics
                             │   (committed TextEdits broadcast to every attached pane)
                             ▼
pica-editor     PaneState (per pane) = selection + DisplayMap (Live/Raw) + FindState
                                       + HeightSumTree + ScrollAnchor
                             ▼
pica-ui         BlockLayoutCache + async sub-renderers (LaTeX / Mermaid / image / Tree-sitter)
                             ▼
pica-ui         EditorView → EditorCanvasElement (single direct-painted canvas)
```

Export, workspace search/outline/backlinks, and MCP resources all read the same `DocumentSession` CST rather than re-parsing.

### State ownership

- `pica-buffer` owns `Rope`, `BufferMetadata`, `Transaction`, `UndoHistory`, `Revision`, coordinates, anchors, selections.
- `pica-markdown` owns `SyntaxTree`, `DialectFlags`, `ReferenceIndex`, diagnostics and `CodeAction`s. It performs no file or network I/O.
- `pica-editor` owns `DocumentSession` (shared Rope / Undo / CST) and `PaneState` (selection, projection, find, scroll). `commands` produce transactions; `pica-ui` turns platform events into commands or transactions.
- `pica-workspace` owns the workspace root, config, document registry, file watch, and the on-demand file tree and indexes. `SavePlan`, `WorkspaceSnapshot`, and `SiteConfigSnapshot` are operation/analysis boundaries.
- `pica-workbench` owns UI-framework-free application state and pure transitions. It must not name GPUI/Rune window, rendering, focus or executor types; UI hosts consume it rather than copying its rules.
- `pica-ui` `WorkspaceModel` holds the shared workspace through `McpServer` and bridges events; the shell owns tabs, panels, navigation, and task lifetimes; `SettingsManager` owns committed settings with one preview owner, and each settings panel keeps its own draft. Layout persistence only writes `[layout]` and must not reinstall the theme or invalidate body caches.
- `pica-ui` `shell` is the entry point for windows, tabs, splits, close, and restore; `components`, `theme`, `locales/ui.yml`, `action_registry`, and `keymap` are the entry points for chrome, theming, language, and shortcuts.

### Mechanical guards worth knowing

- **Lints**: the workspace forbids `unsafe_code` (only `pica-media-avf` opts out), warns on `missing_docs`, and warns on clippy `unwrap_used` / `expect_used` / `panic` / `todo` / `unimplemented` / `dbg_macro` (allowed in tests via `clippy.toml`). The gate runs with `-D warnings`.
- **Component boundary**: `crates/pica-ui/tests/component_boundary.rs` scans sources for `gpui_kit` / `gpui_component` / `gpui_base` outside `src/components/` and for forbidden library items including the `EditorState` / `TextareaState` aliases. Integration tests may use `gpui_kit::test` helpers only.
- **i18n keys**: `crates/pica-ui/tests/i18n_keys.rs` fails when the code asks for a key missing from `locales/ui.yml` in any locale.
- **CommonMark ratchet**: `crates/pica-markdown/tests/spec_html.rs` compares against the official 652 examples; `tests/spec/known_failures.txt` must list exactly the failing example numbers (currently none).
- **Test seams**: crates expose a `test-support` feature (`pica-export`, `pica-git`, `pica-github`, `pica-lark`, `pica-media`, `pica-ui`) that is never enabled in product builds; a crate's own tests enable it through a self dev-dependency.
- **Test binaries with a custom `main`**: `pica-ui --test rendering` and `pica-media-avf --test playback` are `harness = false`, so they take no libtest filters.
- **Environment overrides**: `PICA_CONFIG_DIR`, `PICA_DATA_DIR`, `PICA_IPC_DIR` redirect settings, data, and the IPC socket for portable launches and tests; `PICA_MCP_CREDENTIAL` carries the Live MCP token to `pica mcp --live`.

## Implementation order

Follow the milestones in `docs/architecture.zh-CN.md` §14:

- **M1**: `pica-buffer` + `pica-markdown`
- **M2**: `pica-editor` + `pica-workspace` (headless state, commands, `DisplayMap`, `HeightSumTree`, folder workspace, cross-file search, backlink index, benchmarks)
- **M3**: `pica-export` + `pica-mcp` (CST → Pandoc JSON AST export; Headless MCP server & tools)
- **M4**: `pica-ui` (single `EditorView` + `EditorCanvasElement`, virtualization, sidebar file tree/search/outline, IME, diagnostics UI)
- **M5**: Single-Instance IPC + Live-Attached MCP & Agent review UI, Interactive Islands (2D tables, async math/mermaid/image previews, popovers), atomic I/O & crash recovery, dual-layer theme/i18n, desktop packaging.

M1–M4 are implemented. M5 is partly in place: Live-Attached MCP with the Agent review flow, the 2D table island, async math/Mermaid, atomic save, external-change watching, crash recovery, theme, i18n, and three-platform packaging scripts exist. `docs/feature-status.zh-CN.md` is the authority on what is actually shipped. Two performance budgets are recorded as missed: CST memory (22.2 B/source-byte against a 4 B/char target) and first paint on a 100k-line document.

## Conventions

- Code, comments, and commit messages are written in English (a handful of files still carry Chinese comments); docs and the UI language pack are Chinese-first (`zh-CN` docs, English + 简体中文 UI).
- Branch from latest `main` as `feat/…`, `fix/…`, `docs/…`, `refactor/…`. One focused topic per commit, conventional prefixes such as `fix(editor): …`.
- PR descriptions must state the milestone, the crates and boundaries touched, the effect on incremental equivalence / coordinate mapping / lossless save / diagnostics, the verification commands actually run with their results, and uncovered edges. If user-visible capability changed, update `docs/feature-status.zh-CN.md` with a baseline of "PR number + the `main` commit the PR was based on".
- `skills/pica-notes/SKILL.md` is the agent-facing guide for driving a Pica workspace over MCP. Keep it in sync when MCP tools or the review flow change.

## Verification discipline

- Update `docs/` first if an architectural invariant, module boundary, or coordinate rule changes.
- Every bug fix or syntax feature requires a regression test covering UTF-8 / CJK / emoji / CRLF boundaries where applicable. `CONTRIBUTING.md` §4 has the per-crate matrix.
- Never claim checks pass without running them; never weaken assertions or hide failures behind fallback hacks.
- Tests never touch the network or real accounts: external programs (git, Pandoc, Typst, `lark-cli`) run against local fakes, shims, or fixtures; real-account and real-push checks are separate opt-ins.
