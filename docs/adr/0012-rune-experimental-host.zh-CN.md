# ADR 0012 · RUNEUI 试验宿主与固定上游

状态：仅在 `feat/rune-ui-rewrite` 试验分支接受；正式桌面仍由 GPUI 宿主提供。

## 背景

ADR 0011 已将首批应用状态迁入无 UI 框架的 `pica-workbench`。Rune 重写需要验证真实窗口、文本呈现和 headless 测试，但不能把试验依赖或第二正文模型扩散到领域核心。Rune 当前为 pre-release，其消费方式要求整组同步上游补丁。

## 决策

1. 新增 `pica-rune-ui` 作为独立 Rune 宿主，与现有 `pica-ui` 暂时并存。试验期间通过独立二进制和 headless 测试验证，不替换正式 `pica-desktop` 入口。
2. Rune 及其配套 crate（`rune`、`rune-kit` 启用 `default-features = false, features = ["serde"]`、`rune-mermaid`）与上游要求的 `[patch.crates-io]` 全部固定到 `7e77045e680dd6c162f1b4a7fcfe9df3d7e66be1`。升级必须整组进行，并重新运行两个宿主及依赖边界验证；不得只升级 `rune` 而留下不同 revision 的平台补丁。严禁开启 `rune-kit` 的 `markdown` / `mermaid` / `math` 等引入 `pulldown-cmark` 的特性，由 `scripts/check-boundaries.sh` 机械强制。
3. 只有 `pica-rune-ui` 可以链接 Rune 及其配套 crate。`pica-workbench`、领域 crate、CLI 和现有 GPUI 宿主不得依赖 Rune。Rune 宿主不得链接 GPUI。
4. Rune `TextInput` / `TextArea` 仅可用于短文本窗口外围字段；`rune-kit` 仅用于工作台外围 Chrome、Dock/SplitView、DiffView、FileTree、ImageZoom/ZoomPan、ShortcutRecorder、Overlays/ToastStack 等非正文组件；`rune-mermaid` 仅作为 `pica-markdown` CST 围栏块的矢量图呈现后端。正文不得采用 Rune `TextEdit` 的 `String`、history 或 display map，也不得采用 `rune-kit::Markdown` 或任何第二 Markdown parser。
5. R1 只实现真实工作区上的只读正文与标签垂直切片。R2 才接入真实编辑与保存；长文档虚拟化、异步 islands 和正式打包不得由“窗口能显示或编辑文本”推断完成。当前已实现的是同一目录、同一 `WorkspaceSession` 的原生多窗口，而不是任意目录的多个独立工作区。
6. R1 直接位于独立 Git 分支的主 Cargo workspace 中，以实际验证整组上游 patch 与现有 GPUI 依赖图能否共存。这不改变 ADR 0011 的核心依赖禁令。
7. Rune headless 测试必须使用真实 `WorkspaceSession` / `DocumentSession` 和共享 `TabStrip`，不得以 mock 文本或复制标签规则代替核心集成。
8. Rune 宿主采用 `Runtime<S>` 和声明式 `view` 的原生状态驱动，优先把 CST 派生的语义块映射为带稳定 key 的元素树，由 Rune 管理 reconciliation、布局、焦点、滚动与绘制。不得迁移 GPUI 单画布、Entity 通知、executor 或组件主题翻译层。保留 Pica 正文、事务、解析、坐标与保存契约，但不要求保留 GPUI 的呈现实现。
9. Rune 正文编辑不使用 `TextEdit` 作为文本真相。普通键、IME、剪贴板与指针经 Rune 事件适配为 Pica 命令/事务；preedit 仅是瞬态组合状态，Commit 才写入 `DocumentSession`。精确命中测试必须有真实文本布局依据，禁止按假设字宽伪造偏移。
10. 多窗口以一个 `WorkspaceSession` 为共享边界，`DocumentRegistry` 继续保证 canonical 文件的单实例。每个窗口拥有独立 `WorkspacePane`、标签、导航、selection 和 IME 组合态；正文、revision、undo history 与 dirty 状态共享。所有事件必须按真实 Rune window key 路由，未知的非空 key 不得回退修改主窗口。关闭窗口只分离自己的 panes，只有最后一个 attached pane 消失且 dirty policy 允许时才释放共享文档。主窗口关闭会结束整个应用，因此必须检查全部窗口，包括非活动 dirty 标签。
11. Rune 原生验收须把窗口排开或保持可见。X11 把完全被其他窗口遮挡报告为 `Occluded(true)`，Rune 因而进入 covered-frame 停绘优化；这不是共享文档死锁，headless 测试也不能覆盖系统遮挡。Inspector 的合成 IME、X11 `WM_DELETE_WINDOW` 与无窗口管理器的 Xvfb 不能替代 ibus/fcitx、真实窗口管理器及三平台交互验收。
12. 查找、命令面板和其他外围短文本由窗口本地状态持有，正文匹配、selection 和替换仍操作当前 pane 与共享 `DocumentSession`。命令使用封闭注册表和真实 window key；未接线的宿主副作用必须保持不可用或明确报错。原生 quit 命令不能直接调用绕过 quit hooks 的 `Tx::quit`：它必须先经过全工作区 dirty guard。

## 后果

- 同一 workspace 会暂时解析两套 UI 框架及其上游依赖，构建成本和 lockfile 维护成本增加；这是试验分支的明确成本，不是正式架构终态。
- 上游 patch 可能影响两个宿主共享的传递依赖。每次升级都要重新验证，不得假定 patch 只作用于 Rune。
- 若 R1/R2 必须引入第二正文真相、第二 parser、私有渲染 API 或长期 fork，按试验文档停止扩大迁移。
- R2 先验证 Pica 事务与 Rune 原生元素、输入和布局能否组成可保存编辑器；R4 才讨论替换正式 GPUI 宿主。

## 首批验收

- `pica-rune-ui` 能以固定 revision 构建，并具有确定性 headless 测试。
- 通过真实工作区打开至少两个 Markdown，保留 CJK、emoji 与 CRLF，标签激活和关闭使用 `pica-workbench::TabStrip`。
- 正文来自当前 `DocumentSession`，没有可编辑的 String 副本或第二 parser。
- Cargo 边界同时拒绝核心到 Rune 的依赖、Rune 宿主到 GPUI 的依赖和新增 Markdown parser。
- 记录实际运行的构建和测试；未运行的平台、真实窗口、IME 与性能项目不得标为通过。
