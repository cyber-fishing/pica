# ADR 0005：统一产品 ActionRegistry

- **状态**：已接受（2026-11-28；2026-12-11 同步更新至 `pica-workbench::actions` + Rune 宿主）

## 背景

应用菜单、右键菜单、快捷键、工具栏按钮与命令面板如果分别硬编码标题、可见性、启用条件和目标解析，极易出现状态漂移或误操作非目标标签页。

## 决策

1. **封闭动作注册表归属无 UI 核心（`pica-workbench::actions`）**：
   - 每个产品动作统一声明稳定 `id`、中英文标题 key、图标标识、默认快捷键与平台差异、允许呈现面（菜单 / 命令面板 / 工具栏）、是否允许用户改键（`rebindable`）、所属官方插件与目标解析规则（`ActionTarget`）。
   - 注册表只包含编译期声明的封闭动作，不接受任意 shell 字符串或脚本路径。
2. **统一目标解析与可用性判定**：
   - `ActionTarget` 明确区分 `OpenMarkdown`、`WorkspaceMarkdown`、`SourceText`、`Pdf`、`Resource`、`Settings` 与 `NoDocument`。
   - 原生应用菜单（`pica-ui/src/menus.rs`）、命令面板（`pica-ui/src/command_palette.rs`）、快捷键分发（`pica-ui/src/keybindings.rs`）与工具栏按钮全部消费同一套解析结果，并按官方插件启停状态过滤。
3. **命令面板与文件快速打开分离**：
   - `CommandPalette`（`⌘⇧P / Ctrl+Shift+P`）只枚举 `ActionRegistry`；`QuickOpen`（`⌘P / Ctrl+P`）只枚举工作区文件。执行文档型命令前重新核对当前活动目标，绝不拿旧快照版本当执行授权。
4. **用户自定义快捷键持久化与冲突检测**：
   - 覆盖项原子写入用户配置目录的 `keybindings.toml`（`version = 1`），通过 `rune_kit::ShortcutRecorder` 在「设置 → 键盘快捷键」录制；与可改键命令冲突需显式确认替换，与固定内置键位冲突一律拒绝并说明原因；保存后立即刷新全部窗口菜单与命令面板，无需重启。

## 后果

- 新增用户可执行的产品动作必须先在 `pica-workbench::actions` 登记稳定元数据，再由菜单、命令面板或快捷键统一消费；
- 动作元数据、键位冲突与多语言键均可在无 UI 单元测试和 `pica-ui` 无头测试中机械验证。

