# ADR 0009 · Cargo Workspace 依赖边界

状态：已接受。

## 决策

Cargo manifest 定义真实的依赖边。`scripts/check-workspace-dependencies.py` 定义允许的生产/构建边与测试例外，取 `cargo metadata --locked --all-features` 的解析图进行校验，包含所有受支持的目标平台条件边。每个新增 Workspace 成员都要显式登记自身的允许边。生产和构建边遵循单向关系，测试可复用对应生产依赖，额外的跨层 fixture 依赖逐项登记。`pica-publish` 依赖 `pica-export`、`pica-git`、`pica-settings`、`pica-workspace`，且不链接 GPUI（ADR 0010）。`pica-editor → pica-export` 属于现有的格式化 AST 等价验证。启用 fixture feature 的 crate 自身 dev 依赖也逐项登记。

`pica-ui` 拥有 GPUI，`pica-desktop` 通过 `pica-ui` 组装应用。其他 crate 的正常构建及直接测试图都受 GPUI 禁令约束。第三方 Markdown 解析器禁令覆盖所有 crate。仅桌面宿主的依赖图允许 `gpui-base → markdown` 和 `gpui-component → markdown` 两条传递边。ADR 0001 的组件门面门禁限制 UI 对组件库解析能力的源码访问。依赖违规报告指出 Workspace crate 和引入解析器的边。边界脚本的 `--graph` 输出当前解析图，供变更复审。

`pica-alloc` 没有依赖，只向 `pica-ui` 暴露"把空闲堆页归还系统"一个函数。它与 `pica-media-avf` 一样是平台 FFI 的落点，因此不继承 workspace 的 `unsafe_code = "forbid"`，每个 `unsafe` 块写明所依赖的不变量；其余 crate 仍禁止 `unsafe`。非 glibc 平台编译为空操作。

Workspace 成员直接引用的同名第三方 crate 只解析到一个包。各成员继承根 `Cargo.toml` 中的版本要求，并可按自身用途增加 feature。门禁核对各目标平台的直接生产、构建和测试依赖，按实际 crate 名归组，以报告发生分歧的包和调用方。第三方依赖内部的版本选择由各自上游维护。

## 方案取舍

保留 `cargo tree` 会继续依赖文本匹配和逐 crate 执行，并需要额外实现直接边类型和目标条件解析。Cargo resolver 可以阻止生产循环，但无法表达已同意的层间方向。结构化 metadata 可由现有 CI 的 Python 标准库处理，并同时供复审打印真实图。保留 `scripts/check-boundaries.sh` 作为现有验证入口，减少更新维护者命令的成本。
