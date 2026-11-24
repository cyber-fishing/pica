# Pica 技术设计文档

本目录描述 **Pica 最终要实现的编辑器架构**，而不是当前功能清单。目标设计是后续实现和审查的依据；当前代码与目标之间的差异集中放在附录，不让历史实现反过来定义最终架构。

文档中的“必须”“不得”是架构约束，“可以”表示允许替换的实现策略。模块和类型名用于对齐现有代码，不代表目标能力已经全部落地。

## 目标设计阅读顺序

1. [原生 Markdown 编辑器目标架构](architecture.zh-CN.md)
   定义统一语法前端、Native Document、DocumentTree、Block 投影、GPUI 测量、诊断、坐标、撤销和导出之间的最终关系。
2. [Markdown 统一语法前端技术设计](markdown-frontend.zh-CN.md)
   定义 lossless lexer、CommonMark/GFM/Pica 分层 Parser、CST、Native Adapter、Raw fallback、源码分析和序列化映射。
3. [协作与开发指南](../CONTRIBUTING.md)
   只负责开发流程、实际测试命令、当前已知失败和提交要求，不是产品目标架构。

## 核心结论

```text
Markdown Source Buffer
        │
        ▼
Lossless Lexer + CommonMark/GFM/Pica Parser
        │
        ▼
统一 SyntaxDocument
  CST + tokens/trivia + SourceSpan + references + diagnostics
        │
        ├─────────────────────────────┐
        ▼                             ▼
Native Document Adapter          Source Analysis Adapter
        │                             ├─ 字面源码高亮
        ▼                             ├─ 精确诊断范围
DocumentTree                     └─ hover / 跳转 / AI JSON
  BlockRecord + InlineTextTree
        │
        ▼
Block Presentation
  普通渲染 / 临时编辑投影 / 字面源码
        │
        ▼
宽度感知测量 + 视口挂载 + GPUI 原生绘制
```

最重要的约束是：

> **在编辑器内部，同一份 Markdown 只由统一语法前端判断语义。原生渲染、源码高亮、诊断和编辑映射消费同一份分析结果，不得各自通过字符串扫描重新猜测语法。独立导出后端必须与这套语义保持一致。**

## 目标与现状必须分开

- “目标架构”说明系统最终怎样工作。
- “实施状态”只说明某项目前落地到哪里，不构成降低目标的理由。
- CommonMark 官方测试通过，不等于 Native Document、编辑交互和生产迁移完成。
- Raw fallback 是保真机制，不是语法错误，也不是永久回避原生支持的理由。
- HTML 测试渲染器只验证标准语义；GPUI 原生编辑器才是产品渲染目标。

## 当前实现的非规范性说明

截至 2026-11-24，生产导入仍由 `src/editor/document.rs` 负责；统一 CommonMark CST 已达到官方 652/652 语义基线，Native Adapter 仍限于测试内部。当前块测量、临时投影和块级诊断已经具备部分目标形态，但高亮和诊断仍未完全切换到统一 CST。

这些差异只用于安排迁移，不影响前两篇目标设计中的最终约束。实际可运行的验证命令和已知失败见 [CONTRIBUTING.md](../CONTRIBUTING.md)。

## 文档维护

- 改变目标数据流、模块所有权、坐标体系或诊断策略时，先更新目标设计，再实施代码。
- 实现偏离目标时，必须记录是临时迁移适配还是设计变更；不得悄悄把临时方案写成最终约束。
- 完成迁移只更新实施状态，不应把目标章节改写成某个版本的现状快照。
- 私有文档、截图、凭据和个人配置不得进入文档或测试 fixture。
