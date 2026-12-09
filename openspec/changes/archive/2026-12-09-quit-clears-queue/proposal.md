# Proposal

## Why

`quit(false)` 目前只做「abort → 关 stdin」，pi 内存里的队列（ack 过的
queued prompt、steer/followUp）没有任何处置：它不落盘、无终局事件，随进程
静默蒸发——UI 的排队条计数停在旧值直到 `Closed`，宿主无从判断"队列是被
处置了还是被遗忘了"。退出语义应当不留残余：队列作为退出的一部分被明确清空，
而不是被进程死亡顺带抹掉。

## What Changes

- `quit(false, _)` 执行序列在 abort 与关 stdin 之间插入 `clear_queue`：
  「发 abort 等 idle 确认 → **清空队列（回执丢弃，无接收者）** → 关闭 stdin
  写端 → 等退出 → 超时兜底强杀」。
- `clear_queue` 为 best-effort：超时或 transport 错不中断 quit（与 abort 同
  待遇）；内容按既定决定**直接丢弃**，不进回执、不另存。
- 只在 `force=false` 路径发 clear：`force=true`（SIGKILL）与 `AlreadyExited`
  不发。`timeout == ZERO` 形态三条命令按 FIFO 入队后立即返回 `Signaled`，
  不等 clear 回执（"只发信号"语义不破）。
- 附带效果：pi 广播 `queue_update(空)` 终局事件，退出前队列状态确定为已清空。
- **记录代价**：内容仍会丢——想救内容的宿主必须预 `clear_queue`（回收职责
  不变，只是从"安全必需"降级为"回收必需"）。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `rpc-client`: 「库提供优雅退出请求」的 `force=false` 执行序列插入清队步骤，
  新增"退出前队列被清空且内容丢弃"场景；四态回执、顺序约束、收尸等其余
  要求不变。

## Impact

- 代码：`src/rpc/client.rs`（`quit` 内插入 `clear_queue` 发送与容错）、
  `src/gpui_agent/actor.rs`（无接口变化，转调不变）。
- 测试：`src/rpc/client.rs` 单测补"退出前队列已清"（fake-pi `--fake-log`
  断言 clear 行先于 EOF 到达；或 `queue_update` 事件观察）；既有四态/顺序/
  幂等测试不改仍须通过。
- 文档：`Docs/graceful-quit.md` §3 D1/§6 流程补 clear 归属记录（第③步降级
  为回收职责）。
- 不影响：`gpui-agent-terminal` 规格（转调措辞不含序列细节）、`HostApi`、
  基线 TUI、依赖方（其预 clear 流程照旧有效且仍必要——为救内容）。
