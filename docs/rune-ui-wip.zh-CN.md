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

## 恢复顺序

1. 阅读当前 WIP 提交和本文件；先运行 `cargo test --locked -p pica-rune-ui -p pica-workbench` 与严格 Clippy。
2. 确认 palette Quit、motion 与多窗口回归；需要时运行 `/tmp` 中已有的 X11 验收脚本，但不要覆盖原始工作树。
3. 每次只接一个候选模块，先确认依赖边界和真实 crate 测试，再单独提交；不要仅因源码文件存在就宣称完成。
4. 恢复多窗口原生验收、文档和 feature-status 后，才形成新的已验收公开检查点；推送需要重新获得用户授权，不自动创建 PR。
5. 后续仍未迁移：精确 pointer hit-testing、visual-row motion、完整跨块选择、长文档虚拟化、math/Mermaid、完整 islands、Git/GitHub/publish/Lark、PDF/media、MCP/Agent review、任意目录多工作区、恢复、打包、完整 i18n/可配置键位与三平台验收。
