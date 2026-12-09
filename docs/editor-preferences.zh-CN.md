# Pica 交互偏好对照

| 用户操作 | 其他编辑器的处理 | Pica 的决定 |
| --- | --- | --- |
| 打开 Markdown 进入期望的视图 | Obsidian 把新标签默认视图和默认编辑模式作为两个选项。VS Code 的 Markdown 可在资源管理器直接以预览打开。 | 新 Markdown 标签可选实时预览或源码。已有标签保持当前模式，分屏继承来源，会话恢复已保存的模式。[#259](https://github.com/shihuaidexianyu/pica/issues/259) |
| 单击选中或打开文件，并排对照 | VS Code 分别配置文件和文件夹的新窗口行为，并支持编辑器分组。 | 文件树的打开手势和位置分别配置。默认单击在当前窗口打开，可改为双击或独立窗口。文件右键菜单也提供明确的新窗口入口。[#244](https://github.com/shihuaidexianyu/pica/issues/244) |
| 隐藏生成目录后仍可直接打开附件 | VS Code 将 Explorer 和 Search 排除配置分开。其 #201723 记录了临时恢复 Git 忽略项的诉求，#290437 记录 Explorer 与 Quick Open 联动造成的困扰。 | 眼睛用于文件树临时显隐，明确路径的打开由桌面路由处理。默认搜索、Quick Open 与 MCP 保持现有发现范围。[#257](https://github.com/shihuaidexianyu/pica/issues/257) |
| 保存或提交前整理格式 | VS Code 把手动格式化和保存时格式化分开，#230051 记录自动保存与格式化触发范围的文案问题。 | Agent 可明确预览、检查或写回相同的 CST 格式。自动保存只有保存职责，若后续加入保存时格式化，要明确手动与自动保存会触发哪些操作。[#258](https://github.com/shihuaidexianyu/pica/issues/258) |

来源：[Obsidian 设置](https://obsidian.md/help/settings)、[VS Code 工作台](https://code.visualstudio.com/docs/editing/getting-started/userinterface)、[VS Code 设置](https://code.visualstudio.com/docs/configure/settings)、[VS Code Markdown](https://code.visualstudio.com/docs/languages/markdown)、[VS Code #201723](https://github.com/microsoft/vscode/issues/201723)、[VS Code #290437](https://github.com/microsoft/vscode/issues/290437)、[VS Code #230051](https://github.com/microsoft/vscode/issues/230051)。

文件树打开的独立窗口复用原工作区的 `WorkspaceModel`。各窗口只持有自己的标签、窗格、光标与图片/PDF/媒体视图。Markdown 仍由同一文档注册表提供 Rope、revision、磁盘基线和撤销历史。关闭文档前检查同一工作区的其它窗格及窗口，只在关闭最后一个视图时丢弃正文或清理恢复记录。文件树双击、选择和打开位置互相独立。偏好仅作用于文件树的打开动作。

File → New Window（也可从命令面板执行）打开另一个工作台窗口；初始复用当前工作区，随后可在新窗口用 Open Folder 切换到互不包含的另一根目录。Unix 上再次启动 Pica 并传入路径时，已有工作区复用对应窗口，允许的新根目录创建独立窗口。祖先/后代或别名根会在产生第二份会话前被拒绝；跨根共享文档绑定与完整多窗口布局恢复尚未实装。
