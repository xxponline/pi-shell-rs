# 宿主嵌入方的测试注意事项（GPUI 组件）

面向**把 GPUI 组件当依赖用**的宿主仓（`GPUIAgentTerminal::new` /
`from_parts` 的调用方），不是本仓自己的测试。本仓测试绿 ≠ 依赖方测试绿，
原因见下。

> 现状：**已知缺陷，暂以规避为准**（2026-12-02 记录）。根治方案见
> 「建议修法（待办）」，未排期。

## 现象

依赖方的 gpui 测试里，断言全部通过，测试却报 FAILED，panic 出自
`gpui_pre_scheduler::test_scheduler::assert_correct_thread`：

```
Detected activity on thread None ThreadId(23), but test scheduler is running on
Some("my_crate::tests::some_test") ThreadId(2). Your test is not deterministic.
```

特征：
- 只在**会真正拉起会话**的测试出现（构造了组件、起了后端命令/事件流）；
- 同一测试**有时绿有时红**，与并发负载相关；
- 调用栈穿过 `GPUIAgentTerminal::build::{closure#N}` → `std::thread` →
  `tokio::sync::mpsc::UnboundedSender::send`；
- panic 发生在 `end_test()`，即**断言之后**——看起来"测试过了却失败"。

## 根因：`cfg(test)` 的门是反的

组件把「后台线程唤醒前台任务」这件事用 `cfg` 挡在测试之外：

| 位置（`4893e87`） | 写法 | 意图 |
|---|---|---|
| `terminal.rs:669` 起 `ui_task` | `#[cfg(not(test))]` | 测试不装回报泵，改手动 `pump_ui_events` |
| `terminal.rs:802` 起 `reduce_task` | `#[cfg(not(test))]` | 测试不装归约泵，直接注入事件 |
| `terminal.rs:1463` `pump_ui_events` | `#[cfg(test)]` | 只给本仓测试用 |

**但 `cfg(test)` 只对 `cargo test` 直接构建的那个 crate 成立。** 依赖永远
以非测试态编译：`cfg(test)` 恒为 false。于是对依赖方，这三行恰好**全部
反过来**：

- 回报泵与归约泵**照常安装** —— `std 线程 → tokio → cx.spawn` 唤醒 gpui
  前台任务，`TestScheduler` 判为非确定性并记错；
- `pump_ui_events` **连符号都不存在**（`#[cfg(test)]` 项在依赖方不参与
  编译），宿主想走确定性的手动泵也做不到。

结果：依赖方被强制进入"生产态泵 + 测试调度器"的组合，而这一组合正是
测试调度器专门要报错的形态。

## 现状规避：`allow_parking()`

宿主在测试里（**首个后台唤醒之前**）调用一次：

```rust
cx.executor().allow_parking();
```

这是 gpui 官方给 I/O 测试的口径：置 `parking_allowed_once` 后
`assert_correct_thread` 直接放行，且 `block_until` 改用真实等待语义（配合
`run_until_parked()` + 有限次 `sleep` 轮询即可）。

代价：**放弃该测试的确定性调度**（随机 tick 序、时钟快进、parking 禁止
全部失效）。对"真实子进程 + 真时序"的集成测试可接受，对纯逻辑测试是
不应有的降级。

## 建议修法（待办）

按代价从小到大：

1. **运行期判定，保留 `cfg` 的生产快路径**：`gpui_pre_scheduler` 已导出
   `test_scheduler_created() -> bool`（`TestScheduler::new` 里置位）。把
   `#[cfg(not(test))] let ui_task = …` 改成运行期 `if !test_scheduler_created() { … }`，
   测试态则不装泵、接收端留在组件里。
2. **`pump_ui_events` 去掉 `#[cfg(test)]`，改 `pub`（或 `pub(crate)` →
   `pub`）**：宿主才能在上游设计的位置手动泵，走确定性路径。
3. 若要显式开关：用 cargo feature（如 `testing`）而非 `cfg(test)`；注意
   feature 是全图统一的，宿主 `[dev-dependencies]` 打开也会污染自身 lib
   构建，故优先 1+2。

配套：本仓测试仍走 `cfg(test)` 快路径或改 `pump_ui_events`，两不冲突。

## 影响面

- 所有宿主嵌入方（`add-host-embed` / `add-host-session-api` 的使用者）；
- 尤其会做「拉起真实后端 + 等流式落地」的集成测试——即 gpui 组件最值得
  被测的那类路径。

## 实测背景

`balabala-agent-gui`（宿主仓，pin `7dc431e`）三条测试因此红/假绿，记录见该
仓 `Docs/pending-decisions.md`「三条 GUI 测试的不确定性 — 已消解」：
`embed_attach_mounts_component`（必红）、
`worktree_button_click_creates_session_with_worktree_root`（并发下 2/3 红）、
以及一条被上游"迟到收束复用末条 assistant 条目"连带影响的选区测试。
