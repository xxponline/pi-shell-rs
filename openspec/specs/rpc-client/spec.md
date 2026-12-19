# rpc-client Specification

## Purpose

以库形式提供 `pi --mode rpc` 的连接与消息收发能力：管理子进程生命周期、分离 stdin/stdout/stderr、按命令 id 关联响应、把无 id 事件与响应分流，供诊断探针和未来 TUI 共同复用。

## Requirements

### Requirement: 库提供 RPC 子进程连接

连接层 MUST 作为库模块提供，能够启动 `pi --mode rpc`（可执行路径可用 `PI_BIN` 覆盖）并建立互相独立的 stdin / stdout / stderr 通道。stdout 按行读取 JSON，stderr MUST NOT 与 stdout 混合，且 MUST 能被调用方单独获取。

#### Scenario: 库客户端启动并收发响应

- **WHEN** 库客户端启动 `pi --mode rpc` 并发送一条 `get_state` 命令
- **THEN** 调用方能在超时内收到对应 `type=response`、`command=get_state` 的成功响应

#### Scenario: 找不到可执行文件时快速失败

- **WHEN** `PI_BIN` 指向不存在的路径并尝试启动
- **THEN** 启动 MUST 返回包含原因的错误而不是挂起，调用方能据此退出或提示

#### Scenario: stderr 独立于 stdout

- **WHEN** 子进程同时向 stdout 写 JSON、向 stderr 写文本
- **THEN** 调用方在事件通道只得到 stdout 的 JSON，stderr 文本从独立通道获得，二者不串扰

### Requirement: 命令按 id 关联响应

客户端 MUST 为发出的命令关联唯一 id（调用方指定或自动生成），并让调用方能够按该 id 等待对应响应。无 id 的顶层消息（会话事件、extension_ui_request 等）MUST NOT 被当作某条命令的响应。

#### Scenario: 响应按 id 路由

- **WHEN** 调用方连续发出两条命令，响应以任意顺序到达
- **THEN** 每个调用都只收到与自己 id 匹配的响应，不被其它 id 或无 id 事件唤醒

#### Scenario: 事件不满足响应等待

- **WHEN** 调用方正在等待某命令响应，期间到达 `agent_start`、`message_update` 等无 id 消息
- **THEN** 这些消息被分派给事件流，命令的响应等待保持未完成直到匹配 id 的响应到达

### Requirement: 非 JSON 行作为证据保留

stdout 上无法解析为 JSON 的行 MUST NOT 导致客户端崩溃或被静默丢弃；MUST 以显式的"解析错误"形态（保留原文）提供给调用方。

#### Scenario: 脏行不致命

- **WHEN** stdout 出现一行非 JSON 文本，随后又是合法 JSON
- **THEN** 调用方仍能收到那条合法 JSON，且脏行以保留原文的形式可见

### Requirement: 探针迁移为库客户端

现有 `probe` 二进制 MUST 改为使用库的 RPC 连接与收发能力，移除其私有重复实现，且其命令行行为、产物格式与既有测试保持不变。

#### Scenario: 迁移后探针行为不变

- **WHEN** 用库版本的探针运行既有离线测试与一个内置场景
- **THEN** 现有探针测试全部通过，场景产物（transcript/summary/meta）结构与迁移前一致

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

### Requirement: 无期限命令等待

库 SHALL 为命令调用提供「不设期限」的形态：该类等待未收到响应时 MUST NOT 因任何计时到期被判为超时，结束只由响应到达、执行被取消后返回的响应、或传输收束（子进程 stdout 关闭 / 命令通道断开）三类事实决定；传输收束时 MUST 以 transport 错误返回，MUST NOT 悬挂。带期限命令的既有超时语义 MUST 保持不变。

#### Scenario: 无期限等待不因计时到期失败

- **WHEN** 调用方以不设期限形态发出命令，子进程长时间（超过任意固定期限）不应答
- **THEN** 该调用不返回超时错误，仍处于等待状态

#### Scenario: 响应到达即返回

- **WHEN** 上述无期限命令的响应随后到达
- **THEN** 调用以该响应结果返回（成功数据或按策略的错误应答）

#### Scenario: 传输收束不悬挂

- **WHEN** 无期限命令等待期间子进程 stdout 关闭或命令通道断开
- **THEN** 该调用立即返回 transport 错误，不悬挂

#### Scenario: 有期限命令仍超时

- **WHEN** 调用方以带期限形态发命令且期限已过仍无响应
- **THEN** 调用返回超时错误，与既有行为一致
