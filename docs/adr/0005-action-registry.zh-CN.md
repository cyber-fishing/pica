# ADR 0005：统一产品 ActionRegistry 与渐进迁移

- 状态：已接受（#137 建立注册表并迁移 Export 垂直切片）
- 日期：2026-11-28

## 背景

现有产品动作分散在 `keymap.rs` 的 GPUI action 与默认键位、系统菜单、`app_actions.rs` 的应用级分发、pane/tab/file-tree 菜单和直接图标中。Editor、PDF、Files、Quick Open、Export Panel 又各自拥有深层 key context。#110 已证明多个入口若分别写标题、可见性和目标解析，容易误导出活动标签而不是被点击标签；#125、#138、#139 还需要非 macOS 菜单、命令面板和用户改键复用同一事实。

## 决策

`pica-ui` 持有封闭的产品 `ActionRegistry`。每个已注册动作至少声明：

- 稳定 `action_id`、中英文标题 key、可访问名称 key 与 `components::Icon`；
- 可选默认快捷键、平台差异及 key context；
- 所需目标种类与 revision 捕获策略；
- 是否允许出现在系统菜单、命令面板及是否允许用户改键；
- 一个返回既有 GPUI `Action` 的工厂，所有 surface 最终仍分发该 action。

注册表只包含编译进产品的描述符，不接收 shell 字符串、脚本路径、任意工作区命令或外部可执行文件。描述符不复制业务逻辑；文档打开、保存、导出和媒体导入仍由既有 `WorkbenchView` / `EditorView` / workspace 路径实现。

### 目标与可用状态

`ActionTarget` 明确区分已打开 Markdown（`DocumentId` + 当前 `Revision`）、文件树 Markdown 路径、PDF、Settings 与无文档。文件树未打开文件先走既有 workspace/document 打开路径，再解析为已打开文档目标。目标型入口先激活准确 pane/tab，不能退回另一个活动文档。

`RevisionPolicy` 区分立即命令与后台任务。Export 不在打开面板时冻结正文，仍在“开始导出”时捕获文本、CST 和 revision；注册表保存并暴露这一契约，不能据此引入磁盘旁路。

菜单、工具栏、右键菜单与命令面板通过同一 resolver 获取标题、图标、visible/enabled、不可用原因和目标。允许 surface 决定“隐藏不可用目标”或“保留入口以打开解释面板”，但不得另写标题、action 或目标规则。

### 默认键位与冲突

注册表生成其拥有动作的默认 `KeyBinding`，未迁移动作暂时保留原表。相同 chord 在两个全局动作之间、全局与深层 context 之间、或相同深层 context 内均为冲突；两个互不嵌套的非全局 context 可复用同一 chord。机械验证同时覆盖注册表内部重复 ID/键位和包含旧表的完整键位集合。`Cmd/Ctrl+E` 继续属于 Editor 行内代码，Export 使用 `Cmd/Ctrl+Shift+E`。

## 兼容迁移顺序

1. #137：迁移 `document.export` 的默认键位、File 菜单、pane 直接图标与溢出菜单、tab/file-tree 右键和统一分发；命令面板只消费 resolver 元数据，不提前实现 #138 UI。
2. #125：系统菜单构建器读取注册元数据；非 macOS 的 `WindowRoot` 通过组件 facade 的 Root 插件渲染同一 GPUI 菜单数据，Recents/语言切换同步刷新并恢复原焦点。Insert Media 继续使用既有 `InsertImage` action 与 `PicaEditor` 深层键位，待 #138 再登记更多动作。
3. #138：命令面板枚举同一 registry，自动获得 Export；逐步登记 Save、Go To File、Insert Image or Media 等既有产品动作。
4. #139：用户改键只覆盖允许改键的注册项，运行冲突检查和持久化，不改变 IME 或深层 context 规则。

未迁移的 Editor/PDF/Quick Open/Media 动作保持现有行为和测试，不在一个 PR 中大范围重写。

## 验证

- 同一 Export 在菜单、工具栏和未来命令面板 resolver 中标题、enabled、目标和执行 action 一致。
- 复用 #110 的非活动分屏、非活动标签、已打开/未打开文件和 revision 集成测试。
- 重复 ID、重复默认 chord、全局/context 冲突有单元测试；完整 `shell_wiring` 冲突测试继续通过。
- 默认与 `--no-default-features` 的 Clippy、测试及组件边界门禁全部通过。

## 后果

新增 action 需要同时登记稳定元数据并迁移至少一个入口，不能再为同一产品动作创建名称相近但执行路径不同的 GPUI action。渐进迁移期间旧表与 registry 并存，但测试必须把它们作为一个完整键位空间检查。
