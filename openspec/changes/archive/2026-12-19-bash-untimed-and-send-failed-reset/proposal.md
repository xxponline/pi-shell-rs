# Proposal

## Why

`!cmd` 走的 `bash` 是流式长命令，但客户端所有异步命令共用硬编码 60s 响应期限（`src/app/mod.rs` `spawn_async` → `CommandSender::send_command(command, Duration::from_secs(60), _)`）。60s 到期客户端把 waiter 判 `Err(Timeout)` 并从表中删除，之后 pi 发来的真实 bash 响应变成 unmatched response 被当普通事件丢掉；`Err` 转 `UiEvent::SendFailed` 后，GPUI 路径只写 notice 不复位 `bash_running`，导致尾槽常驻「⟳ 运行中…（esc 中止）」、单命令门控永久挡住后续 `!` 命令，Esc 也只发 `abort_bash` 而不清本地态。自举场景（`!cargo run` = debug 编译 + GUI 停留）几乎必然 > 60s，因此必现「GUI 都退出了，命令还显示运行中」。

已排除的因素（不再改动）：pi 引擎 `waitForChildProcess` 有 `EXIT_STDIO_GRACE_MS = 100`，孙进程继承 stdio 不会拖住；GUI 进程关窗即正常退出、bash 响应即时返回。

## What Changes

- **rpc 客户端支持无期限命令等待**：`Waiter.deadline: Instant` → `Option<Instant>`（`None` = 只在响应到达或传输收束时结束）；`RpcClient` 与 `CommandSender` 各新增 `send_command_untimed`，既有 `send_command(…, timeout, policy)` 签名与调用点不变；超时判定抽成私有纯函数 `expire_waiters`；`StdoutClosed`/`Disconnected` 的 `waiters.drain()` 对无期限 waiter 同样发 `Err(Transport)`，不悬挂。
- **bash 走无期限路径**：`app` 新增可单测纯函数 `async_timeout(kind) -> Option<Duration>`（`BashDone` → `None`，其余 `Some(60s)`），`spawn_async` 按它分流 `send_command` / `send_command_untimed`；签名不变，调用点零改动。
- **失败语义单点收口（TUI 与 GPUI 共用）**：`App::handle_send_failed(err, kind: Option<AsyncKind>)` 成为异步命令失败的唯一收口；仅当失败来源是 `BashDone` 时复位 bash 运行态并给出「bash 执行失败: …」红色提示，其余命令失败仍只写红色 notice。`UiEvent::SendFailed` 随之携带来源（`Option<AsyncKind>`）。
  - TUI 主循环原先内联的复位逻辑改为调用该方法（行为不变，仅提点）。
  - GPUI `apply_ui_event` 从「只写 notice」改为调用同一方法，消除两形态漂移。
  - 传输级失败（stdout 关闭 / 通道断开）会 drain 全部 waiter，bash waiter 自身也以 `Transport` 失败上报，因此「该复位」的三种情形（结果到达、中止后 pi 返回结果、传输中断）判定完整，不会漏复位。
- **测试**：`rpc` 层 `untimed_waiter_never_expires`（纯函数路径，不真等 60s）；`app` 层 `async_timeout_is_none_only_for_bash`；TUI 对等 `handle_send_failed` 单测；GPUI `SinkMode::Manual` 夹具：运行中收到 bash 来源的 `SendFailed` → 尾槽消失、门控解除、可再提交 `!cmd`。
- **规格增量**：`rpc-client` 新增「无期限命令等待」；`tui-app`「bash 模式提交与运行」补无超时与失败复位；`gpui-agent-terminal` 新增「!bash 与 TUI 同语义」。

明确不做：不改 pi 引擎 `waitForChildProcess` / 100ms grace；不给 bash 设更大的固定超时或 `Duration::MAX`；不改其它异步命令的 60s 语义；不改 balabala 仓（另开，bump pin + 更新其 `Docs/pending-decisions.md`）。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `rpc-client`: 新增「无期限命令等待」需求（`send_command_untimed`；`None` 期限的 waiter 不得因到期判超时；stdout 关闭 / 通道断开必以 transport 错误收束）。
- `tui-app`: 「bash 模式提交与运行」补充——提交的 `!` bash 命令不受客户端命令超时限制，长命令保持运行态直至结果到达 / 被中止 / 传输中断；发送或传输失败时复位运行态并给出失败提示。
- `gpui-agent-terminal`: 新增「!bash 与 TUI 同语义」需求（同一无期限路径；`SendFailed` 时与 TUI 同规则复位运行态，含「运行中收到 bash 失败 → 尾槽消失、门控解除、可再提交」场景）。

## Impact

- `src/rpc/client.rs`：`Waiter` 字段、`RpcClient`/`CommandSender` 新增 `send_command_untimed`、私有 `expire_waiters`、模块 doc 的 deadline 措辞；单测。
- `src/app/mod.rs`：`async_timeout` 分流、`App::handle_send_failed`、TUI 主循环失败臂改写；单测。
- `src/app/event.rs`：`UiEvent::SendFailed` 携带 `kind: Option<AsyncKind>`（构造点集中补 `None`，`spawn_async` 传 `Some(kind)`）。
- `src/gpui_agent/terminal.rs`：`apply_ui_event` 的 `SendFailed` 臂改调 `handle_send_failed`；GPUI 单测。
- 规格：三份主规格随归档同步（`rpc-client` / `tui-app` / `gpui-agent-terminal`）。
- 不涉及：pi 协议与引擎、`Entry` 形状、`SessionState` 归约语义、balabala 仓。
