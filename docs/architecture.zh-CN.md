# Pica 系统架构设计

> 基线：2026-12-11（`main` 分支，纯 Rune 桌面宿主 + 20 个单向分层 Crate）。
> 本文是 Pica 端到端技术架构说明，涵盖核心文本与语法引擎、工作区与安全持久化、无 UI 依赖工作台核心、Rune GPU 桌面宿主、统一媒体库、嵌入式去重备份、多格式导出与 CLI-First 控制面。

---

## 1. 产品定位与设计哲学

Pica 是一个面向长期写作、技术笔记与 AI 协作的本地原生 Markdown 工作台，建立在 6 条核心理念之上：

1. **纯本地纯文本，不做格式绑架**：笔记始终是工作区目录中的普通 `.md` 文件，无私有数据库，落盘字节与编辑内存 `Rope` 逐字节一致，完整保留换行（CRLF/LF）、BOM、缩进与未触碰空白。
2. **一份真相、一套解析器**：全产品（编辑、实时预览、只读锁定、诊断修复、搜索大纲、导出、CLI 语义操作）只消费同一份不可变 `Rope` 和同一套无损增量语法树 `pica-markdown`，绝不允许第二套 Markdown 解析器或正则预处理。
3. **纯粹的笔记目录**：导入的图片、音频与视频统一隐藏收纳在工作区 `.pica-assets/{images,audio,video}/` 并按 SHA-256 唯一溯源；用户看到的目录只剩干净的笔记文件；内置默认开启的 `pica-sync` 内容寻址备份取代繁琐的 Git 面板（网页发布仍在内部走 Git）。
4. **Rune GPU 原生桌面与克制信息层级**：不使用 Electron、Tauri、WebView 或 GPUI。界面坚持「唯一信息源」原则——紧凑键盘启动器、三层表面层级（窗口壳 / 圆角文档舞台 / 浮层）、单一模式切换（`源码 | 实时预览 | 只读`）、按任务粒度分层的三层通知体系。
5. **CLI-First，而非强制常驻 MCP**：用单一 `pica` 命令行配合一份 `skills/pica/SKILL.md` 服务脚本与外部 AI Agent；桌面在线时优先直连本地 IPC 操作内存 `Rope`，默认 `inline-review` 行内审阅不污染磁盘，离线自动回退无头 CST 模式。
6. **编译期强边界与受控 `unsafe` 隔离**：20 个 Crate 形成严格单向依赖图；除零第三方依赖的平台输入源叶子 Crate `pica-input-source`（仅限 `macos`/`windows` 公开 OS API FFI）外，其余 19 个 Crate 保持 `unsafe_code = "forbid"`，仅 `pica-ui` 与 `pica-desktop` 链接 Rune，核心与 `pica-workbench` 完全无 UI 依赖、可纯 Rust 无头回归。

---

## 2. 20-Crate 单向分层与数据流

```text
用户键盘 / 鼠标 / IME / 触控板                AI Agent / 终端脚本（pica CLI + Skill）
            │                                                │
            ▼                                                ▼
  pica-editor 纯命令层                           pica-cli → pica-ipc（Unix IPC / 无头回退）
    → 原子 Transaction(User)                       → pica-mcp 语义内核 → Transaction(Agent)
            │                                                │
            └───────────────────────┬────────────────────────┘
                                    ▼
      pica-workspace（WorkspaceSession & 单实例 DocumentRegistry）
        ├─ 文件夹工作区 / .gitignore 文件树 / 全文与结构化检索 / 双链与 Frontmatter 索引
        ├─ 隐藏媒体库 .pica-assets/{images,audio,video}/ + ledger.json（SHA-256 溯源）
        └─ DocumentSession（多窗格、多窗口共享唯一文档状态）
             ├─ Rope + BufferMetadata（UTF-8 / UTF-16 / 行号 / Anchor / CRLF / BOM）
             ├─ UndoHistory（O(1) CoW 快照 + saved_revision 推导脏态）
             ├─ Incremental Green/Red CST + Heading Slug + ReferenceIndex + GlossaryIndex
             └─ 三层诊断（语法 / 引用 / Lint）+ QuickFix（全部锚定 BufferOffset）
                                    │
        ┌───────────────────────────┼───────────────────────────┐
        ▼                           ▼                           ▼
pica-workbench               pica-export / pica-publish     pica-sync / pica-lark
  (零 UI 依赖应用核心)          - CST → Pandoc JSON AST        - 内容寻址去重备份/同步
  - 标签/分屏/历史/审阅           → 随包 Pandoc / Typst          (Local / S3 / WebDAV)
  - 16 个官方插件门控           - 免 Pandoc 便携 Markdown      - 飞书 .md / Docx 三方合并
  - 任务注册表与 TaskActor      - 静态站构建与内部 Git 发布
  - ActionRegistry & i18n
        │
        ▼
pica-ui + pica-desktop（唯一 Rune GPU 桌面宿主）
  ├─ 紧凑键盘启动器（随手记 / 工作区 / 最近项目 / 单文件）+ 独立笔记窗口策略 + 系统菜单栏托盘
  ├─ 三层壳层 + 侧边栏样式工坊 + DocumentStyleSheet 防重叠排版引擎
  ├─ 直接块渲染 + El::virtual_rows + 异步富媒体 Islands（公式/Mermaid/表格/代码/媒体/PDF）
  └─ 三层粒度通知（顶部中上方胶囊 / 右下角长耗时进度与告警 / 紧凑带执行方任务中心）
```

### 全部 20 个 Crate 职责速览

| 分层 | Crate | 职责 |
| --- | --- | --- |
| **文本与语法内核** | `pica-buffer` | 不可变 CoW `Rope`（`SumTree`）、UTF-8/UTF-16/行号摘要、`Transaction`、Undo/Redo、强类型坐标 `BufferOffset` / `Anchor` |
| | `pica-markdown` | 唯一无损增量 Green/Red CST（CommonMark 652/652 + GFM + Pica 扩展）、`DialectFlags`、Slug、`ReferenceIndex`、`GlossaryIndex`、三层诊断与 QuickFix |
| | `pica-editor` | `DocumentSession`、`PaneState`、三模态投影（`RawSource` / `LiveWysiwyg` / `Reading`）、`ViewportProjection`、纯结构编辑命令、查找替换、无损文档格式化 |
| **工作区与存储** | `pica-workspace` | 单实例 `DocumentRegistry`、文件监听、`.gitignore`/`.picaignore` 目录树、内存优先全文/结构化搜索、双链索引、`.pica-assets` 统一媒体库与并行收纳、空目录安全清理、原子落盘 |
| | `pica-sync` | 纯 Rust 内容寻址去重备份与三向同步引擎（本地目录、S3/R2/OSS/MinIO、WebDAV、可选 ChaCha20-Poly1305 加密、历史快照与孤立块 GC） |
| **导出、发布与外部同步** | `pica-export` | `pica-markdown` CST → Pandoc JSON AST（随包 Pandoc / Typst 导出 HTML/PDF/DOCX/EPUB 等）、纯 Rust 免 Pandoc 便携 Markdown 导出、静态站点生成与缓存 |
| | `pica-publish` | 统一发布适配层（`preview` → `plan` → `publish`、`.pica-publish/state.json`） |
| | `pica-git` | 静态站点发布与 GitHub 文档站专用内部 Git 引擎（参数数组、环境白名单、超时与单写者，不暴露给写作侧边栏） |
| | `pica-github` | GitHub 设备码登录、系统钥匙串令牌存储、域名白名单 REST 客户端、`PICA_GIT_ASKPASS` 与匿名检查 GitHub 稳定版、按平台下载并校验 SHA-256 的 `release` 模块 |
| | `pica-lark` | 飞书原生 `.md` 与在线 Docx 文档三方合并同步 |
| **基础能力叶子 Crate** | `pica-settings` | 版本化设置模型（当前 `SETTINGS_VERSION = 15`）、原子持久化、`[styles.*]` 语法块样式模型与预设 |
| | `pica-ipc` | 本机当前用户 Unix Socket 单实例与 CLI 控制面传输协议（v2，长度前缀 JSON） |
| | `pica-pdf` | 纯 Rust `hayro` 只读 PDF 解析、页面几何、文本提取与按需光栅化 |
| | `pica-media` | 基于文件头魔数的图片/SVG/音频/视频类型与尺寸探测、大小上限校验 |
| | `pica-input-source` | 单一隔离的零依赖原生输入源叶子 Crate（`macOS` TIS / `Windows` IMM32 低延迟感知与跨平台分类） |
| **语义控制与无 UI 应用层** | `pica-mcp` | 嵌入式语义文档/工作区操作内核（按原序多模态读取、章节/表格/Frontmatter 原子编辑、审阅提案队列与乐观锁） |
| | `pica-cli` | 统一 `pica` 命令行工具，支持 Live-first IPC、离线无头 CST 回退和通过 `pica-github` 进行版本检查 |
| | `pica-workbench` | 零 UI 依赖工作台状态（标签、导航历史、16 个官方插件门控、任务注册表与 `TaskActor`、封闭 `ActionRegistry`、`locales/ui.yml` 双语包） |
| **桌面宿主** | `pica-ui` | 唯一 Rune GPU 桌面界面实现（启动器、三层工作台壳、排版引擎与样式工坊、直接块渲染、异步 Islands、通知与任务中心、自动化布局/性能测试） |
| | `apps/pica-desktop` | 轻量桌面可执行入口 |

---

## 3. 编辑与语法内核

### 3.1 单一文本真相与坐标体系
- `Rope` 按叶块结构共享存储 UTF-8 字节，并维护字节数、UTF-16 码元数与换行数摘要；Undo/Redo 直接保存 `O(1)` 克隆快照，脏态严格由 `revision != saved_revision` 推导。
- 核心与渲染统一使用强类型 `BufferOffset`（文档 UTF-8 字节偏移）配合按视口懒加载的 `ViewportProjection`（块级折叠与行内 run 投影），禁止跨层传递裸 `usize`；UTF-16 仅在平台 IME 接口边界换算。
- 同一个规范路径文件在所有分屏窗格与多窗口中只对应一个 `DocumentSession`；每个分屏窗格持有独立 `PaneState`（光标/选区、当前视图模式、IME 组合区间、查找状态），任意事务提交后自动把 `Vec<TextEdit>` 广播到所有窗格更新偏移；虚拟列表行高与滚动锚点由 Rune 与 `pica-ui`（`VirtualHeightTable` / `El::virtual_rows`）直接维护。

### 3.2 统一无损增量语法前端
- `pica-markdown` 使用 Span-based 无损 Lexer 与开放容器栈增量块解析器，支持 `DialectFlags` 精确开关（CommonMark 0.31.2 652/652 全通过、GFM、Frontmatter、数学公式、Mermaid、脚注、Callout、上下标、`==高亮==`、词条表、CJK 友好强调）。
- 增量重解析与全量重解析在 Green Tree、`ReferenceIndex` 和 `DiagnosticSet` 上保持 100% 同构。
- 未闭合围栏或公式块遵循「输入期容器感知自动配对（IME 组合态冻结）」+「损坏态严格解析 + 单点非级联诊断 `VMD001`/`VMD002` + 多策略 QuickFix」契约。
- 生产路径使用按视口懒解析的 `ViewportProjection`（有界 128 块 / 2 MiB 折叠缓存），避免全文档急切行内解析。

---

## 4. Rune GPU 桌面工作台架构（`pica-ui`）

### 4.1 启动模式与工作区边界
Pica 明确区分三种会话形态，避免打开单个临时笔记就污染周围目录：
1. **紧凑键盘启动器（`560×500`）**：无参数启动或执行「返回启动器」时展示居中紧凑小窗，支持 `↑/↓`、`Enter`、实时过滤与 `⌘1–9` 快捷键，默认第 0 项「新建随手记」、第 1 项「打开工作区…」、紧随其后「最近工作区」与「最近单文件」。进入完整工作区时恢复工作台已保存窗口几何；进入随手记或单文件模式时切换为独立的常规笔记窗口策略（默认 `900×640`，自动退出最大化/全屏并钳位到当前显示器可用工作区），且绝不覆盖完整工作台的持久化窗口尺寸。
2. **随手记模式（Quick Note）**：使用 `create_quick_note_file`（原子 `create_new(true)` 防冲突）在用户配置的收件箱目录（默认 `Documents/Pica/Inbox`）立即开写，左侧提供基于 `El::virtual_rows` + 后台可取消扫描（`list_inbox_notes_cancellable`）的轻量收件箱列表（通过 CST 提取展示标题、不改写磁盘文件名、按文档隔离会话占位符清理以保护历史空文件）；支持经由 `Plan → Commit → Source Cleanup` 三阶段崩溃安全流水线无损移入任意正式工作区（预检阻断先报错、目标重名自动 `-2/-3` 后缀防覆盖、清理失败显式告警不静默）。
3. **单文件模式（Single-File）**：共享独立常规笔记窗口策略，打开工作区外的单个文件时只读写该原路径文件本身（绝不静默移入收件箱），不扫描宿主目录、不在宿主目录创建 `.pica-*` 文件；按 `Mod+N` 可立即新建独立收件箱随手记，需要时也可一键「将所在目录提升为工作区」。
4. **完整工作区模式（Workspace）**：启用完整文件树、画廊/列表目录浏览器、大纲、跨文件搜索、统一 `.pica-assets` 媒体库、内置备份与发布能力。

### 4.2 排版引擎、直接文档渲染与异步 Islands
- **统一排版引擎（`layout_engine.rs`）**：`DocumentStyleSheet::resolve` 统一计算 17 种内置语法元素的字体、字号、行高安全余量、边框与内边距，保证正文块、2D 表格、公式、样式工坊和指针命中共享同一套尺寸真相；配套 `layout_audit.rs` 在无头真实布局树上自动校验零重叠、零越界和零裁剪。
- **直接文档视图与虚拟化**：文档正文直接从 `DocumentSession` 和 CST run 构建 Rune `El`（绝不使用 `rune::TextEdit` 镜像正文）；超过 64 个顶层块自动切换 `El::virtual_rows` + `El::virtual_row_estimates`；超过 64 KiB 的极端单块启用 8 KiB 有界视窗安全阀防卡顿；点击/选区关闭弹簧动画（`Spring::NONE` + `tx.instant()`）实现零拖尾精确定位。
- **异步富媒体 Islands（`rich_islands/`）**：
  - **数学公式（`math.rs`）**：RaTeX 后台线程光栅化为 `rune::Pixels`，滚动期内合并提交（每 220ms 至多一次可见批次），离线预热零视图重建；独立行间公式自动编号 `(1)/(2)`。
  - **本地图片与音视频（`media.rs`）**：有界解码缓存 + `rune::ImageCache` + 跨平台 `rune::Player`/`AudioClipPlayer`；播放轮询在 `poll_all` 中按 30Hz（失焦 15Hz）节流，**严禁在 `poll()` 内同步触发 `Waker`**。
  - **代码高亮（`highlight.rs`）**：后台取消安全的纯 Rust `rune-highlights` 语法高亮（80+ 语言，零 C 依赖，且支持 `--no-default-features` 降级）。
  - **2D 表格（`table.rs`）、原生矢量 Mermaid（`mermaid.rs`）、脚注与词条卡片（`definitions.rs`）、纯 Rust PDF 分屏（`pdf_viewer.rs`）** 均复用同一套主题与字体尺度。

### 4.3 三层粒度通知体系与任务中心
- **屏幕中上方单槽磨砂胶囊**：承载瞬时单步完成提示（保存、格式化、导出完成及内联「在文件管理器中显示」、备份完成、收纳清理、Agent 编辑提示等），自动消失且可悬停暂停。
- **屏幕右下角悬浮区**：只显示正在运行的长耗时任务进度卡片（最多 2 条，展开任务中心时自动隐藏以保持唯一信息源）与需要处理的警告/错误提示。
- **紧凑型任务中心**：所有任务在 `pica-workbench::tasks` 中带有显式 `TaskActor`（`核心 / 格式化 / 导出 / 发布 / 备份 / 媒体库 / 飞书 / Agent · <名称>`），遵循「运行中 → 完成待查看 → 阅后关闭自动清理」生命周期。

### 4.4 知识库导航与内容组织（设计提案）

完整工作区保留文件与媒体的真实路径。知识库视图根据原文、大纲与引用组织入口，查询只影响展示。工作台核心先保留已确认的成员关系、阅读顺序和实验依赖，再按当前任务选择展示的片段。桌面层呈现来源、原文位置和可选操作。

具体示例、冲突处理与验收条件见 [UI 设计 · 知识库导航与内容组织](ui-design.zh-CN.md)。

---

## 5. 持久化、媒体库与备份安全

- **原子写盘与冲突保全**：先写同目录临时文件并刷盘再原子替换；文件监听检测到外部修改脏文档时绝不静默覆盖，提供三方对比与另存副本。
- **用户级隔离的本地历史**：每次打开/保存的去重历史快照存放在用户数据目录 `user_data_dir()/history/<workspace-hash>/`（兼容读取旧工作区 `.pica-cache/history`），避免在笔记目录中产生杂乱缓存。
- **统一隐藏媒体库与内置备份**：详见 [统一媒体库与嵌入式备份设计](managed-assets.zh-CN.md)。

---

## 6. 关键安全与模块契约速查

- **多语言与动作单一事实**：唯一双语包位于 `crates/pica-workbench/locales/ui.yml`（`crates/pica-ui/tests/i18n_keys.rs` 强制校验全键存在），核心 crate 只产出稳定诊断码与结构化参数；菜单、右键、快捷键与命令面板统一消费封闭的 `pica-workbench::actions` 注册表。
- **PDF 与媒体边界**：PDF（`pica-pdf` + 纯 Rust `hayro`）是只读工作区资源，永不进入 `Rope`，使用标准 Markdown `[说明](file.pdf#page=N)` 链接；音视频嵌入（`![说明](路径)`）经 `pica-media` 魔数探测分类、冲突报 `VMD203`，在 Rune 宿主用跨平台播放器承载，全工作区 `unsafe_code = "forbid"`。
- **导出运行时安全**：非 Markdown 导出只使用随包固定的 Pandoc / Typst / Noto Sans SC 运行时（`export-runtime/manifest.toml`），子进程以参数数组 + 清空环境 + 死代理运行，绝不联网或扫描用户 `PATH`；便携 Markdown 导出走纯 Rust CST 免 Pandoc 路径。
- **内部 Git 与 GitHub 发布安全**：面向用户的 Git 面板已移除并由 `pica-sync` 取代；`pica-git` 仅作站点发布内部引擎，固定参数数组、禁用仓库 hook（`core.hooksPath=/dev/null`）、拒绝含执行配置的仓库、强制超时与单写者、绝不落盘凭据。`pica-github` 走 OAuth 设备码登录、令牌仅存系统钥匙串（不可用时仅内存）、严格 HTTPS 域名白名单（`github.com` / `api.github.com`）、禁 Cookie/重定向、仅通过单次子进程 `PICA_GIT_ASKPASS` 桥传递。`pica-publish` 统一 `preview（离线）→ plan（只读）→ publish` 流程并将目标状态保存在 `.pica-publish/state.json`。
- **Rune 上游固定策略**：`rune`（`default-features = false`，基于纯 Rust MIT 一方栈 `rune-gpu`/`rune-wgsl`/`rune-window`/`rune-font`/`rune-text`/`rune-audio`/`rune-hunspell`，零 MPL-2.0 传递依赖、零 `[patch.crates-io]`）、`rune-kit`（指向 `rune-kit-core`，`default-features = false`，仅启用 `extra-widgets`/`menu`/`serde`/`shell-layout`/`zoom-pan`，禁用 `markdown` 与 `studio`）、`rune-mermaid`、可选 `rune-highlights`、`rune-psychoscript` 与 `procwatch` 整组固定于单一 revision（`5829e585`），升级整组同步并由 `scripts/check-boundaries.sh` 守卫。

---

## 7. 质量门禁与当前演进方向

- 每次合入均需通过 `./scripts/check.sh`（格式化、严格 Clippy `-D warnings`、默认与 `--no-default-features` 全量测试、工作区依赖边界校验）与 `python3 scripts/pica-visual-check.py --build`（12 场景桌面渲染、像素完整性、零空闲重绘与 macOS 交通灯零重叠审计）。
- 下一阶段演进由 GitHub Issues `#419`–`#425` 驱动：对照 `quiet-md` 的性能与内存专项（`#419`）、独立 `pica daemon` 与 Windows IPC（`#420`）、释放 Rune 深度特性（`#421`）、第三方沙箱插件协议（`#422`）、用户自定义语法与冲突检查器（`#423`）、独立词库与日报名词解释（`#424`）、以及类似 Magpie Artifact 的 Markdown 发布与自定义提示词注入（`#425`）。
