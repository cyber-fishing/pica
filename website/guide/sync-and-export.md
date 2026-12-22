# 备份、同步、导出与发布

Pica 把「写完之后怎么安全留存、跨设备同步和对外交付」全部内置在统一引擎里，不需要拼凑一堆第三方同步插件。

---

## 嵌入式内容寻址去重备份与同步（`pica-sync`）

在 **设置 → 备份与同步** 或命令行 `pica backup` 中使用：

- **默认开箱即用**：免加密高速去重备份到 `Documents/Pica Backups/<工作区名>`，支持手动快照、静默定时备份（15 / 30 / 60 / 120 分钟）、快照列表浏览、一键还原与孤立块 GC。
- **多后端同步**：支持本地目录、S3 / Cloudflare R2 / 阿里云 OSS / MinIO 与 WebDAV；支持可选端到端加密，凭据存入系统钥匙串而非明文配置。
- **去重高效**：基于内容寻址分块存储，大媒体文件或少量正文改动只增量写入变化块。

---

## 离线多格式文档导出

安装包自带经过 SHA-256 校验的离线导出运行时（Pandoc、Typst 与配套中英文字体），无需手动装 LaTeX 或联网拉工具链：

- **支持的格式**：PDF（Typst 排版）、HTML、DOCX、EPUB、Typst、LaTeX、PPTX 等。
- **单一 CST 管线**：由 `pica-markdown` 直接把无损 CST 转换为 Pandoc JSON AST，保证自定义语法、术语词库与相对媒体路径和编辑器所见一致。
- **免 Pandoc 便携 Markdown 导出**：适合迁移到其他平台或归档，自动降级自定义语法、展开词库、复制并去重引用媒体、改写相对路径：
  ```bash
  pica export notes/article.md \
    --to markdown --portable \
    --assets-dir ./export/assets \
    --glossary-mode footnotes
  ```
- **批量导出引擎**：支持 `--workspace --all`、按 `.gitignore` / 标签 / Glob 过滤、目录镜像或 `--flat`、`--shared-assets-dir` 跨笔记媒体去重、`--incremental` 增量跳过与零写盘 `--dry-run --json` 预演。

---

## 静态站点导出与发布

- **静态站构建**：`pica export-site` 或桌面「发布」侧边栏可直接将工作区导出为带目录树、面包屑、深浅色切换与渲染缓存（`.pica-cache/site-html/`）的静态 HTML 站点。
- **精确可见性控制**：通过 `.pica-site.toml` 或文档 Frontmatter 中的 `draft: true` / `publish: false` 精确隐藏内部草稿，并在发布前报告断链与隐藏目标引用。
- **向导式发布**：支持通用 Git 远端分支与 GitHub Pages 设备码登录发布。

---

## 可选飞书 / Lark 双向同步

开启官方「飞书同步」插件后，可将本地工作区 `.md` 与飞书云空间文档双向同步：

- 内置 Markdown ↔ 飞书 Docx 结构转换与有损元素提示；
- 双方同时修改时弹出冲突对比窗口，按块选择保留本地或远端，拒绝静默覆盖。

---

## 数据统计与工作区维护

<PicaShot
  light="/images/settings-statistics.png"
  dark="/images/settings-statistics-dark.png"
  alt="Pica 浅色数据统计"
  alt-dark="Pica 深色数据统计"
/>

打开 **设置 → 数据统计** 查看当前文档字数、阅读时长、工作区总量、存储构成与近 7 天写作活跃度，并可一键执行媒体收纳、孤立媒体 GC 与空目录清理。所有统计数据仅保存在本机。
