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
capabilities()           整站/单篇、可更新、可取消发布、上传媒体、主题模式、离线预览、引导流程
schema()                 ConfigSchema：字段（文本、网址、选择、开关、密钥）、必填、高级、一次性
defaults(context)        新目标的初始设置
describe(values)         列表里的简短名称
preview(run, values)     离线：读取工作区、检查设置，不联网
plan(run, values)        只读：新增/修改/删除了什么，可读取目标，绝不写入
publish(run, plan)       唯一写入目标的一步，返回 Receipt（远端 ID、网址）
unpublish(run, ids)      撤下指定远端条目
```

- `PublishService` 先用目标的 schema 校验设置（未知键、类型、必填、选择项、公开 http(s) 网址），目标只会收到符合自己表单的值；一次性字段（例如“替换分支历史”）不会被记住，查找已发布映射时也先去掉一次性字段，所以带一次性选项的再次发布仍是更新。
- `plan` 返回的 `PlanHandle` 只有生成它的目标能打开；丢弃它即释放私有构建目录。
- 取消用 `Cancellation`（同时停止站点构建与 git 子进程）。部分失败用 `PublishError::Partial { done, .. }` 带回已送达的条目，服务把它们记入映射，重试时是更新而不是重复创建。

### 状态：`.pica-publish/state.json`

- 由 `pica-workspace`（`WorkspaceSession::{read,write}_publish_state`）读写：沙箱检查、符号链接拒绝、原子替换、4 MiB 读取上限。`.pica-*` 名称不进文件树、不导出、不发布。
- 内容：已配置目标（种类、名称、设置）、上次结果（时间、成败、网址、简短信息）、本地笔记路径到远端 ID/网址的映射。`StateStore` / `PublishState::rename_note` 让笔记或文件夹改名后映射仍然对得上。
- 文件损坏或版本更新时报错并保持原文件，不会静默覆盖；它不阻止发布（回执提示“未能记住”）。

### 凭据

`CredentialStore`（get/set/delete）是唯一接口，实现应为系统钥匙串；没有钥匙串时 `MemoryCredentials` 仅存内存，退出即清除。桌面端整个进程共用一个 `MemoryCredentials` 和一个内置注册表（`shell::site_publish::{registry, service}`），会话内输入一次即可。不提供明文或“加密文件”存储。密钥字段永远不能进入 `ConfigValues`（校验直接拒绝），测试断言凭据不会出现在工作区任何文件和回执里。Git 目标仍使用用户自己的 SSH agent / 凭据助手，GitHub 账号经 askpass 桥，不经过本接口。

### 首批适配器

- `git-remote`（`GitRemoteTarget`）：迁自桌面“发布网站…”的 `Source/Destination/Comparison`，行为与安全属性不变——私有克隆、一次一个提交、默认仅 fast-forward、`replace_history` 需两次确认、带凭据的地址被拒、推送命令跟随设置页（#222）。成功后仍写工作区的 `.pica-publish.toml` 旧记录，供 Git 面板与设置页“清除”继续使用。
- `github-pages`（`GithubPagesTarget`）：GitHub 文档站（#216）是注册目标，能力声明 `guided_flow`；其步骤（登录、查找或创建仓库、构建、计划、确认、推送、开启 Pages、Pages 补救）与账号对话框交织，仍由 `pica-ui` 的 `github/docs_site` 引导流程执行，成功后记入发布状态。通用 `plan/publish` 对它返回 `GuidedFlowOnly`。

### 界面

- 活动栏新增“发布”面板：列出已配置目标、上次结果/时间/网址，提供“发布”“预览”按钮（后者仅对支持离线预览的目标）和“添加发布目标”。
- 统一向导：选择目标 → 按 schema 生成的设置表单 → 离线预览 → 读取差异并确认（替换历史再确认一次）。进度、取消沿用既有对话框与 `work::observe`。文件菜单、命令面板、Git 面板的“发布网站…”打开同一个向导，预选 Git 远端并填入 `.pica-publish.toml` 记住的上次设置（设置页清除后不再预填，与迁移前一致）；选 GitHub 文档站（向导里或面板上）则直接交给其引导流程（任务中心），不打开向导。发布成功后刷新 Git 面板与发布面板；发布面板只在从隐藏变为显示时重新读取状态。

## 未包含（后续）

- 静态站点生成器源码适配器（Hugo、Hexo、Jekyll、MkDocs、VitePress、Docusaurus 等）与站点主题映射（#212 第 3 期）。
- 静态托管 API（Netlify、Vercel、Cloudflare Pages、S3 兼容、SFTP）及其网络层 ADR（第 4 期）。
- 博客与文档平台（WordPress、Ghost、MetaWeblog、Halo、Hashnode、DEV、Confluence、语雀、飞书）（第 5 期）。
- 本地主题库与主题包、“用站点样式预览”（第 6 期）；插件适配器（第 7 期）。
- 系统钥匙串的 `CredentialStore` 实现与向导里的密钥输入框（第一个需要密钥的适配器引入）；单篇“发布到…”入口与单篇已发布状态；工作区重命名自动调用 `rename_note`（现有适配器是整站发布，不使用笔记映射）。
- GitHub 文档站的 `plan/publish` 尚未从 `pica-ui` 引导流程迁入本 crate。

## 验证

`crates/pica-publish` 的 headless 测试用 fake 博客目标覆盖：生成计划不写入、再次发布是更新、改名后映射仍对、取消、部分失败后重试、取消发布、schema 校验、凭据不落盘、状态损坏不覆盖；Git 适配器用本地裸仓库覆盖离线预览、确认后才建分支、旧计划被拒、发布范围变化、凭据地址被拒。
