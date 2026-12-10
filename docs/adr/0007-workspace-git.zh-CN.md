# ADR 0007：工作区 Git 能力边界（现为站点发布专用内部引擎）

- **状态**：**部分接替（2026-12-10）** — 面向用户的侧栏 Git 面板、`git` 插件与「设置 → Git」界面已移除，由内置内容寻址备份引擎 `pica-sync`（`backup_sync` 插件，见 [统一媒体库与嵌入式备份设计](../managed-assets.zh-CN.md)）取代；**`pica-git` 及其进程安全契约保留，专门服务于静态站点发布（`pica publish-site` / `pica-publish`）与 GitHub 文档站发布**。
- 原日期：2026-11-28（#141）

## 背景

笔记工作区常常就是一个 Git 仓库。用户需要在 Pica 里看到分支与改动、查看 diff、提交，并与远端同步，而不必离开编辑器。Git 会写磁盘、联网、触发 hook 与凭据助手，所以它必须满足 `Rope` 单一事实源（不绕过 `DocumentSession`）、进程安全（无 shell、无凭据保存）和核心 crate 不含 GPUI 的既有边界。

## 决策

### 核心 crate `pica-git`（无 UI 框架依赖）

`crates/pica-git` 只依赖 `thiserror`（unix 上另加 `rustix` 终止进程组），归入 `scripts/check-boundaries.sh` 的无 UI 叶子 crate 列表。它调用系统 `git`：

- **参数数组，不经 shell。** 路径与提交信息都作为独立 argv 传递；全局固定 `--literal-pathspecs`（`*`、`[` 等只表示自身）、`-c core.fsmonitor=false`、`-c core.hooksPath=/dev/null`（仓库里的任何 hook 都不运行）、`-c commit.gpgSign=false`、`-c protocol.ext.allow=never`；提交与推送另加 `--no-verify`；远端名与引用放在 `--` 之后，远端名含前导 `-`、空白或控制字符时拒绝；diff 一律 `--no-ext-diff --no-textconv`。只读命令加 `--no-optional-locks`。
- **清空并放行白名单环境。** 只传 `PATH`、`HOME`、`USER`、`TMPDIR`、`XDG_CONFIG_HOME`、`SSH_AUTH_SOCK`/`SSH_AGENT_PID`、`GIT_SSH`/`GIT_SSH_COMMAND`、`GIT_CONFIG_*`、证书与代理变量；`GIT_DIR`、`GIT_WORK_TREE`、`GIT_ASKPASS`、`SSH_ASKPASS`、各类 token 变量一律不传。强制 `LC_ALL=C`（stderr 可分类）、`GIT_TERMINAL_PROMPT=0`、`GCM_INTERACTIVE=never`；用户未指定 ssh 时默认 `ssh -o BatchMode=yes`，口令或主机密钥提问变成失败而不是挂起。
- **拒绝会执行程序的仓库配置。** 每次 status/diff/写操作前读取仓库本地配置（`git config --local --list -z`，启用 worktree 配置时再读 `--worktree`），只要出现 `filter.*.clean/smudge/process`、`credential.helper`/`credential.*.helper`、`remote.*.uploadpack/receivepack/vcs`、`core.gitProxy/sshCommand/askPass/alternateRefsCommand`、`diff.*.command/textconv`、`diff.external`、`merge.*.driver`、`gpg.program`/`gpg.*.program` 或 `include.path`/`includeIf.*.path`（include 可引入以上任何一项），即返回 `UnsafeRepoConfig{key}`（只含键名，不含值）并不再操作该仓库。用户全局与系统级的 credential helper 不受影响。测试用写标记文件的脚本验证 clean 过滤器、pre-commit/commit-msg/post-commit/post-merge/pre-push hook 与仓库级 credential helper 都不会运行（并以裸 git 作对照证明它们本来会运行）。
- **超时与取消。** 读 30 秒、本地写 60 秒、联网 120 秒；子进程独占进程组，超时或 `CancelToken::cancel` 时整组 `SIGKILL`（连同 ssh）。stdout 有上限（diff 1 MiB，截断会标记），stderr 64 KiB。
- **同一仓库同一时刻只有一个 Git 写操作。** 进程级注册表按仓库根路径互斥，不同 `Repo` 句柄之间也互斥，冲突返回 `GitError::Busy`；读（status、diff）不受限。
- **不保存、不询问凭据。** 认证完全交给用户的 SSH agent 与 credential helper。认证失败（`Permission denied (publickey)`、`terminal prompts disabled` 等）映射为 `GitError::AuthenticationNeeded`，UI 提示“请先在终端里用 git 登录”。所有展示给用户的 URL 与 stderr 都经 `redact_credentials` 去掉 `user:password@` 与 http(s) token。测试验证完整流程不会在 HOME、仓库或任何位置写出凭据。唯一例外是 GitHub 账号的 HTTPS 令牌（#216）：它只经 askpass 桥（`pica` 命令行的 `PICA_GIT_ASKPASS` 模式）进入单个 git 子进程的环境变量，仅保存在内存中，子进程同时清空用户的 credential helper 与 `core.askPass`，不写入仓库配置、凭据助手或任何文件。

### 推送命令：`git push` 或 `git send-pack`（#222）

有些机器的安全监控会拦截或告警任何 `git push`。设置页的 **Git** 分类（`settings.toml` 的 `[git] push_command`，默认 `"push"`）决定 Pica 用哪个命令推送；**Pica 里的每一次推送都跟随它**：Git 面板、`pica publish-site` 与 GitHub 文档站（后两者都经 `pica-git::Publisher`）。`pica-git` 用 `GitConfig::with_push` 表达这一选择，自己不读设置；调用方在每次操作开始时取已保存的值，所以保存设置后立即生效，无需重启。

`git send-pack` 是 `git push` 底层的传输命令。`SendPack` 模式的规则：

- **先算出 git 真正会推送到的地址。** 配置的远端用 `git remote get-url --push -- <名称>`（`pushurl`、`insteadOf`、`pushInsteadOf` 都由 git 解析）；裸 URL（发布）按 git 的规则由 Pica 应用用户配置里的 `url.<base>.pushInsteadOf`（优先）与 `insteadOf`（最长前缀匹配）。`send-pack` 自己不做任何改写，所以必须先把地址算对，推送的目的地才与 `git push` 一致。
- **够不着就拒绝，绝不退回 `git push`。** `send-pack` 没有 HTTP(S)、FTP 传输，也不走 remote helper。地址不是 SSH、`git://`、本地路径或 `file://` 时返回 `PushTransportUnsupported`（只带协议名，不带地址），此时还没有运行任何推送。检查发生在**计划阶段**：`Repo::push_plan` 在确认对话框之前，`Publisher::plan` 在 fetch 之前，`Publisher::check_target` 让 GitHub 文档站在查找仓库之后、构建与创建仓库之前停下。
- **同一条约束。** `git send-pack --quiet [--force-with-lease=refs/heads/<分支>:<基线>] -- <地址> <提交>:refs/heads/<分支>`：参数数组、同一套环境白名单、`Kind::Network` 的超时与取消；它不运行 pre-push hook。远端拒绝（非快进、租约失效）的输出同样在 stderr，仍归类为 `PushRejected`。
- **补上 `git push` 会做、`send-pack` 不做的本地簿记（仅 Git 面板）。** 推送成功后记录 upstream（原有逻辑），再把远端跟踪分支移到已推送的提交；跟踪分支由 git 自己给出（`git for-each-ref --format='%(upstream)'`），fetch refspec 映射不到时没有跟踪分支可移。与 git 一样，跟踪分支移不动不算推送失败。
- `Push` 模式的代码路径不变，仍是 `git push --quiet --no-verify -- …`。

**已知限制。** GitHub 文档站默认用 HTTPS 加令牌，`send-pack` 无法连接；除非用户配置把 `https://github.com/` 改写成 SSH（例如 `url."git@github.com:".insteadOf`），否则该流程在 `send-pack` 模式下于创建仓库之前被拒绝并说明原因。HTTPS 令牌（askpass 桥）在 `send-pack` 模式下用不上，也不会被带出。

### 语义

- **工作区可以是仓库子目录。** 条目路径相对工作区；仓库其他位置的改动只计数（`outside_changes`），若其中有已暂存的，提交被拒绝（`StagedOutsideWorkspace`），避免提交用户看不到的内容。`.pica-*`（恢复草稿、会话等）永不出现于列表，但已暂存的 `.pica-*` 条目，以及源路径在工作区外（或为 `.pica-*`）的已暂存重命名，同样计入 `outside_staged` 并阻止提交。
- **拉取默认且仅 fast-forward。** 流程固定为 `fetch`、用 `rev-list --left-right --count` 判断、`merge --ff-only @{upstream}`。分叉返回 `NotFastForward{ahead,behind}`，什么都不动；绝不 merge/rebase，也不覆盖本地未提交修改（git 自身拒绝并原样报告）。成功返回变更文件列表（相对工作区、去掉 `.pica-*`）。
- **推送只执行展示过的计划。** `push_plan` 给出远端、URL、本地分支、远端分支、待推送提交数与是否将设置 upstream；计划同时记录当时的 HEAD 提交 id；用户确认后 `push(&plan)` 只运行该计划，推送的是 `<提交 id>:refs/heads/<远端>`（无 `--force`），HEAD 已换分支或已前进则 `StalePlan`。首次推送需要设置 upstream 时，推送成功后由 `git config` 写入 `branch.<本地>.remote/merge`。远端拒绝（非快进）为 `PushRejected`。
- **冲突。** 状态按文件列出冲突类型；提交在仍有冲突时被拒绝。每个冲突文件提供三种处理：保留本地、采用远端（对一方已删除的情况用 `git rm`，rebase 中自动交换 ours/theirs 的含义）、手动编辑磁盘上的冲突标记后暂存。前两种会覆盖工作区文件，因此：只在 merge/rebase/cherry-pick/revert 进行中提供（stash pop 的冲突没有两侧，只能编辑后“标记为已解决”，`resolve` 返回 `NoOperationInProgress`）；UI 先二次确认，再走与提交相同的“先保存打开的文档”路径；覆盖前用 `git hash-object -w --no-filters` 把当前文件原样存为 Git 对象，结果提示显示其 id（`git cat-file -p <id>` 取回）。没有三方合并 UI。
- **身份。** git 没有配置 `user.name`/`user.email` 时返回 `IdentityMissing`，Pica 不伪造作者。

### 历史说明：已移除的桌面 Git 面板（`pica-ui/src/git/**`）

早期版本曾在侧栏提供面向用户的 Git 面板用于手动提交与拉推，但对于含大量图片/音视频的知识库体验笨重。2026-12-10 起已移除桌面 Git 面板，日常笔记备份与多端同步由 `pica-sync` 承担；`pica-git` 的全部进程安全规则（参数数组、环境白名单、拒绝危险仓库配置、超时/取消、单写者、凭据脱敏与不落盘、HTTP(S) `git remote-https`/`remote-http` 支持）继续保护静态站点与 GitHub 文档站的内部推送流程。

### Agent / MCP

Agent 与 MCP 没有任何 Git 写工具：`pica-mcp` 不依赖 `pica-git`。未来若提供，必须作为独立能力单独审阅（人工确认 commit/push）。

## 后果

- 核心逻辑在 `pica-git` 中可无窗口地用临时裸仓库做端到端测试：初始化、添加远端、提交、推送、第二个克隆推送、快进拉取、拒绝非快进、冲突、CJK/emoji/空格路径、子目录工作区、无仓库、无远端、认证不可用、超时、取消、单写者、凭据不落盘。
- `GIT_SSH_COMMAND` 在未设置时被默认为 BatchMode；仅依赖 `core.sshCommand` 配置的用户若需要自定义 ssh，应通过环境变量 `GIT_SSH_COMMAND` 提供。
- 首版不支持：子模块、stash、分支切换/创建、选择性 hunk 暂存、rebase 拉取、三方合并 UI。
