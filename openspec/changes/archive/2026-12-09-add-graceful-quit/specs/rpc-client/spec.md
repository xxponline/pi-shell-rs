# Spec Delta

## ADDED Requirements

### Requirement: 库提供优雅退出请求

库客户端 MUST 提供阻塞式 `quit(force, timeout)` 退出请求：`force=true` 等价既有
强杀路径（立即杀子进程、忽略 timeout）；`force=false` MUST 依次执行「发 abort 等
idle 确认 → 关闭 stdin 写端触发 pi 优雅链 → 等待子进程自行退出至 timeout」，超时
MUST 兜底强杀。返回值 MUST 为四态回执之一：`ExitedGracefully`（子进程自行退出）、
`KilledAfterTimeout`（超时后已强杀）、`Signaled`（退出信号已发但未等待、未强杀、
退出未确认）、`AlreadyExited`（调用时已无进程可退）。`force=false` 且 `timeout`
为零时 MUST 只发出退出信号不等待，返回 `Signaled`（除非调用时已退出）。

#### Scenario: 空闲会话优雅退出

- **WHEN** 会话空闲时调用 `quit(false, timeout)`
- **THEN** 子进程经 stdin EOF 自行退出，返回 `ExitedGracefully`，子进程被回收无残留

#### Scenario: 非空闲会话先 abort 再退

- **WHEN** 模型流式中或 bash 工具运行中调用 `quit(false, timeout)`
- **THEN** 先发出 abort 并等到 idle 确认，再关 stdin；在途轮次被中止但 dispose 链完整执行

#### Scenario: 超时兜底强杀

- **WHEN** 子进程在 timeout 内未自行退出
- **THEN** 库发出强杀并回收子进程，返回 `KilledAfterTimeout`，不无限期悬挂

#### Scenario: 零超时只发信号

- **WHEN** 调用 `quit(false, Duration::ZERO)` 且子进程仍在运行
- **THEN** abort 与 stdin 关闭信号已入队，不等待退出、不强杀，返回 `Signaled`；
  退出与否由宿主自行观察（`liveness` / `wait_exit`）并自行决定后续

#### Scenario: 已退出会话直接回执

- **WHEN** 子进程已退出后调用 `quit`
- **THEN** 返回 `AlreadyExited`，不报错、不 panic、不重复发信号

#### Scenario: force 路径行为不变

- **WHEN** 调用 `quit(true, _)` 或既有 `shutdown()`
- **THEN** 立即强杀并回收子进程，与既有强杀语义一致

### Requirement: 退出信号排在既有命令之后

`CloseStdin` MUST 排在调用方已入队的命令之后处理（同一管道 FIFO）：先关写端
会导致后续命令行写不进去。`force=false` 的 abort 响应 MUST 在关 stdin 之前被收到
（该顺序由库内部保证，不要求调用方编排）。

#### Scenario: abort 响应先于关 stdin

- **WHEN** `quit(false, _)` 内部发出 abort 后立即请求关 stdin
- **THEN** abort 的响应已收到（或超时）后才关闭写端，pi 侧按序处理

### Requirement: stdout 关闭后回收子进程

子进程 stdout 关闭（自行退出）后，库 MUST 回收（reap）该子进程：以有界等待观察
其退出，超时未退 MUST 兜底强杀；MUST NOT 丢弃未回收的子进程句柄造成僵尸。
退出 MUST 通过与事件接收端解耦的通知机制暴露给等待方——事件接收端可能已被
调用方取走，`quit` 的等待 MUST NOT 依赖事件流。

#### Scenario: 自行退出后无僵尸

- **WHEN** 子进程经优雅链自行退出
- **THEN** 库在有界时间内观察到退出并完成回收，进程表中无残留僵尸

#### Scenario: 事件接收端被取走后仍可等待退出

- **WHEN** 调用方已取走事件接收端（`take_events`）后再调用 `quit(false, timeout)`
- **THEN** `quit` 照常等待退出并返回正确回执，不因事件流不在库手中而悬挂
