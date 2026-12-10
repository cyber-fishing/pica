# ADR 0011 · 无 UI 框架的 Workbench 应用核心

- **状态**：已接受并成为主干标准（2026-12-11 同步更新至纯 Rune 单宿主架构）

## 背景

如果产品应用状态（标签、导航历史、审阅会话、任务注册表、官方插件门控、动作元数据、双语词表）与具体图形框架紧耦合，业务逻辑就无法在纯 Rust 单元测试中快速回归，也会让 UI 宿主不断膨胀。

## 决策

设立 **`pica-workbench`** 作为 **零 UI 框架依赖的应用核心**：

1. `pica-workbench` 持有产品级应用状态与纯状态转换，当前涵盖：
   - 标签与导航：`TabStrip`、`History`、`ClosedStack`
   - 审阅与通知：`ReviewSession`、`ReviewError`、`NotificationRegistry`
   - 后台任务：`tasks::Registry`（含 `TaskKind::is_long_running()` 与显式来源 `TaskActor`）
   - 插件与面板门控：`OFFICIAL_PLUGINS`（16 个官方插件）、`panel_available`、`action_available`
   - 封闭动作与快捷键元数据：`ActionRegistry`、`ActionTarget`
   - 站点可见性规则与唯一双语包：`crates/pica-workbench/locales/ui.yml`
2. `pica-workbench` 严禁依赖或命名 Rune、GPUI、窗口句柄、渲染对象或平台执行器。
3. 唯一桌面宿主 `pica-ui`（Rune）只负责把系统事件转为应用操作、调度后台线程与 IO 副作用，并把状态直接投影为 Rune 视图；不得复制产品规则。
4. `Rope`、`DocumentSession`、`PaneState`、CST 与工作区单实例规则继续归属底层领域 Crate，`pica-workbench` 不维护第二份正文或语法树真相。

## 依赖方向

```text
pica-buffer → pica-markdown → pica-editor → pica-workspace → pica-export → pica-mcp
                                                                               │
                                                                               ▼
                                                                        pica-workbench
                                                                               │
                                                                               ▼
                                                                   pica-ui (Rune) → pica-desktop
```

所有允许依赖边由 ADR 0009 与 `scripts/check-boundaries.sh` 强制守护。

## 后果

- 应用核心状态、插件门控、任务 `TaskActor` 与动作规则全部可在纯 Rust 单元测试中毫秒级验证；
- `pica-workbench` 应按高内聚模块维护，避免退化成无边界杂物箱。

