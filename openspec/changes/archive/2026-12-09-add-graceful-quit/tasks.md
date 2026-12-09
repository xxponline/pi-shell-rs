# Tasks

## 1. 传输层：关 stdin 与子进程回收（`src/rpc/process.rs`）

- [x] 1.1 `Transport` 新增 `close_stdin(&mut self)`（drop `write_tx`，此后
      `send_raw` 返回 Err 属预期）；实现后以单测断言：fake-pi echo 模式下
      `close_stdin` 后其读到 EOF 即退出（`cargo test close_stdin` 通过）
- [x] 1.2 新增子进程收尸方法（`try_wait` 有界循环，未退兜底 `shutdown()`）；
      单测断言：fake-pi 优雅退出后无僵尸（进程可被 `try_wait` 观察到退出码，
      `cargo test reap` 通过）
- [x] 1.3 在 `fake-pi`（`src/bin/fake_pi.rs`）新增 `linger_ms` 行为（读到 stdin
      EOF 后拖住不退）；单测断言该行为下进程在 `linger_ms` 内不退出（`cargo test
      linger` 通过）

## 2. 客户端：CloseStdin 臂、退出通知、quit（`src/rpc/client.rs`）

- [x] 2.1 `PumpMessage` 加 `CloseStdin` 臂并在泵内转发 `transport.close_stdin()`；
      验证：既有 `routes_responses_by_id_and_ignores_events` 等测试不改仍通过
      （`cargo test --lib rpc` 全绿）
- [x] 2.2 泵置退出通知（`Arc<(Mutex<bool>, Condvar)>`）：`StdoutClosed` 收尸后 /
      通道断开 / `Shutdown` 三处置位 `notify_all`；并在 `StdoutClosed` 路径先收尸
      再发 `ClientEvent::Closed`；验证：新增单测"事件接收端被取走后
      `wait_exit` 仍能被唤醒"通过
- [x] 2.3 实现 `RpcClient::quit(force, timeout) -> QuitOutcome`（force=true ≡
      `shutdown()`；force=false 走 abort→CloseStdin→等通知→超时 Shutdown 兜底；
      入口判 `AlreadyExited`；`timeout==ZERO` 只发信号不等待）；验证：新增单测
      正控（echo 读 EOF 即退 → `ExitedGracefully`）与负控（`linger_ms` 超时 →
      `KilledAfterTimeout` 且子进程被回收）通过
- [x] 2.4 验证顺序约束与幂等：单测断言 abort 响应在 CloseStdin 之前被收到、
      连续两次 `quit` 第二次返回 `AlreadyExited` 不 panic（`cargo test quit`
      通过）

## 3. 会话层：转调与 Drop 分支（`src/gpui_agent/actor.rs`）

- [x] 3.1 `RpcSession::quit(force, timeout)` 转调库层并原样透传四态回执，
      `graceful_in_flight` 位在入口置真/返回前清位（ordering 同 `LivenessBits`）；
      验证：新增单测四态各一例 + 既有 `shutdown_is_idempotent_and_fails_subsequent_asks`
      不改仍通过
- [x] 3.2 `Drop` 按 D6 分支：位真时等 `min(剩余 timeout, 500ms)` 退出通知再决定
      跳过/兜底 kill，位假时行为与现状逐字节一致；验证：新增单测"优雅在途中
      drop 句柄不掐断 dispose"（fake-pi `linger_ms` 配合断言兜底路径）与
      "无在途 drop 即杀"通过
- [x] 3.3 跑列 B：`cargo test --features gpui-support` 全绿 +
      `cargo clippy --all-targets --features gpui-support` 零告警

## 4. 文档同步

- [x] 4.1 `Docs/graceful-quit.md`：§2.2 命令数修正（33 case）、§2.3 信号语义
      更新（全局 signalCount / shutdown 幂等 / killTrackedDetachedChildren 时机 /
      上升为 `rpc.md` §Shutdown 成文契约）、§7 填入实测数据（abort 25–56ms、
      EOF 全链 8–40ms、rc=0、append 即落盘）、事实基线改 ref/pi `c63b40f4a`；
      验证：文档内引用的文件:行号抽查与 ref/pi 实际一致
- [x] 4.2 `Docs/embedding-usage.md` 受支持嵌入面补 `quit`（阻塞责任：后台执行器
      调用 + 四态回执）；验证：与 `openspec/changes/add-graceful-quit/specs/`
      两份 delta 的行为描述逐条对得上

## 5. 双列集成验收

- [x] 5.1 列 A：`cargo check && cargo test && cargo clippy --all-targets` 全绿，
      失败集合与基线 diff 零新增
- [x] 5.2 列 B：`cargo test --features gpui-support` 全绿 +
      `cargo clippy --all-targets --features gpui-support` 零告警
- [x] 5.3 `openspec validate add-graceful-quit --strict` 通过

## Workflow follow-up

- 实现完成后按项目工作流走 `/opsx-apply`；归档前跑
  `openspec validate add-graceful-quit --strict`。
