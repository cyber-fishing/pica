---
name: pica
description: Control the running Pica Markdown workbench, warm background daemon, or Markdown workspaces via the single `pica` CLI (cross-platform local IPC with live-first Desktop -> Daemon -> Headless fallback, lossless CST editing, `--dry-run`, and inline Keep/Undo review).
---

# Pica CLI Agent Skill

Use the `pica` CLI as the single interface for reading, searching, tagging, linting, editing, styling, publishing artifacts, watching, backing up, managing media, and exporting a Pica Markdown workspace.

## Core Architecture

1. **Three-tier live-first routing (macOS, Linux, Windows)**:
   - **Desktop live host (priority 1)**: When Pica Desktop is open on the target workspace, `pica` talks over local per-user IPC (`0600` Unix socket on macOS/Linux; authenticated `127.0.0.1` loopback on Windows) and operates directly on the live in-memory `Rope` and lossless CST (including unsaved text, undo history, and inline Keep/Undo review).
   - **Warm background daemon (priority 2)**: When Desktop is closed (or open on another folder) and `pica daemon` is running, `pica` automatically routes to the warm daemon's in-memory `WorkspaceSession`, `WorkspaceIndex`, and pre-parsed `SyntaxTree`s so consecutive searches and outlines respond in milliseconds without cold disk scans.
   - **Headless disk fallback (priority 3)**: When neither Desktop nor Daemon is running, `pica doc ...` falls back cleanly to one-shot lossless CST execution on disk.
   - Pass `--live` to require a live Desktop connection, or `--headless` to force one-shot disk execution.
2. **Safe writes by default (`--dry-run`, `--json`, optimistic revisions)**:
   - Always pass `--json` in agent workflows so revisions, heading slugs, byte offsets, diff hunks, and error codes are machine-readable.
   - Every write command (`doc create`, `edit-section`, `edit`, `insert`, `replace`, `delete`, `set-frontmatter`, `fix`, `rename`, `comment add/reply/resolve/reopen/delete`, `format`, `clean`, `style`, `plugins enable/disable`, `export`, `export-site`, `publish-site`, `backup init/run/sync/restore/gc`, `media`, `artifact publish`, `glossary add`, `call`) supports `--dry-run` to return exact diff hunks, file plans, or validation checklists with **zero disk or live-buffer mutation**.
   - Read first (`pica doc read <path> --json` or `pica doc context <path> --json`) to capture the opaque `revision` token, and pass `--revision <REV>` on writes so concurrent human edits return `REVISION_CONFLICT` instead of being clobbered.
   - Default live Desktop write mode is **`inline-review`**: routine edits land in live memory (off disk until kept) with per-block `Keep` / `Undo` controls and a compact Inline Review Bar.

---

## Recommended End-to-End Agent Writing Workflow

Follow this 5-step loop when researching existing notes, drafting a new section, and handing off to the user for review:

```bash
# 0. Inspect live Desktop / start warm background daemon if Desktop is closed
pica status --json
pica daemon start --workspace . --json   # optional when Desktop is closed

# 1. Discover canonical workspace tags (frontmatter + inline #tags via CST)
pica doc tags --workspace . --json

# 2. Read reference note context + referenced local images in exact CST reading order
pica doc context notes/reference.md --section architecture --workspace . --json
# Or inspect whole document / line range with multimodal segments:
pica doc read notes/reference.md --multimodal --workspace . --json

# 3. Preview metadata updates & new section edits with --dry-run (zero mutation!)
pica doc metadata suggest notes/draft.md --workspace . --json
pica doc set-frontmatter notes/draft.md \
  --revision <REV> \
  --title "Design Overview" \
  --summary "Concise one-sentence summary." \
  --tags "architecture,rust" \
  --dry-run --workspace . --json

pica doc edit-section notes/draft.md \
  --revision <REV> \
  --section overview \
  --op append \
  --dry-run \
  --stdin --workspace . --json <<'EOF'
### Key Decisions

- Keep the lossless CST as the single source of truth.
EOF

# 4. Write into live Desktop inline review (omit --dry-run; use --client for attribution)
pica doc edit-section notes/draft.md \
  --revision <REV> \
  --section overview \
  --op append \
  --mode inline-review \
  --client "agent" \
  --stdin --workspace . --json <<'EOF'
### Key Decisions

- Keep the lossless CST as the single source of truth.
EOF

# 5. Wait for user confirmation / observe live review & save state
pica ui changes --workspace . --json
pica watch --workspace . --json --once --timeout 60
```

> Tell the user which file and section were updated so they can click **Keep** / **Undo** in the editor's Inline Review Bar (or review queued proposals via `pica proposal list --json` in `review-required` mode). Never force-keep or overwrite without user confirmation unless explicitly asked.

---

## Command Reference

### 1. Background Daemon (`pica daemon`)
Keep a workspace warm in memory for high-frequency CLI/agent sessions when Desktop is closed:

```bash
pica daemon start --workspace . --json
pica daemon status --json
pica daemon stop --json
```

### 2. Status, Open & Event Stream (`pica status`, `pica open`, `pica watch`)
```bash
# Check live Desktop + background daemon status
pica status --json

# Open a folder or file in the running Desktop window
pica open /path/to/workspace/or/note.md --json

# Stream NDJSON workspace/save/active-doc/review events (supports --once and --timeout)
pica watch --workspace . --json
pica watch --workspace . --json --once --timeout 30
```

### 3. Pure-Markdown Artifact Publishing & AI Prompts (`pica prompt`, `pica artifact`)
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

### 3c. Standalone Local Glossary Vault & Agent Briefs (`pica glossary`)
Before annotating technical terms in daily briefs or research notes, query the user's local glossary vault (`.pica-glossary/` + legacy `.pica-glossary.md` + optional global vault in `settings.toml`):
- Skip re-explaining terms already marked `mastered: true`.
- Reference existing vault terms inline with `[[term:Term]]` or `[[term:Term|Display]]`; for brand-new ad-hoc terms, add `*[Term]: Concise definition` at the bottom of the brief (so the user can one-click save them in Pica).
- Run `pica glossary check` before publishing to ensure zero unresolved `[[term:...]]` shell references remain.

```bash
# List or filter terms (by tag, mastered/unmastered, or recently added)
pica glossary list --workspace . --unmastered --json
pica glossary list --workspace . --tag llm --limit 50 --json

# Search across canonical terms, aliases, tags, summaries, and study notes
pica glossary search "KV Cache" --workspace . --json

# Look up one canonical term or alias (returns `mastered` flag and full record)
pica glossary lookup "键值缓存" --workspace . --json

# Add or update a term note in `.pica-glossary/<slug>.md` (supports --dry-run)
pica glossary add \
  --term "KV Cache" \
  --summary "在自回归推理中缓存历史注意力键值对以加速解码。" \
  --aliases "键值缓存,Key-Value Cache" \
  --tags "llm,inference" \
  --source "daily/2026-12-11.md" \
  --workspace . --json

# Verify all `[[term:...]]` references in a brief resolve to document or vault definitions
pica glossary check daily/2026-12-11.md --workspace . --json

# Export with glossary mode (`plain` | `footnotes` | `appendix`)
pica export daily/2026-12-11.md --to markdown -o out.md --glossary-mode footnotes --workspace .
```

### 4. Semantic Reading, Search, Tags & Metadata (`pica doc`)
All `pica doc` commands accept `--workspace <DIR>`, `--json`, `--live | --headless`, `--mode <read-only|inline-review|review-required|auto-apply>`, and `--client <NAME>` (shown in the desktop's inline diff badge, Task Center `Agent · <name>`, and Review Center).

```bash
# List workspace files and folders
pica doc list --workspace . --json

# Workspace tag taxonomy (frontmatter + inline #tags via lossless CST)
pica doc tags --workspace . --json
pica doc tags --prefix "area/" --limit 20 --workspace . --json

# Active section + surrounding context + local images in exact CST reading order
pica doc context notes/guide.md --section setup --workspace . --json
pica doc context notes/guide.md --line 42 --window 3 --workspace . --json
pica doc context --workspace . --json   # uses live Desktop's active doc & caret line

# Read whole document, section, line range, or strict-order multimodal segments
pica doc read notes/guide.md --workspace . --json
pica doc read notes/guide.md --section setup --workspace . --json
pica doc read notes/guide.md --start-line 1 --end-line 40 --workspace . --json
pica doc read notes/guide.md --multimodal --embed-images --workspace . --json

# Structured cross-file search (heading breadcrumbs, section_slug, block_kind, section_images)
pica doc search "pipeline" --workspace . --json

# Outline, frontmatter, backlinks, Pandoc AST, and diagnostics
pica doc outline notes/guide.md --workspace . --json
pica doc frontmatter notes/guide.md --workspace . --json
pica doc backlinks notes/guide.md --workspace . --json
pica doc diagnostics notes/guide.md --workspace . --json
pica doc ast notes/guide.md --workspace . --json

# Suggest canonical title, summary, slug, and workspace-aligned tags via CST
pica doc metadata suggest notes/guide.md --workspace . --json
```

### 5. Lossless Editing & Metadata Updates (`--dry-run` supported on all writes)
```bash
# Create or overwrite a note
pica doc create notes/new.md --content "# New Note\n" --dry-run --workspace . --json
pica doc create notes/new.md --content "# New Note\n" --workspace . --json

# Edit a heading section (`replace`, `append`, `prepend`, `insert-after`)
pica doc edit-section notes/guide.md --revision 1 --section setup --op replace --stdin --workspace . --json <<'EOF'
Updated setup steps.
EOF

# Targeted byte/line edits (`insert`, `replace`, `delete`, or multi-edit `edit`)
pica doc insert notes/guide.md --revision 2 --line 10 --text "New line\n" --dry-run --workspace . --json
pica doc replace notes/guide.md --revision 2 --start 0 --end 12 --text "# New Title\n" --workspace . --json
pica doc delete notes/guide.md --revision 3 --start-line 20 --end-line 25 --dry-run --workspace . --json
pica doc edit notes/guide.md --revision 3 --edits-json '[{"range":{"start":0,"end":5},"replacement":"Hello"}]' --dry-run --workspace . --json

# Patch or remove YAML/TOML frontmatter atomically
pica doc set-frontmatter notes/guide.md \
  --revision 4 \
  --title "Guide" \
  --summary "Setup and usage guide." \
  --tags "docs,guide" \
  --remove draft \
  --dry-run --workspace . --json

# Apply safe VML lint fixes or rename/move with automatic CST link rewriting
pica doc fix notes/guide.md --revision 5 --dry-run --workspace . --json
pica doc rename notes/old.md notes/new.md --dry-run --workspace . --json
pica doc move notes/old.md notes/new.md --workspace . --json
```

### 5b. Zero-Intrusion Review Comments (`pica comment`)
Review and discuss Markdown notes via W3C `TextQuoteSelector` comment threads stored per-device under `.pica-comments/<device-id>/<doc-hash>.json` (strictly **zero `.md` byte mutation**; refused on standalone single files outside a folder workspace). All mutating subcommands support `--dry-run --json` with zero disk writes and auto-populate agent attribution via `--client` or env fingerprints (`CLAUDECODE`, `CODEX_SANDBOX`, `CURSOR_TRACE_ID`, `GEMINI_CLI`, `OPENCODE`, `AIDER_MODEL`):

```bash
# List threads with live relocated anchors (`exact` / `fuzzy` / `orphaned` + byte & line ranges)
pica comment list notes/guide.md --status open --workspace . --json

# Add a comment thread (auto-extracts 32-char prefix/suffix context when quote matches)
pica comment add notes/guide.md \
  --exact "lossless CST" \
  --body "Clarify how incremental reparsing preserves whitespace." \
  --dry-run --workspace . --json
pica comment add notes/guide.md \
  --exact "lossless CST" \
  --body "Clarify how incremental reparsing preserves whitespace." \
  --workspace . --json

# Reply, resolve, reopen, or tombstone-delete a thread (all support --dry-run --json)
pica comment reply notes/guide.md --thread cmt-... --body "Added a diagram in section 2." --workspace . --json
pica comment resolve notes/guide.md --thread cmt-... --workspace . --json
pica comment reopen notes/guide.md --thread cmt-... --workspace . --json
pica comment delete notes/guide.md --thread cmt-... --workspace . --json
```

### 6. Live Desktop UI, Styles, Inline Review & Proposals (`pica ui`, `pica style`, `pica proposal`, `pica call`)
```bash
# Inspect live editor context, reveal a heading/offset, switch projection, save, focus, close, audit
pica ui context --workspace . --json
pica ui reveal notes/guide.md --section setup --workspace . --json
pica ui projection live --workspace . --json   # live | raw | reading | toggle
pica ui save --workspace . --json              # or --all
pica ui focus notes/guide.md --workspace . --json
pica ui close notes/guide.md --workspace . --json
pica ui audit --json

# Inspect or resolve inline Agent changes (in inline-review mode)
pica ui changes --workspace . --json
pica ui keep --workspace . --json              # or --file <PATH> / --id <ID>
pica ui revert --workspace . --json            # or --file <PATH> / --id <ID>

# Inspect or resolve queued proposals (in review-required mode)
pica proposal list --workspace . --json
pica proposal show 1 --workspace . --json
pica proposal accept 1 --workspace . --json
pica proposal reject 1 --workspace . --json

# Inspect & customize theme, accent, fonts, and [styles.*] overrides (auto-reloads live desktop)
pica style get --json
pica style presets --json
pica style preset technical --dry-run --json   # default | technical | academic | warm-reading | focus-contrast
pica style set accent coral --json
pica style set strong.color "#E5A93C" --json
pica style reset --json

# Universal escape hatch (e.g. 2D table edits, quick fixes) with --dry-run support
pica call doc_edit_table --dry-run --workspace . --json --args-json '{
  "path": "notes/spec.md",
  "expected_revision": 4,
  "table_index": 0,
  "op": { "type": "set_cell", "row": 1, "column": 2, "text": "Done" }
}'
```

### 7. Unified Media Vault, Backup, Formatting, Cleanup & Publishing
```bash
# Inspect `.pica-assets/{images,audio,video}/` vault health, consolidate media, gc orphans, attach CDN URLs
pica media status --workspace . --json
pica media collect --dry-run --workspace . --json
pica media gc --dry-run --workspace . --json
pica media set-url --workspace . --hash sha256:... --profile default --url https://cdn.example.com/a.png --json

# Embedded content-addressed deduplicated backup & sync (Local / S3 / R2 / OSS / MinIO / WebDAV)
# All mutating actions support `--dry-run --json` with zero local/remote mutation
pica backup init --backend local --path /path/to/backup --dry-run --workspace . --json
pica backup status --workspace . --json
pica backup run --dry-run --workspace . --json
pica backup sync --conflicts keep-both --dry-run --workspace . --json
pica backup list --workspace . --json
pica backup restore <SNAPSHOT_ID> --dry-run --workspace . --json   # lists files to create/overwrite/unchanged
pica backup gc --keep 10 --dry-run --workspace . --json            # lists pruned snapshots & reclaimable blobs/bytes

# Inspect and toggle official plugins, Layer 0 packs, and Layer 1 sandbox plugins (supports --dry-run --json)
pica plugins list --workspace . --json
pica plugins enable mermaid --dry-run --json
pica plugins disable backup_sync --dry-run --json

# Batch lint, lossless format, safe empty-dir + stale sidecar cleanup, single & batch export (all support --dry-run --json)
pica check --workspace . --format json
pica format --workspace . --dry-run --json notes/guide.md
pica format --workspace . --write --json notes/guide.md
pica clean --workspace . --dry-run --json                # prunes empty folders + orphaned `.pica-meta/` & `.pica-comments/`
pica clean --sidecars --workspace . --dry-run --json     # clean only orphaned sidecar records for deleted notes
pica export notes/guide.md --to markdown --portable --assets-dir media --glossary-mode footnotes -o out/guide --dry-run --json
pica export notes/guide.md --to pdf -o out/guide.pdf --dry-run --json
pica export --workspace . --all --to markdown --portable --shared-assets-dir assets --exclude-drafts --incremental --output-dir ../kb-out --dry-run --json
pica export docs/ notes/guide.md --workspace . --to pdf --jobs 4 --strict --output-dir ../pdf-out --json
pica export-site --workspace . -o out/site --dry-run --json
pica publish-site --workspace . --branch gh-pages --dry-run --json
```
