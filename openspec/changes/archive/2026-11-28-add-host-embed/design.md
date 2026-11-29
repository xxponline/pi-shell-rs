# Design

## Context

- 现有组件入口 `GPUIAgentTerminal::new(session, window, cx)` 按值接管
  `RpcSession`：内部 `take_events()` 取走主订阅、注册 `on_app_quit` 关闭会话。
  独立窗口 `window::run()` 依赖这条语义（关窗即回收 pi）。
- `RpcSession` 字段私有：`actor`（路由 actor 引用）、`client`（命令/探活）、
  `events`（主订阅，`take` 二次 panic）、`probe`（探活快照，已 pub）。
- 宿主架构（balabala-agent-gui，本变更的唯一消费方）：服务侧持有会话、
  UI 组件是可销毁可重连的视图；组件与会话是**跨生命周期多对一**（先断开后
  重连，重连靠 `get_state`+`get_messages` 恢复链补历史）。控制面走宿主
  envelope 总线（attach 地址登记、1:1 配对表），数据面 kameo 直连——
  本变更只负责把"数据面直连"的组件侧入口开出来。
- 约束（沿用本仓既定方针）：`gpui-support` 特性门控、默认构建零依赖零行为；
  对共享代码仅加法演进；gpui-kit 钉 `=0.9.0` 与宿主配对。

## Goals / Non-Goals

**Goals:**
- 宿主形态构造入口：全 Clone 载荷、组件自订阅、不接管会话生死。
- `RpcSession` 路由 actor 引用的只读访问。
- 同步存活观察口（三态徽章推导用）。
- 两条构造路径共享组件体，渲染/输入/归约行为一致。

**Non-Goals:**
- 不动 `new()` 的按值接管语义与独立窗口入口。
- 不做宿主侧的 attach 配对、恢复链、1:1 执法（宿主仓的 change）。
- 不改事件协议与 `RpcActor` 路由行为；不引入新依赖。
- 不做组件"重连时自动跑恢复链"——恢复链由宿主在重连时驱动（宿主已有该链
  的语义），组件只提供状态整体重放的入口复用（`load_messages` 已存在）。

## Decisions

### D1 宿主形态入口的载荷 = 三件 Clone 值，不是会话句柄

```rust
// 形状示意（非最终签名）：
GPUIAgentTerminal::from_parts(
    actor: ActorRef<RpcActor>,    // 路由 actor（自订阅 Subscribe 用）
    commander: CommandSender,      // 命令句柄（廉价 Clone，既有的）
    probe: serde_json::Value,      // 探活快照（注入初始状态）
    window, cx,
)
```

- **为什么不是收 `&RpcSession` 或拆字段**：宿主的服务侧要继续持有
  `RpcSession`（进程生死、shutdown、观察口都在其上）；组件只需要"能订阅、
  能发命令、有探活数据"三件事，全是可 Clone 的值——载荷过宿主 envelope
  回执时是普通 `Typed(Arc)`，无一次性 take 语义、可重发。
- **替代（否决）**：收 `Arc<RpcSession>`——把会话句柄塞进组件，宿主形态
  的"不接管生死"变成靠约定不调 `shutdown`，脆弱且与 `Drop` 冲突。
- **主订阅 Receiver 不进载荷（实测补钉）**：`std::sync::mpsc::Receiver`
  不是 `Sync`（编译器验证），过不了 envelope 的 `Typed(Arc)`；且 move-only
  与"可重发回执"相怗。它的归宿见 D6。

### D2 组件自订阅 = 构造内两阶段（先建实体，再异步起泵）

- `from_parts` 内部 `actor.tell(Subscribe { tx })` 取得新订阅接收端，随后
  起归约泵——与 `new()` 起泵的代码**同一段**（差异仅在接收端来源：
  `take_events()` vs 自订阅）。
- 订阅是 kameo async tell：在构造上下文内以阻塞方式完成（tell 只是入队，
  不等回复），或拆为"构造返回实体 → 首帧前完成订阅"。取舍记入 tasks 的
  实现注记；关键是**订阅先于首个渲染帧生效**，避免首帧丢事件。
- **替代（否决）**：宿主先订阅再把接收端递进来——接收端是 move-only，
  过 envelope 又回到一次性 take 的老路，且订阅时机离开组件、时序责任分裂。

### D3 存活观察口 = `RpcSession` 上的三个原子位

- `process_alive`（泵线程维护）、`saw_event`（泵线程首见会话事件置位）、
  `closed`（`Closed` 转发/通道断开置位，与组件 `TerminalState::closed`
  同源但独立暴露）。
- 同步 `fn liveness(&self) -> Liveness`（纯读原子，任意线程可调）。
- **为什么不用订阅**：宿主服务侧是同步 `&mut self` dispatch，订阅是 async
  kameo tell，还得自己归约事件流——观察口把"推导三态"压缩成三个位读，
  服务侧零事件流接入（数据面归组件，见 proposal 的分域决策）。
- **替代（否决）**：宿主自持一份事件订阅——能用，但服务侧要起异步消费 +
  归约，仅为徽章付出过重；且与"服务不在数据路径上"的分域决策相悖。

### D4 退出语义的分叉是规格的一部分

- `new()`：`on_app_quit` → `session.shutdown()`（独立窗口：关窗即退）。
- `from_parts()`：不注册关闭钩子；宿主的服务生命周期负责回收。
- 两形态共享组件体，退出钩子作为构造路径的差异点实现，不进渲染/归约层。
- **结构体字段随之改形（design 修正补充）**：`GPUIAgentTerminal` 现有
  `session: RpcSession` 与 `_quit: Subscription` 两个字段只属于接管形态——
  `from_parts` 形态两者皆无。改为 `Option<RpcSession>` / `Option<Subscription>`
  （或构造路径差异字段置 `None`），`new()` 置 `Some`；渲染/归约层不感知
  字段形，仅退出路径读它。实现任务见 tasks 2.6。

### D5 探活快照注入与 `new()` 同源

- `new()` 已有 `state.app.apply_get_state(&session.probe)`；`from_parts`
  直接复用同一调用，仅数据来源从会话字段变为入参。字段缺失按空值——
  与既有 `apply_get_state` 的容错一致，不新增分支。

### D6 宿主形态下主订阅的归宿 = 显式废弃（防无界积压）

- **问题（源码核实）**：`RpcSession::spawn` 建立的主订阅
  （`events: Some(primary_rx)`）在宿主形态无人消费——组件走自订阅新道，
  服务侧"不在数据路径上"；扇出 `retain` 只在 send 失败时剔除，而活着
  但永不被读的 Receiver 会让 `std::sync::mpsc` 无界缓冲**永久积压**
  每条事件（长会话内存增长）。`new()` 形态靠 `take_events()` 消费，
  无此问题。
- **选定**：宿主形态构造流程中**显式废弃主订阅**——`from_parts` 调用前
  宿主对会话做 `take_events()` 并 drop 接收端（或 `RpcSession` 提供
  `discard_events(&mut self)` 便捷方法 = take + drop）；Receiver 一死，
  扇出下次 send 即失败、死订阅方被自动剔除，积压归零。
  废弃动作归宿主流程（会话在宿主手里），组件侧不感知。
- **时序**：废弃应紧挨 `from_parts` 之前——废弃→自订阅之间的事件丢失
  与 D2 首帧丢失窗口同性质，宿主恢复链兑底（首挂探活-attach 时序极短）。
- **替代（否决）**：主订阅 Receiver 递进组件——`Receiver` 非 `Sync`
  过不了 envelope（D1 实测），且退回 move-only 一次性 take 老路。
- **替代 2（否决）**：宿主长期保留主订阅、定期排空——服务侧重新上
  数据路径，与"服务不在数据面"的分域决策相悖，且排空时机难约束。
- **风险**：宿主忘记废弃 → 回到积压。缓解：spec 场景钉行为 +
  `liveness` 文档注明废弃时机；tasks 2.5 验证废弃后无积压。

## Risks / Trade-offs

- [自订阅时机若晚于首帧，构造与首帧间事件丢失] → 订阅在构造内完成并先于
  泵启动；宿主侧本有恢复链兜底（重连场景），首挂场景探活-attach 时序极短。
- [两形态共享体，退出钩子差异引发回归] → 独立窗口路径的既有测试原样保留，
  新增宿主形态测试钉"销毁不关进程"；两形态渲染一致性用同一组渲染测试跑两遍。
- [宿主忘记废弃主订阅 → 无界积压] → D6：spec 场景 + tasks 2.5 验证；
  废弃动作收在宿主构造流程单点，不散落。
- [`liveness` 三态与组件内部 `closed` 出现双源] → 两者的 `closed` 同源于
  同一 `ClientEvent::Closed` 转发点（泵线程置位），文档注明观测等价性；
  组件内标志只管渲染断开态，宿主位只管徽章，职责不交叉。
- [宿主 pin 落后造成接口漂移] → 本变更归档发版后宿主再 pin 跟进
  （宿主 change 的前置，见 proposal Impact）。

## Migration Plan

无数据迁移、无破坏性变更：新入口是加法；宿主在两个上游 change
（本变更 + add-output-area-selection）归档发版后统一 pin 跟进，
再开宿主仓的直嵌 change。回滚 = 宿主 pin 退回旧 rev，上游无状态残留。

## Open Questions

- `from_parts` 的自订阅在构造内阻塞完成 vs 返回实体后首帧前完成——
  两者对规格无差异（都满足"订阅先于渲染生效"），实现期按 gpui 测试
  可测性取舍即可，不需前置定死。
- `discard_events` 是 `RpcSession` 新增便捷方法还是文档约定宿主直接
  `take_events()`+drop——两者行为等价，实现期看哪个让宿主流程更难
  用错（倾向新增方法，语义显式）。
