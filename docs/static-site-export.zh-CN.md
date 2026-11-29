# 静态站点导出与发布

本文说明 #140（把工作区导出为可部署的静态站点，实现位于 `crates/pica-export/src/site/`）与 #142（把站点发布到 GitHub Pages 或任意 Git 远端，实现位于 `crates/pica-git/src/publish/`，命令 `pica publish-site`）。两者都不依赖 GPUI。

## 1. 管线

```text
工作区文件树（尊重 .gitignore、隐藏文件、.pica-*）
  └─ 每个 .md：pica-markdown CST → Pandoc JSON AST
       ├─ 图片 / 音视频 / 公式 / Mermaid：沿用便携导出的资源暂存（assets/pica-<hash>.*）
       ├─ AST 上的 Link 节点改写为目标页面的相对 .html URL（不扫描 Markdown 文本）
       └─ 随包 Pandoc HTML writer（与单文件导出同一 ExportEnvironment 与沙箱子进程环境）
  └─ 生成页：index.html（文件夹树）、404.html、sitemap.xml、.nojekyll、.pica-site
```

整条管线只有一个 Markdown 解析器；Pandoc 只接收 `--from=json`；不查找系统 Pandoc。

## 2. 站点模型

`SiteJob::plan()` 与 `SiteJob::run()` 使用同一个 `PageMap`，预览与写盘不会各算各的链接。

- 页面输出路径：`笔记/周报 🙂.md` → `笔记/周报 🙂.html`。同一输出路径（不同扩展名、仅大小写不同、与 `index.html`/`404.html`/`sitemap.xml` 等保留名相撞）按排序顺序加 `-2`、`-3` 后缀。
- 链接：相对目标经百分号解码、词法规范化后查页面表（精确匹配优先，其次唯一的大小写变体）；命中则写成相对 URL（逐段百分号编码，CJK/emoji/空格均转义）并保留 `?query#fragment`。指向存在的非页面文件时复制到 `assets/`；其余（不存在、越出工作区、隐藏、过大）保持原样并报告 `BrokenLink`。
- 锚点：AST 的标题 id 就是 `pica_markdown::outline` 的 slug；指向目标页面不存在的 slug 报告 `MissingAnchor`。
- 资源：本地图片/媒体越界、缺失、过大只报告 `SkippedResource`；原始 HTML 图片策略同 #200。
- baseURL：`https://user.github.io/repository/` 这类绝对地址。页面与资源链接始终是相对路径，因此根域名与子路径下都可用；baseURL 只用于 `sitemap.xml` 的 `<loc>` 与 404 页（从任意深度访问，所以用 baseURL 的路径部分作根）。没有 baseURL 时不生成 sitemap。
- 不含 wiki-link 映射：Pica 的解析器没有 wiki-link 语法。
- 文件夹页：根目录和每个含页面的文件夹都生成 `index.html`，这些路径都是保留名。用户自己的 `index.md` 会改名为 `index-2.html`。

### 2.1 页面外观（#228）

交互形态参考 [quiet-md](https://github.com/s1dashu/quiet-md)（MIT，© 2026 s1dashu）的文件夹卡片。样式由 Pica 自己实现，没有复制 quiet-md 的代码。所有结构都是 Pandoc AST 的 `Div`/`Span`/`Link`/`Image` 加 class，文字都作为 `Str` 节点由 Pandoc 转义。外观全部来自 `crates/pica-export/src/site/site.css`：不含脚本，不加载外部字体或资源，跟随系统的浅色/深色设置，窄屏下侧边栏折叠到顶部，卡片变为两列。

- **框架**：每一页都分为左侧边栏和右侧内容区。
  - 侧边栏顶部是站点名，下面是文件夹/笔记树。通往当前页的文件夹会展开，当前页高亮；收起其余文件夹依赖 CSS `:has()`，不支持该选择器的浏览器会一律收起。
  - 内容区依次是面包屑、正文和上一篇/下一篇（按输出顺序）。
- **笔记页**：
  - front matter 里的 `title` 从元数据中移出，放进正文开头的 `h1.title`，这样 Pandoc 模板就不会在框架外再输出一个标题块。
  - 脚注改写成正文里的编号引用，脚注内容作为列表放在正文末尾，保证它们都在框架内。
- **文件夹页**：标题加"N items"，下面是卡片网格。
  - 子文件夹卡片由三部分组成：带左上角标签的背板，最多三张叠放的纸（最前面一张显示标题、摘要和首图，后两张是只有横线的空白纸），以及磨砂前板（上面写文件夹名和条目数）。
  - 笔记卡片是一张纸，标题写在下方。
  - 整张卡都可以点击：卡片的第一个子元素是一个链接，用 CSS 拉伸覆盖整张卡。
- **预览数据**：标题来自 front matter、首个标题或文件名；摘要取第一段，截到 180 个字符；首图只取已暂存到 `assets/` 的本地图片。这些都从导出用的同一份 AST 读取，不另外解析 Markdown。
- **`site.json`**：每个站点在根目录写一份摘要，内容包括 `schema`、`generator: "Pica"`、标题、页数、文件夹数，以及前三页的 paper（标题/摘要/图片）。键的顺序固定，所以两次导出字节一致。docs 总览页读回这些摘要时会做校验：长度有上限，去掉控制字符，图片路径必须是 `assets/` 下的普通相对路径，`schema` 或 `generator` 不对的摘要整个忽略。

## 3. 输出安全

- 输出目录必须不存在、为空，或带 `.pica-site` 标记（上一次站点导出写入）；其他目录（笔记、仓库检出）一律拒绝，永不合并覆盖。标记是 JSON，逐一列出 Pica 生成的每个文件：重新导出前文件夹里若出现任何不在清单里的文件（`CNAME`、`netlify.toml` 等）或任何 `.git`，一律拒绝并列出几个陌生条目，什么都不删；替换时先把旧目录整体挪开、再核对一遍清单，发现新来的文件就原样还回去。
- 工作区本身、它的任何上级目录、以及工作区内部的任何目录都不能作为输出（站点永远不会写进笔记所在的树）；符号链接按真实路径比较。
- 页面链接到的非 Markdown 文件只有出现在工作区文件树里（遵守 `.gitignore`、隐藏文件与 `.pica-*`）才会被复制；被忽略的文件只报告为“已略过”，不会发布。
- 页面 `<title>`（`pagetitle`）写进 AST 的 `meta`（字符串），不经 `--metadata` 的 YAML 解析，所以标题 `true`、`1.0`、`null` 不会变类型。
- 发布用的私有克隆用 `GIT_DIR`/`GIT_WORK_TREE`/`GIT_CEILING_DIRECTORIES` 显式指定，且 `.git` 必须是真实目录、`rev-parse --absolute-git-dir` 必须等于它，否则拒绝（不会被外层仓库劫持）；缓存目录以 0700 创建。
- 站点先写到输出旁的暂存目录，再重命名到位；已带标记的目录先被整体移到备份，失败时恢复。取消、超时、失败和 `--strict` 的拒绝都不留下输出或暂存。
- 两次导出的字节完全一致：页面、资源按内容哈希命名，没有时间戳，所有清单都排序。

## 4. 使用

```text
pica export-site --workspace <DIR> -o <OUT> [--base-url https://user.github.io/repo/]
                 [--title 名称] [--theme light|dark] [--no-nojekyll] [--strict] [--dry-run]
```

`--dry-run` 只列出将写入的文件。警告（`broken link`、`missing heading`、`resource left out`）逐行打印，默认不影响退出码；`--strict` 在有任何警告时失败且不写任何内容。桌面端在文件树右键菜单提供“导出为网站…”：先保存未保存的文档，选择文件夹，后台导出，完成后以 toast 报告页数、资源数与警告数。

## 5. 测试

`crates/pica-export/tests/site.rs` 用假 `ExportEnvironment`（把 AST JSON 写到 Pandoc 应写的位置）覆盖：CJK/emoji/空格文件名、CRLF、子文件夹链接、断链与缺失锚点（只报告）、`--strict`、资源越界/隐藏/被忽略、预览（dry run）、`.gitignore`/隐藏/`.pica-*`、字节确定性、输出安全、取消。`crates/pica-cli/tests/export_site.rs` 通过假的随包运行时跑真实二进制。`crates/pica-export/tests/real_pandoc.rs::a_static_site_through_real_pandoc` 为 `#[ignore]`，需要 `PICA_TEST_EXPORT_RUNTIME`。

## 6. 发布到 Git（#142）

```text
pica publish-site --workspace <DIR> [--remote <URL>] [--branch gh-pages] [--subdir docs]
                  [--base-url URL] [--replace-history] [--yes] [--cache-dir DIR]   （另含 export-site 的构建选项）
```

流程：构建站点（同 §4，在临时目录）→ `Publisher::plan` → 打印“远端 / 分支（及文件夹）/ 新增·修改·删除数量与路径”→ 人工确认（`--yes` 或在提示后输入 `y`）→ `Publisher::push`。未确认时以退出码 2 结束且远端不变。远端默认取工作区仓库的 `origin`（只读 `git remote get-url`）；GitHub 远端会据此推出 `https://owner.github.io/repo/` 作为默认 baseURL。

- **不碰工作区仓库。** 提交发生在 Pica 数据目录下按“远端+分支”命名的私有克隆里（`--cache-dir` 可改）；工作区的 HEAD、索引、工作树不被读写（测试比对前后 HEAD、`status`、`.git/index` 字节）。
- **一次发布一个提交，信息确定。** `Publish site <树 id 前 12 位> (+新增 ~修改 -删除)`。作者取用户的 git 配置，缺省为 `Pica <pica@localhost>`，不会因没有身份而失败。无变化（目标已是此站点）时不提交、不推送。
- **快照一致。** 计划把站点暂存进私有克隆并记录树 id；`push` 只提交该树，克隆已变（再次 plan）则 `StalePlan`。
- **不删除非 Pica 文件。** 已发布文件清单保存在分支内的 `.pica-published`（`--subdir` 时在该文件夹内）；只有清单里列出而新站点已没有的文件会被删除，`CNAME`、README 等外部文件保留。清单是不受信输入：非规范相对路径、`..`、`.git` 一律忽略；克隆工作树中的符号链接（包括 `docs` 本身是链接）使发布失败（`UnsafePublishPath`），写入与删除都不会越出克隆。
- **推送默认普通 fast-forward。** 目标分支在计划之后被外部更新则 `PushRejected`，重新计划即可。`--replace-history` 才会生成无父提交并 `--force-with-lease=refs/heads/<分支>:<计划时的提交>`（远端再移动仍会拒绝）；默认关闭，计划里显著标出。
- **推送命令跟随设置（#222）。** `pica publish-site` 读取已保存的设置（`settings.toml` 的 `[git] push_command`，即桌面端设置页的 Git 分类；没有设置文件时为 `push`）：`git push` 或 `git send-pack`。`send-pack` 模式下，SSH、`git://` 与本地远端走 `git send-pack`，HTTP(S) 远端走 `git remote-https` / `git remote-http`（均不调用 `git push`），`Publisher::plan` 先按 git 规则解析真实地址，对 FTP 或第三方 remote helper 在 fetch 之前以 `PushTransportUnsupported` 失败，**不退回 `git push`**。
- **`.nojekyll`** 作为站点文件发布（`--no-nojekyll` 关闭）；`/docs` 发布时位于 `docs/.nojekyll`。
- **认证交给系统 git。** 带密码/令牌的 URL 被拒绝（`CredentialsInUrl`）；子进程环境为白名单，`GITHUB_TOKEN`、`GIT_ASKPASS` 等不传入；认证失败的错误文本是“请先在终端里用 git 登录，再重试”。测试断言缓存与 HOME 内没有任何令牌字样。
- **测试**：`crates/pica-git/tests/publish.rs`（首次发布、增量与删除页面、无变化、非快进被拒与重新计划、替换历史、`/docs`、过期计划、恶意符号链接、凭据、非法目标、不可达远端）、`crates/pica-git/tests/send_pack.rs`（`send-pack` 模式下的首次发布、替换历史、地址改写、HTTPS 目标在 fetch 之前被拒）与 `crates/pica-cli/tests/publish_site.rs` 只用本地裸仓库；后者的 `send-pack` 用例在默认测试门禁里运行真实的 `git send-pack`（本地裸仓库），并以 PATH 上拒绝 `push` 的 git 替身证明没有运行 `git push`。桌面端没有发布入口（仅 CLI 与库 API），UI 的“确认”对话尚未实现。

## 7. GitHub 文档站（#216）

入口：文件树右键“发布 GitHub 文档站…”、账号菜单、命令面板（`site.publish_github_docs`）。流程与 §6 一致，但目标固定：

1. 未登录时先打开 GitHub 登录框，登录成功后自动继续；已登录则直接继续。
2. 确保账号下的 `<login>/docs` 仓库存在（不存在则创建为公开仓库，描述“Pica docs”）。
3. 在 Pica 数据目录下的私有临时目录构建站点（同 §4），基址为 `https://<owner>.github.io/docs/<文件夹>/`；文件夹名做百分号编码，`owner` 转小写。
4. 计划发布：分支 `gh-pages`，文件夹 `<文件夹>/`，凭据经 askpass 交给 git。
5. 确认对话列出页面与资源数、断链与略过的资源、新增/修改/删除数量与地址；取消则丢弃临时构建。
6. 推送（一次普通的 fast-forward 提交，不替换历史，只更新 `<文件夹>/` 下由 Pica 发布的文件）。
7. 开启 GitHub Pages：分支 `gh-pages`、路径 `/`。Pages 已存在且来源不同则只报告，不修改。成功后提示“打开网站”，并说明首次构建可能需要几分钟。

**docs 总览页（#228）。** 第 4 步计划好之后，Pica 读取分支里每个顶层文件夹的 `site.json`（`Publisher::sites_in_plan`），用 `DocsIndexJob` 经随包 Pandoc 生成 `/docs/` 根目录的 `index.html` 及其样式：每个站点一张文件夹卡片，显示站点名、页数和首页预览，点击进入 `<文件夹>/index.html`。然后用 `Publisher::add_root_files` 把这些文件写到分支根目录，确认对话里的数量包含它们。根目录文件用 `.pica-root` 清单记录归属：根目录已有不在清单里的文件（例如用户自己的 `index.html`）时，Pica 不写任何根文件，在预览里提示跳过，站点本身照常发布。

**Pages 地址。** GitHub 返回的 `html_url` 可能是用户站点绑定的自定义域名，并且可能是 `http://`：`*.github.io` 的地址升级为 `https`，自定义域名原样使用，其他协议或空值退回计算出来的 `https://<owner>.github.io/<仓库>/`。开启 Pages 时收到 409（推送 `gh-pages` 后 GitHub 已经自动开启），改为读取现有设置。

**凭据。** GitHub 令牌只存在于内存（凭据库里保存的是账号会话），并且只经 askpass 桥交给这一个 git 子进程的环境变量（见 ADR 0007）。`pica` 命令行只在 git 询问时回答，找不到它时不会提供凭据，推送会要求用户改用 git 登录。

**推送命令。** 推送同样跟随设置页 Git 分类（§6）。文档站仓库的地址是 HTTPS，`git send-pack` 无法连接：除非用户配置把 `https://github.com/` 改写成 SSH（例如 `url."git@github.com:".insteadOf`），否则 `send-pack` 模式下该流程在查找仓库之后、构建站点与创建 `<login>/docs` 之前停下，并说明原因；此时没有推送任何内容。改写后令牌用不上，认证交给用户的 SSH agent。

**测试。** 步骤顺序、地址编码、取消、各步失败的类别由 `crates/pica-ui/src/github/docs_site/tests.rs` 用假服务、假构建与假 git 验证，其中断言 Pages 只在推送之后发生，推送只在计划之后发生。`tests/github_account.rs` 用 GPUI 验证创建仓库对话框（含 CJK、emoji、空格的文件夹名、origin 被设置、失败时对话框保持打开）。

**缺口。** 没有对真实 GitHub 与 Pages 的验收；登录后继续、各步取消与确认对话尚无 GPUI 级自动化测试；`gh-pages` 分支的 `.pica-published` 清单与 §6 相同，不删除非 Pica 文件。
