# AI Agent Control Plane & Inline Review

Instead of forcing AI tools to click around a UI or blindly overwrite files on disk, Pica exposes its lossless CST engine directly to terminals and coding agents (Claude Code, Codex, Cursor, OpenCode, Gemini CLI, etc.) while keeping final review authority firmly with the human author.

<PicaShot src="/images/agent-excerpt.png" alt="Sending a Pica selection to an AI agent for inline review" />

---

## 1. Zero-Config Onboarding: Native Version-Pinned `pica skill`

No manual config editing required. `pica --help` directs AI agents straight to `pica skill`, which emits a `SKILL.md` **strictly bound to the installed Pica version and live command fingerprint**:

```bash
# Print the version-pinned Agent Skill guide (aliases: pica --skill / pica op skill)
pica skill

# Fail fast if the installed CLI version drifts from a cached skill
pica skill --expect-version 1.1.1 --json

# Inspect live semantic commands and JSON schemas
pica op capabilities --json

# Run the built-in zero-disk CoW + 3-way merge mock test suite
pica op test --json

# Dry-run a multi-step edit plan inside an in-memory sandbox
pica op mock --scenario plan.json
```

---

## 2. Standard Read/Write Flow: `--live` vs `--headless`

- **`--live` (connected to the running desktop app)**: Talks over local IPC directly to desktop memory, reading **unsaved edits**, active tab, cursor position, and selection (`pica ui context --live --json`). If the desktop app is offline, `--live` fails explicitly instead of silently falling back to disk writes.
- **`--headless` (offline disk mode)**: When the desktop app is closed, uses the exact same `pica-markdown` lossless CST engine to read/write `.md` files, query backlinks, or run exports on disk.

### Step 1 — Locate Workspace & Live Context

```bash
WS=/path/to/notes

pica status --workspace "$WS" --json
pica ui context --live --workspace "$WS" --json
```

### Step 2 — Structured & Multimodal Reads

```bash
# Search, outline, backlinks
pica doc search "Monte Carlo" --live --workspace "$WS" --json
pica doc outline notes/04-mc.md --live --workspace "$WS" --json
pica doc backlinks notes/04-mc.md --live --workspace "$WS" --json

# Read text and image/diagram asset paths in document order (for multimodal models)
pica doc read notes/04-mc.md --multimodal --live --workspace "$WS" --json
```

### Step 3 — Dry-Run & Write with Real `revision`

Every mutation requires the exact `revision` returned by the preceding read, preventing stale blind overwrites after the human keeps typing:

```bash
# Step 1: Zero-side-effect dry run
pica doc edit-section notes/04-mc.md \
  --revision 42 \
  --section summary \
  --op replace \
  --client claude-code \
  --mode inline-review \
  --live --workspace "$WS" --dry-run --json <<'EOF'
Updated section summary text.
EOF

# Unified verification gate (Markdown + Lint + LaTeX + Mermaid + local links + custom syntax + format)
pica verify notes/04-mc.md --live --workspace "$WS" --json

# Apply edits with touched-block formatting & write-time error gate (rejects broken writes before disk/review)
pica doc apply notes/04-mc.md --edits-json '[{"block_ref":"#3~k7f2","replacement":"Revised."}]' --format-touched --verify --json
```

---

## 3. Unified Review UX, Write Policies & Multi-Agent Concurrency

Desktop review converges on **one single-line top Review Bar + anchored Change List dropdown** (`Editorial | Compare | Clean preview`): light edits render in place as track changes, heavy rewrites show clean new prose with 1-click original compare, and only the focused item displays a borderless action row. Supports `Alt+↑/↓` cross-file navigation, `Alt+↵` accept, `Alt+⌫` discard, `Esc` exit focus, human-edit takeover per hunk, and Reading-mode decisions.

Configure how agents may touch each workspace from the desktop app or workspace config:

| Policy | Behavior | Best For |
|---|---|---|
| `inline-review` (default) | Changes land in live memory with inline diff highlights and per-hunk **Keep / Undo** controls—**nothing hits disk until accepted** | Everyday human-in-the-loop drafting & editing |
| `review-required` | Writes into the proposal queue (`pica proposal list`) for side-by-side approval in the Review Center | Multi-file refactoring |
| `read-only` | Blocks all agent writes while permitting search, reads, and navigation | Sensitive archives |
| `auto-apply` | Applies directly after `revision` check (still preserves undo history and attribution) | Explicitly authorized pipelines |

### Multi-Agent Copy-on-Write (CoW)

When multiple agents edit the same workspace or document concurrently, `pica op cow` isolates each writer on its own copy-on-write fork and performs three-way merging with explicit conflict detection (automatic cross-agent 3-way CoW merge works in both `InlineReview` and `AutoApply`) and per-`client` attribution—eliminating silent clobbering.

---

## 4. Visual Co-Pilot, Pure-Markdown Artifacts & Non-Invasive Comments

- **Agent Visual Co-Pilot**: `pica ui targets --json` enumerates canonical controls, while `pica ui spotlight` and `pica ui act --visual --mode guide|step|confirm` guide or trigger actions on screen under `agent_read_only` safety lock and `Esc` dismissal.
- **Versioned Artifacts**: Long reports or review drafts produced by an agent can be published as version-tracked Markdown Artifacts, inspectable and restorable in the side/standalone Artifact panel.
- **Agent Comments**: Agents can call `pica comment` to anchor feedback or replies onto exact prose quotes without altering a single byte of document content; click any quote in the **Comments** panel to jump straight to that passage.
