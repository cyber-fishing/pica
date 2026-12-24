# Workspaces, Knowledge & Media

Pica brings multi-note navigation, non-intrusive reviews, glossaries, and native media viewing together while keeping your folder structure completely plain and portable.

<PicaShot src="/images/knowledge-compare.png" alt="Pica split-pane knowledge comparison" />

---

## File Tree, Folder Gallery & 4-Pane Splits

- **File Tree**: Tree expand and drill-down navigation, pinned favorites, drag-and-drop moves, CRUD operations, and `.gitignore` / `.picaignore` visibility toggles.
- **Folder Gallery & List**: Open the Gallery view from the sidebar or location bar to browse excerpt cards or compact tabular rows with shared sorting.
- **Tabs & up to 4 Split Panes**: Drag to reorder tabs, jump with number keys, navigate Back/Forward, and reopen closed tabs. Split panes track independent view modes, carets, and scroll offsets while sharing the live buffer and undo history for the same note.
- **Unified Quick Open & Full-Text Search**: `⌘P / Ctrl+P` combines `All / Files & Headings / Full Text` tabs to match paths, headings, and line-numbered body snippets with direct jump-to-line; the titlebar Command Palette uses a dedicated `>_` glyph; the Empty Workspace Stage and Command Palette both open the interactive `Pica-Starter-Guide.md`.
- **Refactored Task Center Tab**: Dedicated Tasks tab with `All / Agent / Export / Sync & Scan / Attention` filters, quiet grouping, and 1-primary-action collapsed rows; concurrent background tasks collapse into one bottom-right aggregate pill.

---

## Non-Intrusive Comments (`.pica-comments/`)

<PicaShot src="/images/comments-thread.png" alt="Pica non-intrusive comments sidebar" />

- Select any passage and press `⌘⇧M / Ctrl+Shift+M` to open a comment thread with replies, resolve/reopen states, and filters.
- Threads are stored in `.pica-comments/` with **zero custom markup added to `.md` files**.
- Anchors use W3C `TextQuoteSelector` (exact quote + prefix/suffix context) so comments re-anchor cleanly when prose changes and remain readable even if the original passage is deleted.

---

## Glossary Vault (`.pica-glossary/`) & Footnotes

- Supports standard footnotes (`[^id]`), abbreviation definitions (`*[Term]: definition`), and explicit inline references (`[[term:Term|label]]`).
- Workspace `.pica-glossary/` (compatible with `.pica-glossary.md`) and an optional global glossary run through an Aho-Corasick matcher handling 2,000+ terms in milliseconds.
- Click highlighted terms to view definitions, capture new terms, mark terms mastered, or jump to full term notes; export supports `plain`, `footnotes`, and `appendix` modes.

---

## Managed Media Vault (`.pica-assets/`) & Housekeeping

- Pasted, picked, or dropped images (including SVG), audio, and video are stored under `.pica-assets/{images,audio,video}/` with a SHA-256 deduplication ledger (`ledger.json`).
- Inline images support drag-to-resize (`![alt|width]` or `<img width>`) and reserve intrinsic aspect ratios upfront to eliminate scroll layout jumps.
- **Consolidate scattered media**: Preview and move scattered assets into `.pica-assets/` while rewriting links cleanly (`pica media collect --dry-run` or **Settings → Statistics → Maintenance**).
- **Orphan GC & empty folder cleanup**: Reclaim unreferenced assets (`pica media gc`) and remove nested empty folders (`pica clean`) while strictly protecting `.git` and `.pica-*`.

---

## Native PDF & Resource Viewer

- **Pure-Rust PDF reader (`hayro`)**: Open PDFs alongside notes in split panes with continuous scroll, zoom, page jump, and `[citation](paper.pdf#page=3)` deep links.
- **Standalone image / audio / video tabs**: High-refresh zoom/pan and adjacent-image navigation for images; native Rune audio/video playback with auto-pause on tab hide and saved playback positions, kept strictly outside text `Rope`s.

---

## Local History & Disk Conflict Diff

- Opening and saving automatically store deduplicated local snapshots; inspect full-file, inline, or side-by-side diffs and restore individual hunks or whole notes (undoable with `⌘Z`).
- External modifications (e.g. from Git or another editor) surface a non-blocking banner with side-by-side compare, reload, keep-local, or save-copy actions.
