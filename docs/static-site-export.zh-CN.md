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

`SiteJob::plan()` 与 `SiteJob::run()` 使用同一个 `PageMap`，预览与写盘都沿用这份链接映射。桌面预览调用 `SiteJob::preview()`，读取资源并按内容哈希统计去重后的资源路径，复用正式导出的链接检查。预览过程不联网、不创建暂存文件，也无需启动 Pandoc。

- 页面输出路径：`笔记/周报 🙂.md` → `笔记/周报 🙂.html`。同一输出路径（不同扩展名、仅大小写不同、与 `index.html`/`404.html`/`sitemap.xml` 等保留名相撞）按排序顺序加 `-2`、`-3` 后缀。
- 链接：相对目标经百分号解码、词法规范化后查页面表（精确匹配优先，其次唯一的大小写变体）；命中则写成相对 URL（逐段百分号编码，CJK/emoji/空格均转义）并保留 `?query#fragment`。指向存在的非页面文件时复制到 `assets/`；其余（不存在、越出工作区、隐藏、过大）保持原样并报告 `BrokenLink`。
- 锚点：AST 的标题 id 就是 `pica_markdown::outline` 的 slug；指向目标页面不存在的 slug 报告 `MissingAnchor`。
- 资源：本地图片/媒体越界、缺失、过大只报告 `SkippedResource`；原始 HTML 图片策略同 #200。
- baseURL：`https://user.github.io/repository/` 这类绝对地址。页面与资源链接始终是相对路径，因此根域名与子路径下都可用；baseURL 只用于 `sitemap.xml` 的 `<loc>` 与 404 页（从任意深度访问，所以用 baseURL 的路径部分作根）。没有 baseURL 时不生成 sitemap。
- 不含 wiki-link 映射：Pica 的解析器没有 wiki-link 语法。
- 文件夹页：可发布的工作区根目录 `index.md` 渲染为站点首页 `index.html`。缺少可发布的根目录 `index.md` 时，首页由目录导航生成。每个含页面的子文件夹继续生成自己的导航页，子文件夹的 `index.md` 使用可用的带后缀文件名。站内链接、预览文件清单及 sitemap 都使用同一份页面映射。

### 2.1 页面外观（#228）

交互形态参考 [quiet-md](https://github.com/s1dashu/quiet-md)（MIT，© 2026 s1dashu）的文件夹卡片。样式由 Pica 自己实现，没有复制 quiet-md 的代码。所有结构都是 Pandoc AST 的 `Div`/`Span`/`Link`/`Image` 加 class，文字都作为 `Str` 节点由 Pandoc 转义。外观全部来自 `crates/pica-export/src/site/site.css`：不含脚本，不加载外部字体或资源，跟随系统的浅色/深色设置，窄屏下侧边栏折叠到顶部，卡片变为两列。

- **笔记样式**：在样式工坊里改过的样式（如标题颜色）以及字号、行高，会在发布或导出时写进站点样式表，并优先于站点主题；之后修改需要重新发布。自定义语法块按每条规则的导出策略处理。文档总览首页不受影响。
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

### 2.2 哪些文档会发布（#231）

站点只是静态页面，所以"哪些文档出现在网站上"由工作区里的文件决定，在 Pica 里设置，对 `pica export-site`、`pica publish-site`、"导出为网站…"和"发布 GitHub 文档站"同样生效。以下两种方式，任一种标记了隐藏，就不发布：

- **单篇**：front matter 写 `publish: false`，或 `draft: true`。读取的是 `pica-editor` 对同一份 CST 的 front matter 元数据，没有另写解析器。判定**宁可不发布**：
  - 键名不分大小写（`Publish`、`DRAFT`）；值接受布尔，以及字符串 `true/false/yes/no/on/off`（不分大小写）。
  - `publish` 或 `draft` 取了其他值（`maybe`、`0`、空值…），或 front matter 存在却读不出来（YAML/TOML 有错、不是映射、没有闭合），页面一律不发布，并在预览和 CLI 里报告为 `UnclearVisibility`（front matter 里的 publish 或 draft 不明确或无法读取）。它不是断链，`--strict` 不把它算作失败。
  - 只有完全没有 front matter 的页面，或没有这两个键的页面，才按发布处理。
- **集中管理**：工作区根目录的 `.pica-site.toml`：

  ```toml
  hidden = ["笔记/草稿 🙂.md", "私人 文件夹/"]
  ```

  路径是工作区相对路径，`/` 分隔；以 `/` 结尾表示整个文件夹，**不写 `/` 的条目如果恰好是文件夹名，同样隐藏整个文件夹**（任何一级上层目录命中条目，其下全部隐藏）。匹配时路径先规范化为 Unicode NFC（NFD 文件名也能被 NFC 条目命中），在 macOS 和 Windows 上还忽略大小写；其他系统区分大小写。除 `hidden` 之外的键、不是字符串列表的 `hidden`、空路径、绝对路径、含 `..`、`.`、空段、反斜杠或控制字符的条目都算格式不认识。**文件损坏或格式不认识时，导出和发布都拒绝（`ExportError::SiteConfig`，CLI 退出码非 0，桌面端弹出原因），不会悄悄当作全部可见。** 文件属于 `.pica-*` 约定，本身不会被导出。**没有匹配到任何文件的条目**（拼写错误、文档已被改名或删除）不会隐藏任何东西，导出预览、发布预览和 CLI 都会逐条警告。

实现分工：

- `pica-workspace::SiteVisibility`（`site_visibility.rs`）是 GPUI-free 的模型：解析、`is_hidden`、`hidden_by`、改动与确定性序列化（条目排序后写出，同一集合总是同样的字节）。`WorkspaceSession::{site_visibility, write_site_visibility, set_site_hidden}`（`site_config.rs`）读写文件，写入走与保存相同的原子替换（同目录临时文件 + `fsync` + 重命名）和沙箱检查；损坏的文件不会被覆盖。
- `SiteJob.visibility` 加上每页的 front matter 决定隐藏页集合，**先于 `PageMap`** 过滤：隐藏页不生成 HTML，不出现在侧边栏、卡片、`sitemap.xml`、`site.json`；只含隐藏页的文件夹不生成文件夹页；隐藏页独有的图片和附件没人引用，所以不会被复制。可见页指向被隐藏文件夹或被隐藏文件（如 `a.pdf`、图片）的链接、图片和原始 HTML `src`，同样不复制：判断依据是真实文件在工作区里的位置（`Materializer` 的拒绝规则），拼写方式绕不过去；链接变文字，图片变成它的描述文字，并报告 `HiddenTarget`。`SitePlan.hidden`、`SitePreview.hidden`、`SiteReport.hidden` 给出隐藏页（预览与 CLI `--dry-run` 据此显示“N 篇不会发布”）。
- 其他页面里指向隐藏页的链接，在 AST 上换成链接文字本身（去掉 `Link` 节点），并报告 `SiteIssueKind::HiddenTarget`（"指向未发布的文档"）；它不是断链，`--strict` 不把它算作失败。
- 重新发布时，之前发布过、现在被隐藏的页面不在新站点里，`pica-git` 的发布计划自然把它们列入"删除"；GitHub 文档站的确认框在有删除时把"将从已发布的网站中删除 N 个文件"放在最前面，并把确认按钮改为危险样式，默认焦点在取消上。

重命名或移动：`WorkspaceSession::rename`（文件树拖放、重命名、MCP 都经过它）会同步改写 `.pica-site.toml` 里相应的条目（精确路径和文件夹前缀），改写走同一套原子写入：先把新路径写进列表（旧条目暂留），文件才移动，移动后再清掉旧条目；写不进去时整个移动被拒绝并报错，文档不会因此变成公开。把文档从被隐藏的文件夹移到别处，会为它的新路径单独加一条。损坏的配置不阻止移动（导出本来就会拒绝）。

写入 `.pica-site.toml` 用 `toml_edit` 只改 `hidden` 数组，保留用户写的注释和其余格式；写入前核对磁盘上的文本仍是读取时的文本，否则放弃写入，重新读取后重试一次，再冲突就报错（管理对话框保存时遇到冲突直接报错，要求重新打开）。

发布 GitHub 文档站时，构建开始前记录一份指纹（列表条目加每个页面的 front matter 判定），推送前重新计算，不一致就放弃推送（什么都不创建、不推送），提示构建期间网站的发布范围变了，并自动重新构建、重新计划，让用户再确认一次。

注意：已经发布过的页面被隐藏后，新提交会把它们从分支上删除，但它们仍留在该分支的 git 历史里，任何人都能从历史里读到；真正泄露过的内容需要另外清理历史（例如 `--replace-history` 强推，或重建仓库）。

桌面端：

- 文件树右键菜单对 Markdown 文档和文件夹提供"在网站中隐藏"/"在网站中显示"，按当前状态二选一，只改 `.pica-site.toml`，不改文档、不进撤销栈。front matter 隐藏的文档，或所在文件夹已隐藏的条目，也显示这一项，点击只弹出原因（`.pica-site.toml` 改不了它们）。
- 实时预览和只读模式在文档顶部用一行显示有效、闭合的 YAML/TOML 文件头。展开后可以查看字段和发布说明，实时预览下还可以编辑源码或切换标准 `draft` 字段。格式不完整时保留原文。没有文件头时可用「切换草稿状态」创建最小 YAML 块。切换通过一次可撤销事务修改当前 `Rope`，保留注释、其他字段格式和换行风格，不自动保存到磁盘。Source 模式仍显示原始文件头；格式错误、未闭合或状态不明确时不会猜测并覆盖原文。卡片显示“Frontmatter 允许发布”只表示文件头没有隐藏文档，**不等于最终一定发布**：`.pica-site.toml` 的文件或文件夹规则仍可将其隐藏。
- 被隐藏的文档和文件夹在文件树里淡色，并带一个眼睛划线图标（`.pica-site.toml` 读不出来时，文件树顶部改为显示错误，而不是当作全部发布）；悬停说明是 front matter、`.pica-site.toml` 还是上层文件夹造成的。打开着的文档按编辑器里的当前文本判断 front matter，其余按磁盘文件开头 16 KiB 判断。
- 命令面板有"在网站中隐藏/显示当前文档"（`site.toggle_visibility`，作用于当前标签页的 Markdown 文档，经 `ActionRegistry` 注册）。
- “导出为网站…”和“发布 GitHub 文档站”的预览写出"有 N 篇不会发布"，确认框多一个"管理…"按钮：打开带勾选框的文件树（勾选 = 发布；文件夹为全选、全不选或半选；front matter 隐藏的文档和被隐藏文件夹里的条目置灰并说明原因），保存后写回 `.pica-site.toml` 并重新预览（GitHub 文档站则重新构建并重新计划）。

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

`--dry-run` 只列出将写入的文件，再列出不会发布的页面（`(hidden) 路径`）和它们的数量。警告（`broken link`、`missing heading`、`resource left out`、`link to an unpublished page, kept as text`）逐行打印，默认不影响退出码；`--strict` 在有任何警告时失败且不写任何内容。桌面端在文件树右键菜单提供“导出为网站…”：先保存未保存的文档，选择文件夹，后台导出，完成后以 toast 报告页数、资源数与警告数。

## 5. 测试

`crates/pica-export/tests/site.rs` 用假 `ExportEnvironment`（把 AST JSON 写到 Pandoc 应写的位置）覆盖：CJK/emoji/空格文件名、CRLF、子文件夹链接、断链与缺失锚点（只报告）、`--strict`、资源越界/隐藏/被忽略、预览（dry run）、`.gitignore`/隐藏/`.pica-*`、字节确定性、输出安全、取消。`crates/pica-export/tests/site_hidden.rs` 覆盖 #231：`.pica-site.toml` 的文件/文件夹规则、`publish: false` 与 `draft: true`（路径含 CJK、emoji、空格），隐藏页不出现在 HTML、侧边栏、卡片、`sitemap.xml`、`site.json`，指向它的链接变文字并报告，独有资源不复制，损坏的配置拒绝导出，隐藏后再发布旧页面消失；`pica-workspace` 与 `pica-ui` 的单元/集成测试覆盖模型、原子写入、右键菜单与命令面板的开关、管理对话框的勾选树。`crates/pica-cli/tests/export_site.rs` 通过假的随包运行时跑真实二进制。`crates/pica-export/tests/real_pandoc.rs::a_static_site_through_real_pandoc` 为 `#[ignore]`，需要 `PICA_TEST_EXPORT_RUNTIME`。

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
- **推送命令跟随设置（#222）。** `pica publish-site` 读取已保存的设置（`settings.toml` 的 `[git] push_command`，没有设置文件时默认 `push`）：`git push` 或 `git send-pack`。`send-pack` 模式下，SSH、`git://` 与本地远端走 `git send-pack`，HTTP(S) 远端走 `git remote-https` / `git remote-http`（均不调用 `git push`），`Publisher::plan` 先按 git 规则解析真实地址，对 FTP 或第三方 remote helper 在 fetch 之前以 `PushTransportUnsupported` 失败，**不退回 `git push`**。
- **`.nojekyll`** 作为站点文件发布（`--no-nojekyll` 关闭）；`/docs` 发布时位于 `docs/.nojekyll`。
- **认证交给系统 git。** 带密码/令牌的 URL 被拒绝（`CredentialsInUrl`）；子进程环境为白名单，`GITHUB_TOKEN`、`GIT_ASKPASS` 等不传入；认证失败的错误文本是“请先在终端里用 git 登录，再重试”。测试断言缓存与 HOME 内没有任何令牌字样。
- **测试**：`crates/pica-git/tests/publish.rs`（首次发布、增量与删除页面、无变化、非快进被拒与重新计划、替换历史、`/docs`、过期计划、恶意符号链接、凭据、非法目标、不可达远端）、`crates/pica-git/tests/send_pack.rs`（`send-pack` 模式下的首次发布、替换历史、地址改写、HTTPS 目标在 fetch 之前被拒）与 `crates/pica-cli/tests/publish_site.rs` 只用本地裸仓库；后者的 `send-pack` 用例在默认测试门禁里运行真实的 `git send-pack`（本地裸仓库），并以 PATH 上拒绝 `push` 的 git 替身证明没有运行 `git push`。

## 7. GitHub 文档站（#216）

入口：文件树右键“发布 GitHub 文档站…”、账号菜单、命令面板（`site.publish_github_docs`）。流程与 §6 一致，但目标固定：

1. 未登录时先打开 GitHub 登录框，登录成功后自动继续；已登录则直接继续。
2. 查找账号下的 `<login>/docs` 仓库，检查发布目标。
3. 在私有临时目录构建站点（同 §4），基址为 `https://<owner>.github.io/docs/<文件夹>/`；文件夹名做百分号编码，`owner` 转小写。
4. 计划发布：分支 `gh-pages`，文件夹 `<文件夹>/`，凭据经 askpass 交给 git。
5. 进入「审阅文档站」（#314）。对话列出页面与资源数、断链与略过的资源、新增/修改/删除数量与地址。「在浏览器中预览」打开本次构建的 `index.html`，沿用生成的相对链接和样式。预览可以重复打开。审阅期间构建保存在私有临时目录里，返回编辑或调整发布范围时释放该目录。
6. 点「发布到 GitHub」确认后，按需创建公开的 `<login>/docs` 仓库，然后推送审阅过的构建（一次普通的 fast-forward 提交，不替换历史，只更新 `<文件夹>/` 下由 Pica 发布的文件）。
7. 开启 GitHub Pages：分支 `gh-pages`、路径 `/`。Pages 已存在且来源不同则只报告，不修改。成功后提示“打开网站”，并说明首次构建可能需要几分钟。

**docs 总览页（#228）。** 第 4 步计划好之后，Pica 读取分支里每个顶层文件夹的 `site.json`（`Publisher::sites_in_plan`），用 `DocsIndexJob` 经随包 Pandoc 生成 `/docs/` 根目录的 `index.html` 及其样式：每个站点一张文件夹卡片，显示站点名、页数和首页预览，点击进入 `<文件夹>/index.html`。然后用 `Publisher::add_root_files` 把这些文件写到分支根目录，确认对话里的数量包含它们。根目录文件用 `.pica-root` 清单记录归属：根目录已有不在清单里的文件（例如用户自己的 `index.html`）时，Pica 不写任何根文件，在预览里提示跳过，站点本身照常发布。

**Pages 地址。** GitHub 返回的 `html_url` 可能是用户站点绑定的自定义域名，并且可能是 `http://`：`*.github.io` 的地址升级为 `https`，自定义域名原样使用，其他协议或空值退回计算出来的 `https://<owner>.github.io/<仓库>/`。开启 Pages 时收到 409（推送 `gh-pages` 后 GitHub 已经自动开启），改为读取现有设置。

**凭据。** GitHub 令牌只存在于内存（凭据库里保存的是账号会话），并且只经 askpass 桥交给这一个 git 子进程的环境变量（见 [系统架构设计](architecture.zh-CN.md) §6）。`pica` 命令行只在 git 询问时回答，找不到它时不会提供凭据，推送会要求用户改用 git 登录。

**推送命令。** 推送同样跟随 `settings.toml` 的 `[git] push_command`（§6）。在 `send-pack` 模式下，HTTP(S) 远端通过 `git remote-https` / `git remote-http` 推送（若用户配置了 `url."git@github.com:".insteadOf`，则直接经 SSH `git send-pack` 推送并由 SSH agent 认证）。

**测试。** 步骤顺序、地址编码、取消、各步失败的类别与创建仓库对话框逻辑由 `crates/pica-ui/src/github_panel.rs` 内的单元测试用假服务、假构建与假 git 验证，其中断言 Pages 只在推送之后发生，推送只在计划之后发生。

**缺口。** 尚缺真实 GitHub 与 Pages 环境的端到端手工验收；`gh-pages` 分支的 `.pica-published` 清单与 §6 相同，不删除非 Pica 文件。
### 从桌面发布（#211）

在文件树右键菜单、工作区「⋯」菜单、命令面板或活动栏「发布」面板选择「发布网站…」。导出网站完成后的通知也可以打开同一对话框。留空远端地址时使用 `origin`，GitHub Pages 的默认网址可以按需覆盖。

1. 选择分支、分支内目录、站点标题与主题。预览读取已保存的 Markdown，显示页面数、资源数和可展开的提示。
2. 选择「读取远端差异」后，Pica 在临时目录构建站点，读取远端分支，列出新增、修改及删除的文件。
3. 确认后推送，结果显示提交 ID 和网站链接。如果需要替换远端分支历史，在高级选项启用对应开关，并在看到差异后再次确认。

活动栏「发布」面板显示上次成功发布的时间、目标和网址。「再次发布」带入已保存的设置，从预览重新开始。记录保存在工作区发布状态 `.pica-publish/state.json`（旧版的 `.pica-publish.toml` 第一次读取时迁入并删除），可在发布面板中移除。认证由系统 Git 处理，记录不会写入凭据、替换历史或其他高级选项；带入设置前一律按目标 schema 重新校验。

### 发布进度与中断恢复（#312）

- GitHub 文档站按「检查目标 → 构建站点 → 准备变更 → 等待确认 → 发布变更 → 配置 Pages」上报。通用 Git 发布向导在预览、比较和推送期间显示同一套工作进度。向导执行期间需点击「取消任务」才能中止，按 Esc 或点击对话框外不会打断；工作区生命周期仍管理其中可取消的任务，等待确认由用户决定。
- 构建、Git 发布和仓库服务分别通过 `SiteBuilder`、`SitePublisher`、`RepositoryService` 执行。工作线程通过类型化的 `ProgressReporter` 报告当前操作。界面以固定频率读取最新快照，并按任务代次接收更新。快照只保留一条，可显示当前步骤及经过时间，任务失败时保留最后的状态。
- 构建分别上报已准备和已写入的实际页数，最后报告整理输出。Git 与 GitHub API 步骤显示正在进行的操作和耗时。桌面发布的 Git 网络命令各有 600 秒，工作区 Git 仍使用原有预算。站点构建为 600 秒，GitHub 文档站总览为 300 秒，GitHub API 每次请求为 30 秒。
- 推送超时可能发生在远端接收提交之后。重新发布时重新读取远端并要求确认。已经确认推送成功、随后 Pages 配置失败时，任务仅保留仓库和站点文件夹信息。用户可以在相同账号下重新检查 Pages 来源及配置，临时构建目录随任务释放。GitHub 部署和 CDN 生效由服务器异步完成。

### 增量构建与 Git 暂存（#316）

- 桌面和 CLI 的站点导出与发布共用工作区的 `.pica-cache/site-html/`（#349）。实际构建时才建立目录。缓存键来自转换输入、导航、标题、链接、资源、样式、已经核验的运行时及缓存格式版本。GitHub 文档站跨工作区的总览继续使用应用级缓存。
- 每次仍收集当前页面、检查发布范围和引用、生成站点模型。修改内容可能影响目录卡片与站点摘要，改名或调整发布范围也可能改变其他页面的导航。缓存只命中实际输入相同的 HTML；本次预览、清单和 Git 计划仍读取完整的构建目录。
- HTML 和用户数据目录里的可信摘要分别原子写入。复用时把实际读取的字节校验后放入本次私有构建目录。换到没有校验记录的机器、缓存损坏或不可写时，使用已有的可信应用级缓存，或重新转换。单份 HTML 最多 2 MiB，工作区缓存按 256 MiB 和 8192 条清理。可信摘要另有独立预算。
- 工作区缓存可以删除后重建。文件树、搜索、站点资源收集和文件变更队列排除这个目录，目录内的忽略文件也让普通 Git 操作跳过这些产物。
- Git 私有工作树对文件大小、字节和 Git 跟踪的执行权限做比较，相同则保留原文件及时间戳。清单字节相同也不重写。下线文件仍按原有的发布清单移除，远端换基仍需重新比较。Git 以树差异决定提交。已发布的文件在远端被改写时，只修复本次构建与远端有差异的文件，无变化时跳过推送。

### 提前匹配页面快照与复用共享资源（#318）

- 按同一个构建的上下文复用已经核验并写入的工作区资源。每页仍重新检查自己的路径和发布范围，资源复用也按该次引用的大小限制判断。重复引用直接得到现有资源的内容哈希名，再按页面深度生成相对 URL。
- 内置 CSS 直接按内容命名并写入站点暂存目录。同一份样式只写一次，各页面使用对应的相对路径。
- 文章 HTML 的本地快照使用已重写引用的正文 AST、页面输出路径、标题元数据、样式路径、运行时身份和共享导航指纹。导航指纹按整站顺序计算一次。命中时在构造本页侧栏、面包屑、脚注和分页 AST 之前还原 HTML。生成页继续使用完整 AST 的缓存键。
- 工作区文件仍会解析，资源和链接诊断仍基于当前输入。快照保存在私有缓存目录里，发布的 HTML 由实际展示内容决定。

## 8. 发布适配层（#212 第二期）

桌面“发布网站…”不再是独立对话框：它是发布适配层（`crates/pica-publish`，见 [系统架构设计](architecture.zh-CN.md) §6）里 `git-remote` 目标的向导，步骤为目标、设置、本地预览、读取差异并确认。构建、暂存、推送、安全属性与 §6 相同；每次结果只记入工作区 `.pica-publish/state.json`（不再写 `.pica-publish.toml`），由活动栏“发布”面板与设置页共同读取。GitHub 文档站（§7）是注册目标 `github-pages`，成功后记入同一状态。

## 9. GitHub 管理中心（`github_manager` 插件）

`github_manager` 是官方插件，与 `github` 账号插件一起默认开启，可在 **设置 → 插件** 中关闭（或运行 `pica plugins disable github_manager`）。可通过顶部 GitHub 账号头像菜单或命令面板（`github.open_manager`）打开 **GitHub 管理中心**。

- **私有仓库支持**：GitHub 登录与仓库管理支持 `repo read:user` 权限范围，可在管理中心浏览公开与私有仓库，并按需创建 Public 或 Private 仓库。
- **三个页签**：
  1. **备份笔记**（默认）：把电脑上的笔记文件夹备份到它关联的 GitHub 仓库，不影响网站。顶部直接显示「文件夹 → GitHub：owner/name」，文件夹列表也标出各自备份到哪里；只有一个本地分支时不显示分支选择。列出改动文件并显示差异，默认全部勾选，可取消不想备份的文件；未入库的 `.DS_Store`、`.pica-publish/` 与 `.pica-cache/` 不列出也不提交（合并进行中除外）。右下角只有一个主按钮，按当前状态显示下一步（备份到 GitHub、保存版本、获取更新、上传到 GitHub 或处理冲突）；备注可留空，自动填写。分支管理、提交历史与双向覆盖收在「更多操作」菜单中。
  2. **仓库文件**：浏览远端仓库（含私有仓库）的文件夹与文件，支持搜索、在线编辑、新建、下载到本地与删除。
  3. **已发布站点**：查看目标分支（如 `gh-pages`）上由 Pica 发布的文档站，可打开、重新发布，或按站、按单个文件下线（仅删除 `.pica-published` 清单内文件，保留 `CNAME` 等外部文件）。整站下线时会在同一次推送中更新由 Pica 生成的文档首页；若首页未能更新，仍会完成下线并提示。
     - **外观**：左侧选「文档首页」或某个站点，修改名称与主题。站点默认跟随首页。内置主题在 `crates/pica-export/src/site/themes/`；自定义主题以内置主题为底，可改背景色、强调色并附加 CSS。背景色过深或过浅导致文字看不清时不能应用。「生成预览」只在本机生成，不推送。
     - 名称与主题存在发布分支根目录的 `.pica-look.json`（公开可见，不含笔记内容）。每个页面最后加载 `assets/pica-style.css`，换主题会替换这个文件，并更新页面中该链接的 `?v=` 标记，避免浏览器继续用缓存的旧样式；改名只改页面框架中的站点名，不动正文。向导、管理中心与 `pica publish-site` 重新发布时都会沿用。若配置在别处改过，Pica 不会覆盖，而是载入最新版本。旧版 Pica 发布的站点需重新发布一次才会显示主题。
- **不丢内容**：远端文件有未保存的修改时，切换仓库、分支、文件或关闭窗口前会先询问；下载会覆盖本地同名文件时同样先询问；合并分支需先预览再确认。
- **安全护栏**：
  - **产物分支保护**：拒绝将 `gh-pages` 或含 `.pica-published` 标记的静态站点产物分支覆盖写入本地笔记工作区，防止导出产物污染源文档。
  - **远端覆盖本地前自动备份**：执行远端覆盖本地工作区前，自动创建 `refs/pica-backups/<timestamp>` 备份引用，便于随时回滚。
  - **本地覆盖远端双重确认**：仅使用 `--force-with-lease` 防止盲目覆盖远端新提交，并要求用户显式输入目标分支名二次确认。
  - **严格遵守推送命令配置**：所有推送与删除操作均遵守 `settings.toml` 中的 `[git] push_command`（`send-pack` 模式下不退回 `git push`）。
- **CLI 远端站点管理**：`pica publish-site` 提供无需本地构建即可管理远端已发布站点的参数：

```text
# 列出远端 gh-pages 分支上已发布的 Pica 站点（支持 --json）
pica publish-site --remote <URL> --branch gh-pages --list-sites [--json]

# 预览下线整个站点（或 --subdir 指定子站点）将删除的文件，不推送
pica publish-site --remote <URL> --branch gh-pages [--subdir docs] --unpublish --dry-run [--json]

# 下线整个站点（保留 CNAME 等非 Pica 文件；不加 --yes 时需确认）
pica publish-site --remote <URL> --branch gh-pages [--subdir docs] --unpublish --yes

# 仅下线指定的已发布文件（可重复传入 --unpublish-path）
pica publish-site --remote <URL> --branch gh-pages --unpublish \
                  --unpublish-path 首页.html --unpublish-path 子/页.html --yes
```
