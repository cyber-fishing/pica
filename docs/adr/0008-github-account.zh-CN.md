# ADR 0008：GitHub 账号（设备码登录、令牌存储、REST 客户端、askpass 桥）

- 状态：已接受（#216）
- 日期：2026-11-28

## 背景

Pica 要让用户不离开应用就能用 GitHub 账号：新建远端仓库、通过 Git 面板推送与拉取，并把工作区发布为 GitHub Pages 文档站（#212 的 GitHub 适配器）。这要求应用持有 GitHub 令牌，而令牌是最敏感的数据：它不能进入工作区、设置文件、git 配置、命令行参数、日志或错误信息，也不能被 Agent 或 MCP 拿到。同时，这一切必须满足既有边界：核心 crate 不含 GPUI（不变量 8），网络请求只能在后台执行（不变量 6），并遵守 #184 的网络约束（白名单域名、仅 HTTPS、超时与大小上限、不带 Cookie）。

## 决策

### 新 crate `pica-github`（无 GPUI）

`crates/pica-github` 只依赖 workspace 统一声明的 `ureq` 3（仅 `rustls`，关闭默认的 `gzip`，不启用 `cookies`、`native-tls`、`json`）、`keyring` 3（`apple-native`、`windows-native`、`sync-secret-service`、`crypto-rust`）、`secrecy` 0.10、`serde`、`serde_json` 与 `thiserror`，并加入 `scripts/check-boundaries.sh` 的无 GPUI 列表。发布检查 crate `pica-release` 复用同一 `ureq` 配置，避免两个阻塞 HTTP 客户端版本并存。`keyring` 3 在本机可以构建，因此没有改用 `security-framework` 的备选实现。Linux 构建需要 libdbus-1 开发包（`sync-secret-service` 依赖 `libdbus-sys`）。

公开 API（`pica_github`）：

- `CLIENT_ID = "Ov23liocQcpH3o674ptR"`，`SCOPES = "public_repo read:user"`。Client ID 是公开信息，可以写进代码；**没有 client secret，也不得生成或嵌入**。
- `Endpoints::github()`、测试专用的 `Endpoints::local(web, api)`（仅 `cfg(test)` 或 `test-support` 特性）、`Client`。
- 设备码登录：`start_device_flow`、`poll_device_flow`（返回 `Session`）。
- 会话：`refresh`、`user`、`create_repo`、`repo`、`pages`、`enable_pages`。
- 存储：`TokenStore`（`load` / `save` / `clear`）、`KeychainStore`、`MemoryStore`、`default_store()`。
- 错误：`GitHubError`（`thiserror`，见下文“错误与脱敏”）。

### 设备码登录

流程与 GitHub 的设备授权一致：先 `POST https://github.com/login/device/code`（表单字段 `client_id` 与 `scope`），用户在 GitHub 页面输入短码，然后轮询 `POST https://github.com/login/oauth/access_token`（`grant_type=urn:ietf:params:oauth:grant-type:device_code`）。

- 轮询间隔取 GitHub 返回的 `interval`（至少 1 秒）。`slow_down` 把间隔加 5 秒；`authorization_pending` 继续等；`expired_token` 得到 `CodeExpired`；`access_denied` 得到 `AccessDenied`；其他错误码得到 `Protocol`，消息带 GitHub 的错误码。
- 本地也记录已等待的时间，等待总和达到 `expires_in` 即停止，不再发请求。
- 轮询时的网络错误（`Network`、`Timeout`）与待授权一样，等待一个间隔后重试；连续失败最多 5 次，第 6 次失败返回 `Network`。一次断网不会中止登录。
- 取消标志在每次等待中至少每 100 毫秒检查一次；取消得到 `Cancelled`。
- 授权成功后调用 `GET /user` 取得账号，再组装 `Session`。
- 验证地址必须是 `https://github.com/` 开头的页面，否则是 `Protocol`；UI 只打开这种地址。

### 令牌与刷新

- 访问令牌在到期前 5 分钟刷新。API 调用返回 401 时，刷新一次并重试一次；第二次仍是 401 就是 `NeedsSignIn`。
- 会话只有一个槽位（`SessionSlot`）。使用会话的调用逐个进行：刷新令牌只能用一次，两个调用不能同时刷新。等待轮到自己的调用读取的是前一个调用写回的会话。
- 调用期间发生登录或退出时，调用结束后不把旧会话写回，退出的账户保持退出。
- `NeedsSignIn` 会同时清空内存中的会话和凭据库，界面退回未登录状态并提示重新登录。
- 刷新被 GitHub 拒绝（`bad_refresh_token` 或任何错误码）、或会话没有刷新令牌，结果都是 `NeedsSignIn`。
- 刷新时的网络错误保持为 `Network` 或 `Timeout`，不会把用户踢出登录；UI 可以直接重试。
- GitHub 会轮换刷新令牌。新一轮没有返回刷新令牌时，保留旧的。

### 令牌存储

- `KeychainStore` 把一个会话以 JSON 存进系统凭据库：服务名 `dev.pica.github`，账户名 `session`。macOS 用 Keychain，Windows 用 Credential Manager，Linux 用 Secret Service。同一时间只保存一个账号。
- 会话的序列化只在存储的私有记录类型中完成（`version: 1`），公开的 `Session` 没有 `Serialize`。`Debug` 输出不含令牌（`SecretString` 打印为已隐藏）。
- `default_store()`：凭据库可达时使用它，返回 `persistent = true`；不可达（Linux 上没有 Secret Service 是典型情况，但任何平台的锁定或失败也同样）时退回 `MemoryStore`，返回 `persistent = false`。内存存储只活在当前进程里，退出即失效。UI 必须提示“重启后需要重新登录”。
- 令牌不写入工作区、设置、`.git/config`、`~/.git-credentials`、命令行或日志。
- `LiveGitHub` 在后台恢复已保存的登录。macOS 启动恢复关闭钥匙串交互，探测只检查用户钥匙串是否存在，随后读取一次登录条目。需要授权或凭据无法读取时，账户菜单显示“无法读取已保存的 GitHub 登录信息”。用户可选择“恢复已保存的登录”以主动触发系统授权，也可以重新登录。恢复请求同一时间只运行一个。没有保存记录时显示未登录。
- `default_store()` 会探测凭据库，只能在后台执行器中调用。

### HTTP 客户端

- 阻塞式 `ureq` 3 加 rustls，只在后台执行器中调用，不引入第二套异步运行时。
- 每个请求 30 秒超时；响应体上限 1 MiB（超过即 `Protocol`）。
- 不跟随重定向：3xx 直接视为 `Protocol`。不带 Cookie（不启用 `cookies` 特性，没有 Cookie 存储）。不请求压缩（不启用 `gzip`）。
- 所有请求带 `User-Agent: Pica`。REST API 请求带 `Accept: application/vnd.github+json` 与 `X-GitHub-Api-Version: 2022-11-28`，令牌只放在 `Authorization: Bearer` 头里。
- 登录端点（github.com 的 OAuth 接口）改用 `Accept: application/json`，因为它们默认返回表单编码；这是对上述头部规则的唯一例外。
- 代理只对生产地址生效：通过环境变量读取；测试用的回环地址不经代理。

### 主机白名单

- 生产地址只有 `https://github.com` 与 `https://api.github.com`，每个请求构造 URL 时都校验，不符即 `InsecureEndpoint`。
- 测试服务器只允许 `http://127.0.0.1:<端口>`，并且只能通过测试构造器使用。生产构建中没有这个构造器，也没有任何 `http://` 地址。
- GitHub 返回的仓库地址（`clone_url`、`html_url`）必须在 `https://github.com/` 下，否则拒绝，避免推送被指向别处。Pages 地址只要求 `https://`。

### 错误与脱敏

- `GitHubError` 的每个变体都不含令牌。GitHub 的文本只保留其 `message`（或 OAuth 的 `error_description`），去掉控制字符，并截断到 200 个字符；原始响应体从不进入错误。
- 4xx/5xx 的映射：401 → `NeedsSignIn`；404 → `NotFound`（`repo`、`pages` 把它转为 `Ok(None)`）；422 在创建仓库时 → `NameTaken`；429 或带速率限制头的 403 → `RateLimited`；其他 403 → `Forbidden`；其余 → `Protocol`。
- 会传给 GitHub 的名称（仓库名、所有者、Pages 分支与目录）先按 GitHub 的规则校验：仓库名为 1 到 100 个 ASCII 字母、数字、`-`、`_`、`.`，且不是 `.` 或 `..`。不合规的名称在发请求之前就被拒绝，因此也不会改变 URL 路径。
- 令牌只在两处离开进程：HTTP 头（`Authorization`）和表单正文（设备码、刷新令牌），外加存储写入。每处 `expose_secret()` 都带注释。

### askpass 桥（`pica-git` 与 `pica` CLI，由 H2 实现）

本 ADR 固定设计，实现在 H2。只有调用方提供了 GitHub 令牌、且远端为 `https://` 地址时才启用。

- 子进程环境：`GIT_ASKPASS=<pica CLI 路径>`（不带参数的单一可执行路径）、`PICA_GIT_ASKPASS=1`、`PICA_GIT_ASKPASS_USERNAME=x-access-token`、`PICA_GIT_ASKPASS_PASSWORD=<令牌>`、`GIT_TERMINAL_PROMPT=0`。
- 参数：`-c credential.helper=`（清空凭据助手，什么都不会被保存）、`-c core.askPass=`（仓库本地的 askpass 不能覆盖它）与 `-c http.followRedirects=false`（令牌不会随重定向发往别的主机）。`fetch`、`pull` 另加 `--no-recurse-submodules`，`push` 另加 `--recurse-submodules=no`：子模块是主机检查没有看过的另一个地址，带令牌的子进程不递归处理它。
- CLI 启动时若 `PICA_GIT_ASKPASS=1`，只回答提示中的 URL 是 `https://github.com` 的提示（主机按 `github.com` 完全匹配，端口只能省略或为 443，URL 中至多有一个可选的 `user@`，git 会把用户名写进密码提示）：`Username for '<url>'` 输出用户名变量，`Password for '<url>'` 输出密码变量。其他主机、不带 URL 的提示或其他类型的提示，退出码 1 且不输出任何内容。不记录日志。
- 只有 git 实际联系的地址是 `github.com` 的 HTTPS 地址时才会附带令牌：协议不区分大小写，主机必须与 `github.com` 完全相等，端口只能省略或为 443，不能有用户信息（`user@`）。`insteadOf` 改写之后的地址才是判断依据，所以仓库里的 `url.<base>.insteadOf` 把 GitHub 指向别处时，令牌不会发出；推送还检查 `pushInsteadOf`，只要存在任何此类规则，直接推送就不附带令牌。
- 密码只存在于这一次 git 子进程的环境变量里。hooks 由 `core.hooksPath=/dev/null` 关闭，因此没有任何 hook 能继承这个环境。
- SSH 远端，以及用户自己的凭据助手，保持原样。

### 界面（由 H3、H4 实现）

- 唯一入口是窗口左下角的账户按钮（活动栏底部）。未登录时打开登录对话框（显示短码、复制、打开 GitHub、进度、取消）；已登录时打开账户菜单（用户名、创建仓库、发布 GitHub 文档站、退出、在 GitHub 上撤销授权）。
- 头像不下载（host 白名单只有 github.com 与 api.github.com）；显示登录名的首字母。
- “在 GitHub 上撤销授权”只是一个链接（`https://github.com/settings/connections/applications/Ov23liocQcpH3o674ptR`）。撤销 API 需要 client secret，Pica 不调用它。
- 所有文字走 `ui.yml` 的 `github:` 命名空间，中英文都要有。所有动作注册到 `ActionRegistry`。

### Agent 与 MCP

Agent 与 MCP 没有任何 GitHub 能力。`pica-mcp` 既不依赖 `pica-github`，也不依赖 `pica-git`；没有任何工具能登录、读取令牌、创建仓库或发布站点。

## 后果

- 令牌的存放、刷新与脱敏都在一个无窗口的 crate 里测试。测试只访问 `127.0.0.1:0` 上的假服务器，不接触真实网络，也不读写真实凭据库（凭据库的读写本身无法在单元测试中安全地进行，由手动验证覆盖）。
- 不支持：自定义 CA 根证书（`ureq` 使用内置的 `webpki-roots`）、头像、撤销 API、GitHub Enterprise、多账号同时登录。
- 真实的 GitHub 登录流程没有在本机验证，需要人工操作。

## 验证

`crates/pica-github` 的单元测试覆盖：设备码的每个分支（待授权、减速、过期、拒绝、取消、本地过期、错误码、验证地址、网络错误、轮询时的瞬时错误、用户查询失败）、刷新（临近过期、401 后重试一次、刷新被拒、无刷新令牌）、仓库与 Pages 的成功与错误映射、路径校验、响应大小上限、重定向拒绝、Cookie 不回送、令牌不出现在 `Debug`、错误与存储记录中，以及内存存储与凭据库不可达时的退回。
