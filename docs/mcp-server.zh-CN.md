# 工作区、CLI-First 控制面与 AI 语义内核设计

> 基线：2026-12-11（`main` 的 `a2e5b4e`）。面向外部 AI Agent 的日常调用速查见 [`skills/pica/SKILL.md`](../skills/pica/SKILL.md)。

---

## 1. 为什么采用 CLI-First 而非强绑 MCP

早期架构曾以独立 MCP stdio 服务为核心入口，但实际协作中我们发现：
- **命令行是最通用的接口**：无论是终端里的 AI Agent（Claude Code 等）、自动化脚本还是开发者本人，只需学会一套 `pica` 命令（配合一份精炼的 `skills/pica/SKILL.md`）即可完成全部操作，无需维护复杂的常驻 MCP 客户端配置；
- **复用同一套语义内核**：原有的 `pica-mcp` 保留为纯 Rust 嵌入式语义命令引擎，由 `pica-cli` 经本地 IPC（`pica-ipc`）或无头模式直接调用（`pica-cli` 不再提供单独的 `pica mcp` stdio 子命令）。

---

## 2. 整体通信模型：Live-First，无头自动回退

```text
外部 AI Agent / 脚本
        │
        ▼
  pica CLI (crates/pica-cli, 16 组顶层子命令, 统一 --json)
        │
        ├── 桌面运行中且匹配工作区（默认 Live-First，或显式 --live）
        │         ▼
        │   pica-ipc（本机当前用户 Unix Socket，协议 v2，长度前缀 JSON）
        │         ▼
        │   pica-ui SingleInstanceHost → LiveWorkspace (封装 WorkspaceSession + McpServer)
        │     • 直接读写内存中的活跃 Rope 与 Undo 栈
        │     • 改动立即在界面展示（行内审阅条 / 任务中心 Agent · <name> / 顶部微提示）
        │
        └── 桌面未运行或指向其他目录（自动无头回退，或显式 --headless）
                  ▼
            直接打开 WorkspaceSession + McpServer（同一套 pica-markdown CST 引擎）
```

> 规划中的演进（[#420](https://github.com/shihuaidexianyu/pica/issues/420)）：增加独立常驻后台 `pica daemon`（桌面关闭时保持索引常热）并补齐 Windows Named Pipe / 本地 Socket IPC。

---

## 3. 工作区引擎（`pica-workspace`）

- **单实例 `DocumentRegistry`**：同一规范路径文件全局只有一个 `DocumentSession`，跨分屏、跨窗口、跨 CLI 请求完全共享，杜绝两份内存副本互踩。
- **规范路径沙箱**：所有相对路径先规范化并解析符号链接，严禁通过 `..`、绝对路径或符号链接逃出工作区根目录。
- **索引与搜索**：
  - 遵循 `.gitignore`（及目录浏览器 `.picaignore`）构建按需文件树；
  - 内存优先搜索（打开中的文档直接搜内存 `Rope`，未打开文档按需读盘），`workspace_search_structured`（`pica doc search`）返回每条命中的 `heading_path`、`section_slug`、`block_kind` 及同章节配图；
  - 统一维护文档大纲、Frontmatter、反向链接，重命名笔记时基于 CST 自动安全改写全库相对链接。

---

## 4. 四级写入权限与乐观锁安全机制

所有修改类操作（`doc edit-section`、`doc set-frontmatter`、`doc fix`、`doc rename`、`call doc_apply_edits` / `doc_edit_table` 等）均强制遵守：

1. **乐观锁 `--revision`（`expected_revision`）**：Agent 必须先读文档获取当前版本号再提交修改；如果期间用户自己编辑了文档，系统立刻返回 `REVISION_CONFLICT` 拒绝盲写。
2. **四级写入模式**：
   - **`inline-review`（桌面端默认）**：常规编辑直接应用到在线内存 `Rope`（连续 20+ 次编辑不会因为待审提案锁死版本号而产生过期链），但**在用户确认前绝不落盘**；编辑区顶部和修改处展示紧凑的行内审阅条（支持全部保留/撤销或逐块保留/撤销），重命名与导出覆盖等破坏性操作仍需明确确认。
   - **`review-required`**：写入进入审阅队列，不直接改内存；通过桌面「审阅中心」或 `pica proposal list|show|accept|reject` 逐条批准或拒绝。
   - **`auto-apply`**：经乐观锁校验后直接应用（适合受信任批处理脚本）。
   - **`read-only`**：拒绝所有写入请求，只允许只读检索与上下文读取。
3. **来源溯源**：Agent 传入 `--client "<名称>"` 后，改动会以 `TransactionOrigin::Agent { client }` 进入 `DocumentSession`，自动出现在任务中心（标注为 `Agent · <名称>`）并触发屏幕中上方轻量提示。

---

## 5. 面向大模型的上下文与多模态读取

为了让 AI 读文档时既省 Token 又不错位，Pica 提供三类专用语义读取能力：

- **按原文顺序多模态读取（`pica doc read --multimodal [--embed-images]`）**：由同一棵 CST 严格按 UTF-8 原文顺序拆出 `[text, image, math, table]` 序列，自动解析 Markdown 图片与 HTML `<img>`，通过 `pica-media` 探测尺寸与 MIME（受工作区沙箱保护），确保模型看到的文字与配图顺序 100% 忠实于原笔记。
- **实时界面上下文（`pica ui context`）**：返回当前激活文档路径、revision、光标与选区、标题面包屑（`heading_breadcrumbs`）、邻近段落与邻近图片、以及当前未确认的行内 Agent 修改列表。
- **结构化检索（`pica doc search`）**：不只是返回行号，而是返回命中所在的标题路径、章节 slug、块类型和同节图片清单。

---

## 6. 16 组 CLI 子命令总览

| 分组 | 命令 | 用途 |
| --- | --- | --- |
| **桌面状态与控制** | `status`, `open`, `ui` | 检查在线状态、打开目录/文件、读取上下文、跳转定位（`reveal`）、切换 `raw/live/reading`、保存/关标签、运行布局审计（`audit`）、管理行内审阅变更（`changes/keep/revert`） |
| **样式热重载** | `style` | 读取/导出 TOML、切换 5 套预设、修改强调色/字体/单语法块样式并即时热重载桌面 |
| **语义文档与提案** | `doc`, `proposal`, `call` | 列表、分段/多模态阅读、结构化搜索、大纲/Frontmatter/双链/AST/诊断、建文、章节编辑、属性修改、安全修复、带链接更新的重命名、提案审批、通用底层语义调用 |
| **媒体库、备份与清理** | `media`, `backup`, `clean` | `.pica-assets` 状态/并行收纳/孤立清理/发布 URL 映射；`pica-sync` 本地/S3/WebDAV 备份还原 GC；工作区空目录安全清理 |
| **批处理与导出发布** | `check`, `format`, `search`, `export`, `export-site`, `publish-site` | 批量诊断、无损格式化、全文搜索、免 Pandoc 便携 Markdown 与多格式导出、静态站构建与发布 |

> 下一步演进：独立常驻后台与 `--dry-run` / `pica watch`（[#420](https://github.com/shihuaidexianyu/pica/issues/420)）、`pica glossary` 词库联动（[#424](https://github.com/shihuaidexianyu/pica/issues/424)）、以及 `pica prompt` / `pica artifact publish` 发布工作流（[#425](https://github.com/shihuaidexianyu/pica/issues/425)）。
