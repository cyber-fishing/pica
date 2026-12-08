# #129 全链路内存基线与派生缓存验收记录

> 核对日期：2026-11-28。基线为 `main a977c7798bc645859cab1383f510f90e04c3ec63`，对照代码为该提交加 `perf/memory-baseline` 分支改动。
>
> 状态：**部分完成，不能据此关闭全部内存工作**。本文同时记录降低、持平和上升的采样，不把 Green 分配模型当作 RSS，也不把 GPUI 测试宿主当作生产 GPU/font-stack 验收。

## 1. 本轮边界

本轮完成四项可独立验证的工作：

1. 建立 release 独立进程基线，同时报告进程 RSS、VmHWM 和原 Green retained-byte 模型；覆盖 parse、headless projection、缓存稳定和连续编辑后。
2. Document 根和 `BlockMeta` 已有持久 `SumTree`。新增 `GreenNode::children_iter()`，让 Red children、Green 结构相等、Hash 和 Debug 直接消费持久索引，不在热路径物化第二份根 flat；原 `children()` 仅保留为显式兼容入口。
3. inline 与 DisplayMap 使用 `ReferenceSnapshot` 记录成功和失败的 link/footnote 查找。快照直接保存有效 `LinkDefinition` 或脚注编号并逐值比较，不用 hash 碰撞概率保证正确性；无依赖块可跨 reference epoch 复用，新增定义也会使旧失败查找失效。
4. inline 和诊断块缓存改为同时受 entry 数与保守 heap-byte 权重限制的 LRU。inline 另设全局仅一条的 oversized 槽位，同树重复消费可命中，新超大值替换旧值而不积累编辑代际。完整文档诊断缓存改用 `Weak<GreenNode>`，避免仅因缓存保留旧 CST；诊断块命中把缓存值 rebase 到新 base，再只 clone 一次给调用者。

预算如下：

| 缓存 | byte weight 上限 | entry 上限 | 超预算单值 |
| --- | ---: | ---: | --- |
| resolved inline（常规 LRU） | 32 MiB | 4,096 | 另见下方单个 oversized 槽位 |
| resolved inline（oversized） | 一个值的权重 | 全局 1 条 | 新超大值原子替换旧值；同树重复消费者可命中 |
| 块诊断 | 64 MiB | 65,536 | 正常计算，但不缓存 |
| 完整文档诊断 | 16 MiB | 每棵同源树序列 1 条 | 不保留完整结果 |

byte weight 包含值、字符串/Vec 的已分配容量、Green subtree，以及 LRU map/list 的内联存储；共享 Green subtree 会被保守重复计权。它不包含 HashMap capacity slack、allocator bookkeeping、Rope、Red 视图、DisplayMap、字体或 GPU 资源，因此**预算数值不是 RSS 上限**。inline 总权重上界是“常规 32 MiB + 当前单个 oversized 值”，不是固定 32 MiB；该例外防止同一不可变超大块被首帧、诊断等消费者重复解析，同时禁止按编辑代际保留多份超大树。

文档级诊断仍按根身份与 reference epoch 失效：重复定义、未使用定义等事实不是单个 inline 块的局部快照可以证明的。

## 2. 可复现方法

### 2.1 命令

```bash
# 每个语料自动启动一个独立进程；只输出 JSON，不输出正文。
CARGO_TARGET_DIR=/tmp/pica-memory-current \
  scripts/memory_baseline.sh > /tmp/pica-memory-current.jsonl

# 单独验证旧根 flat 与持久迭代器的差异。
CARGO_TARGET_DIR=/tmp/pica-memory-current \
  cargo build --manifest-path "$PWD/Cargo.toml" --release \
  -p pica-editor --example memory_baseline
/tmp/pica-memory-current/release/examples/memory_baseline \
  root-scan rich_10_mib

# 可选 GPUI 测试宿主；每种语料仍是独立测试进程。
PICA_MEMORY_UI=1 CARGO_TARGET_DIR=/tmp/pica-memory-ui-current \
  scripts/memory_baseline.sh > /tmp/pica-memory-ui-current.log
```

脚本显式传入 `--manifest-path`，因此可以从任意当前目录调用某个 worktree 的脚本。前后对照必须使用不同 `CARGO_TARGET_DIR`；同名 package 共用 target/fingerprint 不能证明执行的是对应 worktree 的二进制。本轮旧版使用全新的 `/tmp/pica-memory-main-actual-target`，新版使用 `/tmp/pica-memory-current-target`。此前未固定 manifest 的对照数据全部废弃，不进入本文结论。

本机只有 xkbcommon runtime `.so.0`，缺少开发包提供的 linker symlink。GPUI 构建通过 `LIBRARY_PATH=/tmp/pica-ui-libs` 指向临时目录，其中 `libxkbcommon.so` 与 `libxkbcommon-x11.so` 分别链接到系统对应 `.so.0`。这没有修改系统安装、Cargo 依赖或测试代码；初次缺少该路径时的链接失败不作为测试数据。

fixture 只由示例 Markdown、CJK、emoji 和 `example.com` 生成，不读取或上传私人笔记。`fixture` 使用 `create_new`，不会覆盖已有文件。

### 2.2 阶段定义

| 阶段 | 采样边界 |
| --- | --- |
| `parse` | 构造 `Rope` 与 `SyntaxTree` 后，生成语料的临时 `String` 已释放 |
| `headless_projection` | 构造完整 headless `DisplayMap` 后；不是 GPUI 首帧 |
| `cache_stable` | 保留 map，先计算并释放一次诊断，再计算并保留第二次诊断后；elapsed 包含 cold + warmed 两次调用 |
| `after_edits` | 连续执行 reparse 与 `DisplayMap` splice，再计算一次诊断后 |
| `red_root_traversal` | 独立 `root-scan` 中强制 `collect::<Vec<_>>()` 根 Red children，并在采样前后 `black_box` 整个 Vec |
| `gpui_test_first_frame` | `add_window_view` 返回后立即读取首帧统计，在 resize/focus/run-until-parked 之前 |

`after_edits` 的内存采样严格早于全量对照 CST、全量诊断和 fresh map 的构造；否则 allocator 释放后的保留会伪装成编辑缓存增长。采样之后仍逐字段断言 Green、`ReferenceIndex`、`DiagnosticSet` 相等，并比较 DisplayMap fold/display 长度及多个 offset/bias 坐标。

Linux RSS/VmHWM 来自 `/proc/self/status`。RSS 是采样时驻留，VmHWM 是进程历史高水位；两者都受 allocator 与先前阶段影响。单次对照可以说明本次观测，不能替代多次统计或跨平台结论。Green bytes 是确定性 retained 模型，同样不能替代 RSS。

### 2.3 固定语料与环境

| 语料 | source bytes | 编辑次数 | 覆盖点 |
| --- | ---: | ---: | --- |
| `rich_10_mib` | 10,485,760 | 8 | 富 Markdown、链接、公式、代码、表格、CJK/emoji |
| `500_tables` | 148,577 | 8 | 500 张表格与大量块 |
| `50_nested_containers` | 121 | 8 | 50 层容器 |
| `dense_cjk_emoji` | 270,000 | 8 | 高密度 CJK、emoji、组合字符与 inline 语法 |
| `single_block_edits` | 2,490,368 | 32 | 32,768 个 soft line 同属一块，持续重解析同一超大 inline block |

环境：Linux 6.8.0-124-generic x86_64，rustc 1.100.0 (`0ef1bc386 2026-11-09`)，release profile。UI 测试 backend 明记为 `gpui-test-fixed-pitch`；它不是生产 GPU、系统字体或真实首屏验收。

## 3. 全链路 headless 对照

### 3.1 RSS 与 VmHWM

以下每项都是独立进程的一次 release 采样；Δ 为新版减旧版。负值表示下降，正值表示上升。

| 语料 | 阶段 | main RSS MiB | 新版 RSS MiB | Δ RSS MiB | main VmHWM MiB | 新版 VmHWM MiB |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| rich_10_mib | parse | 310.035 | 310.055 | +0.020 | 318.645 | 318.637 |
| rich_10_mib | headless_projection | 454.230 | 460.762 | +6.531 | 454.230 | 460.762 |
| rich_10_mib | cache_stable | 510.551 | 523.754 | +13.203 | 510.551 | 523.754 |
| rich_10_mib | after_edits | 513.551 | 523.754 | +10.203 | 513.551 | 523.754 |
| 500_tables | parse | 8.004 | 8.078 | +0.074 | 8.004 | 8.078 |
| 500_tables | headless_projection | 8.285 | 8.438 | +0.152 | 8.285 | 8.438 |
| 500_tables | cache_stable | 9.762 | 10.371 | +0.609 | 9.762 | 10.371 |
| 500_tables | after_edits | 10.605 | 11.355 | +0.750 | 10.605 | 11.355 |
| 50_nested_containers | parse | 2.824 | 2.746 | -0.078 | 2.824 | 2.746 |
| 50_nested_containers | headless_projection | 2.828 | 2.875 | +0.047 | 2.828 | 2.875 |
| 50_nested_containers | cache_stable | 2.828 | 2.891 | +0.062 | 2.828 | 2.891 |
| 50_nested_containers | after_edits | 2.891 | 2.953 | +0.062 | 2.891 | 2.953 |
| dense_cjk_emoji | parse | 6.824 | 6.828 | +0.004 | 6.824 | 6.828 |
| dense_cjk_emoji | headless_projection | 16.711 | 17.430 | +0.719 | 16.711 | 17.430 |
| dense_cjk_emoji | cache_stable | 19.895 | 21.668 | +1.773 | 20.000 | 22.000 |
| dense_cjk_emoji | after_edits | 20.258 | 21.668 | +1.410 | 20.258 | 22.000 |
| single_block_edits | parse | 20.348 | 20.340 | -0.008 | 38.000 | 38.000 |
| single_block_edits | headless_projection | 113.551 | 113.562 | +0.012 | 114.695 | 115.695 |
| single_block_edits | cache_stable | 127.551 | 127.562 | +0.012 | 127.551 | 127.562 |
| single_block_edits | after_edits | 2193.578 | 290.043 | **-1903.535** | 2193.578 | 290.043 |

结论必须限定到对应语料：

- `single_block_edits` 连续 32 次编辑后的 RSS 与 VmHWM 都从 2193.578 降到 290.043 MiB（**-86.78%**）。旧 entry-only cache 能保留多代超大 resolved inline 子树；新版只保留常规有界 LRU 和当前一个 oversized 值，不再按编辑代际无界累积。
- 其他语料没有普遍下降。富文档 cache-stable 增加 13.203 MiB，500 表格增加 0.609 MiB，高密度 CJK/emoji 增加 1.773 MiB；这些结果可能包含快照、链表和 allocator 差异，单次采样不能进一步分解因果。不得宣称 byte-LRU 在所有场景降低 RSS。
- 超大单块 projection 与 cache-stable RSS 在两版间都只差 0.012 MiB；cold + warmed 诊断 elapsed 为 50.226 / 53.016 ms。两轮 32 次编辑本身分别为 170.788 / 171.289 s，仍都是约 3 分钟，不能宣称编辑速度达标。**2026-12-07 复测：8.22 s**（约 257 ms / 次）。下降来自 `pica-markdown` 行内强调解析的二次遍历修复（见 [Pica 核心契约](core-contract.zh-CN.md) G-1），不是本轮 byte-LRU 的效果；单次按键仍远高于 1 ms 预算，仍不能宣称编辑速度达标。

### 3.2 原 Green 指标

两版 `run_one` 的当前树 Green bytes 相同；root flat 的额外物化由下一节单独强制验证。缓存和 Rope/Red/DisplayMap 不在这个模型中。

| 语料 | Green bytes | B/source-byte |
| --- | ---: | ---: |
| rich_10_mib | 229814688 | 21.916837 |
| 500_tables | 4073184 | 27.414633 |
| 50_nested_containers | 10064 | 83.173554 |
| dense_cjk_emoji | 2887544 | 10.694607 |
| single_block_edits | 15204720 | 6.105411 |

即使采用 byte 而不是 char 作分母，所有语料仍高于 4 B/source-byte；深层容器的小语料固定开销尤其明显。本轮没有改变这一未达结论。

> **2026-12-07 更正**：上表是 2026-11-28（#129）当时的历史值，保留原文不动。2026-12-01 的 `b28065d` / `1f33298` 把 Green 的 token / block 存储改为紧凑无损记录后，同一语料（`memory_baseline.rs` 的语料构造自 `f96d868` 起未改动，只新增了一个报告字段）、同一入口 `SyntaxTree::green_memory_bytes` 在 2026-12-07 的本机复测为：
>
> | 语料 | #129 B/source-byte | 当前 B/source-byte | 当前 Green bytes |
> | --- | ---: | ---: | ---: |
> | rich_10_mib | 21.916837 | **7.583603** | 79,519,836 |
> | 500_tables | 27.414633 | **22.784038** | 3,385,184 |
> | 50_nested_containers | 83.173554 | **69.818182** | 8,448 |
> | dense_cjk_emoji | 10.694607 | **7.250163** | 1,957,544 |
> | single_block_edits | 6.105411 | **0.763327** | 1,900,966 |
>
> 复测命令：`cargo run --release --locked -p pica-editor --example memory_baseline -- one <case>`，取 `phase = parse` 一行。数值下降来自表示变化，不是统计口径放宽。**判定不变：预算仍未达到**（目标是 `≤ 4 B/char`，且 `B/char` 与 `B/source-byte` 在 CJK 文本中不能混同；即使按 byte 计，四个语料仍高于 4）。当前值与缺口跟踪见 [Pica 核心契约](core-contract.zh-CN.md) §5.3 与 G-3。

## 4. 根 flat 的确定对照

`root-scan rich_10_mib` 强制实际收集 365,783 个根 children。两版生成相同的 Red 元素；旧版另外物化兼容 flat，新版不物化。

| 指标 | `main a977c779` | 持久 `children_iter()` | 差值（新版 - 旧版） |
| --- | ---: | ---: | ---: |
| parse Green bytes | 229,814,688 | 229,814,688 | 0 |
| root traversal 后 Green bytes | 235,667,232 | 229,814,688 | **-5,852,544** |
| cache-stable Green bytes | 235,667,232 | 229,814,688 | **-5,852,544** |
| parse RSS MiB | 310.160 | 310.109 | -0.051 |
| root traversal 后 RSS MiB | 348.758 | 344.867 | -3.891 |
| cache-stable RSS MiB | 389.914 | 406.871 | +16.957 |

Green 的 5,852,544-byte 差值是确定的结构去重结果。RSS 没有在每个阶段同步下降：root traversal 采样低约 3.891 MiB，但该独立实验的 cache-stable 采样反而高约 16.957 MiB。因此只能宣称旧根 flat 被消除，不能把某一阶段 RSS 差值外推成整应用固定收益。

## 5. GPUI 测试宿主对照

两版各执行 15 条记录：5 种语料 × parse / 首帧 / cache-stable，每次都是一个新测试进程。首帧均在 `add_window_view` 返回后、resize/focus 前采样，且两版 `visible_blocks` 一致。这里的 ms 与内存都来自固定测试字体栈，不是生产 GPU/font-stack 结果。

| 语料 | 阶段 | main RSS MiB | 新版 RSS MiB | Δ RSS MiB | main VmHWM MiB | 新版 VmHWM MiB | Δ Green bytes | main ms | 新版 ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| rich_10_mib | parse | 319.000 | 318.652 | -0.348 | 326.508 | 326.164 | +0 | 853.331 | 809.276 |
| rich_10_mib | gpui_test_first_frame | 560.504 | 580.691 | +20.188 | 560.504 | 580.691 | -5852544 | 7727.382 | 8590.790 |
| rich_10_mib | cache_stable | 596.484 | 616.688 | +20.203 | 596.484 | 616.688 | -5852544 | 35.211 | 32.064 |
| 500_tables | parse | 16.641 | 16.508 | -0.133 | 16.641 | 16.508 | +0 | 30.895 | 31.473 |
| 500_tables | gpui_test_first_frame | 27.273 | 27.223 | -0.051 | 27.273 | 27.223 | -16032 | 65.392 | 81.490 |
| 500_tables | cache_stable | 28.961 | 29.016 | +0.055 | 28.961 | 29.016 | -16032 | 0.957 | 0.943 |
| 50_nested_containers | parse | 11.355 | 11.246 | -0.109 | 11.355 | 11.246 | +0 | 1.216 | 0.949 |
| 50_nested_containers | gpui_test_first_frame | 20.121 | 19.863 | -0.258 | 20.121 | 19.863 | -32 | 2.042 | 2.088 |
| 50_nested_containers | cache_stable | 20.211 | 19.996 | -0.215 | 20.211 | 19.996 | -32 | 1.066 | 1.045 |
| dense_cjk_emoji | parse | 15.480 | 15.301 | -0.180 | 15.480 | 15.301 | +0 | 29.854 | 20.050 |
| dense_cjk_emoji | gpui_test_first_frame | 60.348 | 61.324 | +0.977 | 60.348 | 61.324 | -160016 | 172.868 | 206.361 |
| dense_cjk_emoji | cache_stable | 60.629 | 61.852 | +1.223 | 60.629 | 61.852 | -160016 | 0.246 | 0.247 |
| single_block_edits | parse | 28.969 | 28.676 | -0.293 | 45.000 | 45.000 | +0 | 83.059 | 80.955 |
| single_block_edits | gpui_test_first_frame | 203.930 | 203.398 | -0.531 | 250.711 | 250.555 | -32 | 6414.007 | 6342.902 |
| single_block_edits | cache_stable | 203.930 | 203.461 | -0.469 | 250.711 | 250.555 | -32 | 56.132 | 50.582 |

- 富文档 GPUI 路径确实触发旧根 flat：首帧 Green 减少确定的 5,852,544 bytes，但同点 RSS 增加 20.188 MiB。结构去重与进程 RSS 必须分别下结论，不能再用早期“首帧稳定降低约 9 MiB”的撤回数据。
- 500 表格、深层容器和超大单块首帧 RSS 小幅下降，富文档与 dense CJK/emoji 上升；没有支持“所有 UI 首帧都省内存”的证据。
- 完全不缓存 oversized 的中间实验曾使超大单块首帧达到 42.553 s。最终单槽版本为 6.343 s（旧版 6.414 s），代价是 after-edits RSS 从该中间实验的 209.457 增至 290.043 MiB；即用当前一个值的驻留换取同一不可变块的重复消费复用。
- 富文档和超大单块测试首帧仍分别达到约 8.6 s 和 6.3 s。它们揭示完整构建管线的成本，但不能替代真实应用首屏 `<100 ms` 的专项验收。

## 6. 正确性回归

- 通用 `ByteLru` 覆盖 LRU 提升、同 key 替换、超大值不进入常规 LRU、entry 上限，以及 2,000 次确定性混合 get/get_mut/insert 后逐次检查双向链表与 weight 不变量；inline 层另有 oversized 命中、全局单槽替换、常规/超大双向转换不重复的回归。
- inline cache 覆盖无依赖块跨 epoch 保留、旧失败查找在新增定义后失效、脚注首次定义顺序变化、6,000 段落下的 entry/byte 上限，以及 CRLF/CJK/emoji 的增量与全量 Green 等价。
- DisplayMap 覆盖引用块重算、普通段落与直接链接块共享，并比较所有相关 offset、bias 和 fold 数。
- 根遍历测试确认 `children_iter()`、Red children、结构相等与 Hash 不初始化兼容 flat；只有显式调用旧 `children()` 才允许 flat 出现。
- 既有增量属性测试继续逐字段比较 Green、`ReferenceIndex` 与 `DiagnosticSet`，没有削弱断言或通过缩减语料制造通过。

最终代码实际执行并通过：

- `cargo test -p pica-markdown`：45 个库单元测试及全部集成/doc 测试。
- `cargo test -p pica-editor --lib`：21 个测试；`cargo test -p pica-editor --test display_map_incremental`：4 个测试。
- `cargo clippy -p pica-markdown -p pica-editor --all-targets -- -D warnings`。
- `cargo clippy -p pica-ui --test memory_baseline -- -D warnings`。
- release headless 两版各 20 条记录及采样后的全部等价断言；GPUI 两版各 15 条记录，测试均通过。
- `cargo fmt --all -- --check`、`bash -n scripts/memory_baseline.sh` 与 `git diff --check`。

这些是本轮相关套件，不冒称全 workspace 或生产平台验收。

## 7. 未完成与后续门槛

- 富 Markdown 的 Green 仍显著高于 4 B/source-byte；本轮没有完成单分配节点或小角色紧凑表示，不能宣称 CST 表示预算达标。
- byte-weighted LRU 保证常规确定性权重模型有界，单个 oversized 槽位把额外驻留限制为一个当前值，但不保证所有语料 RSS 都下降；多个不同超大块交替访问仍会争用这一槽位。
- 连续编辑同一超大 inline block 仍是明显性能问题。后续应优化 inline 表示与可拆分计算，而不是简单提高预算、保留无限旧树或跳过等价检查。
- 顶层 Green children 与 `BlockMeta` 仍各自保存索引；本轮消除的是重复根 flat，不是统一所有顶层元数据存储。
- GPUI 固定测试字体栈结果不能替代真实应用 GPU/font stack、首屏 `<100 ms`、Windows 或 macOS 验收。

## 7. 真实桌面进程与全库诊断（#243）

在 Linux x86_64 用 release 版 Pica 和 Xvfb（Vulkan lavapipe 软件渲染）启动真实窗口，每次冷启动使用独立配置、数据目录和 IPC 端点。按同一顺序打开工作区、小笔记、270,000 字节 CJK/emoji 笔记、10 MiB 富 Markdown 和 4096 × 4096 PNG，并使用 Ctrl+W 关闭每个标签。下表每个区间是两次独立进程的采样值，单位 MiB。

| 采样点 | 改动前 RSS | 按需诊断后 RSS |
| --- | ---: | ---: |
| 空闲窗口 | 172.7–178.0 | 172.2–172.7 |
| 富工作区，尚无打开标签 | 529.3–534.4 | 175.0–175.2 |
| 打开 33 字节笔记 | 556.3–560.5 | 181.7–182.1 |
| 打开 270,000 字节 CJK/emoji | 570.1–573.5 | 227.7–227.9 |
| 打开 10 MiB 富 Markdown | 937.6–941.1 | 595.1–595.2 |
| 关闭 10 MiB 标签，等待 2 秒 | 1087.1–1090.6 | 744.3–745.3 |

额外空目录对照为 174.8 MiB。富工作区尚无打开标签时，匿名比例驻留（`Pss_Anon`）从 412.7–417.5 MiB 降到 59.8–59.9 MiB。构造 Problems 页前主动扫描全部文档会临时解析宽大的 Markdown 文件；独立对照表明让扫描随页面可见性启动，能消除普通打开工作区这一步的内存增量。活动栏在 Problems 隐藏时显示当前文档的诊断数。

打开 10 MiB 样本仍多驻留约 420 MiB，关闭两秒后达到约 745 MiB。当前采样不能分解文档树、尚在运行的派生分析、allocator 保留和软件渲染使用的比例。PNG 测试使用的是尚有图片占位页的桌面版本，不能用于估算实际图片解码。后续在 macOS Release 记录 physical footprint 与 Instruments 分配栈，再比较媒体、PDF、滚动编辑和多标签。两次 Linux 对照不能替代 Mac 真机数据。

复现命令（需要系统 Xvfb、xwininfo、libX11、libXtst 及可用的 Vulkan 实现）：

```sh
cargo build --locked --release -p pica-desktop
cargo build --locked --release -p pica-editor --example memory_baseline
xvfb-run -a python3 scripts/desktop_memory_baseline.py \
  target/release/pica-desktop target/release/examples/memory_baseline
```

## 8. 独立图片预览的冷启动对照（#243）

独立预览原先把原图像素上传给 GPUI。新版本在后台把位图缩到窗口物理像素的宽高界限，维持宽高比，并随窗口扩大重新准备预览。笔记内嵌图片仍使用原加载路径。预览先发布像素，随后读取同目录的切换候选。

沿用 §7 的 Linux x86_64、release、1280 × 900 Xvfb 与 Vulkan lavapipe 条件，只打开单张 4096 × 4096 PNG，每个版本各冷启动两次。下表为进程 RSS，单位 MiB。

| 采样 | 原尺寸预览 | 按窗口尺寸预览 |
| --- | ---: | ---: |
| 工作区已打开，未打开标签 | 175.3–175.4 | 175.8–175.9 |
| 打开图片并等待 3 秒 | 369.1–369.2 | 189.6–189.8 |
| 关闭图片并等待 2 秒 | 178.0–178.1 | 190.5–190.6 |

显示期间减少约 179 MiB RSS，匿名 PSS 从 252.8–252.9 MiB 降至 72.7–72.8 MiB。关闭后本轮新版仍多驻留约 12 MiB，保留为后续分析项。当前路径仍在受限解码器中先解出原尺寸像素再缩放，Mac physical footprint 和分配栈尚待采样。

对照时在 §7 命令末尾传入 `picture.png`，单独打开图片，避免此前打开的大文档影响采样。


## 9. Linux 关闭大文档后的分配器保留（#243）

在 Linux x86_64、glibc、Xvfb 1280 × 900 和 Vulkan lavapipe 环境里，使用包含 #265 的 release 桌面构建做两次冷启动。每次只打开同一份 10 MiB 富 Markdown。关闭标签后继续采样，并在已独立隔离的测试进程内调用一次 glibc `malloc_trim(0)`。所有数值单位为 MiB。

| 时点 | 进程 RSS | 匿名 PSS |
| --- | ---: | ---: |
| 工作区已打开，尚无标签 | 182.5–182.7 | 61.1 |
| 笔记打开后 3 秒 | 568.8–569.1 | 447.3 |
| 关闭后 2 秒 | 730.5–730.7 | 602.5 |
| 关闭后 14 秒 | 704.6–704.8 | 576.6 |
| trim 后 2 秒 | 199.0–199.1 | 70.9–71.0 |

同一进程里，trim 前后的匿名 PSS 相差约 506 MiB，文件映射 PSS 基本持平。关闭以后观察到的大部分匿名驻留可由 glibc 归还，剩余约 10 MiB 的匿名 PSS 增量仍待分解。打开文件时的 CST、编辑器布局、渲染峰值和 macOS physical footprint 需要各自独立采样。

> **2026-12-07 补充：无头核心的驻留分解。** 上表的 506 MiB 与剩余约 10 MiB 都来自**真实桌面进程**。为了确定核心本身在关闭后是否保留内存，另用一次性探针（未入库）在同一台 Linux 机器上只测无头核心，走真实的 `WorkspaceSession::open` → `open_document` → `close_document` 并显式 drop 返回的 `DocumentSession`，每个采样点之前由 `LD_PRELOAD` 的 `scripts/fixtures/glibc_memory_trim.c` 执行一次 `malloc_trim(0)`。10 MiB 富 Markdown 的完整会话峰值 `RssAnon` 为 155.2–156.1 MiB，关闭并 trim 后为 2.8 MiB；连续四轮开/关为 2.8 → 3.0 → 3.0 → 3.0 MiB，不随轮次增长。剩余约 2.2 MiB 由 glibc `mallinfo2` 归因为分配器空闲页（存活分配 `uordblks` 稳定在 0.53–0.54 MiB），`MALLOC_ARENA_MAX=1` 下数值不变。分阶段看，工作区层残留 0，文档开/关 +0.6 MiB，加上按需投影与资源分析 +1.7 MiB。
>
> 结论：核心在关闭后不保留文档级内存，行内缓存与诊断缓存随 `SyntaxTree` 一起释放。本节剩余约 10 MiB 里的绝大部分属于桌面常驻状态（窗口、布局缓存、GPUI 运行时），**不是编辑器核心**，但仍然未分解；macOS physical footprint 与分配栈数据仍无。完整表格与判定见 [Pica 核心契约](core-contract.zh-CN.md) §5.5 与 G-4。

已打开文档的同步诊断结果、异步结果和排队的分析所属同一个文档 ID。最后一个标签关闭时，桌面释放对应缓存，并取消该 ID 的待处理分析。仍在执行的后台解析按当前任务边界结束，结果在文档关闭或 revision 变化后丢弃。

复现实验需 Linux glibc、`cc` 和 §7 的桌面基准依赖。探针仅注入本次合成实验的单个 Pica 进程。

```sh
xvfb-run -a -s '-screen 0 1280x900x24' python3 scripts/desktop_memory_baseline.py \
  --trim-after-close target/release/pica-desktop target/release/examples/memory_baseline rich_10_mib.md
```

## 10. 改版前的真实桌面写作基线（#243、#295）

2026-12-01 使用 `main` 的 `03b3274` 树构建 release 桌面版。机器为 Intel Xeon Platinum 8350C，Linux x86_64 6.8.0-124-generic。显示环境为 1280×900 的 Xvfb 和 Vulkan 软件渲染，应用采用默认字体、字号和 1× 逻辑缩放。主机的 Latin 和中文回退分别是 DejaVu Sans 与 Noto Sans CJK SC。Xvfb 未报告有效刷新率，本次输入由 XTest 发送。

各轮使用独立进程、工作区、配置和数据目录。依次打开工作区、270,000 字节混排文档、10 MiB 富 Markdown 和 4096×4096 PNG。打开 Markdown 后发送五次 Page Down，再插入一个字符。记录标题出现未保存标志后的 RSS，撤销后核对标志消失，再关标签。自动保存设为关闭。每个区间汇总三轮，单位为 MiB。

| 采样点 | RSS | 匿名 PSS |
| --- | ---: | ---: |
| 空闲窗口 | 179.0–179.5 | 59.8–59.9 |
| 工作区打开 | 182.1–182.6 | 61.2 |
| 打开 270,000 字节混排文档 | 234.8–235.7 | 107.4 |
| 混排文档插入字符后 | 234.8–235.7 | 107.4 |
| 打开 10 MiB 富 Markdown | 603.7–604.8 | 476.2–476.6 |
| 富 Markdown 翻页后 | 646.4–682.5 | 519.0–554.1 |
| 富 Markdown 插入字符后 | 726.6–727.6 | 598.9–599.2 |
| 富 Markdown 撤销编辑、关标签后 | 699.7–700.7 | 571.9–572.3 |

到关闭大笔记为止，进程峰值 RSS 为 760.3–761.0 MiB。之后在同一个进程打开 PNG 时 RSS 为 712.6–714.4 MiB，这个值包含之前操作留下的驻留内存。独立图片对照见 §8。

从提交打开请求到 X11 窗口标题出现文件名，混排文档用时 119.5–121.4 ms，富 Markdown 为 1821.7–1973.6 ms。该值包含 IPC 和最多一个轮询间隔，绘帧 P50/P95、首次可编辑时间、真人任务走查及 macOS physical footprint 继续由 #295 和 #243 跟踪。

```sh
xvfb-run -a -s '-screen 0 1280x900x24' python3 scripts/desktop_memory_baseline.py \
  --exercise target/release/pica-desktop target/release/examples/memory_baseline \
  dense_cjk_emoji.md rich_10_mib.md picture.png
```

## 11. 超出条目预算时跳过逐块诊断缓存（#243）

同一份 10 MiB 富 Markdown 有 365,783 个顶层块。旧版扫描到后面时已经把前面的块逐批逐出。两次 Linux 无界面运行各保留 65,536 项，连续扫描的命中数均为 0。超过该条目预算时，新版仍计算并缓存当前修订的完整诊断，跳过逐块插入；普通文档沿用逐块复用，保持增量编辑行为。

沿用 §10 的 Linux release、Xvfb、Vulkan lavapipe、同一文件序列与操作，两版各启两个独立进程。RSS 以 MiB 计。

| 10 MiB 样本 | 改动前 | 改动后 |
| --- | ---: | ---: |
| 打开后 | 604.3–604.6 | 574.7–575.4 |
| 五次翻页后 | 661.9–665.8 | 678.6–683.4 |
| 单字符编辑后 | 727.2–727.4 | 700.5 |
| 关闭标签后 | 700.3–700.5 | 700.8 |
| 截至关闭标签的 `VmHWM` | 760.1–762.2 | 700.8 |

这组输入打开时少约 29 MiB，编辑后少约 27 MiB，峰值少约 60 MiB。翻页采样高约 13–22 MiB，关闭后的驻留接近原值。270,000 字节混排对照在两版均约 235 MiB；大文件的布局与分配器残留继续由 #243 跟踪。macOS physical footprint 仍需实测。
