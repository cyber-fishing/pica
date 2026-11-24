# Pica 技术文档

本目录是协作者理解 Pica、划分任务和审查改动的统一入口。文档描述当前代码事实；规划内容会明确标记为“待做”，不能与生产能力混为一谈。

最近核对日期：2026-11-24。

## 阅读顺序

1. [系统架构](architecture.zh-CN.md)：文档所有权、编辑生命周期、三种呈现、滚动测量、坐标体系和诊断边界。
2. [Markdown 前端路线](markdown-frontend.zh-CN.md)：lossless lexer、CommonMark CST、Native Adapter、Raw fallback 和生产迁移门禁。
3. [协作与开发指南](../CONTRIBUTING.md)：环境、分支、提交、测试、改动检查矩阵和 PR 要求。

只修改 UI、主题或配置时，阅读系统架构与协作指南即可。修改解析、序列化、源码映射、选择或撤销时，必须同时阅读 Markdown 前端路线。

## 当前实现状态

| 子系统 | 当前状态 | 不能据此推断的结论 |
| --- | --- | --- |
| 生产 Markdown 导入 | 仍由 `src/editor/document.rs` 与旧 inline 模型负责 | CommonMark Native Adapter 尚未接管生产导入 |
| CommonMark 0.31.2 | lossless CST 与测试 HTML 渲染已覆盖官方 652 个案例 | 652/652 不等于编辑器交互迁移完成 |
| Native Adapter | 已能生成原生块森林，目前仅测试内部导出 | 尚不能宣称所有生产编辑、选择和撤销路径已验证 |
| 块级呈现 | `BlockPresentation` 已接入估算与真实渲染宽度 | 离屏高度仍是估算，挂载后的真实尺寸才是权威值 |
| 临时编辑投影 | 焦点、inline delimiter、图片和 HTML disclosure 使用临时状态 | 投影不得写入 `BlockRecord` 或撤销内容快照 |
| 源码高亮与诊断 | 当前消费近似 `MarkdownParser` 的 token/diagnostic 输出 | 尚未直接消费 CommonMark CST |
| HTML/PDF 导出 | 从保存用 Markdown 经独立导出管线生成 | 导出解析器不是生产编辑器导入器 |
| Pandoc | 本地额外格式导出后端已实现，当前菜单 `ExportFormat` 仍只有 HTML/PDF | 后端存在不等于额外格式已接入完整 UI 工作流；不得进入编辑器核心依赖 |

## 协作时的事实来源

- 模块职责和不变量：以代码与[系统架构](architecture.zh-CN.md)交叉核对。
- 当前测试是否通过：以本地实际命令输出为准，不以文档中的历史数字为准。
- 当前生产路径：以 `src/editor/document.rs`、`src/editor/window_state.rs` 和 `src/editor/persistence.rs` 为准。
- 新 CommonMark 能力：以 `src/components/markdown/commonmark/` 为准，并检查导出是否仍受 `#[cfg(test)]` 限制。

## 文档维护规则

- 改变模块所有权、坐标体系、序列化规则或生产导入路径时，必须在同一 PR 更新文档。
- 完成一个迁移阶段时，同时更新状态表、剩余门禁和测试命令。
- 不把目标、草案、shadow agreement 或单次本地结果写成“已完成”。
- 不在文档、测试 fixture 或截图中加入用户私有文档、凭据、本地配置和个人信息。
