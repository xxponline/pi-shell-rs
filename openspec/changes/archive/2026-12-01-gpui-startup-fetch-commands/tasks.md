# Tasks

## 1. 启动拉取通路

- [x] 1.1 把 `App::settings_path` 提为 `pub(crate)`（仅放宽可见性、不改行为），并验证既有 `cargo test` 全绿（默认特性集）
- [x] 1.2 在 `GPUIAgentTerminal::build` 的回报通道 `ui_tx` 创建之后追加一次 `App::fetch_commands_quiet(&commander, &ui_tx, state.app.settings_path())`，验证：新增单测 spawn 后轮询命令日志出现 `get_commands`（复用 `wait_log`），且 `pump_ui_events` 后 `dynamic_commands` 被回填

## 2. 候选呈现端到端

- [x] 2.1 给 `write_recording_stub` 增加 `get_commands` 应答分支（返回含 `skill:demo` 项的 `commands` 载荷），验证：录制桩测试读取日志与应答均正常（既有桩测试不回归）
- [x] 2.2 新增端到端测试：启动拉取回填后在输入框键入 `/`，断言补全菜单含 `skill:demo` 且描述带 `[skill]` 标签（spec「启动后补全含 skill 候选」场景），验证：`cargo test --features gpui-support` 中该测试通过

## 3. 既有断言加固与回归

- [x] 3.1 排查受启动拉取影响的既有 `commands.log` 断言（至少 `gpui_slash_full_set_e2e` 的 `/reload → get_commands`），在断言前清空/截断日志使其仍能证明是目标命令发出的，验证：对应测试通过且断言不再被启动日志短路
- [x] 3.2 全量回归：`cargo test`（默认特性）、`cargo test --features gpui-support`、`cargo clippy --all-targets` 全绿零告警（AGENTS.md 强制门槛）

## Workflow follow-up

- 实现完成后运行 `openspec validate gpui-startup-fetch-commands --strict`，归档走 `/opsx-archive`。
