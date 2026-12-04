# Pica 插件系统技术设计

> 文档性质：第 0 节记录随 Pica 分发的官方插件。第 1 节起是第三方插件技术提案，**Proposed / 待验证**。
> 跟踪 issue：[#157](https://github.com/shihuaidexianyu/pica/issues/157)；生态路线图与分层子 issue：[#182](https://github.com/shihuaidexianyu/pica/issues/182)（#162–#181）。
> 本文定义目标、协议语义、运行时边界、性能归因和验收标准；合入本文不代表插件 API 已冻结或功能已经实装。
> 实现前必须根据评审和原型结果更新本文；任何实现不得把尚未验收的候选细节当成既有能力。

---

## 0. 官方插件

Pica 的产品核心是基础 Markdown 编辑。全部官方插件关闭后，用户仍可打开本地 Markdown，使用 Source 和基础 Live 预览，输入、查找、撤销、保存和在本地文件之间导航。宿主持有唯一的文档会话、Markdown 语法树、撤销历史、焦点和窗口状态，并提供设置、文件访问和后台任务服务。

超出基本编辑流程的功能归入随 Pica 分发的官方插件，统一在「设置 → 官方插件」启用。每个插件声明稳定标识和所属命令。宿主在入口、键位和实际执行处检查已保存的启用状态。停用后文档原文和功能配置可继续使用，增强渲染回到可读、可编辑的文本。各批进度由 #371 跟踪。

| 官方插件范围 | 迁移边界 |
| --- | --- |
| 编辑增强 | 文档格式化、代码语言高亮、Mermaid、公式排版、表格结构菜单和诊断修复按需启用。基础文本操作、解析和普通 Markdown 显示由宿主提供。 |
| 导出与发布 | 文档导出、站点构建、本地站点预览、发布适配器和目标设置通过插件接入。 |
| 资源与媒体 | 独立 PDF、图片、音视频视图、嵌入媒体播放和媒体导入按需启用。 |
| 外部集成 | Git、GitHub、飞书、MCP 与 Agent 审阅按需启用，复用文档事务和任务中心。 |
| 工作区增强 | 批量操作、工作区级诊断和其他超出基本文件导航的工具按功能启用。 |

PDF 阅读器作为随包插件提供独立 PDF 预览、搜索、选区和页面链接。工作台统一检查打开权限，停用时收回 PDF 页和后台工作，保留文档导出插件的 PDF 输出能力。见 #381。

飞书同步是首个官方插件。新配置默认关闭，升级已有配置时保留飞书能力。停用会撤下入口并释放当前工作区的同步状态，CLI 路径、快捷键配置和笔记绑定会留在原处。重新启用后可继续使用。显式检查连接允许使用当前设置草稿中的 CLI 路径。

官方插件使用与宿主同版本的 Rust 模块。新安装默认关闭扩展，版本迁移保留用户已有的选择与此前可用的能力。格式化、代码语言高亮和 Mermaid 由 #372 接入。第三方生态的权限、安装和 Wasm 运行时见下文。

### 0.1 最小接入模型

一个官方插件由稳定 ID、设置页名称及说明、贡献声明组成。应用组装处列出随包插件，设置按 ID 保存启用状态。当前构建没有提供的插件配置仍可往返保存。宿主按贡献点发现已启用的能力，并在命令执行前检查启用状态。名称、命令 ID 和围栏语言可在启动时静态读取，查看设置或菜单无需运行插件。

贡献点按宿主需要验证的输入、输出和生命周期设计，每个扩展经最窄的接口接入。

| 贡献点 | 插件提供 | 宿主负责 | 进度 |
| --- | --- | --- | --- |
| 命令 | 稳定命令 ID、标题、快捷键、目标与入口。 | 组装动作注册表，解析当前文档与焦点，统一撤销、停用和快捷键。 | #374 迁移格式化和飞书，#376 迁移单篇文档导出及 File 菜单。 |
| 插件设置 | 设置区内容和搜索词。 | 绘制统一开关，保存草稿，在启用时展示配置。 | #374 迁移飞书的连接配置入口。 |
| 围栏预览 | 唯一的语言名、源文本限制、纯渲染函数。 | 提取可见围栏正文、排队、有界缓存、布局、停用及原文回退。过期结果只属于旧实例。 | #374 迁移 Mermaid。 |
| 标注与文字样式 | 带版本的诊断、修复或语义范围。 | 统一 UTF-8 坐标，应用主题，限制视口工作量。 | 代码高亮已可启停，贡献声明待接入。 |
| 面板与资源 | 面板标识、文件类型和打开请求。 | 控制导航、焦点、文件身份、视图可见性和关闭后的回收。 | #381、#383、#386 已接入桌面侧栏与资源入口。 |
| 导出与任务 | 有界输出或后台任务的计划、进度和结果。 | 管理任务 ID、取消、超时、目标确认和最终落盘。 | #371 |

命令 ID 在产品内唯一，围栏语言名按 ASCII 大小写无关匹配。重复声明在测试中拒绝。每个贡献点保留各自的类型契约，以便宿主验证能力；新插件只声明使用的贡献点。官方宿主当前使用编译期注册表，同一份工作区和编辑器数据可供以后接入第三方的版本化 API。

新增围栏预览时，在插件模块中实现 `FenceRenderer`，用 `Contribution::Fence` 注册，再把插件列入桌面组装清单。渲染函数接收 UTF-8 围栏文本、深浅配色和缩放，返回带尺寸的 RGBA 像素或错误。宿主限制输入、像素大小、排队和缓存。停用后丢弃等待项，已运行的原生回调返回时丢弃过期结果。当前 Mermaid 渲染器保有自己的执行时限。

### 官方插件管理

「设置 → 官方插件」按使用场景组织随包插件，并可筛选已启用项。每个插件有稳定 ID、名称、用途、主要类别和使用位置。管理页始终从同一个注册表读取这些元数据，按名称、入口、命令和设置词检索。插件专属设置在对应条目展开，共享运行环境仍从相关设置页管理。见 #389。

`OfficialPlugin` 提供可静态读取的描述，`Contribution` 声明插件真正提供的能力。宿主按命令、面板、设置、渲染等类型装配入口，有运行状态的插件通过生命周期回调释放自己的资源。插件管理读取和启停使用同一个稳定 ID；类别或位置说明的变化不影响已有的配置和快捷键。

### 0.2 文档导出插件

桌面「文档导出」插件注册 `document.export` 及其原有快捷键。File 菜单、命令面板、工具栏、标签页和文件树共用该动作及启用状态。工作台按提交后的启用状态通知插件。停用会关闭导出表单，使旧的输出替换确认失效，并经任务中心请求取消在途导出。任务中心继续接收取消结果和清理状态。

实际转换仍读取用户启动导出时的文档快照，沿用文件替换确认和暂存产物。站点导出、网站发布、CLI 和 MCP 各自管理入口，继续共用 Pandoc / Typst 运行环境。新配置默认关闭桌面文档导出。配置迁移保留原有使用方式和快捷键。

### 0.3 站点导出和发布插件

「站点发布」同时提供静态站点导出以及向 Git 远端和 GitHub Pages 发布。它注册站点命令、文件树和账号菜单入口、发布侧栏及发布范围操作。单篇文档导出可独立启用。已有配置升级时保留站点能力，新配置默认关闭。

停用时撤下入口，收起当前站点界面并取消在途站点任务。已打开的确认、上传与登录后的续传都受同一窗口的插件启用周期约束。任务中心等待后台转换和推送实际停止。用户已经提交的远端操作可能先于取消完成，任务中心据实际结果报告。网站发布目标、发布范围和增量缓存保留在工作区，独立 CLI 按其原有入口运行。见 #378。

### 0.4 编辑增强插件

公式预览、表格操作、Markdown 检查与修复各自启停。公式插件提供后台渲染函数，宿主按可见范围排队、限制缓存并校验结果归属。停用后公式以可编辑的源文本显示。表格插件提供结构操作，宿主保留基本表格显示、单元格输入和文档事务。

检查与修复插件使用宿主的诊断、工作区任务和修订校验。停用后收起诊断和修复入口，清除旧检查结果并请求取消在途检查与批量修复。单独运行的 CLI 检查继续通过原入口调用分析逻辑。新配置默认关闭，旧配置升级保留原有能力。见 #380。

### 0.5 独立媒体预览插件

图片、音频和视频通过桌面资源分类接入「媒体预览」。停用后关闭媒体预览页并释放图片与播放器。后台分类结果携带启用周期，旧周期不能再打开预览。当前周期识别出的媒体文件在停用期间显示启用入口说明。普通文本和其他二进制资源继续由宿主打开。见 #383。

### 0.6 笔记媒体、外部集成与工作区工具

「笔记媒体」提供文档内音视频、媒体选择和落盘导入。关闭后编辑器继续显示基本 Markdown 图片，音视频回到普通 Markdown 投影，工作区内的拖放可插入普通链接。停用会释放播放器、取消在途导入并丢弃旧启用周期的媒体选择结果。已有文件及引用保留。

「Git」提供仓库面板，「GitHub」提供账号入口和创建仓库。「站点发布」可独立调用共同的 Git 与 GitHub 服务。停用会取消相应面板及创建仓库任务，不注销已保存的 GitHub 会话。工作区工具提供大纲、跨文件搜索及笔记元数据卡片，停用后取消搜索并回到文件树。单篇查找、快速打开和目录导航属于核心。

「Live MCP」管理桌面连接的接入、授权和任务。停用后拒绝新的 Live 请求，并取消桌面 MCP 发起的后台工作。独立 CLI 继续运行。「Agent 审阅」控制桌面审阅页、提示与装饰，提案由工作区宿主保留。启用 Live MCP 且采用需审阅写入时，可单独打开 Agent 审阅插件处理提案。

新配置默认关闭上述插件。旧配置升级时保留既有入口，并把旧 `mcp.enabled` 选择迁移到 `plugins.live_mcp`。全部插件关闭时，基本 Markdown 的打开、实时编辑、单篇查找、撤销和保存仍由同一文档会话完成。见 #386。

## 1. 背景与生态定位

Pica 需要插件系统来承载用户命令、文档处理、工作区自动化以及未来的诊断和原生 UI 扩展。插件不应只是“能够执行的一段代码”，而应是通过稳定 Host API 与同一个编辑内核协作的受控客户端。

插件系统同时带来两类风险：

1. **一致性风险**：插件绕过 `DocumentSession` 直接写文件、使用过期偏移、另开工作区或另挂 Markdown parser，会破坏单实例、多 Pane、Undo、导出和 MCP 的统一语义。
2. **响应性风险**：插件死循环、大文档复制、事件风暴或昂贵的宿主操作会让用户认为 Pica 卡顿。即使插件逻辑在后台，如果最终仍在主线程执行无界提交，也依然会造成真实卡顿。

因此，插件协议、安全边界、性能隔离和响应时间归因必须一起设计，不能先开放任意扩展点再补治理。

### 1.1 生态定位与分层

**定位（所有者决定，2026-11-27）**：Pica 核心保持闭源，插件生态公开，参照 Obsidian：公开的插件 API 文档、开源 SDK 与示例插件、公开的插件索引仓库、第三方作者。这意味着插件 API 是对外承诺的产品面，必须版本化、可兼容演进，并以最小权限为默认。

**证据**：Obsidian 公开统计（2026-11-27 抓取，共 11004 个插件）。按能力类别归并，下载量单位为百万：

| 能力类别 | 代表插件（下载量） | Pica 对应层 |
| --- | --- | --- |
| 围栏块/面板渲染 + 库级元数据查询 | Excalidraw 9.21、Dataview 5.40、Tasks 4.69、Kanban 2.86、TaskNotes 2.86、Admonition 1.03、Meta Bind 0.61 | C（Excalidraw 级画布最后） |
| 命令、文本变换、模板与片段 | Templater 6.30、QuickAdd 2.38、Outliner 1.53、Latex Suite 0.74、Natural Language Dates 0.54、Highlightr 0.76 | A（声明式模板/片段/宏）、B |
| 外观与界面摆放 | Style Settings 2.88、Minimal Theme Settings 1.91、Iconize 2.32、Editing Toolbar 2.24、Commander 0.86 | A |
| 导航、日历、面板视图 | Calendar 3.31、Periodic Notes 0.81、Homepage 1.47、Notebook Navigator 1.19、Day Planner 0.93 | 部分内置，其余 C |
| 同步、Git、网络与外部进程 | Git 3.53、Remotely Save 2.41、Self-hosted LiveSync 1.15、Zotero Integration 0.63、Importer 1.96 | 官方 Git 插件；第三方 D |
| AI 助手 | Copilot 3.99、Claudian 2.84、Smart Connections 1.28、Text Generator 0.60 | 经 MCP，不做进程内插件 |
| 格式、表格、导出、PDF | Advanced Tables 3.41、Linter 1.32、Pandoc 0.57、PDF++ 0.91 | 官方插件（见第 0 节） |
| 分发与自动化 | BRAT 1.18、Advanced URI 0.71、Local REST API with MCP 0.88 | D（beta 安装）；MCP 已有 |

**关键结论**：下载量前十中的 Excalidraw、Dataview、Tasks、Calendar、Kanban 以块或面板渲染为核心，其中后四者还依赖对全库 frontmatter、任务、标签和链接的查询；它们需要的是“渲染 + 元数据查询”，而不是文本命令。早期版本把块渲染放在最后一期，与这一分布不符，因此本文把它提前到 C 层。

**分层路线**（全部层次将逐步开放，顺序固定；后一层不得绕过前一层的安全与一致性契约）：

| 层 | 内容 | 是否执行代码 |
| --- | --- | --- |
| A 声明式扩展包 | 主题包与可调样式变量、文件/文件夹图标包、模板与触发词片段、工具栏/命令摆放与命令宏、用户键位（#139）、导出预设 | 否 |
| B Wasm 插件 v1 + SDK | 宿主切片、Wasmtime、命令、文档事务与审阅、诊断、私有存储、`workspace.index.read`，Rust SDK 与 TS/JS SDK | 是，Wasm 沙箱 |
| C 块渲染器与面板视图 | 围栏块与侧栏面板返回声明式原生视图树，由 Pica 布局与绘制 | 是，同上 |
| D 网络/进程与市场 | 按域名网络授权、受信任本地进程适配器、公开索引、应用内浏览与安装、更新与签名 | 是，同上 |

Pica 维护的扩展遵循第 0 节的官方插件边界，共享同一个编辑内核。AI 代理通过 MCP 使用 `expected_revision` 和审阅模式。

## 2. 设计目标

1. **协议优先**：先冻结能力、一致性、并发、失败和版本语义，再选择运行时和传输实现。
2. **唯一工作区与文本真相**：插件复用桌面端唯一的 `WorkspaceSession`、`DocumentRegistry` 和 `DocumentSession`，不得另开可变工作区或直接改写磁盘文档。
3. **统一事务**：所有文档修改均经 capability、文档闸门、revision、写策略和原子 `Transaction`，支持多 Pane 同步和一步 Undo。
4. **主线程响应性**：插件代码和无界的插件宿主工作不得阻塞 GPUI 主线程、输入、IME、绘制、滚动或光标更新。
5. **可取消和可超时**：每次调用有明确生命周期、预算、取消语义和终态；硬超时由独立运行时看门狗执行。
6. **可观测和可归因**：能够区分排队、插件执行、Host API、数据传输、快照读取和 Pica 提交耗时，不把宿主耗时错误归因给插件。
7. **默认安全**：capability 默认拒绝，插件启用与工作区授权分离，文件、网络、进程和 UI 能力不随代码执行自动获得。
8. **可无头验证**：协议 DTO、权限、生命周期、事件、写入和指标逻辑保持无 GPUI，可进行单元、属性和故障注入测试。

## 3. 非目标与切片边界

### 3.1 长期非目标

- Rust 动态库公共 ABI；
- 带 Node 能力的 JavaScript 运行时（JS 只能作为 Wasm 沙箱内的 guest，见 §16 B 层）；
- 同时维护 WIT 与另一套独立 JSON-RPC 公共协议；
- 任意 shell、任意文件系统、环境变量、网络或进程创建（网络与进程仅在 D 层经单独授权开放）；
- 插件直接访问 GPUI Entity、`&mut Rope`、GreenNode 指针或内部 Rust 对象；
- 插件注入第二套 Markdown parser、改变标准文法或正则预处理 Markdown；
- 插件 paint 回调、自定义 GPUI view；
- 远程性能遥测。

### 3.2 不进入第一个 Wasm 切片（B1–B2）

JS/TS SDK、块渲染器与面板视图、网络与进程、插件市场与自动更新、未打开文档的批量写入、跨文件事务、任意导出产物覆盖、插件默认快捷键。它们是路线图内容而非永久排除，各自在后续层次单独设计并验收；每个切片仍不得为等待完整生态而一次性开放所有扩展点。

## 4. 核心契约

插件系统落地后必须维持以下契约：

1. 插件只能通过 Host API 获取不可变快照和请求操作，不能获得内部可变对象。
2. 插件宿主不得拥有第二个 `WorkspaceSession`；桌面 Live 模式始终操作工作台已有的单实例会话。
3. 所有文档写入必须携带目标文档身份和不透明 `expected_revision`，过期请求必须失败，不能自动重定位后盲写。
4. 插件写入使用独立 `TransactionOrigin::Plugin`，统一形成一笔原子事务和一步 Undo；不得污染用户输入的 Undo 合并序列。
5. 插件代码不得在 GPUI 主线程执行，主线程不得同步等待插件返回。
6. 主线程只承担有界控制工作；独立看门狗必须在主线程繁忙时仍能中断失控插件。
7. 所有事件、队列、快照、指标、日志和插件资源必须有界，并有溢出、取消和回收语义。
8. 协议只使用强类型 BufferOffset/UTF-8 字节范围；首版不公开 DisplayPoint、UTF-16 或 CST 指针。
9. `pica-markdown` 仍是唯一 Markdown 前端，插件不能成为第二套语法事实。
10. 性能归因必须诚实：插件触发的 Pica 主线程工作仍记为宿主工作，不能用“插件在后台”掩盖真实卡顿。

## 5. 总体拓扑与所有权

```text
用户命令 / 菜单 / 后续命令面板 / 插件事件
                    │
                    ▼
        Plugin Contribution Registry
                    │
                    ▼
             Plugin Host Bridge
        ├─ 插件状态、capability、工作区授权
        ├─ Invocation / Task / Cancellation
        ├─ 快照捕获、文档闸门、revision 校验
        ├─ 写策略、人工审阅、原子 Transaction
        └─ 有界控制队列、统计摘要、管理 UI
                    │
                    ▼
        同一个 WorkspaceSession / DocumentRegistry
                    │
                    ▼
        Rope + CST + Undo + 多 Pane 广播

┌────────────────────── 后台 Plugin Runtime ──────────────────────┐
│ bounded workers / per-plugin instance / watchdog / metrics     │
│                                                                │
│   activate / invoke / event / task                             │
│          │                                                     │
│          ▼                                                     │
│   WebAssembly Component ──受控 Host API──▶ snapshots / requests │
└────────────────────────────────────────────────────────────────┘
```

### 5.1 控制面与数据面分离

**主线程控制面**负责：

- 启用、暂停、重启和禁用插件；
- 设置预算、取消任务和解析用户命令目标；
- 进行廉价的不可变快照捕获；
- 消费有界控制消息与低频统计摘要；
- 执行最终 revision 校验、写策略和必要的原子提交；
- 呈现原生菜单、通知、任务状态和性能面板。

**Runtime 数据面**负责：

- 在后台 worker 中执行插件；
- 维护每插件实例、队列、调用和资源句柄；
- 执行 fuel、epoch interruption、内存、输出和 deadline 限制；
- 执行大文档读取、分析、序列化和可后台化的 Host API；
- 聚合计时、资源指标、日志和错误；
- 在插件不响应协作式取消时强制终止实例。

桌面宿主的文档串行提交点位于 GPUI 前台，但这不意味着所有 Host API 都要经过前台。基于不可变快照的读取和分析应直接在后台完成；只有必须修改工作台状态的操作才进入前台控制队列。

### 5.2 运行时位置

首版可以在 Pica 进程内的独立后台 runtime worker 中运行 Wasmtime，利用 Wasm 实例隔离、资源限制和 trap 处理。不得因此宣称具备绝对的进程崩溃隔离；若未来需要抵御 runtime 级故障或更强 OS 隔离，可将同一 runtime 整体迁入 helper process。

协议语义不得依赖 runtime 与 Pica 是否同进程。进程适配器只能改变宿主通信方式，不能改变 revision、权限、事务和事件契约。

## 6. 插件包、身份与版本

### 6.1 包形态

首发插件包包含：

```text
my-plugin/
├── plugin.toml
├── plugin.wasm
├── locales/             # 可选，声明式标题与消息
└── assets/              # 可选，经过宿主校验的静态资源
```

manifest 语义示例，字段名以最终协议为准：

```toml
id = "dev.example.word-count"
version = "0.1.0"
api = "0.1"
runtime = "wasm-component"
entry = "plugin.wasm"
capabilities = ["editor.context.read"]

[[commands]]
id = "count-selection"
title_key = "command.count-selection"
```

约束：

- 插件 ID 使用全局命名空间，`pica.*` 保留给内置能力；命令完整 ID 为插件 ID + 命令 ID。
- 安装记录至少绑定插件 ID、版本、组件内容哈希和授予的 capability。
- manifest 声明只描述贡献和所需权限，不允许包含 shell 字符串或任意可执行路径。
- A、B 层仅支持本地显式安装和开发模式加载，不自动下载或更新；索引安装、更新与签名属于 D 层（§16.4）。
- 无 `entry` 的包是内容包（§6.3），与插件共用身份、版本、哈希和安装管线。
- 包解包、资源大小、路径穿越、symlink 和内容哈希必须在安装管线中校验。

### 6.2 协议协商

握手至少交换：

- 协议 major/minor；
- 插件 ID、版本和组件哈希；
- 插件要求的 required/optional capabilities；
- 宿主支持的 runtime、Live UI / Headless 能力和资源限制。

同一 major 内只做兼容扩展；破坏性语义变化必须提升 major。缺少 required capability 或版本不兼容时激活失败并给出结构化原因，不能静默降级成部分可用。optional capability 必须通过显式查询处理。

### 6.3 声明式扩展包（A 层）

不含 `entry` 和 wasm 的包称为内容包（content pack），与 Wasm 插件使用同一个 `plugin.toml`、同一套 ID、版本、哈希与安装管线，但不执行任何代码，也没有 capability 提示之外的授权需求。

```text
my-pack/
├── plugin.toml          # 无 entry；只含 [contributes.*]
├── themes/ icons/ templates/ snippets/ export/   # 按贡献类型的静态文件
└── locales/
```

贡献类型（字段名以最终协议为准）：

| 贡献 | 内容 | 映射到 |
| --- | --- | --- |
| `themes` / `style_vars` | 主题色板与可调变量（类型、范围、默认值、分组） | `ShellTheme` token，单向派生进组件主题 |
| `icons` | 文件、文件夹、扩展名到图标资源的映射 | 文件树与标签图标解析 |
| `templates` / `snippets` | 带变量（日期、标题、选区、光标占位、自然语言日期）的模板；触发词展开 | 经统一事务写入，`TransactionOrigin::Plugin` |
| `toolbar` / `macros` | 命令在工具栏、菜单、命令面板的摆放；由 ActionRegistry 命令序列构成的宏 | ActionRegistry resolver，不新增分发路径 |
| `keybindings` | 建议键位 | 仅作建议，进入用户改键与统一冲突检查（#139） |
| `export_presets` | Pandoc 模板与参数、HTML 导出 CSS | 统一 Pandoc 导出，不替换 JSON AST 管线 |

约束：

- 内容包只能引用编译进产品的 ActionRegistry 动作；宏逐步解析目标并逐步校验 enabled，任一步不可用则整体中止并给出原因，不得写入半个宏。
- 样式变量只能改写 `ShellTheme` 声明过的 token，值经范围与格式校验；不接受任意 CSS 或脚本。
- 模板变量求值是宿主内置的纯函数集合，没有循环、没有 I/O；展开结果是一笔 `Transaction`（一步 Undo，IME 组合期冻结）。
- 导出预设只能选择或参数化宿主已知的 Pandoc 模板与过滤选项，不得声明可执行路径。
- 启用范围分“应用级”和“工作区级”两档，沿用 §8.1 的“全局启用与工作区授权分离”；停用后贡献立即从各 surface 消失，不留悬空引用。
- 加载器不依赖 Wasmtime 和 GPUI，可在无头模式下测试。

## 7. 协议语义模型

WIT 是首版机器可读 API 来源。本节 Rust/WIT 风格类型用于说明语义，不代表生成的 Rust 内部类型或直接暴露内部 crate。

### 7.1 强类型身份和坐标

```text
PluginId       非空、稳定、带命名空间的插件身份
CommandId      插件内稳定命令身份
DocumentId     宿主分配、永不复用的文档身份
RevisionToken  对插件不透明、原样回传的文档版本令牌
BufferOffset   UTF-8 字节偏移的新类型
InvocationId   一次命令或事件调用的端到端关联身份
TaskId         一个长任务的身份
SnapshotHandle 宿主验证、不可伪造的不可变快照句柄
```

`RevisionToken` 沿用 MCP 已验证的必要性质：内部 session revision 可以从 0 计数，但协议 token 必须防止关闭、重开、重载或重建后旧 token 意外通过。插件不得对 token 做算术、排序或猜测。

`SnapshotHandle` 是逻辑资源，不暴露裸指针。未来跨进程适配器可以把它翻译为进程间句柄。

### 7.2 生命周期和激活

```text
activate(context) -> result<activation-state, plugin-error>
invoke_command(command-id, invocation-context) -> result<command-result, plugin-error>
deactivate(reason)
```

- 插件默认懒激活，只有命令调用或已声明事件发生时启动实例。
- manifest 贡献可以静态加载，菜单展示不得为了取标题或 enabled 状态同步执行插件。
- 每插件默认串行处理调用，保持事件顺序并限制重入；不同插件可共享有界 worker pool 并行执行。
- 禁用插件时先停止新调用，再取消运行中调用和事件订阅，最后回收实例及资源。
- `deactivate` 是清理通知，不是宿主依赖插件自愿配合的唯一回收手段。

### 7.3 调用类别

```rust
enum InvocationClass {
    Interactive,
    Event,
    LongRunning,
}

struct InvocationContext {
    invocation_id: InvocationId,
    plugin_id: PluginId,
    command_id: Option<CommandId>,
    trigger: InvocationTrigger,
    class: InvocationClass,
    target: Option<InvocationTarget>,
}
```

deadline、取消状态和预算由宿主/runtime 管理，插件不能通过参数自行提高。

- `Interactive`：用户主动短命令，使用较严格软/硬超时。
- `Event`：文档或选区等高频通知，可合并、可丢弃过期项，预算更短。
- `LongRunning`：通过显式 `start_task` 创建，提供任务 ID、进度和取消，不使用短命令的语义隐藏长任务。

长任务仍受累计 CPU、内存、输出、存储和运行策略约束，不能通过拆成大量短 RPC 绕过端到端预算。

### 7.4 上下文和快照读取

首版垂直切片只要求当前已打开文档；后续读取未打开文档时必须沿用 `WorkspaceSnapshot` 的内存优先与磁盘 fingerprint 语义，不能把磁盘版本伪装成 Live revision。

```text
editor.get_context() -> EditorContext
document.capture(DocumentId) -> SnapshotHandle
snapshot.revision() -> RevisionToken
snapshot.len() -> u64
snapshot.read_range(BufferOffset, max_bytes) -> DocumentChunk
snapshot.read_chunk(cursor, max_bytes) -> DocumentChunk
snapshot.outline() -> Outline
snapshot.diagnostics() -> DiagnosticPage
workspace.search(query) -> SearchPage
```

快照契约：

1. 捕获只克隆不可变 `Rope` / `SyntaxTree` 等廉价句柄，不在主线程复制全文。
2. 快照永远代表捕获时 revision；文档继续前进不会修改快照，也不会使快照读取失效。
3. 快照可以用于计算，但不能自动成为后续写事务的有效基址；写入仍重新检查当前 revision。
4. 默认快照句柄随 invocation 回收；长任务必须显式持有并计入资源预算。
5. 每插件和全局快照数量、保留策略、读取字节和并发任务均有上限。
6. 过期或已释放句柄返回稳定错误，不得解引用已回收对象。

大文档不默认提供一次 `read -> String`。结构化查询优先于全文读取，必须读取正文时使用有界 range/chunk，并保证 chunk 游标不拆分 UTF-8 字符；CRLF 的语义仍由原始 Rope 和 TextEdit 保留。

### 7.5 文档写入

首版 `apply_edits` 只修改**已经打开的 `DocumentSession`**，不直接写磁盘，也不自动保存。未打开文档、跨文件计划和导出产物必须另行定义 `ArtifactWrite` 或工作区计划语义，不能复用本接口绕过 Undo 和审阅。

```rust
struct TextEdit {
    start: BufferOffset,
    end: BufferOffset,
    replacement: String,
}

struct ApplyEditsRequest {
    document: DocumentId,
    expected_revision: RevisionToken,
    edits: Vec<TextEdit>,
    title: Option<String>,
}

enum WriteOutcome {
    Applied {
        new_revision: RevisionToken,
    },
    PendingReview {
        proposal_id: ProposalId,
    },
}
```

提交前必须重新验证：

- 插件处于可运行状态，且具有 `document.write`；
- 当前工作区授权和写策略允许该操作；
- 文档身份、revision 和路径仍匹配；
- 文档仍通过统一文档闸门、文件树可见性和 canonical 沙箱；
- edits 在预期快照坐标中有序、互不重叠，范围位于有效 UTF-8 边界；
- replacement、编辑数量和总字节均未超预算；
- proposal 仍由人类通过本地审阅流程接受，插件不能接受自己的提案。

成功写入：

- 只产生一笔原子 `Transaction`；
- `TransactionOrigin::Plugin { plugin_id, command_id }` 保留来源；
- `UndoPolicy::Boundary` 保证一步 Undo，禁止 `Coalesce` / `Ignore`；
- 默认通过 edits 映射现有选区，首版不允许插件任意抢夺光标或焦点；
- 广播既有 DocumentChange，修正所有 Pane 的选区和锚点；
- 只修改内存 dirty 状态，不因插件写入隐式保存或删除恢复草稿。

写冲突返回 `revision_conflict` 和重新读取所需信息；宿主不得自动把旧偏移映射到新版本后重试，因为插件的语义前提可能已经改变。

### 7.6 事件和背压

```text
document_opened / document_closed / document_changed
selection_changed / diagnostics_changed / workspace_changed
resync_required
```

每个事件至少携带：

- subscription、sequence 和 event kind；
- document identity 和适用时的最新 revision；
- 触发 origin，使用户、Agent、插件和系统重载可以区分；
- 必要的轻量失效信息，而不是默认全文。

事件契约：

1. 投递异步执行，绝不在 `DocumentSession::commit` 或 UI 调用栈中同步运行插件。
2. 队列有界；同一插件同一文档的失效事件可合并为最新 revision。
3. 插件必须容忍中间状态被合并，协议不承诺逐按键 exactly-once。
4. 溢出时丢弃可重建的派生通知并发送 `resync_required`，不能静默制造完整事件流的假象。
5. 插件自己的写入也会产生带 origin 的事件，插件可据此忽略；宿主不做隐晦的全局自事件抑制。
6. 反复超时或消费过慢时先降频、暂停事件订阅，再建议用户禁用插件。
7. 高频 selection 事件不得包含未授权正文，且优先级低于用户主动命令和取消。

### 7.7 长任务、进度和取消

```text
start_task(request) -> TaskId
task_progress(TaskId) -> Progress
cancel_task(TaskId) -> CancellationState
task_result(TaskId) -> TaskResult
```

- 取消先发送协作式信号，硬 deadline 到达后由 runtime 强制中断。
- 插件禁用、工作区关闭和宿主退出必须取消相关任务。
- 文档关闭可以使后续写入失败，但已捕获快照的只读任务可按策略完成并被丢弃结果。
- 任务终态至少包括 `succeeded`、`failed`、`cancelled`、`deadline_exceeded` 和 `resource_exhausted`。
- 任务结果和进度消息有大小与频率限制；过期 generation 不得覆盖新任务状态。

## 8. Capability 与安全模型

### 8.1 能力清单

“层”列表示该能力在哪一层引入；未到该层，宿主不得提供也不得在 manifest 中接受它。

| Capability | 层 | 允许的操作 | 明确不包含 |
| --- | --- | --- | --- |
| `editor.context.read` | B | 当前文档、光标、选区和可见上下文 | 任意工作区文件、修改选区 |
| `document.read` | B | 已授权文档的不可变快照 | 写文档、任意绝对路径 |
| `document.write` | B | 请求已打开文档事务 | 自动通过审阅、直接保存 |
| `workspace.search` | B | 遵守文件树规则的搜索 | 读取 ignored/hidden 文件 |
| `workspace.index.read` | B | 对 `pica-workspace` 既有索引做只读结构化查询：frontmatter、任务、标签、链接、标题 | 正文（需 `document.read`）、ignored/hidden 文件、写索引、自带查询语言之外的任意计算 |
| `diagnostics.write` | B | 发布本插件命名空间的诊断 | 修改内置诊断或 CST |
| `ui.notify` | B | 限频、去重的宿主原生通知 | 任意窗口、任意 GPUI 回调 |
| `storage.self` | B | 插件私有键值存储 | 其他插件数据、任意路径 |
| `render.block` | C | 为声明的围栏块 info string 返回视图树 | GPUI、paint 回调、改写 CST |
| `render.panel` | C | 注册侧栏面板并返回视图树 | 创建窗口、第二个 EditorView |
| `network.fetch` | D | 对已授权域名由宿主代为发起请求 | 任意 socket、未授权域名、重定向到未授权域名 |
| `process.local` | D（后期） | 受信任本地进程适配器 | 任意 shell 字符串、继承环境变量 |

内容包（A 层）不申请 capability：其全部效果只作用于已声明的宿主贡献点。

`workspace.index.read` 约束：

- 结果带索引 epoch 与行数上限，大结果分页；索引尚未就绪或正在重建时返回明确状态而不是部分结果。
- 只暴露 `pica-workspace` 已有索引，不允许插件借查询触发全库重新解析；查询在后台快照上执行，不占主线程。
- 查询语言和字段集合是开放问题（§18），首版倾向结构化过滤而不是脚本；frontmatter 值按原始 YAML 标量/序列类型返回，路径一律为工作区相对路径。

规则：

- 默认全部拒绝，capability 之间不因名称相似而隐式包含。
- “全局启用插件”和“允许插件在当前工作区运行”是两个独立决定。
- 读取事件和读取正文分别检查权限，事件元数据不能成为越权侧信道；索引查询结果同样不能成为读取未授权正文的旁路。
- `document.write` 不等于 `auto_apply`；默认推荐 `review_required`。
- `read_only` / `review_required` / `auto_apply` 沿用 MCP 的语义，但插件生命周期和贡献协议独立于 MCP。
- 私有文档内容不随性能指标、日志或错误默认外发。
- 网络只在 D 层按域名单独授权，由宿主执行 SSRF、大小、隐私和超时检查；Wasm 组件自身永远没有 socket。
### 8.2 Wasm 权限边界

首版组件不默认获得 WASI 文件预打开、socket、进程或环境变量能力。宿主只暴露明确 Host API。Wasm 沙箱不能替代宿主在每次敏感操作上的 capability 和路径检查，因为宿主仍须防止 confused deputy、过期句柄和跨工作区访问。

## 9. 性能预算与运行时治理

### 9.1 主线程工作上限

主线程每帧不得：

- 遍历全部插件拉取状态；
- 同步执行插件或等待插件结果；
- 为插件复制、序列化或搜索整篇文档；
- 处理无界日志、事件、进度或统计消息；
- 为了展示菜单而调用插件；
- 无界执行由插件构造的大型准备工作。

主线程控制队列按以下优先级处理：

1. 用户输入、取消、禁用和工作区关闭；
2. 用户主动命令的必要状态更新；
3. 已校验的插件写事务；
4. 普通 UI 更新；
5. 后台事件和性能统计摘要。

每批消息数量和处理时间必须有界，剩余工作留到后续批次。不得按“每帧遍历插件数 × 每插件队列”形成无界扫描。

### 9.2 运行时限制

每个 Wasm 实例至少具有：

- fuel 指令预算；
- epoch interruption wall-clock 看门狗；
- linear memory、实例和输出分配上限；
- 单次 invocation 的端到端 deadline；
- 累计 Host API 次数、字节和等待预算；
- 有界 pending invocation、事件和任务队列；
- 每插件默认串行执行与全局有界 worker pool。

deadline 覆盖整个调用，不能在每次 Host API 后重新计时。运行时 worker 可以阻塞等待宿主响应，但必须计入 `host_wait` 并响应取消；主线程永远不反向等待该 worker。

具体毫秒数、fuel、内存和队列默认值必须经原型与基准测试确定，不属于插件可依赖的永久兼容承诺。

### 9.3 大事务 Prepare / Commit

后台执行并不能自动消除大事务提交成本。若基准表明插件大型 edits 会使主线程超过预算，则引入两阶段路径：

```text
后台 Prepare
  基于不可变快照验证 edits
  预先构造可复用的新 Rope / 语法分析结果
             │
             ▼
主线程 Commit
  检查 DocumentId、RevisionToken 和磁盘/会话前置条件
  原子发布准备结果
  更新 Undo、选区、锚点、高度和 DirtyFlags
```

revision 不匹配则丢弃准备结果。该路径必须与 `DocumentSession` 的一致性契约一起实现，并可与 MCP 大事务复用；不得为减少主线程耗时跳过增量等价、选区同步或诊断更新。

在两阶段路径实装前，必须测量并公开 `host_commit`，对大事务设置明确限制或长任务状态，不能宣称后台插件绝不会卡 UI。

## 10. 调用追踪与指标口径

### 10.1 端到端关联

每次调用以 `InvocationId` 贯穿：

```text
用户点击 / 事件入队
  → runtime 排队
  → guest 执行
  → Host API / 快照读取 / 数据传输
  → revision 校验 / 审阅 / Pica 提交
  → UI 完成通知 / 任务终态
```

至少记录：

```rust
struct InvocationTrace {
    invocation_id: InvocationId,
    plugin_id: PluginId,
    command_id: Option<CommandId>,
    class: InvocationClass,
    queue_wait: Duration,
    guest_wall: Duration,
    fuel_consumed: Option<u64>,
    host_wait: Duration,
    transfer_time: Duration,
    snapshot_time: Duration,
    host_commit: Duration,
    total_wall: Duration,
    bytes_in: u64,
    bytes_out: u64,
    outcome: InvocationOutcome,
}
```

Host API 另按稳定、低基数类别记录次数和耗时，例如 `snapshot_read`、`workspace_search`、`apply_edits`、`ui_notify`，不能使用任意插件字符串制造无界 metrics label。

### 10.2 计时规则

- 使用 monotonic clock，不使用系统墙上时间计算延迟。
- `total_wall` 是从调用接受到终态的总 wall time。
- `guest_wall` 只统计实际执行 guest 的区间，不把等待 Host API 全部算入 guest。
- `host_wait` 表示等待及执行宿主服务的时间，并可继续拆分。
- `transfer_time` 包括为插件编码、复制和解码数据的可测成本。
- `host_commit` 包括最终事务应用、增量解析和窗格同步的可测成本。
- fuel 是运行时执行量指标，不等同于跨平台精确 CPU 时间；无法取得可靠指标时使用 `None`，不得伪造。
- 各阶段可能包含重叠，UI 必须说明口径，不能机械把重叠区间相加后冒充总时间。

### 10.3 有界存储与刷新

- 每插件保存固定长度的最近调用环形窗口，用于近期 p50/p95/p99 和详情。
- 另保存固定分桶直方图及累计计数，用于长期概况。
- 百分位必须显示样本窗口和样本数，样本不足时显示无数据而不是 0。
- 当前/峰值内存只展示 runtime 能可靠取得的指标，同时展示配置上限。
- 基础计数可以常开，详细 trace 可开关；超时和资源超限始终保留一条有界记录。
- runtime 后台聚合，主线程只接收低频摘要；重要终态可立即通知但须去重。
- 所有数据只保存在本地，默认不发送到外部服务。

统计实现必须有开启/关闭对比基准，证明观测开销本身不会破坏响应预算。

## 11. 插件性能与管理 UI

每个插件至少展示：

- 当前状态、当前命令或任务；
- 最近调用 p50、p95、max 及样本数；
- guest、Host API、transfer 和 Pica commit 的分阶段耗时；
- 运行中任务、队列深度、合并/丢弃事件数；
- 超时、取消、资源超限和连续失败次数；
- 可可靠取得的内存当前值/峰值和配置上限；
- 输入/输出字节数与最后一次结构化错误。

管理操作：

- 取消当前任务；
- 暂停或恢复后台事件；
- 重启插件；
- 禁用插件；
- 查看最近调用的阶段分解。

用户提示必须具体，例如：

```text
“示例插件的 format-document 已运行 1.8 秒，可取消或禁用插件。”
“该调用总耗时 820 ms，其中 Host API 740 ms，不能归因于 Wasm 执行。”
```

如果插件触发的提交阻塞了主线程，提示应指向“插件请求触发的 Pica 提交阶段”，而不是宣称 Pica 完全没有卡顿。性能面板用于解释和治理，不用于推卸宿主性能责任。

通知沿用窗口持久通知集合和详情中心，插件错误不能只靠短暂 Toast；通知必须限频、去重并带插件身份。

## 12. UI 贡献与声明式原生视图

现有封闭产品 `ActionRegistry` 继续只包含编译进产品的描述符。插件和内容包使用独立的 **Plugin Contribution Registry**，由组合 resolver 向菜单、命令面板、工具栏和其他 surface 提供统一视图。

通用约束：

- 插件动作使用插件 ID + 命令 ID，统一目标解析和 revision 捕获；
- surface 不接收 shell、任意可执行路径或插件提供的 GPUI 回调；
- 菜单标题、图标、visible/enabled 在展示时由宿主解析，不同步执行插件；
- 插件默认不带快捷键，用户键位进入统一冲突检查；
- 插件不能创建第二个 EditorView、直接 paint 正文或绕过组件 facade。

按层开放的贡献：A 层为静态命令元数据、菜单/工具栏摆放、命令宏与样式/图标/模板贡献（§6.3）；B 层增加限频原生通知；C 层增加围栏块渲染器与侧栏面板，二者都通过本节的视图协议。

### 12.1 声明式原生视图协议（C 层）

插件返回一棵**版本化的视图树**（数据，不是代码）；Pica 自己做布局和绘制，使用 `pica-ui` 的组件与 `ShellTheme` token。

- 节点集合（v1 草案）：文本（含强调/代码/链接 run）、标题、有序/无序列表、表格、复选框、按钮、链接、图片、SVG、分隔与容器（水平/垂直/可折叠）。样式只能取语义 token（如 `muted`、`danger`），不接受任意颜色、字体文件或脚本。
- 按钮绑定的是同插件的命令 ID（带可选的固定参数），复选框绑定一个命令加目标节点标识；视图树内不含回调。
- 链接受 URI scheme 白名单约束；图片和 SVG 经宿主的有界、SSRF 安全解码路径，SVG 不得含脚本和外部引用。
- 视图树有节点数、深度、文本字节与资源字节上限；超限整体拒绝并显示结构化错误占位，不做部分渲染。
- 协议版本独立于插件 API 版本，树根携带 `view_api`；宿主不认识的更高版本节点返回 `unsupported_api` 并显示降级占位，不静默忽略。
- 结果缓存键为“插件身份 + 输入快照身份 + 参数哈希”；输入未变不重算，输入变化时旧树保留到新树就绪（避免闪烁和高度跳变，与 `HeightSumTree`/`ScrollAnchor` 协同）。
- 视图内的交互不直接改状态：点击按钮或勾选复选框只触发带目标 `DocumentId` 与捕获时 `expected_revision` 的命令调用，文档修改走 §7.5 的同一事务路径（审阅模式同样适用）；revision 已变则失败并刷新视图。

### 12.2 面板视图（C 层）

面板由 manifest 声明（ID、标题 key、图标、默认位置），内容由 `render.panel` 的视图树提供；输入可以是当前文档快照、`workspace.index.read` 结果或插件私有存储。面板数据在后台计算，只有最终视图树交给主线程；面板关闭或插件禁用时取消任务并回收缓存。

复杂可编辑画布（Excalidraw 级）不在 v1 视图协议内，作为 C 层最后一项另行设计，不得借用 paint 回调。

## 13. Markdown、诊断、导出与无头模式

### 13.1 Markdown 与围栏块渲染器

不做 Markdown 语法插件。插件可以消费统一 CST 派生的大纲、诊断和语义查询，但不能注入第二套 parser 或修改解析结果。

**围栏块渲染器（C 层）**：插件在 manifest 中为一个或多个 fenced-block info string（例如 `dataview`、`kanban`）注册 `render.block`。宿主在 CST 中识别到匹配的 `FencedCode` 节点后，向插件提供：块源码文本、info string 与参数、块在 Rope 中的精确 `BufferOffset` 范围、所属文档身份与 revision，以及按需授予的只读快照/索引查询。插件返回 §12.1 的视图树。

必须满足：

- 输入只来自同一 CST 和不可变源码快照，不对块内容再做第二次 Markdown 解析；
- 在后台执行，有 deadline、缓存和资源上限，超时或失败时显示原始块与错误提示，绝不阻塞滚动和输入；
- 不接收 paint 回调或直接操作 GPUI；
- 保留原始 Rope 字节和精确 BufferOffset 映射：光标进入块、选区、折叠与点击定位仍按源码坐标，插件视图不改变源码文本；
- 同一 info string 有多个候选时按显式用户设置决定，冲突时不自动择一。

各模式语义：

| 场景 | 行为 |
| --- | --- |
| Live | 块未被光标占用时显示视图树，进入编辑时回到源码；渲染中显示源码并带进度提示 |
| Source | 永远显示源码，不调用渲染器 |
| 导出 | 默认回退为带 info string 的原始围栏块；插件可声明“静态导出”，宿主用同一视图树生成静态 Pandoc AST 子树（表格、列表、文本、图片），不得注入原始 HTML 或 LaTeX |
| MCP | 资源和工具读取始终返回源码；不返回渲染结果，也不经 MCP 调用渲染器 |
| Headless | 无渲染器调用；`workspace.index.read` 等不依赖 UI 的能力仍可用，涉及视图的调用返回 `host_unavailable` |

### 13.2 插件诊断

后续插件诊断必须：

- 使用插件命名空间代码和真实 BufferOffset；
- 绑定计算时 revision，过期结果不得覆盖新 revision；
- 与内置 DiagnosticSet 分提供者合并，不污染核心 CST/诊断缓存；
- QuickFix 仍转为受控 edits 和 expected_revision，经同一写入路径；
- 数量、范围、消息长度和计算频率有上限。

### 13.3 Live 与 Headless

协议握手明确宿主是否具有 Live UI。无头宿主可以支持快照、搜索、索引查询、任务和受控文档操作，但对菜单、通知、选区、窗格和视图渲染能力必须返回明确的 unsupported，不得静默假装成功。

插件运行时不进入 `pica-markdown`，核心协议与宿主测试不依赖 GPUI；Wasm runtime 保持可选，不能破坏 `--no-default-features` 构建边界。内容包加载器不依赖 Wasmtime。

## 14. 建议 crate 边界

```text
pica-plugin-api
  版本化协议 DTO、强类型 ID、manifest、capability、错误码
  含 view 模块：视图树 DTO、节点校验与版本（C 层）
  无 GPUI、无 Wasmtime；协议坐标经 checked conversion 进入核心新类型

pica-plugin-pack            （A 层）
  内容包加载与校验：贡献解析、样式变量范围、模板变量求值、宏展开
  不依赖 Wasmtime，无 GPUI；可无头测试

pica-plugin
  生命周期、权限、调用/任务、事件队列、host bridge、预算、追踪
  复用调用方提供的同一个 WorkspaceSession，不拥有第二份工作区
  无 GPUI；可无头 fake runtime / fake workspace 测试

pica-plugin-wasm
  实现 pica-plugin 定义的 runtime adapter
  Wasmtime、组件实例、fuel/epoch、内存限制和 trap 处理
  JS guest（QuickJS 级引擎编译为 Wasm）作为 guest 镜像由同一 runtime 承载，不新增宿主依赖
  无 GPUI，可作为可选实现

pica-ui
  组合 contribution resolver、原生通知、任务和性能管理 UI
  视图树的布局与绘制、面板与块渲染占位（只在此处接触 GPUI）
  不把 GPUI 类型泄漏进插件 API

pica-cli / apps/pica-desktop
  按 Headless / Live 场景组合 host 与 runtime
```

SDK（Rust、TS/JS）与示例插件位于公开仓库，不进入核心 workspace 依赖图，只依赖已发布的协议 crate/WIT。核心闭源不影响协议文档、WIT 与 `pica-plugin-api` 的公开发布方式，具体发布形态见 §18。

`pica-buffer` 可以在实现时增加不依赖 `pica-plugin-api` 的 `TransactionOrigin::Plugin` 数据，避免底层 crate 反向依赖插件层。正式修改 crate DAG、事务来源或宿主所有权前，必须先更新架构文档和边界检查。

## 15. 错误模型

协议错误使用稳定机器码和安全详情，至少包括：

| 错误码 | 含义 | 通常可否重试 |
| --- | --- | --- |
| `unsupported_api` | 协议或宿主能力不兼容 | 否，需升级或更换宿主 |
| `permission_denied` | capability 或工作区授权不足 | 授权后重试 |
| `not_found` | 文档、句柄或任务不存在 | 重新获取上下文 |
| `snapshot_expired` | 快照句柄已释放或超出生命周期 | 重新捕获 |
| `revision_conflict` | 文档已偏离写入基址 | 重新读取并由插件重新计算 |
| `invalid_edit` | 范围、顺序、重叠或 UTF-8 边界非法 | 修正请求 |
| `resource_exhausted` | 内存、队列、字节、快照或任务超限 | 降低负载后重试 |
| `deadline_exceeded` | 端到端 deadline 到达 | 由用户或调用策略决定 |
| `cancelled` | 用户、宿主或工作区生命周期取消 | 通常不自动重试 |
| `plugin_trap` | guest trap 或实例异常终止 | 重启实例后决定 |
| `host_unavailable` | Live UI 或所需宿主服务不可用 | 宿主恢复后重试 |
| `review_unavailable` | 无法形成精确可审阅计划 | 不写入，重新构造提案 |

错误不得泄露未授权路径、正文、其他插件数据或内部指针。已提交操作不能因后续 UI 通知失败而假装未发生；协议必须区分提交前失败和提交后的附属服务失败。

## 16. 分阶段路线

路线按 A→B→C→D 逐层开放。每层有独立退出标准；后一层开始前，前一层的退出标准必须已通过，且不得为赶进度放宽安全与一致性契约。每个阶段小步提交。

### 16.1 A 层：声明式扩展包

内容：§6.3 的包格式与加载器、本地安装与启停（应用级/工作区级）、主题包与样式变量、图标包、模板与触发词片段、工具栏/命令摆放与宏、导出预设；用户键位由 #139 提供，内容包只贡献建议键位。

退出标准：

- 安装管线对路径穿越、symlink、超大资源、哈希、重复 ID 和非法字段明确失败；
- 样式变量只改写声明的 token，且 English/zh-CN × Light/Dark、520px 窄窗口有真实渲染回归；
- 模板展开为单笔事务、一步 Undo，CJK、Emoji、CRLF 与 IME 组合期冻结有测试；
- 宏中途不可用时整体中止，无半写入；
- 停用后所有 surface 无悬空贡献；加载器在 `--no-default-features` 下不依赖 Wasmtime/GPUI。

### 16.2 B 层：Wasm 插件 v1 与 SDK

**B0 设计和一致性原型**：完成本文评审、WIT 草案、manifest、capability 和错误模型；建立 fake runtime / fake host 协议一致性测试；明确 invocation 计时口径、事件背压和资源生命周期；建立无插件基线与故障注入性能测试框架。

**B1 无 Wasm 的宿主垂直切片**：实现 `pica-plugin-api` 和 `pica-plugin` 最小生命周期；当前文档上下文、O(1) 快照捕获、range/chunk 读取；已打开文档的 `apply_edits`、stale revision、审阅、事务来源和一步 Undo；用 fake plugin 验证权限、队列、取消、指标和资源回收。

**B2 Wasm 垂直切片与 Rust SDK**：两个示例插件——只读“统计当前选区”、带审阅的“修改当前文档”；验收 trap、死循环、超时、取消、内存限制、chunk 读取和指标归因，同时测量普通输入、光标和滚动。

**B3 索引查询、事件、诊断和管理 UI**：`workspace.index.read`；有界事件、合并、溢出重同步和事件熔断；插件诊断命名空间与 QuickFix；性能面板、任务管理、通知和私有存储；启用与工作区授权界面。

**B4 TS/JS SDK**：JS guest 运行在同一 Wasm 沙箱内（QuickJS 级引擎编译为 Wasm 的方向，推荐但未冻结，见 §18）；提供类型声明、打包工具与示例。

退出标准：同一语义测试在 fake 与 Wasm runtime 上通过；故障注入下输入/IME/光标/滚动不突破既有预算；Rust 与 JS 示例插件通过相同验收；索引查询遵守 ignored/hidden 与授权规则，结果带 epoch 与上限。

### 16.3 C 层：块渲染器与面板视图

内容：§12.1 视图协议与校验、围栏块渲染器（§13.1）、侧栏面板（§12.2）、视图交互回写（勾选、按钮 → 带 revision 的事务）；之后评估 Excalidraw 级可编辑画布（单独设计，不在 v1）。

退出标准：

- 视图树超限/非法/高版本均有结构化降级占位；
- 块渲染超时或失败不阻塞滚动与输入，源码坐标与 BufferOffset 映射对 CJK、Emoji、CRLF 精确；
- Live/Source/导出/MCP/Headless 语义有测试，MCP 与导出不调用 UI 渲染器；
- 交互回写在 revision 过期、多 Pane、审阅模式下行为正确；
- 样例插件（如“任务汇总”“看板”）仅用公开 API 实现，且用 `workspace.index.read` 完成查询。

### 16.4 D 层：网络/进程与插件市场

内容：按域名网络授权与宿主代理请求；受信任本地进程适配器（后期）；公开索引、GitHub Releases 安装、安装时权限提示、beta/dev 安装（类 BRAT）、更新检查、哈希固定与签名；应用内插件浏览。

退出标准：

- 网络请求经宿主执行 SSRF、大小、重定向、隐私和超时检查，未授权域名被拒；
- 安装的内容哈希与索引一致，被篡改或降级的包拒绝安装，更新后权限扩大需重新确认；
- beta 安装有明确风险标识，可随时回退；
- 受信任进程适配器先有 OS 沙箱与信任提示的专门设计再开放。

## 17. 验证与验收矩阵

### 17.1 协议与兼容性

- 握手覆盖 major/minor、required/optional capability、Live/Headless 能力差异。
- 未知能力、非法 manifest、重复 ID、组件哈希不符和版本不兼容均明确失败。
- WIT DTO 与核心 BufferOffset / Revision 转换经过边界属性测试。
- 同一语义测试同时运行 fake runtime 和 Wasm runtime，避免实现定义协议。

### 17.2 文档正确性

- CJK、Emoji、组合字符、CRLF、跨 Rope chunk 的 range/chunk 读取和编辑坐标正确。
- edits 重叠、逆序、越界、非法 UTF-8 边界和超大 replacement 均在写入前拒绝。
- revision 冲突、文档重开/重载/重命名后旧 token 不得通过。
- 多 Pane 选区与锚点同步、单事务 Undo、dirty/saved_revision 和恢复草稿行为正确。
- 插件不能自动保存、接受自己的提案或绕过未打开文档写入限制。

### 17.3 安全与生命周期

- symlink 逃逸、hidden/`.gitignore`、跨工作区句柄和伪造 ID 均被拒绝。
- 禁用、卸载、工作区关闭和宿主退出会取消任务并回收实例、快照和订阅。
- 插件不能读取其他插件存储、未授权事件正文或内部错误详情。
- 日志、通知、进度和错误均有大小与频率限制。

### 17.4 故障注入与响应性

至少注入：

- 无限 guest 循环；
- 反复 Host API 调用和大量小请求；
- 文档事件与 selection 事件风暴；
- 超大内存和输出申请；
- 大文档读取和大型 edits；
- 插件 trap、反复超时、取消和重启；
- Host API 人为变慢与主线程 commit 人为变慢；
- 统计消息和日志风暴。

验收时同时记录无插件基线和故障插件运行结果，验证普通输入、IME、光标、滚动和模式切换没有因插件额外突破既有响应预算。既有架构尚未达到的性能项不得借插件测试宣称通过。

看门狗测试必须证明主线程人为繁忙时 runtime 仍能终止失控实例，而不是只验证主线程空闲时能够取消。

### 17.5 指标真实性与开销

- 分别制造 guest 慢、host 慢、transfer 大和 commit 慢，面板必须指向正确阶段。
- 阶段区间、重叠和总时间的显示口径有一致性测试。
- 百分位窗口、样本数、超时计数、事件合并和队列深度准确。
- 历史调用持续增长不会导致 trace、label、日志或 UI 项无界增长。
- 开启/关闭详细统计均有固定基准，记录观测开销。
- 不通过放宽超时、隐藏失败、减少故障场景或缩小统计口径制造“流畅”。

### 17.6 内容包与视图渲染

- 内容包：非法字段、越界样式值、未知 ActionRegistry 动作、宏中途不可用、重复 ID 和停用后悬空引用均有测试；加载器无头运行。
- 模板与片段：触发词展开、变量、选区与光标占位在 CJK、Emoji、组合字符和 CRLF 下正确，IME 组合期不展开。
- 视图树：节点数/深度/字节超限、未知节点、高版本、非法 URI scheme 和含脚本 SVG 均被拒绝并降级。
- 块渲染：慢/失败/超时渲染不阻塞滚动与输入；源码 BufferOffset 映射精确；Source、导出、MCP、Headless 不调用渲染器；同一输入快照命中缓存。
- 交互回写：revision 过期、多 Pane、审阅模式下勾选/按钮只产生带 `expected_revision` 的事务，失败时视图刷新而不是盲写。
- 索引查询：ignored/hidden、未授权文档、索引重建中状态、分页上限和 epoch 均有测试，且不能借查询读取未授权正文。

## 18. 待原型验证的细节

以下事项不阻碍本文评审，但在公共 API 冻结前必须有实测或专门决策：

- Wasmtime、Component Model 和 WIT 的具体版本及 async/stream 绑定；
- Interactive、Event、LongRunning 的默认软/硬 deadline；
- fuel、内存、队列、快照和存储的默认值；
- chunk 大小、游标格式和是否值得引入共享内存优化；
- runtime 进程内与 helper process 的最终部署形态；
- 大事务 Prepare / Commit 的具体核心 API；
- 指标保留窗口、直方图分桶和详细 trace 默认开关；
- Rust SDK 的发布形态，与 TS/JS 工具链（打包、类型声明、调试）；
- JS 引擎选择（QuickJS 类或其他）、冷启动耗时、产物体积、内存上限与实例复用策略；本文只记录“Wasm 内 JS 引擎”为推荐方向，不是冻结选择；
- 视图协议的版本化与兼容窗口：节点增删、降级占位规则，以及与插件 API 版本的关系；
- `workspace.index.read` 的查询语言（结构化过滤 vs 受限表达式）、字段集合、分页与 epoch 语义；
- 插件索引与签名的信任模型：谁持有索引仓库、作者身份如何验证、撤销与降级策略、beta 安装的风险边界；
- 本地进程适配器的 OS 沙箱和信任提示；
- SDK、WIT 与协议文档的公开发布形态（仓库、许可证、版本节奏）。

这些细节必须通过文档更新、基准和回归测试冻结，不能由某个 runtime 的偶然行为隐式定义。
