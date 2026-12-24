---
layout: home

hero:
  name: Pica
  text: 本地 Markdown，原生 GPU 速度，可审阅的 AI 协作
  tagline: 用 Rust 与 Rune 构建的原生知识工作台——无 Electron、无 WebView、无私有数据库，也是 AI Agent 安全读写本地笔记的 CLI-First 控制面。
  image:
    src: /pica.svg
    alt: Pica
  actions:
    - theme: brand
      text: 安装与快速开始
      link: /getting-started
    - theme: alt
      text: 阅读设计理念
      link: /philosophy
    - theme: alt
      text: GitHub Releases
      link: https://github.com/cyber-fishing/pica/releases/latest

features:
  - title: 你的笔记，始终是普通 .md 文件
    details: 直接打开任意本地目录或单文件，不导入私有库。底层由不可变 Copy-on-Write Rope 与无损增量 Green/Red CST 驱动，保存时保留原始换行符、BOM 与未修改字节。
  - title: 原生 GPU 渲染与零抖动排版
    details: 基于 Rust 与 Rune 统一纯排版引擎直接绘制，零浏览器内核。Live 与 Reading 垂直节奏 1:1 对齐，左侧源行号轨严格 0px 横向抖动，内置可配置输入法/大写锁定指示器与 T1–T4 瞬态帧防残影护栏。
  - title: 富文本编辑不挤压正文
    details: 完整 CommonMark 652/652、GFM、2D 表格、RaTeX 公式与原生矢量 Mermaid。编辑公式和图表时自动智能分屏（右/下可一键切换与拖拽宽度），深处点击不回跳页首。
  - title: AI Agent 接入，但人类拥有终审权
    details: pica CLI 通过本地 IPC 直连实时桌面端或回退无头 CST 引擎。内置版本绑定 Skill、pica verify 校验门禁、自适应审阅（文中修订 / 对照 / 终稿预览）、多 Agent 自动三方 CoW 合并与可视化 Co-Pilot（pica ui targets / spotlight / act）。
---

<div class="pica-install-strip">
  <div class="pica-install-label">macOS 零成本安装 / 更新（Homebrew Cask 或一键脚本，SHA-256 校验，免 Gatekeeper 弹窗）</div>
  <pre><code>brew install --cask cyber-fishing/tap/pica   # 或：curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash</code></pre>
</div>

<div class="vp-doc" style="max-width: 1152px; margin: 0 auto; padding: 0 24px 64px;">

<PicaShot
  light="/images/workbench-light.png"
  dark="/images/workbench-dark.png"
  alt="Pica 浅色工作台：Markdown 实时预览、表格、图片与大纲"
  alt-dark="Pica 深色工作台：Markdown 实时预览、表格、图片与大纲"
/>

## 为什么做 Pica

现代知识工具常常把用户困在两个极端里：一端是套壳 Electron 的重型笔记库，导入后文件变得不再透明、启动和滚动吃满内存；另一端是纯文本编辑器，写起数学公式、Mermaid 图表、宽表格、批注和长文档知识库时又捉襟见肘。

与此同时，AI Agent 正在从「聊天框复制粘贴」变成「直接读写本地文档」。如果编辑器缺乏机器可读的结构接口、修订号保护和行内审阅流程，让 Agent 改笔记要么效率极低，要么风险失控。

Pica 把这两件事合在同一套引擎上解决：

| 维度 | Pica 的选择 | 带来的直接结果 |
|---|---|---|
| **存储模型** | 普通本地 `.md` + 零侵入 `.pica-*` 侧边元数据 | 可随时用 Git、grep 或其他编辑器协作，原文不被注入私有语法 |
| **解析与渲染** | Rust + Rune 原生 GPU + 单一增量无损 CST | 零 WebView 内存开销；源码/实时预览/只读、搜索、导出共用同一棵语法树 |
| **界面设计** | 五条 UI 禁令 + 代码级视觉/人体工学 CI 护栏 | 拒绝卡片套娃与 AI 装饰味，字号/边距/分屏比例由自动化测试兜底 |
| **AI 协作** | `pica` CLI-First 控制面 + 自适应审阅 + Co-Pilot | 任何终端 Agent 经 `pica skill`、`pica verify` 与单行自适应审阅安全协同，接受前不落盘 |

## 从哪里开始阅读

- 想了解背后的取舍与五条 UI 禁令 → [设计意图与界面克制](/philosophy)
- 准备在 macOS / Windows / Linux 上安装与更新 → [安装、更新与快速开始](/getting-started)
- 深入了解三视图写作、公式/Mermaid 实时分屏、表格与批注 → [写作、富文本块与实时分屏](/guide/writing)
- 想把 Claude Code / Codex / Cursor / OpenCode 等 Agent 接入笔记库 → [AI Agent 控制面与行内审阅](/agents/)

</div>
