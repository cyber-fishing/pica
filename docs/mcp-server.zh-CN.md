# Pica 工作区与内置 MCP Server（AI-Native）技术设计

> 文档性质：目标架构设计（`pica-workspace` 与 `pica-mcp` 纯 Rust Crate 规范）。
> 产品定位：轻量 Markdown 笔记工作台 + 原生可被外部 AI Agent 精确读写与协作的编辑内核。

---

## 1. 设计目标

传统 AI Agent 操作本地 Markdown 笔记存在三类痛点：直接改磁盘文件会与编辑器内存缓冲冲突并丢失撤销历史、不了解用户当前光标/选区上下文、靠行号或正则改写极易破坏表格/围栏/Frontmatter。

Pica 基于 **Buffer-First + 增量 CST + 原子 `Transaction` + `DocumentRegistry`**，将 **文件夹工作区** 与 **内置 MCP Server** 建成一等架构模块：

1. **同一真相协作**：AI Agent 通过 MCP 访问的是编辑器内实时 `DocumentSession`（含未保存内容、精准选区与诊断），写入直接走原子 `Transaction`，用户实时可见且随时可一键 `Cmd+Z` 撤销；
2. **CST 语义级操作**：Agent 可按标题章节（Heading Slug）、Frontmatter 键、2D 表格单元格、诊断 QuickFix 精确读写，大幅减少 Token 消耗并杜绝正则改坏格式；
3. **双运行模式**：既可挂载到运行中的桌面端（Live-Attached），也可在无 GUI 环境下独立无头运行（Headless）；
4. **默认安全可控**：严格工作区沙箱、乐观锁防并发覆盖、权限分级与可视化变更审阅。

---

## 2. 轻量笔记工作台（`pica-workspace`）

`pica-workspace` 为纯 Rust、零 GPUI 依赖的工作区引擎，统一支撑单文件打开与文件夹工作区两种形态：

### 2.1 `DocumentRegistry` 与单实例共享
- 每个 `WorkspaceSession` 内维护按 **规范化真实路径 / inode** 索引的 `DocumentRegistry`（正确处理符号链接及 macOS/Windows 大小写不敏感路径）；Desktop 对规范根完全相同的新窗口复用同一个 `WorkspaceModel`，因此同一工作区的窗口、分屏窗格、侧边栏点击与 Live MCP 请求永远复用同一个 `DocumentSession`，绝不产生双份内存缓冲互相覆盖。
- 同一 GPUI 进程可以让规范根互不包含的工作区并存；祖先/后代根或指向同一目录身份的别名根必须显式拒绝，不得通过共享裸 `DocumentRegistry` 绕过工作区路径、索引与关闭语义。次实例打开已有根时路由到该窗口，打开允许的新根时创建独立窗口。独立根各自恢复按根会话；同根辅助窗口暂停会话写入，当前不在最后主窗口关闭时转移该写入所有权。

### 2.2 文件夹工作区、侧边栏文件树与增量索引
- **懒加载文件树**：默认遵循 `.gitignore`（hidden 与 Git ignored 是独立规则），配合增量 OS 文件监听维护目录树节点，支持新建/重命名/移动/删除文件与文件夹。Files 工具栏提供按工作区持久化的“显示被 Git 忽略的文件”眼睛开关；它只传入交互式目录列举策略，不修改 `.gitignore` / `.git/info/exclude`，不改变全局 `WorkspaceConfig` 或 `is_listed` 访问闸门，也不扩大 Quick Open、搜索、索引、MCP、导出与笔记内自动资源探测的范围。用户显式点击本地文件链接和打开独立资源时，Git 忽略仅影响发现。开启后仍只读取根及已展开目录，`.git` 永远不可见，关闭显示不关闭已打开文档。删除在调用系统废纸篓前重新执行 use-time sandbox 检查，目标文件或目录范围内只要存在打开文档（无论是否 dirty）就整体拒绝，废纸篓不可用或失败时如实报错，绝不降级为永久删除；
- **快速跳转（`Cmd+P`）**：对工作区内文件名与标题做实时模糊匹配；
- **全局跨文件搜索（`Cmd+Shift+F`）**：`WorkspaceSession::snapshot()` 只克隆 root/config 和打开文档的不可变 `Rope` / `SyntaxTree` / revision；`WorkspaceSnapshot` 在后台逐文件扫描（普通文本 / 大小写 / 整词 / 正则），返回精确 `(path, BufferOffset, line, preview)`。已打开文档优先使用内存，未打开文档在后台读取磁盘；同一 canonical path / inode 只扫描一次。UI 以单调 generation 丢弃旧 query 的完成结果，并在打开文档 revision 变化后自动重跑，避免发布旧 `BufferOffset`；
- **知识库轻量索引（`WorkspaceIndex`）**：由同一后台快照逐文件构建，打开文档复用增量 CST，未打开文档通过 `pica-markdown` 全量解析，不打开 UI 文档：
  - 全库大纲直接复用 `pica_markdown::outline` 的 Heading / Slug / buffer ranges；
  - 闭合 YAML/TOML Frontmatter 解析为 JSON 元数据，保留 `title`、`tags`、`aliases` 及自定义键值；未闭合或非法 frontmatter 不进入元数据索引，语法诊断仍由统一 CST 诊断负责；
  - 行内链接/图片和 link reference definition 共用同一 CST `Destination` walker；比较百分号解码并词法规范化后的 `WorkspacePath`，提供出链、Backlinks 与断链状态，外部 URI、纯锚点和空目标不进入跨文件图；
  - 重命名/移动 `.md` 文件或目录时，流式 `RenameReferences` 计划只改写引用该路径的 CST `Destination` 内部区间，保留标题、query/fragment 和其余正文；目录移动同时按源文档的新位置重新计算相对路径；
  - 引用计划在写入前固定打开文档 revision 与未打开文档原始字节。应用时再次检查 rename 前置条件、revision 和磁盘内容；打开文档经 `Transaction` 提交，未打开文档按原 BOM/换行原子写入。多文件写入不是一个跨文件事务：运行期 I/O 失败会明确报错，调用方不得把已返回的错误理解为全部回滚。MCP `doc_rename(update_links=true)` 把同一完整计划保存在 `ProposalAction::Rename` 中，审阅方可看到全部受影响路径和精确 edits；接受时经文档闸门重新对账，并将内部 revision 冲突翻译为服务器不透明 token，绝不把会话内部计数泄露给客户端。

---

## 3. 内置 MCP Server 拓扑（`pica-mcp`）

`pica-mcp` 实现标准 Model Context Protocol（JSON-RPC 2.0），通过 `pica-cli` 提供统一入口 `pica mcp`，支持两种无缝切换的运行形态：

```text
External AI Agent (Claude Code / Codex / Cursor / Antigravity / Custom Agent)
        │  MCP over stdio (`pica mcp`) 或本地受限 HTTP/Socket
        ▼
   pica-mcp Server
        │
        ├─[检测到运行中的 Pica Desktop]──▶ Single-Instance Local IPC (Unix Socket 0600 / Named Pipe)
        │                                     └─ 直连 DocumentRegistry & DocumentSession
        │                                        (读实时内存 Rope/选区，写原子 Transaction)
        │
        └─[无桌面实例 / --headless]──────▶ 直接加载 pica-workspace + pica-export
                                              (原子读写磁盘，零 GUI 依赖)
```

- **Live-Attached 模式（主形态）**：通过与 Single-Instance 共用的本机 IPC 通道接入运行中的桌面端。传输由纯 Rust `pica-ipc` 提供版本握手、权限检查、长度/超时上限与有界 JSON 帧；桌面端的 `WorkspaceModel` 直接拥有同一个 `McpServer`，由后者拥有唯一 `WorkspaceSession`，避免 UI 与 MCP 各自打开独立会话：
  - 读取的是实时 `Rope`（包含未保存改动）以及当前活跃窗格上下文（文件路径、光标/选区、当前章节、实时诊断）；
  - 写入转为带来源标记的 `Transaction { origin: TransactionOrigin::Agent { .. } }`，自动广播给所有关联窗格修正光标与锚点；提交后由 UI 模型统一失效各 Pane，socket/后台线程只传输请求，不直接触碰 GPUI Entity 或另建可变工作区。实际提交点同时产生 range-only 的 `AgentChange` 元数据（document/path、真实 `TransactionOrigin`、提交后 revision、每个 edit 的提交前后 `BufferOffset` 范围及保存结果），由前台 `WorkspaceModel` 排空并发出事件；UI 不得从“revision 变了”反猜 client 或编辑范围，也不得保留 replacement 正文作为第二份文本；
  - `workspace_search` 与 `workspace_diagnostics` 在前台仅捕获不可变快照，目录遍历、磁盘读取、解析和诊断在后台执行；诊断任务结束前在后台重读磁盘源，避免前台为干净文件逐个打开文档。返回前台后仅为含诊断的文件经同一 `DocGate` 重新打开/对账并签发 opaque revision；打开文档按 revision 复核，扫描后 source 或 revision 已变化的文件进入 `stale`，不得把缓存诊断当作当前结果；
- **Headless 模式**：无桌面端时通过 `pica mcp --workspace <dir>` 独立运行，共用同一套 `pica-workspace`、`pica-markdown` 与 `pica-export` 代码，所有写操作依然通过原子写入落盘。

CLI 的模式选择是显式且无隐式降级：`pica mcp` 默认仅在桌面 socket 已存在时进入 Live；`--live` 强制连接桌面，握手失败、工作区不符或连接中断都会直接报错，不会另开磁盘会话；`--headless` 即使桌面正在运行也打开独立的 Headless 工作区。`--mode` 只配置 Headless，Live 始终使用桌面持有的唯一写策略。每个 Live socket 连接在 MCP stdio 生命周期内保持复用，分别保存 `initialize` / client-info 状态，可同时服务多个客户端；断连只清理该客户端生命周期，不删除仍待人工审阅的提案。请求与响应均使用有界帧，stdio 超长行、非法 UTF-8 和 notification 无响应的规则与 Headless 一致。

Live 和 Headless 共用 `pica_mcp::stdio` 的输入分帧、解析错误响应和输出刷新。Live 在此之上转发请求，Headless 在同一进程内处理请求。本机 IPC 独立校验自己的帧长度和握手。

当前传输实现仅支持 Unix 当前用户 socket（私有目录 `0700`、socket/lock `0600`）；Windows Named Pipe 仍是后续平台工作，不能将文档中的目标拓扑视为已经可用。桌面每条连接的 socket 阻塞读写运行在独立 OS 线程，GPUI 前台只执行协议分发和共享文档命令；窗口关闭后监听端点被释放。

---

## 4. MCP Resources（只读结构化上下文）

| Resource URI | 内容 | 说明 |
| --- | --- | --- |
| `pica://workspace/info` | 工作区根目录、打开文档列表、权限模式 | 供 Agent 了解当前工作台状态 |
| `pica://workspace/tree` | 目录树与 Markdown 文档清单 | 遵守 `.gitignore` 与沙箱边界 |
| `pica://editor/active` | 当前活跃文件路径、`revision`、光标/选区 `BufferOffset`、选中文本、所属章节 Slug | 仅 Live-Attached 模式有活跃窗格态 |
| `pica://doc/{rel_path}` | 文档完整 Markdown 源码 | 优先返回内存实时 `Rope`；仅限文件树列出的 Markdown 文件（见 §5.2「文档闸门」） |
| `pica://doc/{rel_path}/outline` | 标题层级树（`level`、`title`、`slug`、`buffer_range`、`line_range`） | 零拷贝大纲视图 |
| `pica://doc/{rel_path}/frontmatter` | 闭合 YAML/TOML Frontmatter 的 JSON 对象 | 与 `doc_frontmatter` 共用 CST 定位与解析；缺失或非法时为 `null` |
| `pica://doc/{rel_path}/ast` | 完整 Pandoc JSON AST、当前 `revision` 与路径 | 直接由 `pica-markdown` CST 生成，使用安全默认资源与 HTML 策略 |
| `pica://doc/{rel_path}/backlinks` | 指向本文档与本文档指出的跨文件链接列表 | 来自 `WorkspaceIndex` |

---

## 5. MCP Tools（语义级查询、精准编辑与导出）

### 5.1 查询与导航类 Tools（只读）

| Tool | 核心参数 | 返回内容与用途 |
| --- | --- | --- |
| `workspace_search` | `query`, `regex`, `case_sensitive`, `frontmatter_filter`, `limit` | 全局跨文件搜索，返回文件路径、行号、精确 `BufferOffset` 与上下文摘要 |
| `doc_read` | `path`, `section_slug?` 或 `line_range?` | 支持按 **Heading Slug 章节** 或行范围局部读取，附带当前 `revision`，大幅节省上下文 |
| `doc_outline` | `path` | 返回结构化大纲与每个章节精确范围 |
| `doc_frontmatter` | `path` | 返回解析后的 YAML/TOML Frontmatter 结构化对象 |
| `doc_ast` | `path` | 返回同一 CST 的完整 Pandoc JSON AST（含 `pandoc-api-version`）及不透明 `revision` |
| `doc_backlinks` | `path` | 返回入链与出链及断链状态 |
| `proposal_get` | `proposal_id` | 只读：返回**自己**提交的提案状态（`pending` / `accepted` / `partially_applied` / `rejected`）、基线 revision、`plan_hash` 与时间戳，不含 diff；他人提案与未知 id 均返回 `NOT_FOUND`。历史为有界内存记录（1024 条，优先淘汰最旧的已结束项） |
| `doc_diagnostics` | `path` | 返回同一工作区 `.pica-lint.toml` 下的 `VMD001–VMD204`、子语言/沙箱资源检查与 `VML001–VML003` 风格 lint，以及实际存在的 `CodeAction`；CLI/MCP 在同一不可变 revision 快照上同步检查，未提供修复的子语言/资源诊断不得伪造 action |
| `workspace_diagnostics` | 无 | 扫描所有 listed Markdown 文档；打开文档优先使用未保存的内存 `Rope`/CST，其余读取磁盘。仅列出含诊断的文件，每项带 opaque `revision`、精确 UTF-8 span、1-based line、实际 CodeAction 与 `has_safe_fixes`；读取/UTF-8 失败进入 `skipped`，Live 后台扫描后发生变化的文件进入 `stale`，其他发布时闸门对账失败进入 `errors`，均不得伪装为干净结果 |
| `editor_get_context` | 无 | Live 模式下返回当前活跃文件、选中文本、光标所在章节与可见行范围 |
| `editor_reveal` | `path`, `section_slug?` / `offset?` | Live 模式下在桌面端打开/切换文件并平滑滚动高亮目标位置，引导用户视线 |

### 5.2 精准写入类 Tools（强并发保护 + 原子事务）

**核心并发不变量**：所有文档写工具**必须携带 `expected_revision: u64`**。若期间用户手动编辑导致 `Rope` 版本变化，工具立即返回 `REVISION_CONFLICT` 错误（附带最新 `revision`），绝不在过期偏移上盲写破坏文档。

**`revision` 是不透明的服务器级令牌**：会话内部的 `Revision` 是“每次打开从 0 计数”的数字，文件改名后重建、关闭再打开、外部修改后重载都会复用数字，因此协议中出现的每个 `revision`（工具结果、资源、提案）与每个 `expected_revision` 都是服务器全局严格递增的令牌（从 1 起；同一文档同一版本取同一令牌，`DocumentId` 永不复用，故重开/重载/重建的文档必得新令牌）。客户端只能原样回传，不得做算术假设。

**文档闸门**：所有 `doc_*` 工具与 `pica://doc/...` 资源走同一入口——路径必须是 Markdown 文件（否则 `INVALID_PATH`），且必须是默认工作区文档清单会列出的文件（隐藏项、`.gitignore` 忽略项与 `.git/` 一律按“不存在”处理，返回 `NOT_FOUND`，不泄露其存在）；Files 面板的 ignored 可见性开关只是交互式展示选项，不改变这里的 listed-document 语义。`doc_create` / `doc_rename` 的目标同样必须是 Markdown 且被列出；`workspace_search` 与 `workspace_diagnostics` 只访问被列出的文件。

**磁盘对账**：文档在加载与每次保存后记录磁盘指纹（长度、修改时间、字节哈希）。每次经闸门访问先对账：文件被外部改动且文档干净、无窗格 → 重新加载（新 `DocumentId`、新令牌）；文档有未保存改动或挂有窗格 → 返回 `DISK_CONFLICT`，由用户在编辑器中处理；保存前再次对账，文件已变或已消失则拒绝写入（`DiskChanged`），绝不覆盖他人的改动。

**提交成功但保存失败**：提交已生效的事务不回滚（文档在内存中为脏）。结果仍是成功：`status: "applied"`、新的 `revision`、`saved: false` 与 `save_error: { code, message }`（保存成功时 `saved: true` 且无 `save_error`）。`accept_proposal` 在提交成功后即移除提案并在 `ProposalOutcome` 中返回同样信息；提交之前的任何失败则提案保持待审、文档不变。

**资源上限（`ServerConfig`）**：`max_pending_proposals`（默认 256，超出返回 `TOO_MANY_PROPOSALS`）；`max_payload_bytes`（默认 8 MiB，一次调用全部文本参数——内容、替换文本、单元格文本——之和，超出返回 `INVALID_ARGUMENT`）；`max_line_bytes`（默认 32 MiB，`serve` 遇到更长的输入行时不缓冲、直接丢弃至行尾并回复一次 `-32700`，之后继续服务）；`max_cached_documents`（默认 64，服务器自己打开的文档超出时按 LRU 关闭干净、无窗格、无待审提案引用的文档，宿主打开的文档永不关闭）。重复的 `initialize` 返回 `-32600`，客户端名以第一次为准。

| Tool | 核心参数 | 行为与语义保障 |
| --- | --- | --- |
| `doc_apply_edits` | `path`, `expected_revision`, `edits: [{ range, replacement }]` | 多处字节/行列替换合并为单次原子 `Transaction` |
| `doc_edit_section` | `path`, `expected_revision`, `section_slug`, `mode(replace\|append\|prepend\|insert_after)`, `markdown` | 由 CST 精确定位标题章节边界（含子标题范围），避免行号错位 |
| `doc_update_frontmatter` | `path`, `expected_revision`, `patch` / `remove_keys` | 精确更新/创建 YAML/TOML Frontmatter 键值，保持正文零改动 |
| `doc_edit_table` | `path`, `expected_revision`, `table_index`, `op(set_cell\|insert_row\|delete_row\|insert_col\|delete_col)` | 复用 `pica-editor` 纯函数 `table_rewrite`，自动转义管道符与 `<br>`，绝不破坏表格对齐 |
| `doc_apply_quickfix` | `path`, `expected_revision`, `diagnostic_code`, `span`, `action_kind` | 执行 `doc_diagnostics` 返回的结构化修复（如补全闭合围栏、补齐表格列、单项 lint 修复） |
| `doc_apply_lint_fixes` | `path`, `expected_revision` | 显式将当前全部兼容 lint 首选修复合并为一次原子事务；继续走审阅/自动应用策略，不触及其他文件或保存时自动修复 |
| `workspace_apply_safe_fixes` | `files: [{ path, expected_revision }]` | 对扫描选定文件应用当前稳定、首选、非破坏性的结构化 QuickFix；逐文件重新经文档闸门、磁盘对账和诊断计算，绝不重放缓存 edits。每文件独立事务/结果，失败隔离；`review_required` 为每文件生成独立提案，`auto_apply` 才提交保存，不承诺跨文件整体回滚 |
| `doc_create` | `path`, `content`, `overwrite=false`, `expected_revision?` | 新建 Markdown 文档并原子落盘（只创建新文件）。目标已存在时必须 `overwrite=true` 且携带 `expected_revision`（缺失为 `INVALID_ARGUMENT`），此时按 `doc_apply_edits` 同一路径整文替换（同一闸门、同为一次可撤回事务，对已打开文档同样适用）；目标不存在时 `overwrite` 无意义 |
| `doc_rename` | `from_path`, `to_path`, `update_links=true` | 重命名文档并默认更新全部入链及移动文档的出链；完整引用计划进入同一审阅提案，接受前逐文件重新对账。每篇打开文档是一次可撤销事务，但跨文件写入不承诺整体回滚 |

工作区修复的推荐 Agent 流程是：`workspace_diagnostics` → 选择带 `has_safe_fixes=true` 的文件并原样回传其 revision 调用 `workspace_apply_safe_fixes` → 再扫描。单项备选 action 继续用 `doc_apply_quickfix`；没有安全结构化修复或修复后仍存在的语义问题，由 Agent 根据诊断 span 使用 `doc_apply_edits`、`doc_edit_section`、`doc_edit_table`、`doc_update_frontmatter` 等精确工具处理。批量白名单默认排除 `DisableOpeningFence` 等改变语义的选项；批量结果中的每个 `failed` 都带独立 `code`/`message`，不会掩盖已成功的其他文件。

### 5.3 `doc_export`：独立的 `ArtifactWrite`

`doc_export` 的参数为 `path`, `format(html\|pdf\|docx\|epub\|odt\|rtf\|latex\|typst\|pptx\|plain\|markdown)`, `output_path`, `standalone?`, `theme(light\|dark)?`, `overwrite=false`, `expected_output_fingerprint?`。既有新建产物调用无需迁移。

导出读取源文档的当前内存 `Rope` / CST，但写入独立产物，因此具有独立的 **`ArtifactWrite`** 语义，MCP 注解为 **`readOnlyHint=false`**；它既不是普通 Read，也不套用文档 Write 的 `expected_revision` / `Transaction` 语义。权限策略按目标状态分别处理：

- **新建非 Markdown 产物**：在 `read_only`、`review_required` 和 `auto_apply` 下都立即导出，保持既有自动化能力，不创建提案。
- **已有目标**：必须显式传入 `overwrite=true`；否则返回 `ALREADY_EXISTS`，并附带 `current_output_fingerprint`，供 Agent 明确重试。Markdown 目标永不通过 `doc_export` 覆盖，即使传入 `overwrite=true` 也不例外。
- **已有非 Markdown 目标且 `overwrite=true`**：

| 模式 | 行为 |
| --- | --- |
| `read_only` | 返回 `WRITE_FORBIDDEN` |
| `review_required` | 创建本地人工审阅提案，绑定源文档 revision 与当前输出指纹 |
| `auto_apply` | 必须提供 `expected_output_fingerprint`，缺失返回 `INVALID_ARGUMENT`；匹配后应用 |

`expected_output_fingerprint` 是已有目标**精确字节**的 SHA-256，编码为 64 个小写十六进制字符；提案创建或直接应用对账时不匹配返回 `DISK_CONFLICT`。Agent 使用 `ALREADY_EXISTS` 返回的指纹重试时，初始提案创建或直接应用仍会重新对账，不能把先前响应当作免检凭证。

导出先写入与目标同级的临时文件。新建目标使用原子 no-clobber 发布；覆盖则在发布前一刻重新验证工作区沙箱、源/输出非别名、目标类型和精确指纹。若目标在导出期间变化或消失，操作失败而不是覆盖。审阅提案被接受时还会重新检查源文档 revision。

输出必须留在工作区内，词法路径或解析后的真实路径中任何 `.git` 路径组件都始终禁止；其他隐藏目录或被 gitignore 的输出目录则有意允许，以支持 build/dist 工作流，但仍受沙箱与覆盖规则约束。输出不要求出现在文档文件树中；源文档仍必须通过 §5.2 的 listed-document 文档闸门。已有 Markdown 按请求路径与真实路径共同识别，不能借 `.html` 等 symlink 别名覆盖。

导出仍使用 `pica-export` 统一 CST → Pandoc JSON AST 管线。HTML 默认注入所选主题的本地 CSS；编译/容器格式的 Mermaid 在临时目录预渲染为 SVG 或高 DPI PNG，并随任务结束清理，LaTeX/Typst/Plain/Markdown 源码产物保留 Mermaid 代码与原始安全相对图片路径，不留下失效临时链接。MCP 固定使用 `ImagePolicy::LocalOnly`，不接收开启远程图片的参数，HTTP(S)、绝对路径与逃逸路径图片在进入 Pandoc AST 前降级为 alt 文本。

---

## 6. 权限模型、人机协同审阅与安全边界

Live 的 Author、Reviewer 和人工审批共享同一提案存储。方法参数、角色和错误码见 [多角色审阅协议](mcp-reviewer-protocol.zh-CN.md)。

### 6.1 三级工作区写入策略（可按工作区配置）
1. **`read_only`**：开放查询、大纲与诊断，拦截文档写入；`doc_export` 仅允许立即新建产物，覆盖已有非 Markdown 目标返回 `WRITE_FORBIDDEN`（见 §5.3）；
2. **`review_required`（推荐默认）**：Agent 提交的文档写入生成 **待审提案（`PendingAgentProposal`）**，在编辑器主内容区的 **Review Center** 页面以完整 Diff 分页展示，活动栏只显示待审计数；用户点击 **Accept** 后作为原子 `Transaction` 落入 `Rope`，点击 **Reject** 立即丢弃；`doc_export` 新建产物仍立即导出，仅已有非 Markdown 目标的覆盖生成文件操作提案；
3. **`auto_apply`**：Agent 文档写入直接作为原子 `Transaction`（标记 `TransactionOrigin::Agent`）生效，界面短暂提示变更行槽并支持一步 `Cmd+Z` 完整撤回整次 Agent 事务；`doc_export` 按 §5.3 的独立 `ArtifactWrite` 与输出指纹规则应用。

### 6.2 完整、精确且可分页的本地审阅协议

`review_required` 的提案在提交时同时捕获不可变审阅基线：普通编辑保存廉价 CoW `Rope` 句柄，rename 引用计划为每篇打开或仅磁盘文档保存其原始 `Rope`；仅在 `policy::apply` 时才重新检查真实文档的 revision、磁盘 preimage、沙箱与 rename 前置条件。若提交时无法取得与 edits 精确对应的表示，工具以 `REVIEW_UNAVAILABLE` 失败且不创建提案，绝不退化为空 `before`、截断文本或从当前新文本猜测旧文本。该捕获只发生在 `review_required`；`auto_apply` 与 `read_only` 不执行捕获，也不会被审阅可用性阻塞。

桌面在前台通过以下 Rust API 完成人工审阅。Live Reviewer 通过协议中的工具访问同一份审阅数据。

```rust
McpServer::review_manifests(&mut self) -> Vec<ProposalManifest>
McpServer::review_preview_page(
    &mut self,
    id: ProposalId,
    cursor: Option<&str>,
) -> Result<ProposalPreviewPage, McpError>
McpServer::accept_proposal(
    &mut self,
    id: ProposalId,
    expected_plan_hash: &str,
) -> Result<ProposalOutcome, McpError>
```

- `ProposalManifest { id, client, kind, paths, file_count, edit_count, plan_hash, status }` 是完整轻量清单。`paths` 排序去重并包含所有受影响路径（rename 同时含 `from`、`to` 与全部引用文档）；`file_count` 按操作前文档身份计数，因此 rename 的 `from`/`to` 是同一个文件，`edit_count` 是逻辑文本替换数（create 计 1，rename 目录项本身不计文本替换）。`plan_hash` 是 64 个字符的小写十六进制 SHA-256，确定性覆盖操作类别、路径、并发基线、全部 edits、精确 before 范围与 replacement；它不依赖 proposal id、当前 revision 或分页位置，所以 stale/current 状态变化不会改变哈希。
- `ProposalPreviewPage { manifest, hunks, next_cursor }` 只物化所选提案的一页。每页最多 **64 个 `PreviewHunk` 记录**，且所有记录的 `before.len() + after.len()` 总和最多 **8 KiB**（8192 字节，二者共用预算）。单条超长 before/after 会拆成多个 UTF-8 边界安全的 continuation 记录，不添加省略号或截断标记。每条记录带 `edit_index`、原始 `start`、相对 before/replacement 的 `before_offset`/`after_offset` 及 `before_complete`/`after_complete`；按 `edit_index` 和偏移顺序拼接所有页的 `before`、`after` 即得到逐字节精确的原始与替换文本，rename 的打开及仅磁盘引用文档完全相同。
- `next_cursor` 是不透明字符串，内部绑定该提案的 plan hash 与流式位置。调用方只能原样回传；格式非法、位置无效或用于不同 hash 的提案时返回 `McpError::PreviewCursorMismatch`，不静默跳页。stale 只改变 `manifest.status`，捕获的 before 和 plan hash 保持不变，因此已取得的 cursor 仍可继续精确审阅。
- Accept 必须回传所审阅 manifest 的 `expected_plan_hash`。服务器在进入 `policy::apply` 之前比较它；不匹配返回专用 `McpError::PlanHashMismatch`，提案与 workspace 均不变，即使提案同时已经 stale 也先报告哈希不匹配。匹配后仍完整保留 `expected_revision`、磁盘对账、沙箱、stale 与 post-commit/save-error 语义。

审阅列表只构造 manifest，不克隆整个队列的 diff；单页除 manifest 与游标外只持有有界 hunk 元数据及最多 8 KiB 文本。普通编辑提案只增加 CoW 基线；rename 复用计划捕获的原始 `Rope` 及既有磁盘 preimage/更新字节。UI 可以逐提案、逐页审阅，不能以“响应太大”为理由隐藏第 65 项或长 replacement 的后续内容。

Author 可轮询 `proposal_get` 查看自己发起的提案，Reviewer 可查询其有权审批的提案。Live 使用宿主分配的连接身份及已登记 principal。已登记 Author 重连后可查询同一 principal 的提案，匿名连接按单次连接隔离。Headless 的查询范围是当前 stdio 进程。状态包含 `pending`、`accepted`、`partially_applied` 和 `rejected`。待审编辑额外返回按当前 revision 派生的 `freshness`，审批前置条件失败时返回 `last_error`。审批完成后 `resolved_by` 记录决策者（人工为 `{"kind":"human"}`，Reviewer 另附 principal 和显示名），`outcome` 返回编辑的新 revision、`saved` 和 `save_error`，跨文件 rename 仅保留汇总及重试提案 ID。历史保存在内存中，按有界容量淘汰最早结束的记录。

同一 Live socket 按请求顺序返回响应；不同客户端的提交、Reviewer 审批和人工审批都在桌面前台串行处理，写入由 revision 校验决定。两个客户端基于同一 revision 提案时，接受一笔后另一笔会进入 Stale，人工仍可拒绝它或让作者按当前 revision 重新提交。

`doc_export` 覆盖提案在本地审阅 manifest 与预览中按**文件操作**表示，不为导出产物伪造文本 diff、`before`/`after` 或 `PreviewHunk`。其 `plan_hash` 绑定操作类别、输出路径、源 revision 与当前输出指纹；Accept 须回传 `expected_plan_hash`。Agent 审批还需有效的 Live Reviewer 授权，并经过同一提案执行闸门。

### 6.3 严格安全护栏
- **工作区路径沙箱**：所有文件路径先做规范化解析（含穿透符号链接校验），严格限制在当前 Workspace 根目录内；越界路径一律拒绝；
- **仅限本机单用户传输**：默认仅提供 `stdio`（由宿主进程直接拉起）与当前操作系统用户独占权限的本机 IPC（Unix Socket `0600` / Windows 当前用户 Named Pipe）；**禁止默认监听任何非 loopback 网络端口**；如未来提供本地 HTTP（Streamable HTTP），必须绑定 `127.0.0.1` 并强制每会话随机 Bearer Token；
- **零隐私外泄**：`pica-mcp` 仅响应用户本地显式配置的 AI 客户端请求，Pica 自身不主动向任何第三方云端上报文档或配置。

### 6.4 桌面 Live 配置、启停与运行时权限

「设置 → 官方插件」用 `plugins.live_mcp` 保存桌面启用状态，`[mcp]` 保存策略与凭证：

- 新安装默认关闭 Live MCP。升级时保留旧 `mcp.enabled` 的选择。关闭后，桌面结束 Live 会话、取消该插件的后台任务，并拒绝 Live 请求（包括已有连接上的后续请求），错误码为 `mcp_disabled`。同一 Single-Instance socket 仍处理桌面激活与打开文件。
- `write_mode = "read_only" | "review_required" | "auto_apply"` 默认 `review_required`。保存后当前工作区的 `McpServer` 立即更换策略，所有现有及后续 Live 客户端共享这一策略；不能只写入文件、等待下次启动；
- `allow_agent_review = false` 默认由用户处理待审提案。在 `review_required` 下开启后，已登记的 Reviewer 可以审批其他 principal 的提案。前台每次决定前复核当前设置和角色，已有提案继续等待决定；
- 开关只管桌面 **Live-Attached**。`pica mcp --headless` 是用户显式启动、独立读写磁盘的进程，其 `--mode` 只属于该进程；桌面设置不能停止或修改已运行的 Headless 进程，也不得把 Headless 显示成桌面实时连接。

设置页显示当前 canonical 工作区、Live 可用性、当前用户 Unix socket / stdio 边界和实际解析到的随包 `pica` 路径。`pica` 从桌面可执行文件旁解析（macOS `Contents/MacOS/pica`，Linux `bin/pica`，Windows 同目录 `pica.exe`），不假定 PATH 已配置；找不到时禁用复制并给出安装提示。

Live 与 Headless 分别生成通用 stdio JSON，路径和参数经 JSON 序列化而不是 shell 拼接：Live 固定 `--live`，Headless 固定 `--headless --mode <read-only|review-required|auto-apply>`。复制不会改写第三方客户端配置。当前平台不支持 Live 时不得把失败描述为网络故障；非 Unix 仍可使用 Headless。操作步骤、能力矩阵与限制见 `docs/mcp-client.zh-CN.md`。

### 6.5 事件驱动的 Agent 编辑反馈（无 presence 协议）

- 普通编辑在 `DocumentSession::commit` 成功后、rename 引用更新在各自打开文档提交成功后记录 `AgentChange`。每个 `AgentEditRange` 都由该笔事务的真实 edits 计算，after 范围是全部同批 edits 应用后的坐标；删除产生空 after 范围，UI 画位置标记而不是虚构被删文本。保存失败不回滚事务，因此活动仍须显示，并明确 `saved = false` 与错误。
- `WorkspaceModel` 只在实际 Live 调用或本地 Accept 后排空这些记录并发出 `ModelEvent::AgentActivity`。普通用户事务、只读调用、review 提案入队、拒绝、stale/冲突失败都不会产生 Agent 活动。每篇文档仍有一次原子事务和一步 Undo；多文件 rename 保持逐文件结果，不能宣称跨文件原子。
- 每个 `EditorView` 把自己的瞬时高亮注册为 `DocumentSession::track` 的选区锚点。后续 Agent/用户事务、Undo/Redo 经同一映射广播移动锚点；高亮到期、断连清理、视图释放时立即 `untrack`。高亮不修改 Rope、revision、`saved_revision`、选区或 Undo，也不是持续 Agent 光标。
- 高亮新增/到期只置 `DirtyFlags::DECORATIONS`，用现有可见块和文本映射重算装饰 quad，不重建 DisplayMap、不 shape 正文、不触发整篇 LAYOUT。真正的文本提交仍按原路径置 `LAYOUT | DIAGNOSTICS`。
- Review Center 仅在提案仍为 Ready 时允许 hunk 导航：按 hunk 的原始 path/range 打开对应文档并短暂高亮。Stale 提案保留其捕获的历史 Diff，但拒绝把旧 offset 当成当前 revision 的范围。接受后则使用真实 `AgentChange.after`，而不是从有界 preview 反推。
- 设置页显示已初始化 Live client 数、待审数、最近 client/path/保存结果及传输错误；Workbench 另以 toast 提示实际应用和保存失败。这些都是请求/提交事件派生的状态。当前没有逐 token 写入通道，也没有持续 Agent 光标、选区或 presence 消息。
