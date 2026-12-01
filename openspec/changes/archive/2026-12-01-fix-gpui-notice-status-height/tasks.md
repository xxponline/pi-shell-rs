# Tasks

## 1. 共享层提示单行化纯函数

- [x] 1.1 `src/app/view.rs` 新增 `notice_single_line(text, max_w)`：`\r\n`/`\n` 逐行 `trim` 后以单个空格衔接，再按显示宽度（unicode-width，CJK 按 2）截断到 `max_w`（超宽留 1 列给 `…`，`max_w=0` 返回空串）；随附无 TTY 单测。验证：`cargo test` 中该函数单测全绿——多行 MCP 警告同形输入折叠为单行、`…` 落在可见宽度内、CJK 不越界。
- [x] 1.2 补边界单测：`\r\n` 与孤立 `\n`、空行/全空白输入、恰在 `max_w` 内不截断、`max_w=0` 为空。验证：`cargo test` 全绿且无 `#[ignore]`。

## 2. GPUI 状态行右槽接线

- [x] 2.1 `src/gpui_agent/terminal.rs` render 计算右槽宽度预算：`cols − status_line.width() − StatusBar 占位余量（px_2×2 + gap_2×2 ≈ 40px 换算成列，向上取整）`，`notice_right` 文本先过 `notice_single_line` 再进 `StatusBar::right`。验证：`cargo test --features gpui-support` 编译通过，任务 3.1 断言通过。
- [x] 2.2 `notice_right` 元素固定单行高并裁剪溢出（`h(line_h_px)` + `overflow_hidden`），作为预算偏差时的布局兜底。验证：`cargo test --features gpui-support` 中状态区高度断言通过。

## 3. 无头回归测试

- [x] 3.1 新增 `#[gpui_kit::test]`：注入 method=notify、message 为多行 MCP 警告同形文本 → 断言状态区文本不含换行（单行渲染）、状态区文本 bounds 不越过状态区底边、状态区高度与注入前一致（输入区不被遮挡）。验证：接线前该测试红、接线后 `cargo test --features gpui-support` 绿。
- [x] 3.2 同一测试补超宽单行提示断言：截断带省略标记、左段（phase/model 等）仍在状态区内可见。验证：`cargo test --features gpui-support` 绿。

## 4. 集成验证

- [x] 4.1 全量回归：`cargo test` 全绿 + `cargo clippy --all-targets` 零告警 + `cargo test --features gpui-support` 全绿（共享层仅新增函数，确认既有测试不受影响）。
- [x] 4.2 `openspec validate fix-gpui-notice-status-height --strict` 通过；`openspec/specs/gpui-agent-terminal/spec.md` 不手工改（随归档同步）。

## Workflow follow-up

- 实现完成并经评审后执行 `/opsx-archive` 归档，把 delta 同步进 `openspec/specs/gpui-agent-terminal/spec.md`。
- 真实 GUI 手工验证（参考 `Docs/tui-usage.md`）：在配置了不可用 MCP server 的会话中启动 `cargo run --bin pi-shell-gpui --features gpui-support`，确认警告以单行显示、状态行高度不变、输入区不被遮挡。
