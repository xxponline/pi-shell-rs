# Design

## Context

三处约束共同塑造本设计（动机见 proposal.md）：

1. **一个状态机，三种宿主**：`App` 是唯一状态机，但被三种驱动方式持有——
   终端 TUI 走 `event_loop`、GPUI 窗口由 `TerminalState` 直接持有（0 处
   `event_loop`）、`EmbeddedApp` 走 `UiEvent` 通道 + 独立线程。后两者各自
   手上有 `commander`、`session_handle`、`ui_tx` 三样原料，但**不共享实例**。
2. **隔离已成立**：`gpui_agent` 由默认关闭的 `gpui-support` 特性门控，
   `app/` 对其零引用、`embed.rs` 零处提及 gpui——本设计不得打破。
3. **既有可复用件**：切换链 `spawn_session_chain`（首跳 → `get_state` →
   `get_messages`）、闸门纯函数 `wait_gate_allows`、列表 `list_current_sessions`、
   请求/应答范式 `UiEvent::Deliver{reply}` 均已存在。

## Goals / Non-Goals

**Goals:**

- 一份实现同时服务 embed 宿主与 GPUI DebugView，不出现平行副本。
- `switch_session` / `new_session` 返回 `true` 之后，`session_id()` 立即可信。
- 事件循环/渲染线程在任何宿主调用路径上都不被阻塞。
- Debug 全量留在外围，embed 模式零触达。

**Non-Goals:**

- 不改 pi 核心、不新增 RPC 命令、不动 session 归约。
- 不改终端 TUI 的人机路径（`/resume` `/new` 行为不变）。
- 不做通用调试 UI 框架——注册表只有按钮/输入框/输出框三种控件。
- 不做全局（跨工作目录）会话列表；需要时以加法参数扩展。

## Decisions

### D1 · 共享句柄 `HostApi`（而非 `EmbeddedApp` 方法或 `App` 方法）

```rust
// src/app/host_api.rs（新文件）
pub struct HostApi {
    commander: CommandSender,                          // 直连 RPC
    session_handle: Arc<RwLock<Option<PathBuf>>>,      // 与 App/桥共享的真相
    ui_tx: Sender<UiEvent>,                            // 单向入队（apply、锁）
}
```

- **为什么不是 `EmbeddedApp` 的方法**：GPUI 手里没有 `EmbeddedApp`（它在另
  一个线程里），DebugView 会无从调用，只能复制一份逻辑。
- **为什么不是 `App` 的方法**：`App` 不持有 `commander`/`report_tx`（全是方
  法参数，`event_loop` 作用域内），且 embed 线程根本拿不到 `App` 实例。
- **原料比对**：`EmbeddedApp` 与 `GPUIAgentTerminal` 都持有这三样，抽成句柄
  后两边同源。`CommandSender` 是 `#[derive(Clone)]` 的通道 sender，`&self`
  发送，天然线程安全。

### D2 · 直连 RPC，而非 `UiEvent{reply}` 回执

`switch_session` = 三连 RPC（`switch_session` → `get_state` → `get_messages`），
由**调用方线程**直接发；两跳 apply 以 `UiEvent::AsyncData{StateApplied|Messages}`
**单向入队**，事件循环只消费、永不等待。

- **否决的方案**：`UiEvent::SwitchSession{id, reply}` + `App` 存回执槽。
  事件循环若在处理器内等待链完成，链的结果又要经同一循环回来 → 死锁；要绕开
  就得引入额外的完成通道。代价是 3~4 个新事件变体 + `App` 新字段 + 专门的
  死锁规避设计。
- **直连的收益**：事件循环天然不阻塞；`EmbeddedApp` 只需 +1 字段
  （`commander` 克隆，`spawn` 里本来就有这一行）；新 `UiEvent` 变体只剩
  `SetInputLocked` 一个。
- **与既有切换链的关系**：apply 走的是 `AsyncKind::StateApplied` / `Messages`
  同一条路，`note_session_file`、`load_messages`、输入历史重建全部复用。

### D3 · 严格完成语义 = 有界自旋等 `session_handle`

三连 RPC 全部成功后，自旋等待共享 `session_handle` 变为目标会话路径，期限
**500ms**；达成 → `(true, "")`，超时 → `(false, "本地同步超时")`。

- **为什么等**：apply 是入队而非内联执行，返回瞬间 `session_id()` 可能仍读到
  旧值。业务方拿到 `true` 却查到旧 id，是会咬人的坑。
- **为什么有界**：无界等待等于把死锁换个位置；500ms 远大于一次事件循环迭代
  （毫秒级），超时即失败可让业务重试。
- **否决的方案**：不等待（"apply 已入队"即算成功）——省一个自旋，但把一致性
  责任推给每个调用方。

### D4 · 输入闸门合流

```rust
// App::handle_key 中
if (self.wait.is_some() || self.input_locked) && !Self::wait_gate_allows(intent, self.editor.is_empty()) { … }
```

- **白名单逐字复用 `wait_gate_allows`**（滚动 + 退出/中止；`ExitIfEmpty` 仅
  输入为空时放行），不复制不 fork——两套白名单必然漂移。
- **规格归属**：等待闸门的既有需求（`tui-app`）描述为真、不改；**接管的契约
  归 `host-session-api`**，触发源不同、白名单同源。避免为一个新触发源去改写
  一个仍然正确的既有需求。
- **占位符** `由业务接管中…`，与等待的 `等待反馈中…` 区分，业务方一眼能判断
  当前是"等外部反馈"还是"人已被请出"。
- **锁定解除**：业务显式 `unlock_input()`；没有自动解除条件——何时恢复人机
  交互只有业务方知道，本层不猜。

### D5 · `session_id` 由文件名派生

`session_file` 文件名 `ts_id.jsonl` 取第 2 段。pi 侧 `session-manager.ts:1092`
用同一变量同时构造文件名与 `header.id`，故二者同源。

- **否决**：RPC `sessionId`（多一次异步往返，且 `session_id()` 承诺零命令）、
  读 `header.id`（要读文件，且文件可能尚未写完）。
- **已接受的风险面**：文件被外部工具改名会导致派生值漂移——`/export` 早已
  依赖同一假设，不是本变更引入的新风险。

### D6 · `list_session` 用 cwd 作用域

复用 `list_current_sessions()`（项目模式按 cwd 过滤），与 `/resume` 选择器同
口径。

- **理由**：人看到的与业务看到的必须一致，否则"业务能切到人看不见的会话"
  是隐患；DebugView 验证的也才是人机同一条路径。
- **扩展位**：将来需要全局时给 `list_session` 加 scope 参数，是加法、不改签名。

### D7 · `SessionItem` 增加 `id` 字段

在 `parse_session_file` 内由文件名派生，零额外 I/O。

- **否决**：独立业务视图结构（多一层转换，且会丢掉 `path`——诊断与日志需要）。
- **标注 BREAKING**：`SessionItem` 是公开结构体，新增公开字段使外部构造点失效；
  仓内唯一构造点就是 `parse_session_file`。

### D8 · Debug 外围化与异步回填

```
src/gpui_agent/debug/
  ├─ subsystem.rs   DebugSubsystem::register(DebugItem)   // Button/Input/Output
  └─ view.rs        DebugView（状态行右端按钮打开）
```

- **注册表只有三类控件**：按钮（标签 + 动作）、输入框（可编辑值）、输出框
  （只读，动作回填）。后续挂别的调试信息（桥状态、等待状态）只需 `register`。
- **阻塞动作异步**：`switch_session`/`new_session` 起线程执行，输出框先显示
  进行中，完成后回填——渲染线程永不阻塞。
- **入口位置**：状态行右端是现成的"非内容区"（notice 右槽所在），新增按钮
  不挤占消息区或输入区。

## Risks / Trade-offs

- **[业务线程与事件循环并发发命令]** → `CommandSender` 按 id 多路复用，传输
  层安全；语义竞态（人同时敲回车）由 `lock_input()` 先锁后切的调用约定化解。
- **[500ms 在慢机器上误判]** → 超时返回 `(false, "本地同步超时")` 而非假成功，
  业务可重试；阈值是常量，需要时可调。
- **[文件名派生与 `header.id` 漂移]** → 与 `/export` 同一假设，风险面未扩大。
- **[注册表被长成通用 UI 框架]** → 明确只有三类控件、只服务调试台；出现通用
  需求时另立能力，不往这里塞。
- **[`SessionItem` 加字段的 BREAKING]** → 仓内构造点唯一，改动即全；外部若有
  构造点会在编译期暴露。

## Migration Plan

纯加法变更，无数据与协议迁移。回滚 = revert 提交；`SessionItem` 字段回退同
样由编译期兜底。分组落地顺序见 tasks.md（纯逻辑与单测先行 → embed 通路 →
Debug → 文档）。

## Open Questions

无。阻塞类动作的异步性、闸门白名单、作用域、id 派生源、占位符文案均已在
探索阶段确认。
