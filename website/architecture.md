# 系统架构、测试护栏与隐私

Pica 在工程上坚持**严格单向分层、纯无状态核心（Sans-IO）、全局零 `unsafe` 与自动化视觉门禁**，避免随着功能增长演变成难以维护的大泥球。

---

## 一、20 个 Workspace Crate 的单向分层

| 层级 | 核心 Crate | 职责与边界 |
|---|---|---|
| **文本与语法底座** | `pica-buffer`, `pica-markdown` | 不可变 CoW `Rope`（行/列/UTF-8 偏移）与无损增量 Green/Red CST（CommonMark 652/652） |
| **编辑与状态机** | `pica-editor`, `pica-workspace`, `pica-workbench` | 选区、事务撤销栈、三视图投影、工作区索引、状态图写门控（纯 Sans-IO，零 UI 依赖） |
| **领域能力** | `pica-export`, `pica-sync`, `pica-publish`, `pica-media`, `pica-input-source`, `pica-pdf`, `pica-git`, `pica-github`, `pica-lark` | 离线导出、去重备份/同步、静态站发布、媒体探测、低延迟输入源感知、纯 Rust PDF、Git/GitHub/飞书协议 |
| **协议与插件** | `pica-settings`, `pica-ipc`, `pica-mcp` | 配置持久化、本地 Unix IPC、Agent 协议与修订号防冲突 |
| **交互宿主** | `pica-ui`, `pica-desktop`, `pica-cli` | Rune 原生 GPU 工作台、桌面入口与 CLI 控制面 |

仓库根 `Cargo.toml` 全局强制 `unsafe_code = "forbid"`（仅单一隔离的零依赖叶子 Crate `pica-input-source` 在 `macOS`/`Windows` 子模块内封装最小公开 OS API FFI），并由 CI 治理脚本严格守卫依赖边界（禁止引入传染性 MPL-2.0 依赖，禁止核心层反向依赖 UI）。

---

## 二、4 层代码级 UI 与稳定性自动化护栏

桌面软件的回归往往最难抓的是「逻辑没错，但画面挤扁、文字重叠、打字闪烁」。Pica 在 CI 与上游 Rune Canary 中部署了四层自动门禁：

1. **静态架构与 `#583` 设计禁令棘轮**（< 50ms，编译前执行）：
   - `scripts/check-architecture-purity.py`：守卫 4 个纯 Sans-IO 状态机与单写者边界；
   - `scripts/check-file-budget.py`：单文件行数上限与死代码棘轮；
   - `scripts/check-ui-invariants.py`：强制 `0/0` 禁止裸 `"document-scroll"`、不完整 `on_drag`、丢弃 `spawn`、`.backdrop_blur(`、`SystemMaterial::Popover`、`glyphs::SPARKLE`、`raw-block-index-canvas-key`、`sync-math-in-blocks`、`snapshot-cache-clear-in-ipc`、`unchecked-replace-from-disk` 与 `hover-shadows-group-opacity`；
   - `scripts/check_skill_version.py`：强校验 `Cargo.toml`、`SKILL.md`、实时 `pica skill --json`、双语官网文档与 macOS `Info.plist` 版本号完全一致。
2. **几何、人体工学与规范控件镜像审计**（`crates/pica-ui/src/layout_audit/`）：
   - 在真实 headless `rune::Runtime` 布局帧上检查全元素 NaN/零尺寸/越界/重叠/裁剪；
   - **E1–E5 与 H7–H9 人体工学断言**：阅读列防挤压与页边距浪费、富文本预览配比与防死黑、活跃代码块防水平静默裁切、重复/对称控件清理、Fitts's Law 可达性评分，以及基于 `pica-workbench::ui_mirror` 的零漂移控件矩阵（`docs/ui-action-matrix.zh-CN.md`）与 L6 双路线差分模拟器。
3. **帧级防残影、对抗式 Sniper 与深滚稳定回归**：
   - **T1–T4 瞬态帧审计**：在 16.6ms 中间帧验证零退出残影、零异常位移与严格不相交的 `agent_ranges`；
   - 内置确定性 **Layout Margin Sniper** 与 **Syntax & Input Sniper** 自动搜索边界极值并缩减最小反例；
   - 验证在标准文档与超 64 块虚拟化长文档深处点击公式/Mermaid、切换右/下停靠、拖拽宽度及关闭预览时均不回跳页首。
4. **上游 Rune Canary 与深度状态机 Fuzz**：
   - 定时追踪上游 `anomalyco/rune` 更新，三平台（Linux / macOS / Windows）全绿才自动同步；失败时先验基线再自动 `git bisect` 定位上游引入提交；
   - 夜间多随机种子交互 Fuzz 与状态图 Monkey 压测覆盖复杂窗口/分屏/弹窗切换。

---

## 三、数据隐私与离线承诺

- **本地优先、离线可用**：核心编辑、搜索、大纲、公式、Mermaid、批注、词库、本地历史、离线 PDF/HTML 导出与本地去重备份均无需联网。
- **零遥测**：Pica 不收集任何使用遥测、崩溃上报或笔记统计到远端服务器，「设置 → 数据统计」中的所有记录只存在你本机的数据目录。
- **按需联网且显式触发**：仅在你显式点击「检查更新」、配置云端同步（S3/WebDAV）、发布站点或使用飞书同步时才发起网络请求；版本检查接口匿名访问 GitHub 公开 Release 元数据，不携带任何 Cookie、登录态或笔记路径。
