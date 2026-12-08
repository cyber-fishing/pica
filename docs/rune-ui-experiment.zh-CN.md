# RUNEUI 试验：先解耦应用核心，再重写 UI 宿主

状态：**Experimental / R0 首批解耦固定于 `70df1ce`；R1 只读代码级切片已在 `feat/rune-ui-rewrite` 验证，未做真实窗口验收**。基线为 `origin/main` 的 `f8dadc85f4dd86d3a37f6c3aab63af4018be4dfa`。R0 固定于 `feat/rune-ui-experimental`；Rune 代码只进入后续重写分支。本文不表示 Rune 已成为正式桌面运行时，也不改变当前 GPUI 产品的能力状态。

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

### R2 · 编辑器适配层

1. 保留 `ViewportProjection`、`HeightSumTree` 和 `ScrollAnchor`，只将可见块投影为 Rune 内容。
2. 重建 shaping、wrap、hit-testing、selection、caret 和 BufferOffset/DisplayPoint 映射，不保留 GPUI `WrappedLine`。
3. 用 `ime_cursor + on_ime` 实现窗口/pane 路由、preedit/commit、candidate bounds 和组合期命令冻结。
4. 只有高层元素路线经实测不可行时才评估 `Compositor`；不得默认依赖 Rune 私有渲染内部或维护 fork。

### R3 · Islands、资源与异步任务

迁移数学、Mermaid、图片、表格、PDF、媒体和 Agent diff。后台解码、缓存键、revision 与取消协议继续复用；texture/native-surface host 单独验收，不改变 ADR 0003/0004 的资源与媒体边界。

### R4 · 对等验收与切换决策

迁移 shell、设置、搜索、导出、Git/GitHub、发布、恢复与全部相关 UI 测试，重新建立三平台截图、IME、内存和性能基线。只有当前用户可见能力和回归门禁对等后才讨论替换正式 GPUI 宿主。

## R0/R1 停止条件

出现以下任一情况时停止扩大迁移，先记录结果再决策：

- 必须引入第二正文模型或第二 Markdown parser 才能工作；
- 必须复制应用状态规则，导致 GPUI 与 Rune 行为分叉；
- Rune 适配必须依赖私有 API 或长期 fork；
- CJK/emoji/CRLF、IME、跨块选择或 BufferOffset 映射无法保持正确；
- 100k 行、10 MiB、变高块或 ScrollAnchor 出现不可接受的退化；
- 无法建立确定性的 headless 测试与三平台真实 IME 验收路径。

## 验证边界

R0 必须通过新核心的普通 Rust 测试、受影响的 GPUI 集成测试、格式、Clippy 和 Cargo 边界检查。R1 的 Rune 构建、截图和性能结果单独记录；未实际运行的平台不得标为已验证。完整门禁中的既有失败必须与本分支新增失败分开报告，不能通过放宽断言制造绿色结果。

固定上游的 `rust-toolchain.toml` 指定 Rust 1.99.1；Pica workspace 的 `rust-version = "1.92"` 不因试验而全局上调。R1 只记录实际使用的编译器版本，不把 1.92 或三平台工具链标为已经验证的 Rune MSRV。
