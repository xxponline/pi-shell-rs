# Proposal: add-gpui-mermaid-rendering

## Why

pi 原生 TUI 支持把 ```mermaid 围栏渲染成图（`lovely-mermaid` → Unicode 字符画），本仓两条渲染路径都没有——`Docs/tui-usage.md` 已记录"mermaid 不渲染"，`Docs/roadmap.md` 把它列在第三档"可后置"。现在要解锁其中 **gpui 一条**：gpui 是 GUI 窗口而非终端，可以走矢量图（mermaid → SVG → gpui 内建 SVG 元素），观感优于字符画，且不受"图比容器宽"的字符网格约束。

选型已完成实测 spike（`/tmp/mermaid-spike`、`/tmp/merman-spike`）：6 个字符画库横向对比 + `merman`（Zed 采用的 Rust mermaid 后端）出 SVG 验证通过（冷 27ms / 热 2.5ms，精简配方新增 71 个包）。范围与验收标准已与用户对齐：**只做 gpui、能看懂图即可、不追求与 pi 字符画逐像素一致**。

## What Changes

- `gpui-support` 构建新增 `merman` 依赖（`default-features = false` 精简 feature 配方：`svg` + 常用图族 + `layout-elk`/`layout-shoal`；特性关闭时零依赖零行为变化，与既有 D4 门控一致）。
- gpui 消息区的 assistant/user 文本中，**顶层** ```` ```mermaid ```` 围栏渲染为矢量图；经 gpui 内建 SVG 元素（`svg().data(bytes)`）绘制，接线点为 gpui-kit 的 `markdown_block_renderer` 扩展钩子，**源码保真**（选区/copy 仍是 mermaid 源码，不被图替换）。
- **回退语义**（对齐 pi 的"画不了就保留原文"）：图种不支持、解析失败、资源超限、宽度/尺寸不可定 → 保留原生代码块显示源码，不 panic、不丢内容。
- **缓存**：同一 (源码, 宽度, 主题) 只渲染一次；流式过程中按帧重算 MUST NOT 发生。
- 主题：按 gpui 当前主题选择 mermaid 暗/亮主题；MUST NOT 因主题切换漏出旧配色渲染结果。
- **范围外**：终端 TUI（ratatui 路径）、embed 管线、`app/` markdown 语义一概不动；`Docs/roadmap.md` 第三档仅勾掉"gpui 侧 mermaid"一项（文档同步，非规格）。
- 无 **BREAKING**：共享层只加法演进，既有测试保持全绿。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `gpui-agent-terminal`：消息区渲染面新增 mermaid 围栏渲染需求——矢量图绘制、回退保原文、渲染缓存与主题一致性、无 TTY 可测的纯函数边界与"不 panic"约束。

## Impact

- **依赖**：`Cargo.toml` 在 `gpui-support` 下引入 `merman`（可选依赖），预计新增约 71 个包（含 merman 自家 21 个）；不带特性时编译面不变。
- **代码**：`src/gpui_agent/terminal.rs` 接 `markdown_block_parser`/`markdown_block_renderer`；新增 `src/gpui_agent/mermaid.rs`（渲染 + 缓存 + 回退判定，纯逻辑无 TTY 单测）。
- **风险**：gpui 的 usvg 对 mermaid SVG 构造（`foreignObject`、`filter`、`marker`、CSS `@keyframes`）支持未验证——**必须先过窗口 spike 验收**；不通过则改走 DrawList 自绘或退回字符画（见 design 的决策门）。
- **文档**：`Docs/tui-usage.md` 差异清单、`Docs/roadmap.md` 第三档、`Docs/gpui-window-bench.md` 手工验证入口。
- **流程**：`openspec validate add-gpui-mermaid-rendering --strict`；提交前双列（列 A 默认构建 + 列 B `--features gpui-support`）全绿。
