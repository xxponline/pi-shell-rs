# Tasks

## 1. 活动观察口（`src/gpui_agent/actor.rs`）

- [x] 1.1 新建 `Activity` 句柄（AtomicBool，Acquire/Release 读写，Clone + Send +
      Sync，中文文档注释写明"忙=run 活跃或压缩、闲=等待输入、非单调"），
      在 `RpcSession::spawn` 探活后按 `probe.isStreaming || probe.isCompacting`
      播种创建并挂到会话句柄；验证：新增单测覆盖三种种子
      （isStreaming=true → 忙、两字段皆 false → 闲、字段缺失 → 闲）。
- [x] 1.2 事件泵翻转：`pump_events` 收到 `ClientEvent::Event(json)` 时按
      `type` 分派——`agent_start`/`turn_start`/`compaction_start` 置忙、
      `agent_settled`/`compaction_end` 置闲，且 MUST 在 `actor.tell` 之前翻转
      （与 `mark_saw_event` 同位同序）；验证：fake-pi 脚本按序发事件序列的单测
      断言位序，另一单测断言订阅方收到事件时位已翻（翻转先于转发）；另加一条：
      run 活跃期 shutdown 会话 → 泵退出后 `closed()==true` 且忙位仍为 true
      （规格场景「会话关闭后忙位保留关闭前状态」）；既有三态推导测试不改仍绿。
- [x] 1.3 双源一致性（两条，均为行为级）：
      (a) 活动位 vs 探活判据：fake-pi 交替产出事件与 `get_state` 回执，比对前
          MUST 先以「订阅端阻塞收到该事件」为同步点——`get_state` 响应
          不经事件泵（`src/rpc/client.rs` 命中 id 直接回调用方），可能先于
          对应事件到达，否则比的是投递延迟而非真值。逐点比对只做 agent
          维度（`isStreaming`）：pi 在 `agent_start` 前置真、`agent_settled`
          前清假，事件后读回执必同真值。压缩维度改为事件驱动期望
          （`compaction_start` 后忙、`compaction_end` 后闲），MUST NOT 在
          `compaction_end` 后立刻与回执比：pi 是 emit 先、finally 清控制器后
          （`_runAutoCompaction`），那一刻回执仍 `isCompacting=true`，比的是
          pi 内部时序而非本仓真值。
      (b) 活动位 vs 组件相位：同一条事件序列同时喂 `TranscriptState` 与真实
          会话泵，逐事件断言 `bit == (phase == Streaming || compacting)`
          （守住「徽章与状态行同屏一致」这条无规格覆盖的口径，防未来新增
          相位事件只改一处）。
      验证：两条单测通过（D2 风险的直接缓解）。
- [x] 1.4 协议核对：比对 `Docs/rpc-protocol-notes.md` 事件表与 1.2 的翻转集，
      确认无遗漏的执行态事件；验证：核对结论落文档（有遗漏则补翻转与 1.2
      单测，无遗漏则在该笔记补一行"活动位事件集"交叉引用），并含两条已核
      结论：① `compaction_end{willRetry}` 与下一轮 `compaction_start` 的间隙
      pi 侧回闲（`_runAutoCompaction` 的 finally 清控制器）；② 独立 `bash`
      的结束信号不经事件泵，故活动位不覆盖（证据来源：pi dist 源码，非探针
      ——压缩重试在探针级会话不可构造）。

## 2. 宿主形态退出意图（`src/gpui_agent/terminal.rs`）

- [x] 2.1 组件定义 `Event::QuitIntent` 并实现 `EventEmitter`（纯加法，既有
      导出不动）；验证：单测构造宿主形态组件、触发意图、观察者收到事件。
- [x] 2.2 拦截器 `should_quit` 分支按形态分叉（判别用 `build()` 既有
      `session: Option<RpcSession>` 真值，构造时捕获进闭包），并按边沿判定
      （`handle_keystroke` 前记 `was`，仅 `should_quit && !was` 时动作）：
      宿主形态 `cx.emit(QuitIntent)`、不触碰窗口；接管形态保持
      `window.remove_window()`；验证：宿主形态下 `/quit`、500ms 内双击
      ctrl+c、空输入 ctrl+d 三径各一单测——窗口未被移除、意图恰好发出一次；
      接管形态既有关窗测试不改仍绿。
- [x] 2.3 意图不被消费的兜底：宿主不注册观察者时触发意图；验证：单测断言
      不 panic、会话进程存活（liveness 读数不变）、窗口实体在场、共享层
      退出标志与输入清空语义照旧（规格场景 3，即 `should_quit` 仍为 true）；
      另加一条边沿回归：`/quit` 之后再按 Enter / Esc / 双击 ctrl+c，观察者
      收到的意图总数仍为 1，且 `should_quit` 未复位（规格场景「同一退出动作
      至多一次意图」）。

## 3. 集成与回归

- [x] 3.1 全量门禁：`cargo test` 与 `cargo clippy --all-targets` 全绿，
      且带 `gpui-support` 特性的测试构建（嵌入方消费的那棵树）通过；
      验证：命令输出零失败。
- [x] 3.2 规格场景对照：逐条核对 specs delta 的 9 个场景各有测试或可观测
      断言承接；验证：对照表（场景 → 测试名）在本任务下成文，`openspec
      validate` 通过。

| 场景（specs delta） | 承接测试 |
|---|---|
| 执行期为忙、回到输入期为闲 | `actor::tests::activity_flips_follow_wire_events_in_order` |
| 探活快照播种 | `actor::tests::activity_seeds_from_probe_snapshot`、`actor::tests::session_activity_seeded_busy_from_probe` |
| 观察口不介入数据面 | 结构保证（`Activity` 只有原子读写、无订阅）+ `actor::tests::activity_flip_precedes_event_forwarding`（订阅方仍照常收到事件） |
| 翻转先于事件转发 | `actor::tests::activity_flip_precedes_event_forwarding` |
| 会话关闭后忙位保留关闭前状态 | `actor::tests::activity_survives_session_close_while_busy` |
| 宿主形态退出意图不动宿主窗口 | `terminal::tests::host_form_quit_paths_emit_single_intent` |
| 接管形态关窗即退不变 | `terminal::tests::takeover_form_quit_removes_window` |
| 意图未被宿主消费无副作用 | `terminal::tests::quit_intent_without_observer_is_inert` |
| 同一退出动作至多一次意图 | `terminal::tests::quit_intent_fires_once_across_later_keys` |

双源一致性（无独立场景，design Risks 的缓解措施）：

| 口径 | 承接测试 |
|---|---|
| 活动位 vs 探活判据（agent 维度） | `actor::tests::activity_matches_probe_snapshot_after_agent_events` |
| 活动位 vs 组件相位（同屏一致） | `actor::tests::activity_bit_agrees_with_transcript_phase` |

## Workflow follow-up

- 实现完成、评审通过后归档本 change（`openspec archive`）并同步主规格。
- 依赖方（嵌入方仓库）在自己的 change 里接活动徽章与 `/quit` 关会话；
  rev 钉版按现行策略到 milestone 版本再做。
