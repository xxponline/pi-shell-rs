# Design

## Context

动机见 `proposal.md - Why`；行为契约见 `specs/` 三份 delta。实现层面的现状约束：

- `src/rpc/client.rs`：pump 循环按 id 路由响应；`Waiter.deadline: Instant`，第 2 步 `waiters.retain` 到期即 `Err(ClientError::Timeout)` 并移除 waiter；`StdoutClosed` / `Disconnected` 两处 `waiters.drain()` 直接发 `Err(Transport)`，不看 deadline；`RpcClient`（`send_command`/`quit`）与 `CommandSender`（`send_command`）是仅有的两个 waiter 构造点。
- `src/app/mod.rs`：`spawn_async` 是全部异步命令（含 22 处调用，覆盖 bash、斜杠命令、stats 刷新等）的唯一发起点，硬编码 `Duration::from_secs(60)`；失败发 `UiEvent::SendFailed(String)`。TUI 主循环的 `SendFailed` 臂已有「bash_running → abort_bash_state + 红条」的内联逻辑；GPUI `apply_ui_event` 的同一臂只写 notice。
- `src/gpui_agent/terminal.rs`：`TerminalState.app: AppState` 是唯一会话状态（`bash_running` 在 `SessionState` 上），GPUI 提交经 `handle_keystroke` → `App::handle_key` → `submit_as` → `spawn_async`，与 TUI 同源。
- 其它 `SendFailed` 来源：`App::send_command`（60s，redo/undo 类）、`request_abort_and_restore` / `request_dequeue`（各 10s，clear_queue）、斜杠命令经 `spawn_async` 的失败。它们在 bash 运行期间也可能发生（斜杠派发先于 bash 门控）。

## Goals / Non-Goals

**Goals**

- bash 长命令的结束只由事实决定：响应到达 / 中止后 pi 返回结果 / 传输收束。
- 两前端（TUI、GPUI）的失败→复位语义共用一个实现点，编译期无法再分叉。
- 超时逻辑保持一处纯函数可测，不引入真实等待测试。

**Non-Goals**

- 不改 pi 引擎、协议、`Entry` 形状、`SessionState` 归约语义。
- 不改其它异步命令的 60s 语义（`AsyncKind::StatsSnapshot` 的静默规则保持）。
- 不改 `abort_bash`（10s）与 `clear_queue`（10s）等既有短期限。
- 不改 balabala 仓。

## Decisions

### D1 waiter 用 `Option<Instant>` 表达「无期限」

`Waiter.deadline: Instant` → `Option<Instant>`；`None` = 只在响应或传输收束时结束。
`RpcClient` 与 `CommandSender` 各新增 `send_command_untimed(value, policy)`，既有
`send_command(value, timeout, policy)` 签名与 ~40 处调用点零改动，内部各自构造
`Some(now + timeout)` / `None`。

超时判定抽为私有纯函数 `expire_waiters(&mut HashMap<String, Waiter>, now: Instant)`：
只有 `deadline.is_some_and(|d| d <= now)` 才发 `Err(Timeout)` 并移除。pump 第 2 步调用它，
单测直接喂两个合成 waiter（`None` 与 `Some(now - 1s)`），不真等 60s。

- 备选：`Duration::MAX` 或把 60s 调大 —— 任意定值是同一颗雷；`Instant::now() + Duration::MAX` 会溢出 panic。拒绝。
- 备选：给 bash 单开一条无 deadline 的旁路 waiter —— 放弃既有 pump/路由/收束逻辑，重复实现。拒绝。

传输收束由既有 `waiters.drain()` 保证：它不看 deadline，`None` waiter 同样收到
`Err(Transport)`，不会因为去掉期限而悬挂。`quit()` 的 abort/clear_queue 仍走有期限路径。

### D2 期限选择由 `AsyncKind` 单点决定

新增可单测纯函数 `fn async_timeout(kind: AsyncKind) -> Option<Duration>`：
`AsyncKind::BashDone => None`，其余 `Some(60s)`。`spawn_async` 签名不变，按返回值分流
`send_command` / `send_command_untimed`；bash 提交处不需要知道超时细节。
单测 `async_timeout_is_none_only_for_bash` 守卫「其它命令仍 60s」。

### D3 `SendFailed` 携带来源，仅 bash 失败复位运行态（采纳方案 B）

`UiEvent::SendFailed` 扩为 `SendFailed { err: String, kind: Option<AsyncKind> }`：
`spawn_async` 传 `Some(kind)`，其余构造点传 `None`（可用一个小构造帮手避免写散）。
复位条件为 `kind == Some(AsyncKind::BashDone)`。

为什么不是「`bash_running` 就复位」（方案 A）：`SendFailed` 不是 bash 专属。bash 运行期间
斜杠命令仍可派发（slash 分发在 bash 门控之前），以及 `request_dequeue` / `request_abort_and_restore`
的 `clear_queue`（10s）、`App::send_command`（60s）都会在失败时发 `SendFailed`。若只看
`bash_running`，一次 `/model` 的 `command error` 或 `clear_queue` 超时就会清掉本地 bash 态，
而 pi 侧 bash 仍在跑——其真实响应变成 unmatched response（pump 当普通事件），且 `BashDone`
归约臂的 `if state.bash_running` 守卫已为 false，条目静默丢失（不复位不卡死，但结果没了）。

方案 B 不会漏掉传输断开：`StdoutClosed` / `Disconnected` 是 drain 全部 waiter，bash waiter
自身也以 `Err(Transport)` 经 `spawn_async` 的 `BashDone` 失败臂上报，因此「结果到达 / 中止后
返回 cancelled / 传输中断」三种该复位的情形判定完整。

- 备选（保留 `SendFailed(String)`，靠错误文本判别 `timeout`/`transport`）——依赖 Display 文案，
  典型的隐式耦合，拒绝。
- 备选（新增独立变体 `BashFailed(String)`）——TUI/GPUI 需多一条匹配臂，且「失败」语义被拆成
  两处匹配；用 `Option<AsyncKind>` 字段保住单一变体与单一收口。取此字段方案。

### D4 失败处理单点收口 `App::handle_send_failed(err, kind: Option<AsyncKind>)`

- 先 `log_event("send_failed", err)`（无 `debug_log` 时天然 no-op，GPUI 形态安全）。
- `kind == Some(AsyncKind::BashDone)` 且 `state.bash_running` → `state.abort_bash_state()` +
  红条 `bash 执行失败: {err}`；否则红条 `{err}`。
- 可见性取 `pub(crate)`（`app` 是公开模块、`App` 是嵌出 API 类型，同文件同类辅助方法皆为
  `pub(crate)`；GPUI 组件在本 crate 内可达）。
- TUI 主循环的 `SendFailed` 臂替换为调用它（纯提取，行为不变）+ 保持 `need_draw`；
  GPUI `apply_ui_event` 的 `SendFailed` 臂从「只写 notice」改为调用同一方法。

### D5 迟到的 bash 结果不会产生幽灵条目

失败已复位时，之后若仍有真实响应抵达：pump 找不到 waiter → 作为普通事件扇出 →
`state.handle` 对 `response` 类型无事可做；即便以 `AsyncData::BashDone` 形式回流，
既有归约臂（`if state.bash_running`）会忽略。无需新增守卫。

## Risks / Trade-offs

- [`abort_bash` 自身 10s 超时] → 超时后它作为 `kind: None` 的 `SendFailed` 只写红条不复位；
  原 bash waiter 仍在表内，pi 最终返回 cancelled 结果时正常落条目并复位。若 pi 侧确实异常
  不回，pi 退出时 `StdoutClosed` drain 掉 bash waiter → `BashDone` 失败 → 复位。窗口内用户
  仍看到运行中，与真实状态一致。
- [`SendFailed` 构造点约 20 处需补字段] → 加一个 `UiEvent::send_failed(err)` 帮手（内部
  `kind: None`），`spawn_async` 显式构造 `kind: Some(kind)`；编译器会逐一报出遗漏点。
- [GPUI 测试依赖假 pi 提交 bash] → 沿用既有 `SinkMode::Manual` + `advance_ui_events` 夹具，
  直接经 `ui_tx.send` 注入失败事件即可，无需真实 bash 运行。
- [无期限 waiter 忘记收束会掩盖 pi 卡死] → 仅 bash（`BashDone`）走无期限；用户 Esc → `abort_bash`
  仍是有期限路径，pi 退出有 `StdoutClosed` drain 兜底；其它命令保持 60s。

## Migration Plan

无数据/协议迁移。改动全部在库内：新增 `send_command_untimed`（加法）、`UiEvent::SendFailed`
形状变化（crate 内部事件枚举，非公开嵌出 API 形状；随改动同步全部构造与匹配点）。
回滚即还原本次提交。

## Open Questions

（无）
