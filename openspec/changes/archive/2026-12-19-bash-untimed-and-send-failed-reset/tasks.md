# Tasks

## 1. rpc 客户端无期限等待

- [x] 1.1 `src/rpc/client.rs`：`Waiter.deadline` 改 `Option<Instant>`（注释写清 `None` = 只在响应或传输收束时结束）；抽出私有 `expire_waiters(waiters: &mut HashMap<String, Waiter>, now: Instant)`，pump 第 2 步改调它（仅 `deadline.is_some_and(|d| d <= now)` 判 `Err(ClientError::Timeout)` 并移除）；两处 waiter 构造点（`RpcClient::send_command` / `CommandSender::send_command`）改 `Some(Instant::now() + timeout)`；同步模块 doc 的 deadlines 措辞。验证：`cargo check` 通过且既有 `command_timeout_does_not_hang` 仍绿。
- [x] 1.2 `RpcClient` 与 `CommandSender` 各新增 `pub fn send_command_untimed(&self, value: Value, policy: ResponsePolicy) -> Result<Value, ClientError>`（内部 `deadline: None`），既有 `send_command(value, timeout, policy)` 签名与调用点零改动。验证：`cargo check` 通过，既有 60s/短期限调用点无需修改。
- [x] 1.3 单测 `untimed_waiter_never_expires`（`client.rs::tests`）：向 `expire_waiters` 喂合成 `deadline: None` 与 `deadline: Some(now - 1s)` 两个 waiter，断言前者仍在表内且其 reply 通道无消息、后者被移除且收到 `Err(ClientError::Timeout)`。验证：`cargo test untimed_waiter_never_expires` 通过。

## 2. 期限分流与失败单点收口

- [x] 2.1 `src/app/mod.rs`：新增纯函数 `fn async_timeout(kind: AsyncKind) -> Option<Duration>`（`BashDone` → `None`，其余 `Some(60s)`），`spawn_async` 按它分流 `send_command` / `send_command_untimed`，`spawn_async` 签名与 22 处调用点不变。验证：新增单测 `async_timeout_is_none_only_for_bash`（`BashDone` → `None`；`CommandDone` / `StateApplied` / `StatsSnapshot` → `Some(60s)`）通过。
- [x] 2.2 `src/app/event.rs`：`UiEvent::SendFailed` 携带来源（`err: String` + `kind: Option<AsyncKind>`），提供 `kind: None` 的构造帮手；`spawn_async` 失败臂传 `Some(kind)`，其余构造点传 `None`（`App::send_command`、`request_abort_and_restore`、`request_dequeue`、斜杠/扩展各路径）。验证：`cargo check` 报出的遗漏点逐一清零，`cargo test` 既有失败路径测试保持绿（`StatsSnapshot` 静默规则不变）。
- [x] 2.3 `src/app/mod.rs`：新增 `pub(crate) fn handle_send_failed(&mut self, err: &str, kind: Option<AsyncKind>)`（`log_event("send_failed", err)` → 仅当 `kind == Some(AsyncKind::BashDone)` 且 `state.bash_running` 时 `state.abort_bash_state()` + 红条 `bash 执行失败: {err}`，否则红条 `{err}`）；TUI 主循环 `SendFailed` 臂替换为调用它并保持 `need_draw`。验证：新增 app 级单测——bash 运行中 bash 来源失败 → `bash_running=false`、`bash_command`/`bash_output` 清空、notice 含「bash 执行失败」；bash 运行中非 bash 来源失败 → `bash_running` 保持、notice 为原 err。
- [x] 2.4 复位后门控解除单测（app 级，复用 `recording_commander` 夹具思路）：`!sleep 100` 进入运行态 → `handle_send_failed(err, Some(BashDone))` → 再提交 `!echo hi` 不再命中「A bash command is already running」，发出第二条 `bash` 命令且 `bash_running` 重新为真。验证：新增用例 `cargo test` 通过。

## 3. GPUI 前端对齐

- [x] 3.1 `src/gpui_agent/terminal.rs` 的 `apply_ui_event`：`SendFailed` 臂改为调用 `self.state.app.handle_send_failed(err, *kind)`（不再只写 notice，与 TUI 同语义，`log_event` 无 `debug_log` 时天然 no-op）。验证：`cargo check --features gpui-support` 通过。
- [x] 3.2 GPUI 单测（`SinkMode::Manual` 夹具，参考 `manual_sink_advance_applies_queued_events_in_order`）：提交 `!echo hi` 进入运行态 → `term.ui_tx.send(UiEvent::SendFailed { err: "timeout waiting for response".into(), kind: Some(AsyncKind::BashDone) })` → `term.advance_ui_events(cx)` → 断言 `bash_running == false`、`bash_command` 与 `bash_output` 为空、notice 文本含「bash 执行失败」→ 再提交 `!echo hi` 不命中门控（fake_pi 回显一次，`bash_running` 重新为真/结果落条目）。验证：`cargo test --features gpui-support` 新增用例通过。
- [x] 3.3 GPUI 反向守卫单测：bash 运行中注入 `kind: None` 的 `SendFailed` → `bash_running` 保持为真、notice 为原 err，尾槽不被清。验证：`cargo test --features gpui-support` 新增用例通过。

## 4. 集成验收

- [x] 4.1 列 A：`cargo check && cargo test && cargo clippy --all-targets`。验证：零失败、零 clippy 告警（与基线 diff 零新增失败）。
- [x] 4.2 列 B：`cargo test --features gpui-support && cargo clippy --all-targets --features gpui-support`。验证：全绿且零告警。
- [x] 4.3 `openspec validate bash-untimed-and-send-failed-reset --strict`。验证：校验通过零告警。
- [x] 4.4 手工双形态（TUI / GPUI 各一遍）：① `!sleep 90; echo done` 全程无 timeout，90s 后落 exit 0 条目并复位；② 运行中 Esc → 落 cancelled 条目、运行态复位；③ 运行中关掉 pi / 会话退出 → 复位并现「bash 执行失败: …」提示、不悬挂；④ 结束后 `!echo hi` 正常执行（门控解除）；⑤ 运行中 `!pwd` 仍黄条 + 输入保留；⑥ `get_state` / `/model` 等仍 60s 超时并报错。验证：逐条结果记录到实现说明。

## Workflow follow-up

- 归档时把三份 delta 同步进主规格（`rpc-client` / `tui-app` / `gpui-agent-terminal`）。
- balabala 仓另开：bump pi-shell-rs pin + 更新其 `Docs/pending-decisions.md` 该条根因（不在本 change 范围）。
