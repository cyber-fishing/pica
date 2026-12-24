---
name: pica
version: 1.0.11
pica_version: "=1.0.11"
repository: https://github.com/cyber-fishing/pica
command_count: 34
skill_fingerprint: "v1.0.11-ec443b7e9a72bf23"
description: "Pica v1.0.11 lossless-CST Markdown workbench: Copy-on-Write multi-agent editing, 3-way merge, unified in-editor review, and zero-mutation mock testing."
---

# Pica Agent Skill (pinned to Pica v1.0.11 · https://github.com/cyber-fishing/pica)

> **Version binding (`=1.0.11` · `v1.0.11-ec443b7e9a72bf23` · https://github.com/cyber-fishing/pica):** This skill contract is generated directly by `pica v1.0.11` and is valid **only** for Pica `v1.0.11`.

## 0. Mandatory Version Parity Check & Self-Update

```sh
pica skill --expect-version 1.0.11 --json   # Step 0: fail fast if installed CLI != v1.0.11
```

- **Skill older than installed Pica**: reinstall from https://github.com/cyber-fishing/pica via `npx skills add cyber-fishing/pica` or `pica skill --install <skill-dir>`.
- **Installed Pica older than skill (or missing)**: upgrade from https://github.com/cyber-fishing/pica/releases/latest (macOS: `brew upgrade --cask pica` or `curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash`).

Use Pica through injected semantic operations rather than hand-crafting ad-hoc file mutations or guessing CLI flags.

## 1. Discover & Verify Before Touching Real Files

```sh
pica skill                                     # Print this version-pinned skill (aliases: `pica --skill`, `pica op skill`)
pica skill --expect-version 1.0.11 --json   # Fail fast if installed CLI != v1.0.11
pica op capabilities --json                    # Exact live command & schema manifest (34 commands)
pica op test --json                            # Run built-in ephemeral CoW + 3-way merge mock suite
pica op mock --scenario plan.json              # Dry-run your multi-step edits in a zero-disk sandbox
```

- Always verify complex multi-agent edits or custom pipelines with `pica op mock --scenario -` (reads JSON from stdin) before touching a user's workspace.
- Mock tests execute against an ephemeral in-memory Copy-on-Write workspace that is discarded automatically; real user files are never modified.

## 1b. Self-Verifying `block_ref`, Non-Focus `pica open` & Error Recovery

```sh
# List addressable `#3~k7f2` block fingerprints alongside document outline
pica doc outline notes/guide.md --json
pica doc read notes/guide.md --block-ref '#3~k7f2' --json

# Edit by self-verifying block_ref (survives block moves; returns exit code 3 + `current_ref` on STALE_REF)
pica doc edit notes/guide.md --edits-json '[{"block_ref":"#3~k7f2","replacement":"Revised."}]' --dry-run --json

# Open a note in Pica Desktop without stealing terminal focus (auto-scrolls & highlights target for 5s)
pica open 'notes/guide.md#3~k7f2' --json
pica open 'notes/guide.md#setup-guide' --json
pica open 'notes/guide.md#L42' --focus --json   # Opt-in window focus
```

## 1c. Default Agent Quality Loop (`write -> verify -> auto-fix`)

Always run writes through touched-block formatting and verification so malformed LaTeX, Mermaid, broken links, or jagged tables are caught immediately instead of entering human review:

```sh
# 1. Write with touched-block formatting and write-time error gate
pica doc apply notes/guide.md --edits-json '[{"block_ref":"#3~k7f2","replacement":"Revised."}]' --format-touched --verify --json

# 2. Unified verification gate (Markdown + Lint + LaTeX + Mermaid + local links + custom syntax + format)
pica verify notes/guide.md --live --json

# 3. Inspect enriched findings (`block_ref`, `can_auto_fix`, `suggested_edit`) & preview/apply safe fixes
pica check notes/guide.md --live --block-ref '#3~k7f2' --json
pica check notes/guide.md --live --fix-dry-run --json
pica check notes/guide.md --live --fix --json

# 4. Single-block or Level 2 constructive formatting (zero unrelated diff)
pica format notes/guide.md --live --block-ref '#3~k7f2' --level 2 --write --json
```

- When `--verify` rejects a write (`VERIFY_FAILED`), nothing is committed or queued for human review; fix every item in `new_errors[]` using its `block_ref` and `suggested_edit`, then retry.

- With `--json`, runtime/usage failures emit `{"ok":false,"error":{"code":...,"message":...,"hint":...}}` on stderr; follow `error.hint` directly to self-correct.

## 2. Multi-Agent Concurrent Editing (Copy-on-Write + Merge)

Multiple Agents may edit the same Markdown document simultaneously without failing on `REVISION_CONFLICT` or overwriting each other:

```sh
# 1. Start an isolated CoW branch (or pass `"cow": true` on any write command)
pica op cow begin --label "refine-intro" --client "Claude Code"

# 2. Edit via lossless CST commands (staged in your CoW replica; disk untouched)
pica call doc_edit_section --client "Claude Code" --args '{"path":"guide.md","expected_revision":1,"section_slug":"intro","mode":"replace","markdown":"## Intro\n\nRevised.","cow":true}'

# 3. Inspect active branches & dry-run merge conflicts
pica op cow status --json

# 4. 3-way / N-branch merge all branches into the unified editor review surface
pica op cow merge --json
```

- Non-overlapping edits across multiple Agents (and human live typing) auto-merge cleanly with per-hunk Agent attribution.
- Overlapping edits never inject raw `<<<<<<<` conflict markers into Markdown; Pica preserves live text and emits structured conflict choices (`Keep current`, `Use <Agent>`, `Keep both`) directly inside the editor.
- In default `inline-review` mode, concurrent edits referencing a recent shared base revision also auto-fork CoW and 3-way merge automatically.

## 3. Unified Review Surface

- All Agent changes, merged CoW hunks, conflict choices, and staged proposals present inside ONE unified in-editor review bar and inline diff layer with direct `↑`/`↓` jumping.
- Disk files are not overwritten until the user explicitly confirms Keep / Accept / Save.

## 3b. Agent Visual Co-Pilot (`pica ui targets` / `spotlight` / `act`)

```sh
# Enumerate live semantic UI targets from the canonical mirror (zero redraw)
pica ui targets --json
pica ui targets --region status_bar --json

# Visually spotlight a control without clicking (guide mode; Esc dismisses)
pica ui spotlight search.quick_open --mode guide --message "Press Cmd+P for unified search" --json

# Visually act on a control (`step` executes; `confirm` waits for user approval; respects agent_read_only)
pica ui act workbench.open_starter_guide --visual --mode confirm --json
```

## 4. Core Semantic Operations (`pica call <cmd> --args '{...}'`)

| Command | Role | Supports CoW |
| --- | --- | --- |
| `doc_read` | Read document text & revision token | read |
| `doc_outline` | Inspect heading slugs & ranges | read |
| `doc_edit_section` | Replace/append/prepend a heading section | yes (`cow: true`) |
| `doc_apply_edits` | Atomic byte-range or `block_ref` replacements (`format_touched`, `verify`) | yes (`cow: true`) |
| `doc_format` | CST-verified Level 1/2 formatting (whole file or single `block_ref`) | yes (`cow: true`) |
| `doc_verify` | Unified Markdown + LaTeX + Mermaid + local links + custom syntax + format gate | read |
| `doc_edit_table` | Structural GFM table row/column edits | yes (`cow: true`) |
| `doc_update_frontmatter` | Patch YAML/TOML frontmatter keys | yes (`cow: true`) |
| `workspace_search` | Search workspace Markdown with byte ranges | read |
| `cow_begin` / `cow_read` / `cow_status` / `cow_merge` / `cow_discard` | Explicit multi-agent CoW branch lifecycle | native |
