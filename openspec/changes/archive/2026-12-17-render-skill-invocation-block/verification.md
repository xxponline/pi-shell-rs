# Verification record — render-skill-invocation-block

## Task 4.4: 真实 pi PTY 验证

- 环境：`pi 1.8.0`（`/Users/b.f.peng/.bun/bin/pi`）、真实 PTY（100×32）、
  `target/debug/pi-shell-rs`，清空宿主注入的 `PI_*` 变量并设置
  `PI_BIN=/Users/b.f.peng/.bun/bin/pi`。
- 项目 skill：`.agents/skills/openspec-explore/SKILL.md`。
- 输入：`/skill:openspec-explore test-args`（经真实 pi RPC 展开）。

结果（tui-usage 录屏式快照）：

1. **折叠态**：消息区出现
   `[skill] openspec-explore (ctrl+o to expand)` 与独立的 `You: test-args`；
   屏幕不含原始 `<skill` 标签，也不含技能正文（`Explore mode is for thinking`
   等不可见）。
2. **Ctrl+O 展开**：出现 `[skill]` 标签与 markdown 技能正文（顶部可见
   `Enter explore mode. Think deeply...`，滚动尾部可见 `Guardrails` /
   `Don't implement` 等章节）；`You: test-args` 仍作为独立普通用户消息存在，
   原始 `<skill` 标签不可见。
3. **左键单块点击**：全局展开状态下点击技能块行 →
   `[skill] openspec-explore (ctrl+o to expand)` 单块收起、正文隐藏，
   `You: test-args` 仍可见；再次点击同一块 → 正文重新展开。证明点击仅切换
   该块、与全局 `Ctrl+O` 相互独立。
4. 期间 Esc 中止模型流式响应，TUI 显示既有 `[error] Request aborted`
   通知，不影响上述 skill 块渲染/切换结果。

## 构建与规格验证

- 列 A：`cargo check` 通过；`cargo clippy --all-targets` 零告警；
  `cargo test`（默认构建，shell 中临时 unset 宿主 pi 注入的
  `PI_SHELL_TOOL_BRIDGE_ADDR/TOKEN`）全部通过（597 lib + 集成/doc 全绿）——
  未 unset 时既有的 `app::embed::tests::tool_injection_reaches_child_argv_and_env`
  会因宿主环境变量污染子进程 env 而失败（基线环境问题，非本 change 引入）。
- 列 B：`cargo test --features gpui-support` 全部通过（790 lib + 集成/doc
  全绿）；`cargo clippy --all-targets --features gpui-support` 零告警。
- 规格：`openspec validate render-skill-invocation-block --strict` 通过。
