# Backup, Sync, Export & Publishing

Everything after writing—safe retention, cross-device sync, offline document delivery, and static publishing—is built directly into Pica's native engine rather than bolted on through fragile third-party plugins.

---

## Embedded Content-Addressed Deduplicated Backup & Sync (`pica-sync`)

Available in **Settings → Backup & Sync** or via `pica backup`:

- **Ready out of the box**: Fast unencrypted deduplicated snapshots saved to `Documents/Pica Backups/<workspace>`, with manual snapshots, silent scheduled backups (15 / 30 / 60 / 120 minutes), snapshot history browsing, one-click restore, and orphan-chunk GC.
- **Multi-backend sync**: Local folders, S3 / Cloudflare R2 / Alibaba Cloud OSS / MinIO, and WebDAV, with optional end-to-end encryption and OS keychain credential storage (no plaintext secrets in config files).
- **Efficient deduplication**: Content-addressed chunking writes only changed chunks when large media files or small text edits occur.

---

## Offline Multi-Format Document Export

Release packages bundle a SHA-256-verified offline export runtime (Pandoc, Typst, and CJK/Latin typography fonts)—no manual LaTeX installation or network download required:

- **Supported formats**: PDF (Typst engine), HTML, DOCX, EPUB, Typst, LaTeX, PPTX, and more.
- **Single CST pipeline**: `pica-markdown` converts the lossless CST directly into Pandoc JSON AST so custom syntax, glossary expansions, and relative media paths match what you see in the editor.
- **Pandoc-free portable Markdown export**: Ideal for migrating or archiving notes—automatically degrades custom syntax, expands glossary terms, copies & deduplicates referenced media, and rewrites relative links:
  ```bash
  pica export notes/article.md \
    --to markdown --portable \
    --assets-dir ./export/assets \
    --glossary-mode footnotes
  ```
- **Batch export engine**: Supports `--workspace --all`, filtering by `.gitignore` / tags / globs, mirrored directories or `--flat`, `--shared-assets-dir` cross-note media deduplication, `--incremental` skipping, and zero-write `--dry-run --json` previews.

---

## Static Site Export & Publishing

- **Static site generator**: `pica export-site` or the desktop **Publish** sidebar compiles your workspace into a static HTML site with navigation tree, breadcrumbs, light/dark toggle, and incremental render cache (`.pica-cache/site-html/`).
- **Explicit visibility rules**: Control private drafts cleanly via `.pica-site.toml` or frontmatter (`draft: true` / `publish: false`), with pre-publish reporting for broken links and references to hidden targets.
- **Guided publishing**: Supports generic Git remote branches and GitHub Pages device-code authentication.

---

## Optional Feishu / Lark Two-Way Sync

Enabling the built-in Feishu/Lark sync plugin synchronizes local workspace `.md` files with Feishu cloud docs in both directions:

- Built-in Markdown ↔ Feishu Docx conversion with explicit warnings for lossy elements.
- Concurrent edits open an interactive conflict diff view so you choose local or remote per block—never silent overwrites.

---

## Statistics & Workspace Maintenance

<PicaShot
  light="/images/settings-statistics.png"
  dark="/images/settings-statistics-dark.png"
  alt="Pica light statistics dashboard"
  alt-dark="Pica dark statistics dashboard"
/>

Open **Settings → Statistics** to inspect current-document word count, reading time, workspace totals, storage breakdown, and 7-day writing activity, alongside one-click media normalization, orphan media GC, and empty-folder cleanup. All statistics stay strictly on your machine.
