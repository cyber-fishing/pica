# 工作台内存与交互回归

2026-12-13 在 Linux x86_64、glibc 2.39、Xvfb 和软件 Vulkan 上复测。桌面基线为 `febe0867`，本轮实现为 `d56ce808`。以下分开记录桌面进程、编辑器事务和 Rune 帧耗时。同一场景在不同机器或分配器上的绝对值会变化。测试时还存在其他编译和磁盘活动，毫秒值只用于定位开销。

## 打开工作区、阅读、输入和关闭

用 release 桌面程序打开隔离的临时工作区。工作区包含短笔记、密集中文与表情、10 MiB 富文本 Markdown 和 4096 × 4096 的 PNG。每篇 Markdown 都用 Page Down 翻页五次，输入一个字符，等窗口出现未保存标记，再撤销并关闭。两版使用相同的驱动。下表每个格子都是单次运行中的采样，单位为 MiB。

| 采样点 | 原版匿名内存 | 本轮匿名内存 | 原版进程峰值 | 本轮进程峰值 |
| --- | ---: | ---: | ---: | ---: |
| 启动空窗口 | 68.8 | 43.7 | 290.8 | 238.9 |
| 开库，尚未打开笔记 | 353.5 | 52.2 | 590.9 | 262.9 |
| 打开短笔记 | 437.3 | 52.3 | 676.9 | 265.1 |
| 在中文与表情文档中输入 | 462.2 | 87.4 | 712.5 | 310.2 |
| 打开 10 MiB 文档 | 589.9 | 250.0 | 841.1 | 473.5 |
| 在 10 MiB 文档中输入 | 671.9 | 250.0 | 923.1 | 473.2 |
| 撤销并关闭 10 MiB 文档 | 663.3 | 250.0 | 929.7 | 473.2 |
| 打开大图 | 219.7 | 259.8 | 929.7 | 483.1 |

匿名内存使用 `/proc/<pid>/smaps_rollup` 中的 `Pss_Anon`，进程峰值使用 `/proc/<pid>/status` 中的 `VmHWM`。两种口径有重叠。窗口与软件图形栈也计入进程。旧版在最后一张图片执行关闭时超时，表中截至打开图片。新版本能完成关闭，关图 2 秒后的匿名内存为 98.8 MiB。

顺序测试中，开图时的匿名内存比原版高 40.1 MiB。这个采样还包含前面几篇笔记的分配器余量。为分离这项影响，又从空窗口打开同一工作区，只看一张图片。在图片预览调整前的 `a33f855b`，开库和开图的匿名内存分别是 51.8 和 137.5 MiB。调整后分别是 52.2 和 61.2 MiB。单独开图的增量从 85.7 降至 9.0 MiB。可在两个程序路径后加 `picture.png --exercise` 复测。

关闭标签会断开不再使用的结果接收端，释放未引用的文档、预览和贴图。分配器仍可能保留已经归还的内存。复测中关闭富文本笔记 2 秒后匿名内存仍在 250.0 MiB，不能把峰值下降解释成每次关页都会立刻回到启动值。

```sh
cargo build --release --locked -p pica-desktop --bin pica-desktop \
  -p pica-editor --example memory_baseline --example replace_baseline
target_dir="${CARGO_TARGET_DIR:-target}"
xvfb-run -a python3 -I scripts/desktop_memory_baseline.py \
  "$target_dir/release/pica-desktop" "$target_dir/release/examples/memory_baseline" --exercise
```

另一次测量加上 `--image-zoom`。图片首次呈现、连续四次按 `=` 放大、按 `0` 适合窗口后分别测得 245.4、268.9、268.9 MiB 匿名内存。这轮包含额外操作，峰值为 493.8 MiB。另用独立窗口截取缩放前后画面，原图尺寸始终为 4096 × 4096，复位后的截图与初始截图一致。

PNG、JPEG 和 BMP 从已有的文件头提取尺寸。预览按窗口、屏幕比例和缩放级别选取像素尺寸。升级失败时保留已经显示的画面，切走时释放预览。缺少尺寸时沿用原解码路径。解码峰值仍受文件格式影响。

## 用户会感到停顿的操作

| 操作 | 优化前 | 复测 | 测量范围 |
| --- | ---: | ---: | --- |
| 保留一篇笔记，接连预览 48 篇 | 49 | 2 | 窗口持有的文档数，每篇 104,000 字节 |
| 500 篇笔记各命中一次 | 500 | 9 | 已挂载的搜索结果行 |
| 一篇笔记展开 500 个命中 | 500 | 36 | 已挂载的搜索结果行 |
| 约 109 万字符的笔记连续输入 | 5.66 ms | 2.06 ms | 无头工作台连续 100 次输入的中位耗时 |
| 有 16 个三列表格的文档连续输入 | 28.78 ms | 8.62 ms | Rune 回放 540 帧的 CPU 帧耗时 P95 |

前面三项取自各自修复前后的调试版测试。表格场景用 `12d7d89` 和 `946dea60` 的 release 版本，窗口 1340 × 892，每张表有 120 行数据，按 60 Hz 回放 75 个输入字符。除首帧外，超过 16.67 ms 的帧数从 74 降到 0。回放包括静止帧，不能由此推算真实硬件的端到端输入延迟。

```sh
PICA_PREVIEW_PROFILE=1 cargo test --locked -p pica-ui --lib \
  cycling_previews_releases_documents_resources_and_snapshots -- --nocapture
PICA_SEARCH_PROFILE=1 cargo test --locked -p pica-ui --lib \
  many_sources_and_expanded_notes_support_wraparound_and_open_the_exact_hit -- --nocapture
python3 -I scripts/bench-perf-memory.py --close-wait 2 --json /tmp/pica-bench.json
```

同机对一万篇笔记交替运行两个版本的 CLI 搜索，预热后各取五次的中位数。527 个命中的 JSON 输出逐字节相同，用时从 343.8 ms 降到 152.8 ms。单个小文件的中位值为 4.0 和 4.2 ms。小文件上启动耗时与系统负载的影响更明显。

## 一次替换一百万处

使用 release 编辑器示例，先完成搜索，再测从准备替换到提交的时间。每个场景都在独立进程中核对替换、撤销和重做后的完整正文。同一个可执行文件分别运行逐条事务和紧凑批量事务，峰值包含输入、索引和撤销历史。

| 内容 | 逐条耗时 | 批量耗时 | 逐条峰值 RSS | 批量峰值 RSS |
| --- | ---: | ---: | ---: | ---: |
| 相邻字符 `a` 换成 `b` | 9.02 s | 31.8 ms | 121.1 MiB | 7.6 MiB |
| 每个 `ab ` 中的 `ab` 换成 `d` | 10.07 s | 72.0 ms | 161.5 MiB | 49.6 MiB |
| 正则 `(猫)` 换成 `${1}x` | 10.10 s | 147.1 ms | 170.9 MiB | 59.9 MiB |
| 删除相邻字符 | 3.00 s | 20.5 ms | 91.2 MiB | 7.2 MiB |

```sh
driver="${CARGO_TARGET_DIR:-target}/release/examples/replace_baseline"
for case_name in plain spaced captures delete; do
  /usr/bin/time -f 'peak_kib=%M' "$driver" 1000000 "$case_name" individual
  /usr/bin/time -f 'peak_kib=%M' "$driver" 1000000 "$case_name"
done
```

桌面版对大批次在后台准备正文和语法树，提交前核对文档、分屏、版本、选区、读写模式和查找条件。生成的替换文字总量上限取 64 MiB 与原文长度中的较大值。超限整批取消，原文保持不变。相同内容不产生修改记录。用户仍可单次替换并前进。

## 回归范围

`bash scripts/check.sh` 覆盖工作区默认构建和关闭默认功能的 UI 构建。本轮共通过 3,825 项 Rust 测试，两个配置有重复用例，按仓库配置忽略 15 项。另有 34 项脚本测试和 12 组窗口截图检查通过。窗口覆盖浅色和深色写作、命令面板、插件、分屏、公式与大纲、自定义语法、长文档、统计、批注、语法工作台和长表格定位。

```sh
bash scripts/check.sh
python3 -I -m unittest discover -s scripts -p 'test_*.py'
cargo build --locked --release -p pica-ui --features rune/tooling -p pica-desktop
xvfb-run -a python3 -I scripts/pica-visual-check.py \
  --bin "${CARGO_TARGET_DIR:-target}/release/pica-desktop" \
  --out-dir /tmp/pica-visual-check
```

## 在 macOS 上复核

使用同一份语料和 release 版本，依次记录启动、打开工作区、打开大笔记、输入、撤销、关闭及空闲后的 `pica status --json` 输出。保存 `memory` 中的物理占用、峰值和 RSS，另记显示缩放比例。对照时应使用同一机器的同一个指标。本次没有 macOS 实机读数。
