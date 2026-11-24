# CLAUDE.md

This file provides guidance to AI coding assistants working in this repository.

## Project status

Pica is a native Markdown desktop editor built in Rust with GPUI (no Electron, Tauri, or WebView editing core). The repository has been intentionally cleared to start cleanly from the new target architecture defined in `docs/`. Do **not** reintroduce legacy dual-model patterns (such as mutable `BlockRecord`/`InlineTextTree` trees, canonical save rewriting, `RawMarkdown` fallback hacks, `source_mapping.rs`, per-block `Entity<Block>` allocations, or `pulldown-cmark` export pipelines).

## Source of truth documentation

Read these before designing or implementing any crate:

- `docs/README.md` — Architecture index, system diagram, and non-negotiable invariants.
- `docs/architecture.zh-CN.md` — Full editor architecture: `Rope` (`SumTree`), `Transaction`, CoW Undo, `DisplayMap` (`LiveWysiwyg` / `RawSource` / Split), pure structural commands, single `EditorView` virtualization, `HeightSumTree`, layered diagnostics/QuickFix, unified export, and Cargo workspace DAG.
- `docs/markdown-frontend.zh-CN.md` — `pica-markdown` specification: span-based lossless lexer, CommonMark 0.31.2 + GFM + Pica `DialectFlags`, Appendix A open-container-stack incremental Green/Red CST, `ReferenceIndex` + `reference_epoch`, lazy inline parsing, diagnostics, and incremental equivalence fuzzing.
- `CONTRIBUTING.md` — Collaboration workflow, verification gates, and PR checklist.

## Non-negotiable architectural invariants

1. **Single source of truth (`Rope`)**: The immutable Copy-on-Write `Rope` buffer is the sole persistent and runtime text truth. Saving writes `Rope` bytes literally (preserving CRLF/LF and untouched formatting). Every mutation flows through an atomic `Transaction` with `Range<BufferOffset>` edits.
2. **Two core coordinate spaces**: Use strong newtypes `BufferOffset` (UTF-8 byte offset in `Rope`) and `DisplayOffset` / `DisplayPoint` (post-`DisplayMap` projection). Never pass raw `usize` across layers. UTF-16 exists **only** at the OS/GPUI `EntityInputHandler` boundary via `Rope`'s $O(\log N)$ UTF-16 summary.
3. **One parser across the whole product (`pica-markdown`)**: Live WYSIWYG, source mode, structural editing commands, diagnostics, HTML/PDF/Pandoc export, and future LSP/AI tools must all consume the same incremental lossless Green/Red CST. Never add a second Markdown parser or regex preprocessor.
4. **Incremental equivalence**: Incremental CST reparsing must produce a Green Tree, `ReferenceIndex`, and `DiagnosticSet` 100% identical to a full reparse from scratch. Verify with property-based random-edit fuzzing.
5. **Unclosed fence/math contract**: Combine **container-aware auto-closing pair transactions** (with guardrails against duplicate closing fences) on input with **strict spec parsing + single non-cascading `VMD001`/`VMD002` diagnostic + multi-strategy QuickFix `CodeAction`s** when malformed. Never mutate standard grammar rules to hide errors.
6. **Single GPUI `EditorView` & unified virtualization**: One `EditorView` entity owns one `FocusHandle` and one `EntityInputHandler` for the entire document. Both `LiveWysiwyg` and `RawSource` share `DisplayMap` + `HeightSumTree` + `ShapedLine` LRU caching so mode switching is $O(1)$ and large files stay responsive. Complex widgets (2D tables, math/mermaid previews, images, popovers) mount only while in viewport.
7. **Workspace compilation boundaries**: Keep `pica-buffer`, `pica-markdown`, `pica-editor`, and `pica-export` strictly free of `gpui` dependencies. All core logic and editing commands must be unit- and fuzz-testable headlessly in pure Rust.

## Implementation order

Follow the milestones in `docs/architecture.zh-CN.md` §13:
- **M1**: `pica-buffer` + `pica-markdown`
- **M2**: `pica-editor` (headless state, commands, `DisplayMap`, `HeightSumTree`)
- **M3**: `pica-export` (CST-driven HTML / PDF / Pandoc JSON AST)
- **M4**: `pica-ui` (single `EditorView`, virtualization, IME, diagnostics UI)
- **M5**: Interactive Islands (2D tables, math/mermaid/image previews, popovers), workspace, theme/i18n, desktop packaging.

## Verification discipline

- Update `docs/` first if an architectural invariant, module boundary, or coordinate rule changes.
- Every bug fix or syntax feature requires a regression test covering UTF-8 / CJK / emoji / CRLF boundaries where applicable.
- Never claim checks pass without running them; never weaken assertions or hide failures behind fallback hacks.
