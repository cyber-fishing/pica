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
3. `WindowHost::command_effect`：新窗口共享同一 workspace；Find 按真实 window key 打开；workspace search 仍明确提示未实现，不伪造成功。
4. palette 的 Quit 走 `request_workspace_quit`，先检查全工作区 dirty；不直接绕过 guard。真实 X11 palette/Quit 尚未验收。

## 未集成的候选模块

以下文件仅为 agent 留下的模块源码，**未在 `lib.rs` 启用，不能视为产品功能已交付**：

- `workspace_search.rs`：跨文件搜索/大纲的核心派生；缺 `search_host.rs`、后台调度、侧栏及跳转集成。
- `settings.rs`：主题/typography、每窗口 draft 和共享 preview；缺 `settings_host.rs`、`pica-settings` 依赖/边界 allowlist、`SharedSettings` 及真实主题接线。
- `export.rs` / `export_host.rs`：导出任务模型和部分宿主；缺 crate 集成验证、真实产品调度和真实 Pandoc/Typst 验收。fake runtime 的结果不能当作实际导出成功。
- `islands.rs`：表格/本地图片的候选实现；缺真实正文接线、waker/异步生命周期和真实 crate 验证。math/Mermaid 仍不支持，不远程抓图。

这些文件没有独立提交，也没有在功能状态中标记为已实装。恢复后先决定哪些保留，再逐个以真实 crate 测试验收；不要同时接入所有模块。

## 已观察到的行为与未覆盖风险

- palette 的 CJK 查询 + Enter 执行 Live projection 已通过真实 Rune runtime 测试。
- palette 关闭后有 exiting overlay；测试需要等待 Rune exit transitions，但状态关闭不等同于 native pointer 已验收。
- 未覆盖完整 Enter/IME 焦点竞争、真实系统快捷键、真实窗口 Quit、visual-row geometry、长文档虚拟化、性能、三平台 IME。
- **当前 WIP 验证未通过**：`cargo test --locked -p pica-rune-ui -p pica-workbench` 最后一次结果为 Rune 82 passed / 3 failed，严格 Clippy 未因 `&&` 执行而未完成。失败为 `input::tests::motion_keys_move_logical_rows_and_words_without_splitting_unicode`、`input_runtime::modifier_chords_never_become_document_text` 和 `view::tests::palette_quit_command_checks_shared_dirty_windows_before_quitting`。modifier-chords 旧断言需要针对新 motion 行为更新，motion 新测试需要直接检查 UTF-8 selection，palette Quit 仍需定位路由/状态同步问题；不得仅删除或放宽断言来制造通过。
- `cargo fmt --all -- --check` 通过，`scripts/check-boundaries.sh` 通过（21 crates）。没有运行完整 `./scripts/check.sh`；上述 focused checks 不代表全 workspace 通过。
- 未做任何原生导出、真实远端、网络或真实账号测试。

## 恢复顺序

1. 阅读当前 WIP 提交和本文件；先运行 `cargo test --locked -p pica-rune-ui -p pica-workbench` 与严格 Clippy。
2. 确认 palette Quit、motion 与多窗口回归；需要时运行 `/tmp` 中已有的 X11 验收脚本，但不要覆盖原始工作树。
3. 每次只接一个候选模块，先确认依赖边界和真实 crate 测试，再单独提交；不要仅因源码文件存在就宣称完成。
4. 恢复多窗口原生验收、文档和 feature-status 后，才形成新的已验收公开检查点；推送需要重新获得用户授权，不自动创建 PR。
5. 后续仍未迁移：精确 pointer hit-testing、visual-row motion、完整跨块选择、长文档虚拟化、math/Mermaid、完整 islands、Git/GitHub/publish/Lark、PDF/media、MCP/Agent review、任意目录多工作区、恢复、打包、完整 i18n/可配置键位与三平台验收。
