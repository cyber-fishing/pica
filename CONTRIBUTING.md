# 参与 Pica 开发

欢迎协作。改动代码前请先了解 Pica 的架构契约，并严格按照 Cargo Workspace 边界做小步、可验证的提交。

## 1. 文档入口

开发前建议按以下顺序阅读：

1. [技术设计总索引](docs/README.md)
2. [核心契约与性能基线](docs/core-contract.zh-CN.md)
3. [系统架构设计](docs/architecture.zh-CN.md)
4. [Markdown 增量语法前端](docs/markdown-frontend.zh-CN.md)
5. [工作区、CLI 控制面与 AI 语义内核](docs/mcp-server.zh-CN.md) 与 [Agent CLI Skill](skills/pica/SKILL.md)
6. [统一媒体库与嵌入式备份设计](docs/managed-assets.zh-CN.md)

任何涉及数据流、模块边界、坐标系、增量失效或诊断契约的改动，必须同步更新 `docs/`。

## 2. 分支与提交规范

1. 从最新 `main` 切出聚焦单一主题的小分支：`feat/...`、`fix/...`、`docs/...`、`refactor/...`。
2. 提交信息使用简洁英文前缀，例如 `feat(markdown): compress blank-line CST nodes`、`fix(ui): activate existing tab on sidebar click`。
3. 合并后及时清理临时分支（仓库主干长期仅保留 `main` 与历史归档 `archive/main-gpui`）。
4. 不提交 `target/`、`dist/`、个人配置、凭据、崩溃日志（如 `debug.txt`）或未经授权的私有文档。

## 3. Workspace 边界红线

Workspace（20 个 Crate）的依赖方向由 [`scripts/check-boundaries.sh`](scripts/check-boundaries.sh) 机械校验（规则详见 [系统架构设计](docs/architecture.zh-CN.md) 与 [核心契约](docs/core-contract.zh-CN.md)）：

- 整个 Workspace **禁止任何 GPUI 依赖**，且**仅 `pica-ui` 与 `pica-desktop` 允许链接 Rune**。
- `pica-workbench` 必须保持零 UI 框架依赖，负责纯应用状态、插件门控、任务注册表（含 `TaskActor`）、动作注册表与 i18n；`pica-ui` 只负责事件映射、副作用调度与界面渲染，不复制产品规则。
- `pica-ui` 中的 `rune-kit` 必须保持 `default-features = false`（禁止引入 `markdown` / `pulldown-cmark`）；文档正文必须直接由 `DocumentSession` 与 `pica-markdown` CST 驱动，禁止用 `rune::TextEdit` 维护第二份正文副本。
- `pica-markdown` 不得执行文件 IO 或网络请求，全仓库禁止第二套 Markdown 解析器或基于正则的 Markdown 字符串预处理。
- 不得跨层传递裸 `usize` 坐标，必须显式区分 `BufferOffset` 与 `DisplayOffset` / `DisplayPoint`。
- 除单一隔离的零依赖平台输入源叶子 Crate `pica-input-source`（`unsafe_code = "deny"`，仅允许 `macos` / `windows` 子模块内受审公开 OS API FFI）外，其余 19 个 Crate 强制 `unsafe_code = "forbid"`，并保持 `pica-ui --no-default-features`（关闭可选 `rune-highlights` 高亮）干净编译与通过测试。
- 严禁在任何 `poll()` 轮询函数内部同步调用 Rune `Waker`（会造成主线程 0 ms 无限自唤醒与 macOS 遮挡帧卡死）。

## 4. 改动检查矩阵

| 修改范围 | 必须验证 |
| --- | --- |
| `pica-buffer`（`Rope` / `Transaction` / Undo） | UTF-8 / UTF-16 / 行号摘要一致性、BOM / CRLF / Emoji / Grapheme 边界、CoW Undo/Redo 与 `saved_revision` |
| `pica-markdown`（Lexer / CST / 诊断 / QuickFix） | 无损拼接还原、CommonMark 652/652、GFM / Pica（含 `highlight`、`glossary`、CJK 强调）/ Frontmatter 开关隔离、块级非级联诊断、增量 vs 全量同构 Fuzz |
| `pica-editor`（`DocumentSession` / `PaneState` / 投影 / 命令 / 格式化） | `BufferOffset ↔ DisplayPoint` 双向映射、IME 组合态冻结、多窗格选区同步、嵌套容器与 2D 表格命令、跨折叠查找替换、无损格式化幂等 |
| `pica-workspace`（工作区 / 文件树 / 搜索 / 媒体库 / 空目录清理） | `DocumentRegistry` 规范路径去重、`.gitignore` 过滤、全局搜索内存优先、`.pica-assets` 分类入库 / 并行收纳 / CST 孤立清理、空目录保护清单、重命名更新相对链接 |
| `pica-sync`（本地 / S3 / WebDAV 内容寻址备份） | 内容寻址去重、增量快照与恢复、可选加密与密钥隔离、孤立块 GC、网络/路径失败不损原工作区 |
| `pica-cli` / `pica-ipc` / `pica-mcp`（CLI 控制面与语义引擎） | Live-first 本地 IPC 与无头自动回退、`--json` 输出、`expected_revision` 冲突拒绝、路径沙箱、`read-only` / `inline-review` / `review-required` / `auto-apply`、多模态按原序阅读与结构化检索 |
| `pica-workbench`（无 UI 工作台核心） | 纯状态转换、6 个官方插件启停门控（`backup_sync`、`github`、`github_manager` 默认开启；其余 3 项默认关闭）、`TaskActor` 与任务清理生命周期、i18n 键全覆盖、零 Rune 依赖 |
| `pica-export` / `pica-publish` / `pica-git` / `pica-github` | CST → Pandoc JSON AST、随包运行时校验与两阶段 PDF、免 Pandoc 便携 Markdown 导出（`--assets-dir`）、静态站缓存与隐藏范围、内部 Git 推送安全与凭据不落盘、稳定版本检查（`pica-github::release`） |
| `pica-lark`（飞书同步） | fake CLI 参数数组与环境白名单、版本快照、三方合并、原子恢复存储与单事务 Rope 集成 |
| `pica-pdf` / `pica-media` | 多页与旋转页几何、内容探测与大小上限、三端打包解包冒烟 |
| `pica-ui`（Rune 桌面宿主） | 紧凑启动器键盘流与窗口缩放生命周期、已打开文件跳转已有标签/分屏、三层通知粒度与紧凑任务中心、`DocumentStyleSheet` 零重叠审计（`layout_audit`）、无头性能回归（`perf_tests`）、`i18n_keys` 测试、`scripts/pica-visual-check.py` 8 场景 GPU 视觉回归 |

## 5. 测试与质量门禁

代码合入前必须在本地通过完整门禁 `./scripts/check.sh`：

```bash
./scripts/check.sh
```

涉及 `pica-ui` 界面、排版、主题、通知或窗口壳层的改动，必须额外运行 GPU 视觉回归脚本并人工审视关键截图：

```bash
python3 scripts/pica-visual-check.py --build
```

- 默认测试不访问真实网络或外部账号：Git 推送路径通过 `pica_git::testing::push_shim()` 在本地裸仓库验证；如需验证真实 `git push`，在允许推送的环境中运行 `scripts/check-git-push-tests.sh`。
- 绝不通过注释测试、降低断言或隐藏失败来制造“通过”。

## 6. 隐私与安全

- 不绕过系统权限控制；私有文档、截图、日志与个人配置不得提交到仓库；
- 所有外部可执行程序（随包 Pandoc / Typst、系统 `git`、`lark-cli`）一律使用参数数组调用，禁止 shell 字符串拼接。

## 7. PR 要求

PR 描述应简洁写明：

1. 解决的 Issue 编号与改动目标；
2. 涉及的 Crate 与模块边界；
3. 对增量同构、坐标映射、无损保存或布局零重叠的影响；
4. 实际执行的验证命令与完整结果（含 `./scripts/check.sh` 与视觉检查结果）；
5. 尚未覆盖的边界或待真机验收项；
6. 若改变了用户可见能力，同步更新 [能力状态清单](docs/feature-status.zh-CN.md)、`README.md`、双语 `website/` 文档与 [`skills/pica/SKILL.md`](skills/pica/SKILL.md)（纯内部改动请加 `no-docs-needed` 标签；由 `scripts/check_docs_parity.py` 与 CI `Check PR documentation sync` 守护）；
7. **防同源共谋人工复核**：如本 PR 修改了状态图拓扑（`state_graph/catalog/`、`pica-sync/src/state_graph.rs`）、`observe()` 投影（`graph_bridge.rs`、`overlay_graph.rs`）、覆盖率/文件/不变量棘轮基线，或放宽/删除了既有不变量，必须在 PR 说明中显式单列原因并经人工确认。
