---
name: pica-notes
description: Find, read, and edit notes in a Pica Markdown workspace through its MCP tools. Use for requests involving a user's Pica notes, workspace search, or a proposed Pica document edit.
---

# Work with a Pica workspace

Use the connected Pica MCP server for workspace reads and writes. Live uses the same in-memory document as the editor, including unsaved text. Headless opens a separate session against files on disk. If Pica is unavailable or connected to a different workspace, use the [setup guide](https://github.com/shihuaidexianyu/pica/blob/main/docs/mcp-client.zh-CN.md) and report the connection issue. Keep the user's selected write mode and review path.

## Find and read

- Read `pica://workspace/info` for the root, write `mode`, and open documents. If your client exposes tools without resources, list the workspace with `workspace_list` and confirm it contains the expected notes.
- Use `workspace_search` for text or `doc_outline` for headings. Work with workspace-relative paths returned by Pica.
- Read only the relevant section or range with `doc_read`. Use `section_slug` from `doc_outline` or a 1-based inclusive `line_range`. If the result is truncated, reuse the original filters and pass `next_offset` as `byte_offset`. When the revision changes between pages, read again before combining them.

## Edit and follow review

- Read before writing. Carry the current opaque `revision` into the next write as `expected_revision`. Use a section, table, or frontmatter tool where it matches the request. For `doc_apply_edits`, supply non-overlapping, half-open UTF-8 byte ranges from the same revision. The start of a returned slice is relative to the full document. Preserve surrounding content and line endings.
- A `pending_review` result gives a `proposal_id`. Tell the user which files are awaiting review in Pica's Agent Review Center. Use `proposal_get` on the same connection to read the result. Report what was proposed separately from what has been applied or saved.
- On a revision conflict or stale proposal, read the current document, check whether the requested change still applies, and prepare a fresh proposal if needed. User edits take precedence over a guessed merge.
- Check `saved` and `save_error` when the tool returns them. When a transaction applied in memory and saving failed, report both facts so the user can avoid submitting a duplicate edit.

## Check and format a draft

- For a new draft on disk, run `pica format --workspace /path/to/drafts draft.md` to preview the desktop formatter's output. Use `--check` to list unformatted files (exit 1 means changes are needed), or `--write` when you own the draft and intend to update it. If available, use the bundled `pica` executable listed in Settings → MCP.
- Run `pica check --workspace /path/to/notes --format json path/to/draft.md` for the workspace's lint and link diagnostics. It uses `.pica-lint.toml` and resolves paths relative to the file. JSON ranges are UTF-8 byte offsets. Exit 1 means errors, while warnings alone may exit 0.
- For a note open in Live MCP, use `doc_diagnostics` to check unsaved text. Use `doc_apply_quickfix` with the reported diagnostic and revision, or propose the prepared edits through MCP. Use CLI write-back only for a file you intend to change directly on disk.
