# 飞书云空间原生 Markdown 同步

> 对应 issue：#183（原生 `.md`）、#325（在线 Docx / 知识库）。
> 当前交付：原生 `.md` 的同步核心与桌面连接检查（#183）；在线文档的导入、再次拉取与合并、推送、新建和桌面界面（#325，见第 12 节）。普通测试使用 fake transport / 脚本化 fake CLI。原生 `.md` 的桌面同步界面、链接已有文件的初始工作流与真实账户验收仍由 #183 跟踪。

## 1. 目标与边界

Pica 将当前本地 Markdown 与飞书云空间中作为普通文件保存的原生 `.md` 文件建立持续链接，并由用户显式执行创建、链接、立即同步、diff/冲突审阅和解除链接。

同步不是 `ExportFormat`，也不是一次性的 `ExportReport`。持续链接由三方状态、远端版本和本地 `Rope` 事务共同维护。

首版不包含：在线 Docx / Wiki Docx、Pandoc 或 DOCX 转换、Block API、媒体附件同步、实时协同、自动击键上传、批量同步、MCP/Agent 自动同步、权限或 owner 修改。

## 2. 模块所有权

新增无 GPUI 的 `pica-lark`：

| 模块 | 责任 | 明确禁止 |
| --- | --- | --- |
| `cli` | 固定 argv、stdin、`--as user`、私有 cwd、环境白名单、deadline/cancel、有界输出、JSON envelope | shell 拼接、raw API、任意注入参数、读取工作区配置 |
| `remote` | `FileToken` / `RemoteVersion` / `AccountId`、history 分页、可验证远端快照 | 把展示 `tag` 当 version；把 fetch 与无关联 version 拼成“原子快照” |
| `merge` | Base/Local/Remote 精确比较、相对 Base 的编辑区间、三方合并与冲突 | last-write-wins、重叠区自动覆盖、CRLF/LF 规范化 |
| `plan` | 冻结 Rope/revision/hash、计划身份、写前/写后核对、首次链接决策 | 用开始后的新编辑污染旧计划；把运行期 Revision 当持久身份 |
| `store` | 用户级私有链接、Base 正文和竞态恢复记录；权限、原子替换、有界读取/清理 | 写入工作区/Git、保存 CLI 凭证、记录日志正文 |
| `session` | 将批准的拉取/合并结果作为一个 `DocumentSession::commit` 提交 | 后台直接覆盖 Rope 或本地文件、静默 `mark_saved` |

`pica-lark` 可以依赖 `pica-buffer` 与 `pica-editor`，不得依赖 GPUI。桌面通过 `pica-ui` 调用 `pica-lark`。`pica-markdown` 仍是唯一 Markdown parser；diff 和合并只处理文本及编辑区间，不重新解释 Markdown 语法。

在「设置 → 飞书」可填写官方 `lark-cli` 的绝对路径，留空时使用 PATH。点击「检查连接」才会在后台检查版本，并调用 `lark-cli auth status --json --verify` 核验当前账号。检查可以取消，返回的账号和授权结果只显示在当前设置窗口。持久化的 `[feishu]` 表只有 `cli_path`。

## 3. CLI 安全合约

调查基线为 `larksuite/cli` **v1.0.100**。代码对已核实的 create/fetch/overwrite/version-history 及账户探测形状建立 fixture。仍需单独验收真实安装与登录；后续的指定版本正文和 diff 调用需要核实合约。

所有云端操作固定以参数数组执行，并显式带 `--as user`：

```text
markdown +create     --name <name.md> --content - --as user
markdown +fetch      --file-token <token> --as user
markdown +overwrite  --file-token <token> --content - --as user
drive +version-history --file-token <token> [--cursor <cursor>] --as user
```

- create/overwrite 的 Rope chunks 直接写 stdin，正文不进入 argv；fetch 不使用 `--output`。
- 每次调用使用新建、空、任务私有的工作目录，绝不把 workspace 当 cwd。
- `env_clear` 后只传递官方 CLI 需要的用户配置、证书、代理和系统运行环境；所有可覆盖身份、token、endpoint 或命令行为的变量默认丢弃。CLI 自己管理 App Secret、access/refresh token、device code。
- stdout/stderr 并发读取并继续排空管道；保留字节有硬上限，截断是错误，绝不解析前缀。stdin 写失败、超时、取消、非零退出和损坏 JSON 分别分类。
- Markdown 和版本命令解析版本化 JSON envelope，云端 envelope 的 `identity` 必须为 `user`。账户探测使用官方 `auth status --json --verify`，该命令返回独立的状态对象。错误结果保留结构化 type/subtype/code，不把原始 stderr、正文或凭证写日志。
- 正文、JSON、diff、历史页数/条数、运行时间、快照重试和恢复记录均有界。进程超时/取消在 Unix 杀死整个进程组并回收；其他平台只能保证杀死直接子进程。stdin/stdout/stderr 辅助任务拥有自己的句柄和冻结 Rope，不做无界 scoped join；即使非 Unix 后代继承并保持管道打开，调用也会在 drain 上限内报错返回，但不能谎称该后代已被终止。

## 4. 远端快照不是原子分布式事务

`+fetch` 不返回 version。首个可测试协议为：

```text
history(latest) → fetch(content) → history(latest)
```

三次调用必须满足：token/name 一致、name 以 `.md` 结尾、content 是严格 UTF-8、fetch 的 size 与真实字节及 history size 一致、前后 latest version 与版本条目身份一致。任一条件不满足则以有限次数重试；仍失败则不产生 Base。

该协议能识别读取前后的版本变化，但**不宣称是远端原子读**。服务端一致性、读取期间删除/恢复和历史可见性仍受官方 API 语义约束。核实指定版本 `+version-get` 后，应优先以 version 定位准确正文，并保留同样的大小和身份核对。

历史使用长数字字符串 `version`，不使用展示序号 `tag`。分页 cursor 原样回传，检测重复 cursor，并限制页数和版本总数。

## 5. 账户、文件身份与链接

每条持久链接保存：

- 随机生成的稳定 `LinkId`、canonical workspace root 和 canonical local path；
- 经独立账户探测验证的非敏感 `AccountId`（必要时含 tenant 标识）；
- `file_token`、`file_name`、`remote_kind = native_markdown`；
- Base 的精确正文、SHA-256 和远端 version；
- 最近实际同步的本地内容 hash；运行期 Revision 只作诊断信息，不作重启后身份。

账户标识组合 CLI 返回的品牌、App ID 和 app 范围内的用户 Open ID。高层创建和覆盖在实际写入前要求账户探测同时报告用户身份、可用状态及服务端验证成功。缺少明确账户或探测失败时请求停止。账户变化、token/name 不符、非 `.md`、基线损坏或 canonical path 变化均进入 `RelinkRequired`，不得写入。上游状态合约见 [v1.0.100 的 auth status 源码](https://github.com/larksuite/cli/blob/v1.0.100/cmd/auth/status.go)，真实账户仍需单独验收。

本地 rename 必须显式更新同一个 `LinkId` 的 canonical path；不能按同名文件自动重连。本地或远端删除都不自动删除另一侧。

## 6. Base / Local / Remote 三方状态

所有决策先比较精确字节，SHA-256 只作为计划和存储索引，不代替相等性判断：

| 条件 | 决策 |
| --- | --- |
| Local = Base 且 Remote = Base | `UpToDate` |
| 只有 Local 改变 | `PushRequired` |
| 只有 Remote 改变 | `PullRequired` |
| 双方都改变，编辑区间兼容 | `MergeRequired(Result)` |
| 双方独立收敛到同一新正文 | `Converged`，只推进 Base |
| 重叠修改、同点不同插入 | `Conflict` |
| 正文、行数或 hunk 数超出硬预算 | `ResourceLimit`，不能误报为 relink |
| Base / 账户 / 类型 / 文件身份无效 | `RelinkRequired` |

合并后的 Base 必须是本轮已验证的 **Remote 正文和 version**，而不是尚未推送的合并结果；`last_local_hash` 单独记录本地合并结果。这样下一轮会产生 Push，不会再次 Pull 并丢掉本地编辑。

三方合并先分别计算 Base→Local 和 Base→Remote 的非相等编辑批次：

- 完全相同的编辑去重；
- 不相交的范围编辑可以共存；相邻但不重叠的范围不视为冲突；
- 插入落在另一侧修改范围内（含边界）或两个不同插入位于同一点时，保守进入冲突；
- 一侧未变化时直接采用另一侧精确字节；
- 合并只拼接原始行字节，行尾属于行内容，不做 Unicode、BOM、CRLF/LF 或尾部换行规范化；
- 冲突返回区间元数据，不自动写冲突 marker，不伪造无冲突结果。

首次链接不同文件时没有共同祖先：用户必须显式选择 Keep Local、Keep Remote 或提供手工合并结果。该一次性选择可以建立“以被替换侧为 Base”的单边计划，但不能称为三方自动合并。**当前核心切片尚未实现链接已有文件的 planner/executor**，因此没有暴露未接线的 `InitialResolution` API；上述规则是后续初始链接工作流必须满足的合约。

## 7. 本地 Buffer-First 计划

计划开始时冻结 O(1) `Rope` clone、`Revision`、内容 hash、Base 和 Remote。计划在后台只读这些快照。

拉取或合并获得用户批准后：

1. 再次比较当前 `Revision` 和精确 Rope；任一不符则旧计划失效；
2. 使用一个 full-range `TextEdit`、`UndoPolicy::Boundary`、`TransactionOrigin::Agent { client: "feishu-sync" }` 调用 `DocumentSession::commit(..., expected_revision)`；
3. 由既有 session 广播 edits 给所有 Pane，映射选区、IME marked range、ScrollAnchor 和高度树；结果是一笔 Undo；
4. 验证提交后的 Rope 与批准结果一致；
5. 只有提交成功才推进 Base。最终保存以完整旧 record 为期望值执行 `compare_and_save`，在同一进程内锁中重新读取并比较 LinkId、账户、token、name、canonical path、Base 等全部字段；旧计划不得覆盖较新的链接记录。Base 持久化失败不回滚已经生效的文本事务，必须返回包含新 revision 的明确错误，保留下次对账所需旧 Base；
6. 不调用 `mark_saved` / `mark_saved_at`，不直接写磁盘。拉取后的 dirty 与显式/自动保存继续沿用现有保存、外部修改和崩溃恢复语义。

`replace_from_disk` 不用于飞书拉取，因为它会改变 saved revision、清除 tracked selections 且没有 expected revision。

## 8. 创建、推送、拉取与恢复

### 8.1 从本地创建

用户确认发送标题和正文后，以冻结 Rope 调用 `+create`。create 成功不代表基线完整：还要取得 §4 的可验证快照，并确认正文与冻结 Rope 完全相同，才保存链接/Base。否则保留恢复信息并报告验证失败，不能显示同步成功。即使正文验证已经成功，record 构造或私有存储失败也必须保留 observed snapshot 和 attempted body；不能因本地保存失败而丢失已经创建的远端文件线索。

### 8.2 推送

1. 高层操作先核实当前账户；重新读取私有 record，比较完整身份并重新验证 canonical location；重新获取 Remote，精确确认它仍等于计划 Remote；
2. 用户明确确认本地 revision/hash、账户和 file token；
3. 将冻结 Rope chunks 经 stdin 传给 `+overwrite`；
4. 接收返回的新 version，再取得可验证快照；
5. 返回 version、最终快照 version、冻结正文和 size 全部一致后，再检查版本历史：新 version 必须恰好是计划 Remote version 的直接后继。只有最终正文正确、但中间覆盖了协作者版本时，也必须视为失败；
6. 以完整旧 record 为期望值执行条件替换后才推进 Base。Base 对应实际发送的冻结 Rope，而不是发送期间用户继续编辑的新 Rope；record 在写后已变化或 Base 保存失败时，receipt 和 observed snapshot 同样进入恢复记录；
7. 任一核验失败都保留旧 Base，并保存 attempted body、计划版本、receipt（若有）和可获得的 observed snapshot，进入 `VerificationFailed` 或明确的存储错误。

写前核对不是 CAS：最后一次检查与 overwrite 之间仍可能有协作者写入。写后核对也存在检查之后的竞态窗口。本功能不承诺绝对阻止并发覆盖，只提供可检测的不一致、版本历史和恢复资料；不自动 revert/delete。

overwrite 返回传输错误时，远端可能已经改变。可以尽力读取 observed snapshot 供恢复，但没有完整 receipt + 写后核验时不得报告成功或推进 Base。

### 8.3 拉取/合并

只读快照形成计划，用户批准后走 §7 的唯一事务。单纯 Pull 或双方收敛时，Base 推进到批准结果及计划 Remote version；**Merge 时 Base 只推进到计划 Remote 正文/version，本地合并正文仅记录 hash，下一轮必须 Push**。后续本地新编辑不会错误地进入这次 Base。

## 9. 私有同步存储

存储根由桌面宿主放在平台用户数据目录下，而非 workspace：

- root 拒绝 symlink；Unix 为 `0700`，临时文件和最终记录为 `0600`；
- 每个链接一份版本化 record，链接元数据和 Base 正文在同一次同目录 tempfile + sync + rename 中替换；
- 读取先检查 metadata，再以 limit + 1 有界读取；拒绝未来版本、损坏 hash、非法 canonical path、非法 version/token 和超限记录；
- 链接数、单正文、单记录、恢复条数、恢复 bundle 总数和总字节均有硬上限；空间不足时失败，不静默淘汰活跃链接。最多 64 个恢复 bundle，防止第 65 个失败 create 令恢复列表整体不可用；
- 同一个 `SyncStore` 的 clones 共享操作 mutex，链接/字节预算的 check-and-write 与完整 record 的 compare-and-save 均在锁内完成；这只是进程内保护，不冒充跨进程分布式锁；
- 解除链接只删除该 `LinkId` 的私有 record 和用户明确清理的恢复记录，不删除本地/远端文档，也不删除存储目录中的未知文件；
- record 不包含 CLI 凭证。错误和 Debug 不输出正文、文件 token、账户 token 或 device code。

Base 是额外私人正文副本。设置/UI 后续必须说明位置、生命周期和清理入口。

## 10. 状态、串行与 UI 后续边界

文档级状态至少包括：`NotLinked`、`Checking`、`UpToDate`、`LocalChanges`、`RemoteChanges`、`Conflict`、`ResourceLimit`、`Syncing`、`VerificationFailed`、`RelinkRequired`、`Error`。

同一 OS 用户、同一 `file_token` 的任务必须通过共享单写者串行；双击、多个窗口和多个本地链接都不能并发覆盖。任务只由显式“立即同步”启动，MCP/Agent 没有同步 tool。

后续 GPUI 接入必须复用 ActionRegistry、后台 executor、文档通知和 SettingsManager，提供创建链接、链接已有、立即同步、Base/Local/Remote/Result diff、冲突操作和解除链接。覆盖远端与解除链接前显示影响；冲突不能只提供“覆盖”。中英文、长 CJK、长 diff、720×480、慢网络、只读权限及键盘可达性需要真实渲染验收。

## 11. 验证层级

1. **普通单元/集成测试**：fake transport、临时 fake CLI 可执行文件和合成文本；无真实网络。覆盖 argv/stdin/env/cwd、结构化错误、损坏/超大输出、超时/取消、孤儿管道写端有界返回、history 分页与直接版本链竞态、lone-CR/CRLF/LF 与连续两轮三方合并、CJK/emoji/长行、计划 stale、canonical rename/delete、完整 record 身份变化、单事务/Undo/dirty、多 Pane、写后 Base 保存失败恢复、并发私有存储与全局恢复上限。
2. **GPUI 集成测试**：所有文档状态和冲突操作、跨窗口串行、窄窗口和 i18n。当前尚未实现。
3. **真实 CLI/账户验收**：独立 opt-in，核实 v1.0.100+ 的版本、账户探测、version-get/diff、scope、原生 `.md` 类型、双客户端竞态和重启恢复。当前未运行，不得以 fake 结果代替。

## 12. 在线文档（Docx / 知识库，#325）

在线文档与第 1–11 节的原生 `.md` 是两种远端：`SyncRecord.remote_kind = docx`，`file_token` 是 Docx 的 `document_id`，`file_name` 是标题，`base.remote_version` 是整数 `revision_id`，额外的 `docx.source_url` 保存用户给的链接（已去掉 query 和 fragment）。两种链接共用同一个私有存储、`LinkId`、条件替换和恢复记录；Agent 与 MCP 仍没有任何飞书写入工具。

### 12.1 模块（`pica-lark::docx`，全部无 GPUI）

| 模块 | 责任 |
| --- | --- |
| `transport` / `cli_docs` | `DocxTransport`：`docs +fetch --doc-format markdown`、`+media-download`、`+create`、`+update --command overwrite --revision-id`。参数数组、`--as user`、私有 cwd、有界输出；媒体与待上传文件通过任务私有目录交换 |
| `normalize` / `scan` | 对 CLI 输出做规范化：`<title>` 变成元数据；行首的 `\- ` 还原成列表标记；定位 `![…](https://feishu.cn/file/<token>)` 与 `<figure><source …/></figure>`。围栏代码不处理；只作用于远端文本，从不改用户本地内容 |
| `localize` / `media` | 经 `MediaSink` 下载媒体并改写成相对链接；文件名保留 CJK/emoji/空格，并在名字里带 token（图片 `<token>.<ext>`，视频与附件 `<名字>.<token>.<ext>`），所以再次拉取不重复下载。有单文件、总量、数量上限，可取消，超限或不可用的媒体保持在线引用并写入报告 |
| `front` | front matter：导入时写带引号的 `title`，推送时读回 |
| `sync` | 以 revision 判断远端是否变化（不变就不下载、不比较文本），再用 `decide` 做 Base/Local/Remote 三方判定；`DocxPull::apply` 与原生同步共用单事务提交 |
| `push` / `upload` / `loss` | 覆盖已链接文档的计划：列出覆盖可能丢失的富内容、要求逐类确认、`--revision-id` 乐观锁、写后核对新 revision |
| `create` | 用本地笔记新建文档，本地图片与视频随同一次写入上传，核对后保存链接 |

宿主边界：`pica-workspace::MediaFiles` 是可跨线程的工作区媒体句柄（沙箱校验、原子写入、永不覆盖），`pica-ui` 把它适配成 `MediaSink` 与 `LocalMediaResolver`。`pica-lark` 不依赖 `pica-workspace`。

### 12.2 导入后的本地形态

```markdown
---
title: "项目 进度 🙂"
---

**阶段目标**

- 完成导入
![前 80 个字符…](assets/feishu/<document_id>/<token>.png) <!-- feishu-alt: 完整的长描述 -->
<td>![演示 录屏.mp4](<assets/feishu/<document_id>/演示 录屏.<token>.mp4>)</td>
```

- 媒体统一放在工作区的 `assets/feishu/<document_id>/`，链接相对笔记所在目录；含空格的路径用 `<…>` 目的地。视频改写为 Pica 的媒体 embed（ADR 0004）；其他附件改写为普通链接。
- 超过 80 个字符的 alt 截短，原文保存在紧随其后的 `<!-- feishu-alt: … -->` 注释里（`-->` 会被替换）；推送时注释被还原成 alt。
- 嵌在 HTML `<table>` 里的视频被替换成同样的 embed 文本；原始块级 HTML 表格仍是 Pica 里的原始 HTML，embed 不会在表格里渲染。这是已知限制。

### 12.3 再次拉取、推送与新建

- **拉取**：先取最新 revision。与 Base 相同则远端视为没有变化，只比较本地与 Base（本地改动 → 可推送）。不同则下载新媒体、规范化，再做三方判定：只有远端改 → 拉取；不相交 → 合并；相交 → 冲突，由用户整体选择“保留我的笔记”或“采用飞书的版本”；两边不改文字但 revision 变了 → 只重设 Base。合并结果不会成为 Base：Base 仍是远端正文与 revision，所以下一轮必然提示推送。冲突的按块选择仍待接入现有差异审阅界面。
- **推送（覆盖）**：计划只在远端 revision 等于链接 Base 时生成，否则拒绝并提示先拉取。计划列出远端当前文档中覆盖可能丢失的内容：视频与附件、含媒体的表格、画板、电子表格、多维表格、同步块、会话卡片、任务、评论。用户必须逐类确认（`OverwriteApproval`），确认只对应这一份计划。执行前再次取 revision；写入使用 `--revision-id <Base>`；写后再取指定 revision，新 revision 必须大于 Base 且与回执一致，否则保留旧 Base 并写恢复记录。来自该文档的媒体以 token 引用写回，不重新上传；新的本地媒体放进任务私有目录，用 `@./media/<n>.<ext>` 随写入上传。取消后不写任何内容。
- **新建**：`create_document` 以 `--title` 传标题，正文里的本地图片与视频一起上传，随后核对新 revision 并保存链接（Base 是实际发送的文本）。核对或保存失败时返回 `CreatedUnlinked`，提示用户按链接重新关联。
- push 之后下一次拉取：因为 Base 是已发送的本地文本而飞书会重新排版，所以只有在远端 revision 确实变化时才会出现文本差异，不会无故报告“远端有更新”。

### 12.4 桌面入口

命令面板与文件树右键菜单：从飞书导入…、与飞书同步、解除飞书链接。导入、检查、应用与推送都是 TaskCenter 任务（有进度和取消）；覆盖前有确认框，冲突有两个整体选项，解除链接前先确认。CLI 缺失或未登录时给出指向“设置 → 飞书”的提示。

### 12.5 尚未完成与未验证

- 链接**已有**在线文档到**现有**笔记（首次链接没有共同祖先，需要 Keep Local/Keep Remote 的一次性选择）、查看差异、同步状态指示（已同步 / 本地有改动 / 远端有更新 / 冲突）、新建在线文档的界面（选择文件夹或知识库位置）、冲突的按块审阅：核心或部分核心已具备，界面未接入。
- 对真实 lark-cli 1.0.100 的未验证假设：`+media-download --output ./download` 无扩展名时的自动补全；`+update --revision-id` 对过期 revision 的拒绝行为（核心另有客户端检查）；`@./media/…` 本地引用在 `--content -` 的 stdin 内是否生效；覆盖时 `<title>`、`<img token>`、`<figure><source token>` 的复用是否保留原媒体。这些只能由真实账户验收确认。
