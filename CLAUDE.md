# CLAUDE.md

This file provides guidance to AI coding assistants working in this repository.

## Project overview

Pica is a lightweight, AI-native Markdown notes workbench built in Rust with GPUI (no Electron, Tauri, or WebView editing core). It uses a **Buffer-First** architecture centered on an immutable Copy-on-Write `Rope`, an incremental lossless Green/Red CST (`pica-markdown`), a unified `DisplayMap` projection pipeline, a single direct-painted GPUI `EditorView`, a folder workspace (`pica-workspace`), and a built-in MCP server (`pica-mcp`).

## Source of truth documentation

Read these before designing or implementing any crate:

- `docs/README.md` — Architecture index, system diagram, and non-negotiable invariants.
- `docs/architecture.zh-CN.md` — Full editor architecture: `DocumentSession` / `PaneState` multi-pane sync, `Rope` (`SumTree`), `Transaction`, CoW Undo + `saved_revision`, `DisplayMap`, pure structural commands, `EditorCanvasElement` direct painting, `DirtyFlags`, `HeightSumTree` + `ScrollAnchor`, async sub-renderers, layered diagnostics/QuickFix, atomic I/O, unified Pandoc export, observability, and workspace DAG.
- `docs/markdown-frontend.zh-CN.md` — `pica-markdown` specification: span-based lossless lexer, CommonMark 0.31.2 + GFM + Pica + Frontmatter `DialectFlags`, Appendix A open-container-stack incremental Green/Red CST, Heading Slug, `ReferenceIndex` + `reference_epoch`, lazy inline parsing, diagnostics, and incremental equivalence fuzzing.
- `docs/mcp-server.zh-CN.md` — `pica-workspace` (Single-Instance `DocumentRegistry`, `.gitignore` file tree, cross-file search, backlink/frontmatter index) and `pica-mcp` (Live-Attached + Headless dual mode, Resources/Tools, `expected_revision` optimistic locking, human-in-the-loop review, workspace sandboxing).
- `CONTRIBUTING.md` — Collaboration workflow, verification gates, and PR checklist.

## Non-negotiable architectural invariants

1. **Single source of truth (`Rope`) & single-instance sharing**: The immutable Copy-on-Write `Rope` buffer is the sole persistent and runtime text truth. Saving writes `Rope` bytes atomically (preserving CRLF/LF and untouched formatting). `DocumentRegistry` ensures the same canonical file shares one `DocumentSession`; every committed `Transaction` broadcasts its `Vec<TextEdit>` to adjust selections/anchors across all attached `PaneState`s, and `dirty` is derived from `saved_revision`.
2. **Two core coordinate spaces**: Use strong newtypes `BufferOffset` (UTF-8 byte offset in `Rope`) and `DisplayOffset` / `DisplayPoint` (post-`DisplayMap` projection). Never pass raw `usize` across layers. UTF-16 exists **only** at the OS/GPUI `EntityInputHandler` boundary via `Rope`'s `O(log N)` UTF-16 summary.
3. **One parser across the whole product (`pica-markdown`)**: Live WYSIWYG, source mode, structural editing commands, diagnostics, workspace outline/backlinks, Pandoc JSON AST export (for all file formats: HTML, PDF, DOCX, EPUB, etc.), and `pica-mcp` must all consume the same incremental lossless Green/Red CST. Never add a second Markdown parser or regex preprocessor; Pandoc only receives JSON AST via `--from=json` and never parses Markdown.
4. **Incremental equivalence**: Incremental CST reparsing must produce a Green Tree, `ReferenceIndex`, and `DiagnosticSet` 100% identical to a full reparse from scratch. Verify with property-based random-edit fuzzing.
5. **Unclosed fence/math contract**: Combine **container-aware auto-closing pair transactions** (frozen during IME composition, with guardrails against duplicate closing fences) on input with **strict spec parsing + single non-cascading `VMD001`/`VMD002` diagnostic + multi-strategy QuickFix `CodeAction`s** when malformed. Never mutate standard grammar rules to hide errors.
6. **Direct-painted single `EditorView`, `DirtyFlags`, and Scroll Anchoring**: One `EditorView` owns one `FocusHandle` and one `EntityInputHandler`, painting the document viewport through a single custom `EditorCanvasElement` (bypassing Taffy for document body blocks). Use `DirtyFlags` + `BlockLayoutCache` keyed by `GreenNode` identity + `HeightSumTree` with `ScrollAnchor` compensation so cursor blinks cost < 0.1ms and variable-height/async updates never jump the viewport. Run LaTeX, Mermaid, bounded/SSRF-safe image decoding, and timeout-guarded scope-cached Tree-sitter highlighting asynchronously off the paint thread, and chunk overlong single lines (> 4 KB).
7. **IME, security, search, and AI/MCP safety**: Freeze auto-pairing, Markdown shortcuts, and delimiter folding while IME `marked_range` is active; step carets by UAX #29 grapheme clusters; enforce URI scheme allowlists on clicked links. All MCP write tools must require `expected_revision`, enforce canonical workspace path sandboxing, use `stdio` or per-user local IPC only, and support `read_only` / `review_required` / `auto_apply` modes with `TransactionOrigin::Agent`.
8. **Workspace compilation boundaries**: Keep `pica-buffer`, `pica-markdown`, `pica-editor`, `pica-workspace`, `pica-export`, `pica-mcp`, `pica-settings`, and `pica-cli` strictly free of every GPUI crate (`gpui-pre`, `gpui-kit`, `gpui-component`, `gpui-base`). All core logic, workspace indexing, and MCP tools must be unit- and fuzz-testable headlessly in pure Rust. Keep optional Tree-sitter features compiling under `--no-default-features`.
9. **Chrome-only component layer** (`docs/adr/0001-ui-component-layer.zh-CN.md`): Window chrome (buttons, dialogs, menus, tooltips, fields, toggles, selects, toasts) uses gpui-component only through the `pica_ui::components` facade; nothing outside `crates/pica-ui/src/components/` names `gpui_kit` / `gpui_component` / `gpui_base`. Never use the library's rich-text / Markdown / HTML views, syntax highlighter, or multi-line / code-editor inputs (enforced by `clippy.toml` and `crates/pica-ui/tests/component_boundary.rs`). Every window's root view is `components::WindowRoot` (open windows with `components::open_window`), and chrome colours/sizes come from `ShellTheme` tokens, derived one way into the component theme.

## Implementation order

Follow the milestones in `docs/architecture.zh-CN.md` §14:

- **M1**: `pica-buffer` + `pica-markdown`
- **M2**: `pica-editor` + `pica-workspace` (headless state, commands, `DisplayMap`, `HeightSumTree`, folder workspace, cross-file search, backlink index, benchmarks)
- **M3**: `pica-export` + `pica-mcp` (CST → Pandoc JSON AST export; Headless MCP server & tools)
- **M4**: `pica-ui` (single `EditorView` + `EditorCanvasElement`, virtualization, sidebar file tree/search/outline, IME, diagnostics UI)
- **M5**: Single-Instance IPC + Live-Attached MCP & Agent review UI, Interactive Islands (2D tables, async math/mermaid/image previews, popovers), atomic I/O & crash recovery, dual-layer theme/i18n, desktop packaging.

## Verification discipline

- Update `docs/` first if an architectural invariant, module boundary, or coordinate rule changes.
- Every bug fix or syntax feature requires a regression test covering UTF-8 / CJK / emoji / CRLF boundaries where applicable.
- Never claim checks pass without running them; never weaken assertions or hide failures behind fallback hacks.
