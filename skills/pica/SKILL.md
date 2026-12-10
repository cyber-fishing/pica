---
name: pica
description: Control the running Pica Markdown workbench or edit Markdown workspaces cleanly via the `pica` CLI (live-first over local Unix IPC with automatic lossless-CST headless fallback).
---

# Pica CLI Control Skill

Use the `pica` CLI as the single interface for reading, linting, searching, editing, styling, backing up, managing media, exporting, and controlling a Pica Markdown workspace.

## Core Model

1. **Live-first, inline review by default, headless fallback**:
   - When **Pica desktop** is running on the target workspace, `pica doc ...`, `pica ui ...`, `pica proposal ...`, and `pica call ...` talk directly to the desktop's local current-user Unix socket (`pica-ipc`) and operate on the **exact live in-memory `Rope` and lossless CST** (including unsaved edits, undo history, and inline Keep/Undo change tracking).
   - Default desktop write mode is **`inline-review`**: routine edits apply directly into live memory (zero stale chains across sequential edits), stay off disk until kept, and appear in the editor's compact Inline Review Bar (`Keep all` / `Revert all` + per-block `Keep` / `Undo`). Destructive renames and export overwrites still confirm before applying.
   - When Pica desktop is not running (or open on a different folder), `pica doc ...` and `pica call ...` automatically fall back to headless disk mode using the same CST engine.
   - Pass `--live` to require a live desktop connection (never fall back), or `--headless` to force disk-only mode.
2. **Always use `--json` for structured agent workflows** so revision tokens, heading slugs, byte spans, and proposal IDs are exact.
3. **Optimistic revision locking**:
   - Read a document first (`pica doc read <path> --json`) to capture its `revision` token.
   - Pass `--revision <REV>` on edits (`edit-section`, `set-frontmatter`, `fix`, `doc_apply_edits`, `doc_edit_table`). If a human edited the file meanwhile, Pica returns `REVISION_CONFLICT` instead of clobbering their work.

## Command Quick Reference

### 1. Inspect Live Desktop & Open Files
```bash
# Check if Pica desktop is running, active workspace, open tabs, write mode, pending proposals
pica status --json

# Open a workspace folder or standalone document in the running desktop
pica open /path/to/workspace/or/note.md --json
```

### 2. Inspect & Navigate Live UI (`pica ui`)
```bash
# Read active document path, revision, cursor/selection, heading_breadcrumbs, surrounding_blocks, nearby_media, and active_inline_changes
pica ui context --workspace . --json

# Jump & scroll the desktop editor to a heading slug or UTF-8 byte offset
pica ui reveal notes/design.md --section architecture --workspace . --json
pica ui reveal notes/design.md --offset 420 --workspace . --json

# Switch Live Preview / Raw Source / Locked Read-Only projection, focus, save, close tabs, inspect layout health, or manage inline Agent changes
pica ui projection live --workspace . --json
pica ui projection raw --workspace . --json
pica ui projection reading --workspace . --json
pica ui save --workspace . --json
pica ui save --all --workspace . --json
pica ui focus notes/design.md --workspace . --json
pica ui close notes/design.md --workspace . --json
pica ui audit --json
pica ui changes --workspace . --json
pica ui keep --workspace . --json               # keep all inline changes (or --file <PATH> / --id <ID>)
pica ui revert --workspace . --json             # revert all inline changes (or --file <PATH> / --id <ID>)
```

### 3. Inspect & Customize Styles, Fonts, and Presets (`pica style`)
Edits persist atomically to `settings.toml` (`PICA_CONFIG_DIR` honored) and immediately reload the running Pica desktop over local Unix IPC (`ui_reload_settings`).

```bash
# Inspect active theme, accent, font families, and [styles.*] overrides (or export TOML)
pica style get --json
pica style get --toml

# List and apply curated non-green style presets
pica style presets --json
pica style preset technical --json    # default | technical | academic | warm-reading | focus-contrast

# Customize accent, fonts, or individual syntax block/inline properties (accepts #RRGGBB or semantic tokens)
pica style set accent coral --json
pica style set strong.color "#E5A93C" --json
pica style set h1.border_left 3 --json
pica style set typography.font_family "Georgia, PingFang SC, serif" --json
pica style set typography.mono_font_family "JetBrains Mono, ui-monospace" --json

# Reset a single syntax target or all custom styles back to defaults
pica style reset h1 --json
pica style reset --json
```

### 3b. Pure-Markdown Artifact Publishing & AI Prompts (`pica prompt`, `pica artifact`)
Use this standard **3-step AI publishing workflow** whenever generating reports, briefs, research notes, paper reviews, or meeting notes for Pica:

1. **Read the user's template prompt & active Pica syntax rules** (`pica prompt show`):
   ```bash
   # List all configured templates (built-in: daily-brief, tech-research, paper-reading, meeting-notes, plus user templates)
   pica prompt list --json

   # Export the template's writing prompt + automatically injected Pica syntax cheat-sheet
   # (Callouts, RaTeX math, Mermaid, ==highlight==, *[Term]: glossary, footnotes, local media rules)
   pica prompt show daily-brief --workspace . --json
   ```
2. **Generate pure Markdown** strictly following the template's writing instructions, required Frontmatter keys (e.g. `title`, `date`, `tags`), required headings, and workspace-relative image paths.
3. **Validate and publish to Pica** (`pica artifact publish`):
   ```bash
   # Optional pre-flight check without writing files
   cat report.md | pica artifact publish --template daily-brief --id 2026-12-11 --dry-run --workspace . --json

   # Validate via Pica CST, publish to the template's target path, record revision history,
   # and open immediately in the running Pica desktop window with a subtle top micro-toast
   cat report.md | pica artifact publish --template daily-brief --id 2026-12-11 --open --workspace . --json

   # Re-publishing with the same --id bumps version (v1 -> v2 -> ...) and retains prior snapshots
   pica artifact publish report-v2.md --template daily-brief --id 2026-12-11 --open --workspace . --json
   ```
   - If required Frontmatter fields, required headings, or referenced local images are missing/broken, `pica artifact publish` exits with code `1`, prints a structured checklist of missing items, and **never** writes a partial file.
   - Companion artifact commands:
     ```bash
     pica artifact list --workspace . --json            # List published artifacts, versions, and paths
     pica artifact open 2026-12-11 --workspace . --json # Open artifact by ID in running Pica desktop
     pica artifact diff 2026-12-11 --workspace . --json # Unified diff between latest and previous version
     ```

### 4. Semantic Document Operations (`pica doc`)
All `pica doc` commands accept `--workspace <DIR>`, `--json`, `--live | --headless`, `--mode <read-only|inline-review|review-required|auto-apply>`, and `--client <NAME>` (shown in the desktop's inline diff badge, Task Center `Agent · <name>`, and Review Center).

```bash
# List workspace entries
pica doc list --workspace . --json
pica doc list notes --workspace . --json

# Read document (whole file, single heading section, 1-based line range, or strict document-order multimodal segments)
pica doc read notes/guide.md --workspace . --json
pica doc read notes/guide.md --section setup --workspace . --json
pica doc read notes/guide.md --start-line 1 --end-line 40 --workspace . --json
pica doc read notes/guide.md --multimodal --workspace . --json
pica doc read notes/guide.md --multimodal --embed-images --section architecture --workspace . --json

# Structured cross-file search returning heading_path, section_slug, block_kind, and section_images
pica doc search "pipeline" --workspace . --json

# Inspect structure, frontmatter, backlinks, Pandoc AST, and diagnostics
pica doc outline notes/guide.md --workspace . --json
pica doc frontmatter notes/guide.md --workspace . --json
pica doc backlinks notes/guide.md --workspace . --json
pica doc diagnostics notes/guide.md --workspace . --json
pica doc ast notes/guide.md --workspace . --json

# Create a note (inline, from file, or via --stdin)
pica doc create notes/new.md --content "# New Note\n" --workspace . --json

# Atomically edit a heading section (`replace`, `append`, `prepend`, `insert-after`)
pica doc edit-section notes/guide.md \
  --revision 1 \
  --section setup \
  --op replace \
  --stdin \
  --client "agent" \
  --workspace . --json <<'EOF'
Updated setup instructions with lossless formatting.
EOF

# Patch or remove YAML/TOML frontmatter keys
pica doc set-frontmatter notes/guide.md \
  --revision 2 \
  --patch-json '{"status":"reviewed","tags":["spec"]}' \
  --remove draft \
  --workspace . --json

# Apply all safe VML lint fixes atomically
pica doc fix notes/guide.md --revision 3 --workspace . --json

# Rename/move a note and automatically rewrite every incoming/outgoing Markdown link via CST
pica doc rename notes/old.md notes/new.md --workspace . --json
```

### 5. Review Queue (`pica proposal`)
When the desktop is in `review-required` mode, write commands queue an exact diff proposal in the Agent Review Center instead of mutating immediately.

```bash
pica proposal list --workspace . --json
pica proposal show 1 --workspace . --json
pica proposal accept 1 --workspace . --json
pica proposal reject 1 --workspace . --json
```

### 6. Universal Control-Plane Escape Hatch (`pica call`)
Use `pica call <COMMAND> --args-json '<JSON>'` for fine-grained CST operations such as byte/line-range edits (`doc_apply_edits`), 2D table edits (`doc_edit_table`), single diagnostic quick fixes (`doc_apply_quickfix`), batch workspace fixes (`workspace_apply_safe_fixes`), or `doc_export`.

```bash
# Edit a pipe table cell atomically
pica call doc_edit_table --workspace . --json --args-json '{
  "path": "notes/spec.md",
  "expected_revision": 4,
  "table_index": 0,
  "op": { "type": "set_cell", "row": 1, "column": 2, "text": "Done" }
}'
```

### 7. Unified Media Vault, Backup & Workspace Maintenance (`pica media`, `pica backup`, `pica clean`)
```bash
# Inspect `.pica-assets/{images,audio,video}/` vault health, orphan count, and total size
pica media status --workspace . --json

# Consolidate scattered local media into `.pica-assets/` and rewrite Markdown/HTML links losslessly
pica media collect --workspace . --json

# Remove unreferenced orphaned assets from `.pica-assets/`
pica media gc --workspace . --json

# Attach a published CDN/public URL mapping to a media entry's SHA-256 provenance record
pica media set-url --workspace . --hash sha256:... --profile default --url https://cdn.example.com/a.png --json

# Embedded content-addressed deduplicated backup & sync (Local / S3 / R2 / OSS / MinIO / WebDAV)
pica backup status --workspace . --json
pica backup run --workspace . --json
pica backup sync --workspace . --json
pica backup list --workspace . --json
pica backup gc --workspace . --json

# Safely remove empty directories (protecting `.git`, `.pica-*`, hidden dotdirs, symlinks)
pica clean --workspace . --dry-run --format json
pica clean --workspace . --format json
```

### 8. Fast Workspace Batch & Export Tools
```bash
pica search "query" --workspace . --format json
pica check --workspace . --format json
pica format --workspace . --write notes/guide.md

# Pure-Rust lossless portable Markdown export with custom media directory (zero Pandoc required)
pica export notes/guide.md --to markdown --portable --assets-dir ./media -o out/guide.md
pica export notes/guide.md --to markdown --portable --assets-dir ./media --split-media-by-kind -o out/guide.md

# Multi-format export (HTML/PDF/DOCX/EPUB/Typst/LaTeX/PPTX) & static site publishing
pica export notes/guide.md --to pdf -o out/guide.pdf
pica export-site --workspace . -o out/site
pica publish-site --workspace . --branch gh-pages
```

## Recommended Agent Editing Loop

1. Run `pica status --json` to see if the desktop is open and what document is active.
2. Run `pica ui context --workspace . --json` or `pica doc outline <path> --json` + `pica doc read <path> --multimodal --json` to read text and images in exact document order and capture `revision`.
3. Prefer semantic edits (`pica doc edit-section`, `pica doc set-frontmatter`, `pica call doc_edit_table`, `pica doc rename`) over rewriting whole files so CST formatting, links, and undo history stay intact.
4. Pass `--client "<your-name>"` so Pica attributes the edits in the Inline Review Bar, Task Center (`Agent · <name>`), and Review Center.
5. Verify with `pica doc diagnostics <path> --json` (or `pica check --workspace . --format json`).
