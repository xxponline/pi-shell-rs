# Proposal

## Why

MCP 扩展启动自检失败时经 `notify` 推送**多行**警告（`MCP servers need attention:\n  <server>: <state>\nRun /mcp to fix.`）。GPUI 前端把瞬时提示（`App.notice`）原样交给内建 `StatusBar` 的右槽：右槽与文本均按内容自适应高度，换行文本使状态行的实际绘制高度超过单行，向下盖住输入区、三分区布局错位（ratatui 前端把提示截进单条逻辑行，区域高度固定，不受影响）。同样地，超宽的单行提示会把右槽撑出视口宽度。这是 GUI（`gpui-support`）独有的布局缺陷，需要在渲染面修掉并加回归锁定。

## What Changes

- 共享层新增纯函数：把提示文本**单行化**——`\r\n`/`\n` 折叠（逐行去首尾空白后以空格衔接），再按**显示宽度**（cell，CJK 按 2 计）截断并以 `…` 收尾；随附无 TTY 单测。仅新增导出，不改既有函数行为（共享代码仅加法演进）。
- GPUI 状态行右槽接线改造：
  - 截断预算 = 视口列数 − 左段（`header_line` 同源装配）占用列数 − StatusBar 自身内边距与分区间隙的换算余量；
  - 右槽元素固定为单行高并裁剪溢出（`h(line_h)` + `overflow_hidden`），状态行高度恒定，不再随提示内容变化。
- 新增无头回归测试：注入多行 `notify`（MCP 警告同形）→ 提示以单行渲染、其绘制范围不越过状态区底边、状态区高度与无提示时一致。
- ratatui 前端、notice 存储与文案语义、RPC 协议均不变。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `gpui-agent-terminal`: 「三分区布局与状态行」需求补充状态行**恒为单行高度**的约束——瞬时提示含换行或超宽时 MUST 折叠为单行并按可用宽度截断、MUST NOT 撑高状态行或遮挡输入区；并新增对应回归场景。

## Impact

- 代码：`src/app/view.rs`（新增提示单行化纯函数 + 单测）、`src/gpui_agent/terminal.rs`（render 中 `notice_right` 的预算截断与固定行高/裁剪、无头回归测试）。
- 前端：仅 GPUI 路径行为变化；ratatui 状态行装配（`header_line`）不动。
- 依赖：不新增 crate（复用既有 unicode-width 计算）。
- 协议：不改 RPC 收发，只改渲染消费端。
- 规格：`openspec/specs/gpui-agent-terminal/spec.md` 的「三分区布局与状态行」需求随归档同步更新。
