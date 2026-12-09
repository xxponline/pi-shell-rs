# Spec Delta

## ADDED Requirements

### Requirement: 会话句柄的优雅退出

会话句柄 MUST 提供 `quit(force, timeout)`：转调库层退出请求并把四态回执
（`ExitedGracefully` / `KilledAfterTimeout` / `Signaled` / `AlreadyExited`）原样
交给宿主，作为宿主"确定关闭"的凭证——`Signaled`（零超时只发信号）下退出与否
由宿主自行观察。该调用会阻塞（`Signaled` 除外，其立即返回），宿主 MUST 在后台
执行器/工作线程上调用；本层 MUST NOT 在内部另起线程。既有 `shutdown()` MUST
保留且语义不变（≡ `quit(true, _)` 的强杀路径）。

#### Scenario: 宿主凭回执确认关闭

- **WHEN** 宿主在后台线程调用 `quit(false, timeout)` 并收到 `ExitedGracefully`
- **THEN** 宿主可直接进入后续移除流程，无需再查进程存活或订阅退出事件

#### Scenario: 优雅超时以强杀收尾

- **WHEN** `quit(false, timeout)` 超时触发兜底强杀
- **THEN** 返回 `KilledAfterTimeout`，子进程已被回收，宿主可据回执记录日志并继续

#### Scenario: 既有强杀入口不变

- **WHEN** 宿主或组件调用既有 `shutdown()`
- **THEN** 行为与本 change 之前一致（立即强杀回收），既有测试不改仍通过

#### Scenario: 零超时只发信号立即返回

- **WHEN** 宿主在后台线程调用 `quit(false, Duration::ZERO)` 且子进程仍在运行
- **THEN** 返回 `Signaled`（不阻塞、不强杀），宿主随后自行观察存活位或等待退出

### Requirement: 优雅在途期间销毁句柄不掐断退出

`quit(false)` 在途期间（已关 stdin、pi 正在 dispose），会话句柄被销毁（`Drop`）
MUST NOT 立即强杀：MUST 先等待优雅退出完成（以 `quit` 的剩余 timeout 与短窗
下界取小），等待内仍未退出才兜底强杀。`quit` 未在途时的销毁 MUST 保持既有强杀
语义不变。

#### Scenario: 退出在途时句柄被销毁

- **WHEN** `quit(false, timeout)` 尚未返回时另一持有方销毁了会话句柄
- **THEN** pi 的 dispose 链不被中途 SIGKILL 掐断，优雅退出照常完成或按短窗兜底

#### Scenario: 无优雅在途时销毁即杀

- **WHEN** 没有 `quit(false)` 在途时销毁会话句柄
- **THEN** 与既有行为一致：立即强杀并回收子进程
