# Pica 核心契约

> 核对基线：`main` 的 `90c06ee`（提交日期 2026-12-05），核对日期 2026-12-07。
> 性质：本文是 **规范性文档**。它定义“核心是什么、核心必须保证什么、什么不属于核心”，并给出当前实现的实测值和缺口。
> 与其他文档的关系：本文不重复 [架构文档](architecture.zh-CN.md) 的机制设计，不改变任何架构不变量，也不改变 [插件系统第 0 节](plugin-system.zh-CN.md) 已写明的官方插件边界；它把其中关于“核心”的散落定义收成一处，并补上可度量、可回归的形式。
> 优先级：**核心优先**。在本文 §7 列出的缺口关闭之前，官方插件与主线 Markdown 编辑之外的功能不进入当前工作队列。
> 措辞：“必须 / 不得”是强约束；“当前 / 实测 / 缺口”是对基线的陈述，不是承诺。

---

## 0. 为什么需要这份契约

现状是内核健康，但三件事没有契约：

1. **“核心”只有散文定义。** 架构 §1.3 与插件系统 §0 都写了“基础 Markdown 编辑是产品核心”，但没有一份文档说明全部插件关闭后**具体**还剩什么、这些能力由谁保证、用什么测试钉住。
2. **性能预算与实测之间没有归口。** 架构 §13.1 的预算表里，首屏未达、超大块编辑很慢、CST 内存未达三条记录分散在 M1、M4、#129 三份验收文档中，其中 CST 内存一条的数值已经过时（见 §5.3）。
3. **核心与插件在代码里没有边界。** 核心视图直接持有插件状态，核心路径直接读插件开关（见 §6.2）。

本文把三件事写成契约：范围（§1）、用户可感知的不变量（§2）、预算（§5）、插件接缝（§6）、缺口清单与关闭标准（§7）。

---

## 1. 核心范围

### 1.1 全部官方插件关闭后必须可用的能力

新安装的默认配置里 `[plugins]` 为空，`PluginSettings::enabled` 对未记录的 ID 返回 `false`，所以下表就是“全新安装的第一分钟”。

| 能力 | 核心保证 | 入口 |
| --- | --- | --- |
| 打开文件夹工作区，浏览目录 | 文件树（Files 面板）、目录页、`.gitignore` 感知 | 侧栏、位置栏 |
| 打开 / 新建 / 另存 / 关闭 Markdown | 单一 `DocumentSession`，同文件单实例 | 菜单、标签页、Quick Open |
| 两种视图 | Source（`RawSource`，逐字节显示原文）与基础 Live 预览（`LiveWysiwyg`，定界符折叠） | 视图切换 |
| 输入与编辑 | 键入、删除、选区、剪贴板、IME、撤销 / 重做、按字素 / 词 / 行 / 文档移动 | 编辑器 |
| Markdown 结构编辑 | 标题级别、加粗 / 斜体 / 代码 / 删除线、列表缩进与续行、引用续行、任务勾选、围栏与公式块自动配对（Enter）、表格显示与单元格输入 | `pica-editor::commands` |
| 查找与替换 | 单篇文档内查找、替换、全部替换；区分大小写、全词、正则 | 查找栏 |
| 文件间导航 | 快速打开（按路径）、前进 / 后退、重新打开已关闭的标签、标签与分屏 | 工作台 |
| 保存 | 原子写入，保留 CRLF / LF 与未改动的格式；`dirty` 由 `saved_revision` 推导 | 保存、另存为、自动保存 |
| 文件安全 | 外部变更监听与冲突保全、崩溃恢复草稿 | 通知中心 |
| 基础 Markdown 图片 | 独立成段的本地图片按可见范围解码并显示 | 编辑器 |
| 设置 | 通用、外观、排版、编辑器、文件、快捷键、官方插件、关于 | 设置页 |
| 后台任务 | 任务中心的进度、取消与结果 | 状态栏 |
| 状态 | Source 视图下的行列号、文档保存状态 | 状态栏 |

### 1.2 明确不属于核心

下列能力由官方插件提供，核心不得依赖它们，也不得因为它们停用而改变行为：

- 文档格式化、代码语言高亮、Mermaid、公式排版、表格结构操作、Markdown 检查与修复
- 文档内音视频播放、媒体导入、独立媒体预览页、PDF 阅读器
- 大纲、跨文件搜索、笔记元数据卡片
- 文档导出、站点构建与发布
- Git、GitHub、飞书、Live MCP、Agent 审阅

无 GPUI 的 `pica-cli`、`pica-mcp`、`pica-workspace`、`pica-export`、`pica-git`、`pica-github`、`pica-lark`、`pica-publish`、`pica-release` **不读取** `[plugins]`，其行为不随插件开关变化。核心范围的变化只发生在桌面宿主 `pica-ui`。

### 1.3 边界上的已知例外

这些是基线上与 §1.1 / §1.2 不完全一致的地方，逐条记为缺口，不在本文里当作契约：

| 项 | 现状 | 影响 | 缺口编号 |
| --- | --- | --- | --- |
| `InsertImage`、`FormatDocument`、`OpenTableMenu` 的动作类型 | 三个动作类型声明在核心 `editor/actions.rs` 的 `actions!` 里；描述符、默认键位、菜单 / 命令面板 / 工具栏入口和处理器都由插件模块提供（`media/mod.rs`、`editor/formatter.rs`、`editor/island.rs`），并经 `action_available` 过滤 | 插件停用时键位、菜单、命令面板、工具栏都不出现，行为正确；只是类型声明留在核心模块 | G-11 |
| `FocusNextPlayer` / `FocusPreviousPlayer` | F6 / Shift+F6 在核心 `bindings_for` 里无条件绑定，处理器在 `media/player_input.rs`，没有播放器时是空操作 | 核心持有只服务插件的键位 | G-11 |
| 导出设置页 | `SettingsSection::Export` 始终可见；Git 设置页只在 `git` 或 `site_publishing` 启用时可见 | 插件设置页的显隐规则不统一 | G-12 |
| 诊断的呈现 | `pica-markdown` 的诊断引擎始终工作；桌面是否把诊断画成波浪线、显示问题页，取决于 `markdown_checks`（`WorkspaceModel::diagnostics` 在插件关闭时返回 `None`） | 符合插件系统 §0.4；记在此处以免把“诊断波浪线”读成核心能力 | — |

---

## 2. 核心不变量

本节只列**用户可感知**的保证。机制见架构文档与 ADR。

| 编号 | 不变量 | 含义 |
| --- | --- | --- |
| C-1 | 单一文本真相 | 文档内容只存在于 `Rope`。同一文件在所有窗格、所有窗口共享一个 `DocumentSession`；任何入口的修改都表现为一个 `Transaction`。 |
| C-2 | 无损保存 | 保存写出的字节等于 `Rope` 的字节。CRLF / LF、BOM、未触碰的空白与定界符原样落盘。 |
| C-3 | 单一语法事实 | 结构只来自 `pica-markdown` 的同一棵增量无损 CST。投影、编辑命令、诊断、导出、MCP 都不另写解析器或正则预处理。 |
| C-4 | 增量等价 | 增量重解析得到的 Green 树、`ReferenceIndex`、`DiagnosticSet` 与全量重解析逐值相等。 |
| C-5 | 坐标不越层 | 核心只用 `BufferOffset` 与 `DisplayOffset` / `DisplayPoint`；UTF-16 只出现在 IME 边界。 |
| C-6 | 可撤销 | 每次用户编辑是一个可撤销的 `Transaction`；撤销恢复文本、选区与投影。 |
| C-7 | 输入期不破坏规范 | 围栏 / 公式的自动配对只在 Enter 时作为事务发生；IME 组合态下所有结构命令冻结。 |
| C-8 | 插件停用不降级编辑 | 关闭任一官方插件不改变文本内容、编辑命令、保存与撤销；增强渲染回到可读、可编辑的原文。 |
| C-9 | 关闭后无残留 | 关闭文档后其 CST、布局缓存、派生分析、异步结果全部释放；外部写入与崩溃恢复不因关闭而丢失。 |
| C-10 | 无网络 | 核心的打开、编辑、查找、保存、导航不访问网络。 |

---

## 3. 核心的结构边界

### 3.1 crate 边界

核心是四个无 GPUI 的 crate：

```text
pica-buffer ──► pica-markdown ──► pica-editor ──► pica-workspace
```

它们**必须**保持可在无 GPUI、无显示器的环境里测试。`pica-ui` 是当前的 GPUI 宿主，通过 `pica_ui::components` 门面接入窗口外围组件（ADR 0001）；依赖方向由 ADR 0009 与 `scripts/check-boundaries.sh` 执行。RUNEUI 重写分支同时包含 `pica-workbench` 与试验 `pica-rune-ui` 后共 21 个 crate。`pica-workbench` 是上层桌面应用核心，不改变本节“领域核心只有四个 crate”的范围，也不把官方插件能力并入核心（ADR 0011）。

### 3.2 核心宿主内的状态所有权

| 状态 | 所有者 | 说明 |
| --- | --- | --- |
| 工作区会话、文档注册表 | `WorkspaceModel` → `McpServer` → `WorkspaceSession` | 桌面与 Headless 共用同一对象类型；见治理记录的待决策项 |
| 标签、历史与任务状态 | `pica-workbench` | `TabStrip`、导航历史与任务 Registry 由 UI 宿主共享；窗口、关闭确认、副作用回调和 executor 仍属宿主（R0 迁移范围见 ADR 0011） |
| 分屏、关闭与恢复、任务生命周期 | `WorkbenchView`（`shell`） | 后续按 ADR 0011 继续抽出纯状态，不以兼容 re-export 掩盖双份实现 |
| 选区、投影、查找、滚动 | `PaneState`（`pica-editor`） | 每个窗格一份，随事务广播同步 |
| 输入、布局缓存、绘制状态 | `EditorView` | |
| 已提交设置与预览所有者 | `SettingsManager`；各设置面板持有草稿 | |

### 3.3 核心动作面

核心动作是 `ActionRegistry`（ADR 0005）中**不归属任何官方插件**的动作：

- 编辑器（`editor/actions.rs`）：`Move*`、`Select*`、`PageUp/Down`、`Backspace`、`DeleteForward`、`Enter`、`Indent`、`Outdent`、`ToggleBold/Italic/Code/Strikethrough`、`Heading0–6`、`Undo`、`Redo`、`Copy`、`Cut`、`Paste`。
- 工作台（`keymap.rs`）：`OpenFolder`、`OpenFile`、`NewFile`、`Save`、`SaveAs`、`CloseTab`、`SplitRight`、`ClosePane`、`FocusNextPane`、`RenameEntry`、`Find`、`ToggleTheme`、`ToggleProjection`、`ToggleSidebar`、`PreviousTab`、`NextTab`、`GoBack`、`GoForward`、`ReopenClosedTab`、`ShowCommandPalette`、`GoToFile`、`Quit` 等。

§1.3 的前两行必须移出核心：动作类型随插件模块声明，F6 / Shift+F6 键位由插件贡献。

---

## 4. 核心的验证契约

### 4.1 门禁

`./scripts/check.sh` 是合并前的完整门禁，顺序固定：

```bash
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --package pica-ui --no-default-features --all-targets -- -D warnings
cargo test --locked --workspace
cargo test --locked --package pica-ui --no-default-features
scripts/check-boundaries.sh
```

CI 不运行该门禁（两个 workflow 都是 `workflow_dispatch`），必须在本地运行。不得通过删除预算、缩短语料或放宽断言制造通过。

### 4.2 回归要求

- 任何修复或语法特性必须带回归测试，覆盖 UTF-8 / CJK / emoji / CRLF 边界（`CONTRIBUTING.md` §4）。
- 核心路径的改动必须同时在 `pica-buffer` / `pica-markdown` / `pica-editor` 的无 GPUI 测试和 `pica-ui` 的桌面测试里各有一处覆盖。

### 4.3 全插件关闭的回归套件

这是当前最薄的一环。基线上只有一个测试覆盖“全部插件关闭”：
`crates/pica-ui/tests/plugin_core.rs::fresh_install_opens_edits_finds_undoes_and_saves_markdown`（打开文件夹 → 打开笔记 → 插入文本 → 查找 → 撤销 → 保存 → 再插入 → 保存，并断言插件面板不出现）。

契约要求把它扩成**核心回归套件**，至少覆盖：

| 场景 | 断言 |
| --- | --- |
| 全新配置打开文件夹并打开笔记 | 文件树可见；插件面板、插件入口、插件菜单项都不出现 |
| 键入、删除、撤销、重做 | 文本与选区正确；`dirty` 随 `saved_revision` 变化 |
| 查找、替换、全部替换 | 计数与替换结果正确 |
| Source / Live 往返 | 文本不变；坐标映射不变 |
| 保存后磁盘字节 | 与 `Rope` 字节逐字节相等（CRLF、BOM、CJK、emoji） |
| 外部修改冲突与崩溃恢复 | 冲突保全；恢复草稿不丢失 |
| 关闭文档 | 缓存与派生分析释放（`resource_release.rs` 已有可复用的模式） |
| 逐个启用再停用每个官方插件 | 文本、撤销栈、保存结果不变；插件状态被释放 |

`crates/pica-ui/tests` 现有 62 个测试文件，其中 38 个显式启用插件。核心回归套件必须与它们分开命名，便于单独运行。

---

## 5. 性能预算与实测

### 5.1 测量口径

| 口径 | 命令 | 环境 |
| --- | --- | --- |
| 无头内核 | `cargo run --release --locked -p pica-editor --example memory_baseline -- one <case>` | 独立进程，报告 RSS / VmHWM / Green 字节 |
| Markdown 基准 | `cargo bench -p pica-markdown --bench markdown --locked -- --measurement-time 1 --warm-up-time 0.2 --sample-size 10` | 10 MiB 固定语料 |
| 桌面首屏与帧 | `cargo test -p pica-ui --test m4_performance --release --locked -- --ignored --nocapture --test-threads=1` | GPUI 测试宿主，固定宽度 shaper，**不是**生产 GPU / 字体栈 |
| 桌面内存 | `scripts/memory_baseline.sh`（`PICA_MEMORY_UI=1` 加 UI 段） | 真实窗口 |

预算表（架构 §13.1）保持不变；下表只补“当前值”和“判定”。**未达项不得通过缩小统计口径记为通过。**

### 5.2 当前值

环境：Linux x86_64，i9-13900HX，rustc 1.100.1，release，2026-12-07。

| 预算 | 目标 | 当前值 | 判定 |
| --- | --- | --- | --- |
| 10 MiB 单键增量 reparse | < 1 ms | 0.50 ms | 达到 |
| 10 MiB 文档 8 次编辑（reparse + 投影拼接） | — | 0.36 ms 合计 | 达到 |
| 10 MiB 全量块解析 | — | 421 ms | 记录 |
| 10 MiB Live 投影（无头，`DisplayMap::build` 全文档急切投影） | — | 1,078 ms | 记录，见 G-2 |
| 上述投影解析的行内节点数 | — | 365,782（全部） | 记录，见 G-2 |
| 100k 行打开命令 | < 100 ms | 680.570 ms | **未达** |
| 100k 行打开 + 首个可交互帧 | < 100 ms | 845.564 ms | **未达** |
| Live ↔ Source 切换 | < 5 ms | 0.002–0.351 ms | 达到 |
| 滚动 / 双分屏 / resize | ≤ 8.333 ms | 0.065–0.633 ms | 达到 |
| 光标帧（caret-only prepare） | < 0.1 ms | 0.001 ms | 达到 |
| 2.4 MB 单块内连续 32 次编辑（`memory_baseline`，急切投影） | 未单列预算 | 8.22 s，约 257 ms / 次（修复前 58.2 s，约 1.8 s / 次） | **未达**，见 G-1 |
| 单块内单次按键，桌面路径（`ViewportProjection`） | 未单列预算 | reparse 约 33 ms + 折叠解析约 228 ms（修复前 1,791 ms） | **未达**，见 G-1 |
| 同一视口范围再次查询（缓存命中） | — | 0.002 ms | 记录 |
| Token / CST | ≤ 4 B/char | 7.718 B/source-byte（10 MiB）；22.784（500 表格）；72.552（50 层嵌套） | **未达**，见 G-3 |
| 10 MiB 无头进程 RSS | — | 解析后 107.5 MiB → 投影后 265.7 MiB → 缓存稳定后 283.1 MiB | 记录 |
| 2.4 MB 单块无头进程 RSS | — | 解析后 7.6 MiB → 投影后 93.4 MiB → 32 次编辑后 186.4 MiB（VmHWM 222.1 MiB） | 记录 |
| 关闭 10 MiB 文档后的内存归还 | — | 桌面进程：glibc `malloc_trim` 前后匿名 PSS 相差约 506 MiB，剩余约 10 MiB 未分解（已归档，2026-11）<br>无头核心：关闭并 drop 后 RssAnon 155.8 → `malloc_trim` 后 2.8 MiB；四轮不增长 | 记录，见 G-4 |

数据来源：

- **本次在本机复测**：10 MiB 单键 reparse、全量块解析、Green 指标（Markdown 基准）；10 MiB 与单块语料的无头投影、编辑、RSS（`memory_baseline`）；单块编辑的拆分与行内节点数、构造二分与行数缩放（临时探针，脚本未入库）；无头核心关闭文档后的驻留分解（§5.5，临时探针，脚本未入库）。
- **来自已归档文档，本次未复测**（本机缺少 GPUI 原生依赖，`pica-ui` 无法编译）：100k 行各项、模式切换、滚动、分屏、resize、光标帧（`m4-acceptance.zh-CN.md` §5，2026-11-25）；**桌面进程**关闭后归还（`memory-baseline.zh-CN.md` §9，2026-11）。
- 单块 32 次编辑修复前复测为 60.5 s；机器高负载时一次为 115.9 s。`memory-baseline.zh-CN.md` 记录的 2026-11-28 数值为 170.8 s。表中 8.22 s 是修复 `process_emphasis` 的二次遍历（§7 G-1）之后在同一台机器、同一命令下的复测。
- 桌面路径一行是临时探针的结果：单块语料中间一次单字节替换，然后对中间 2,000 字节的视口范围调用 `FoldSource::folds_in`。探针脚本未入库；断言的形式留在 `pica-editor` 的测试里尚待补（见 §7 G-1）。
- 100k 行语料是 50,000 个段落加 50,000 个空行，约 1.32 MiB，不是 10 MiB 语料。该测量早于 `32d51d8`（2026-11-28，≥ 128 KiB 的文件经后台线程读取并解析）。测试调用的是同步的 `open_file_named`，不经过分阶段打开，所以这组数字度量的是同步命令，不是用户实际看到的打开过程；按新路径重测的记录不存在。`m4-acceptance.zh-CN.md` §6 也把“可交互首帧”与“完整 Live 就绪”列为尚未分别度量的未达项。

### 5.3 需要更正的记录

架构 §13.1 与 `m1-acceptance.zh-CN.md` 写的富 Markdown Green CST **22.223 B/source-byte**、`memory-baseline.zh-CN.md` §3.2 记的 21.917，都是 2026-11-25 / 11-28 验收当时的历史值。2026-12-01 的 `b28065d` / `1f33298` 把 Green 的 token / block 存储改为紧凑无损记录后，同一语料（基准文件自 `0bb2fe0` 起未改动）、同一入口 `SyntaxTree::green_memory_bytes` → `retained_bytes`（仍对共享节点去重）在本机为 **7.718 B/source-byte**。数值下降来自表示变化，不是统计口径放宽。

- 判定不变：预算仍**未达**（目标是 4，且 `B/char` 与 `B/source-byte` 在 CJK 文本中不能混同）。
- **已更正（2026-12-07，D-1）**：三处文档各自保留 22.2 / 21.9 作为“验收当时的历史值”，并追加当前值与复测命令——`architecture.zh-CN.md` §13.1 的引用块、`m1-acceptance.zh-CN.md` §3.2 的当前值表与 §4 结论、`memory-baseline.zh-CN.md` §3.2 的当前值表。22.2 / 21.9 不再被当作当前值引用。
- 两套语料的口径不同，不要混用：Markdown 基准的 10 MiB 语料当前为 7.718（80,925,154 bytes），`memory_baseline` 的 `rich_10_mib` 当前为 7.584（79,519,836 bytes）。

### 5.4 Green CST 7.718 的构成（2026-12-07，按节点种类分解）

G-3 的关闭标准要求“给出按节点种类的分解”。分解用一次性探针在 `pica-markdown` 的 `green.rs` 内按 `retained_bytes` 同一模型遍历得到，**与官方指标 `green_memory_bytes()` 逐字节相等**（80,925,154）；探针未入库。

**按存储类别**（10 MiB 基准语料，10,485,760 字节，373,011 个顶层块，455,907 个节点）：

| 类别 | 字节 | B/source-byte | 占比 |
| --- | ---: | ---: | ---: |
| 文档根块索引 `SumTree<BlockMeta>` | 24,144,256 | 2.303 | 29.8% |
| 节点自身（455,907 × 48 = `Arc` 头 16 + `GreenNode` 32） | 21,883,536 | 2.087 | 27.0% |
| 子存储（packed block 的 words / `Many` 数组） | 34,897,362 | 3.328 | 43.1% |
| 合计 | 80,925,154 | 7.718 | 100% |

**按节点种类**（前九位）：

| 种类 | 节点数 | 自身 | 子存储 | 合计 | 字节/节点 |
| --- | ---: | ---: | ---: | ---: | ---: |
| `Document`（根索引） | 1 | 48 | 24,144,304 | 24,144,352 | — |
| `Table` | 41,445 | 1,989,360 | 8,371,890 | 10,361,250 | 250.0 |
| `List` | 41,446 | 1,989,408 | 7,626,064 | 9,615,472 | 232.0 |
| `Paragraph` | 41,446 | 1,989,408 | 6,465,576 | 8,454,984 | 204.0 |
| `FencedCodeBlock` | 41,446 | 1,989,408 | 6,465,484 | 8,454,892 | 204.0 |
| `BlankLines` | 165,782 | 7,957,536 | 0 | 7,957,536 | 48.0 |
| `InlineContent` | 41,446 | 1,989,408 | 3,315,680 | 5,305,088 | 128.0 |
| `Heading` | 41,446 | 1,989,408 | 2,652,544 | 4,641,952 | 112.0 |
| `HeadingMarker` | 41,446 | 1,989,408 | 0 | 1,989,408 | 48.0 |

**结论**：开销集中在**每个顶层块的固定成本**，不在 token 表示。该语料平均每 28.1 字节文本一个顶层块；索引实测每块 64.7 字节（叶子项 `BlockMeta` 32 + `GreenChildSummary` 24 = 56，其余约 8.7 是内部节点与 `Vec` 开销）；每个节点固定 48 字节。

- `BlankLines`（单个换行符）占顶层块的 44.4%，自身 7,957,536 字节（精确），按比例分摊的索引份额约 10,730,737 字节（**估算**），合计约 18.7 MB = 1.78 B/source-byte、占总量 23.1%，而它只占源文本的 1.58%。
- packed block 全部挂在 `Table` / `List` / `Paragraph` / `FencedCodeBlock` 四类内容块上（165,782 个，每块 174.5 字节：`PackedBlock` 头 72 + `Arc` 头 16 = 88，words 86.5）。`BlankLines` 是 `Children::One`，没有子存储。

**为什么 4 B/source-byte 在现有架构下达不到**。目标要求省掉 38,982,114 字节（48.2%）。三个方向各自的上限（**上限，不是预测**）：

| 方向 | 最多省 | 占比 | 7.718 → |
| --- | ---: | ---: | ---: |
| 合并或内联 `BlankLines` 表示 | 18,688,273 | 23.1% | 5.935 |
| 去掉每节点的 `Arc` 头 | 7,294,512 | 9.0% | 7.022 |
| `GreenChildSummary` 24 → 12 字节 | 4,476,132 | 5.5% | 7.291 |
| 三者合计 | 30,458,917 | 37.6% | 4.813 |

三者合计也只有 4.813，仍高于 4；且每一个都是设计变更而非 G-3 范围内的优化：

- `BlankLines` 合并会改变顶层块边界语义，增量等价、坐标映射与诊断锚点都要重新验证。
- 去 `Arc` 头触碰增量共享：`pica-markdown` 有 12 处依赖 `Arc` 指针身份（行内缓存、诊断缓存、packed block 扩展缓存、Red 节点相等性、`pack_block` 的 `Arc::get_mut`），这与 G-1 里“缓存按 Green 节点身份命中”是同一机制。
- `GreenChildSummary` 是 `pica_buffer::SumTree` 的通用 `Summary` 实例，字段宽度变化会传导到所有 `SumTree` 使用方。

这三个方向记为 G-17，留待单独决策（见 §7）。G-3 按“保留为未达项 + 附分解”关闭。

### 5.5 关闭 10 MiB 文档后的驻留分解（2026-12-07，无头核心）

G-4 的关闭标准有两半：**关闭后 2 秒的驻留与打开前相差在可解释范围内**，以及**有 macOS physical footprint 与分配栈数据**。本机是 Linux，只能测前一半的一半——无头核心。桌面进程那一半需要 GPUI 宿主，macOS 那一半需要 macOS。

**口径**。release 构建；语料是 10 MiB 富 Markdown（标题、强调、行内代码、公式、列表、链接、围栏代码、表格、CJK、emoji，与 `memory_baseline` 的 `rich_10_mib` 同类）；走真实的 `WorkspaceSession::open` → `open_document` → `close_document` 路径，并显式 drop `close_document` 返回的 `DocumentSession`（它把会话交还给调用方，不 drop 就不算关闭）。测量 `/proc/self/status` 的 `VmRSS` / `RssAnon` / `VmHWM`，每个采样点之前由 `LD_PRELOAD` 注入的 `scripts/fixtures/glibc_memory_trim.c` 在 `SIGUSR2` 上执行一次 `malloc_trim(0)`。探针未入库。环境：Linux x86_64，glibc 2.39。

**四个阶段，每个阶段结束后先 trim 再采样**（因此数值是 trim 之后）：

| 阶段 | VmRSS | RssAnon | VmHWM |
| --- | ---: | ---: | ---: |
| 起始（10 MiB 文件已写盘） | 3.3 | 0.6 | 13.2 |
| A：只开工作区（列举文件、列目录），drop | 4.7 | 0.6 | 13.2 |
| B：A + 打开文档再关闭，drop | 5.9 | 1.2 | 119.3 |
| C 第 1 轮：B + 桌面用的 `ViewportProjection`（一个 4 KB 视口）+ 结构诊断 + `analysis_snapshot().check()` 资源分析，关闭，drop | 8.4 | 2.9 | 160.9 |
| C 第 2 轮：同上 | 8.5 | 3.0 | 166.8 |

峰值：完整会话 160.6–161.5 MiB（`RssAnon` 155.2–156.1）。同一路径连续四轮开/关，每轮后 trim：`RssAnon` 为 2.8 → 3.0 → 3.0 → 3.0 MiB，**不随轮次增长**。

**结论**：

1. **核心在关闭后不保留任何文档级内存。** 从 155.8 MiB 降到 2.8 MiB，且多轮不增长——没有泄漏，也没有只涨不降的缓存。行内缓存与诊断缓存都挂在 `SyntaxTree` 上（`inline/cache.rs`、`diagnostics/cache.rs`），随会话一起释放；它们不是进程级 `static`。
2. **剩余约 2.2 MiB 是分配器空闲页，不是存活对象。** 用 glibc `mallinfo2` 在 trim 之后读数：存活分配 `uordblks` 稳定在 0.53–0.54 MiB，而 arena 是 146.00 / 140.13 MiB 的“已向 OS 保留但空闲”空间；`malloc_trim` 归还了其中绝大部分，剩下 `RssAnon` 2.9 / 3.0 MiB 与之吻合。`MALLOC_ARENA_MAX=1` 下数值不变（2.9 / 3.0），排除线程 arena 造成的假象。
3. **分阶段归因**：工作区层（文件树、忽略规则、配置）残留 0；文档开/关本身 +0.6 MiB；加上投影与资源分析后 +1.7 MiB——都在上面 2.2 MiB 的分配器空闲页之内。`pica-workspace` 里唯一的进程级缓存 `media.rs` 的 `PROBES` 有界（1024 项、每项是路径 + 长度 + mtime + 探测结果），不解释这个量级。
4. **这不改变 §9 的桌面结论。** `memory-baseline.zh-CN.md` §9 的 506 MiB 归还是**真实桌面进程**（Xvfb + Vulkan lavapipe + release `pica-desktop`）的数字：trim 后匿名 PSS 70.9–71.0 MiB，相对“工作区已打开、尚无标签”的 61.1 MiB 增量约 10 MiB。无头核心的 2.2 MiB 只能解释其中一小部分，其余属于桌面常驻状态（窗口、布局缓存、GPUI 运行时），**本次未分解**。
5. **产品代码不调用 `malloc_trim`。** 全仓库只有 `scripts/desktop_memory_baseline.py` 的 `--trim-after-close` 通过注入探针调用它。所以“关闭后 2 秒驻留 602.5 MiB”是 glibc 的保留策略，不是 Pica 持有的内存；用户看到的归还取决于 glibc 的自动 trim 阈值（`M_TRIM_THRESHOLD`）与后台线程。

**因此 G-4 的判定**：无头核心这一半**已关闭**（关闭后驻留与打开前相差 2.2 MiB，全部可由分配器空闲页解释，多轮不增长）；桌面进程的 10 MiB 增量与 macOS physical footprint / 分配栈数据**仍未关闭**。是否在关闭大文档后由产品主动归还（调 `malloc_trim` 或 `mallopt`）是独立的产品决策，不属于本项的关闭标准。

---

## 6. 插件接缝

### 6.1 契约

1. 官方插件在 `crates/pica-ui/src/official_plugins.rs` 的编译期注册表中声明稳定 ID 与类型化 `Contribution`。宿主按贡献点装配入口、键位、菜单、面板与设置。
2. 新安装默认全部关闭；升级保留用户已有选择。
3. 核心路径**不得**直接读插件开关来改变文本、保存、撤销、查找、导航或绘制基础结构的行为。插件开关的读取必须集中在装配处（入口是否出现、处理器是否挂载、状态是否创建）。
4. 插件经最窄的接口接入：命令、菜单、App / Editor / Workbench 动作、Workbench 激活、围栏预览、公式渲染器、面板、设置。
5. 停用必须释放插件持有的状态，并让在途的后台工作结束；过期结果丢弃。
6. 第三方插件（`plugin-system.zh-CN.md` 第 1 节起）仍是 **Proposed**，不在本契约范围内。

### 6.2 现状（基线 `90c06ee`）

| 观察 | 证据 |
| --- | --- |
| 核心视图直接持有插件状态 | `EditorView`：`math`、`fences`、`highlighting`、`media`、`players`、`imports`、`table_menu`、`agent_decorations`、`checks_enabled`、`metadata_enabled`、`note_media_enabled` 等字段（`editor/mod.rs:150` 起） |
| | `WorkbenchView`：`export`、`site_session`、`feishu`、`format_feedback`、`media_preview_epoch`（`shell/mod.rs:471` 起） |
| | `WorkspaceModel` 持有 `McpServer`，并内含 `analysis` / `latest_agent_activity` / `last_live_error` 等 Agent 状态（`model.rs:46`） |
| 核心路径直接读插件开关 | 非测试代码 **119 处、48 个文件**（匹配 `*_PLUGIN.enabled(cx)`、`WORKSPACE_TOOLS / LIVE_MCP / AGENT_REVIEW.enabled(cx)`、`plugins.enabled(`）。其中 12 个核心宿主文件 27 处：`editor/mod.rs` 9、`editor/actions.rs` 1、`editor/edit.rs` 1、`model.rs` 2、`shell/mod.rs` 2、`shell/status.rs` 1、`shell/documents.rs` 1、`shell/quick_open.rs` 1、`shell/launch.rs` 3、`quick_open/mod.rs` 2、`sidebar/files/mod.rs` 1、`sidebar/files/row.rs` 3 |
| | 另有 10 处位于核心目录中的插件模块：`editor/island.rs` 2、`editor/formatter.rs` 1、`editor/activity.rs` 2、`shell/links.rs` 1、`shell/resources.rs` 1、`sidebar/files/site.rs` 3 |
| | 不在上述计数内的直接读取：`highlight::enabled(cx)` 2 处（`editor/mod.rs`）、`ActivePlugins::current(cx)` 1 处（`keymap.rs:421`，菜单） |
| 核心绘制依赖插件模块 | `canvas/build.rs`、`layout.rs`、`element.rs`、`paint.rs`、`shape.rs`、`style.rs`、`textmap.rs`、`grid_build.rs` 直接 `use crate::{media, math, fence, highlight}` |
| 机械护栏 | `scripts/check-boundaries.sh` 只检查 crate 依赖图与组件库门面；没有针对“核心路径读插件开关”的检查 |
| 已有测试 | 只有一个全插件关闭测试（§4.3）；`crates/pica-ui/tests` 中 38 个测试文件显式启用插件 |

### 6.3 目标形态

- `EditorView` 只持有核心状态与一组**能力槽**（每个槽位一个 `Option`，由装配处按已启用贡献填充）；`canvas` 只消费槽位暴露的 `Option` 与纯数据类型，不再 `use` 插件模块。
- 插件开关只在 `official_plugins.rs` 的装配函数里读取；执行点通过“处理器是否挂载”表达，而不是 `if plugin.enabled(cx)`。
- 核心动作面不含归属插件的动作（§3.3）。
- `scripts/check-boundaries.sh`（或一个同级的 `scripts/check-core-boundary.sh`）增加一条静态检查：核心宿主文件清单里不得出现 `*_PLUGIN.enabled` / `plugins.enabled(` / `ActivePlugins` / `highlight::enabled`，并在门禁中运行。
- §4.3 的核心回归套件与插件测试分开运行，二者都进 `check.sh`。

---

## 7. 缺口清单与关闭标准

按优先级排列。P0 是性能，P1 是结构，P2 是核心功能补齐，P3 是文档与基线。每项的“关闭”都需要可复现的验证。

### P0 性能

| 编号 | 缺口 | 根因（已定位） | 关闭标准 |
| --- | --- | --- | --- |
| G-1 | 2.4 MB 单块内每次按键超过预算 | **已修复的部分**（2026-12-07，`inline/emphasis.rs`）：`process_emphasis` 找“`bottom` 之上的最低定界符”时以 `delim.prev != bottom` 为终止条件，链接文本内没有新定界符（`top == bottom`）时会越过 `bottom` 走到整个栈底，而栈里的定界符只在文档末尾才配对，于是每次链接闭合都付一次 O(栈深)。构造二分显示只有“链接与强调定界符同时出现”才触发（去掉链接 631 → 18.8 ns/B，去掉强调 631 → 17.6 ns/B），行数 4,096 → 65,536 时每字节耗时 84 → 159 → 306 → 636 → 1,282 ns/B。修复后行内解析在该语料上为 53.6 ms（21.5 ns/B），4k → 64k 行保持 19.8 → 24.2 ns/B；桌面路径单次按键 1,791 → 228 ms，`memory_baseline` 32 次编辑 58.2 → 8.22 s。<br>**剩余部分**：单块内一次按键仍要整块重解析行内内容并整块重算折叠（reparse 约 33 ms + 折叠解析约 228 ms）。行内缓存按 Green 节点身份命中，块一旦被编辑身份就变；`ViewportProjection` 的按需只到**块**粒度（一个 2.4 MB 的段落是一个块），块内没有分窗 | ① 行内解析与折叠计算随块大小**线性**（已关闭：`inline_lossless::links_and_emphasis_are_linear`，回退修复即失败）；② 单块内单次按键的核心更新 < 1 ms——**注意**架构 §13.1 的这一预算是对多块大文档写的（保障是“局部块重解析 + `LOCAL_EDIT` 单块失效”），对“单个 2.4 MB 块”从未单列过预算；若超大块必须分窗解析，则要求可见窗口内 < 1 ms、整块解析不阻塞按键，并在架构 §13.1 单列这一预算；③ `pica-editor` 中补一条 `ViewportProjection` 的单块按键回归测试，断言上述预算；④ 增量等价测试与 `memory_baseline` 的逐字段断言不变 |
| G-2 | 急切投影 `DisplayMap::build` 为**每个**块解析行内内容 | `display_map/rules.rs:74` 的 `block_candidates` 对每个 `InlineContent` 调用 `syntax.inline_with_snapshot`；10 MiB 语料有 365,782 个行内节点，首次急切投影全部解析。**这不影响桌面编辑路径**：`b233bcc`（2026-12-01）引入按需的 `ViewportProjection`（只为被查询的块解析折叠，LRU 128 块 / 2 MiB），`pica-ui` 的非测试调用方只有三处：正文 `editor/prepare.rs:454`、大纲 `sidebar/outline.rs:67`（只对标题块调用 `present_block`）、文件夹预览 `folders/data.rs:125`（只读文件前缀的前几行）。`pica-ui` 里 9 处 `DisplayMap::build` 全部位于 `#[cfg(test)]` 模块，`folds_in` / `fold_at` 的非测试调用方只有 `editor/prepare.rs:839` 与 `editor/motion.rs:43`。`PaneState` 不持有 `DisplayMap`，只持有 `ProjectionPolicy`；投影快照由 `EditorView` 持有。与 `markdown-frontend.zh-CN.md` §5.3“只为屏幕可见的几十个块运行行内解析”矛盾的是测试、基准和基线脚本所走的这条 API，不是用户打开文档的路径 | **②③④ 已关闭（2026-12-07）**：② 保留 `DisplayMap::build` 作为急切参照实现，并在 `display_map/mod.rs` 的模块文档、`build` 的 doc comment、`markdown-frontend.zh-CN.md` §5.3、架构 §6.1 写明“生产路径只用 `ViewportProjection`，`DisplayMap` 无生产调用方”；架构 §6.2、§3 状态表、§10 大纲行内投影里“`PaneState` 持有 `DisplayMap`”的描述已按实现更正；③ 新增 `display_map::viewport::tests::blocks_outside_the_queried_range_resolve_no_inline_content`：以 `SyntaxTree::inline_cache_stats().entries` 为观测量，断言构造投影解析 0 块、查询一个块解析 1 个、同一块再查不新增、跨块范围只解析其中含行内内容的块、`RawSource` 解析 0 个，而同一文档的急切 `DisplayMap::build` 解析全部 200 个段落；把构造函数改成急切后该测试失败（`left: 200, right: 0`）；④ `pica-editor` 359 个测试全绿。<br>**① 未关闭**：`m4_performance` 的“打开 + 首个可交互帧” < 100 ms 需要 GPUI 宿主，本机无法运行；且现有记录早于分阶段打开与按需投影，测的是同步命令（见 §5.2 末条） |
| G-3 | Green CST 内存高于 4 B/char | 紧凑记录之后仍为 7.718 B/source-byte；表格（22.784）与深层嵌套（72.552）更高 | **已按“未达 + 分解”关闭**（2026-12-07）：分解见 §5.4，与 `green_memory_bytes()` 逐字节相等。结论是开销集中在每个顶层块的固定成本（索引每块 64.7 字节、节点自身 48 字节），不在 token 表示；三个方向的合计上限只到 4.813，仍高于 4，且每一个都是设计变更（记为 G-17）。**预算判定仍为未达** |
| G-4 | 关闭大文档后内存未归还 | Linux glibc 保留已释放页；`malloc_trim` 可归还约 506 MiB，剩余约 10 MiB 未分解；无 macOS 数据 | **无头核心一半已关闭（2026-12-07，见 §5.5）**：走真实 `close_document` 并 drop 返回的 `DocumentSession`，关闭后 `malloc_trim` 把 `RssAnon` 从 155.8 降到 2.8 MiB；连续四轮开/关为 2.8 → 3.0 → 3.0 → 3.0 MiB，不随轮次增长；剩余约 2.2 MiB 由 `mallinfo2` 归因为分配器空闲页（存活分配稳定在 0.53–0.54 MiB，arena 140–146 MiB 已归还），`MALLOC_ARENA_MAX=1` 下不变。行内缓存与诊断缓存挂在 `SyntaxTree` 上、随会话释放，不是进程级 `static`。<br>**未关闭的一半**：① §9 的 506 MiB 与剩余约 10 MiB 来自**真实桌面进程**，无头核心的 2.2 MiB 只能解释其中一小部分，其余属于桌面常驻状态（窗口、布局缓存、GPUI 运行时），需要 GPUI 宿主才能分解；② macOS physical footprint 与分配栈数据仍无。产品代码不调用 `malloc_trim`——是否在关闭大文档后主动归还是独立的产品决策，不属于本项关闭标准 |
| G-17 | Green CST 表示的三个优化方向（从 G-3 拆出） | §5.4 的分解给出每个方向的**上限**：`BlankLines` 合并或内联 ≤ 18,688,273 字节（23.1%，7.718 → 5.935）；去掉每节点 `Arc` 头 ≤ 7,294,512 字节（9.0% → 7.022）；`GreenChildSummary` 24 → 12 字节 ≤ 4,476,132 字节（5.5% → 7.291）。三者合计 ≤ 30,458,917 字节（37.6% → 4.813），**仍高于 4**，所以这不是“做完就达标”的清单 | 逐项单独决策与立项；每项都要先写设计文档（`BlankLines` 合并改顶层块边界语义；去 `Arc` 头触碰 `pica-markdown` 里 12 处指针身份依赖；`GreenChildSummary` 是 `pica_buffer::SumTree` 的通用 `Summary`，宽度变化传导到所有使用方），再实现并复测增量等价、坐标映射与无损保存 |

### P1 结构

| 编号 | 缺口 | 关闭标准 |
| --- | --- | --- |
| G-5 | 核心视图持有插件状态 | `EditorView` / `WorkbenchView` / `WorkspaceModel` 的字段只包含核心状态与能力槽；`canvas` 不再 `use` 插件模块 |
| G-6 | 核心路径读插件开关 | 开关读取集中在装配处；§6.3 的静态检查进 `check.sh` |
| G-7 | 全插件关闭只有 1 个测试 | §4.3 的核心回归套件落地并进 `check.sh` |
| G-8 | 插件状态在停用后是否完全释放没有统一验证 | 每个插件都有“启用 → 停用 → 状态释放”的测试；`resource_release.rs` 的模式推广到全部插件 |

### P2 核心功能

| 编号 | 缺口 | 现状 | 关闭标准 |
| --- | --- | --- | --- |
| G-9 | 多光标 | `SelectionSet` 支持多个选区，命令层按选区逐个应用（`commands/edit.rs::replace_each`），画布按选区逐个绘制光标（`editor/prepare.rs:668`）；但 UI 的每个入口都只创建单选区，结构命令遇多选区退化为纯文本 | 有添加 / 取消 / 逐个移动光标的入口；全部命令在多选区下行为明确并有测试 |
| G-10 | 括号 / 引号自动配对 | 只有围栏与公式块在 Enter 时配对（`commands/fence.rs`）；`insert_text` 不做任何配对或 Markdown 快捷输入 | 输入期配对事务 + 退格撤销配对，IME 组合态冻结，覆盖 CJK / emoji / CRLF 边界 |
| G-11 | 核心动作面混入插件动作 | 见 §1.3 前两行 | 动作类型随插件模块声明；F6 / Shift+F6 键位由插件贡献 |
| G-12 | 插件设置页显隐不统一 | 见 §1.3 | 规则统一为“插件停用时不显示其专属设置” |
| G-13 | Source 视图没有行号槽 | 架构 §6.2 与 §9.4 写着 `RawSource` 显示“行号槽”，但 `canvas` / `editor` 中没有行号绘制（`pointer.rs` 里的 `gutter` 只是任务复选框的命中区）；状态栏只在 Source 视图显示行列号 | 要么实现行号槽，要么删除文档中的描述；二者取其一并在本文记录 |
| G-14 | 没有字数统计 | 代码与语言包中都没有 | 状态栏显示字数 / 字符数，按 Unicode 标量计数，有 CJK 测试 |
| G-15 | 没有段落级移动 | `Motion` 只有字素、词、行首尾、文档首尾、上下、翻页 | 增加段落下 / 上一段移动与对应选区扩展 |
| G-16 | `insert_link` 没有 UI 入口 | `pica-editor::commands::insert_link` 已实现并验证，桌面端无调用 | 有入口（快捷键 / 命令面板），或明确记为不做 |

### P3 文档与基线

| 编号 | 缺口 | 关闭标准 |
| --- | --- | --- |
| D-1 | 架构 §13.1、`m1-acceptance.zh-CN.md`、`memory-baseline.zh-CN.md` §3.2 的 22.2 / 21.9 B/source-byte 是历史值 | **已关闭**（2026-12-07）：三处各自保留历史值并追加当前值与复测命令（§5.3），“预算未达”的判定保留 |
| D-2 | `feature-status.zh-CN.md` 没有 G-9、G-10、G-13、G-14、G-15 对应的能力行 | 为每项补一行（未实装 / 部分实装），并与本文一致 |
| D-3 | 性能预算缺少“超大块编辑”和“关闭后归还”两行 | 补入架构 §13.1 |
| D-4 | 桌面数据全部来自 GPUI 测试宿主与软件渲染 | 在 macOS Release 真机上复测首屏、帧时间与 physical footprint |

---

## 8. 工作顺序

1. **P3 的 D-1 先做**（更正错误记录，成本最低，避免后续决策基于旧数）。**已完成**。
2. **P0**：G-1 → G-2 → G-3 → G-4。每项单独提交，单独复测，互不合并。当前状态：
   - **G-1**：二次项已修复；剩余的“单块整块重解析”未关闭（见 §7 G-1 的关闭标准 ②③）。
   - **G-2**：②③④ 已关闭；①（首帧 < 100 ms）需要 GPUI 宿主，未关闭。
   - **G-3**：已按“未达 + 分解”关闭（§5.4）；预算判定仍为未达。
   - **G-4**：无头核心一半已关闭（§5.5）；桌面进程的 10 MiB 增量与 macOS 数据未关闭。
   - **G-17**：从 G-3 拆出的优化方向，待单独决策，不阻塞 P0 的其余项。
3. **P1**：G-6（静态检查）→ G-7（核心回归套件）→ G-5（能力槽改造）→ G-8。顺序不能颠倒：先有护栏和回归，再动结构。**全部在 `pica-ui` 内，本机无法编译与验证**。
4. **P2**：G-11 / G-12 → G-9 / G-10 → G-13 – G-16。同样全部在 `pica-ui` 内。
5. 上述全部关闭后，才回到官方插件与主线 Markdown 编辑之外的功能。

每一项的 PR 描述必须写明：里程碑、涉及的 crate 与边界、对增量等价 / 坐标映射 / 无损保存 / 诊断的影响、实际运行的验证命令与结果、未覆盖的边角。用户可见能力变化时更新 `docs/feature-status.zh-CN.md`，基线写“PR 编号 + 所基于的 `main` 提交”。
