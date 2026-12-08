# ADR 0011 · 无 UI 框架的 Workbench 应用核心

状态：已在 RUNEUI 试验分支接受；首批迁移范围见 [RUNEUI 试验设计](../rune-ui-experiment.zh-CN.md)。

## 背景

`pica-ui` 目前同时持有产品应用状态、GPUI `Entity`、窗口与输入事件、后台 executor、绘制对象和异步订阅。`TabStrip` 与 Agent `ReviewSession` 等类型本身不依赖 GPUI，却被封闭在 GPUI crate 内，导致另一个桌面宿主只能复制产品逻辑或链接 GPUI。

仅把组件库换成另一个库不能解除这类耦合。Pica 需要先明确应用核心与 UI 宿主的所有权，再评估第二个 UI 框架。

## 决策

新增 `pica-workbench`，作为 **UI 框架无关的应用核心**：

1. `pica-workbench` 持有标签、窗格、导航、审阅、任务等产品状态和纯状态转换，并可依赖已登记的 headless 领域 crate。它不得依赖或命名 GPUI、Rune、窗口句柄、绘制对象、焦点句柄或某一 UI 框架的 executor。
2. `pica-ui` 是 GPUI 宿主。它把平台事件转换为应用操作，执行文件、网络、进程和 UI 调度等副作用，并把应用状态投影为 GPUI 视图。
3. 后续 `pica-rune-ui` 是另一个宿主，必须消费同一应用核心。不得为试验版复制一套标签、审阅、revision 或工作区规则。
4. `Rope`、`DocumentSession`、`PaneState`、CST 与工作区单实例规则仍由原有领域 crate 持有。`pica-workbench` 不建立第二份正文、解析树或工作区真相。
5. 首批迁移保留 `pica_ui::TabStrip`、`pica_ui::ReviewSession` 和 `pica_ui::ReviewError` 的兼容 re-export，避免无关调用点 churn。新宿主只能依赖 `pica-workbench` 的原始入口；完成整体迁移后删除兼容层。
6. 纯状态迁移不自动把所有副作用搬进核心。涉及 executor、窗口、通知和后台任务的用例，必须显式区分“同步状态转换”和“宿主执行副作用”，不能通过全局 singleton 或隐藏的 UI 回调绕过边界。

## 依赖方向

```text
pica-buffer → pica-markdown → pica-editor → pica-workspace → pica-export → pica-mcp
                                                               │
                                                               ▼
                                                       pica-workbench
                                                        │           │
                                                        ▼           ▼
                                                     pica-ui   pica-rune-ui
                                                     (GPUI)       (Rune)
```

实际允许边以 ADR 0009 和 `scripts/check-workspace-dependencies.py` 为准。任何 headless crate 都不得反向依赖 UI 宿主。

## 后果

- 应用逻辑可在普通 Rust 测试中验证，不需要启动窗口或文本测试 shaper。
- 两个 UI 宿主共享产品行为，迁移差异集中在平台适配和呈现。
- 迁移期间同一状态可能仍有部分字段留在 GPUI `Entity` 中；只有实际迁入核心并由旧宿主消费后才计为完成，新增空壳 crate 不算解耦。
- `pica-workbench` 不应成长为新的全能容器。新增所有权必须在架构治理文档中说明，并按高内聚模块拆分。

## 首批验收

- `TabStrip`、`History` / `ClosedStack` 的实现与单元测试迁入 `pica-workbench`，GPUI shell 继续通过全部既有标签和导航测试。
- `ReviewSession` / `ReviewError` 的实现迁入 `pica-workbench`，GPUI 审阅面板与 Live MCP 测试保持原行为。
- 任务 `Registry`、token 代际、进度与有界历史迁入 `pica-workbench`；宿主操作和阶段状态通过泛型 payload 注入，GPUI 回调、取消副作用和 executor 留在宿主。
- `pica-workbench` 的依赖图不包含 GPUI、Rune 或 Markdown parser。
- `pica-ui` 只保留兼容 re-export，不保留第二份状态转换实现。
