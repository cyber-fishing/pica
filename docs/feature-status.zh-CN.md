# Pica 能力状态

本页如实说明 Pica 当前「已经能用、做了一半、正在规划」的全部功能。桌面端「设置 → 关于 → 打开能力状态页」链接指向本文件在 `main` 分支上的最新版本。

> **本次核对** 2026-12-25（`v1.1.0`）。核对至 `main` 的 `9fff7787`（含 PR `#600`–`#607` 及 `#609`）。
> 旧 GPUI 历史版本已归档于分支 `archive/main-gpui`（标签 `archive-gpui-main`）。

### 状态含义
- **已实装**：功能已合入 `main`，可通过界面或 CLI 使用并具备自动化回归测试。
- **部分实装**：主链路可用，但存在明确边界或待真机/后续补齐的缺口（写在说明中）。
- **规划中**：已有清晰的 GitHub Issue 与验收标准，尚未开始编码实现。

---

## 1. 启动、窗口与工作区导航

| 能力 | 状态 | 说明 |
| --- | --- | --- |
| 键盘优先紧凑启动器（`560×500`） | 已实装 | 无参数启动或返回启动器时弹出居中紧凑窗口，支持 `↑/↓`、`Enter`、`Esc`、实时搜索过滤与 `⌘1–9 / Ctrl+1–9` 快捷键：默认第 0 项「新建随手记」，第 1 项「打开工作区…」，其下直列最近工作区与最近单文件；进入完整工作区恢复其保存尺寸，进入随手记/单文件切至独立 `900×640` 常规笔记窗口，两者均不覆盖完整工作台持久化几何 |
| 随手记（Quick Note）与单文件模式 | 已实装 | 随手记采用独立 `900×640` 常规笔记窗口（从启动器、托盘或最大化工作区进入均退回常规窗口并按屏幕可用区钳位；macOS/Windows/Linux 原生最大化/全屏退出过渡仍需真机 GUI 复核），内置轻量虚拟化左侧收件箱列表（后台可取消扫描、CST 展示标题、点击切换含脏文档保护、历史空文件永不误删）与原子 `create_quick_note_file` 防冲突新建；移入工作区采用 `Plan → Commit → Source Cleanup` 流水线（在途媒体导入保护、预检阻断展示、重名自动 `-2/-3` 后缀、清理失败显式告警）；外部单文件共享独立笔记窗口且保持原路径读写语义不变 |
| 系统菜单栏常驻托盘入口 | 已实装 | 全局快速入口（悬停提示“Pica — 快速入口（点击打开快捷菜单）”，分组菜单含新建随手记、固定/最近工作区、打开文件夹/文件、打开启动台与退出 Pica，设置中可随时启停；macOS/Windows/Linux 实机主点击菜单弹出与焦点行为仍需真机 GUI 复核） |
| 左侧文件树、画廊/列表文件夹页与工作区位置栏 | 已实装 | 支持目录树与下钻浏览、星标置顶、新建/重命名/删除/拖拽移动、`.gitignore`/`.picaignore` 过滤与显隐切换；画廊与列表两种视图共享排序与摘录预览；点击左侧已打开的文件会直接跳转激活对应标签页或已有分屏窗格 |
| 多标签与分屏 | 已实装 | 最多 4 个窗格，支持拖拽排序、数字键切换、前进、后退与重开关闭的标签。分屏分别保存光标、视图模式和可见段落。同一篇笔记在各窗格共享正文和撤销记录 |
| 快速打开、实时全文搜索与交互式上手活文档 | 已实装 | `⌘P / Ctrl+P` 统一融合「全部 / 文件与标题 / 全文内容」三栏切换，同时呈现文件名、标题与带行号的正文片段命中并回车直达行首；标题栏命令面板改用独立命令符号（`>_`）与搜索彻底区分；空工作区舞台与命令面板均提供一键打开《交互式上手活文档》（`Pica-Starter-Guide.md`），亲手体验实时预览、`/` 斜杠菜单、公式、Mermaid、`:::fold` / `:::proof`、标题折叠、书签与导出 |
| 多窗口与独立工作区 | 部分实装 | 同规范根共享同一份 `WorkspaceSession` 与文档实例，互不包含的不同目录各自独立；非 Unix 平台单实例路由与多窗口完整布局持久化待补齐 |

---

## 2. 编辑、排版与富内容

| 能力 | 状态 | 说明 |
| --- | --- | --- |
| `源码` / `实时预览` / `只读` 三模态编辑与折叠 | 已实装 | 单一增量无损 Green/Red CST（CommonMark 652/652 全通过），支持 GFM、YAML/TOML Frontmatter、CJK 友好强调、`==高亮==`、Callout、上下标、脚注与基础名词解释；源码与代码块均带左侧等宽行号；**实时预览（Live）与只读阅读（Reading）共用统一空行与段距公式，切换模式垂直排版 1:1 零跳变**；只读模式保留完整标题小节 / `:::fold` / `:::proof` / Callout 折叠与可见收起提示，sidecar 不可写时无条件回退窗口内存态；Syntax Studio 完整显性化展示内置 `:::fold` / `:::proof` 规则并支持覆写与一键恢复默认 |
| 智能成对输入、选区包裹与 2D 表格连续流 | 已实装 | 选中文本按 `*`/`~`/`=`/`$`/`` ` `` 及中英文成对括号引号自动包裹；IME 组合态自动冻结防误触；2D GFM 表格支持单元格编辑、行列增删/对齐菜单、单元格内公式与脚注，末格 `Tab`/`Enter` 自动续行 |
| RaTeX 数学公式与原生 GPU 矢量 Mermaid | 已实装 | 支持行内 `$...$` 与行间 `$$...$$` 数学公式，独立行间公式自动右对齐编号 `(1)/(2)` 并兼容 `\tag{...}`，编辑期就地悬浮实时预览；Mermaid 图表原生 GPU 矢量绘制并支持缩放平移（后台线程异步化跟踪于 [#419](https://github.com/cyber-fishing/pica/issues/419)） |
| 围栏代码语法高亮与无损文档格式化 | 已实装 | 支持后台高亮与一键复制（当前内置 4 种 Tree-sitter 语言，扩展至 50+ 语言跟踪于 [#421](https://github.com/cyber-fishing/pica/issues/421)）；`Shift+Alt+F` 与 `pica format` 基于同一 CST 无损格式化，支持 Level 1 严格等价（CJK/Emoji/行内公式表宽对齐、块级空行隔离、引用/嵌套列表规范化与可选中英混排留白）与 Level 2 建设性安全修复（表格补齐、列表统一/重排、CJK 强调与嵌套围栏升阶），单块 `--block-ref` 局部增量校验，单事务可撤销 |
| 并行缓存错误扫描、Agent 规则与插件规则契约 | 已实装 | 全库诊断采用多核分片并行扫描 + `(mtime, size)` 跨次缓存 + 本地资源反向依赖表（删图/改图自动失效并精准触发 `VMD203`），编辑热路径快慢分层（结构/Lint 微秒级快通道，LaTeX/Mermaid/磁盘探测异步慢通道）；内置 22 条诊断规则（补齐嵌套围栏未升阶 `VMD007`、折叠标记未配对/错位 `VMD008`、行内公式空格粘连与全角符号 `VMD009`、标题跳级与重复锚点 `VMD105`、本机绝对路径泄露 `VMD106`），并通过 `DiagnosticRuleRegistry` 与 `plugin-contract.json`（`diagnostics.register`）向插件开放声明式规则注册 |
| 统一排版引擎、两层语法编译器与侧边栏样式工坊 | 已实装 | `DocumentStyleSheet` + `ResolvedPageRail` + `ResolvedLineRules` 统一计算行高余量、边白零抖动源行号槽（`关闭 / 静谧跟随 / 极淡常驻`，窄分屏自动退让 `>= 420pt`、缓存外挂、点击复制 `file:line`）、标题级别徽章（`标题右侧 / 合入左侧边白 / 隐藏`）与线条/边框规则；发布《核心语法覆盖清单（Covered Grammar Manifest）》、受控 `override_core` 覆写与 `.pica-lang.toml` 6 项编译期静态校验器；抽离平台无关 `TypesetDocument` 统一 IR 并提供 Pandoc JSON AST 与沙箱安全 Typst Lowering；内置确定性 Layout Margin Sniper 与 Syntax & Input Sniper 对抗式边界回归（由 `layout_audit` 与静态不变量永久守护） |
| 长文档与跳转 | 已实装 | 超过 64 个块时按可见区域排版，超过 2,048 个块时抽样估计屏外行高。支持跳到文首、末尾空行及查找结果。超过 64 KiB 的单块采用 8 KiB 预览窗口 |
| 文内查找与替换 | 已实装 | `⌘F / Ctrl+F` 可带入单行短选区。回车前进，Shift 加回车后退，Esc 返回编辑器。展开替换或按 `⌥⌘F / Ctrl+H` 可替换当前或全部结果。只读时保留查找。长文档和正则搜索在后台执行，切换笔记或改写内容后丢弃过期结果 |
| 批注与引用 | 已实装 | 工作区内按 `⇧⌘M / Ctrl+Shift+M` 添加批注，右侧「批注」按创建时间从新到旧展示，每页 20 条。点击引文回到原文。正文改动后结合前后文重新定位，无法确定位置时保留讨论。回复草稿在筛选、外部状态变化和读取失败时受保护。批注独立保存在 `.pica-comments/` |
| 脚注与独立词库小仓库（`.pica-glossary/`） | 已实装 | 支持 `[^id]`、`*[术语]: 释义` 与行内 `[[term:术语\|显示文本]]` 显式引用，支持工作区 `.pica-glossary/`（兼容 `.pica-glossary.md`）+ 可选全局词库、Aho-Corasick 2,000+ 词条毫秒级匹配、卡片内一键收录/标为已掌握/打开完整笔记、词库浏览检索面板、`pica glossary` CLI 及 Markdown/HTML/PDF 三种导出模式（`plain` / `footnotes` / `appendix`） |
| 本地历史与外部修改 | 已实装 | 打开、保存时去重保留本机快照，可查看全文、行内或左右对比，逐段或整篇还原后可撤销。发现磁盘版本变化时可比较、另存副本、重载或保留本地修改。执行前再次核实版本，避免覆盖更新的内容 |
| 可配置的输入法与大写锁定指示器（#582） | 部分实装 | 设置 → 编辑器支持显示模式（`关闭 / 切换时 / 始终`）与位置（`光标旁 / 角落`），失焦即时隐藏，`切换时` 模式约 2.5 秒自动收起；macOS/Windows OS 输入源零延迟推送待上游 `anomalyco/rune#11131` |
| 用户自定义语法规则、冲突检查器与自定义排版块（#423） | 已实装 | 支持 `.pica-syntax.toml`、`.pica-lang.toml` 六项静态检查编译器、受控 `override_core` 覆写与 Syntax Studio 内置 `:::fold` / `:::proof` 自定义及一键恢复默认 |

---

## 3. 媒体库、PDF、备份与空目录清理

| 能力 | 状态 | 说明 |
| --- | --- | --- |
| 统一分类隐藏媒体库（`.pica-assets/`） | 已实装 | 导入图片（含 SVG）/音频/视频按探测类型自动收纳至 `.pica-assets/{images,audio,video}/` 并写入 `ledger.json`（SHA-256 唯一溯源与发布 URL 映射）；文件树与目录页默认隐藏该库；支持图片宽度调整（`![alt\|width]` 与 `<img width>`） |
| 散落媒体收纳与清理 | 已实装 | 桌面先预览，默认保留原文件。CLI 使用 `pica media collect --dry-run --keep-originals` 预览保留原件的方案。改写时保留 BOM、换行、查询参数和片段。处置原件前核对引用、原件和副本。独立的 `pica media gc` 用于清理媒体库孤立项，执行前可加 `--dry-run`。详见[媒体管理](managed-assets.zh-CN.md) |
| 工作区空文件夹一键清理 | 已实装 | 文件树菜单、命令面板、「设置 → 数据统计」与 `pica clean [--dry-run]` 均可安全移除嵌套空目录（严格保护 `.git`、`.pica-*`、隐藏目录、符号链接与非空目录） |
| 独立媒体查看与内嵌音视频播放 | 已实装 | 非 Markdown UTF-8 文本复用 `Rope` 源码编辑；图片支持缩放平移查看；内嵌与独立音视频通过 Rune 跨平台播放器播放（已修复 macOS 播放时遮挡帧自唤醒卡死问题 [#417](https://github.com/cyber-fishing/pica/issues/417)） |
| 纯 Rust PDF 分屏阅读（`hayro`） | 已实装 | 支持分屏、连续滚动、缩放、页码跳转与 Markdown `[批注](file.pdf#page=3)` 联动；接入 Rune `positioned_text` 实现直接拖选复制文字跟踪于 [#421](https://github.com/cyber-fishing/pica/issues/421) |
| 嵌入式内容寻址去重备份与同步（`pica-sync`） | 已实装 | 取代旧 Git 面板，作为默认开启的官方插件呈现于「设置 → 备份与同步」；默认免加密高速备份至 `Documents/Pica Backups/<工作区名>`，支持手动与定时静默备份、历史快照还原、孤立块 GC，以及 S3 / R2 / OSS / MinIO / WebDAV 与可选端到端加密（同步配套 `pica backup` CLI） |

---

## 4. 导出、静态站点与外部同步

| 能力 | 状态 | 说明 |
| --- | --- | --- |
| 免 Pandoc 无损便携 Markdown 导出 | 已实装 | 桌面导出面板与 `pica export --to markdown --portable --assets-dir <DIR> [--split-media-by-kind] [--media-base-url <URL>] [--glossary-mode <MODE>]` 直接通过 CST 降级自定义语法、展开词库、复制引用媒体并改写路径，无需外部工具 |
| 批量笔记导出引擎与统一 `--dry-run` / `--json` | 已实装 | 零 UI 依赖的 `pica-export::batch` 与 `pica export` 批量模式支持多路径/目录递归/`--workspace --all`、`.gitignore`/`.picaignore`/草稿/标签/Glob 筛选、目录镜像与 `--flat [--collision suffix]`、`--shared-assets-dir` 跨笔记哈希去重媒体、跨笔记链接策略（`rewrite`/`plain`/`strict`）、`--jobs` 并发、`--incremental` 增量跳过、`--continue-on-error`/`--fail-fast`、输出目录安全守卫与 staging 原子发布；单篇与批量统一支持零写盘 `--dry-run` 与机器可读 `--json` |
| 多格式文档导出（HTML/PDF/DOCX/EPUB/Typst/LaTeX/PPTX 等） | 已实装 | 统一由 `pica-markdown` CST 转 Pandoc JSON AST 交给随包 Pandoc / Typst 运行时执行（不解析 Markdown）；导出完成后在屏幕中上方胶囊提示并附带「在文件管理器中显示」 |
| 静态站点构建、渲染缓存与发布范围隐藏 | 已实装 | `pica export-site` 与桌面入口生成带目录树/卡片/面包屑/暗浅色支持的静态站，共用 `.pica-cache/site-html/` 缓存，支持 `.pica-site.toml` 与 Frontmatter `draft: true` / `publish: false` 精确隐藏；样式工坊样式与字号、行高随各发布/导出路径写入站点样式表（优先于站点主题，改后需重新发布），自定义语法按规则的导出策略处理 |
| 内部 Git 站点发布与 GitHub 文档站发布 | 部分实装 | `pica publish-site`、通用发布向导与 GitHub 设备码登录均在本地裸仓库与假服务全链路验证；真机 GitHub Pages 实测持续补充中 |
| 飞书云空间原生 `.md` 与在线 Docx 双向同步 | 部分实装 | `pica-lark` 核心、Docx 转换、三方合并与桌面面板已落地，依赖真实飞书账号的环境待手工实测 |

---

## 5. 通知、统计、插件与 CLI / AI 协作

| 能力 | 状态 | 说明 |
| --- | --- | --- |
| 三层粒度通知体系与任务中心 Tab 重构（#596） | 已实装 | 屏幕中上方单槽胶囊承接瞬时完成提示；右下角仅展示长耗时进度卡与错误/警告，超过 1 项并发后台任务折叠为聚合胶囊（`live-tasks-aggregate-pill`）；独立任务中心 Tab 支持快捷筛选（`All / Agent / Export / Sync & Scan / Attention`）、安静分组与单主操作折叠行，标注执行方来源并阅后自动清理；配套 `pica plugins doctor --json` 与设置页插件健康体检 |
| 统一 Agent 审阅 UX、多 Agent 自动 CoW 合并与零残影渲染（#585 / #599） | 已实装 | 单行顶部审阅栏 + 变更清单下拉，按 `变更比例 × 块类型` 自适应 Diff（`Editorial / Compare / Clean preview`），支持 `Alt+↑/↓/↵/⌫` 流式键盘审阅、人工直接编辑接管单个 hunk、只读模式审阅与 `AutoApply` / `InlineReview` 多 Agent 三方 CoW 自动合并；单调 `stable_id`、`CoalescedIpcQueue`、LRU Diff 缓存、非阻塞 `SaveFlow` 与 `reconcile_with_disk` 异步保存竞态守卫（#609）消除残影与卡顿 |
| 字数与「设置 → 数据统计」 | 已实装 | 状态栏显示当前笔记字数与预计阅读时间，选中时显示选区和全文字数。统计页区分当前文档、近期使用和工作区存储。当前文档含未保存的编辑，工作区字数以磁盘文件为准，未能统计的条目单独提示。使用记录只保存在本机 |
| 18 个官方内置插件与运行时热启停 | 已实装 | 在「设置 → 官方插件」按场景分组管理，启停立即生效并回收对应缓存/播放器；`backup_sync`、`github` 与 `github_manager` 默认开启，其余 15 项（含「AI 发布模板与提示词」`ai_prompts`）默认关闭 |
| 将选区交给 Agent | 已实装 | 右侧「操作」可预览选区、补充指令并复制。长选区按需显示，复制前校验当前文档、版本与选区，实际复制完整内容。粘贴给哪个 Agent 由用户决定。需要直接读取实时上下文的 Agent 可参考 [Pica Skill](../skills/pica/SKILL.md) |
| `pica` CLI 控制面、校验门禁、UI 镜像与 Agent 可视化引导 | 已实装 | 顶层命令覆盖 `status / open / ui / style / doc / proposal / call / check / format / verify / search / export / export-site / publish-site / backup / media / clean / state-graph / plugins / op / skill`；支持 `pica check --live/--stdin/--block-ref/--rule/--severity/--fix/--fix-dry-run --json`、`pica format --live/--block-ref/--level 1\|2`、`pica verify` 统一门禁与 `pica doc apply --format-touched --verify` 写时守卫；后端 `pica-workbench::ui_mirror` 维护 8 大区域规范控件镜像、自动生成零漂移 [`docs/ui-action-matrix.zh-CN.md`](ui-action-matrix.zh-CN.md)、在 `layout_audit` 固化 `H7/H8/H9`（含 Fitts's Law 可达性评分）与 L6 双路线对照模拟，并通过去标识化 `TransitionTrace` 输出 80/20 路径遥测；新增 Agent 可视化引导协议 `pica ui targets --json`、`pica ui spotlight`、`pica ui act --visual --mode guide\|step\|confirm`（支持 `Esc` 随时中断并严守 `agent_read_only` 护栏）；配套单一版本强绑定 [`skills/pica/SKILL.md`](../skills/pica/SKILL.md) |
| 独立 `pica daemon` 与 Windows IPC（#420） | 部分实装 | `pica daemon`（含 HTTP v1 / SSE）、`pica watch` 与统一 `--dry-run` / `--json` 已实装；Windows 原生命名管道 IPC 传输待补齐 |
| 第三方沙箱插件生态与插件性能监控 | 已实装 | 单一真相源 `plugin-contract.json` + Codegen 防漂移；支持 Layer 0 声明式 `pica-pack.toml`/`action.toml`、纯 Rust `rune-psychoscript` 休眠态外部插件运行时（冷启动 0 VM / 非响应式 `64 KiB` 休眠队列 / 空闲自动回收）、3 原语事务桥（`__pica`/`__print`/`__guide`，单步 `Mod+Z` 原子撤销 + 异常全量回滚）、`@rune/ui` 零 VDOM 原生面板与 `saveHotState`/`loadHotState` 热重载、`DecisionCard` + `450 ms` `SettleGuard` 高危权限三态审批（拒绝 / 允许一次 / 始终允许）与 SHA-256 哈希绑定、`{{secret:name}}` 零明文泄露密钥代理、硬资源限流与 3-Strike 熔断，以及预留纯 Rust `wasmi` `PluginBackend` 挂载点与 2 个真实外部示例插件（`examples/plugins/`），详见 [#422](https://github.com/cyber-fishing/pica/issues/422)、[#502](https://github.com/cyber-fishing/pica/issues/502) |
| Markdown Artifact 发布与自定义 AI 提示词模板（#425） | 已实装 | 已支持 `pica artifact publish`（策略校验、dry-run、修订历史与 Diff）及设置页自定义 AI 提示词模板与 `pica prompt` CLI |

---

## 6. 平台、性能与发布

| 能力 | 状态 | 说明 |
| --- | --- | --- |
| [桌面发布与版本更新](desktop-release.zh-CN.md) | 已实装 | 双架构 macOS DMG、Windows MSI / ZIP、Linux DEB / tar.gz。GitHub Releases 稳定版检查、可选启动检查、按安装类型下载、后台完成提示、SHA-256 校验和确认后打开系统安装包。由用户完成安装，macOS 使用临时签名，未配置 Apple 公证或 Windows 签名 |
| 12 场景自动化 GPU 视觉与性能门禁（`pica-visual-check.py`） | 已实装 | 每次迭代自动检验深浅色极性、macOS 交通灯零重叠、零空闲重绘、零无键兄弟位移与长文档布局节点上限，覆盖分屏、统计页、批注、语法工作台和 400 行表格查找 |
| 性能与内存专项（对标 `quiet-md`、CST ≤ 4 B/char、真机内存治理） | 部分实装 | #592 已根治 ~1.5 GiB `pica-sync` 快照常驻内存膨胀（10,000 文件 × 15 快照下启动快照堆占用 `0 B`，隔离桌面冷启动 Footprint `24.7 MiB`），接入 Rune `ImageCache` GPU 预算与三层基准套件（[perf-memory-benchmark.zh-CN.md](perf-memory-benchmark.zh-CN.md)）；CST ≤ 4 B/char 与上游字体占用基线继续跟踪于 [#419](https://github.com/cyber-fishing/pica/issues/419) 与 [内存基线记录](memory-baseline.zh-CN.md) |
| 释放 Rune 深度特性（`Tracked`/`region`、PDF 选字、80 语言高亮等） | 规划中 | 详见 [#421](https://github.com/cyber-fishing/pica/issues/421) |
