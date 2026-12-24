---
layout: home

hero:
  name: Pica
  text: Local Markdown, native GPU speed, reviewable AI collaboration
  tagline: A native knowledge workbench built with Rust and Rune — zero Electron, zero WebView, zero proprietary database — and a CLI-first control plane for safe AI-agent edits.
  image:
    src: /pica.svg
    alt: Pica
  actions:
    - theme: brand
      text: Install & Quick Start
      link: /en/getting-started
    - theme: alt
      text: Design Philosophy
      link: /en/philosophy
    - theme: alt
      text: GitHub Releases
      link: https://github.com/cyber-fishing/pica/releases/latest

features:
  - title: Plain .md files remain the single source of truth
    details: Open any local folder or standalone file directly without importing into a proprietary vault. Backed by an immutable Copy-on-Write Rope and a lossless incremental Green/Red CST that preserves line endings, BOMs, and untouched bytes.
  - title: Native GPU rendering & zero-jitter typography
    details: Drawn directly on GPU via Rust, Rune, and a unified pure typesetting engine with zero browser overhead. 1:1 Live/Reading vertical rhythm, zero-jitter left-margin source line rail, configurable IME/Caps Lock indicator, and T1–T4 anti-ghosting guards.
  - title: Rich blocks that never crush your prose
    details: Full CommonMark 652/652, GFM, 2D tables, RaTeX math, and native vector Mermaid. Editing formulas or diagrams opens a smart side/bottom live split with 1-click toggle, drag resize, and rock-solid deep scroll stability.
  - title: Built for AI agents, confirmed by humans
    details: The pica CLI pairs version-pinned Skills and pica verify write gates with adaptive inline review (Editorial / Compare / Clean preview), automatic multi-agent 3-way CoW merging, and visual Co-Pilot guidance (pica ui targets / spotlight / act).
---

<div class="pica-install-strip">
  <div class="pica-install-label">Zero-cost macOS install & update (Homebrew Cask or one-line script, SHA-256 verified, no Gatekeeper warning)</div>
  <pre><code>brew install --cask cyber-fishing/tap/pica   # or: curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash</code></pre>
</div>

<div class="vp-doc" style="max-width: 1152px; margin: 0 auto; padding: 0 24px 64px;">

<PicaShot
  light="/images/workbench-light.png"
  dark="/images/workbench-dark.png"
  alt="Pica light workbench: Live Markdown preview, tables, media, and outline"
  alt-dark="Pica dark workbench: Live Markdown preview, tables, media, and outline"
/>

## Why Pica Exists

Modern note tools tend to push writers toward two extremes: heavy Electron apps that lock notes behind opaque databases and burn memory on startup, or bare text editors that fall apart when you need math formulas, Mermaid diagrams, wide 2D tables, non-intrusive comments, and structured knowledge search.

At the same time, AI agents are shifting from copy-paste chat boxes to direct local document editing. Without a machine-readable syntax API, revision guards, and an explicit human review loop, letting agents modify notes is either clumsy or dangerous.

Pica solves both problems on a single native engine:

| Dimension | Pica's Approach | Practical Outcome |
|---|---|---|
| **Storage model** | Plain local `.md` + non-intrusive `.pica-*` sidecar folders | Works seamlessly with Git, grep, and any external editor without polluting note prose |
| **Parsing & rendering** | Rust + Rune native GPU + one lossless incremental CST | Zero WebView overhead; Source/Live/Reading, search, export, and CLI share one tree |
| **UI discipline** | Five UI Design Prohibitions + CI visual/ergonomics guardrails | No card stacking or decorative clutter; column width, split balance, and anti-flash are code-enforced |
| **AI collaboration** | `pica` CLI-first control plane + adaptive review + Co-Pilot | Any terminal agent pairs `pica skill` and `pica verify` with single-line adaptive review; nothing hits disk until accepted |

## Where to Start

- Understand the architecture choices and the Five UI Prohibitions → [Design Philosophy & Restraint](/en/philosophy)
- Install or upgrade on macOS, Windows, or Linux → [Install, Update & Quick Start](/en/getting-started)
- Explore Live Preview, Math/Mermaid split docking, 2D tables, and formatting → [Writing, Rich Blocks & Live Split](/en/guide/writing)
- Connect Claude Code, Codex, Cursor, OpenCode, or Gemini CLI → [AI Agent Control Plane & Review](/en/agents/)

</div>
