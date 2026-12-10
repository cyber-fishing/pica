# ADR 0009 · Cargo Workspace 依赖边界

- **状态**：已接受（2026-12-11 同步更新至 20-Crate 纯 Rune 依赖策略）

## 决策

Cargo manifest 定义真实的依赖边。`scripts/check-workspace-dependencies.py`（入口 `scripts/check-boundaries.sh`）定义允许的生产/构建边与测试例外，读取 `cargo metadata --locked --all-features` 的完整解析图进行校验，覆盖所有受支持目标平台的条件边：

1. **严格单向分层（20 个 Workspace 成员）**：
   - 核心链：`pica-buffer → pica-markdown → pica-editor → pica-workspace → pica-export → pica-mcp`
   - 无 UI 叶子 Crate：`pica-settings`、`pica-ipc`、`pica-git`、`pica-github`、`pica-pdf`、`pica-release`、`pica-media`
   - 领域/工具 Crate：`pica-sync`（备份同步）、`pica-lark`（飞书同步）、`pica-publish`（发布适配）、`pica-cli`（CLI 控制面与批处理）
   - 无 UI 应用核心：`pica-workbench`（可依赖登记的 headless 领域 crate，严禁链接任何 UI 框架）
   - 唯一桌面宿主：`pica-ui` 与 `apps/pica-desktop`
   - 每个新增 Workspace 成员都必须在白名单显式登记其允许依赖边，否则门禁失败。
2. **零 GPUI 与 Rune 强隔离**：
   - 整个 Workspace 的所有 Crate **绝对禁止出现任何 GPUI 依赖**；
   - **仅 `{pica-desktop, pica-ui}` 允许链接 Rune 及其配套 crate**；其余 18 个 crate 的生产、构建与测试依赖图中均不得出现 Rune。
3. **零外部 Markdown 解析器例外**：
   - 第三方 Markdown 解析器（如 `pulldown-cmark`、`markdown`、`comrak` 等）禁令覆盖**全部 20 个 Crate，零例外**（`rune-kit` 强制 `default-features = false`，禁用 `markdown` / `mermaid` / `math` 特性）。
4. **单版本收敛**：
   - Workspace 成员直接引用的同名第三方 crate 必须在所有目标平台上解析为同一版本，并统一在根 `Cargo.toml` 管理。

## 方案取舍

直接基于 `cargo metadata` 的结构化解析图校验，相比文本 grep `cargo tree` 能准确区分生产/构建/测试边与平台条件边，并通过 `scripts/check-boundaries.sh --graph` 输出当前真实依赖图供代码评审。

