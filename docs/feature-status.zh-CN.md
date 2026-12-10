# Pica 能力状态

本页回答“现在能做什么、哪些做了一半、哪些还没做”。设置页 About 中的“打开能力状态页”链接指向本文件在 `main` 分支上的版本（https://github.com/shihuaidexianyu/pica/blob/main/docs/feature-status.zh-CN.md）。

- 2026-12-10，**备份同步、统一分类媒体库与无边框审美打磨里程碑（`c1a1f57` / `94e39ce` / `4e24158` 及后续）**：移除面向用户的 Git 插件（保留网页发布内部 Git 机制与静态站点导出），将纯 Rust 内容寻址去重备份与多端三向同步引擎 `pica-sync` 注册为官方插件（`backup_sync`），启用后动态插入「设置 → 备份与同步」（支持本地目录 / S3 / R2 / OSS / MinIO / WebDAV、可选 ChaCha20-Poly1305 端到端加密、OS Keychain 密钥托管与静默定时自动后台备份，不再占用左侧 Activity Bar，同时配套 `pica backup` CLI）；统一精调顶栏标签与左侧文件树字号至 `11.5px`、全站开关替换为纯扁平哑光 `pica_switch`、重构文件夹画廊页为无边框纯明度抬升卡片与极简矢量图标；落地统一分类隐藏媒体资源库（`.pica-assets/{images,audio,video}/` + `ledger.json` SHA-256 唯一溯源与发布 URL 映射表）、无损 CST 孤立媒体检测与定期/手动一键清理、**并行无像素解码的散落媒体一键收纳改造与实时进度条**（仅头部魔数校验 + 多线程流式哈希复制 + 单次批量写 `ledger.json`，无损重写 Markdown/HTML 链接并支持已打开笔记 `Mod+Z` 撤销），以及免 Pandoc 无损 CST Markdown 便携导出。见 §1、§2、§4。
- 2026-12-10，**手感、排版与视觉打磨里程碑（`cf46bf9` / `fc1424a` / `df20c63` / `0a33613` / `266d350`）**：落地无极连续滚动（`WheelCurve::FastStart` 连续动量、`El::virtual_row_estimates` 精准高度估算、`scroll_anchor`/`scroll_margin`/`scroll_edge_fade`、零重建 GPU 顶部阅读进度发丝条与 64 KiB 超长单块安全阀）；新增源码模式与代码块左侧等宽行号、独立行间公式自动编号 `(1)/(2)`（支持 `\tag{...}`）、760px 全宽响应式图片与题注、紧凑书籍级段间距、丝绒低眩光暗色模式与 288 组 `H1`–`H6` 徽章 WCAG AA 对比度永久校验；实现选中包裹/自动配对/成对退格（含中英文成对符号、IME 冻结）与 2D 表格 `Tab`/`Enter` 连续续行流；新增面向创作者的本地历史版本时间线与三视图词/CJK 级编辑对比（行内 / 左右分栏 / 历史全文、逐段恢复与整篇恢复，100% `Mod+Z` 可撤销）。见 §1、§5、§8。
- 2026-12-10，**精雕细琢里程碑（`451bc2c` / `6cf192c` / `df36233` / `37554df`）**：新增三模态文档视图（`源码` / `实时预览` / `只读` 锁定）、`==高亮==` 全链路语法、`H1`–`H6` 静默层级徽章与永久卡片边界防溢出审计（`layout_audit` 第 11 条）；补齐多模态按原序阅读（`doc_read_multimodal` / `pica doc read --multimodal`）、实时上下文增强与结构化 CST 检索（`workspace_search_structured` / `pica doc search`）；落地无损优雅降级的脚注（`[^id]`，含 2D 表格单元格内脚注）与术语表（`*[Term]: Definition` + 工作区 `.pica-glossary.md`）悬停展开卡片及 `<abbr>` / Pandoc `DefinitionList` / 纯 CSS tooltip 导出降级。见 §1、§5、§6、§8。
- 2026-12-10，**Rune 桌面宿主转正为 `main` 唯一桌面实现**（旧 GPUI 版本归档于分支 `archive/main-gpui` / 标签 `archive-gpui-main`），完成统一 `DocumentStyleSheet` 排版引擎、语法块样式工坊（5 套非绿色预设、自定义 `#RRGGBB` HEX、TOML 导入/导出与自定义字体族）、4 万字文档 `< 4 ms` 增量打字优化（120fps 预算内）、代码块一键复制、公式编辑实时预览、URL 粘贴自动成链与 `Mod+Shift+K` 链接模板、自动化几何零重叠审计（`layout_audit`）+ 性能回归/Criterion 基准测试 + 8 场景 GPU 视觉验收，以及 `pica` CLI 控制平面（含 `pica style` 实时热重载与 `pica ui audit`）。见 §5、§6、§8。
- 2026-12-08，`feat/rune-ui-rewrite` 试验宿主与 R0 首批 UI/应用状态解耦基于 `70df1ce`（R0 固定提交；后续 Rune 检查点未开 PR）。见 §8 的 RUNEUI 行。
- 2026-12-08，导出终态通知、多窗口独立工作区与 Pica 默认 CJK 强调解析基于 `main` 的 `f8dadc85f4dd86d3a37f6c3aab63af4018be4dfa`（本地分支；issue / PR 编号待补）。见 §1“编辑与文档”及 §4“导出”。
- 2026-12-07，CJK 友好的强调 flanking 开关与 `VMD006` 诊断及 `PadEmphasisDelimiter` 修复基于 `main` 的 `90c06ee6a19c90a49a37894b8ee3e979a9b1d6aa`，见 §1“编辑与文档”。 [PR #411](https://github.com/shihuaidexianyu/pica/pull/411)
- **核对基线**　2026-12-07，超大 inline block 行内强调解析的二次遍历修复、急切投影 API 的定位与回归测试、Green CST 历史数值更正与按节点种类分解、无头核心关闭文档后的驻留分解基于 `main` 的 `90c06ee6a19c90a49a37894b8ee3e979a9b1d6aa`（未提交；PR 编号待补）。见 `core-contract.zh-CN.md` G-1、G-2、G-3、G-4、G-17、D-1
- 2026-12-04，工作台路径复测与外部修改冲突保全基于 `main` 的 `5d307cd19519929f04eba5b694a14d3feffb9780`。 [PR #392](https://github.com/shihuaidexianyu/pica/pull/392)
- 2026-12-04，工作台预览导航与官方插件管理基于 `main` 的 `7f8fa98f419f04b789d16ee52f3b7cb7f986fbb3`。 [PR #390](https://github.com/shihuaidexianyu/pica/pull/390)
- 2026-12-04，独立媒体预览插件基于 `main` 的 `f3eb7785a3f712639d8d962a46b26e30c56506fd`。 [PR #385](https://github.com/shihuaidexianyu/pica/pull/385)
- 2026-12-04，PDF 阅读器插件基于 `main` 的 `73bf5512c1b8849c97f4cb67b8f721c3829887c7`。 [PR #384](https://github.com/shihuaidexianyu/pica/pull/384)
- 2026-12-04，编辑增强插件基于 `main` 的 `2fa126430e8b2815934ee485b1a5aee2e7d4b398`。 [PR #382](https://github.com/shihuaidexianyu/pica/pull/382)
- 2026-12-04，桌面站点发布插件基于 `main` 的 `5737041b3854c3bc98fa9de6e8c74c9e67685600`。 [PR #379](https://github.com/shihuaidexianyu/pica/pull/379)
- 2026-12-04，桌面单篇文档导出插件基于 `main` 的 `aa78f61295279b49c144482b4d46dd385b3216aa`。 [PR #377](https://github.com/shihuaidexianyu/pica/pull/377)
- 2026-12-04，官方插件贡献装配基于 `main` 的 `f5c503baf4cdc40a5471478f512479c5ea32b202`。 [PR #375](https://github.com/shihuaidexianyu/pica/pull/375)
- 2026-12-04，基础编辑边界与编辑增强插件基于 `main` 的 `929af6ee65b540fa7267dc60ab5b2e10361fa779`。 [PR #373](https://github.com/shihuaidexianyu/pica/pull/373)
- 2026-12-04，随包官方插件和飞书启停基于 `main` 的 `d48adcebbb181f23cd9df61fa1b237599b7c6e55`。 [PR #370](https://github.com/shihuaidexianyu/pica/pull/370)
- 2026-12-04，macOS 退出防误触基于 `main` 的 `816311bd27e522100d36fbfe500f6dbe1152df21`。 [PR #369](https://github.com/shihuaidexianyu/pica/pull/369)
- 2026-12-04，工作区位置栏和目录往返基于 `main` 的 `718aae18b152995f4eb4ed682ddbfa9015c9fcba`。 [PR #366](https://github.com/shihuaidexianyu/pica/pull/366)
- 2026-12-04，阅读工作台与正文滚动基于 `main` 的 `263a183ad9ce2b1fa2f2229409ca996900dd1b50`。 [PR #364](https://github.com/shihuaidexianyu/pica/pull/364)
- 2026-12-03，目录浏览页的忽略规则导入与停用基于 `main` 的 `38f6b75c0b7dc6d82e628b8d173cba144bb88977`。 [PR #362](https://github.com/shihuaidexianyu/pica/pull/362)
- Live 表格操作基于 `main` 的 `ce2f6bf7e1edbe4f03621095bf1b8b12a18cdb5c`。 [PR #352](https://github.com/shihuaidexianyu/pica/pull/352)
- 工作区网站渲染缓存基于 `main` 的 `8322cef8a68d8f3e1dc880cee1f0b03b4b6a7595`。 [PR #350](https://github.com/shihuaidexianyu/pica/pull/350)
- 2026-12-01 的工作台验收基于 `main` 的 `e12ed5c`，覆盖 #283 的 13 个 UI 子项。 [PR #305](https://github.com/shihuaidexianyu/pica/pull/305) · [逐项路径、原生截图与实测](workbench-ui-acceptance.zh-CN.md)
- **维护责任**按 [开发指南的 PR 检查表](../CONTRIBUTING.md#7-pr-要求) 执行。超过一个里程碑未复核的行应重新核对。
- **状态含义**：
  - **已实装**：功能存在并有回归测试，设置页或菜单可达。
  - **部分实装**：核心路径可用，但有明确缺口，缺口写在“说明”里。
  - **未实装**：没有对应功能，通常有独立 issue。
  - **Proposed**：只有设计提案，没有代码；不代表将按提案实现。
  - **未达性能目标**：功能存在，但文档中记录的性能预算没有达到。
  - **已知缺陷**：功能存在，但有已确认、尚未修复的 bug，见对应 issue。
- 状态以合并到 `main` 的代码为准；某行写“本轮合并（feat/round4）”表示它随同一个 PR 合入。
- 区分四种“没有”：**功能不存在**（未实装）、**功能存在但桌面 UI 未接入**（见导出）、**功能存在但没有独立偏好参数**（见设置页 Editor）、**仅有提案**（Proposed）。

## 1. 编辑与文档

| 能力 | 状态 | 说明 / 链接 |
| --- | --- | --- |
| Live / Source / 只读三模态编辑、增量 CST、诊断与 QuickFix | 已实装 | M1–M4 + `6cf192c`：顶栏三段切换（`源码` / `实时预览` / `只读`）及 `pica ui projection raw|live|reading`；只读模式全程不暴露语法定界符、隐藏插入光标、拦截一切编辑/粘贴/表格与复选框修改，同时保留文本选区、复制与脚注/术语查看。见 `m1-acceptance.zh-CN.md`、`m4-acceptance.zh-CN.md` |
| `==高亮==` 语法、`H1`–`H6` 标题层级徽章与卡片边界防溢出审计 | 已实装 | `451bc2c`、`6cf192c`：Pica 方言原生解析 `==highlight==`（`DialectFlags::highlight`，CommonMark/GFM 严格模式关闭），贯通 `RunStyle::HIGHLIGHT`、`Mod+Shift+H`、样式工坊、2D 表格单元格、HTML `<mark>` 与 Pandoc `.mark` span；正文、样式预览与大纲统一展示静默 `H1`–`H6` 等宽层级徽章；`layout_audit` 第 11 条永久校验卡片与窄窗边界零溢出 |
| 无损脚注（`[^id]`）与术语表（`*[Term]: Definition`）悬停展开及导出优雅降级 | 已实装 | `37554df`、`cf46bf9`：由唯一 `pica_markdown::GlossaryIndex`（零正则）解析文档内 `*[Term]: Definition`（自动合并可选工作区根目录 `.pica-glossary.md` 并随文件监听热重载）与 `[^id]` 脚注；Live/只读模式下正文与 2D GFM 表格单元格内的脚注渲染为可点击上标胶囊，术语渲染虚下划线与微触发图标，点击弹出磨砂 `El::anchored_fit` 卡片（支持行内 Markdown 与原生 RaTeX `$math$` 及「跳转至定义 →」），文末术语定义区默认折叠为摘要卡片；导出时 HTML 生成 `<abbr class="pica-term" title="...">`，Pandoc/PDF/DOCX/Typst/站点生成 `.pica-term` span、纯 CSS 悬停提示及文末 `DefinitionList` 术语附录且移除原始定义行 |
| 源码与代码块左侧行号、行间公式自动编号、大图排版与低眩光暗色模式 | 已实装 | `df20c63`、`cf46bf9`：源码模式按 `Rope::offset_to_point` 渲染左侧等宽行号沟槽，Live/只读代码块同步提供行号沟槽（围栏行以静默标记区分）；独立行间公式块自动右对齐顺序编号 `(1)/(2)/(3)` 并兼容显式 `\tag{...}`；本地图片放宽至 760×640 响应式全宽卡片并附带 `alt` 题注；折叠段落间单空行断层实现紧凑书籍级段距；暗色模式调整为丝绒炭灰与低眩光珍珠墨色（~9.3:1 对比度），全 288 组 `H1`–`H6` 徽章组合通过 WCAG AA >= 4.5:1 自动测试 |
| 智能成对输入、选区包裹、成对退格与 2D 表格连续流 | 已实装 | `0a33613`：选中文本按 `*` / `` ` `` / `$` / `=` / `_` / `~` 及中英文括号引号书名号自动成对包裹并保持内文选中；无选区自动配对、跳过已有闭合符与空配对一键退格（`don't` 与 ` ``` ` 围栏不误触发，IME 组合期自动冻结）；2D 表格末格 `Tab` 自动追加新行并聚焦首列，`Enter` 顺行下移/末行非空续行/末行全空优雅退出 |
| 底部状态栏实时字数统计与「设置 → 数据统计」面板 | 已实装 | 状态栏右侧显示当前文档的 CJK + 英文混合字数与预计阅读时间（选中文本时自动切换为 `已选 / 总字数`），点击直达「设置 → 数据统计」；纯本地离线记录累计使用时长、每日打开频率（含近 7 天柱状图）与累计处理行数/字数（`usage_stats.json`），后台线程异步扫描工作区 Markdown 总行数/万字规模/阅读时长、图片/视频/音频/PDF 媒体计数与体积，以及含 `.git` 拆分的仓库工作区总大小 |
| 本地历史版本时间线与三视图编辑差异（行内 / 分栏 / 全文） | 已实装 | `266d350`：打开与保存文档时自动去重记录本地历史快照（工作区 `.pica-cache/history/`，上限 40 份/文件）并支持手动记录快照；文档位置栏「历史」按钮打开时间线抽屉，提供行内词/CJK 级追踪差异、左右分栏对比与历史全文三种视图，支持逐段「恢复此段」与整篇「恢复此版本」，还原前自动留存备份且 100% 经 `DocumentSession` 事务支持 `Mod+Z` 撤销 |
| 中文文本旁的强调（`这是**内容（括号）**后面`） | 已实装（Pica 默认开启；无独立偏好参数） | `DialectFlags::cjk_friendly_emphasis` 实现 markdown-cjk-friendly 修订；`pica()` 与 `WorkspaceConfig::default()` 默认开启，`commonmark()` / `gfm()` 保持严格 flanking，调用方仍可通过 `WorkspaceConfig.dialect` 按工作区关闭。编辑器、CLI/MCP 与站点导出使用同一方言，生成普通 Emphasis / Strong / Strikethrough CST，Live 折叠、样式和 Pandoc AST 不需要第二套解析器。严格模式下 `VMD006` 诊断被拦住的分隔符，`PadEmphasisDelimiter` 加一个空格，并重新验证行内读法与实际源码 clean-restart 验证跨度的块结构；单个动作最多 64 个插入点，超限降级为仅诊断。官方 CommonMark 652 例、参考实现快照、工作区默认/严格覆盖及桌面导出均有回归（#411 后续，基于 main `f8dadc8`）。 |
| 公式预览、表格操作、Markdown 检查与修复插件 | 已实装 | #380。在「设置 → 官方插件」分别启停。停用公式时显示源文本。基础表格可继续编辑，结构菜单按需启用。停用检查会关闭问题页并取消在途桌面检查。 |
| Live 水平分割线 | 已实装 | `---` / `***` / `___`（含 CommonMark 允许的空格形式）在非编辑时由同一 `ThematicBreak` CST 折叠并直绘为横线，光标/选区触碰时恢复源码；保留 LF/CRLF 与坐标映射。Setext 标题、frontmatter、表格分隔行不受影响；DisplayMap reveal 和真实画布布局均有回归 |
| 最多 4 个编辑 Pane、拖放文件/标签到任意 Pane | 已实装 | `ffd3428` |
| 快速打开（cmd-p）、Activity bar 入口、标签页数字键切换 | 已实装 | `01c8bc8`、#136；Quick Open 也可从 Activity footer 打开 |
| 命令面板（Cmd/Ctrl+Shift+P） | 已实装 | #138；View 菜单与快捷键均可打开，与文件 Quick Open 使用独立视图和数据源，只枚举 ActionRegistry。首批包含 Export、Insert Media、Settings、Source/Live；显示 icon、当前默认键位、enabled 和不可用原因，支持模糊/CJK 搜索、session-local 最近命令、键盘/鼠标、取消与焦点恢复。执行前重新校验准确分屏/标签目标，Export 在后台开始时冻结 revision；IME 组合期不会误确认。English/zh-CN、Light/Dark 与 520px 窄窗口有真实渲染回归；用户可在设置页“键盘快捷键”改键（#139），面板显示实际生效的快捷键 |
| 用户自定义快捷键 | 已实装 | #139；设置页“键盘快捷键”按 ActionRegistry 中 `rebindable` 的命令逐行列出：点击“更改”后捕获下一次按键（Esc 取消，裸字母、仅修饰键与无效语法被拒绝并说明原因），支持移除与逐项/全部恢复默认。存于用户配置目录 `keybindings.toml`（与 `settings.toml` 同目录，非工作区；`version = 1`，`[bindings]` 以稳定 ID 映射 GPUI chord，空字符串表示无快捷键），原子写入，损坏/不支持版本的文件加载为默认值、列出原因并在下次保存前备份为 `.bak`，未知 ID、无效 chord、冲突条目被忽略并在设置页逐条报告，绝不崩溃。冲突按 chord 前缀与 key context 重叠检测：与其他可改键命令冲突时必须明确点“替换”（对方变为无快捷键），与内置固定快捷键（编辑器、PDF、文件树、Quick Open 等）冲突一律拒绝并指名。改键即时在所有窗口、菜单与命令面板生效，无需重启；其他库注册的按键在重建 keymap 时保留。固定的 Editor/PDF/Files 动作仍在兼容表，尚不可改键 |
| 文件树单击预览、保留标签和窗口偏好 | 已实装 | #357；每窗格一个预览，双击、Enter 或编辑保留。单击选中和单击直接打开可在文件设置切换。 |
| 多窗口与独立工作区 | 部分实装 | File → New Window 与命令面板打开真实工作台窗口；相同规范根复用 `WorkspaceModel` 和文档会话，互不包含的不同根各自持有工作区。Unix 单实例 IPC 打开已有根或其中的文件时路由到对应窗口，打开允许的新根时创建独立窗口。祖先/后代或别名根明确拒绝，避免产生两份文档会话；跨根共享文档绑定、非 Unix 次实例路由和完整多窗口布局恢复尚未实装。同根辅助窗口暂停会话写入，主窗口关闭后的写入所有权转移也未实装（基于 main `f8dadc8` 的后续）。 |
| Mac 触控板滚动和目录图片手势 | 已实装，待真机验收 | #357；滚动按手势起点路由。适应窗口时横滑切图，捏合后平移。 |
| 前进/后退历史、重新打开已关闭标签、文件树跟随当前文件 | 已实装 | `cb40a2b` |
| 完整菜单栏、编辑器缩放、最近文件 | 已实装 | `8228f85`、#125；macOS 使用原生应用菜单，Linux / Windows 在每个 `WindowRoot` 内渲染同一 GPUI 菜单数据，无需系统全局菜单即可发现 Export、Insert Media、Recents 等命令。Recents 与语言切换同步刷新窗口菜单，空 Recents 的 Clear 项禁用；菜单支持键盘导航并在关闭后恢复原焦点，中英文与深浅色真实渲染覆盖展开和 disabled 状态 |
| 文件树拖放、键盘导航与 Finder 文件导入（拖入编辑器为插入链接 / 导入图片） | 已实装 | `b4f70fe`、`62c499e` |
| 工作台入口、分屏、搜索、审阅、状态、比较恢复、菜单及设置 | 草稿 PR #305 | 同名路径、零命中继续搜索、随编辑移动的审阅返回位、只读版本比较和保留草稿的设置预览均可从工作台操作。Linux 实测与待验平台见 [验收记录](workbench-ui-acceptance.zh-CN.md)。 |
| 工作区问题与 Agent 审阅入口 | 已实装（官方插件） | #355、#386。启用对应插件后右下角显示工作区问题和 Agent 审阅按钮，有内容时显示数目，点击打开或激活已有标签页。问题数采用最近的工作区扫描结果（#357）。 |
| macOS 退出防误触 | 已实装（#367） | 两秒内按两次 `Cmd+Q` 启动退出。第一次显示提示，按住产生的重复按键不计数。菜单退出和快捷键都沿用未保存检查。 |
| 工作区位置栏和目录往返 | 已实装（#365） | 侧栏工作区按钮打开目录页。文件标签和目录页共享可操作的祖先路径，深层目录可从菜单访问。画廊与列表默认单击进入临时预览，编辑自动保留。可通过位置栏返回原目录并保留浏览位置。 |
| 从临时预览、目录或搜索返回并查看文档保存状态 | 已实装（#388、#391） | 文档位置栏可返回当前窗格的原标签、目录选择或正文搜索结果。保存失败可重试。收起磁盘冲突提示后，位置栏仍可打开比较并另存副本，原文件保留外部修改。 |
| 阅读工作台与无极连续滚动 | 已实装（#363、`fc1424a`） | 浅色和深色的文件树、正文舞台与标签采用低眩光表面与柔和选中态；`WheelCurve::FastStart` 连续滚轮动量、`El::virtual_row_estimates` 虚拟高度估算、`scroll_anchor`/`scroll_margin`/`scroll_edge_fade`、底部 240px 打字机留白与零重建 GPU 顶部阅读进度发丝条，大纲/搜索/脚注跳转均平滑居中定位；启用减少动效时滚轮直接移动 |
| 工作区文件夹的画廊与列表 | 已实装 | 点击侧栏目录名称进入主窗格，画廊与列表两种视图共享目录和选中项，可按名称或修改时间排序。画廊卡片采用纯色阶无边框卡片与矢量图标，自动优先提取目录内 `README.md`/`index.md` 或笔记开头摘要（异步读取前 8 KiB，保留至多三行精简摘录并去重重复标题）。目录页按工作区根目录的 `.picaignore` 筛选，默认隐藏规则文件与 `.pica-assets`，可用 `@include .gitignore` / `@disable` 定制，两种视图与目录计数共用同一规则。浏览位置与视图偏好保留到当前窗口关闭。 |
| 重新打开工作区时恢复 Pane、标签和位置 | 已实装 | `471b5af` |
| 自动保存：关闭（Off）/ 停顿后（After delay）/ 切换焦点时（On focus change） | 已实装 | 设置页 Files；磁盘上已被外部修改的文件不会被覆盖；本轮合并（feat/round4） |
| 结构化持久通知与通知中心 | 已实装 | #124；保存、冲突、磁盘检查、恢复与监听通知按文档和类型共存，相同错误去重，过期保存结果不会清除新错误。`Cmd/Ctrl+Shift+N` 或点击状态栏摘要打开详情，键盘可复制完整路径和错误、打开关联文档、逐条关闭；窄窗口摘要省略，不挤掉诊断与光标位置 |
| 表格单元格编辑、行列操作 | 已实装 | #86、#351、#401、#403。Live 模式选中单元格后，省略号按钮贴在表格上沿外侧。光标换行或换列时，按钮仍在原处，操作目标随选中的单元格更新。边角滚出视口时，入口和关联菜单随之收起。长表也可右键可见单元格或按 Shift+F10 打开操作。菜单支持插入、删除行列和设置对齐，悬停或键盘切换时预览操作位置。 |
| Mermaid 图表异步渲染 | 已实装（官方插件） | #87、#372；停用后可编辑围栏中的原文。 |
| 外部文件变更监听与文件树刷新 | 已实装（issue 仍开放） | `759f6c3`；#89 验收已逐条核对：外部创建/改名/删除经原生事件刷新文件树与编辑器（`tests/file_watch.rs`、`tests/watch.rs`），自身保存无回声，脏文档外部修改只报冲突不覆盖，事件风暴与监听失败的降级路径为 headless 单元测试；监听生命周期随 `WorkspaceSession` 析构的回收尚无直接断言。按路径的增量刷新属 #132，未在本 issue 内 |
| Live 模式 fenced code block 语法高亮 | 已实装 | #98，PR #203；Live 与 Source 共用同一 fence 高亮缓存 |
| Markdown Format Document | 已实装 | #100，PR #203；`pica_editor::format`：基于同一棵 CST 的整文档格式化，一个事务一次 Undo，菜单「编辑 → 格式化文档」与 `Shift+Alt+F`（命令面板亦可）。#355 增加 Markdown 窗格标题栏「格式化」按钮，作用于所在窗格的当前标签。首版规则：行尾空白（保留 hard break）、块间多余空行折叠为一行、ATX 标题与列表标记/任务复选框后单空格、规整管道表格的单元格与分隔行按显示宽度对齐；不重编号、不改动 quote 标记与列表缩进，代码/数学/HTML/frontmatter/行内代码/链接目标/引用定义字节不变。每个提案先在副本上重解析并比对结构指纹，不一致即丢弃（含二分回退）；幂等与 Pandoc AST 等价由属性测试覆盖。`pica format` 复用相同规则，支持标准输出预览、`--check` 检查差异和 `--write` 原子写回。未提供保存时自动格式化、范围格式化或嵌入语言格式化 |
| Live Frontmatter 元数据卡片与 Draft 切换 | 已实装 | `feat/frontmatter-metadata-island`；合法闭合的 YAML/TOML 文件头在文档顶部显示紧凑字段卡片，可直接切换标准 `draft` 字段，命令面板提供“切换 Draft”，无文件头时创建最小 YAML 块。草稿修改经共享 `Rope` / CST / `Transaction`，一次 Undo、分屏同步且不自动保存，保留注释、其他字段格式与 CRLF/LF；Source 始终显示原文，格式错误或未闭合时回退源码，含义不明确或无法安全保留式编辑时拒绝修改。普通字段最多显示 5 个，其余字段和任意键值仍在 Source 编辑；卡片不是通用 YAML 表单，也不提供折叠。发布提示不绕过 `.pica-site.toml` 的文件/文件夹隐藏规则 |
| 音频 / 视频嵌入与本地播放器 | 部分实装 | #101；仅 macOS（AVFoundation）可实际播放，Windows / Linux 显示占位。F6 / Shift+F6 循环聚焦可见播放器，Space 播放/暂停，方向键调整进度/音量，M 静音，Escape 返回正文；控件通过合成无障碍节点暴露名称、角色、数值与操作，尚未做原生读屏人工验收 |
| 统一分类媒体资源库（`.pica-assets/{images,audio,video}/`）、SHA-256 唯一溯源、既有目录一键收纳、CST 孤立清理与自定义目录导出 | 已实装 | 默认将导入的图片（含 SVG）/音频/视频按探测类型分别收纳到隐藏的 `.pica-assets/{images,audio,video}/`，文件树与目录浏览器默认隐藏该库使笔记目录只剩纯净笔记；`.pica-assets/ledger.json` 记录唯一 `sha256:<64-hex>` 溯源信息（来源通道、原文件名、首次插入笔记、尺寸）及可选发布链接映射表（`public_urls`）；打开已有分散媒体的旧目录时，后台无损 CST 扫描检测外部散落图片/SVG/音频/视频及纯媒体旧目录（如 `assets/`、`images/`、`*.assets/`），呈现可关闭顶部提示条与「设置 → 数据统计」收纳卡片（含阶段进度条，命令面板 `media.collect` / `pica media collect`），用户确认后并行流式去重入库、无损重写 Markdown 与 HTML 链接（保留 CRLF/BOM，已打开笔记经 `DocumentSession` 事务支持 `Mod+Z` 撤销），批量将原文件与旧媒体目录内未引用残留移入回收站并自动清理 `.DS_Store` 等系统元文件，使原 `assets/` 目录彻底消失；`scan_media_vault` / `gc_media_vault` 支持启动 24h 宽限期自动清理与一键手动清理孤立媒体；导出正常 Markdown 时可通过桌面导出面板或 `pica export --to markdown --portable --assets-dir <DIR> [--split-media-by-kind] [--media-base-url <URL>]` 将引用媒体复制到指定目录并无损改写链接（免 Pandoc） |
| 嵌入式内容寻址本地备份与多端同步（`pica-sync`，官方内置默认启用） | 已实装 | 取代旧 Git 面板（网页发布内部 Git 能力保留）；作为官方内置能力 `backup_sync` 默认开启并直接呈现在「设置 → 备份与同步」，默认免加密高速内容寻址去重备份至系统文档目录（macOS/Linux/Windows `Documents/Pica Backups/<工作区名>`），开箱即用支持一键手动「立即备份」、按需开启定时静默后台备份（`15 分钟 / 30 分钟 / 1 小时 / 2 小时`，默认 `1 小时`）、历史快照一键恢复与孤立块 GC，亦可随时切换自定义本地目录、S3/R2/OSS/MinIO 或 WebDAV，桌面设置页与 `pica backup` CLI 全打通 |
| 工作区空文件夹一键清理（`pica clean` + 桌面三入口） | 已实装 | 自底向上扫描并安全移除工作区内的空文件夹（支持任意深度的嵌套空目录链及仅含 `.DS_Store` / `Thumbs.db` / `desktop.ini` / `._*` 系统元文件的目录），严格保护 `.git`、`.pica-*`、所有隐藏点目录、`node_modules`/`target`、符号链接目录及非空目录；支持从文件树右上角 `…` 菜单、命令面板 `workspace.clean_empty_folders`、「设置 → 数据统计」空文件夹清理卡片以及 CLI `pica clean [--dry-run] [--format json]` 一键触发，清理后自动刷新文件树、目录页（若当前位于已清理的空目录则自动回到最近父目录）与统计数据 |

## 2. 图片与资源

在「设置 → 官方插件 → 媒体预览」启用独立图片和音视频标签页。新安装默认关闭，升级保留已可用的预览功能。停用后回收图片和播放器。见 #383。

| 能力 | 状态 | 说明 / 链接 |
| --- | --- | --- |
| 本地图片显示（有界解码、按文件版本缓存） | 已实装 | |
| 独立普通文本、音频/视频与不支持资源页 | 部分实装（`feat/media-resource-opening`，待真机验收） | 非 Markdown 合法 UTF-8 复用 `DocumentSession` / `Rope`，强制 RawSource，禁用 Markdown 结构动作并支持 Find/Save/Save As；音频/视频按内容分类为 pane-local 只读资源，图片和二进制显示稳定不支持页，媒体失败不回退源码。文件树、Quick Open、普通链接、IPC、拖放、split、历史、最近关闭和 session v2 共用资源路由；双向外部类型变化、pending 上限/超时、旧请求隔离与多 pane 生命周期有 FakeBackend 回归。当前共享单资源 `PlayerStore`，正式 `PlayerController` 提取尚未完成；真实 AVFoundation、原生读屏、性能与 release 体积未验收 |
| 粘贴 / 拖入 / 选择图片、音频、视频并落盘到媒体资源目录、插入相对引用 | 已实装（工作区范围） | #102；目录由设置页 Files 的“媒体资源目录”决定（键仍为 `files.asset_directory`）。按内容探测（`pica-media`）分类；音视频流式哈希与复制，上限图片 64 MiB / 音频 512 MiB / 视频 4 GiB；后台执行、大文件显示进度、关闭标签即取消，失败或取消不留半截文件；同字节去重。资源重命名更新引用、缺失/类型不符走 VMD203（#88 的引用更新部分）。插入位置由会话内跟踪的选区（`DocumentSession::track`）在导入期间随编辑、撤销、重做移动；输入法组合期间延后插入；整篇文本被替换时拒绝并提示（资源已保存）。大文件导入有“取消”按钮；取消时已保存完成的文件仍会插入其引用。异常退出遗留的 `.pica-import-*.tmp` / `.pica-export-*` 暂存会在下次导入/导出时清理；#125 增加 `Cmd/Ctrl+Shift+I` 编辑器快捷键，与 Edit → Insert Image or Media 使用同一 action，IME composition 期间不打开选择器；#138 命令面板复用同一注册 action 并有真实 picker/导入回归 |
| 复制为 `text/plain` + `text/html`、粘贴 HTML 还原 Markdown | 已实装 | `873efab` |
| 远程图片默认加载、隐私开关、磁盘缓存 | 未实装 | 目前只有本地图片管线 |
| 带资源目录的便携导出（Portable directory） | 已实装 | #102；导出面板的“便携文件夹”开关，仅 HTML / Markdown / LaTeX / Typst。正文 + `assets/pica-<hash>.<ext>`，在 Pandoc JSON AST 上改写 URL，同内容只复制一份；拒绝缺失、越出工作区根目录的目标；输出文件夹已存在且非空时拒绝（请换名，不合并）；暂存目录 + 原子重命名，失败/取消不留残余。PDF / DOCX / EPUB / ODT / PPTX / RTF 仍是单文件，不产生 sidecar。真实 Pandoc 3.14 已验收 HTML / Markdown / DOCX / EPUB（PDF 因无 PDF 引擎未验证），降级矩阵见 ADR 0004 §2.7.1 |

## 3. PDF

启用「设置 → 官方插件 → PDF 阅读器」可在桌面打开 PDF。新安装默认关闭，升级保留既有的 PDF 阅读功能。停用后关闭 PDF 标签并释放页面缓存，文档导出插件可独立输出 PDF。见 #381。

| 能力 | 状态 | 说明 / 链接 |
| --- | --- | --- |
| PDF 与 Markdown 分屏、连续滚动、页码链接 `file.pdf#page=N` | 已实装 | ADR 0003 |
| 缩放、横向滚动、滚动条、页码跳转 | 已实装 | `552811f` |
| PDF 文本选择、复制与搜索 | 已实装 | `b11bf1b` |
| 点击 PDF 内部链接 | 已实装 | 本轮合并（feat/round4）；内部目标直接跳转，http / https / mailto 经白名单交给系统 |
| 特定工作区中 PDF 不出现在文件树 | 未复现，仍开放 | #99：嵌套目录、运行中新增/移动/删除、大写 `.PDF`、CJK/emoji/空格名、符号链接、嵌套 `.gitignore` 否定规则的回归测试均通过；现象最可能来自 `.gitignore`/`.git/info/exclude` 规则（按设计隐藏），需向提问者确认其规则 |

## 4. 导出

| 能力 | 状态 | 说明 / 链接 |
| --- | --- | --- |
| CLI 导出（`pica export`）与 MCP 导出工具 | 已实装 | CST → Pandoc JSON AST → 随包 `pandoc --from=json`（PDF 再经随包 Typst），见 `m3-acceptance.zh-CN.md` 与 ADR 0006；CLI 的 `--pandoc` / `--pdf-engine` 已删除，运行时相对 `pica` 可执行文件解析 |
| 桌面 Export 面板与随包运行时状态 | 已实装（运行时安装包仅 macOS 有） | #376，启用「设置 → 官方插件 → 文档导出」可打开面板。新安装默认停用，旧设置升级时保留导出。停用会收起面板，通过任务中心请求取消当前转换。站点导出、网站发布、CLI 和 MCP 使用各自的入口。#336 将随包 Pandoc / Typst 版本、健康状态和重新检查移到「设置 → 导出」。运行时不可用时，导出面板提供打开该设置的按钮。PDF 两阶段（Pandoc → Typst，仅随包 Noto Sans SC 与 Typst 内置字体，禁用系统字体）；随包字体没有 emoji，含 emoji 的文档导出 PDF 时面板警告，emoji 显示为空框。导出成功、失败与取消会在原窗口各发送一次终态 toast；成功通知与任务中心历史都保留「在文件管理器中显示」，后台关闭面板后仍能收到结果（#336 后续，基于 main `f8dadc8`）。见 ADR 0006 |
| 多位置导出入口与准确文档绑定 | 已实装 | #110；File 菜单、Markdown pane 可见 Export 图标（18px glyph / 32×32 target，中英文 tooltip/可访问名称）、pane“⋯”、Markdown 标签及文件树右键菜单、快捷键均复用同一面板。标签绑定被点击的 pane/标签，文件树可打开未加载文件并复用已打开文档的未保存 revision；PDF、Settings、非 Markdown 不提供误导性的直接入口，溢出菜单保留原因说明。默认快捷键为 `Cmd/Ctrl+Shift+E`，因为 `Cmd/Ctrl+E` 已用于行内代码。#137 起，上述入口的标题、图标、默认键位、目标与 enabled/visible 状态由统一 ActionRegistry 解析；#138 增加命令面板入口，并在执行前重新 resolve 当前文档、保留后台开始时冻结 revision 的契约；用户可在「键盘快捷键」改键（#139），关闭再启用插件后仍沿用该键位 |
| 桌面站点发布插件 | 已实装 | #378。在「设置 → 官方插件 → 站点发布」启停桌面站点导出、本地预览、Git 和 GitHub 文档站发布。新安装默认关闭，升级保留站点入口、发布目标和发布范围。停用时请求取消站点任务，增量缓存保留。独立 CLI 沿用原入口。 |
| 静态站点导出（`pica export-site`、文件树右键“导出为网站…”） | 部分实装 | #140；`pica-export::site`：每个 Markdown 经 CST → Pandoc JSON AST → 随包 Pandoc HTML writer，另生成 `index.html`（按文件夹树）、`404.html`、`sitemap.xml`（需 `--base-url`）、`.nojekyll`、`.pica-site` 标记。相对 Markdown 链接按 AST `Link` 节点改写为对应 `.html`，锚点沿用 Pica heading slug 并报告缺失锚点；图片/音视频/被链接文件复用便携资源暂存（`assets/pica-<hash>.*`，越界、隐藏、过大者不复制，只报告）。所有链接相对，子路径部署（GitHub 项目页）无需改写；`--base-url` 只用于 sitemap 与 404 页。输出目录必须不存在、为空或带 `.pica-site` 标记（标记逐一列出生成的文件，夹带其他文件或 `.git` 即拒绝且不删任何东西），工作区本身、其父目录与工作区内部目录一律拒绝；被链接文件只复制文件树列出的（遵守 `.gitignore`），其余只报告；暂存目录 + 重命名，取消/失败/`--strict` 不留残余；两次导出字节一致。`--dry-run` 预览文件清单。#228：每页都是"侧边栏文件夹树 + 面包屑 + 正文 + 上一篇/下一篇"；根目录和每个文件夹各有一个卡片页（文件夹卡片：背板、三张叠纸、磨砂前板；笔记卡片：一张纸），预览来自同一份 AST；根目录另写 `site.json`；脚注在框架内；浅色/深色/窄屏都已用真实 Pandoc 人工检查。缺口：Pica 解析器没有 wiki-link 语法，故无 wiki-link 映射；桌面入口为“选文件夹 → 后台 dry run → 确认对话（页面/资源数、断链与略过的资源、是否替换旧导出）→ 可取消的后台导出 → toast”，没有 baseURL 输入（CLI 有）；真实 Pandoc 验收测试为 `#[ignore]`，本地未运行（无随包运行时）。见 `static-site-export.zh-CN.md` |
| 工作区网站渲染缓存 | 已实装 | #349；桌面和 CLI 导出与发布共用 `.pica-cache/site-html/`，通过本机可信摘要校验缓存，输入变化按页重新转换。预演仅读取内容，缓存按磁盘预算清理。见 `static-site-export.zh-CN.md` §7 |
| 站点发布范围：隐藏文档（`publish: false` / `draft: true`、`.pica-site.toml`） | 已实装 | #231；`pica-workspace::SiteVisibility` 解析 `hidden = ["路径", "文件夹/"]`，与 front matter 标记任一命中即不发布；隐藏页先于 `PageMap` 过滤，不出现在 HTML、侧边栏、卡片、`sitemap.xml`、`site.json`，指向它的链接变为文字并报告“指向未发布的文档”，独有资源不复制；`.pica-site.toml` 损坏或格式不认识时导出与发布拒绝，不会当作全部可见；写入走原子替换，不碰文档与撤销栈。文件树右键“在网站中隐藏/显示”、行内眼睛划线标记与悬停说明、命令面板“在网站中隐藏/显示当前文档”；导出与 GitHub 文档站预览显示“N 篇不会发布”和“管理…”勾选树（写回配置并刷新预览），有删除时确认框置顶醒目显示；CLI `--dry-run` 列出隐藏页。判定宁可不发布：条目不带 `/` 也能隐藏文件夹，路径按 NFC（macOS/Windows 另忽略大小写）匹配，front matter 键名不分大小写、值不明确或读不出来时隐藏该页并报告，找不到对应文件的条目逐条警告；被隐藏文件夹/文件里的图片、附件与原始 HTML 图片同样不复制；改名/移动会同步改写条目；写配置保留注释并检测并发修改；GitHub 发布推送前核对发布范围指纹。已发布后被隐藏的页面仍留在分支 git 历史里。缺口：勾选树一次性列出全部 Markdown，未做分页；未对真实 GitHub 与 Pages 做验收 |
| 发布静态站点到 GitHub Pages / 通用 Git 远端（`pica publish-site` 与桌面「发布网站…」） | 部分实装 | #142；`pica-git::Publisher`：私有克隆暂存站点（`gh-pages` 或指定分支的 `/docs`），一次发布一个确定信息的提交，先显示远端/分支/新增·修改·删除再要求确认，默认仅 fast-forward，`--replace-history` 为带租约的强推（默认关）；不删除非 Pica 文件（分支内 `.pica-published` 清单），拒绝带凭据的 URL，认证交给 SSH agent/凭据助手，错误提示“在终端里用 git 登录”；不触碰工作区仓库的 HEAD/索引/工作树。推送命令跟随设置页 Git 分类（#222）：默认 `git push`；选 `git send-pack` 时先按 git 规则算出真实地址，HTTPS 等它够不着的传输在 fetch 之前被拒，不退回 `git push`。测试只用本地裸仓库。#211 接入文件树、命令面板、Git 面板和导出完成通知，桌面端依次预览本地内容、查看远端差异和确认推送。成功后记入工作区发布状态（`.pica-publish/state.json`，旧版 `.pica-publish.toml` 迁入一次），设置页“清除”与发布面板“移除”都会忘记该目标。通用发布的桌面路径以本地裸仓库验证。见 `static-site-export.zh-CN.md` §6 |
| GitHub 账号登录（设备码）、账号菜单与 Git 凭据 | 已实装 | #216；活动栏底部账号按钮，设备码对话框可复制、取消，过期可重试；账号菜单可退出并打开 GitHub 授权管理页。令牌存系统凭据库，不可用时仅存内存并提示重启后需重新登录。拉取或推送遇到凭据提示且未登录时，Git 面板的错误栏提供“用 GitHub 登录”按钮。未在真机 GitHub 上验收；测试全部使用本地假服务 |
| 从工作区创建 GitHub 仓库（Git 面板、账号菜单、命令面板） | 已实装 | #216；名称默认取文件夹名，GitHub 不接受的字符连成一个 `-`（如“笔记 🙂”只剩空名时为 `pica-notes`），默认公开并提示“推送的所有内容都将公开”。工作区不是仓库时先 `git init -b main`；远端只设置 `origin`，不自动提交或推送，之后仍由 Git 面板确认。未在真实 GitHub 上验收 |
| 发布适配层与发布面板（`pica-publish`） | 部分实装 | #212 第二期；见 ADR 0010。`PublishTarget` 接口、目标注册表、schema 生成的设置表单、`.pica-publish/state.json`（目标配置、上次结果、笔记↔远端 ID 映射，原子写入、不导出）、`CredentialStore`（仅内存实现）；Git 远端与 GitHub 文档站为首批适配器，Git 远端行为与安全属性不变。桌面活动栏“发布”面板列出目标、上次结果/时间/网址并提供发布、预览；文件菜单、命令面板、Git 面板进入同一向导（目标 → 设置 → 预览 → 确认）。缺口：GitHub 文档站仍走引导流程（`plan/publish` 未迁入）；无钥匙串实现与密钥输入；无单篇发布；未接入其他目标（Hugo/Hexo、静态托管、博客与文档平台、主题包、插件）；改名不会自动更新映射；向导与面板有 GPUI 测试（schema 表单、离线预览、引导目标、面板读取与损坏提示、伪造状态不预选替换历史、移除目标）；取消发布暂不提供，未在真实远端与桌面上手动验收 |
| 把工作区发布为 GitHub 文档站（文件树右键、账号菜单、命令面板） | 部分实装 | #216；使用 `<login>/docs`（不存在则创建为公开仓库），在私有临时目录构建站点，基址 `https://<owner>.github.io/docs/<文件夹>/`；先计划再确认（页面与资源、断链、新增/修改/删除、地址），确认后推送 `gh-pages` 分支的 `<文件夹>/`，最后开启 Pages。未登录时先弹出登录框，成功后继续。每一步都可取消，确认前取消会删除临时构建。#228：发布时重新生成 `/docs/` 根目录的总览页（每个站点一张卡片），根目录文件用 `.pica-root` 清单记录归属，用户自己的根文件不覆盖、只提示；Pages 地址接受自定义域名和 `http`，开启 Pages 收到 409 时改为读取现有设置。缺口：未对真实 GitHub 与 Pages 做端到端验收；Pages 已从其他分支发布时只报告、不修改（`pica-github` 没有修改来源的接口）；仓库地址是 HTTPS，设置页 Git 选 `git send-pack` 时，除非用户配置把 `https://github.com/` 改写成 SSH，否则在构建站点与创建仓库之前被拒（#222）。见 `static-site-export.zh-CN.md` §7 |
| 设置页中的 Pandoc 路径 | 已移除 | #200 取代 #109；`export.pandoc_path` 随设置 schema v7 删除，旧文件仍可加载（其余字段保留，旧路径不进入任何进程参数）。#336 在「设置 → 导出」提供随包运行时健康检查 |

## 5. 设置

编辑器行为及对照见 [Pica 交互偏好](editor-preferences.zh-CN.md)。

| 设置 | 状态 | 说明 |
| --- | --- | --- |
| General：界面语言 | 已实装 | 点击保存后对所有窗口生效 |
| Appearance：浅色 / 深色 / 跟随系统与非绿色强调色板 | 已实装 | 草稿即时预览，保存后保留，取消回滚；内置 6 套非绿色强调色板（默认 Indigo） |
| 主题辅助文字可访问对比度 | 已实装 | #126；普通尺寸的信息性辅助文字在 Light / Dark 的 paper、raised、sunken 及 hover、selected、disabled 等合成表面上达到 WCAG 4.5:1；placeholder、tooltip、搜索详情、设置说明与 disabled 标签使用可读 token，装饰线使用独立 token，并有中英文真实离屏渲染回归测试 |
| 图标尺寸与点击热区层级 | 已实装 | #136；inline 为 14px glyph / 24px target，普通工具栏为 18 / 32，Activity 为 20 / 36；文件树仍保持 24px 行高，Activity 栏保持 44px 宽。图标按钮具备 tooltip、可访问名称、键盘焦点环和稳定的 disabled/loading 热区，并覆盖 1× / 1.25× / 2× DPI、中英文、深浅色、长标签与窄窗口渲染 |
| Typography & 语法块样式工坊：字号、行高、间距、字体族、5 套预设、自定义 `#RRGGBB` 与 TOML 导入导出 | 已实装 | 所有行内/块级语法样式通过统一 `DocumentStyleSheet` 排版引擎计算行高安全余量与盒模型间距，由自动化几何审计（`layout_audit`）保障深浅色零重叠；支持 `settings.toml` 持久化、剪贴板 TOML 导出/导入，以及 `pica style` CLI 实时热重载；缩放快捷键直接修改并保存正文字号 |
| 多窗口设置草稿、冲突提示与预览所有权 | 已实装 | #123；各窗口独立合并非冲突的已提交字段，同字段冲突保留本地未保存值并显示提示；Cancel / Esc 仅回滚本窗口拥有的预览 |
| Files：自动保存、媒体资源目录 | 已实装 | 保存后生效；目录相对工作区根目录，作用于粘贴、拖入和“插入图片或音视频”之后添加的图片/音频/视频，不移动已有媒体；便携导出使用自己的 `assets` 文件夹 |
| Files：文件忽略规则 | 部分实装（Files 工具栏眼睛开关） | #213；可显示/隐藏 Git 忽略项，按工作区 session 原子持久化，空标签 session 也可恢复；仅影响交互式目录列举，默认文档清单、Quick Open、搜索、索引、导出和 MCP 继续应用 Git 忽略规则。显式点击本地链接或打开独立文件可打开被 Git 忽略的 Markdown、PDF 和媒体。隐藏规则及路径沙箱继续生效，重新隐藏不关闭文档；工具栏按钮支持键盘与 pressed 状态。尚无可编辑 `.gitignore` 规则的设置页 |
| Git：推送命令（`git push` / `git send-pack`） | 已实装 | #222；`settings.toml` 的 `[git] push_command`，默认 `push`。选 `git send-pack` 后 Pica 的每一次推送都避开 `git push`（SSH、`git://` 与本地远端走 `git send-pack`，HTTP(S) 远端经 `git remote-https` / `git remote-http` 底层 helper 推送，不运行 pre-push hook），统一覆盖 Git 面板、`pica publish-site` 与 GitHub 文档站，保存后立即生效且不退回 `git push`；FTP 或第三方 remote helper 在计划阶段被拒。macOS GUI 启动时若进程未设代理环境变量会自动继承系统代理（`scutil --proxy`）；Git 面板在非仓库目录提供「初始化 Git 仓库」入口 |
| Editor：默认 Markdown 视图 | 已实装 | 保存后新标签可选 `实时预览` / `源码` / `只读` 三种模式（`6cf192c`），已打开标签和新分屏的当前模式不变；恢复会话读取各标签记住的模式。 |
| Editor：默认视图与编辑增强 | 已实装 | 编辑器设置选择默认 Markdown 视图。格式化、代码高亮和 Mermaid 在「官方插件」单独启停（#372）。 |
| Agent 偏好设置 | 未实装（偏好为空） | Agent 审阅与实时编辑标注功能本身可用；多角色审阅设置见 #79 |
| MCP 偏好设置 | 已实装 | 设置页提供 Live 启停、三级写权限、工作区/CLI/平台状态、已初始化连接数、待审数、最近 Agent 活动与连接错误，以及 Live/Headless stdio 配置复制；保存后立即作用于当前桌面。注册 Author 与 Reviewer、查看指纹、更换或吊销凭证，并单独启用 AI 审批。审批结果显示在 Review Center。Headless 进程独立 |
| Export：Pandoc 可执行路径 | 已移除 | #200；只使用随包 Pandoc / Typst，不可由用户覆盖，不读取 `PANDOC`、`PATH` 或用户目录 |
| 侧栏宽度 / 折叠状态 | 已实装（无独立设置页） | 随拖动自动持久化 |
| About：版本、平台、本页入口、手动更新检查 | 已实装 | 版本与平台取自当前构建；检查仅在后台读取固定 GitHub stable release 元数据，不自动下载；本地测试覆盖离线降级与安全发布页 |

## 6. AI / MCP

| 能力 | 状态 | 说明 / 链接 |
| --- | --- | --- |
| `pica` CLI 本地 Unix IPC 控制平面、多模态按原序阅读与结构化检索 | 已实装 | `pica status/open/ui/doc/proposal/style/call` + `df36233`：桌面运行时优先通过本用户 Unix Socket（`pica-ipc`）直连在线 `Rope` 与无损 CST，离线时文档命令自动回退无头 CST 模式；新增 `doc_read_multimodal`（`pica doc read --multimodal [--embed-images]`）严格按 UTF-8 原文顺序返回 `[text, image, math, table]` 片段（支持 Markdown 图片与 HTML `<img>`、纯 Rust 头部探测尺寸/MIME 与工作区沙箱校验），`editor_get_context` 实时附带标题面包屑、邻近块、邻近媒体与行内待审变更，`workspace_search_structured`（`pica doc search`）返回每条命中的 `heading_path`、`section_slug`、`block_kind` 与同节配图；另提供 `pica style` 实时热重载、`pica ui audit` 与文档内联 Keep/Undo 审阅带（Plan A），配套 `skills/pica/SKILL.md` |
| Headless 与 Live-Attached MCP、`expected_revision` 乐观锁、审阅模式 | 已实装 | `mcp-server.zh-CN.md` |
| MCP 客户端配置入口与实时编辑标注 | 已实装（#78 本轮范围） | 设置页提供 Live 配置、真实连接/待审/活动状态；实际 Agent 提交携带真实 client 与 UTF-8 编辑范围，所有已打开 Pane 显示可随后续编辑/历史操作映射的瞬态标记，过期、断开和视图释放会清理；Ready hunk 可打开准确 client/path/range，Stale 不导航。提案的发起连接可轮询状态、当前 revision 对比与保存结果，已用 Claude Code 验证 Live 握手。普通用户编辑不产生 Agent 活动，保存失败明确提示且提交仍可 Undo。覆盖连续事务、多文档/多 Pane、CJK/emoji、noop/stale/reject、Headless、保存失败与清理回归。持续 Agent 光标/presence、逐 token 写入不属于本功能；多角色审批、签发和吊销、人工接管以及 Agent 审批后的事务反馈由 #79 落地。用户指南见 `mcp-client.zh-CN.md` |
| 多角色审批协议 | 部分实装 | #79、PR #203；已有有界提案历史、只读 `proposal_get` 与 `mcp-review-roles.zh-CN.md`。Reviewer 凭据/角色绑定、`proposal_review`、禁止 self-review、审批策略、设置 UI、历史持久化与审计尚未完成 |
| 第三方插件生态（声明式扩展包、Wasm 插件与 SDK、块/面板渲染器、插件市场） | 设计中 | #157、#182、`plugin-system.zh-CN.md`；分层路线 A→B→C→D |

## 7. 外部同步

| 能力 | 状态 | 说明 / 链接 |
| --- | --- | --- |
| 飞书在线文档（Docx / 知识库）导入、同步与推送 | 部分实装（核心与桌面界面完成，待真实账户验收） | #325、`lark-sync.zh-CN.md` 第 12 节；`pica-lark::docx` 通过 `pica-markdown` CST 定位图片、代码与 HTML，保留导出转义，媒体下载有大小/数量上限且在下载中途拦截；覆盖前的风险清单 fail closed（含图片、附件、引用数据、未知标签），写入锁定 `--revision-id`、写后核对最新 revision 并以飞书渲染作 Base；冲突逐块选择并保留恢复副本；只上传工作区内可见的媒体文件。桌面有导入、链接已有文档（一次性选择）、查看差异、状态栏同步状态、逐块冲突审阅、推送确认、从笔记新建（选择我的空间/文档库/文件夹或知识库节点）与解除链接，走命令面板和文件树。真实账户需手动验收的步骤见第 12.5 节 |
| 官方插件 | 已实装（#371、#386） | 「设置 → 官方插件」按功能管理编辑增强、导出和发布、PDF、独立媒体预览、笔记媒体、Git、GitHub、飞书、Live MCP、Agent 审阅和工作区工具。新配置默认关闭，旧配置沿用已启用能力和现有快捷键。全部关闭后仍可打开、实时编辑、查找、撤销和保存 Markdown。 |
| 官方插件管理 | 已实装（#389） | 「设置 → 官方插件」按使用场景分组，显示各插件的用途及使用位置，支持按命令和设置搜索及筛选已启用插件。专属配置在插件下展开。 |
| 飞书云空间原生 `.md` 手动双向同步 | 部分实装（同步核心与桌面连接检查） | #183、`lark-sync.zh-CN.md`；`pica-lark` 提供固定 CLI argv/stdin/env/cwd、结构化 envelope、可验证 history→fetch→history 快照、写后直接版本链检查、三方合并、条件替换的私有 Base/恢复存储和单事务 Rope 集成。启用飞书同步后可在官方插件设置中检查 CLI 版本和当前账号，其他验收见 #183。没有可验证账户身份时高层写入 fail closed，普通测试不访问真实账户 |

## 8. 平台、性能与发布

状态栏任务中心显示搜索、检查、批量修复、反向链接索引、Git 操作、大文件打开、导出、发布和导入等后台工作。任务中心的取消请求传到执行端，工作真正退出后才标记为已取消。任务中心先展示活动任务，再列出最近结果。导入使用执行层提供的字节进度和批次顺序，取消复制保留已入库文件。发布预览等待确认期间保留任务身份。失败原因在列表中可见，详细错误和警告可以展开并复制。历史限当前工作区、最近 24 条。任务中心核对基于 `main` 的 `c07b300`。 [PR #311](https://github.com/shihuaidexianyu/pica/pull/311)

发布进度包含真实构建页数、当前步骤与耗时。GitHub 文档站的任务历史保留中断现场，推送成功后可单独重新检查 Pages。通用 Git 发布向导显示进行中的步骤，执行期间使用「取消任务」主动中止。见 `static-site-export.zh-CN.md`。 [Issue #312](https://github.com/shihuaidexianyu/pica/issues/312)

| 能力 | 状态 | 说明 / 链接 |
| --- | --- | --- |
| RUNEUI 桌面宿主（`pica-rune-ui` / `pica-desktop`） | 已实装（`main` 唯一桌面宿主） | ADR 0012；已完成 R0–R4 全部能力并替代旧 GPUI 宿主（归档于 `archive/main-gpui` / `archive-gpui-main`），覆盖全部 17 个官方插件、统一 `DocumentStyleSheet` 排版引擎、语法块样式工坊（5 套非绿色预设、自定义 HEX、TOML 导入导出、自定义字体族）、Live 富元素（Frontmatter、Callout、任务复选框、表格/大纲/编辑期实时 RaTeX 公式预览、原生 GPU 矢量 `rune-mermaid`、Tree-sitter 代码高亮与一键复制、交互式 2D 表格、本地媒体）、大文档 `El::virtual_rows` 虚拟化与 4 万字 `< 4 ms` 增量打字优化、文件夹 `El::virtual_grid`、PDF/音视频资源查看器、非阻塞保存/自动保存/恢复/会话持久化、多工作区与 `pica` CLI Unix IPC 控制平面、Git/GitHub/发布/导出/飞书与中英文 i18n 全量校验。正文真相仍唯一留在 `Rope` + `pica-markdown` CST + `DocumentSession`。内置自动化几何零重叠审计（`layout_audit`）、无头性能回归测试（`perf_tests`）、Criterion `layout_and_render` 基准测试与 8 场景 GPU 视觉验收（`scripts/rune-visual-check.py`）。三平台真机系统 IME、真实外部导出/GitHub/飞书账号与签名公证仍待对应环境手工验收 |
| macOS 打包（DMG） | 已实装 | `scripts/package-macos.sh` |
| macOS Finder 文件/目录“打开方式”与文档/媒体关联 | 部分实装（待 macOS 真机验收） | #229；`.md` / `.markdown` 使用 `net.daringfireball.markdown`，普通文本使用 `public.plain-text` / `public.utf8-plain-text`，音频/视频使用 `public.audio` / `public.movie`，目录使用独立 `public.folder`；文本/Markdown/目录为 `Editor`，音视频为 `Viewer`，全部 `Alternate`，不自行更改默认应用。LaunchServices `file://` 事件在 GPUI `run` 前排队，冷/热启动均复用父目录工作区、统一资源路由、活动文件标签和 dirty guard；批量事件按顺序处理，非法/非本地 URL 显示错误。plist 模板有跨平台测试，实际 app/DMG 由 `plutil` 校验；Finder 候选、默认应用、TCC 允许/拒绝、NFC/NFD、多选和真实媒体播放仍须真机验收。不含独立 Finder Sync / Quick Action，也未宣称 Sandbox/App Store 兼容 |
| Linux tar.gz / Windows 便携 zip、CI 矩阵 | 部分实装（待三平台 CI 验收） | #90；脚本、桌面入口、图标、安装/卸载与 SHA-256 已落地，CI 会解包并运行 CLI；当前 Linux 开发机未执行完整发布构建，Windows/macOS 实机安装、文件关联、签名与公证仍未验收 |
| 用户主动更新检查与新版本提示 | 已实装（真实 GitHub 响应未验收） | #90；`pica-release` 固定 HTTPS endpoint、5 秒超时、64 KiB 上限、stable SemVer 与 URL 白名单；本地 fake transport/UI 测试通过，不自动下载或执行更新 |
| 首屏 `<100 ms` | 未达性能目标 | `m4-acceptance.zh-CN.md` §5、§6 |
| 全部离屏行 lazy shaping | 未达性能目标 | `m4-acceptance.zh-CN.md` §2；目前只完成可见行 paint 虚拟化 |
| 全链路内存基线、CST 根遍历与派生缓存常驻 | 未达性能目标 | #129；已有独立进程 RSS/VmHWM/Green 基线、精确引用依赖失效、byte-weighted LRU 与根 `children_iter()`，但富 Markdown Green 仍远高于 4 B/source-byte（10 MiB 当前 7.718，见 `core-contract.zh-CN.md` §5.3）。2026-12-07 按节点种类分解（§5.4）：开销集中在每个顶层块的固定成本（索引每块 64.7 字节、节点自身 48 字节），不在 token 表示；三个优化方向的上限合计只到 4.813，仍高于 4，记为 G-17 待单独决策。GPUI 数据来自固定测试字体栈，不是生产 GPU/font-stack 验收。实测与剩余项见 `memory-baseline.zh-CN.md` |
| 连续编辑同一超大 inline block | 未达性能目标（桌面已加 64 KiB 安全阀） | `core-contract.zh-CN.md` G-1；2026-12-07 修复了 `pica-markdown` 行内强调解析在“链接 + 强调”组合上的二次遍历：2.4 MB 单块 32 次编辑 58.2 s → 8.22 s，桌面路径单次按键 1,791 ms → 约 228 ms（另加 reparse 约 33 ms）。`fc1424a` 已在 Rune UI 侧新增 64 KiB 超长单块快速源码安全阀（渲染 8 KiB 有界视窗且完整保留无损 `Rope`），避免极端大块拖垮帧率；核心单块重解析离 1 ms 预算仍差两个数量级 |

## 更新本页的步骤

1. 在对应表格里改状态，并在“说明”里写 commit 或 issue；
2. 按开发指南更新页首的核对基线和日期。
3. 状态改为“已实装”前，确认有回归测试且功能在 `main` 上可达；
4. 同步检查设置页 `locales/ui.yml` 中 `settings.state_*`、`settings.planned_*` 是否仍然属实。编译进程序的文案不写“开发中”这类会过期的措辞。
