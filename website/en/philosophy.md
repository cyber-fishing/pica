# Design Philosophy & Restraint

Every architectural and visual decision in Pica follows one principle: **a writing tool should feel like quiet, fast, reliable paper — never a noisy dashboard competing for your attention.**

---

## 1. Why No Electron and No Proprietary Database

### File sovereignty first: plain `.md` is the only truth

Pica opens any local folder directly, plus standalone Single-File and Quick Note windows that require no workspace setup. You never import, migrate, or fear vendor lock-in.

- Comments live in `.pica-comments/` using W3C `TextQuoteSelector` anchors that re-locate automatically as prose evolves — **zero proprietary tags injected into `.md` files**.
- Layout preferences such as table column widths live in `.pica-meta/`, keeping Git diffs clean.
- Imported media files are organized by type under `.pica-assets/{images,audio,video}/` with a SHA-256 deduplication ledger (`ledger.json`).

### One lossless incremental engine instead of five parsers

Text truth lives in an immutable Copy-on-Write `Rope` (`pica-buffer`) paired with a lossless incremental Green/Red CST (`pica-markdown`, passing **652/652** CommonMark spec tests). Editing, Live Preview, Outline, Search, lossless formatting, portable export, and AI section edits all share that single tree:

- Saving preserves original `CRLF` / `LF`, BOMs, and untouched bytes verbatim.
- Human edits, formatting, and sandboxed plugin writes all commit as single undo transactions (`Cmd+Z / Ctrl+Z`).

### Pure Rust + Rune GPU, zero `unsafe`

The workspace enforces `#![forbid(unsafe_code)]` across all 19 crates. Text shaping, RaTeX math rendering, native vector Mermaid diagrams (`rune-mermaid`), and virtualized long-document lists all execute on the same native Rune GPU pipeline with zero embedded browser.

---

## 2. The Five UI Design Prohibitions (`#583`)

To resist the generic "rounded card stack + shadow + glassmorphism + rainbow pill" look common in modern apps, Pica enforces **five explicit prohibitions** directly in code and CI (`check-ui-invariants.py` and `layout_audit`):

1. **No card stacking**
   Avoid nested bordered rounded cards, floating shadows, and repetitive box grids. Build hierarchy through open whitespace, alignment, type scale, and crisp 1px hairlines.
2. **No decorative AI-style ornament**
   Strictly **0 gradients, 0 glows, 0 `backdrop_blur`, 0 `SystemMaterial::Popover` vibrancy, 0 `SPARKLE` icons, and 0 fake static audio waveforms**. Every visual element must carry real information.
3. **No mechanical layouts**
   Do not blindly center body text or split every form into equal 50/50 or 3-column/4-column boxes. Size fields proportionally to their content, and give data views a clear typographic focal point.
4. **No color or typeface sprawl**
   Limit the interface to **cool-slate neutrals + one restrained accent + semantic warning/danger**, and at most **two typeface families** (sans + mono). Dark-mode semantic fills use opaque OKLCH surface mixing (`mix_surface` / `callout_colors`) so dark surfaces never blow out into harsh translucent slabs.
5. **No cookie-cutter templates**
   Each view is laid out around its reading order and primary action rather than forced into a uniform KPI/card template.

::: tip Enforced in CI, not just prose
Static ratchets block `.backdrop_blur(`, `SystemMaterial::Popover`, and `glyphs::SPARKLE` at `0/0` before compilation, while `layout_audit::ergonomics` verifies typographic monotonicity, borderless indicators, dark/light tone calibration, and anti-squeeze geometry on every rendered test frame.
:::

---

## 3. Non-Squeezing, Non-Jumping, Flash-Free Rich Editing

Three subtle bugs ruin flow in most Markdown editors; Pica treats them as hard invariants:

- **Never crush the editor column when previewing formulas or Mermaid**: `compute_page_column_geometry` collapses cosmetic side margins responsively as pane width tightens, and `resolve_preview_dock` chooses Right vs. Bottom docking automatically (wide landscape `flowchart LR` docks bottom; portrait `flowchart TD` hugs its intrinsic width without dead void), paired with a 1-click Right/Bottom toggle and a zero-rebuild drag handle.
- **Never jump back to top on deep clicks**: `document-scroll` stays permanently mounted under a fixed-key host (`document-preview-host -> document-preview-row`), so opening, toggling, or closing a live preview never resets deep scroll position.
- **Zero full-page flash while typing**: Tables and Mermaid islands key off `VirtualHeightTable::stable_id` (surviving double-Enter structural splits), and Math, Mermaid, and syntax highlighting all use **Stale-While-Revalidate** so keystrokes never flash blank or fall back to loading skeletons.

---

## 4. Why AI Collaboration Must Be CLI-First + Human-Confirmed

- **Injected protocol, zero fragile GUI automation**: Agents run `pica --skill` and `pica op capabilities --json` to discover exact version-pinned schemas and run mock dry-runs (`pica op test` / `pica op mock`) without touching real files.
- **Safe concurrency**: Every write carries a real `revision`; `--dry-run` previews exact diffs; `pica op cow` isolates concurrent multi-agent edits via Copy-on-Write branches and 3-way merge.
- **Human final sign-off**: In default `inline-review` mode, agent edits land in live memory for hunk-by-hunk Keep / Undo and are never written to disk until you accept.
