# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project overview

Pica is a portable, native Markdown desktop editor written in Rust 2024 with GPUI (`gpui-pre`/`gpui-pre-platform` pinned to 0.3.9). It is a single binary crate, not a workspace, and does not use Electron, Tauri, or a WebView for editing. It supports block-based rendered editing, raw Markdown source editing, HTML export, and Chromium-backed PDF export on macOS, Windows, and Linux.

Rust 1.92 or newer is required, along with the platform-native dependencies needed by GPUI.

## Documentation

- `docs/README.md` is the target-design documentation index; current implementation differences are appendices, not the architectural goal.
- `docs/architecture.zh-CN.md` defines the final native editor architecture: unified syntax data, native documents, block projections, measurement, coordinates, and diagnostics.
- `docs/markdown-frontend.zh-CN.md` defines the final lossless lexer, layered parser, CST, native adapter, raw fallback, and source-analysis contracts.
- `CONTRIBUTING.md` contains the collaboration workflow, current verification commands, known failures, and change checklist. Keep target design separate from temporary implementation status.

## Common commands

```bash
# Run the native app; multiple Markdown paths open in separate windows
cargo run -- path/to/file.md
cargo run -- --help

# Build
cargo build --locked
cargo build --release --locked

# Full test sweep, excluding the known independent Cut/Undo SIGSEGV case
cargo test --locked -- \
  --skip cross_block_cut_writes_markdown_deletes_range_and_undo_restores

# Run tests whose full names contain a substring
cargo test <test_name_substring> -- --nocapture
# Example: run updater tests
cargo test updater --locked

# Formatting and linting
cargo fmt --all
cargo fmt --all -- --check
cargo clippy --all-targets --all-features --locked
```

Tests are primarily co-located with source modules. Large GPUI integration/regression suites live in `src/editor/tests.rs` and `src/components/block/runtime/tests.rs`; parser, serializer, theme, configuration, export, updater, and utility tests are inline in their respective modules.

For local macOS packaging, run `./scripts/create_macos_app_dist.sh`, then optionally `./scripts/create_macos_pkg_dist.sh <version>`. The app script rebuilds release output and replaces `dist/`.

Default Cargo features enable core, official-language, and config-language Tree-sitter highlighting plus native HTML parsing. The reduced-feature command `cargo check --no-default-features --locked` currently fails in `src/components/markdown/code_highlight.rs` because optional Tree-sitter items are not fully guarded. Do not report that build or the excluded Cut/Undo test as passing.

## Core editing architecture

### Document lifecycle

- `src/main.rs` parses CLI/updater arguments, initializes global preferences, i18n, theme, fonts, HTTP, keybindings, menus, and update handling, then opens one window per input file. `src/app_menu.rs` owns window creation and application-level action routing.
- `Editor::from_markdown` in `src/editor/mod.rs` normalizes line endings and delegates import to `src/editor/document.rs`. Import uses a custom line-oriented block parser, not a direct `pulldown-cmark` AST conversion.
- Persistent syntax state is held in `BlockRecord` and `InlineTextTree` (`src/components/block/state.rs`, `src/components/markdown/inline.rs`). The live `Block` GPUI entity adds focus, selection/IME, layout, projection, highlighting, and other transient runtime caches.
- `DocumentTree` (`src/editor/tree.rs`) is the sole owner of root order and parent/child structure. Blocks handle local text edits but emit `BlockEvent`; `Editor` subscribes to every block and centralizes structural changes in `src/editor/events.rs`.
- Rendered saves serialize the block tree into canonical Markdown. Source saves write the raw source buffer literally. Entering source mode therefore exposes canonical serialization rather than necessarily the original imported bytes; returning to rendered mode reparses the source buffer (`src/editor/window_state.rs`, `src/editor/persistence.rs`).
- Unsupported or unsafe syntax is preserved through raw-source fallback blocks rather than approximated. Preserve this behavior when extending parsing.

### Invariants that span modules

- Route every structural mutation through `DocumentTree`, preferably `with_structure_mutation`, so metadata and the visible DFS snapshot rebuild once per batch. The rebuild normalizes invalid nesting and refreshes parent/content UUID links, list ordinals, render depth, ancestry, and lookup indexes together.
- Cross-mode selection and undo use UTF-8 **byte offsets in canonical source**, not character indices or block-local display offsets. `src/editor/source_mapping.rs` must reproduce serialization prefixes, indentation, fences, tables, and root separators. Undo stores complete source text plus source-coordinate selection and reparses on rendered-mode restoration.
- A syntax-affecting change may need coordinated updates to the importer (`editor/document.rs`), block/tree serializers, source mapping, inline model, and export pipeline. Changing only rendering or only serialization can break round trips, source-mode switching, selection restoration, or undo.
- Table cells are independent `Block` entities registered in `Editor::table_cells`; they are not document-tree nodes. Runtime edits must be copied back to the table's serializable `TableData`.
- Image-reference, link-reference, and footnote registries are shared through `Arc` and distributed to both tree blocks and table cells by `src/editor/runtime_context.rs`.
- Large-document rendering has two distinct mechanisms: `DocumentTree`'s full visible-order snapshot and viewport windowing in `editor/render.rs`/`editor/window_state.rs`. Row measurements are keyed by block identity and width; structural changes must not reuse stale row indexes. The focused row stays mounted separately to preserve its caret.

## Supporting subsystems

- `src/components/markdown/` contains the live editor's inline, link, image, footnote, table, HTML, paste, and Tree-sitter highlighting logic. `src/components/block/` connects those models to GPUI input, interaction, rendering, and runtime state.
- `src/components/markdown/commonmark/` contains the lossless CommonMark CST and native adapter work. Production import remains in `editor/document.rs`; keep it functional until semantic and editing regressions pass.
- `src/export/` is a separate browser-oriented pipeline: it starts from saved Markdown, preprocesses editor-specific constructs, and uses `pulldown-cmark` for HTML. PDF reuses themed print HTML and drives a local Chrome/Chromium/Edge installation through `chromiumoxide`; `CHROME` can select the browser executable. Live-editor parsing and export parsing are intentionally different and both need consideration for syntax changes.
- `src/theme/` and `src/i18n/` expose global managers used by rendering and menus. Imported JSON/JSONC packs are partial configurations: themes inherit their selected built-in base, while missing language strings fall back to English. Normalized persisted packs are strict JSON. Keep visual tokens out of editor logic and UI text in i18n rather than hard-coding either.
- `src/config/` owns TOML preferences, customizable keybindings, recent files, imported packs, and the preferences window. User state lives under the platform `ProjectDirs` directory for `com.shihuaidexianyu.Pica` (`config.toml`, `.history`, `themes/`, and `languages/`). Examples are in `assets/custom-theme.example.jsonc` and `assets/custom-language.example.jsonc`.
- `src/components/actions.rs` defines GPUI actions and shortcut mapping; `src/app_menu.rs` builds menus and dispatches window-level commands. Block editing bindings use the `"BlockEditor"` context, while window/menu commands are global.
- `src/editor/workspace.rs` implements the workspace file tree and outline; `src/net/` handles remote images and update manifests; `src/updater/` implements verified download, extraction, guarded installation, and native handoff.

## Contribution constraints

The project favors small patches and incremental extension of the existing parser/runtime model over wholesale replacement. Preserve raw Markdown fallback and canonical round-trip behavior when adding syntax.
