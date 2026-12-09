# Rune 重写：暂停时的恢复清单

## 检查点与范围

- 工作树：`/home/hw/pica-rune-ui`，分支 `feat/rune-ui-rewrite`。
- 最后一个已验收、已推送的公开检查点：`bcccdde feat(rune-ui): add per-window find and replace`。
- 当前提交是用户要求停止 agent 后保存的 **WIP 本地检查点**。未经过真实原生窗口验收，不表示 GPUI 功能对等，也不替代 `bcccdde` 作为恢复基线。
- `/home/hw/pica` 的原始 GPUI 验收修改保持不动；本检查点不包含它们。
- 未修改 Rune 固定 revision、上游 checkout、全局 `rust-version`，未创建 PR。

## 本次已接入、待最终验证的工作

1. `commands.rs`：封闭命令注册表、CJK 查询、每窗口 palette、Source/Live、保存、Undo/Redo、关闭标签、新窗口和 Find。主窗口与 shared window 均安装 `on_key_capture`；Linux/Windows 的 Rune `Key::Command` 可以同时带 `cmd` 和 `ctrl`，不可按 macOS 规则拒绝。
2. `editor_motion.rs` + `input.rs`：grapheme、word、Home/End、logical-row Up/Down、document-edge motion 与 Shift selection。每窗口 `VerticalGoal` 保持短行跨越的目标列。**Up/Down 仍是 logical row，不是真实 visual wrapped row**；精确 pointer hit-testing 仍未实现。
3. `WindowHost::command_effect`：新窗口共享同一 workspace；Find 按真实 window key 打开；WorkspaceSearch 打开该窗口的搜索 section（见下文"已接入候选模块"），不再提示未实现。
4. palette 的 Quit 走 `request_workspace_quit`，先检查全工作区 dirty；不直接绕过 guard。真实 X11 palette/Quit 尚未验收。

## 已接入的候选模块

- `e03475c feat(rune-ui): integrate workspace search and outline into the sidebar`（本地提交，未推送）：`workspace_search.rs` + 新 `search_host.rs`。每窗口 `SearchHost` 经 `rune::task::spawn` worker 跑快照任务，`AppSpec::setup` 的 waker 唤醒 UI，`AppSpec::poll` / `SharedWindowSpec::poll` 每帧 drain 并按 window key 路由；过期当前 generation 结果自动重调度，被取代的 generation 静默丢弃，陈旧字节偏移永不落到新文本。palette WorkspaceSearch 打开该窗口搜索 section 并聚焦查询框；Escape 经 preview walk 关闭；大纲 section 常驻并随活动文档路径/修订自动重建（每次修订变化都会在 worker 上重建整个 workspace index——已知成本，去抖未实现）；跳转经 `OpenRequest` → `open_search_target` 打开文档并选中捕获的 UTF-8 区间，区间因后续编辑失效时退化为仅打开。测试：host 层 5 个（线程化、陈旧重调度、空白查询、大纲跟踪、Refresh 强制重建）+ runtime 层 4 个（palette 开面板/点击命中跳转/大纲跳转/ESC/多窗口隔离），共 142 passed。**未做真实原生窗口验收**，paint/focus/scroll 行为未在真实窗口确认。

- `40e6126 feat(rune-ui): integrate settings page with shared preview and applied theme`（本地提交，未推送）：`settings.rs` + 新 `settings_host.rs` + `pica-settings` 依赖（边界 allowlist 已加）。`WorkbenchState` 持一个 `SharedSettings`（生产读用户配置，测试用 in-memory session，测试不碰平台配置）；每窗口 `SettingsPanel` 以 Rune window key 为 owner，Drop 只取消本窗口 preview，另一窗口 preview 不受影响。palette 的 Settings 命令打开页面，页面替换文档区；Escape 经 preview walk 关闭并聚焦编辑器，**关闭页面不等于 Cancel：preview 继续生效**，只有 Cancel 或窗口 Drop 才释放。所有 workbench surface 经 `settings_host::applied_theme` 取主题（find 面板改为宿主供主题；search/outline palette 用 `resolved_dark` 解析偏好），主题/typography preview 立刻全应用 repaint；文档块/叶间距跟随 applied typography（paragraph/leaf spacing）。Save 经 pica-settings 原子写盘，Cancel 释放 preview；第二窗口打开同一页面时看到共享 preview 并显示 owner 提示。测试：runtime 层 3 个（palette 开页/ESC 关页且 preview 保留/主题 preview repaint+Cancel+Save 落盘到临时 TOML 并复读校验/多窗口共享 preview 与 owner 提示），共 154 passed。**未做真实原生窗口验收**。已知语义要点：ESC/Close 保留 draft 与 preview；Rune fill 有 paint-track 过渡，断言需 `frame + settle_all + frame` 等待终值。

## 未集成的候选模块

以下文件仅为 agent 留下的模块源码，**未在 `lib.rs` 启用，不能视为产品功能已交付**：

- `export.rs` / `export_host.rs`：导出任务模型和部分宿主；缺 crate 集成验证、真实产品调度和真实 Pandoc/Typst 验收。fake runtime 的结果不能当作实际导出成功。
- `islands.rs`：表格/本地图片的候选实现；缺真实正文接线、waker/异步生命周期和真实 crate 验证。math/Mermaid 仍不支持，不远程抓图。

这些文件没有独立提交，也没有在功能状态中标记为已实装。恢复后先决定哪些保留，再逐个以真实 crate 测试验收；不要同时接入所有模块。

## 已观察到的行为与未覆盖风险

- palette 的 CJK 查询 + Enter 执行 Live projection 已通过真实 Rune runtime 测试。
- palette 关闭后有 exiting overlay；测试需要等待 Rune exit transitions，但状态关闭不等同于 native pointer 已验收。
- 未覆盖完整 Enter/IME 焦点竞争、真实系统快捷键、真实窗口 Quit、visual-row geometry、长文档虚拟化、性能、三平台 IME。
- **WIP 遗留的三个失败测试已由 `ccbab23` 修复**：motion 新测试改为直接检查 UTF-8 selection（原期望值与任何连贯语义都不一致），modifier-chords 旧断言按新 motion 行为更新，palette Quit 断言 headless 可观察的 `shell_request == Some(Shell::Quit)` 与渲染的关闭提示；未删除或放宽断言。当前 `cargo test --locked -p pica-rune-ui -p pica-workbench` = 142 passed / 2 ignored（含 search_host 与 workspace_search 的全部测试），严格 Clippy `-D warnings` 通过。
- `cargo fmt --all -- --check` 通过，`scripts/check-boundaries.sh` 通过（21 crates）。没有运行完整 `./scripts/check.sh`；上述 focused checks 不代表全 workspace 通过。
- 未做任何原生导出、真实远端、网络或真实账号测试。

## 范围决策（2026-12-09 用户确认）

**明确不做**：MCP/Agent review、Git/GitHub/publish/Lark（整条集成链）。
**做 A 组（日常自用检查点）**，其余推迟：export 接线按需再做（CLI `pica export` 已可用）；math/Mermaid、长文档虚拟化、任意目录多工作区、打包、三平台验收、完整 i18n、可配置键位、PDF/media、交互表格编辑器全部后置。原则：**先跑起来，再说优化**——每项只交付最小可用语义，优化项明确列出不做的部分。

## A 组工作计划：做什么与从 main 借什么

### A1 精确 pointer hit-testing（1–2 会话，A2/A3 的前置）—— **已交付 `6dcb814`**

- **做什么**：文档区 pointer 事件 → 单击放光标（单击=折叠 selection 到点击点）、基础拖选（down 记 anchor、move 更新 head）。不做：双击选词、三击选段、链接点击、checkbox 切换（都是优化项）。
- **从 main 借**：Rune 自带真实布局 API——`Tx::text_offset_at`（窗口点 → keyed text 元素的 UTF-8 偏移）、`Tx::element_at`/pick stack；满足 ADR 0012 #9"禁止按假设字宽伪造偏移"。`pica-editor` 的 DisplayMap display↔buffer 坐标映射和 PaneState selection 模型（anchor/head）已在 rune-ui 使用，直接复用。GPUI `editor/pointer.rs` 的 `block_at` 语义（块命中+内联命中）仅作概念参考，实现不可替代 Rune 布局。
- **注意**：leaf 需以稳定 key 参与命中（现有 `block_key` 是块级；需要叶子级 key 或块内偏移映射）；`text_offset_at` 基于上一呈现帧，编辑后首帧的命中要验证新鲜度。
- **交付记录**：新 `pointer.rs` 按叶子 key（`leaf-{start}-{end}-{index}` 编码 buffer 区间）解析命中叶子，`elements_at` → `text_offset_at` 两级 pick read（落在物理输入后两帧内），经渲染同款 DisplayMap（同 projection policy、同 reveal 集）映到 BufferOffset；press 折叠 selection 并聚焦编辑器，pressing 时 move 经 `extend` 从 anchor 扩展（反向拖选保持 anchor/head 方向）；每次 press 先清 anchor，空白纸张/块间隙拖选不会扩展陈旧 selection；IME 组合中 preedit 进入呈现文本故命中跳过至提交。已知限制：移出编辑器列的跟踪停止（保留最后界内点）、拖选不出窗口外自动滚动、双击/三击/链接/checkbox 未做、命中可有一帧陈旧。测试 3 个 runtime（UTF-8 边界点击+聚焦、正反向拖选、空白 no-op），共 118 passed。

### A2 visual-row motion（0.5–1 会话，依赖 A1）—— **已交付 `05ac5c5`**

- **做什么**：Up/Down 按 Rune wrap layout 的视觉行移动（现在仍是 logical row）。不做：Home/End 的视觉行版本、VerticalGoal 精化。
- **从 main 借**：~~Rune `Tx::text_line(key, byte)`~~ → **设计修正**：`text_line` 经 `n.input` 只对 TextEdit 文本域返回几何（ADR 0012 禁止用作正文），语义 `text` 元素拿不到。实际机制：渲染器把 caret 画成叶子文本里的带 key inline box（`editor-caret`），`Tx::read_layout` 读其窗口矩形即得 caret 实测位置（byte→position 的桥），`Tx::text_offset_at` 在目标行探目标列字节（point→byte），经渲染同款 DisplayMap 落回 BufferOffset；goal 是 window-x 坐标（比例字体也保真列）。叶子行高经 caret 矩形高度（InlineBox 高=叶子字体行高）取得；`editor_motion.rs` 的 `VerticalGoal` 保留给逻辑行回退。main 的 GPUI 实现不借（它用自己的 HeightSumTree 几何）。
- **交付记录**：`visual_key_motion` 在 `input.rs` 路由前拦截无修饰 Up/Down；prepare 同步快照 caret 叶子几何（与渲染器同规则：边界归后叶、仅文末边界归前叶）并记忆 goal（stale 以 head 判定）；`read_layout` 批量读 caret/叶子/邻叶矩形（一帧），`text_offset_at` 探目标行（第二帧），落地重查 revision 与按键时 head（stale read 丢弃不覆盖更新输入）；跨叶探针走邻叶矩形边缘行，空邻叶取其唯一字节，无邻叶则到文档首尾（与逻辑路径一致）；Shift 从 anchor 扩展；IME 组合取消后认领；多 caret 与尾部 caret 回退逻辑行；Rune 文本域聚焦时让键。顺带修正 caret 元素高度从固定 source 行高改为叶子字体行高（标题行测量才正确）。测试 4 个 runtime（换行单行 Down 不跳文档尾+Up 回原位、跨段往返保 goal 列、shift 扩展不编辑、CJK/emoji/CRLF 边界），并给 input.rs 的既有 motion 测试补异步落地等待（async 语义落地共 161 passed）。

### A3 跨块 pointer 拖选（0.5–1 会话，依赖 A1）—— **已随 A1 交付（`6dcb814`）**

- **做什么**：拖选跨 leaf/block 时 anchor 固定、head 跟随 text_offset_at 的连续 selection。不做：按词扩选。
- **从 main 借**：`pica-editor` SelectionSet/primary selection 模型已在。
- **交付记录**：A1 的命中链直接落在文档级 buffer offset（leaf key 编码的 buffer 区间 + DisplayMap 反查），跨 leaf/块拖选天然成立，A1 测试含正反向拖选。

### A4 islands 只读：本地图片 + 表格呈现（1–2 会话，独立）

- **做什么**：把候选 `islands.rs`（1553 行，已是只读设计）接进正文渲染：`document_islands` 的 Table 叶子 → accessible table 元素（row/columnheader/cell roles、GFM 对齐），独立图片段落 → ImageEmbed；`IslandStore` 经 workspace sandbox 解析本地路径（`MediaFiles::resolve`）、`rune::task::spawn` 读 bounded 字节、Rune `ImageCache` 解码缩放、revision+generation 过期丢弃、`MAX_DECODED_BYTES` 驱逐。Raw Source 投影显示源码，caret/IME 揭示分隔符时保持源码。不做：交互表格编辑、math/Mermaid、远程抓图（设计明确拒绝）、缩略图/缓存调优。
- **从 main 借**：`pica-editor` 的 `present_block`/`TableView` 呈现（候选已用，inline markup 隐藏规则与 GPUI grid 一致）；候选用 Rune ImageCache 解码，**不需要** pica-media（不新增边界）。依赖边界：只新增对 pica-editor 已允许的路径，无新 crate。
- **接线模板**：与 search_host 相同——IslandStore 挂 WindowState、AppSpec::setup 装 waker、poll drain。

### A5 session 恢复（0.5 会话，独立）

- **做什么（最小）**：每 workspace 一个 session 文件，存打开的标签列表 + 活动标签；启动时恢复。不做：各标签的 caret/scroll/zoom、多窗口布局（都是优化项）。
- **从 main 借**：`pica-ui/src/shell/session_restore.rs`（430 行）的概念与持久化语义——关闭时和标签变化去抖后写盘、崩溃只丢少量、`MAX_RESTORED_TABS` 上限、restore 期间不写回；实现绑 GPUI `Context` 不可直接搬，格式可简化重写。

### A6 X11 原生验收（0.5 会话，最后）

- **做什么**：排开窗口跑 /tmp 已有验收脚本，记录结果到本文件；暴露的问题单列修复（工作量另算，预估 M 风险）。参考 `scripts/ui_acceptance.sh`（GPUI 版）。

### 合计与顺序

A1 → A2 → A3 →（A4、A5 独立可并行）→ A6。约 **4–7 个会话**。**进度（2026-12-09）**：A1（`6dcb814`）、A2（`05ac5c5`）已交付并推送，A3 随 A1 成立；剩余 A4、A5、A6 约 **1.5–3 个会话**。每个会话沿用已验证的纪律：一次一项、真实 crate 测试、严格 clippy、fmt、边界检查、单独提交、更新本文件另提交。

## 恢复顺序

1. 阅读当前 WIP 提交和本文件；先运行 `cargo test --locked -p pica-rune-ui -p pica-workbench` 与严格 Clippy。
2. 确认 palette Quit、motion 与多窗口回归；需要时运行 `/tmp` 中已有的 X11 验收脚本，但不要覆盖原始工作树。
3. 每次只接一个候选模块，先确认依赖边界和真实 crate 测试，再单独提交；不要仅因源码文件存在就宣称完成。
4. 恢复多窗口原生验收、文档和 feature-status 后，才形成新的已验收公开检查点；推送需要重新获得用户授权，不自动创建 PR。
5. 后续仍未迁移：长文档虚拟化、math/Mermaid、完整 islands（A4 只做只读表格+本地图片）、Git/GitHub/publish/Lark、PDF/media、MCP/Agent review、任意目录多工作区、恢复（A5 只做标签列表）、打包、完整 i18n/可配置键位与三平台验收。
