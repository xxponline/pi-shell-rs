# Design

## Context

add-host-restore-entry 把恢复链整体交给宿主驱动，组件只开 `restore_messages`
单入口；探活侧依赖 `from_parts` 构造时的 probe 注入。复盘（见 proposal.md）
发现六处缺口，约束如下：

- 协议明写**事件不带 id**（`Docs/rpc-protocol-notes.md` 3.3），实测
  `message_end.message` 只有 content/role/timestamp 等字段——迟到事件收束
  不能按 id 去重，只能靠内容判定。
- `SessionState::load_messages` 被 session-state 规格钉死"重建后 phase 为
  Idle、队列清空"，tui-app 会话切换规格钉"切换重置流式与旧队列"——共享
  重建臂不能改语义，pi 侧运行态的保持只能在恢复入口叠加。
- GPUI 的滚动真相是 `MessageScrollerState`（`App.scroll` 是 TUI 专属），
  gpui 实体的重绘需要 `cx.notify()`——入口当前两者都够不着。
- 现有需求描述字符预算（恢复链 495/500）——新行为以 ADDED 单行为需求落
  规格，MODIFIED 只做增补与措辞修正（specs delta 已按此拆分）。

## Goals / Non-Goals

**Goals:**
- 恢复入口在宿主形态下自洽：注入即重绘、滚动贴底、pi 侧运行态保持、
  迟到事件不重复不窜改。
- 探活 probe 全字段落地（sessionFile/isStreaming/isCompacting/
  pendingMessageCount），宿主形态 `/export`、压缩排队、队列计数恢复可用。
- 切换链与 TUI/embed 既有行为零变化（除对齐 tui-app 已钉的"旧队列重置"）。

**Non-Goals:**
- 不做注入与事件的屏障同步/序列号协议（pi 不提供，见 D4 替代否决）。
- 不修"快照生成到注入之间已完成且事件已消费"的窄窗丢失（无 id 不可修，
  记 Risks；随后到达的权威事件可补回者已覆盖）。
- 不给 ratatui embed 形态开恢复入口（宿主恢复链的唯一消费方是 GPUI 形态）。
- 不回改 add-host-restore-entry 归档文档（历史记录，措辞修正落在本 change
  的规格与设计里）。

## Decisions

### D1 恢复入口签名 BREAKING：组件层收 `cx`，收尾在组件层完成

```rust
// gpui_agent/terminal.rs
pub fn restore_messages(&mut self, data: &serde_json::Value,
                        cx: &mut Context<Self>) {
    self.state.app.restore_messages(data);      // D2/D5：共享臂 + 入口叠加
    self.state.app.refresh_completion();        // 与 AsyncData 路径对齐
    self.sync_scroller(cx, true);               // 行数对账
    self.scroller.update(cx, |s, cx| s.scroll_to_end(cx)); // 贴底跟随
    cx.notify();                                // 注入即重绘
}
```

- **为什么必须收 cx**：重绘（`notify`）与 scroller 复位（`Entity::update`）
  都需要实体上下文；入口只收 `&mut self` 时 callee 两者都做不了。
- **为什么 scroll_to_end 无条件调**：`sync_scroller` 只在行数变化时
  `reset`（顺带进 Tail），行数相同则不动——"注入前后条目数相同"恰是
  规格场景钉的情形，必须显式贴底。
- **替代（否决）**：入口返回标志、宿主自行 notify——scroller 复位依旧做
  不了，且把组件收尾契约泄漏给宿主；宿主漏调即退回现状（正是本次缺陷）。
- App 层 `App::restore_messages(&mut self, data)` 签名不变（ratatui 无 cx
  概念，TUI 滚动 `App.scroll` 已在共享臂复位）。

### D2 pi 侧运行态保持 = 入口包装层叠加，共享臂语义不动

```rust
// app/mod.rs —— 恢复入口专属，切换链不走此路径
pub fn restore_messages(&mut self, data: &serde_json::Value) {
    let keep = PiRuntime { phase: self.state.phase,
                           compacting: self.state.compacting,
                           pending: self.state.pending_count };
    self.handle_async_data(AsyncKind::Messages, 0, data); // 语义=切换链
    self.state.phase = keep.phase;              // 快照不携带 →保持注入前
    self.state.compacting = keep.compacting;
    self.state.pending_count = keep.pending;    // pi 侧队列计数不被清
    self.user_tool_expanded.clear();            // 既有叠加，保持
}
```

- **为什么不在 load_messages 里保留**：切换链依赖"重建后 Idle/队列清空"
  （session-state 与 tui-app 双规格钉死）；同一臂两种相位语义只能在入口
  分叉——与既有 `user_tool_expanded.clear()` 叠加同层、同模式。
- **pending_count 归宿**：加在 `SessionState`（与 steering/follow_up 队列
  同居运行态）；`load_messages` 清零（切换正确），恢复入口回写（探活值
  存续）。`queue_update` 到达后以内容为准（内容非空 → 计数行让位，见 D3）。
- **替代（否决）**：恢复入口整体绕开 `handle_async_data` 自拼重建——复制
  语义、违背"同一实现路径"契约。

### D3 探活全字段落地的分层：状态机收运行态，App 收会话文件

- `SessionState::apply_get_state` 扩三字段：`isStreaming → phase`、
  `isCompacting → compacting`、`pendingMessageCount → pending_count`；
  沿用"字段缺失保留既有值"。TUI/embed 启动路径同调用，spawn 后探活必为
  false/false/0，行为零变化。
- `sessionFile` **不进状态机**（状态机无会话文件概念）：组件 `build` 里把
  probe 的 sessionFile 落到 `App::session_file`（与启动探活
  `StateApplied` 臂同源三行逻辑）。
- 计数显示：`view::queue_lines` 增分支——内容队列全空且 `pending_count>0`
  时渲染 `…N pending` 行；`queue_update`（内容非空）、`clear_queue` 回填、
  `load_messages` 三处使计数失效/清零，计数行随之消失。
- **替代（否决）**：宿主再注入一次 get_state（开第二入口）——
  add-host-restore-entry D1 已拒；探活本就随构造走，字段搬家即闭环。

### D4 迟到事件收束 = 内容等价判定 + turn_end 归属收窄（协议无 id）

事实前提：事件与消息均无稳定 id（见 Context），去重只能靠内容。

- **message_end 原地收束**：`on_message_end` 转出 blocks 后、`flush_inflight`
  前判定——若末条 assistant 的 **turn 标签等于本次 flush 将写入的标签**
  （归属：快照重建后 current_turn 与末条标签同源；正常流下末条必属上一
  turn、标签必不同）且 blocks 与 inflight **文本等价**（同类型序列、逐块
  文本全等；纯函数 `blocks_equivalent`，放 `session/transcript.rs` 无 TTY
  可测）→ 视为快照已含，丢弃不新增（同文错误通知同理不重复推）。等价
  判定的 ToolCall 比 id+name（结果由 toolResult 并入、天然不同，不参与）。
- **turn_end 归属收窄**：`correct_existing_from_message` 由"改写末条"改为
  四分支（实现期修正：原写 `inflight_appended` 分支在 turn_end 时刻恒为
  false——flush 出口必重置，不可达；改用新旗标 `msg_flushed`（load/
  turn_start/assistant message_start 清零、落盘置真）表达"本 epoch 是否
  落过盘"作为归属证据）：
  1. `msg_flushed`（本 epoch 已落盘——本 turn 的 message_end 已处理）
     → 原地权威回填（含空化改写——layout_cache 既有测试钉的语义）；
  2. 无落盘但 message 内容与末条 assistant 等价（该消息已在快照里）
     → 原地回填（幂等，不新增）；
  3. 无落盘且内容**非空且不等价** → **追加为新条目**（补回被注入窗口
     吞掉的消息），绝不改写末条；
  4. 内容为空 → no-op（空 turn 不产生噪音条目）。
- **替代（否决）**：注入后按"前 N 条事件忽略 message_end"计数屏障——事件
  与消息无稳定对应，计数错位即误吞正常消息。
- **替代（否决）**：存全量快照消息指纹集合按内容查重——实际时序中收束
  事件总落在尾部，末条等价判定已覆盖；指纹集合多存一份全量内容，收益为零。
- 规格对应：「恢复注入的迟到事件收束」四条分支各有场景钉住。

### D5 compact_queue 清在共享臂，两链同时对齐既有规格

- `AsyncKind::Messages` 臂加 `self.compact_queue.clear()`：与 `load_messages`
  的服务端队列清空同点。
- 切换链同步获得——这不是新行为，是 tui-app"任何改变当前会话的操作……
  旧队列状态被重置"既有规格的实现欠账，本次补上；恢复链经复用同一臂
  获得（规格 MODIFIED 已写"含本地压缩排队"）。
- **替代（否决）**：只在恢复入口清——切换链继续欠账，且两处清点必然漂移。

### D6 文档漂移修正随 artifacts 落地

- 本 change 的 proposal/design/tasks 一律用 `App` 现名，不沿用上一变更
  design 里的 `AppState` 旧名；上一变更归档文档不回改。
- 规格"已知缺口"句已在 MODIFIED 中重写为"快照不携带瞬时客户端态，注入
  只能回默认、无法还原注入前滚动/单卡展开选择"——与前半句"复位到默认"
  不再互相打架。

## Risks / Trade-offs

- [等价判定误判吞掉真新消息] → 判定保守（类型序列+逐块文本全等才算等价）；
  正常流回归矩阵（text/tool/steer/follow_up/空 turn fixture）全绿兜底。
- [turn_end 分支 3 在正常流误追加] → 正常流每个 turn_end 只发一次且必在
  本 turn `message_end` 后（`msg_flushed=true` 走分支 1 权威回填）；空内容走
  分支 4 no-op；单测矩阵钉正常流零新增条目。
- [签名 BREAKING 下游漂移] → 编译期即暴露（签名不匹配无法通过编译，无
  静默行为变化）；宿主 pin 跟进一行调用改动。
- [apply_get_state 扩字段影响 TUI/embed 启动] → spawn 后探活必为
  false/false/0，叠加"缺失保留既有值"，行为零变化。
- [计数行与 queue_update 竞态] → 显示优先级钉死：内容非空时计数行让位
  （spec「队列条可见」场景）。
- [快照-注入窗口内已消费消息的丢失] → 无 id、无屏障不可修（Non-Goal）；
  其后到达的权威事件由 D4 分支 3 补回，完全丢失记已知窄窗（与切换链同款）。
- [入口 notify 引发 render 自旋] → `sync_scroller` 仅入口调一次，渲染点
  仍传 `remeasure=false`（防自旋机制不变）。

## Migration Plan

1. 本仓落地（默认构建 + `--features gpui-support` 测试矩阵全绿）。
2. 下游 balabala-agent-gui 跟进：`restore_messages(&data)` →
   `restore_messages(&data, cx)`，pin 升级；其 R1 集成测试继续钉自愈语义。
3. 回滚：revert 本变更 commit 即回到归档态行为（无数据迁移、无状态格式
   变化）。

## Open Questions

（无——计数行格式 `…N pending`、D4 分支语义、签名形态均已在规格与上述
决策中钉死。）
