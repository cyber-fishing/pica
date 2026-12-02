# ADR 0010 · 发布适配层（`pica-publish`）

状态：已接受（#212 第二期）。

## 背景

#142（`pica-git::Publisher`）与 #216（GitHub 文档站）各有一条发布流程，目标、设置表单和确认界面都写死在各自的代码里。#212 要求新增一个发布目标只需实现一个适配器，设置表单、预览和发布由界面统一生成。

## 决策

### 新增无 GPUI 的 `pica-publish`

允许的 Cargo 边：`pica-export`、`pica-git`、`pica-settings`、`pica-workspace`（登记在 `scripts/check-workspace-dependencies.py`；`pica-ui` 依赖它）。它封装已有实现，不重写：站点构建仍是 `SiteJob`（`SiteRequest` 由 `pica-ui` 迁入本 crate），暂存与推送仍是 `pica_git::Publisher`。

### `PublishTarget`

```text
kind() / name()          稳定的种类名与界面字符串键
capabilities()           整站/单篇、可更新、上传媒体、主题模式、离线预览、引导流程
schema()                 ConfigSchema：字段（文本、网址、选择、开关、密钥）、必填、高级、一次性
defaults(context)        新目标的初始设置
describe(values)         列表里的简短名称
preview(run, values)     离线：读取工作区、检查设置，不联网
plan(run, values)        只读：新增/修改/删除了什么，可读取目标，绝不写入
publish(run, plan)       唯一写入目标的一步，返回 Receipt（远端 ID、网址）
sign_in_command(values)  可选：目标需要登录时给用户复制的终端命令（Git 目标为 `git ls-remote -- '<远端>'`）
```

- `PublishService` 先用目标的 schema 校验设置（未知键、类型、必填、选择项、公开 http(s) 网址），目标只会收到符合自己表单的值；一次性字段（例如“替换分支历史”）和高级字段（例如“严格模式”）都不会被记住，查找已发布映射时也先去掉它们，所以带这类选项的再次发布仍是更新。
- 状态文件可能随仓库提交、由他人伪造，因此不受信任：任何入口（发布面板、“发布网站…”、向导本身）用记住的值打开表单前都经 `Registry::restore` → `ConfigSchema::restore`——一次性与高级字段一律回到 schema 初值（绝不来自文件），其余值必须通过 `validate`，否则向导改用默认值并显示原因。面板标题由 `describe(恢复后的值)` 计算，从不显示文件里的 `name`（它可以写 `origin:gh-pages` 而远端指向别处）；设置无效的目标只能移除。
- 失败分类：`PublishError::kind()` 给出与目标无关的 `FailureKind`（需重新预览、需认证、被拒绝、上传超时、读取超时、地址含凭据、其他）。界面只依赖这一分类和目标的 `sign_in_command`，不匹配 `GitError`，也不读取任何目标的设置键。
- `plan` 返回的 `PlanHandle` 只有生成它的目标能打开；丢弃它即释放私有构建目录。
- 取消用 `Cancellation`（同时停止站点构建与 git 子进程）。部分失败用 `PublishError::Partial { done, .. }` 带回已送达的条目，服务把它们记入映射，重试时是更新而不是重复创建。

### 状态：`.pica-publish/state.json`

- 由 `pica-workspace`（`WorkspaceSession::{read,write}_publish_state`）读写：沙箱检查；`.pica-publish` 文件夹必须是普通文件夹、`state.json` 必须是普通文件，二者是符号链接时一律拒绝（即使指向工作区内，例如 `state.json -> ../README.md` 不会让发布替换 README）；读取核对打开的文件与检查时是同一文件，经 `take(4 MiB + 1)` 封顶；写入原子替换目录项本身。`.pica-*` 名称不进文件树、不导出、不发布。
- 写入一律是 `StateStore::update`（读-改-写）或 `StateStore::remove`，在进程内按工作区加锁串行（应用是每用户单实例），两个同时结束的发布不会丢记录；内容没变时不写。
- 它是记住发布目标的唯一位置。旧版本的 `.pica-publish.toml` 在第一次读取状态时迁入（无效记录丢弃），保存成功后删除；之后不再写它。
- 内容：已配置目标（种类、名称、设置）、上次结果（时间、成败、网址、简短信息）、本地笔记路径到远端 ID/网址的映射。`StateStore` / `PublishState::rename_note` 让笔记或文件夹改名后映射仍然对得上。
- 文件损坏或版本更新时报错并保持原文件，不会静默覆盖；它不阻止发布（回执提示“未能记住”）。

### 凭据

`CredentialStore`（get/set/delete）是唯一接口，实现应为系统钥匙串；没有钥匙串时 `MemoryCredentials` 仅存内存，退出即清除。桌面端整个进程共用一个 `MemoryCredentials` 和一个内置注册表（`shell::site_publish::{registry, service}`），会话内输入一次即可。目前两个内置适配器都不读取密钥（见下），保留 `MemoryCredentials` 是因为它就是接入 `PublishContext` 的进程级存储：第一个需要密钥的适配器无需再改上下文或界面接线；它有自己的测试，假博客目标的测试也经由它断言密钥不落盘。不提供明文或“加密文件”存储。密钥字段永远不能进入 `ConfigValues`（校验直接拒绝），测试断言凭据不会出现在工作区任何文件和回执里。Git 目标仍使用用户自己的 SSH agent / 凭据助手，GitHub 账号经 askpass 桥，不经过本接口。

### 首批适配器

- `git-remote`（`GitRemoteTarget`）：迁自桌面“发布网站…”的 `Source/Destination/Comparison`，行为与安全属性不变——私有克隆、一次一个提交、默认仅 fast-forward、`replace_history` 需两次确认、带凭据的地址被拒、推送命令跟随设置页（#222）。目标本身不再写任何记录，结果只由服务记入发布状态。
- `github-pages`（`GithubPagesTarget`）：GitHub 文档站（#216）是注册目标，能力声明 `guided_flow`；其步骤（登录、查找或创建仓库、构建、计划、确认、推送、开启 Pages、Pages 补救）与账号对话框交织，仍由 `pica-ui` 的 `github/docs_site` 引导流程执行，成功后记入发布状态。通用 `plan/publish` 对它返回 `GuidedFlowOnly`。

### 界面

- 活动栏新增“发布”面板：列出已配置目标（标题由恢复后的设置计算）、上次结果/时间/网址，提供“发布”“预览”按钮（后者仅对支持离线预览的目标）、“移除”（确认后调用 `StateStore::remove`，只忘记设置与结果，不动已发布内容）和“添加发布目标”。
- 统一向导：选择目标 → 按 schema 生成的设置表单 → 离线预览 → 读取差异并确认（替换历史再确认一次）。进度、取消沿用既有对话框与 `work::observe`。文件菜单、命令面板、Git 面板的“发布网站…”打开同一个向导，预选 Git 远端并填入发布状态里最近一次成功的 Git 远端目标（`PublishState::latest`）。Git 面板与设置页显示的“上次发布”也来自它；设置页“清除”移除该目标（连同旧版记录），之后“发布网站…”和发布面板都不再预填；选 GitHub 文档站（向导里或面板上）则直接交给其引导流程（任务中心），不打开向导。发布成功后刷新 Git 面板与发布面板；发布面板只在从隐藏变为显示时重新读取状态。

## 未包含（后续）

- 静态站点生成器源码适配器（Hugo、Hexo、Jekyll、MkDocs、VitePress、Docusaurus 等）与站点主题映射（#212 第 3 期）。
- 静态托管 API（Netlify、Vercel、Cloudflare Pages、S3 兼容、SFTP）及其网络层 ADR（第 4 期）。
- 博客与文档平台（WordPress、Ghost、MetaWeblog、Halo、Hashnode、DEV、Confluence、语雀、飞书）（第 5 期）。
- 本地主题库与主题包、“用站点样式预览”（第 6 期）；插件适配器（第 7 期）。
- 系统钥匙串的 `CredentialStore` 实现与向导里的密钥输入框（第一个需要密钥的适配器引入）；单篇“发布到…”入口与单篇已发布状态；工作区重命名自动调用 `rename_note`（现有适配器是整站发布，不使用笔记映射）。
- 取消发布（unpublish）：两个内置适配器都不支持，接口、能力位与服务方法已移除，避免无人调用且未按目标映射限定范围的代码。第一个支持它的适配器引入时再加回，并须只撤下该目标 `notes` 映射中的远端 ID、经 `Run` 传入恢复后的设置。
- GitHub 文档站的 `plan/publish` 尚未从 `pica-ui` 引导流程迁入本 crate。

## 验证

`crates/pica-publish` 的 headless 测试用 fake 博客目标覆盖：生成计划不写入、再次发布是更新、改名后映射仍对、取消、部分失败后重试、schema 校验与恢复（伪造的 force/高级值被忽略、伪造名称不显示）、并发记住不丢记录、旧记录迁移一次、移除目标、凭据不落盘、状态损坏不覆盖；Git 适配器用本地裸仓库覆盖离线预览、确认后才建分支、旧计划被拒、发布范围变化、凭据地址被拒、登录命令的 shell 引号。`pica-workspace` 覆盖状态文件/文件夹为工作区内符号链接时拒绝读写且不改动被指向的文件。
