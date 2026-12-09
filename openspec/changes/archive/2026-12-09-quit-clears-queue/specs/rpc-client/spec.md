# Spec Delta

## MODIFIED Requirements

### Requirement: 库提供优雅退出请求

库客户端 MUST 提供阻塞式 `quit(force, timeout)` 退出请求：`force=true` 等价既有
强杀路径（立即杀子进程、忽略 timeout）；`force=false` MUST 依次执行「发 abort 等
idle 确认 → 发 `clear_queue` 清空队列并丢弃其内容 → 关闭 stdin 写端 → 等子进程
自行退出至 timeout」，清队失败 MUST NOT 中断 quit，超时 MUST 兜底强杀。返回值
MUST 为四态回执之一：`ExitedGracefully`、`KilledAfterTimeout`、`Signaled`（退出
信号已发但未等待、未强杀、退出未确认）、`AlreadyExited`（调用时已无进程可退）。
`timeout` 为零时 MUST 只发出退出信号不等待并返回 `Signaled`；`force=true` 与
`AlreadyExited` 路径 MUST NOT 发出清队命令。

#### Scenario: 空闲会话优雅退出

- **WHEN** 会话空闲时调用 `quit(false, timeout)`
- **THEN** 子进程经 stdin EOF 自行退出，返回 `ExitedGracefully`，子进程被回收无残留

#### Scenario: 非空闲会话先 abort 再退

- **WHEN** 模型流式中或 bash 工具运行中调用 `quit(false, timeout)`
- **THEN** 先发出 abort 并等到 idle 确认，再关 stdin；在途轮次被中止但 dispose 链完整执行

#### Scenario: 退出前队列被清空且内容丢弃

- **WHEN** 队列中有 ack 过的 queued prompt 或 steer/followUp 时调用 `quit(false, timeout)`
- **THEN** abort 确认后、关 stdin 之前发出 `clear_queue`，队列被清空
  （pi 广播 `queue_update(空)` 终局事件），回执内容被库丢弃不返回给调用方；
  想救内容的宿主 MUST 预先自行 `clear_queue`

#### Scenario: 清队失败不中断退出

- **WHEN** `quit(false, timeout)` 内部的 `clear_queue` 超时或报 transport 错
- **THEN** quit 照常继续关 stdin 并在预算内返回四态回执之一，
  不因清队失败而中止或无限期悬挂

#### Scenario: 超时兜底强杀

- **WHEN** 子进程在 timeout 内未自行退出
- **THEN** 库发出强杀并回收子进程，返回 `KilledAfterTimeout`，不无限期悬挂

#### Scenario: 零超时只发信号

- **WHEN** 调用 `quit(false, Duration::ZERO)` 且子进程仍在运行
- **THEN** abort、清队与 stdin 关闭信号已按管道序入队，不等待退出、不强杀，
  返回 `Signaled`；退出与否由宿主自行观察（`liveness` / `wait_exit`）并自行决定后续

#### Scenario: 已退出会话直接回执

- **WHEN** 子进程已退出后调用 `quit`
- **THEN** 返回 `AlreadyExited`，不报错、不 panic、不重复发信号

#### Scenario: force 路径行为不变

- **WHEN** 调用 `quit(true, _)` 或既有 `shutdown()`
- **THEN** 立即强杀并回收子进程，与既有强杀语义一致，且不发出清队命令
