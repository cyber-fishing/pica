# 架构治理记录

审计基线为 `main` 的 `55cb7ea`。产品能力以 [能力状态](feature-status.zh-CN.md) 为入口，长期行为约束由 [架构文档](architecture.zh-CN.md) 与各功能设计负责。本页记录当前代码的职责分布、治理结果和待推进事项。

## 模块与状态所有权

运行时路径为 Desktop 或 CLI → 工作区 → 文档会话 → Rope 和 CST。Desktop 持有窗口状态，CLI 持有命令状态。Live MCP 通过本机 IPC 向 Desktop 转交工作区操作，Headless MCP 自行打开工作区。按文档 revision 冻结的快照用于分析、搜索与导出，结果应用方负责检查身份与 revision。

| 模块 | 权威状态与对外入口 | 主要验证 |
| --- | --- | --- |
| `pica-buffer` | `Rope`、`BufferMetadata`、`Transaction`、`UndoHistory` 和 `Revision` 负责文本、坐标和版本 | Unicode、BOM、换行、事务和 Undo 属性测试 |
| `pica-markdown` | `SyntaxTree`、`DialectFlags`、`ReferenceIndex`、诊断与 QuickFix 负责结构事实。`Frontmatter` 提供闭合文件头及元数据读取 | CommonMark/GFM、无损与增量全量等价测试、YAML/TOML 读取契约 |
| `pica-editor` | `DocumentSession` 持有共享 Rope/Undo/CST。`PaneState` 持有选区、投影、查找和滚动。`commands` 产生事务 | 多窗格同步、坐标映射、编辑命令与格式化 |
| `pica-workspace` | `WorkspaceSession` 持有工作区根、配置、文档注册表与文件监听。注册表记录打开文档的磁盘状态，文件树和索引由工作区按需生成。`SavePlan`、`WorkspaceSnapshot`、`SiteConfigSnapshot` 是操作或分析边界 | 单实例、落盘冲突、监听、改名、工作区索引和发布范围 |
| `pica-export` | `ExportJob`、`ExportRequest`、`ExportFormat`、站点接口与随包运行时验证。站点逐任务生成页面映射和发布清单 | AST、假运行时、产物发布、站点相对链接和可见性。真实 Pandoc 独立验收 |
| `pica-mcp` | `McpServer` 负责工具协议、客户端范围、revision 校验和进程内提案。`WriteMode` 控制写入策略，`stdio` 负责 Live 与 Headless 的文本帧 | stdio/Live、三种写权限、工具模式、审阅、revision 和导出契约 |
| `pica-ipc` | `Handshake`、`Request`、`Response`、版本化帧和本机单用户传输 | 截断/超长帧、用户和次实例语义 |
| `pica-settings` | `SettingsStore` 管理版本化用户设置，`AppState` 管理最近项，`SessionState` 管理工作区恢复，`KeybindingsStore` 管理用户键位 | 默认值、迁移、损坏文件、原子持久化和跨平台路径 |
| `pica-git` | `Repo` 管理操作与单写者，外部 Git 持有仓库状态。`Publisher` 持有暂存与待确认发布计划 | 本地裸仓库、进程边界、确认/取消和非快进 |
| `pica-github` | `Client` 管理设备授权与 REST，`Session` 与 `TokenStore` 管理登录和凭据生命周期 | 假服务、凭据持久化、退出、生命周期与边界 |
| `pica-lark` | `FeishuMarkdownCli`、`SyncStore`、`SyncPlan`、`SyncGate` 管理远端版本、Base/恢复及同步计划 | 假 CLI、版本竞态、三方合并、恢复与单事务应用 |
| `pica-pdf` | PDF 文档、页几何、光栅化和文本 API 管理只读文档；页码和缓存由 UI 窗格持有 | 多页、选择/搜索、损坏数据、尺寸上限 |
| `pica-media` / `pica-media-avf` | 媒体探测、栅格图解码、`MediaKind::max_copy_bytes`、`MediaBackend` 和 `MediaPlayer`。macOS 的播放设备生命周期由 AVFoundation 后端持有 | 内容探测、导入和便携导出预算、预览解码、播放逻辑 fake、macOS 平台测试 |
| `pica-release` | 固定发布源的 stable SemVer 检查 API，响应在单次检查内解析 | 假传输、版本和 URL 契约 |
| `pica-cli` | `Cli` 和各子命令持有临时参数、进程状态及输出序列化 | 可执行入口测试、Headless 协议、进程退出码 |
| `pica-workbench` | UI 框架无关的应用核心。首批持有 `TabStrip`、Agent `ReviewSession` / `ReviewError`、导航 `History` / `ClosedStack` 和任务 `Registry`；后续按 ADR 0011 迁入窗格和工作区用例。不得持有 GPUI/Rune 窗口、绘制或 executor 类型 | 普通 Rust 状态转换、审阅游标、任务代际/进度与兼容调用方回归 |
| `pica-rune-ui` | 仅重写分支的 Rune 试验宿主。R2 首个切片持有真实 `WorkspaceSession`、共享 `TabStrip` 与每标签独立 `PaneState`；CST 派生只读语义快照驱动 Rune 元素树，正文和 undo 仍由 `DocumentSession` 持有。不得链接 GPUI、采用 Rune `TextEdit` 作为正文或引入第二 Markdown parser（ADR 0012） | 固定 revision 构建、真实工作区普通测试、Rune headless 编辑/标签/输入测试、原子保存与 dirty guard；精确指针命中、完整 Live、长文档、OS IME 与三平台不在已通过范围 |
| `pica-ui` / `pica-desktop` | Desktop 组合入口。`WorkspaceModel` 经 `McpServer` 持有共享工作区，并桥接事件；Shell 持有面板、导航和任务生命周期，标签与审阅纯状态消费 `pica-workbench`；`EditorView` 持有 GPUI 输入、布局缓存和绘制状态；`SettingsManager` 持有已提交配置和预览所有者，各面板持有独立草稿 | GPUI test host、组件边界、键位和语言包契约、各 Shell 跨入口测试 |

Cargo 依赖图由 `scripts/check-boundaries.sh --graph` 从当前的 Cargo 解析结果生成，显示各 crate 的直接生产、构建和测试边。政策及例外由 [ADR 0009](adr/0009-workspace-dependency-policy.zh-CN.md) 说明。

## 大模块的变更入口

| 要更改的行为 | 首选入口 | 调用边界 |
| --- | --- | --- |
| 编辑、IME、表格与 Markdown 投影 | `pica-editor::commands`、`DocumentSession`、`PaneState` | `pica-ui::editor` 把平台事件换成命令或事务，`canvas` 从投影和测量结果绘制。正文语义来源是 CST |
| 窗口、标签、分屏、关闭与恢复 | `pica-workbench` 的纯标签/窗格状态；`pica-ui::shell` 的 GPUI 适配 | `WorkspaceModel` 负责共享文档与事件，`pica-workspace` 负责读写计划和恢复存储，窗口持有交互确认与任务生命周期。应用状态迁入核心后，旧宿主必须消费同一实现 |
| 组件、主题、语言、快捷键 | `pica-ui::components`、`theme`、`locales/ui.yml`、`action_registry`、`keymap` | 正文 Canvas 消费编辑主题，组件门面消费 ShellTheme。设置管理器协调全局提交和预览 |
| 工作区文件、跨文件搜索与诊断 | `pica-workspace` 的 `path`、`files`、`snapshot`、`diagnostics` | 桌面侧栏和 MCP 消费工作区模型的结果。打开文档的分析提交按 revision 校验 |
| 资源加载和绘制 | `pica-workspace::AssetStore`、`pica-media`、`pica-pdf`、`pica-ui::render_queue` | 栅格格式和解码预算由 `pica-media` 管理，导入和预览各自限制编码文件的读取量。UI 的 `media`、`pdf`、`math`、`mermaid` 和 `highlight` 持有呈现状态与缓存 |
| 导出、静态网站、发布 | `pica-export::ExportJob`、`pica-export` 的站点 API、`pica-git::Publisher` | 正文与资源转换属导出，是否发布属工作区，Git 远端变更属发布。`pica-ui::export`、`github::docs_site` 和 CLI 负责交互及任务边界 |
| Agent 提案与桌面接入 | `pica-mcp` 的工具、提案和 revision 契约 | Live 通过 `pica-ipc` 向窗口交接，桌面 `ReviewSession` 负责审阅进度，Server 负责提案和最终应用校验 |

## 实现与约束审计

| 范围 | 现行实现 | 发现或已有约束 |
| --- | --- | --- |
| UI 与设计系统 | GPUI 单 Canvas 正文、组件门面、`Palette → Theme → ShellTheme`、rust-i18n | 组件和翻译键已有测试。产品命令注册表与固定键位分开维护，按命令族审计迁移 |
| 领域、数据流、缓存 | Rope/CST 单向投影；索引、分块布局、后台子语言渲染各自按不同身份缓存 | 文件解析、索引解析、桌面呈现的缓存生命周期分别核对。大块缓存预算已有量化缺口 |
| 接口与契约 | 类型化 Cargo API、MCP JSON schema、版本化 IPC、Clap 入口 | `ExportFormat` 驱动 MCP schema 与桌面选项，契约测试覆盖 CLI 的格式映射。其余工具继续按实际 schema 与调用行为审计 |
| 文件数据、配置与环境 | 工作区规范化路径；按用途保存配置、恢复、文档和发布产物。外部程序分别定义环境白名单 | URI 编解码和 Markdown 路径已归一。原子写入的替换、权限、同步、并发要求需逐一对照。Apple FFI 和阻塞 HTTP 客户端依赖版本及 feature 已集中到 workspace |
| 错误、重试与观测 | 核心类型化错误；CLI 格式化退出错误、MCP `ToolFailure`、桌面通知与 toast；外部操作拥有各自超时/取消策略 | 已有文档与 UI 的持久通知代际保护。架构描述的统一 tracing、崩溃日志和仓库当前实现存在落差 |
| 权限与身份 | 工作区路径边界、MCP revision / 写策略、Git 进程边界、GitHub 凭据库、飞书快照身份 | 各信任边界与失败策略独立保留。多角色审批和插件能力模型仍按设计状态跟踪 |
| 模块与工具链 | Rust Workspace、Clippy、Rustfmt、Bash/Python 启动与打包脚本、三平台发布矩阵 | 已有组件门面和单 parser 检查。补上 Cargo 依赖方向的结构化门禁。文档中仍有若干 crate 名单和旧能力断言 |

## 任务池

| 事项 | 状态 | 证据与出批条件 |
| --- | --- | --- |
| 在 CI 执行 Cargo 依赖边界检查 | 已闭环 | Cargo 解析图自动发现成员，校验正常、构建和测试边，并打印可复审图 |
| 归一导出格式契约 | 已闭环 | 用 `ExportFormat` 生成桌面下拉与 MCP schema。保留 CLI `TargetFormat` 作为含 `json` 的公开选择类型，通过契约测试核对映射。MCP 的既有 schema 声明 `plain`，执行也应接受该名称 |
| 归一 Workspace Markdown 文件名判断 | 已闭环 | 树、工作区路径和桌面命名表单使用同一个扩展名解析器 |
| 归一 URI 百分号编解码 | 已闭环 | 共用工作区层编解码，保留 malformed、非 UTF-8、`+`、`%00`、历史 `%+A` 和 Markdown 可读性的原有策略 |
| 归一工作区文件到资源的相对路径 | 已闭环 | 提取 `WorkspacePath` 的现成语义，迁移工作区资源、改名引用和桌面 PDF。站点链接始终面向输出文件，保留按输出目录计算的规则 |
| 归一 Markdown URI scheme | 已闭环 | 共用 RFC scheme 识别与公开链接名单。站点旧路径和资源诊断继续各自识别路径 |
| 归一完整换行规范化 | 已闭环 | `LineEnding::normalize` 供 Markdown 转换与编辑器粘贴处理 LF、CRLF 和单独 CR。MCP 章节拼接与文档行尾检测继续遵循各自的换行契约 |
| 归一阻塞 HTTP 客户端依赖 | 已闭环 | `pica-release` 与 `pica-github` 共用 workspace 的 `ureq` 3 rustls 配置；保留各自的代理、超时、响应上限和错误映射 |
| 防止 Workspace 直接依赖版本分叉 | 已闭环 | 在 CI 核对实际包名、解析版本与调用方。已验证依赖别名和平台专属测试依赖也会被检查 |
| 归一图片导入与预览的栅格解码 | 已闭环 | `pica-media` 持有格式及扩展名目录和解码预算。导入保留原始编码，预览继续由 UI 转换为 GPUI 像素布局 |
| 归一工作区媒体复制预算 | 已闭环 | 导入和便携导出从 `MediaKind` 获取预算。保留 `AssetKind::max_bytes` 和预算常量的公开入口，测试覆盖未知资源采用图片预算 |
| 归一 Frontmatter 读取 | 已闭环 | Markdown CST 层提供闭合检查、格式识别及 YAML/TOML 到元数据的投影。Editor 保留修改接口和事务，Export 只生成 Pandoc `Meta` |
| 归一 Live 与 Headless MCP stdio 分帧 | 已闭环 | `pica-mcp::stdio` 持有默认输入预算、UTF-8 判定、JSON-RPC 解析错误和输出刷新。Headless 可配置预算，Live 在 stdio 之上转发本机 IPC |
| 归一脚注 ID 和代码围栏语言读取 | 已闭环 | `pica-markdown::cst` 提供脚注 ID 和渲染用的围栏语言。编辑器与嵌入语言诊断对围栏使用既有的原始词法规则 |
| 归一 GFM 表格列对齐 | 已闭环 | Markdown CST 提供统一的对齐类型和分隔行查询。保留 `pica_editor::ColumnAlignment` 入口，HTML 属性和 Pandoc AST 标签在各自输出层生成 |
| 归一 Pandoc AST 的换行相邻空格处理 | 已闭环 | AST 统一在合并内联节点时移除行断点相邻的 `Space`，删除 token 扫描的重复裁剪 |
| 收窄第三方 Markdown 解析器例外 | 已闭环 | 依赖门禁现在只允许 `gpui-base → markdown` 与 `gpui-component → markdown` 这两条组件库内部传递边。Pica crate 自身新增解析器边会失败 |
| 验证 Linux 随包导出运行时 | 已闭环 | 使用仓库清单安装 Pandoc 3.14、Typst 0.15.1 和字体后，9 项真实运行时测试及 MCP 真实导出通过。静态站点夹具覆盖嵌套目录和含空格的链接 |
| 归一 Pandoc 与 Typst 的版本来源 | 已闭环 | 安装脚本和 Rust 构建共同读取 `export-runtime/manifest.toml`。Rust 运行时继续核对已安装版本、文件摘要和可执行程序的版本输出 |
| 区分原子替换与持久化策略 | 保留独立策略 | Workspace 保留原文件权限并对只读拒写，Settings 写私有配置，CLI AST 只需原子替换，Lark 有 Base 记录与恢复契约，导出分开处理新增和确认覆盖。共用 tempfile 提供暂存原语 |
| 合并固定键位的安装、冲突扫描和测试输入 | 已闭环 | `fixed_bindings_for` 共用于三条路径，覆盖 Export 面板在两个平台的默认键位。各组件仍负责自身 context 内的动作 |
| 同一注册动作贯通菜单、命令面板与键位 | 已闭环 | 12 个描述符各声明一次 GPUI 动作类型。两种平台的默认键位与分发使用同一类型，用户键位复用同一动作工厂 |
| 归一文件与命令面板的列表交互 | 已闭环 | 共享组件持有选中状态、滚动和 UTF-8 匹配高亮。固定导航键在两个输入上下文使用同一绑定构造器 |
| 迁移已有应用菜单条目到动作注册表 | 已闭环 | 设置、导入媒体、格式化和 Live/Source 切换共用描述符中的标题及动作。应用菜单按当前焦点分发，持有目标的入口继续解析目标可用性 |
| 归一画布源码显露范围 | 已闭环 | 表格、块级公式和 Mermaid 共用块末尾换行边界。首次投影与缓存失效检查使用同一选区判定，表格继续使用端点规则 |
| 归一宽窄表格工具栏的列对齐菜单 | 已闭环 | 两种工具栏共用对齐项目的文案、选中标记和改写操作。窄窗口测试执行列对齐并验证活动列 |
| 归一公式与 Mermaid 渲染缓存 | 已闭环 | `render_queue` 持有内存渲染的请求去重、主题代际、待处理项释放与 LRU。公式、Mermaid 和大纲接入同一实现。本地媒体按文件指纹独立判断缓存有效性 |
| 扩大 ActionRegistry 的命令面板或用户改键覆盖 | 待决策 | Editor 光标与编辑动作、PDF 滚动与缩放、Quick Open 列表导航、媒体控件各有焦点契约。是否把其中的命令开放到面板或改键是产品决定。PDF 缩放复用工作台键位时由较深上下文优先，现有自动测试覆盖该规则 |
| 异步关闭按工作区与窗格身份定位 | 已闭环 | 单标签、批量标签和整窗格关闭共用身份检查。旧对话在工作区替换后失效 |
| Shell 关闭确认期间的新编辑 | 待决策 | 窗格身份已校验。需要确定后台 MCP 修改同一份文档或新增脏文档时，重新确认还是延迟编辑，再统一保存、关闭、退出和恢复的协议 |
| RUNEUI R0：首批应用状态迁出 GPUI | 已闭环（首批） | `TabStrip`、`ReviewSession` / `ReviewError`、`History` / `ClosedStack` 和任务 `Registry` 已迁入 `pica-workbench` 并由 GPUI 真实消费；32 项核心测试、656 项 UI 库测试、24 项导航/分屏、7 项审阅、8 项 Live MCP 与两种 Clippy 通过。完整 UI 门禁仍有 main 已有组件边界失败及一次可独立复测通过的 gallery 间歇失败，不能宣称全绿 |
| RUNEUI R1：真实工作区只读垂直切片 | 已闭环（代码级；未真实窗口验收） | `feat/rune-ui-rewrite` 从 R0 固定点 `70df1ce` 创建。Rune 与九项 patch 均锁定 `7e77045e`；7 项宿主测试、两种 GPUI 全目标 Clippy、正式桌面构建与 21-crate 边界通过。只读正文、标签、空状态与路径沙箱可用；真实窗口、编辑、IME、长文档、异步 islands、多窗口与三平台未验证或未实装 |
| Desktop 工作区与 `McpServer` 的所有权 | 待决策 | `WorkspaceModel` 经 Server 持有 `WorkspaceSession`，Headless 也由 Server 持有。借用式调度可弱化 Desktop 对协议对象的耦合，需要先确定 Live/Headless 可共享的提案与 revision 生命周期，避免出现第二份可变工作区 |
| 文档与实际边界的偏离 | 已闭环 | 用代码中的设置、导出与同步入口替换旧称谓，链接到权威的依赖和 PR 文档，标注尚在设计的崩溃观测能力 |
| 统一诊断日志或改变默认落盘策略 | 待决策 | 持久化位置、内容和保留期限涉及产品与隐私约束。现有用户可见错误通道继续按各自契约运行 |
| 插件运行时、MCP 多角色、资源包 schema | 待决策 | 分别沿各功能设计推进，需要协议或数据迁移决策 |

## 方案取舍

- 导出格式采用一个目录生成 UI 选项和 MCP schema。CLI 的 `TargetFormat` 是含 `json` 的既有公开类型，保留它及其命令行为，并用测试检查目录覆盖。把 UI 译文放进核心目录会使导出层承担界面语言职责。
- URI 编解码接入已有工作区依赖，Markdown scheme 识别留在更底层的语法 crate。彻底统一格式容错会改变畸形转义与既有文件名的处理，继续各自实现会保留六套循环。共用字节扫描，并在入口保留历史行为，由差分输入和契约测试覆盖。
- 固定键位的安装与冲突检查共用实际列表。编辑器单独安装键位的公开入口仍有独立测试宿主使用。注册更多可改键或命令面板动作会改变产品入口，后续按命令族单独立项。
- 相对路径由 `WorkspacePath` 负责，资源导入与文件拖入无需依赖改名模块。静态站点的目标是生成的输出文件，按输出目录计算会保留该语义。
- 栅格解码放在 `pica-media`，通过现有依赖供导入和预览使用。复用 `AssetStore` 会让预览依赖存储与命名规则，新建 crate 则增加一个依赖边界。导入与预览的编码字节上限和 I/O 错误契约各自保留。
- 复制预算的类别映射放在 `MediaKind`，复用导入和导出已有的内容分类。单文件导出的临时物化仍对每份副本采用图片预算。该路径整份读取，便携导出和媒体导入支持分块复制。
- Frontmatter 读取属于 Markdown 元数据语义。将两种数据格式的读取依赖放入 `pica-markdown`，既能共用 CST 边界，又能保留原有的 crate 依赖方向。保留编辑器面向源码的 YAML/TOML 改写和导出面向 Pandoc 的类型转换。
- stdio 模块只处理输入与输出帧。调用方选择本地处理或 IPC 转发，并各自保留 I/O 错误上下文。将整个循环放入通用调度器还需要为 IPC 定义跨层错误类型。

## 进度

- RUNEUI R0 首批解耦在 `feat/rune-ui-experimental` 完成：核心 32 项测试与文档测试通过；非 GPUI workspace 2182 项通过、11 项忽略；GPUI 库 656 项通过、1 项忽略；导航/分屏 24 项、审阅 7 项、Live MCP 8 项、任务宿主 5 项通过。全 workspace 与 `pica-ui --no-default-features` 全目标 Clippy 均通过，20-crate 边界检查通过。完整 UI 测试仍命中 main 已有的 `folders/tests.rs` 组件边界失败；默认配置出现一次 folder gallery 间歇失败，独立连续三次复测通过。门禁不记为全绿。
- RUNEUI R1 在 `feat/rune-ui-rewrite` 完成代码级只读切片。主线程以 Rust 1.100.1 验证：7 项 Rune 状态/headless 测试、Rune 全目标严格 Clippy、两种 GPUI 全目标严格 Clippy、32 项核心测试、39 项 GPUI 导航/分屏/审阅/Live MCP 与 5 项任务测试通过；`pica-desktop` 构建和 21-crate 边界通过。Rune 与九项 patch 在 lockfile 中均为 `7e77045e`；为与 GPUI 统一解析，`zbus` 从 5.13.2 升至兼容的 5.19.0。未运行完整 workspace 测试；无显示环境下的真实窗口启动按预期返回错误，不能记为真实窗口或三平台验收。

- 从 `55cb7ea` 读取 Cargo 成员、依赖种类、功能与构建矩阵。18 个 crate 的生产依赖可解析为有向无环图；`pica-editor` 的跨层导出检查是 dev 依赖，Cargo 将它限制在测试构建目标。
- 依赖边界改用 Cargo 解析图，维护者可手动运行 GitHub Actions 的边界检查。真实图通过，注入反向生产边、额外测试边和未登记 crate 后均失败。
- 导出格式目录驱动桌面、MCP schema 与命名解析。CLI 静态选项保留公开类型，通过目录契约测试验证。格式名和别名测试、桌面导出面板用例以及 MCP `plain` 假运行时端到端测试通过。
- 工作区 URI 模块接管六个解码器和三个编码器。对 `55cb7ea` 的旧实现进行 16,640 组输入对照，各调用方的编解码结果一致。新增策略契约测试通过。
- 固定键位从同一列表安装并执行冲突检查，删除五个无其他调用方的安装转发。真实命令面板、导出、用户改键和 Shell 接线集成测试合计 59 项通过。
- Markdown 文件名拆分集中到工作区。文件树创建、重命名和工作区文件分类复用同一规则，保留无主文件名时的提示。工作区与桌面两组单元测试通过。
- Markdown 编辑、HTML 净化、桌面导航和图片导出共用 scheme 解析，公开链接名单统一。链接命令与 HTML 安全测试合计 27 项通过，87,318 组 URL 与策略组合和旧实现的判断一致。
- 架构文档中的状态名称与代码入口对齐。贡献指南成为能力页核对基线流程的唯一来源，Cargo 依赖政策由 ADR 和机器校验共同维护。
- 工作区相对路径迁移完全部调用方。与旧实现对照 159,600 对源与目标路径，结果一致。工作区改名、资源诊断与 PDF 链接回归通过。
- 真实 GPUI 测试先复现单标签和整窗格在下标偏移时未关闭的问题。三个关闭入口迁移身份校验后，10 项标签操作测试通过，覆盖旧确认遇到工作区替换及文档 ID 复用。
- Apple 媒体 FFI 的六个依赖改由 workspace manifest 维护版本和 feature，两个平台 crate 不再保留平行声明。
- 发布检查和 GitHub 账号客户端统一使用 workspace 的 `ureq` 3 rustls 依赖，删除 `ureq` 2 及其重复 TLS 依赖，并保留两个调用方各自的网络契约测试。
- 栅格解码和导入文件名过滤使用同一格式目录。迁移导入与预览调用方后删除旧解码器，保留 `pica_workspace::MAX_ASSET_DIMENSION` 的原有入口。
- Markdown 解析器的依赖门禁从 UI 整棵传递图例外收窄为组件库内部两条已知边，并用真实图、直接边和传递边注入测试验证拒绝路径。
- 真正运行随包的 Pandoc 与 Typst，补齐静态站点夹具的文件目录和链接语法后，站点、便携目录和 PDF 等 9 项测试通过。
- 依赖门禁拒绝 Workspace 自己同时直接依赖同名第三方 crate 的多个版本。注入 Windows 专属的 `ureq` 2 测试别名能触发失败，第三方传递依赖内部的版本共存仍合法。
- `pica-buffer` 接管 Markdown 渲染、纯文本粘贴及 HTML 代码块对全部换行的替换。保留公开的 `pica_markdown::cst::normalize_newlines`，新增混合换行、CJK 与 emoji 的底层契约测试。
- 删除 Rust 中重复的 Pandoc 和 Typst 版本字面量。用临时清单验证两个新版本均被读入，缺少版本会让构建失败。运行时状态、CLI、MCP 和随包导出共 45 项测试通过。
- 命令注册表从一个类型生成 GPUI 的静态绑定和装箱动作，移除各动作独立的构造函数。默认键位与分发一致性测试覆盖所有已注册动作和两种平台键位。
- 媒体复制预算迁移前后验证了超预算的音频、视频和未知资源。媒体、工作区和导出测试合计 491 项通过、9 项忽略。全目标 Clippy 和 Cargo 边界检查通过。
- 工作区全量测试在 `6af6680` 完成，3050 项通过、15 项忽略。
- Frontmatter 迁移前后比较 YAML 标量键、复杂键、TOML 日期与浮点数的 Pandoc 输出。迁移后集成测试共 48 项通过，覆盖编辑事务、Live 卡片、站点可见性和导出。
- MCP 和 CLI 测试共 243 项通过、2 项忽略。Live 用例在迁移前后覆盖 CRLF、空白行、非法 UTF-8、无终止符的尾行及 notification，Headless 用例覆盖恰好达到上限和超长行后继续服务。
- 脚注 ID 的编辑投影、诊断、HTML 和 Pandoc 调用方已迁移。HTML 和 Pandoc 共用渲染用的围栏语言读取，Mermaid 输出与 AST 的用例在迁移前后覆盖实体解码与附加信息。相关测试共 267 项通过。
- Frontmatter 调整后 9 项真实随包导出测试通过。后续工作区全量复跑在桌面测试期间中断，最后一批以受影响模块的测试和 Clippy 验证。
- Quick Open 和命令面板迁移列表相关状态及渲染规则后，面板单元与集成测试、Shell 接线及组件边界合计 42 项通过。全工作区全目标 Clippy、格式及 Cargo 依赖边界检查通过。
- 应用菜单迁移前后的 19 项菜单测试均通过，覆盖四个条目的原有标题、菜单分组、动作和可分发状态。迁移后菜单、命令面板、改键、Shell 接线和注册表共 56 项通过。默认全工作区及无默认特性的 `pica-ui` 全目标 Clippy 通过。
- 表格列对齐迁移前的 52 项测试通过。迁移后表格改写、转义管道符、HTML 和 Pandoc AST 共 67 项通过，真实随包导出运行时 9 项通过。全目标 Clippy 和 Cargo 依赖边界检查通过。
- `45f6e8f` 的单元、集成与离屏渲染通过，含首个 crate 的文档测试共 3049 项通过、14 项忽略。同一构建目录被后续批次复用，后续 `pica-cli` 文档测试无法加载两个依赖产物。本次全量运行的退出状态为失败。
- 画布显露范围迁移前后的表格、公式和 Mermaid 集成测试各 45 项通过。迁移后显露相关单元测试另有 7 项通过。全目标 Clippy 和 Cargo 依赖边界检查通过。
- 公式和 Mermaid 的两个缓存流程迁入 `render_queue`，保留原来的公共类型和测试入口。定向测试共 691 项通过、1 项忽略。全工作区及无默认特性的 `pica-ui` 全目标 Clippy、Cargo 依赖边界检查通过。
- 窄窗口中的对齐操作迁移前后均通过。23 项表格视图测试、全目标 Clippy 和 Cargo 依赖边界检查通过。
- `386023a` 使用固定源码串行执行文档、单元和集成测试，含离屏渲染共 3051 项通过、15 项忽略。无默认特性的 `pica-ui` 全量测试另有 1182 项通过、4 项忽略。文档测试成功加载依赖，补上 `45f6e8f` 首次验证中缺失的环节。
- Pandoc 软换行用例在改动前后均覆盖带和不带行尾空格的 CRLF 输入。47 项 AST 测试、9 项真实随包导出测试、全目标 Clippy 和 Cargo 依赖边界检查通过。
- `820da7b` 的工作区全量测试包含单元、集成、离屏渲染和文档测试，共 3051 项通过、15 项忽略。无默认特性回归测试覆盖桌面导出、公式、Mermaid、本地图片和表格，共 83 项通过。格式及 18 个 crate 的依赖边界检查通过。
