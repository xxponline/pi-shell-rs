# Design

## Context

语义与事实底稿见 `Docs/graceful-quit.md`（explore 阶段产出，事实经 ref/pi
`c63b40f4a` 复核 + 本机实测回填）。关键约束：

- pi 侧优雅钩子是 stdin `end` 事件（上游 `docs/rpc.md` §Shutdown 成文契约），
  31+2 个 RPC case 中无 quit 命令，**不改 pi 核心**。
- 实测：abort 在 bash 工具运行中回执 25–56 ms；stdin-EOF 全链 8–40 ms，rc=0；
  但 `session_shutdown` 扩展钩子可达秒级（Windows 上限 ~5s）——默认超时不能按
  40ms 定。
- 本仓唯一缺口：`Transport::{write_tx, child}` 私有（`src/rpc/process.rs`），
  `PumpMessage` 只有 Command/Raw/Shutdown 三臂（`src/rpc/client.rs`）。
- `Liveness` 三原子与 `discard_events()` 契约不动（`src/gpui_agent/actor.rs`）。
- 依赖方 `balabala-agent-gui` pin `rev=7dc431ea…` 不在本地历史，其 API 面需
  升 rev 时另行核对（见 proposal Impact）。

## Goals / Non-Goals

**Goals:**
- 给宿主一个带回执的 `quit(force, timeout)`：优雅链 + 超时强杀兜底。
- 修 Unix 僵尸：stdout 关闭后子进程必被回收（"pi 自行退出"成为常态路径的前提）。
- 强杀路径（`shutdown()` / `quit(true)` / 无优雅在途的 Drop）行为一个字不变。

**Non-Goals:**
- 不改 pi 核心；不做扩展注入路线（`-e <ext>` + `ctx.shutdown()`，否决理由见底稿 §2.7）。
- 不动 `HostApi` 控制面（加 quit 须连带调试台入口与 SURFACE 同步，见 proposal）。
- 不动基线 TUI 退出路径（roadmap：基线只修缺陷）。
- 不把 `clear_queue` 收进 `quit(false)`（队列回填是产品决策，归宿主）。

## Decisions

### D1 · `quit(false)` 内含 abort，安全不变量归库

stdin EOF 在非 idle 时会截断在途轮次（实测复核：流式中直接 EOF → pi 自己
dispose→abort，轮次被截断但 rc=0）。"优雅退必从 idle 起"不外包给调用方守纪律：
`quit(false)` = abort（等 idle 回执）→ 关 stdin → 等退出 → 超时兜底 force。
idle 会话上 abort 是立即返回的 no-op，无代价。**备选**：只关 stdin 让 pi 自己
abort——被否：宿主失去"先弹框征求中断"的编排点，且 abort 回执是库保证顺序的锚。

### D2 · 阻塞 + 超时 + 四态回执

`quit(force, timeout) -> QuitOutcome`（`ExitedGracefully` / `KilledAfterTimeout` /
`Signaled` / `AlreadyExited`）。阻塞是特性：返回值即"确定关闭"凭证，非阻塞版把轮询+计时+兜底
三段推回宿主等于没给回执。约束成文于 spec：宿主必须后台执行器调用，库内不另起线程
（与 `embedder-contract`「会话操作为同步阻塞调用」同款约定）。
**默认 timeout = 5s**（对齐上游 Windows 控制台关闭 ~5s 上限，覆盖秒级
`session_shutdown` 钩子；纯 RPC 链路 40ms 内退出，5s 只是兜底上界）。
`timeout == ZERO` 退化为"只发信号不等待"：abort + CloseStdin 入队后立即返回
`Signaled`（不等待、不强杀，除非调用时已退出 → `AlreadyExited`）——四态中唯一
不谎报的回执（信号已发但退出未确认，宿主自管节奏：自行观察 `liveness`/`wait_exit`，
需要时再 `quit(true)`）。**取舍记录**：原设计只有三态，ZERO 路径常见结果
（信号已发、进程活着、未强杀）三态皆不属实，属规格自相矛盾；对齐时选定加
第四态而非"ZERO 即刻强杀"（削掉自管等待用途）或"砍掉 ZERO"（丢 fire-and-forget）。

### D3 · 退出通知与 events 解耦（`Condvar`）

泵在 `StdoutClosed` / 通道断开 / `Shutdown` 三处置位 `Arc<(Mutex<bool>, Condvar)>`，
`quit` 等它而非 `ClientEvent::Closed`——事件接收端可能已被 `take_events()` 挪进
归约泵（宿主形态），库手里没有 events。**备选**：等 events 通道——被否：接收端
所有权不定，且 `Closed` 转发给 actor 的路径多一跳、还可能被扇出失败吞掉。

### D4 · `CloseStdin` 臂 + `Transport::close_stdin`

`PumpMessage` 加第四臂；`close_stdin(&mut self)` drop `write_tx` → writer 线程
`rx` 迭代结束 → drop `ChildStdin` → 管道 EOF。此后 `send_raw` 返回 Err 属预期
（waiter 收发不受影响，命令通道走的是 pump 而非 write_tx 直连）。泵是单线程顺序
消费 `from_caller`，按到达序处理天然满足"CloseStdin 排在既有命令之后"；abort 响应
先于关 stdin 由 `quit` 内部顺序（先 `send_command("abort")` 阻塞拿到回执，再发
`CloseStdin`）保证。

### D5 · stdout 关闭后收尸（修僵尸）

现状 `StdoutClosed` → 泵 break → `Transport`（含 `Child`）drop 不 wait → Unix
僵尸残留到本进程退出。优雅退出把"pi 自行退出"变成常态，必须补：泵观察到
`StdoutClosed` 后 `try_wait` 有界循环（短窗，如 2s），未退则 `shutdown()`
（kill+wait）兜底，再置退出通知、发 `Closed`、退出。**备选**：在 `quit` 里收尸
——被否：泵独占 `Transport`，且不走 `quit` 的自然退出路径（pi 自己退）同样需要
收尸。

### D6 · `Drop` 分支按 `graceful_in_flight` 位（D3 补充）

`quit(false)` 入口置 `AtomicBool`（ordering 与 `LivenessBits` 同套：写 Release /
读 Acquire），返回前清位。`Drop` 读到真：等 `min(剩余 timeout, 500ms)` 的退出
通知，等待内完成则跳过 kill，否则兜底 `shutdown()`；读到假：行为与现状逐字节
一致。**备选**：位真期间 Drop 直接跳过 kill——被否：pi 若真卡死（钩子挂住），
句柄销毁后无人回收，违反「会话关闭回收」场景。

### D7 · 测试缝复用 `fake-pi` 旁挂轨

正控：echo/drain 模式读 EOF 即退 → `ExitedGracefully`。负控：新增 `linger_ms`
行为（EOF 后 sleep 不退）→ 断言 `KilledAfterTimeout` + 子进程确实被回收
（`try_wait`/进程表双确认）。`AlreadyExited`：先 `shutdown()` 再 `quit`。
force 等价：`quit(true)` 与 `shutdown()` 现有测试共用断言。假件是行为面扩展，
不动既有模式语义。

## Risks / Trade-offs

- [依赖方 pin 的 rev 不在本地历史，API 面可能与 HEAD 有出入] → 升 rev 是对方仓
  一次有意改行；本 change 只承诺 HEAD 表面，`quit` 属新增不破坏既有符号。
- [默认 5s 对"用户点关闭想立刻走"偏长] → 优雅链实测 40ms 内完成，5s 只在 pi
  真卡住时才耗满；宿主可用 `timeout` 参数压短。
- [abort 子命令自身可能超时（pi 无响应）] → abort 失败不中断 quit：继续关 stdin
  （pi 侧 dispose 自己会 abort），最终由退出超时兜底 force。
- [Drop 等待引入句柄销毁延迟] → 上界 500ms 且仅在优雅在途时触发；无在途路径零变化。
- [Windows 上 SIGKILL 语义与 POSIX 不同] → `child.kill()` 跨平台 TerminateProcess，
  与既有强杀路径同一 API，不新增平台分支。

## Migration Plan

1. 库层（process/client）先行 + 单测：不改任何既有调用点，`shutdown()` 语义不变，
   风险隔离在新增符号内。
2. 会话层（actor）加 `quit` 与 Drop 分支，跑列 A/列 B 双矩阵。
3. 文档同步：`Docs/graceful-quit.md` 事实修正与实测回填、`Docs/embedding-usage.md`
   补 `quit` 入受支持嵌入面。
4. 回滚：删除新增符号即回原状——强杀路径未被修改，回滚无残留行为差异。
5. 依赖方升 rev + 自身 spec delta 另行发起，不阻塞本 change。

## Open Questions

（无——六个对齐点已定：默认 5s、只落 `RpcSession` 不动 `HostApi`、基线 TUI 不动、
`clear_queue` 归宿主、保留 `timeout==ZERO` 退化形态、Drop 等待 `min(剩余,500ms)`。）
