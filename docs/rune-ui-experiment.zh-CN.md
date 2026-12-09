# RUNEUI 试验：先解耦应用核心，再重写 UI 宿主

状态：**Experimental / R0–R4 全功能对等已在 `feat/rune-ui-full-parity` 完成并进入自动化回归验证（未合入 `main`）**。R0 固定于 `70df1ce`，R1 只读切片固定于 `72c14e6`，R2 首个可编辑切片固定于 `ee1c967`，路径导航与同工作区共享窗口固定于 `4287f1a`，多窗口生命周期与 dirty-close 加固固定于 `e9a6986`，每窗口查找/替换固定于 `bcccdde`，随后在 `feat/rune-ui-full-parity` 完成 R3/R4 全套工作台壳层、全部 17 个官方插件能力与 Rune 原生特性重构。本文不表示 Rune 已替换正式 GPUI 桌面运行时，也不改变当前 `main` 上 GPUI 产品的能力状态。

## 目标

建立一个可运行的 Rune 桌面试验宿主，同时让现有 GPUI 宿主与后续 Rune 宿主共享同一套应用逻辑。迁移不得以复制产品规则、降低编辑正确性或引入第二正文真相为代价。

## 非目标

- 不用 Rune `TextEdit` 的 `String`、history 或 display map 替代 `Rope`、`UndoHistory`、`DocumentSession` 和 `DisplayMap`。
- 不使用 `rune-kit::Markdown` 或任何第二 Markdown parser。
- 不在第一个里程碑重写全部 9.6 万行 UI 源码，也不宣称一次提交完成整体迁移。
- 不因为 Rune 支持移动端或 Web，就默认系统 Git、随包 Pandoc/Typst、Live MCP 和本地文件工作区可以直接迁移到这些平台。

## 目标边界

```text
平台输入 / IME / 菜单 / 指针              Agent / MCP / 文件与外部任务
             │                                      │
             ▼                                      ▼
┌──────────────────────────┐             ┌────────────────────┐
│ UI 宿主                   │             │ 领域服务            │
│ pica-ui (GPUI)            │             │ buffer/editor/...   │
│ pica-rune-ui (Rune)       │             │ workspace/mcp/...   │
│ 事件适配、executor、绘制   │             └─────────┬──────────┘
└────────────┬─────────────┘                       │
             │ 同步状态转换 / 显式副作用请求          │
             ▼                                      ▼
┌───────────────────────────────────────────────────────────┐
│ pica-workbench                                            │
│ 标签、窗格、导航、审阅、任务等应用状态与用例；无 UI 框架   │
└───────────────────────────────────────────────────────────┘
```

详细所有权和验收规则见 [ADR 0011](adr/0011-headless-workbench.zh-CN.md)。`pica-workbench` 是应用层，不替代既有领域 crate。

## 里程碑

### R0 · 应用核心解耦

1. 新增无 GPUI/Rune 的 `pica-workbench`。
2. 首批迁移 `TabStrip`、Agent `ReviewSession` / `ReviewError`、导航 `History` / `ClosedStack` 与任务 `Registry`，现有 GPUI 宿主真实消费迁移后的实现。
3. 保留必要的临时 re-export，单元与集成行为不变。任务进度中的宿主操作和阶段状态使用泛型 payload，不把 GPUI 任务类型反向带入核心。
4. 后续按同一模式迁移窗格拓扑、工作区用例和设置草稿；只有旧宿主已经切换调用方才关闭对应任务。

### R1 · 独立 Rune 宿主垂直切片

1. Rune 固定到经过审查的 revision。试验宿主位于独立 Git 分支的 Cargo workspace，直接验证上游 `[patch.crates-io]` 与现有 GPUI 依赖图能否共存；不得把未验证的 patch 合回正式分支。
2. 复用 `pica-workbench` 与真实工作区/文档会话，做一个可 headless 驱动的窗口、标签和只读正文切片。
3. 验证基本窗口构建、标签事件、真实正文和 headless 测试。后台任务、完整 ActionRegistry 和主题映射仍属后续工作。Rune `TextInput` 只可用于短文本 chrome。
4. R1 通过后才进入 R2 编辑器适配；每次上游升级必须同步全部 pin 并复跑两个宿主和边界检查。

### R2 · Rune 原生编辑器

1. 以 `Runtime<S>`、`view(&S, &mut Cx<S>)`、带稳定 key 的语义块元素树组织编辑器。`ViewportProjection` 与 `present_block` 提供 CST 派生内容，Rune 负责 reconciliation、布局、焦点、滚动和绘制；不迁移 GPUI 单画布、`BlockLayoutCache`、Entity 通知或 executor。
2. 首个可运行切片优先打通真实文档的键盘编辑、grapheme caret/selection、undo/redo、原子保存和 dirty 关闭保护。展示模型是只读派生数据，不是第二份正文。允许先投影全部块，但必须明确标为未虚拟化，不能宣称长文档性能达标。
3. 普通字符走 `Key::Text`，组合输入走 `ime_cursor + App::on_ime`；preedit 只作瞬态呈现，Commit 才生成 Pica `Transaction`，组合期冻结结构命令。指针命中必须来自真实文本布局，禁止按假定字宽伪造 BufferOffset。
4. 视觉与交互按 Rune 原生方式重新设计，不复刻 GPUI 组件结构或做 `ShellTheme` 翻译。先验证元素树主链路；只有实测证明高层元素不足时，才评估局部 `Compositor`，不得默认依赖私有渲染内部或长期 fork。
5. `HeightSumTree` / `ScrollAnchor` 所表达的稳定滚动目标不变，但不要求沿用 GPUI 的具体高度缓存和坐标实现。虚拟化、完整 Live 编辑、异步 islands 与三平台真实 IME 仍需单独验收。

### R2b · 同工作区原生多窗口

1. 每个窗口拥有独立的查找/替换与命令面板；查找匹配和替换事务仍来自当前 pane 的 `FindState` 与共享 `DocumentSession`。关闭面板恢复编辑器焦点，替换保持 optimistic revision 和一次 Undo。
2. 封闭 `CommandId` 注册表只暴露已经接线的命令。命令通过真实 window key 执行；新窗口复用同一个 workspace，Quit 先执行全工作区 dirty guard。未接线的命令不能以成功提示代替实际副作用。
3. 工具栏可在当前目录上打开 Rune `SharedWindowSpec`。所有窗口共享一个 `WorkspaceSession` / `DocumentRegistry`，同一路径不会产生第二个 Rope；不同目录的独立工作区 UI 尚未实现。
4. 各窗口的 `WorkspacePane`、标签、selection、Source/Live projection、导航和 IME preedit 独立，正文、revision、undo 和 dirty 共享。键盘、指针与 IME 按 Rune 的真实 window key 路由，未知非空 key 不能悄悄修改主窗口。
5. 副窗口关闭只分离自身窗格；最后一个共享窗格消失时才释放文档。dirty 检查覆盖非活动标签。Linux/Windows 的主窗口关闭会终止其他 shared host，所以主窗口必须检查整个工作区的 dirty 状态，而不能依赖副窗口稍后各自拦截。
6. X11 验收保持窗口互相可见：完全遮挡会触发 Rune 的 covered-frame 停绘，并非重绘死锁。已实际验证两个原生窗口的主→副、副→主编辑同步，合成 preedit/Commit、原子保存和保存后的 `WM_DELETE_WINDOW` 关闭；另一次三窗口验收覆盖副窗口 dirty 拒绝关闭、保存后关闭、主窗口被另一窗口的 dirty 文档阻止以及保存后的整体退出。不把 Xvfb、X11 ClientMessage 或 inspector IME 写成三平台真实系统验收。

### R3 · Islands、资源与异步任务（`feat/rune-ui-full-parity` 已落地）

1. **编辑富元素与大文档虚拟化**：Live 模式集成 YAML Frontmatter 卡片、GitHub/Obsidian Callout 卡片、引用竖线、单 Rope 事务可点击任务复选框、RaTeX 块级/行内数学公式、原生 GPU 矢量 `rune-mermaid` + `ZoomPan`、Tree-sitter 围栏代码高亮（`syntax-highlighting` 特性开关）、可交互 2D GFM 表格与 `El::anchored_fit` 上下文菜单、受工作区沙箱约束的本地媒体嵌入，以及超过 64 个顶层块时自动启用的 `El::virtual_rows` 虚拟化渲染。
2. **多模态独立查看器**：集成基于 `El::virtual_grid` 的文件夹浏览器、支持缩放/分页/大纲/搜索/单步取消的 PDF 查看器（`pica-pdf` + `rune::Latest`），以及基于 `rune::Player` / `AudioClipPlayer` / `ZoomPan` 的独立图片/音视频资源查看器。
3. **后台任务、缓存与非阻塞保存**：异步解码/扫描统一走 `rune::Latest` / `rune::task::spawn` + waker，主题 epoch 切换自动失效数学与 Mermaid 缓存；保存管线集成非阻塞 `SaveFlow`、自动保存、崩溃恢复快照、会话恢复、文件监听与冲突对比。

### R4 · 全功能工作台对等与验收边界（`feat/rune-ui-full-parity` 已落地）

1. **完整壳层与官方插件**：集成跨平台菜单栏（macOS 原生 `App::menu_item` + Linux/Windows 窗口内菜单栏）、左侧 Activity Bar、可折叠侧边栏（文件树/大纲/全局搜索/Git/发布）、全部 7 类主视图路由（文档/设置/文件夹/PDF/资源/问题/Agent 审阅）、底部状态栏（任务中心/通知中心毛玻璃浮层）、11 层叠加浮层（Quick Open、命令面板、导出抽屉、站点可见性/静态站导出、冲突对比 `rune_kit::diff::DiffView`、飞书同步、GitHub 账号与连接、发布向导、诊断 QuickFix 与 Toast 栈），以及全部 17 个官方插件的运行时开关与即时拆卸。
2. **系统集成与多工作区**：接入 `WorkspacePool` 多工作区多窗口、`SingleInstanceHost` 单实例启动转发、Live MCP 连接与 5 秒 Agent 编辑高亮、可配置快捷键（`KeybindingsHost` + `rune_kit::ShortcutRecorder`）、中英文 i18n 键全量校验测试与 `< 720px` 紧凑视口自适应。
3. **验收边界**：Rust 单元、headless `rune::Runtime` 端到端对等测试、i18n 键一致性测试、`--no-default-features`、严格 Clippy 与依赖边界检查已全绿；但**真实三平台（macOS/Windows/Linux）原生窗口、系统 IME、真实 Pandoc/Typst 导出二进制、真实 GitHub/飞书外部账号与性能/内存基线仍需单独真机手工验收**，因此暂不替代 `main` 上的 GPUI 正式宿主。

## R0/R1 停止条件

出现以下任一情况时停止扩大迁移，先记录结果再决策：

- 必须引入第二正文模型或第二 Markdown parser 才能工作；
- 必须复制应用状态规则，导致 GPUI 与 Rune 行为分叉；
- Rune 适配必须依赖私有 API 或长期 fork；
- CJK/emoji/CRLF、IME、跨块选择或 BufferOffset 映射无法保持正确；
- 100k 行、10 MiB、变高块或 ScrollAnchor 出现不可接受的退化；
- 无法建立确定性的 headless 测试与三平台真实 IME 验收路径。

## 验证边界

R0–R4 必须通过普通 Rust 单元与集成测试、`pica-ui` 与 `pica-rune-ui` 的默认及 `--no-default-features` 测试、格式、严格 Clippy 和 Cargo 边界检查。未实际运行的真机平台、系统 IME 或真实外部账号不得标为已验证。

固定上游的 `rust-toolchain.toml` 指定 Rust 1.99.1；Pica workspace 的 `rust-version = "1.92"` 不因试验而全局上调。只记录实际使用的编译器版本，不把 1.92 或三平台工具链标为已经验证的 Rune MSRV。
