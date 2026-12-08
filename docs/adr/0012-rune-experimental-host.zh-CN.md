# ADR 0012 · RUNEUI 试验宿主与固定上游

状态：仅在 `feat/rune-ui-rewrite` 试验分支接受；正式桌面仍由 GPUI 宿主提供。

## 背景

ADR 0011 已将首批应用状态迁入无 UI 框架的 `pica-workbench`。Rune 重写需要验证真实窗口、文本呈现和 headless 测试，但不能把试验依赖或第二正文模型扩散到领域核心。Rune 当前为 pre-release，其消费方式要求整组同步上游补丁。

## 决策

1. 新增 `pica-rune-ui` 作为独立 Rune 宿主，与现有 `pica-ui` 暂时并存。试验期间通过独立二进制和 headless 测试验证，不替换正式 `pica-desktop` 入口。
2. Rune 及上游要求的 `[patch.crates-io]` 全部固定到 `7e77045e680dd6c162f1b4a7fcfe9df3d7e66be1`。升级必须整组进行，并重新运行两个宿主及依赖边界验证；不得只升级 `rune` 而留下不同 revision 的平台补丁。
3. 只有 `pica-rune-ui` 可以链接 Rune。`pica-workbench`、领域 crate、CLI 和现有 GPUI 宿主不得依赖 Rune。Rune 宿主不得链接 GPUI。
4. Rune `TextInput` / `TextArea` 仅可用于短文本窗口外围字段。正文不得采用 Rune `TextEdit` 的 `String`、history 或 display map，也不得采用 `rune-kit::Markdown` 或任何第二 Markdown parser。
5. R1 只实现真实工作区上的只读正文与标签垂直切片。R2 才接入真实编辑与保存；长文档虚拟化、异步 islands、多窗口和正式打包不得由“窗口能显示或编辑文本”推断完成。
6. R1 直接位于独立 Git 分支的主 Cargo workspace 中，以实际验证整组上游 patch 与现有 GPUI 依赖图能否共存。这不改变 ADR 0011 的核心依赖禁令。
7. Rune headless 测试必须使用真实 `WorkspaceSession` / `DocumentSession` 和共享 `TabStrip`，不得以 mock 文本或复制标签规则代替核心集成。
8. Rune 宿主采用 `Runtime<S>` 和声明式 `view` 的原生状态驱动，优先把 CST 派生的语义块映射为带稳定 key 的元素树，由 Rune 管理 reconciliation、布局、焦点、滚动与绘制。不得迁移 GPUI 单画布、Entity 通知、executor 或组件主题翻译层。保留 Pica 正文、事务、解析、坐标与保存契约，但不要求保留 GPUI 的呈现实现。
9. Rune 正文编辑不使用 `TextEdit` 作为文本真相。普通键、IME、剪贴板与指针经 Rune 事件适配为 Pica 命令/事务；preedit 仅是瞬态组合状态，Commit 才写入 `DocumentSession`。精确命中测试必须有真实文本布局依据，禁止按假设字宽伪造偏移。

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
