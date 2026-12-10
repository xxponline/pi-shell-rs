# Design

## Context

见 proposal.md 的 Why。本仓侧的既成事实（逐条可在代码核对）：

- **观察口架构**：`Liveness` 三原子位由事件泵线程维护（`pump_events`：首见输出置
  `saw_event`、`Closed`/通道断置 `closed`、泵退清 `process_alive`），任意线程同步
  读、零订阅；宿主侧有源码级红线（agent-service 禁 `.subscribe(`）——活动信号
  必须走同一条"纯读观察口"的路。
- **事件流里已有忙闲真相**：共享 transcript 按 wire 事件翻相位
  （`agent_start`/`agent_settled`、`turn_start`/`turn_end`、
  `compaction_start`/`compaction_end`），组件状态行的 `● streaming` / `○ idle`
  即其渲染；pi 侧 `isStreaming ⇔ _isAgentRunActive`、
  `isIdle ⇔ !isStreaming && !isCompacting`（`Docs/graceful-quit.md` §2.4）。
  但 transcript 相位住在组件里——组件可未挂载、可销毁，观察口必须与**会话**同寿命。
- **探活先于泵**：`RpcSession::spawn` 先 `get_state` 握手（拿到 `probe`）再建
  actor/订阅/泵——种子数据在观察口创建时已在手。
- **退出意图现状**：`should_quit` → `window.remove_window()` 位于 `build()`，
  被接管形态 `new()` 与宿主形态 `from_parts()` 共享；接管形态"关窗即退"是
  「独立窗口运行形态」规格，宿主形态没有对应规格——缺口即此。
  退出意图的产生在共享层（`/quit`、双击 ctrl+c、空输入 ctrl+d），键位语义不动。

## Goals / Non-Goals

**Goals:**

- 活动位：事件驱动、与探活判据同真值、与会话同寿命、零订阅——宿主轮询拍
  （50ms 级）读之即得毫秒级新鲜度。
- 退出意图：宿主形态下组件不再触碰宿主窗口，意图可观察、无副作用兜底；
  接管形态逐字不变。

**Non-Goals:**

- 不做宿主侧徽章渲染、`/quit` 关会话接线（嵌入方仓库的 change）。
- 不提供活动时间戳/渐隐动画数据（只有位；需要时加法扩展）。
- 不改共享层退出语义（`should_quit` 置位、输入清空、双击窗口判定原样）。
- 不触碰依赖形态（rev 钉版按现行策略归 milestone）。
- 不用活动位表达独立 bash 执行态的代理信号（架构不可得，见 D2）。

## Decisions

**D1 活动位独立成句柄，不并入 `Liveness`。**
新建与 `Liveness` 同构的 `Activity` 句柄（AtomicBool + Acquire/Release 读写，
Clone + Send + Sync），挂在会话句柄上、泵线程持有写端。
理由：`Liveness` 的契约是"各位单调只置不回"，`derive()` 三态推导依赖该不变量；
活动位天然翻转，塞进去会破坏文档承诺与推导前提。备选"给 `Liveness` 加第四位"
因此否决；两次原子读的成本可忽略。

**D2 翻转事件集以 pi 的 `isStreaming` 语义为唯一对齐目标。**
置忙：`agent_start`、`turn_start`、`compaction_start`；置闲：`agent_settled`、
`compaction_end`。**不用 `turn_end` 置闲**——run 未 settled 前仍为忙，提前翻闲
会与 `get_state` 判据打架（关闭判决读的是 `isStreaming`，两源必须同真值）。
种子：`probe.isStreaming || probe.isCompacting` → 忙，否则闲（新会话默认闲，
与"等待用户输入"一致）。队列 pending 但 run 未活跃 = 闲，与 pi `isIdle` 同口径。
独立 bash 执行不纳入：pi 的 `isIdle` 在 bash 期间为真，且其结束信号是 id
命中的 `response{command:"bash"}`——直回调用方、不经事件泵（`src/rpc/client.rs`），
泵侧架构上得不到“结束”。压缩重试已核对 pi 源码（`_runAutoCompaction`）：
`compaction_end{willRetry}` 后控制器在 finally 清、下一轮重新 `compaction_start`，
与「end 置闲 / start 置忙」同序，无需 `willRetry` 分支。

**D3 翻转位点在事件泵内、转发之前。**
`pump_events` 收到 `ClientEvent::Event(json)` 时按 `type` 字段翻位，与
`mark_saw_event` 同处、同样先翻转后 `tell`——满足规格"翻转先于事件转发"，
订阅方收到事件时观察口已一致。备选"在 actor 扇出层翻"否决：多一跳且扇出层
不持观察口。种子在 `RpcSession::spawn` 探活后创建句柄时归约，泵线程随后接手机。

**D4 退出意图用 gpui 实体事件回抛。**
组件定义 `Event::QuitIntent`（`EventEmitter`），宿主形态拦截器在
`should_quit` 置位处 `cx.emit`；接管形态同位保持 `window.remove_window()`。
形态判别用 `build()` 既有的单一真值（`session: Option<RpcSession>`：接管
`Some` / 宿主 `None`，与"宿主形态不注册退出钩子"同源），构造时捕获成 bool
进闭包。
判定按**边沿**而非电平：拦截器在 `handle_keystroke` 前记 `was = should_quit`，
之后仅当 `should_quit && !was` 才执行形态分支。理由：共享层退出标志只置不清
（全仓无复位点），TUI 是边沿消费者（`while !should_quit` 读一次即退出），
gpui 拦截器是「每个语义键读一次」的复用消费者——直读电平会让已置位的标志在
后续任何 `ToApp` 键（Enter / Esc / ctrl+c / tab）上重复产生意图，而接管形态
的 `remove_window()` 也会被重复调用（幂等掩盖了问题）。
不复位标志：宿主形态的「消费后清除」留作未来扩展——若宿主改为可取消的确认框，
需在发出意图后清 `should_quit` 以重新武装；当前宿主语义为「只监听、收到即退」，
无此需要（届时改动点仅此一处，不波及共享层）。
`cx.emit` 经 `pending_effects` 在帧末派发（gpui `Context::emit` →
`flush_effects`），回调期不持有实体借用，故在 `entity.update` 内 emit 不会与
宿主读取本实体冲突。备选：
- 构造入参回调（`on_quit_intent: Box<Fn…>`）——要改 `from_parts` 签名面，
  且回调时机/窗口参数合同更重，否决；
- 宿主轮询标志——多一个轮询面且延迟一拍，否决；
- 复用内部 `ui_tx` 回报通道——那是组件自用的状态回流，不对宿主承诺，否决。
宿主消费方式（observe 实体、接优雅关闭链）由嵌入方规格定义，本仓只保证
"可观察、先于副作用"。

**D5 加法纪律。**
本 change 零修改既有导出：接管形态行为逐字不变（既有测试不动须全绿），
`Liveness` 与存活推导不动，共享层退出语义不动——不进「共享代码仅加法演进」
的成文宿主面修订例外。

## Risks / Trade-offs

- [活动位与 `get_state` 判据漂移（两源真值不一致 → 徽章与关闭判决矛盾）]
  → D2 以 `isStreaming` 语义为唯一对齐目标；任务含双源一致性测试（fake-pi
  脚本交替发事件与 `get_state`，断言同真值——比对须以「订阅端收到事件」为
  同步点，响应不经事件泵、可能先到）；另含与组件相位（`transcript.phase ||
  compacting`）的行为级交叉校验，防未来新增相位事件只改一处。
- [泵退出时顺手清位（「关了就归闲」的直觉）→ 静默抹掉「执行中被中断」信号]
  → 禁止：已关闭时忙位 MUST 保留关闭前状态（spec 场景「会话关闭后忙位保留关闭前
  状态」）；三态优先由宿主推导，不靠库复位。
- [pi 协议新增执行态事件未覆盖 → 位停留旧值] → 事件集覆盖 run/turn/压缩三类
  执行面，任务含对 `Docs/rpc-protocol-notes.md` 的协议核对；后续新事件按同
  语义补位是加法。
- [宿主不消费退出意图] → 规格场景 3 钉住无副作用（不 panic/不关会话/不动窗口）；
  最坏结果是会话不退，用户仍可用既有关闭按钮。
- [`should_quit` 置位后输入区已清空但意图被忽略 → 用户以为退了] → 共享层清空
  是既有语义（不动），宿主侧接线后即闭环；本仓规格以"意图可观察"为界。

## Migration Plan

纯加法，无迁移、无回滚负担：新观察口与新事件不被任何人消费时系统行为与
今日完全一致。宿主接线在嵌入方仓库独立落地；依赖形态按现行策略（milestone
钉版）另行处理。

## Open Questions

（无——宿主意图的消费语义归宿主规格，不在本仓可知范围，已列 Non-Goal。）
