# M2 工作区索引、异步搜索与高度缓存验收记录

> 范围：对应架构 §14 的 M2 收尾。本文记录实现边界、固定回归与本机合成基准；单次本机数据不是跨机器性能承诺。

## 1. 不可变工作区快照

`WorkspaceSession::snapshot()` 不遍历目录、不读取磁盘、不解析 Markdown，只克隆 root/config 以及打开文档的不可变 `Rope`、`SyntaxTree`、编码元数据和 revision。`WorkspaceSnapshot` 可在 GPUI background executor 或任意 headless 后台线程中消费。

`scan` 是搜索和索引共用的唯一文件可见性路径：

- 复用 `.gitignore` / hidden 配置和 use-time sandbox 检查；
- 打开文档优先使用内存中的未保存文本和 CST；
- 未打开文档在调用 `scan` 时读取并按原字节解码；
- canonical path 与可用平台上的 `(dev, ino)` 共同去重；
- 不可读、非 UTF-8 或逃逸文件进入 `skipped`，不静默当作空文件。

`WorkspaceSession::search` / `workspace_index` 保留同步 headless 便捷入口；它们只委托给同一快照实现。交互 UI 不调用这两个阻塞便捷入口。

## 2. `WorkspaceIndex`

索引按 workspace path 排序保存 `IndexedDocument`：

- `outline` 直接来自 `pica_markdown::outline`，包含层级、真实 buffer ranges、行内标题文本与 slug；
- `frontmatter` 只接受 CST 中闭合的 YAML/TOML block，复用同一 `pica-markdown` CST；`title`、`tags`、`aliases` 和自定义嵌套键值解析为 JSON。未闭合、非法或非 map frontmatter 不产生部分元数据；
- `links` 与资源诊断共用 resolved inline CST / reference definition `Destination` walker，不另写链接正则；
- 本地目标经 query/fragment 分离、Markdown unescape、百分号解码、`.` / `..` 词法规范化和 sandbox 检查后进入链接图；外部 URI、纯锚点和空目标不作为跨文件边；
- `backlinks(path)` 同时能看到指向当前缺失路径的入链；`broken_links()` 区分 `Missing` 与 `Invalid`，正常目标为 `Valid`。

当前实现是**按快照全量构建**，不是带 OS watcher 的常驻增量索引服务。打开文档复用其增量 CST，未打开文档逐文件全量解析；索引只保留元数据、outline 和链接事实，不保留未打开文档的 Rope/CST。不得把这一边界描述成已经实现持久化索引或文件监听。

## 3. 后台搜索与过期结果

`SearchPanel` 前台只捕获快照，将目录遍历、磁盘读取和 `FindState` 匹配放到 background executor：

- 每次文本变化或显式运行提升 generation；旧 query 完成后发现 generation 不符便丢弃；
- `SearchResults::open_revisions` 记录本次扫描的打开文档 revision。发布前如果文档已修改或关闭，自动用最新快照重跑，不展示旧 `BufferOffset`；
- 空 query 清空结果；非法正则仍是同一 `FindState` 返回的 `WorkspaceError::Search`；
- 磁盘文件在扫描后又被外部修改的协调仍遵循既有打开/保存指纹机制，本 issue 不把它描述成全文件系统事务一致性。

## 4. 基于 CST 的重命名引用更新

`plan_rename_references(from, to)` 流式扫描 fresh snapshot，固定每个打开文档 revision 和每个受影响未打开文档的原始字节；未受影响的文本解析后立即释放。`apply_rename_references` 在 rename 前再次检查目标冲突、revision、磁盘内容和只读状态。

- 只替换 CST `Destination` 的内部区间；可选 `<...>`、标题、query/fragment 和其他正文保持原字节；
- query/fragment 的 backslash/entity/percent 写法原样保留，包括 `&#35;` 不会被误认为实体拼写内部的普通 `#`；
- 新路径按组件比较和 rebase，避免 `notes` 错配 `notes-other`；目标移动和源文档自身移动都会重算相对路径；
- 路径中的空白、Markdown/URI 分隔符做百分号编码，保留可读 UTF-8 文件名；
- 打开文档经带 `expected_revision` 的可撤销 `Transaction` 提交并保持 `DocumentId`；未打开文档使用原 BOM/换行和原子写入；
- 文件树 UI 使用 `rename_with_references`，并对移动或编辑的打开文档发出 `DocumentChanged`；底层 `rename` 仍保留只移动目录项的行为。

跨文件更新**不是一个可回滚的跨文件事务**。预检覆盖已知冲突，但 rename 后若发生运行期 I/O 错误，先前已完成的修改不会自动回滚；错误会如实返回。以上是 M2/#16 验收时的工作区能力边界；当时 MCP `doc_rename` 尚未接入该计划。M3/#17 起，`doc_rename(update_links=true)` 把完整多文件计划显式纳入审阅提案，不再隐式追加编辑，接受前重新对账所有已打开引用文档；非事务边界保持不变。

## 5. 高度缓存宽度失效

`HeightSumTree` 增加当前 `width_epoch`，`mark_stale_except` 只写这个字段，复杂度为 `O(1)`：

- `get` / `iter` 将 epoch 不匹配的 `Measured` 动态派生为 `Stale`；
- 显式 `Stale` 和 `Estimated` 不变成 `Measured`；高度、字节和块数摘要不重写；
- `set_measured` 仍只 splice 一个 leaf；旧 epoch 的测量在切回该 epoch 时可重新成为有效测量；
- `from_blocks` 在尚未发生宽度切换前保留调用方给出的状态。

现有多 Pane 同步、DisplayMap、ScrollAnchor、结构化命令与 Vec model 属性测试继续通过。

## 6. 固定合成基准

环境：Linux，Rust 1.98.1。命令：

```bash
cargo bench -p pica-workspace --bench workspace --locked -- \
  --measurement-time 1 --warm-up-time 0.2 --sample-size 10
cargo bench -p pica-editor --bench height --locked -- \
  --measurement-time 1 --warm-up-time 0.2 --sample-size 10
```

工作区 fixture 为 257 篇磁盘 Markdown（256 篇含 frontmatter、heading、正常/缺失链接与 `needle`，另有一个 target）；高度 fixture 为 100,000 个已测量块。clone/setup 由 Criterion `iter_batched` 排除。

| 操作 | 实测中位值 |
| --- | ---: |
| 257 文档 outline + metadata + link index | 13.719 ms |
| 257 文档 `needle` 全库搜索 | 4.5514 ms |
| 同一 fixture 的 rename reference plan | 14.488 ms |
| 100,000 块 width epoch invalidation | 929.83 ps |
| 失效后读取 50 个可见块 | 10.330 µs |

这些结果证明固定基准可运行，宽度失效不再随块数线性重建；不证明任意大型工作区都满足固定时延，也不替代真实 UI 帧测量。

## 7. 回归边界与遗留项

定向测试覆盖 CJK、Emoji、空格、百分号编码、angle destination、reference definition、code span 不变、CRLF+BOM、query/fragment 实体原样保留、文件与跨层目录移动、源/目标同时 rebase、打开文档 revision 冲突、磁盘外部变更，以及 UI 旧 query 和旧 revision 回写。

M1 已记录的富 Markdown Green CST 内存预算未达项不因本轮通过而消失；本 issue 没有修改该统计口径或声称它已达标。

2026-11-25 最终代码已执行并通过：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo clippy -p pica-ui --no-default-features --all-targets --locked -- -D warnings`、`cargo test --workspace --locked -- --test-threads=1` 和 `cargo test -p pica-ui --lib --no-default-features --locked -- --test-threads=1`（181/181）。完整测试中的 shell 集成为 33/33；2 个需要本机 Pandoc 3.x 的 real-pandoc 测试按既有条件 ignored，未伪称执行。既有 `proc-macro-error2` future-incompatibility 提示未在本 issue 修改。
