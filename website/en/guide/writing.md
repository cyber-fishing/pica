# Writing, Rich Blocks & Live Split

Pica lets you switch between three views on the exact same `.md` buffer without leaving the keyboard:

- **Live Preview (WYSIWYG)**: Default writing mode — formatted typography with automatic inline syntax reveal under the caret.
- **Source**: Clean monospace raw Markdown with left line numbers and low-distraction syntax coloring.
- **Reading**: Read-only lock that keeps selection, copy, find, section/fold collapse controls, and rich diagram/math interaction active, sharing the exact same vertical blank-line rhythm as Live Preview (0px vertical drift across modes).

---

## Full Markdown & Input Ergonomics

- **Spec-faithful Markdown**: CommonMark **652/652** compliant, with GFM task lists, strikethrough, autolinks, collapsible YAML/TOML Frontmatter, `==highlight==`, super/subscript, callouts, and footnotes.
- **Smart pairing & IME protection**: Selecting text and pressing `*`, `~`, `=`, `$`, `` ` ``, or paired Latin/CJK quotes wraps the selection cleanly; auto-pairing freezes during active CJK IME composition (Preedit) so pinyin segmentation is never interrupted.
- **Zero-jitter left-margin source line rail & heading badges**: Live and Reading modes offer `Off / FocusHover / SubtleAlways` read-only source line numbers (exact `0px` horizontal jitter, narrow-split backoff, click-to-copy `file:line`) plus configurable heading badge placement (`Trailing / MergedMargin / Hidden`).
- **Configurable IME & Caps Lock indicator**: Choose display mode (`Off / OnSwitch / Always`) and placement (`Caret / Corner`) in **Settings → Editor**; hides immediately on window/editor blur, and `OnSwitch` auto-hides after ~2.5s.
- **Large document virtualization**: Documents over 64 blocks switch automatically to viewport-windowed virtual rows; over 2,048 blocks use sampled off-screen height estimates for instant jumping.

---

## RaTeX Math & Native GPU Mermaid Live Split

Clicking any display math block (`$$ ... $$`) or Mermaid block (```` ```mermaid ````) in Live Preview reveals its raw source in place and opens a **non-overlapping docked live preview**:

1. **Anti-squeeze reading column**: Side margins collapse responsively when the right preview opens so active code and prose retain comfortable editing width.
2. **Adaptive docking**:
   - Wide landscape diagrams (`flowchart LR`, Gantt) and narrow viewports automatically dock at the **bottom** so both source code and diagram keep full horizontal width.
   - Portrait diagrams (`flowchart TD`) and display equations on wide panes dock on the **right**, hugging the diagram's intrinsic width instead of wasting dark void.
3. **Manual toggle & live drag resize**:
   - Click **Bottom / Right** in the preview header to switch placement in one click.
   - Drag the left-edge separator on a right-docked preview for 120Hz zero-rebuild width resizing; **double-click the handle to reset to auto-fit width**.
   - Click **Done** or move the caret outside the block to dismiss the preview.
4. **Scroll position invariant**: Opening, toggling Right/Bottom, resizing, or closing a preview deep inside a long document never resets the left editor back to the top.
5. **Interactive Mermaid & Stale-While-Revalidate**: Reading mode supports GPU vector zoom/pan, node hover highlight, and 1-click PNG export; editing keeps the previous rendered frame visible while recomputing so keystrokes never flash blank.

---

## Continuous 2D Table Editing

GFM tables render as a true 2D grid:

- Columns auto-size proportionally to content and support live divider dragging (persisted in `.pica-meta/`, never mutating Markdown source).
- Cells support inline math, links, footnotes, and images.
- Pressing `Tab` or `Enter` in the final cell extends the table smoothly; the table menu previews exact row/column deletions and alignments before you click.

---

## Syntax Highlighting & Lossless Formatting

- **Code blocks**: Asynchronous Tree-sitter highlighting with Stale-While-Revalidate (zero white flashes while typing), plus per-block language picker, soft-wrap toggle, fold toggle, and 1-click copy.
- **Parallel cached diagnostics & constructive formatting**: Multi-core cached workspace scans cover 22 rules (including `VMD007`–`VMD009`, `VMD105`–`VMD106`) with reverse local-asset invalidation; `⌥⇧F / Alt+Shift+F` or `pica format` supports Level 1 strict and Level 2 constructive formatting (grapheme-aware CJK/Emoji/math table widths, block blank-line isolation, optional CJK spacing) with single-block `--block-ref` incremental verification inside a single undo transaction.
