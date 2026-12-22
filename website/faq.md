# 常见问题与排障（FAQ）

## macOS 提示「Pica 已损坏，无法打开」或「无法验证开发者」？

Pica 是个人开源项目，当前 macOS 构建使用本地 ad-hoc 签名，尚未购买 Apple Developer 年费公证。浏览器下载的 `.dmg` 会被 macOS 打上 `com.apple.quarantine` 标记，从而触发 Gatekeeper 拦截。

**零成本彻底解决**：改用 Homebrew Cask 或终端一键安装脚本（均强制校验 SHA-256 并免浏览器 quarantine 拦截）：

```bash
brew install --cask cyber-fishing/tap/pica
# 或使用无依赖一键脚本：
curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash
```

如果你已经手动拖进了 `/Applications/Pica.app` 并在 GitHub Releases 核对过 `.sha256`，也可以在终端执行一次：

```bash
xattr -dr com.apple.quarantine /Applications/Pica.app
```

---

## macOS 后续有新版本时怎么更新？会丢笔记或设置吗？

**不会丢任何笔记或设置。** 重新运行同一条命令即可完成原地升级：

```bash
curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash
```

- 升级前先在 Pica 中保存文档并完全退出（`⌘Q`）；
- 脚本只替换 `/Applications/Pica.app` 并刷新 `pica` CLI 软链，绝不触碰你的笔记目录、`.pica-*` 元数据或用户设置；
- 也可以在桌面端 **设置 → 关于 → 检查更新** 中一键复制更新命令或直接下载校验过的安装包。

::: info 关于 macOS 目录授权
因为当前采用 ad-hoc 签名，每次升级版本后二进制签名哈希变化，macOS 可能会再次弹窗询问是否允许访问「桌面 / 文稿 / 下载」目录，点允许即可。未来如果接入 Apple Developer ID 公证，目录授权将跨版本永久保留。
:::

---

## 工作区里的 `.pica-*` 文件夹都是干什么的？应该提交进 Git 吗？

Pica 坚持**绝不污染你的 `.md` 原文**，所有辅助数据全部按职责存放在隐藏目录中：

| 目录 / 文件 | 用途 | 是否建议入 Git |
|---|---|---|
| `.pica-assets/` | 统一收纳的图片、音频、视频与 `ledger.json` 去重索引 | **建议入 Git**（或配合 Git LFS / `pica-sync` 备份） |
| `.pica-comments/` | 零侵入 W3C 批注与讨论线程 | 团队或跨设备需要保留批注时 **建议入 Git** |
| `.pica-glossary/` | 工作区专属术语词库 | **建议入 Git** |
| `.pica-syntax.toml` | 工作区自定义语法与排版规则 | **建议入 Git** |
| `.pica-site.toml` | 静态站点发布与可见性规则 | **建议入 Git** |
| `.pica-meta/` | 表格列宽、折叠状态等 UI 排版偏好 | 按个人偏好决定（协作库通常可忽略） |
| `.pica-cache/` | 静态站点 HTML 渲染缓存 | **不建议入 Git**（可随时重建） |

---

## `pica` 命令行找不到怎么办？

- **macOS**：用一键安装脚本安装时会自动创建软链到 `/usr/local/bin/pica` 或 `~/.local/bin/pica`。如果终端仍提示 `command not found`，检查 `~/.local/bin` 是否在 `PATH` 中，或手动软链：
  ```bash
  ln -sf /Applications/Pica.app/Contents/MacOS/pica ~/.local/bin/pica
  ```
- **Windows**：MSI 安装包默认把 `pica.exe` 放在桌面程序同目录；将其加入用户 `PATH` 即可全局调用。
- **Linux**：`.deb` 会直接安装 `/usr/bin/pica`；`.tar.gz` 执行 `./install.sh` 默认安装到 `~/.local/bin/pica`。

---

## 遇到排版异常、卡顿或 Bug 怎么反馈？

欢迎直接前往 [cyber-fishing/pica Issues](https://github.com/cyber-fishing/pica/issues) 提交问题，建议附上：

1. `pica --version` 与操作系统/架构（如 macOS arm64 / Windows x64 / Ubuntu 24.04）；
2. 触发场景（窗口宽度、字号、是否开启深色模式或分屏）与最小可复现 Markdown 片段；
3. 如有界面布局异常，直接贴一张截图——我们通常会先在 `layout_audit` 中补一条自动化回归用例再修复，确保同类问题永不复发。
