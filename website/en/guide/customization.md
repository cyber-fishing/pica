# Typography, Custom Syntax & Plugins

Pica's customization system is built on three constraints: **never break layout safety, never slow down startup, and never pull in a browser engine**.

<PicaShot
  light="/images/studio-light.png"
  dark="/images/studio-dark.png"
  alt="Syntax Studio light theme"
  alt-dark="Syntax Studio dark theme"
/>

---

## Unified Typography Engine (`DocumentStyleSheet`)

Font size, line height, letter spacing, paragraph spacing, heading scale, code-block box models, and page margins are computed by a single solver, `DocumentStyleSheet`:

- **Overlap-proof safety floor**: No matter how large you scale a heading level or inline badge, the solver recomputes minimum safe line heights and horizontal clearances—guarded permanently against overlap by `layout_audit`.
- **Responsive reading column**: The *Max Line Width* and *Page Margin* settings give generous whitespace on wide displays; when the window narrows or the side preview opens, page margins gracefully yield back to prose instead of crushing text into a narrow strip.
- **Two-typeface ceiling**: In **Settings → Typography**, configure your body sans-serif stack and monospace code stack independently, with built-in CJK full-width punctuation protection so mixed prose never falls back to Latin punctuation metrics.

---

## Syntax Studio & Custom Syntax (`.pica-syntax.toml`)

Open **Settings → Custom Syntax → Open Syntax Studio** to tune elements via four modular building-block form groups (Typography, Container, Interaction & Layout, Trigger & Syntax) with a single-element live preview, and jump straight to `settings.toml` or workspace `.pica-syntax.toml` via **Open Config File**:

- **Built-in syntax tuning** (global `settings.toml`): Adjust scale, line height, weight, padding, and restrained colors for built-in Markdown elements (H1–H6, body, blockquote, callout, code block, table, math, bold, highlight, etc.) plus built-in `:::fold` / `:::proof` rules with one-click reset and live preview against real sample prose.
- **Custom rules, `.pica-lang.toml` compiler & `TypesetDocument` IR**: Declare custom inline markers or fenced blocks in `.pica-syntax.toml` / `.pica-lang.toml`, backed by a 6-check static compiler, controlled `override_core` escape hatch, conflict checker, and lossless `TypesetDocument` IR lowering cleanly to Pandoc JSON AST and Typst.
- **CLI integration**: Inspect, export, and hot-reload style definitions via `pica style`.

---

## 6 Official Built-in Plugins

All 12 core writing and reading capabilities (formatter, syntax highlighting, Mermaid, math preview, table operations, Markdown checks, PDF reader, media preview, note media, workspace search/outline, single-document export, and unified inline review) are always-on built-ins. Open **Settings → Plugins** to toggle the remaining 6 optional/external integration plugins on or off at runtime and inspect unified health reports via `plugin_doctor` (CLI: `pica plugins doctor --json`):

- `backup_sync` (local deduplicated backup & sync), `github` (account), and `github_manager` (GitHub Manager) are enabled by default.
- `site_publishing` (static site publishing), `feishu` (Feishu/Lark sync), and `ai_prompts` (AI publish templates) are disabled by default and can be toggled in one click.

---

## Third-Party Extensions: Zero-Browser Sandboxed Plugin Architecture

External extensions are split into two layers, both generated from a single source-of-truth contract (`plugin-contract.json`):

| Layer | Format | Execution Model | Typical Use Cases |
|---|---|---|---|
| **Layer 0 Declarative Packs** | `pica-pack.toml` / `action.toml` | Zero script execution, pure data loading | Snippet packs, AI prompt templates, export presets |
| **Layer 1 Sandboxed Script Plugins** | JS / TS (pure-Rust `rune-psychoscript` engine) | **Dormant-first**: zero VMs at cold start, auto-reclaimed when idle | Custom panels (rendered natively via `@rune/ui`), editing automation, external service integrations |

Security and stability invariants:
- **Single-transaction atomic undo**: Document writes made through `__pica` primitives run inside a single transaction—failures roll back completely, and accepted changes undo cleanly with one `⌘Z` / `Ctrl+Z`.
- **3-way SHA-256 capability approval**: High-privilege capabilities (network, filesystem directories, commands, secrets, `diagnostics.register`) require explicit approval via `DecisionCard` + a `450ms` `SettleGuard` cooldown bound to the plugin's SHA-256 hash, offering **Deny / Allow once / Always allow**; modifying plugin code invalidates prior approval.
- **Zero-plaintext secret proxy**: Secrets are injected via <code v-pre>{{secret:name}}</code> placeholders so scripts can never read raw tokens.
- **3-Strike circuit breaker**: Exceeding per-call budgets or failing/timing out three times automatically suspends the plugin with clear diagnostics in Settings, where you can inspect metrics and re-enable it.
