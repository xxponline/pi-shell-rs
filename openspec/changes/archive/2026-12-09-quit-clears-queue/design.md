# Design

## Context

动机见 proposal.md — Why。现状与约束：

- `add-graceful-quit` 已归档并同步主规格：`RpcClient::quit(force, timeout)`
  四态回执，`force=false` 序列为 abort → CloseStdin → 等退出 → 兜底强杀
  （`src/rpc/client.rs`）。
- pi 侧队列机制（ref/pi `c63b40f4a` 实读）：steer/followUp 只活在内存
  （入队零持久化），**仅被在途 run 的后置循环消费**；abort 置位
  `_agentRunAbortRequested` 后 run loop 直接退出（`agent-session.ts:2008`
  `while (!flag)`、`2090/2101/2122` 各 return 点被拦）→ **abort 后队列休眠，
  无常规自动重启路径**（底稿 §2.4"下一条立刻开跑"在当前源码不成立，仅剩
  settle 窗口并发 prompt / 扩展 handler 两个需宿主配合的边角，且 EOF 后
  dispose 自己会再 abort 兜住）。
- `clear_queue` 回执带 `{steering, followUp}` 全文并广播 `queue_update`；
  本仓 TUI esc 已是"先 abort 再 clear_queue"先例（`src/app/mod.rs:4251`）。

## Goals / Non-Goals

**Goals:**
- `quit(false)` 退出前把队列确定清空：终局状态可观察（`queue_update(空)`），
  不留"被遗忘的队列"。
- 保持"内容无接收者"的既定语义：库清了就丢，不扩回执形状。

**Non-Goals:**
- 不做内容回收（`QuitOutcome` 不带 payload）——回收仍是宿主预 clear 的职责。
- 不动 `force=true` / `AlreadyExited` 路径、不动 `gpui-agent-terminal` 规格、
  不动 `HostApi` 与基线 TUI。
- 不为"abort 后队列重启"加防护——源码结论是休眠，无此常规风险（见 Context）。

## Decisions

### D1 · clear 排在 abort 之后：abort → clear → CloseStdin

abort 确认 idle 后队列已证休眠，此刻 clear 抓到的是"从未运行的全部"的确定
快照；且与本仓 TUI esc 先例同序（先 abort 再 clear）。**备选**：clear 放
abort 前——安全上同样成立（清完无物可消费），但快照取自在途轮次仍在跑的
时刻，语义不如"停止后清点"清晰，且与 esc 先例相悖。两序均满足 spec 的
顺序约束（clear 行必须先于 EOF 到达，FIFO 由单线程泵保证）。

### D2 · 回执直接丢弃，不进 `QuitOutcome`

用户已定"不需要接收者"。`clear_queue` 的响应值在库内读到即弃（`AcceptError`
策略收下后丢）。**代价明记**：内容仍随退出丢失——想救内容的宿主必须预
`clear_queue`，该职责从"安全必需"降级为"回收必需"，不消失。**备选**（回执
携带 cleared 内容 / 内部丢弃但返回计数）均被否：扩回执形状违背本次决定。

### D3 · best-effort：清队失败不中断 quit

与 abort 同一待遇（`add-graceful-quit` design 风险条款原文覆盖）：超时或
transport 错 → 记日志继续 CloseStdin。理由：内容本就要丢，clear 是收尾不是
闸门；因收尾失败而放弃退出本末倒置。

### D4 · 路径门控与 ZERO 形态

- `force=true`（SIGKILL，队列随进程死且收不到 `queue_update`）与
  `AlreadyExited`：不发 clear。
- `timeout == ZERO`：abort、clear、CloseStdin 三条按 FIFO 入队后立即返回
  `Signaled`，不等任何回执——"只发信号"语义不破，顺序由泵的单线程消费保证。
- 阻塞形态：clear 用与 abort 相同的剩余 deadline 预算（共享同一 `deadline`
  变量，沿用既有"剩余量"计算），不引入新的总时长上界。

### D5 · 实现落点：纯 `quit()` 内部插步，无新泵臂

`clear_queue` 是普通 RPC 命令，复用既有 `PumpMessage::Command` 臂与
`send_command`（`AcceptError`），**不新增泵消息、不动 `Transport`**。改动
集中在 `src/rpc/client.rs::quit` 的 `force=false` 分支一处；`RpcSession`
转调层零变化。

## Risks / Trade-offs

- [宿主误以为"内含 clear = 内容安全"] → proposal 代价条 + 本 design D2 +
  `Docs/graceful-quit.md` §6 第③步标注"回收职责"，三处成文。
- [清队多一个 RPC 往返，吃掉一部分 timeout 预算] → 与 abort 共享 deadline，
  实测 clear 是本地操作（毫秒级）；预算耗尽时按 D3 容错继续。
- [`queue_update(空)` 多一帧事件] → 事件形状既有，本仓 transcript 清空队列
  是预期归约（`transcript.rs:632`），无新处理。
- [clear 响应作为 unmatched response 混入事件流（若实现选择不等回执）] →
  阻塞形态统一用 `send_command` 等回执后丢弃，不走 Raw 臂，无此问题。

## Migration Plan

1. `src/rpc/client.rs::quit` 单点插入 clear 步 + 容错；跑既有四态/顺序/幂等
   测试（不改仍须全绿）。
2. 新增两条测试：退出前队列已清（fake-log 断言 clear 行先于 EOF）、清队失败
   不中断（fake-pi 规则让 clear 超时/无应答）。
3. 文档同步：`Docs/graceful-quit.md` §3 D1 与 §6 流程补记。
4. 回滚：删除插入步即回原状——回执形状、泵、传输层均未动。

## Open Questions

（无——clear 位置、丢弃语义、容错、路径门控均已在对话中定案。）
