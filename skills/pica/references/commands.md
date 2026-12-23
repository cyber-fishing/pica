# Pica command reference

Use only the relevant commands. Confirm the workspace and write policy as described in [SKILL.md](../SKILL.md). The examples use the current directory. Use --live for desktop document operations.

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

# Open a folder or file in Pica Desktop without stealing terminal focus (auto-launches if offline)
pica open /path/to/workspace/or/note.md --json
pica open '/path/to/note.md#3~k7f2' --json       # Scroll & 5s highlight on block_ref
pica open '/path/to/note.md#setup-guide' --json  # Scroll & 5s highlight on heading slug
pica open '/path/to/note.md#L42' --focus --json  # Opt-in foreground focus
pica open '/path/to/note.md#L42' --bg --json     # Open in background tab without raising window
pica open '/path/to/note.md#L42' --dry-run --json # Inspect resolved path/anchor/focus payload only

# Stream NDJSON workspace/save/active-doc/review events (supports --once and --timeout)
pica watch --workspace . --json
pica watch --workspace . --json --once --timeout 30
```

### 3. Pure-Markdown Artifact Publishing & AI Prompts (`pica prompt`, `pica artifact`)
Use this workflow only for a requested artifact publication. For an ordinary note, use the review workflow in SKILL.md.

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

# Only when asked to inspect existing tags (frontmatter + inline #tags via lossless CST)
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

### 5. Lossless Editing & Metadata Updates
```bash
# Preview a new note
pica doc create notes/new.md --content "# New Note\n" --dry-run --workspace . --json

# Edit a heading section (`replace`, `append`, `prepend`, `insert-after`)
pica doc edit-section notes/guide.md --revision "$REV" --section setup --op replace --dry-run --stdin --workspace . --json <<'EOF'
Updated setup steps.
EOF

# Targeted byte/line edits (`insert`, `replace`, `delete`, or multi-edit `edit`)
pica doc insert notes/guide.md --revision "$REV" --line 10 --text "New line\n" --dry-run --workspace . --json
pica doc replace notes/guide.md --revision "$REV" --start 0 --end 12 --text "# New Title\n" --dry-run --workspace . --json
pica doc delete notes/guide.md --revision "$REV" --start-line 20 --end-line 25 --dry-run --workspace . --json
pica doc edit notes/guide.md --revision "$REV" --edits-json '[{"range":{"start":0,"end":5},"replacement":"Hello"}]' --dry-run --workspace . --json

# Patch or remove YAML/TOML frontmatter atomically
pica doc set-frontmatter notes/guide.md \
  --revision "$REV" \
  --title "Guide" \
  --summary "Setup and usage guide." \
  --tags "docs,guide" \
  --remove draft \
  --dry-run --workspace . --json

# Apply safe VML lint fixes or rename/move with automatic CST link rewriting
pica doc fix notes/guide.md --revision "$REV" --dry-run --workspace . --json
pica doc rename notes/old.md notes/new.md --dry-run --workspace . --json
pica doc move notes/old.md notes/new.md --dry-run --workspace . --json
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
pica ui keep --id "$ID" --workspace . --json
pica ui revert --id "$ID" --workspace . --json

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

The desktop defaults to keeping originals during collection. On the CLI pass `--keep-originals` explicitly for that behavior, including the preview. Compare affected paths and skipped references with the requested scope. Inspect the result for files that changed or could not be checked. Undoing a link edit cannot bring a moved original back from the trash. Treat disposal and vault garbage collection as separate operations.

```bash
# Inspect `.pica-assets/{images,audio,video}/` vault health, consolidate media, gc orphans, attach CDN URLs
pica media status --workspace . --json
pica media collect --keep-originals --dry-run --workspace . --json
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
