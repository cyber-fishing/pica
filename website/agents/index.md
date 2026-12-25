# AI Agent 控制面与行内审阅

Pica 不是让 AI 去「模拟鼠标点击」，而是把整套无损 CST 引擎直接暴露给终端和各类 AI Agent（Claude Code、Codex、Cursor、OpenCode、Gemini CLI 等），同时把最终决定权牢牢留在人类手里。

<PicaShot src="/images/agent-excerpt.png" alt="Pica 将选区交给 Agent 并行内审阅" />

---

## 一、零配置接入：原生版本绑定 `pica skill` 与自检

不需要手工改配置文件。`pica --help` 直接向 AI Agent 指引入口，运行 `pica skill` 即可输出**严格绑定当前二进制版本号与命令指纹**的 `SKILL.md`：

```bash
# 输出绑定当前版本的 Agent Skill 文档（等价别名：pica --skill / pica op skill）
pica skill

# 强校验已安装 CLI 版本与缓存 Skill 是否一致（不一致立即非零退出）
pica skill --expect-version 1.1.2 --json

# 查询实时支持的语义命令与 Schema
pica op capabilities --json

# 运行内置的零写盘 CoW + 三方合并 Mock 测试套件，验证协作链路
pica op test --json

# 在零磁盘沙箱中预演多步编辑计划
pica op mock --scenario plan.json
```

---

## 二、标准读写工作流：`--live` 与 `--headless`

- **`--live`（连接正在运行的桌面端）**：通过本地 IPC 直连桌面内存，能读取**尚未保存的编辑内容**、当前活动标签、光标与选区（`pica ui context --live --json`）。如果桌面离线，`--live` 会明确报错而绝不静默降级写盘。
- **`--headless`（无头盘上模式）**：桌面未启动时，直接复用同一套 `pica-markdown` 无损 CST 引擎读写磁盘上的 `.md` 文件、检索反向链接或执行导出。

### 1. 先定位工作区与实时上下文

```bash
WS=/path/to/notes

pica status --workspace "$WS" --json
pica ui context --live --workspace "$WS" --json
```

### 2. 结构化读取与多模态内容

```bash
# 搜索、大纲、反向链接
pica doc search "蒙特卡洛" --live --workspace "$WS" --json
pica doc outline notes/04-mc.md --live --workspace "$WS" --json
pica doc backlinks notes/04-mc.md --live --workspace "$WS" --json

# 按原文顺序读取文本 + 图片/图表路径（供多模态模型精准读图）
pica doc read notes/04-mc.md --multimodal --live --workspace "$WS" --json
```

### 3. 携带 `revision` 预演并写入

每次写入必须携带刚读取的真实 `revision`，防止在人类刚改完内容后发生盲写覆盖：

```bash
# 第一步：零副作用预演（--dry-run），或用 pica doc apply --format-touched --verify 走写时校验门禁
pica doc edit-section notes/04-mc.md \
  --revision 42 \
  --section summary \
  --op replace \
  --client claude-code \
  --mode inline-review \
  --live --workspace "$WS" --dry-run --json <<'EOF'
更新后的章节摘要内容。
EOF

# 统一校验门禁（Markdown + Lint + LaTeX + Mermaid + 本地链接 + 自定义语法 + 格式）
pica verify notes/04-mc.md --live --workspace "$WS" --json

# 写入并自动格式化改动块、阻断新引入错误（VERIFY_FAILED 时零写入、不入审阅队列）
pica doc apply notes/04-mc.md --edits-json '[{"block_ref":"#3~k7f2","replacement":"Revised."}]' --format-touched --verify --json
```

---

## 三、统一审阅体验、四种写入策略与多 Agent 并发安全

桌面端已将审阅入口收敛为**单行顶部审阅栏 + 锚定变更清单下拉**（`Editorial | Compare | Clean preview`）：轻度修改就地文中修订，大段重写默认展示干净新稿并支持一键对照，仅聚焦项显示无边框操作行；支持 `Alt+↑/↓` 跨文件切换、`Alt+↵` 采纳、`Alt+⌫` 放弃、`Esc` 退出焦点、人工直接编辑自动接管单个 hunk，以及只读模式下的审阅决策。

你可以在桌面端或配置中为工作区设定写入权限等级：

| 策略 | 行为 | 适用场景 |
|---|---|---|
| `inline-review`（默认） | 修改落在实时内存中，编辑器高亮标注并支持逐处 Keep / Undo，**接受前不写盘** | 日常人机协同改写与润色 |
| `review-required` | 写入审阅提案队列（`pica proposal list`），在审阅中心统一对比后批准 | 批量跨文件重构 |
| `read-only` | 彻底禁止任何 Agent 写入，仅开放读取、搜索与导航 | 重要归档库 |
| `auto-apply` | 经 revision 校验后直接应用（仍保留撤销历史与操作归属） | 明确授权的自动化流水线 |

### 多 Agent Copy-on-Write（写时复制）

当多个 Agent 并发修改同一工作区甚至同一文档时，`pica op cow` 为每个写入方隔离独立分支副本并在合入阶段执行三方合并与冲突检测（`InlineReview` 与 `AutoApply` 模式下均支持跨 Agent 自动三方 CoW 合并），记录每个 Agent 的 `client` 身份与任务来源，避免彼此静默覆盖。

---

## 四、可视化 Co-Pilot、纯 Markdown Artifact 与零侵入批注

- **Agent 可视化 Co-Pilot**：`pica ui targets --json` 列出可交互规范控件，`pica ui spotlight` 与 `pica ui act --visual --mode guide|step|confirm` 在桌面端高亮引导用户或代操作，全程受 `agent_read_only` 安全锁与 `Esc` 中断保护。
- **Artifact 版本发布**：Agent 生成的长报告或评审稿可以发布为受版本追踪的 Markdown Artifact，在右侧/独立 Artifact 面板对比历史修订并按需恢复。
- **Agent 批注**：Agent 可以调用 `pica comment` 在指定引文上发起评论或回复，不修改正文半个字节，人类随时可以在右侧「批注」面板点引文回跳原文。
