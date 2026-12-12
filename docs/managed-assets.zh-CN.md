# 统一媒体资源库与嵌入式备份设计

> 基线：2026-12-11（`main` 的 `a2e5b4e`）。本文记录 Pica **已实际落地**的统一分类媒体库（`.pica-assets/`）、孤立清理、空目录清理与嵌入式内容寻址备份（`pica-sync`）设计。

---

## 1. 为什么这样设计

长期写作的知识库有两大痛点：
1. **图片和视频把笔记目录搅得一团糟**：每个文件夹旁边都散落着 `assets/`、`images/`、重复截图和删文后没人管的死图，打开目录树满眼都是图片文件；
2. **用 Git 备份含大量图片/视频的笔记很笨重**：仓库越积越大、拉推慢、冲突难解，而且普通写作者并不需要日常面对暂存区和分支。

Pica 的解法是把两件事合在一起解决：
- **隐藏统一分类媒体库（`.pica-assets/`）**：笔记目录里只放纯 `.md` 笔记，图片、音频、视频统一隐藏收纳、按 SHA-256 去重与唯一溯源；导出给别人时按需还原成标准便携目录。
- **内置内容寻址去重备份（`pica-sync`）**：取代面向用户的 Git 面板，开箱即用自动备份到本地文件夹（或 S3 / WebDAV），相同媒体文件全局只存一份；网页发布仍在内部独立调用 Git。

---

## 2. 统一分类媒体库（`.pica-assets/`）

### 2.1 目录布局与隐藏规则
```text
<workspace>/
  ├── 01-笔记.md
  ├── 02-读书/
  └── .pica-assets/                  # 文件树与目录浏览器默认隐藏
        ├── images/                  # 图片与 SVG（经 pica-media 魔数探测归类）
        ├── audio/                   # 音频文件
        ├── video/                   # 视频文件
        └── ledger.json              # 唯一溯源与发布 URL 映射账本
```

### 2.2 唯一溯源账本（`ledger.json`）
每件入库资源以 `sha256:<64-hex>` 为唯一键记录：
- 分类目录与库内相对路径（相同内容全局只存一份，天然去重）；
- 原始文件名、来源通道（粘贴 / 拖入 / 选择器 / 旧目录收纳）、首次插入的笔记路径与探测尺寸；
- 可选发布链接映射表（`public_urls`：支持按不同发布 profile 绑定公网/CDN URL，由 `pica media set-url` 维护）。

### 2.3 既有目录一键收纳改造（`media.collect` / `pica media collect`）
打开已有散落图片的老笔记本目录时：
1. 文件侧栏首次可见或打开「设置 → 数据统计」时，后台读取 Markdown 和 HTML 媒体引用。关闭侧栏写作时无需为提醒扫描全库。
2. 顶部提示条只显示文件数、笔记数和大小。「查看方案」打开统计页里的收纳选项，确认前不改写笔记。
3. 桌面默认保留原文件，可在收纳方案里选择移入回收站。CLI 保留既有行为，预览用 `pica media collect --dry-run`，保留原件用 `--keep-originals`。
4. 执行时按文件头校验类型，流式计算 SHA-256 并写入 `.pica-assets/{images,audio,video}/`。已有同名资源必须通过内容校验才能复用。
5. 只重写有效链接位置，保留换行、BOM、查询参数和片段。已关闭笔记在写回前再次核对磁盘原文，有冲突则跳过并保留原件。已打开笔记使用可撤销的事务，已有未保存编辑时不代为保存。
6. 处置原件前重新检查引用、原件及副本。隐藏笔记、封面、未保存内容、文件变化或读取失败都可能让原件保留下来。撤销编辑只还原链接，已进入回收站的原件需要单独恢复。未被收纳的照片不会随空目录清理一起删除。

### 2.4 孤立媒体自动清理与空文件夹清理
- **孤立媒体清理（`scan_media_vault` / `gc_media_vault` / `pica media gc`）**：用无损 CST 扫描全库所有笔记，找出没有任何笔记引用的媒体；启动时等待会话与草稿检查完成，仅在有超过 24 小时宽限期的资源时启动自动清理。手动清理同时保护磁盘和未保存的引用。回收站不可用时保留文件，预览清理不会写入资源清单。
- **空文件夹一键清理（`pica clean` + 桌面三入口）**：自底向上移除任意深度的嵌套空目录（含仅剩 `.DS_Store` / `Thumbs.db` / `desktop.ini` / `._*` 的目录），严格保护 `.git`、`.pica-*`、所有隐藏点目录、`node_modules`/`target`、符号链接与非空目录。

### 2.5 导出为标准便携 Markdown（免 Pandoc）
因为用户平时不想看到图片文件夹，但分享或迁移给其他编辑器时需要把正文和图片一起带走：
```bash
pica export note.md --to markdown --portable --assets-dir ./images -o dist/note.md
pica export note.md --to markdown --portable --assets-dir ./media --split-media-by-kind -o dist/note.md
pica export note.md --to markdown --portable --media-base-url https://cdn.example.com/ -o dist/note.md
```
桌面「导出」面板与 CLI 均直接走纯 Rust CST 路径（无需 Pandoc），只复制本篇笔记真正引用到的媒体并无损改写链接。

---

## 3. 嵌入式内容寻址备份与同步（`pica-sync`）

- **产品位置**：作为官方插件 `backup_sync` **默认开启**，动态挂载于「设置 → 备份与同步」，不占用左侧 Activity Bar。
- **开箱即用默认配置**：
  - 默认目标为本地目录：`Documents/Pica Backups/<工作区名>`（macOS / Linux / Windows 统一默认路径）；
  - 默认**不加密**（本地磁盘高速去重备份），减少 CPU 开销；需要云端同步时可自由开启 ChaCha20-Poly1305 端到端加密（密钥交由 OS Keychain 托管）；
  - 默认支持一键手动「立即备份」，同时可启用定时静默后台快照（`15 分钟 / 30 分钟 / 1 小时 / 2 小时`，默认 `1 小时`）。
- **多后端与 CLI 打通**：
  - 同一套内容寻址块存储支持 **Local 目录 / S3 / Cloudflare R2 / Aliyun OSS / MinIO / WebDAV**；
  - 完整配套命令行：`pica backup init|status|run|sync|list|restore|gc`。
- **本地历史快照隔离**：编辑器的单文件历史时间线（最多 40 份/文件）独立存放在 `user_data_dir()/history/<workspace-hash>/`（兼容读取旧工作区 `.pica-cache/history/`），避免在笔记目录制造额外缓存目录。
