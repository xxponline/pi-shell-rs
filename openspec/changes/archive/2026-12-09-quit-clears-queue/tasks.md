# Tasks

## 1. 实现与单元测试（`src/rpc/client.rs`）

- [x] 1.1 `quit(force=false)` 阻塞形态在 abort 与 CloseStdin 之间插入
      `clear_queue`（共享同一 deadline、`AcceptError` 收下即弃、失败不中断）；
      验证：新增单测 `quit_clears_queue_before_eof`——fake-pi 规则对
      `clear_queue` 先 `emit` 一条 `queue_update(空)` 再应答、`--fake-log`
      记入站行；断言返回 `ExitedGracefully`、日志中 abort 行先于
      clear_queue 行、事件流在 `Closed` 之前收到 `queue_update(空)`
      （`cargo test quit_clears` 通过）
- [x] 1.2 ZERO 形态三令按 FIFO 入队不等回执；验证：新增单测
      `quit_zero_enqueues_abort_clear_and_close`——`quit(false, ZERO)` 返回
      `Signaled` 且耗时 <500ms、日志含 abort 与 clear_queue 两行且 abort
      在前，随后 `wait_exit` 确认子进程自行退出
- [x] 1.3 路径门控：`force=true` 与 `AlreadyExited` 不发 clear；验证：新增
      单测——先发一条命令造日志再 `quit(true)`（回执 `KilledAfterTimeout`、
      日志无 clear_queue 行）；另一例先 `shutdown` 等退出再 `quit`（回执
      `AlreadyExited`、日志无 clear_queue 行）
- [x] 1.4 清队失败不中断：fake-pi 规则对 `clear_queue` `silent` 不应答；
      验证：新增单测 `quit_clear_failure_does_not_interrupt`——
      `quit(false, 短预算)` 在预算量级内返回（不悬挂，实测 <2s）、回执为
      四态之一、日志显示 clear_queue 行已到达、退出通知已置位（子进程已回收）

## 2. 文档同步

- [x] 2.1 `Docs/graceful-quit.md`（§3 D1 序列插入 clear、§5 落点表、§6 第③步
      标注"回收职责，非安全必需"）与 `Docs/embedding-usage.md` §6.1
      `force=false` 行补"清空队列（内容丢弃）"；验证：两文档与
      `openspec/changes/quit-clears-queue/specs/rpc-client/spec.md` 的序列
      措辞逐条对得上

## 3. 双列集成验收

- [x] 3.1 列 A：`cargo check && cargo test && cargo clippy --all-targets`
      全绿，失败集合与基线 diff 零新增
- [x] 3.2 列 B：`cargo test --features gpui-support` 全绿 +
      `cargo clippy --all-targets --features gpui-support` 零告警
- [x] 3.3 `openspec validate quit-clears-queue --strict` 通过

## Workflow follow-up

- 归档前跑 `openspec validate quit-clears-queue --strict`；归档时同步主规格
  （`rpc-client` MODIFIED 一条）。
