# 优雅退出语义底稿（`Quit(force)`）

> 状态: 本文是 explore 阶段的**设计依据与语义笔记**，本身不是规格。
> 正式行为契约待 `Quit(force)` 落地时随本仓 change 产出到
> `openspec/specs/`（字段与语义细节以本文为准）。
> 结论来源: `/opsx-explore` 于依赖方 `balabala-agent-gui` 侧讨论「Agent 关闭的
> 优雅退出」，全部事实为**读源码实测**，非推测（见 §2 定位）。
>
> **事实基线**（读到即记，随版本漂移需复核；2026-12-09 已按 ref/pi 复核并回填实测）：
> - pi 侧行为取自 `ref/pi/` 源码检出 **`c63b40f4a`**（2026-12-09，package
>   `1.8.0`），与本机安装的 `@earendil-works/pi-coding-agent` **1.8.0**
>   bundle（`dist/bundle/chunks/*.js`）交叉验证一致（`signalCount`/`onInputEnd`
>   均在）。
> - 本仓行为取自本地 HEAD **`ba15903`**（2026-12 观察，仓仍在动）。
> - 依赖方 `balabala-agent-gui` 当前 pin `rev = 7dc431ea…`，**该 rev 不在本地
>   历史中**（历史被改写过）——依赖方实际拿到的本仓 API 面需另行核对。

---

## 1. 目标与非目标

**目标**: 给宿主一个 `Quit(force)` 接口，让宿主能**请求** pi 优雅退出
（dispose + flush + `exit(0)`），并以 `force` 兜底强杀。

**非目标**:
- **不改 pi 核心**。pi 侧的优雅退出钩子已经存在（§2.1），本仓只负责
  "把宿主的意图送达那个钩子"。
- 不做扩展注入路线（`-e <ext>` + `ctx.shutdown()`）。该路线可行但要新增
  扩展源、写临时文件、造触发通道；在宿主已自行 abort 到 idle 的前提下，
  关 stdin 是更短的路径（见 §3 D1 的取舍记录）。
- 不改 `Liveness` 三原子的语义与 `discard_events()` 的既有契约。

---

## 2. 事实底座（实测）

### 2.1 pi 侧：stdin 一结束就优雅退出（**上游成文契约**）

> **升级记录（2026-12-09 复核）**：上游 `packages/coding-agent/docs/rpc.md`
> §Shutdown 已**明文**写明：*"Close the child's stdin to request an orderly
> shutdown. Pi disposes the active runtime and waits for pending work to finish
> before exiting, so give it time to exit before killing it."* 以及 *"Closing
> stdin and sending SIGTERM together is safe."*——本文原先是读 bundle 的
> 实测推断，现已是上游文档承诺的契约，引用来源以 `rpc.md` 为准。

```js
// ref/pi packages/coding-agent/src/modes/rpc/rpc-mode.ts（c63b40f4a）
onInputEnd = () => { void shutdown() };          // :817-820
async function shutdown(exitCode = 0, signal) {   // :732
  if (shuttingDown) return;                       // 幂等：重复触发无害
  shuttingDown = true;
  unsubscribe?.(), unsubscribeBackpressure?.();
  await runtimeHost.dispose();                    // abort → session_shutdown → 落定
  detachInput(); process.stdin.pause();
  if (signal !== "SIGTERM") await flushRawStdout();
  killTrackedDetachedChildren();
  process.exit(exitCode)                          // 退出码 0
}
```

- **钩子是 `stdin` 的 `end` 事件**，不是 RPC 命令。
- `dispose()` 链 = `await session.abort()`（等 idle）→ 发 `session_shutdown`
  扩展钩子（`reason:"quit"`）→ `session.dispose()` → `settleCredentialWrites()`
  （`agent-session-runtime.ts:443-451`）——**在途工作收尾 + 凭据写入落定都在
  这条路上**；`child.kill()`（SIGKILL）这条路上**一个都没有**。
- shutdown **只跑一次**：已开始的优雅退出不会被单次 EOF/信号打断（commit
  `ace560c30`，修了半途被 143 杀掉丢 MCP token 的缺陷）。

### 2.2 pi 侧：没有 quit 类 RPC 命令

RPC 命令分发是 `switch(command.type)`，共 **33 个 case**（2026-12-09 复核
`grep -c 'case "'` = 33；本文早前写 "31" 系数错，清单本身一直是 33 项）：

```
prompt steer follow_up abort clear_queue new_session get_state
set_model cycle_model get_available_models set_thinking_level
cycle_thinking_level get_available_thinking_levels set_steering_mode
set_follow_up_mode compact set_auto_compaction set_auto_retry
abort_retry bash abort_bash get_session_stats export_html
switch_session fork clone get_fork_messages get_entries get_tree
get_last_assistant_text set_session_name get_messages get_commands
```

`default:` 回 `error(id, type, "Unknown command: …")`。
**没有 `quit` / `exit` / `shutdown`。** 宿主今天发 `{"type":"quit"}` 只会拿到
Unknown command。

### 2.3 pi 侧：信号只注册两个，且 SIGTERM 不 flush

```js
let signals = ["SIGTERM", "SIGHUP"];
// exitCode = SIGHUP ? 129 : 143
```

**没有 SIGINT 处理**（RPC 模式下 SIGINT 走默认行为，不走 dispose）。
SIGTERM 走 `shutdown(143, "SIGTERM")` —— dispose 会跑，但 `flushRawStdout`
被跳过，且退出码非 0。**故 SIGTERM 不是本方案的优雅通道，stdin EOF 才是。**

**信号语义更新（2026-12-09 复核，commit `ace560c30` / `31b407dc6`，修正早前
"第二次同类信号" 的说法）**：
- `signalCount` 是**全局计数**（不分信号种类）——SIGTERM 后跟 SIGHUP 也会
  立即退；
- shutdown **只跑一次**：已开始的优雅退出（无论来自 EOF 还是信号）**不会被
  单次信号/EOF 打断**，**第二次**信号才 `process.exit(exitCode)`；
- `killTrackedDetachedChildren()` 现在**信号一到就先跑**，RPC `shutdown()` 里
  dispose 后再跑一次（Windows 上为同步 `taskkill /F /T`，连控制台关闭场景
  一并覆盖）；
- SIGHUP 已在**全平台**注册（含 Windows，`CTRL_CLOSE_EVENT` → ~5s 内优雅退）；
- 实测：EOF 后紧跟 SIGTERM 同 tick 竞争 → **rc=143**（信号抢先拿到 shutdown）
  ——再次印证 force 兜底必须走 **SIGKILL**（`child.kill()`），不走信号。

### 2.4 pi 侧：idle 门与 abort

```js
checkShutdownRequested() =
    shutdownRequested && !shuttingDown
  && inputReady && activeCommands === 0 && session.isIdle
```

重试点：`agent_settled` 事件、每条命令 `finally` 后、`inputReady` 置位时。

```js
// 分发: case"abort": return await session.abort(), success(id, "abort")
async abort() {
  this._isAgentRunActive && (this._agentRunAbortRequested = true),
  this.abortRetry(), this.abortCompaction(), this.abortBranchSummary(),
  this._isBeforeSettle && (this._abortDuringBeforeSettle = true),
  this.agent.abort(),
  await this.waitForIdle()          // ★ 回执在 idle 之后才发
}
async waitForIdle() { this.isIdle || await this._getIdleWaitPromise() }

get isStreaming() { return this._isAgentRunActive }
get isIdle()      { return !this._isAgentRunActive && !this.isCompacting }
```

三件对本方案重要的事实：

1. **`abort` 的响应 = idle 确认**（`await waitForIdle()` 在 `success` 之前），
   宿主不需要轮询 idle。
2. **`isIdle ⇔ !isStreaming && !isCompacting`**，而 `get_state` 两个字段都返回
   （`model thinkingLevel isStreaming isCompacting steeringMode followUpMode
   sessionFile sessionId sessionName autoCompactionEnabled messageCount
   pendingMessageCount`）——**没有 `isIdle`，但可以精确推导**。
3. **`abort()` 不调 `clearQueue()`**。队列里的后续 prompt 不会被 abort 清掉。
   但 abort 置位 `_agentRunAbortRequested` 后 run loop 直接退出（`agent-session.ts`
   `while (!flag)` 及各 return 点），队列**进入休眠：没有消费者、也无常规自动
   重启路径**（只剩 settle 窗口并发 prompt / 扩展 handler 两个需宿主配合的
   边角）——即 abort 本身不会把队列跑起来。真正让队列静默蒸发的是**进程死亡**：
   队列只在内存、入队零持久化。`quit(false)` 因此**内含 `clear_queue`**
   （内容丢弃，见 §3 D5），宿主侧预清队由"安全必需"降为"回收必需"。

### 2.5 本仓：唯一缺口就是 stdin / child 是私有的

```rust
// src/rpc/process.rs
pub struct Transport {
    pub events: Receiver<TransportEvent>,
    pub stderr: Receiver<StderrLine>,
    write_tx: Sender<String>,     // 私有 — writer 线程独占 ChildStdin
    child: Child,                 // 私有
}
pub fn shutdown(&mut self) { let _ = self.child.kill(); let _ = self.child.wait(); }

// src/rpc/client.rs
enum PumpMessage { Command(Waiter), Raw(String), Shutdown }   // 只有三臂
// PumpMessage::Shutdown => { transport.shutdown(); return; }   // 直接 SIGKILL
```

- `Transport::spawn_rpc_with` 已经 `cmd.arg("--mode").arg("rpc").args(extra_args)
  .stdin(Stdio::piped())` —— **stdin 本来就是管道，EOF 只差"关掉写端"这一步**。
- 关掉写端 = drop `write_tx` → writer 线程 `rx` 迭代结束 → drop `ChildStdin`
  → 管道 EOF → §2.1 的 `onInputEnd`。
- 依赖方侧 `RpcSession::spawn(bin, &[], cwd)` 传的正是这个 `extra_args`，但
  `extra_args` 只影响命令行，**够不到 stdin**。

### 2.6 本仓：等待链已经可靠，不需要新建

```rust
// Liveness 三原子: process_alive / saw_event / closed (纯原子读, 任意线程可调)
// closed 位 = "ClientEvent::Closed 转发 或 通道断开" 置位
// pump: Ok(TransportEvent::StdoutClosed) => event_tx.send(ClientEvent::Closed)
```

- pi 优雅退出 → stdout EOF → `StdoutClosed` → 置 `closed` 位。
- **`discard_events()` 只 drop 接收端，不动泵、不动原子位**（依赖方生产路径
  调了它，等待链照样成立）。

### 2.7 备选路线（记录，非本方案）

`prepare_launch(injection, cfg)` → `BridgeServer::start` +
`write_extension_file()`（`include_str!("bridge-extension/bridge.ts")` →
`<tmp>/pi-shell-bridge-<pid>-<n>.ts`）→ `LaunchBridge { env, args: ["-e", path] }`。
配合 pi 扩展 API `pi.on(event, handler)`（handler 收 `ctx`，`ctx.shutdown()`
→ RPC 模式绑定为 `shutdownRequested = true` + idle 门）**确实能优雅退出**。

否决理由：注入是"新增接线"而非开关（依赖方今天零引用、无桥无 `-e`），
且仍缺**宿主→扩展的良性触发点**（能被宿主 provoke 的扩展事件里没有一个是
无副作用的：`prompt` 烧调用、`compact` 压对话、`model_select` 有相等守卫、
`session_start` 换会话）。相比之下关 stdin 无新文件、无新协议、无轮询。

---

## 3. 语义决策

### D1 · `quit(false)` 内含 abort —— 安全不变量归库

`stdin EOF` 在**非 idle** 时会截断在途轮次（`onInputEnd` 直接调 `shutdown()`，
不走 `checkShutdownRequested` 的 idle 门）。所以"优雅退必从 idle 起"是这条
路径的**安全不变量**，不应外包给每个调用方守纪律。

**决定**: `quit(false)` = `abort`（等 idle）→ `clear_queue`（清空队列，回执
丢弃，失败不中断）→ 关 stdin → 等退出 → 超时兜底 `force`。idle 会话上
`abort` 是立即返回的 no-op，无代价。

> 取舍记录：宿主的交互流程（先弹框征求"是否强行中断"）**不受影响** —— 宿主
> 用 `get_state` 判 idle 决定弹不弹框，用户确认后**一个** `quit(false)` 调用
> 完成全部机制。abort 因此**不需要**单独暴露 API（宿主也可走现成的
> `command_sender().send_command({"type":"abort"}, …)` 自行中断）。
>
> 队列清理的位置（abort 之后）取自"停止后清点"语义：abort 确认 idle 后队列
> 已休眠（§2.4 第 3 条），此刻抓到的是"从未运行的全部"的确定快照；与本仓
> TUI 的 esc 先例同序（先 abort 再 `clear_queue`）。

### D2 · 阻塞 + 超时 + 结果回执

```rust
pub enum QuitOutcome {
    /// pi 已自行退出（观察到 stdout 关闭 / 进程消失）
    ExitedGracefully,
    /// 超时未退，已按 force 兜底强杀
    KilledAfterTimeout,
    /// 退出信号已发但未等待、未强杀、退出未确认
    /// （`timeout == ZERO` 退化形态；宿主自管节奏，2026-12-09 对齐时新增）
    Signaled,
    /// 调用时已无进程可退
    AlreadyExited,
}
```

`quit(force, timeout) -> QuitOutcome`。返回值即宿主"**确定关闭**"的凭证，
调用方不必自己写 轮询 + 超时 + 兜底 三段。非阻塞版会把这个判断推回宿主，
等于没给回执。

**四态取舍记录（2026-12-09）**：原稿只有三态，但 ZERO 路径的常见结果
（信号已发、进程活着、未强杀）三态皆不属实——加 `Signaled` 而非让 ZERO
即刻强杀（削掉"自管等待"用途）或砍掉 ZERO（丢 fire-and-forget）。

**调用约束**: 该方法会阻塞，宿主必须跑在后台执行器上（依赖方已有
`cx.background_executor().spawn` 跑 `get_state` 的先例）。

### D3 · `Drop` 与 `graceful_in_flight`

```rust
impl Drop for RpcSession { fn drop(&mut self) { self.client.shutdown(); } }  // 现状: SIGKILL
```

`quit(false)` 返回前 dispose 正在跑（数百 ms）。**此刻句柄一掉，自己人把优雅
切断了。**

**决定**: `quit(false)` 置 `graceful_in_flight` 位；该位置真期间 `Drop` 先等
一小段（复用 `timeout` 的剩余量）再 kill，或在 stdin 已关、pi 必退的前提下
直接跳过 kill。位的读写需与现有三原子同一套 ordering 约定。

### D4 · `shutdown()` ≡ `quit(true)`

`shutdown()` 保留为 `quit(true)` 的别名，`Drop` 走 `quit(true)`。
force 路径行为**一个字不变**——依赖方 spec 里 "Closing SHALL immediately shut
down" 在强杀分支继续成立，不需要为强杀路径开 delta。

### D5 · `quit(false)` 内含 `clear_queue` —— 内容丢弃，回收归宿主

pi 队列只在内存（入队零持久化），进程死亡即静默蒸发，UI 的排队条计数会停在
旧值直到 `Closed`。退出语义应当"不留残余"，所以清队是 `quit(false)` 的一部分：

- **顺序**：abort → `clear_queue` → 关 stdin（清队命令与 abort 同管道 FIFO，
  泵单线程顺序消费保证清队行先于 EOF 写出）。
- **无接收者**：回执直接丢弃，`QuitOutcome` 保持四态、不携带 cleared 内容。
  **代价明记**：内容仍会丢——想救内容的宿主必须**预先**自行 `clear_queue`
  （该职责从"安全必需"降级为"回收必需"，不消失）。
- **best-effort**：清队超时或 transport 错不中断 quit（与 abort 同待遇）；
  内容本就要丢，清队是收尾而非闸门。
- **路径门控**：`force=true`（SIGKILL，队列随进程死且收不到 `queue_update`）
  与 `AlreadyExited` 不发清队；`timeout == ZERO` 形态三令按序入队后立即返回
  `Signaled`。
- **附带效果**：pi 广播 `queue_update`（空数组），退出前队列状态有了明确的
  终局宣告。

---

## 4. 接口草案

```rust
impl RpcSession {
    /// 请求退出。`force = false` 走优雅链（abort → clear_queue → 关 stdin →
    /// 等退出），`force = true` 等价现有 `shutdown()`（立即 SIGKILL）。
    /// 阻塞至退出或 `timeout` 耗尽；必须在后台线程/执行器上调用。
    pub fn quit(&self, force: bool, timeout: Duration) -> QuitOutcome;

    /// 现有接口保留，语义 = quit(true, _)。
    pub fn shutdown(&self);
}
```

`force = true` 时 `timeout` 被忽略（现状即刻 kill）。
`force = false` 且 `timeout == Duration::ZERO` 时退化为"只发信号不等待"，
供宿主需要自管等待节奏时使用。

---

## 5. 实现落点

| 层 | 文件 | 改动 |
|---|---|---|
| 泵消息 | `src/rpc/client.rs` | `PumpMessage` 加一臂 `CloseStdin` |
| 传输 | `src/rpc/process.rs` | `Transport::close_stdin(&mut self)` — drop `write_tx`；`send_raw` 此后返回错误属预期；`Transport::reap(bound)` — 有界 `try_wait` 收尸，未退兜底 kill |
| 客户端 | `src/rpc/client.rs` | `RpcClient::quit(force, timeout)` — abort → `clear_queue`（回执丢弃、失败不中断，§3 D5）→ `CloseStdin` → 等**退出通知**（`Condvar`，与 events 解耦）/超时 → `Shutdown` 兜底；`wait_exit` / `exit_observed` |
| 会话 | `src/gpui_agent/actor.rs` | `RpcSession::quit` 转调；`Drop` 按 D3 分支 |
| 常量 | — | 优雅等待默认超时 **5s**（§7 实测定：纯链路 <50ms，对齐上游 Windows ~5s 上限覆盖秒级钩子） |

**顺序约束**：`CloseStdin` 必须排在 `Command` 队列之后（否则同一管道里
"先关写端、后到的命令行写不进去"）。泵是单线程顺序消费 `from_caller`，按
到达序处理天然满足，但**宿主侧**必须保证 abort 的响应已收到再发 quit ——
D1 把 abort 收进 `quit(false)` 内部，正是为了让这个顺序由库保证；清队同理
（§3 D5），库内插在 abort 与关写端之间。

**测试缝**：现有 `write_script` / `Transport::spawn_rpc` 假 pi 脚本可直接复用
（脚本读到 stdin EOF 即退出，即可断言 `ExitedGracefully`）；负控已新增
fake-pi `linger_ms` 行为（读到 EOF 后拖住不退），断言 `KilledAfterTimeout`
与子进程确实被回收。

---

## 6. 依赖方使用流程（`balabala-agent-gui`）

```
点关闭
  │
  ├─① commander.send_command({"type":"get_state"}, …)
  │     └─ 判据: isIdle ⇔ !isStreaming && !isCompacting   (精确, 见 §2.4)
  │
  ├─② idle? ─┬─ 是 ──────────────────────────────────────┐
  │          └─ 否 ─► rfd::AsyncMessageDialog            │
  │                   "正在执行, 是否强行中断?"           │
  │                   ├ 取消 → 不关                      │
  │                   └ 确定 ↓                           │
  ├─③ 预清队列（**回收职责，非安全必需**）────────────────┤
  │     · 不预清也能退出：quit(false) 内部已含 clear_queue │
  │       （§3 D5）,队列会自动清空,但内容直接丢弃         │
  │     · 想把排队消息还给用户,必须在此步自行 clear_queue   │
  │       并把回执 {steering, followUp} 回填输入框          │
  │     · 或把 pendingMessageCount==0 纳入①的判据(§2.4 3.)  │
  │                                                       │
  ├─④ session.quit(false, N) ─► QuitOutcome ─────────────┤
  │     (内部序列: abort → clear_queue[丢弃] → 关 stdin)   │
  │     ├ ExitedGracefully ──────────────────────────────┤
  │     ├ KilledAfterTimeout (记日志, 兜底已达) ──────────┤
  │     └ AlreadyExited ─────────────────────────────────┤
  │                                                       │
  ├─⑤ 期间 UI: 条目显示"正在关闭…"状态 (spec delta 点)     │
  └─⑥ 走现有移除流程 ◄───────────────────────────────────┘

兜底: force 路径 (timeout 耗尽 / 异常路径) = 现状行为, spec 无需改动
```

**依赖方需开的 spec delta**（`openspec/specs/agent-shell`）：
- `Manual session close` 的 "Closing **SHALL immediately** shut down …"
  改写为分 force / 优雅两支；
- 新场景：非 idle 关闭 → 弹框 → 中断 → 优雅退出；
- 新场景：优雅超时 → 强杀兜底（此时行为与现行条款一致）。

---

## 7. 实测结果（2026-12-09 已回填，真 pi 1.8.0，本机 macOS）

1. **abort 在 bash 工具运行中的回执耗时** —— 实测 3 次（prompt 拉起
   `bash: sleep 45`，`pgrep` 确认 sleep 在跑后发 abort）：**25 / 26 / 49 ms**
   回执；且 abort 后 `sleep` 进程**即被清掉，无残留**。
   结论：abort 快且自带工具清理，`quit(false)` 的 abort 前置不构成体感负担。
2. **stdin-EOF 全链耗时 + `dispose()` 落盘** —— 实测：
   - idle 会话 EOF → 退出 **8–40 ms**，**rc=0**；
   - 流式中途直接 EOF（不先 abort）→ **29 ms，rc=0**——pi 自己
     dispose→abort→等 idle，**在途轮次被截断**（§3 D1 前提复核成立）；
   - **落盘不依赖 dispose**：会话条目是 append 时逐条 `appendFileSync`
     （`session-manager.ts:1200 _persist`），EOF 前文件已完整可读；
   - EOF 后紧跟 SIGTERM 同 tick → **rc=143**（信号抢先，见 §2.3）。

   **`Quit(false)` 买到的到底是什么（预期修正）**：会话内容本来就已落盘，
   优雅退出的增值是——`session_shutdown` 扩展钩子、凭据写入 settle、
   `killTrackedDetachedChildren` 不留孤儿工具进程（实测 sleep 被清）、
   stdout flush、**退出码 0**。这五项仍然值钱，但"不丢会话内容"不是它的功劳。

3. **默认超时取值依据**：纯 RPC 链路 <50 ms，但 `session_shutdown` 扩展钩子
   可达秒级（上游文档实测 3s 钩子→3.3s 退出，Windows 上限 ~5s）——
   **默认 timeout 定 5s**（对齐 Windows 上限，覆盖秒级钩子），参数可覆盖。

---

## 8. 关联

- 依赖方挂账：`balabala-agent-gui/Docs/pending-decisions.md` §「Agent 关闭的
  优雅退出」（本文即该节"协议能力待上游确认"的答复：**不需要协议能力，
  stdin EOF 就是钩子**）。
- 依赖方 spec：`balabala-agent-gui/openspec/specs/agent-shell`
  （`Manual session close` / `Observed subprocess exit`）。
- 本仓相关文档：
  - [`Docs/tool-bridge-protocol.md`](tool-bridge-protocol.md) —— 注入路线的
    协议底稿（§2.7 备选路线的完整机制）；
  - [`Docs/embedding-usage.md`](embedding-usage.md) —— 宿主嵌入面；
  - [`Docs/embedder-testing-notes.md`](embedder-testing-notes.md) —— 依赖方
    测试契约（`discard_events` / `cfg(test)` 语义）。
