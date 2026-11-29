# ADR 0009 · Cargo Workspace 依赖边界

状态：已接受。

## 决策

Cargo manifest 定义真实的依赖边。`scripts/check-workspace-dependencies.py` 定义允许的生产/构建边与测试例外，取 `cargo metadata --locked --all-features` 的解析图进行校验，包含所有受支持的目标平台条件边。每个新增 Workspace 成员都要显式登记自身的允许边。生产和构建边遵循单向关系，测试可复用对应生产依赖，额外的跨层 fixture 依赖逐项登记。`pica-editor → pica-export` 属于现有的格式化 AST 等价验证。启用 fixture feature 的 crate 自身 dev 依赖也逐项登记。

`pica-ui` 拥有 GPUI，`pica-desktop` 通过 `pica-ui` 组装应用。其他 crate 的正常构建及直接测试图都受 GPUI 和第三方 Markdown parser 禁令约束。`pica-ui` 及 Desktop 可传递链接 `gpui-base` 的 `markdown`，UI 对此类库的源码使用由 ADR 0001 的组件门面门禁约束。将发现的无头依赖违规报告到具体 Workspace crate。边界脚本的 `--graph` 输出当前解析图，供变更复审。

## 方案取舍

保留 `cargo tree` 会继续依赖文本匹配和逐 crate 执行，并需要额外实现直接边类型和目标条件解析。Cargo resolver 可以阻止生产循环，但无法表达已同意的层间方向。结构化 metadata 可由现有 CI 的 Python 标准库处理，并同时供复审打印真实图。保留 `scripts/check-boundaries.sh` 作为现有验证入口，减少更新维护者命令的成本。
