# Architecture, Guardrails & Privacy

Pica is engineered around **strict one-way layering, pure Sans-IO cores, workspace-wide `#![forbid(unsafe_code)]`, and automated visual layout gates** so adding features never turns the app into a fragile monolith.

---

## 1. One-Way Layering Across 19 Workspace Crates

| Layer | Core Crates | Responsibilities & Boundaries |
|---|---|---|
| **Text & Syntax Foundation** | `pica-buffer`, `pica-markdown` | Immutable CoW `Rope` (line/column/UTF-8 offsets) and lossless incremental Green/Red CST (CommonMark 652/652) |
| **Editing & State Machines** | `pica-editor`, `pica-workspace`, `pica-workbench` | Selections, transactional undo stack, three-mode projection, workspace index, state-graph write guards (pure Sans-IO, zero UI dependency) |
| **Domain Capabilities** | `pica-export`, `pica-sync`, `pica-publish`, `pica-media`, `pica-pdf`, `pica-git`, `pica-github`, `pica-lark` | Offline export, deduplicated backup/sync, static site publishing, media probing, pure-Rust PDF, Git/GitHub/Feishu protocols |
| **Protocols & Extensibility** | `pica-settings`, `pica-ipc`, `pica-mcp` | Settings persistence, local Unix IPC, agent protocol & revision-conflict guards |
| **Interactive Hosts** | `pica-ui`, `pica-desktop`, `pica-cli` | Rune native GPU workbench, desktop host, and CLI control plane |

The root `Cargo.toml` enforces `unsafe_code = "forbid"` globally, and CI governance scripts enforce dependency boundaries (blocking viral MPL-2.0 licenses and forbidding core crates from depending back on UI crates).

---

## 2. Four-Layer Automated UI & Stability Guardrails

The hardest desktop regressions to catch are visual: crushed columns, overlapping labels, or typing flicker while unit tests still pass. Pica runs four automated gates across CI and its upstream Rune Canary:

1. **Static Architecture & `#583` Design-Ban Ratchets** (< 50ms, pre-compile):
   - `scripts/check-architecture-purity.py`: enforces 4 pure Sans-IO state machines and single-writer boundaries.
   - `scripts/check-file-budget.py`: per-file line budgets and dead-code ratchets.
   - `scripts/check-ui-invariants.py`: enforces `0/0` bans on bare `"document-scroll"`, incomplete `on_drag`, dropped `spawn` handles, `.backdrop_blur(`, `SystemMaterial::Popover`, and `glyphs::SPARKLE`.
2. **Geometry & Ergonomics Audit** (`crates/pica-ui/src/layout_audit/`):
   - Executes real headless `rune::Runtime` layout frames and verifies zero NaN, zero-sized collapse, out-of-bounds overflow, overlap, or silent clipping across every element.
   - **E1–E4 ergonomics assertions**: reading-column squeeze & margin-waste checks, rich-block preview proportion & pitch-black guard, active code-block horizontal clipping guard, and `#583` frameless-badge + opaque-dark-surface checks across all 6 palettes.
3. **Frame-Level Flicker & Deep-Scroll Regressions**:
   - Verifies zero key-node unmounts, zero spring-animation jumps, and zero white flashes when typing above Table / Mermaid / Math / Rust code blocks, composing Chinese IME text, or splitting lines with Enter.
   - Verifies zero jump-to-top regressions in both standard and >64-block virtualized documents when clicking Math/Mermaid blocks, toggling right/bottom preview dock, dragging split widths, or closing previews.
4. **Upstream Rune Canary & Stateful Fuzzing**:
   - Continuously tracks upstream `anomalyco/rune` commits; auto-syncs only when Linux, macOS, and Windows all pass, and automatically verifies baselines before running `git bisect` on regressions.
   - Nightly multi-seed interactive fuzzing and state-graph monkey stress tests exercise complex window, split-pane, and overlay transitions.

---

## 3. Privacy & Offline-First Commitment

- **Local-first and offline-ready**: Core editing, search, outline, math, Mermaid, comments, glossary, local history, offline PDF/HTML export, and local deduplicated backups work completely offline.
- **Zero telemetry**: Pica sends no usage analytics, crash reports, or note statistics to any remote server. Everything in **Settings → Statistics** lives strictly in your local data directory.
- **Explicit, opt-in networking only**: Network requests occur only when you explicitly click *Check for Updates*, configure cloud sync (S3/WebDAV), publish a static site, or enable Feishu/Lark sync. Release update checks fetch public GitHub release metadata anonymously without cookies, login state, or workspace paths.
