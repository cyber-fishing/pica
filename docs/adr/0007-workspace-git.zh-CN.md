# ADR 0007：工作区 Git（状态、diff、提交、拉取、推送）

- 状态：已接受（#141）
- 日期：2026-11-28

## 背景

笔记工作区常常就是一个 Git 仓库。用户需要在 Pica 里看到分支与改动、查看 diff、提交，并与远端同步，而不必离开编辑器。Git 会写磁盘、联网、触发 hook 与凭据助手，所以它必须满足 `Rope` 单一事实源（不绕过 `DocumentSession`）、进程安全（无 shell、无凭据保存）和核心 crate 不含 GPUI 的既有边界。

## 决策

### 新 crate `pica-git`（GPUI-free）

`crates/pica-git` 只依赖 `thiserror`（unix 上另加 `rustix` 终止进程组），归入 `scripts/check-boundaries.sh` 的无 GPUI 核心 crate 列表。它调用系统 `git`：

- **参数数组，不经 shell。** 路径与提交信息都作为独立 argv 传递；全局固定 `--literal-pathspecs`（`*`、`[` 等只表示自身）、`-c core.fsmonitor=false`（仓库配置不能在 status 时执行程序）、`-c protocol.ext.allow=never`；diff 一律 `--no-ext-diff --no-textconv`。只读命令加 `--no-optional-locks`。
- **清空并放行白名单环境。** 只传 `PATH`、`HOME`、`USER`、`TMPDIR`、`XDG_CONFIG_HOME`、`SSH_AUTH_SOCK`/`SSH_AGENT_PID`、`GIT_SSH`/`GIT_SSH_COMMAND`、`GIT_CONFIG_*`、证书与代理变量；`GIT_DIR`、`GIT_WORK_TREE`、`GIT_ASKPASS`、`SSH_ASKPASS`、各类 token 变量一律不传。强制 `LC_ALL=C`（stderr 可分类）、`GIT_TERMINAL_PROMPT=0`、`GCM_INTERACTIVE=never`；用户未指定 ssh 时默认 `ssh -o BatchMode=yes`，口令或主机密钥提问变成失败而不是挂起。
- **超时与取消。** 读 30 秒、本地写 60 秒、联网 120 秒；子进程独占进程组，超时或 `CancelToken::cancel` 时整组 `SIGKILL`（连同 ssh）。stdout 有上限（diff 1 MiB，截断会标记），stderr 64 KiB。
- **同一仓库同一时刻只有一个 Git 写操作。** 进程级注册表按仓库根路径互斥，不同 `Repo` 句柄之间也互斥，冲突返回 `GitError::Busy`；读（status、diff）不受限。
- **不保存、不询问凭据。** 认证完全交给用户的 SSH agent 与 credential helper。认证失败（`Permission denied (publickey)`、`terminal prompts disabled` 等）映射为 `GitError::AuthenticationNeeded`，UI 提示“请先在终端里用 git 登录”。所有展示给用户的 URL 与 stderr 都经 `redact_credentials` 去掉 `user:password@` 与 http(s) token。测试验证完整流程不会在 HOME、仓库或任何位置写出凭据。

### 语义

- **工作区可以是仓库子目录。** 条目路径相对工作区；仓库其他位置的改动只计数（`outside_changes`），若其中有已暂存的，提交被拒绝（`StagedOutsideWorkspace`），避免提交用户看不到的内容。`.pica-*`（恢复草稿、会话等）永不出现。
- **拉取默认且仅 fast-forward。** 流程固定为 `fetch`、用 `rev-list --left-right --count` 判断、`merge --ff-only @{upstream}`。分叉返回 `NotFastForward{ahead,behind}`，什么都不动；绝不 merge/rebase，也不覆盖本地未提交修改（git 自身拒绝并原样报告）。成功返回变更文件列表（相对工作区、去掉 `.pica-*`）。
- **推送只执行展示过的计划。** `push_plan` 给出远端、URL、本地分支、远端分支、待推送提交数与是否将设置 upstream；用户确认后 `push(&plan)` 只运行该计划（`refs/heads/<本地>:refs/heads/<远端>`，无 `--force`）。HEAD 已换分支则 `StalePlan`。远端拒绝（非快进）为 `PushRejected`。
- **冲突。** 状态按文件列出冲突类型；提交在仍有冲突时被拒绝。每个冲突文件提供三种处理：保留本地、采用远端（对一方已删除的情况用 `git rm`，rebase 中自动交换 ours/theirs 的含义）、手动编辑磁盘上的冲突标记后暂存。没有三方合并 UI。
- **身份。** git 没有配置 `user.name`/`user.email` 时返回 `IdentityMissing`，Pica 不伪造作者。

### UI（`pica-ui/src/git/**`）

侧栏新增 Git 面板（活动栏末位图标，经 `components` 门面绘制）。面板只持有一个 `GitPanel` 实体，把动作以事件交给 `WorkbenchView`：

- **提交与拉取前先保存**：`WorkbenchView` 先走现有 `save_all`（原子保存、冲突检查）。任何保存失败则整个动作中止，不提交、不拉取。
- **拉取后走现有外部变更流程**：对每个被拉取改动的文件调用既有 `refresh_from_disk`；干净文档在原位重载，有未保存修改的文档进入既有 dirty-conflict 与 recovery 路径，缓冲区从不被静默覆盖。
- **推送需要人工确认**：面板显示“远端 URL / 本地分支 → 远端分支 / 提交数”，点击确认后才执行。无自动提交、自动同步或定时推送。
- 所有 Git 调用在后台线程运行，面板在运行时禁用写按钮并提供取消。

### Agent / MCP

Agent 与 MCP 没有任何 Git 写工具：`pica-mcp` 不依赖 `pica-git`。未来若提供，必须作为独立能力单独审阅（人工确认 commit/push）。

## 后果

- 核心逻辑在 `pica-git` 中可无窗口地用临时裸仓库做端到端测试：初始化、添加远端、提交、推送、第二个克隆推送、快进拉取、拒绝非快进、冲突、CJK/emoji/空格路径、子目录工作区、无仓库、无远端、认证不可用、超时、取消、单写者、凭据不落盘。
- `GIT_SSH_COMMAND` 在未设置时被默认为 BatchMode；仅依赖 `core.sshCommand` 配置的用户若需要自定义 ssh，应通过环境变量 `GIT_SSH_COMMAND` 提供。
- 首版不支持：子模块、stash、分支切换/创建、选择性 hunk 暂存、rebase 拉取、三方合并 UI。
