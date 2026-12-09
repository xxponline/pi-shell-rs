# Proposal

## Why

依赖方 `balabala-agent-gui` 关闭会话时，本仓唯一路径是 `RpcSession::shutdown()` =
`child.kill()`（SIGKILL）：在途轮次被强杀、pi 侧 `session_shutdown` 扩展钩子与凭据
写入 settle 不执行、孤儿工具进程不清理、退出码非 0。而 pi 侧早已把"关 stdin 即优雅
退出"成文为上游契约（`packages/coding-agent/docs/rpc.md` §Shutdown：*"Close the
child's stdin to request an orderly shutdown… give it time to exit before killing
it"*），且实测全链路仅 8–40 ms——本仓唯一缺口是 `Transport` 的 `write_tx`/`child`
为私有字段，"关掉 stdin 写端"这一步没有接线（见 `Docs/graceful-quit.md` 语义底稿）。

## What Changes

- `Transport` 新增 `close_stdin()`：drop `write_tx` → writer 线程结束 → drop
  `ChildStdin` → 管道 EOF，触发 pi 的 `onInputEnd → shutdown()` 优雅链。
- `PumpMessage` 新增 `CloseStdin` 臂；泵在 `StdoutClosed`/通道断开/`Shutdown`
  三处置**退出通知**（`Condvar`，与 events 接收端解耦——events 可能已被
  `take_events()` 挪走）。
- 泵观察到 stdout 关闭后**收尸子进程**（`try_wait` 循环，超时兜底 kill）——修
  Unix 僵尸：现状 `StdoutClosed` 后 `Child` 直接 drop 不 wait，"pi 自行退出"
  成为常态路径后必须补。
- `RpcClient::quit(force, timeout) -> QuitOutcome`（四态回执：`ExitedGracefully` /
  `KilledAfterTimeout` / `Signaled` / `AlreadyExited`）；`force=false` 走 abort（等 idle）→
  关 stdin → 等退出 → 超时兜底强杀；`force=true` 忽略 timeout 即刻强杀。
- `RpcSession::quit` 转调；`Drop` 按 D3 分支：`graceful_in_flight` 位真期间先等
  `min(剩余 timeout, 500ms)` 再 kill，避免自己人把在途 dispose 掐断。
- `shutdown()` 保留为 `quit(true)` 的别名，**强杀路径行为一个字不变**。
- 测试假件 `fake-pi` 新增 `linger_ms` 行为（读到 EOF 后拖住不退）作负控。

**不在本 change**：`HostApi` 控制面不加 quit（加则须连带调试台入口与 SURFACE
同步）；基线 TUI（`/quit`、Ctrl+C 双击）保持 SIGKILL 现状（roadmap 基线只修缺陷）；
`clear_queue` 仍归宿主（队列回填编辑器是产品决策，库不吞）；embed（form 4）关闭
路径不在本次接线。

## Capabilities

### New Capabilities

（无——优雅退出归入既有能力边界）

### Modified Capabilities

- `rpc-client`: 新增"优雅退出"需求——`quit(force, timeout)` 四态回执、`CloseStdin`
  排在既有命令之后的顺序约束、超时强杀兜底、`shutdown()` ≡ `quit(true)`、stdout
  关闭后的子进程收尸。
- `gpui-agent-terminal`: 新增"会话优雅退出与销毁兜底"需求——会话句柄的
  `quit` 转调、四态回执对宿主可见、`Drop` 在优雅在途期间的等待兜底语义
  （与既有"会话存活观察口"相邻，同属会话句柄表面）。

## Impact

- 代码：`src/rpc/process.rs`（close_stdin + 收尸）、`src/rpc/client.rs`（
  CloseStdin 臂、退出通知、quit）、`src/gpui_agent/actor.rs`（RpcSession::quit、
  Drop 分支）、`src/bin/fake_pi.rs`（linger_ms 负控）。
- 文档：`Docs/graceful-quit.md`（§2.2/§2.3 事实修正 + §7 实测回填 + 基线改
  ref/pi `c63b40f4a`）；`Docs/embedding-usage.md` 受支持嵌入面补 `quit`。
- 依赖方：`balabala-agent-gui` 需升 rev 并开自身 spec delta（其
  `Manual session close` "SHALL immediately shut down" 改分 force/优雅两支）——
  属对方仓，不在本 change。
- 验收：列 A（`cargo check` + `cargo test` + `cargo clippy --all-targets`）与
  列 B（`--features gpui-support`）双列全绿，失败集合与基线 diff 零新增。
