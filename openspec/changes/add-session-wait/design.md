# Design

## Context

`add-tool-bridge`（尚未归档）已建立：宿主起回环桥、`-e` 挂固定扩展、工具清单
经桥注入、执行路由到宿主 executor，结果以 `ToolExecResult{text, is_error}` 回传。
本变更在其上加一个"等待"维度，动机见 `proposal.md` - Why。

约束（决定方案形态的硬边界）：

- **pi 核心零改动**：不加 RPC 命令、不改命令表、不写 pi 的 session JSONL。
- **等待必须跨进程存活且不挡关闭**：阻塞式 executor 已被否掉（占住 run →
  `isIdle=false` → shutdown 需二次信号，强杀留悬空 toolCall）。
- **离线归上层业务**：本层只覆盖会话生命周期；会话文件消失则等待随之消失。
- **无并发 prompt** 由业务保证，但注入路径仍需在忙时可用（不报错、不丢失）。
- **GPUI 打字不经 `App::handle_key`**（`Route::ToEditor` 直接交内建编辑器），
  单点闸门挡不住它。

## Goals / Non-Goals

**Goals:**

- 等待状态：写得进、查得到、恢复得了、交付得掉，且全程不阻塞关闭。
- 交付是唯一出口，且不丢不重（崩溃可恢复）。
- 等待期间没有除交付外的任何新输入进入会话，两个 UI 各自挡住自己的通路。
- 既有行为零回归：不带等待标记的工具、未等待的会话，逐字节同现状。

**Non-Goals:**

- 不提供业务侧撤销等待的入口（`clear_wait` 暂不实现，见 proposal）。
- 不在离线期间替业务记忆"该推什么反馈"（业务自己的 ticket 表负责）。
- 不实现会话切换的主动拦截（`session窃走` 属后续工作；Q1=c 的全禁闸门
  已顺手挡住浮层与斜杠命令入口，见 D7）。
- 终端 TUI 不提供交付入口（无上层业务，只做只读禁入与说明，见 D6）。

## Decisions

### D1 等待的真相是伴生文件，不是内存、不是 transcript 推导

`<session>.wait.json` 与会话文件同目录同名（stem 相同），内容为
`{version, waitId, tool, toolCallId, payload, createdAt, status}`。
`status ∈ {waiting, delivering}`。写入用 temp + rename 原子替换。

- **为什么不是内存**：需要跨进程重启恢复（B 方案），且业务在会话启动后要轮询。
- **为什么不是从 transcript 推导**（"最后一条 toolResult 含等待标记"）：
  compaction 会改写投影、fork/分支导航会换 leaf、标记文本还要我们去解析 pi 的
  格式——三处语义都要重新论证；伴生文件是显式状态，一处定义。
- **为什么不是写进 pi 的 JSONL**：格式归 pi，且 RPC 没有写 entry 的命令；
  写它等于把本层状态耦合进别人的持久化格式。
- **为什么不是全局台账**：会话删除即状态消亡是需求本身（不留孤儿账），
  伴生文件天然满足；全局文件反而要额外的清理与并发写协调。
- **安全性已验证**：pi 的 `findMostRecentSession` / `list` 与本仓
  `sessions.rs` 列举删除都只认 `.jsonl`，伴生文件两边都看不见；
  删除会话走本仓 `delete_session_file()`，顺手删伴生文件即可。

### D2 等待标记走桥结果，由桥服务端在回结果前落盘

`ToolExecResult` 增 `wait: Option<WaitMarker{id, payload}>`（`None` = 现状）。
桥服务端处理 `call` 时看到标记 → 写伴生文件 → 才把结果回给 pi。

- **为什么不让业务调 `record()` API**：业务只需多设一个字段，且记录时机与
  结果交付天然同步，不会出现"结果已回、状态未记"的窗口；语义仍是业务给的
  （标记内容由业务的 executor 决定），本层只负责落盘。
- **为什么 `bridge.ts` 与 pi 零改动**：标记只在宿主侧消费，不回传 pi；
  pi 只看到普通 `content + isError`。
- **时序红利**：桥先写文件 → pi 才 emit `tool_execution_end` → UI 在该事件上
  重读必然读到新状态（见 D3），无需任何通知。

### D3 状态同步 = 四个确定点重读文件，零新通道

`App.wait` 是文件的缓存视图，只在四处求值：① 启动探活拿到 `sessionFile` 后；
② 收到 `tool_execution_end` 时；③ 会话切换（`sessionFile` 变化）后；
④ 交付完成后。

- **为什么不用通知通道**：`test_msgbox` 那次为跨线程弹框搭了 std→tokio→前台
  的泵；等待标记的写入者（桥线程）与消费者（UI 线程）之间已有天然的事件序
  （D2），再加一条通道只增加竞态面。
- **为什么不是每帧轮询**：文件读虽便宜，但四个点已覆盖全部状态转移，
  轮询是冗余。

### D4 交付单出口 + write-ahead 幂等

`deliver(wait_id, 正文)`：校验当前会话处于该等待 → 写 `status: delivering`
→ 注入 `[反馈 <wait_id>] 正文`（`streamingBehavior: "followUp"`）→ 清文件 →
返回 disposition。重启遇 `delivering`：查 transcript 是否已含 `[反馈 <id>]`，
有则直接清，无则重注。

- **为什么消息前缀由我们拼**：幂等检查需要一个本层可识别的键；业务正文原样
  保留在前缀之后，模型看到的是一条完整反馈。
- **为什么先写 `delivering` 再注入**：先清后注会丢反馈（业务查不到等待、
  卡在 pending），先注后清会重复注入（模型跑两遍 ReAct）。write-ahead 把
  坏结果收敛到"可检测 + 可重放"。
- **`followUp` 的作用**：idle 时该字段被忽略、照常启动 run；万一业务假设被
  破（会话正在跑），消息排队等当前轮结束再投，不报错不丢失。

### D5 输入闸门两层，白名单 = 滚动 + 退出/中止

- **共享层**：`handle_key` 在 `key_intent()` 之后单点拦截——白名单
  `Quit` / `ExitIfEmpty` / `Abort` / `ScrollPage` / `ScrollHalfPage` /
  `JumpPrompt` / `ScrollTop` / `ScrollBottom`，其余吞掉并给黄条。宿主
  `inject_text` 是逐字符转 `Key` 事件，自动落进同一闸门，无旁路；
  `Wheel` / `Click` 指针事件不走 `handle_key`，滚动与选区照常。
- **GPUI 层**：`route_keystroke` 加 `wait_active` 参数（纯函数、补单测），
  `ToEditor` 且等待中 → `stop_propagation` 吞掉；`ToScroller` 放行；
  `ToApp` 放行（共享层闸门接住）。
- **为什么必须两层**：GPUI 打字走 `ToEditor` 直达内建编辑器，不经共享层；
  只挡共享层等于没挡。
- **为什么白名单不含 Esc**：`DoubleEscapeAction` 只有 `tree/fork/none`
  （无 quit），Esc 的全部作用是开会话树/分支入口——正是等待期要拦的
  `session 窃走`；退出只靠 `ctrl+c` 双击与空输入 `ctrl+d`，两者都在白名单。
- **闸门位置在 overlay 之前**：否则浮层会先吃掉按键；等待置位时同步关闭
  已开浮层与补全（避免键被浮层吞掉造成卡死），并 blur 输入框。

### D6 装配边界：机制在 lib，交付只在有业务的形态

| 形态 | 状态读取 | 闸门 | 交付入口 |
|---|---|---|---|
| 终端 TUI | ①③（启动/切换） | 共享层 | **无**（只读禁入 + 说明） |
| `pi-shell-gpui` 窗口 | ①②③④ | 共享层 + GPUI 层 | 窗口内直调 lib 函数 |
| 嵌入 `EmbeddedApp` | ①②③④ | 共享层 + GPUI 层 | `EmbeddedApp::deliver()` |

- 终端 TUI 没有桥（D8 边界）也就进不了新等待，只可能**打开一个已在等待的
  会话**；它没有上层业务可调用交付，故只禁入并说明——用户关掉即可，业务
  从有交付能力的形态处理。这是接受的取舍（Q2 已确认）。
- 交付是同一个 lib 函数，两个形态各包一层薄封装；`test_wait` 的"点掉"
  走的就是它，测试覆盖生产路径而非旁路。

### D7 `wait ⊥ Phase`：旁挂状态，不进 session-state 归约

`App.wait` 与 `session_file` 同级——它由文件派生，不是 RPC 事件归约物，
故 `session-state` 规格与 `SessionState` 不动（守住"app 层不做状态归约"的
分层）。状态行按 `Phase` 优先显示：流式时仍 `● streaming`，空闲且等待时
`◐ waiting <id>`，等待不掩盖相位区分。

- 会话切换时对**当前**会话重新求值：切走即当前视图为非等待（原会话文件
  原封不动，切回即恢复），与"切走 = 离线"的口径一致。
- Q1=c 的全禁闸门已挡住浮层与斜杠命令里的会话切换入口，`session 窃走`
  的主动拦截留作后续（proposal Non-Goals）。

### D8 测试工具 `test_wait` 与既有 `test_msgbox` 并存

`test_wait`：executor 立即返回带标记（**非阻塞**）→ 写文件 → 弹消息框 →
点掉走真实 deliver → 模型续跑。`test_msgbox`（阻塞式）保留，两者覆盖两种
executor 形态。窗口启动读到等待文件且该等待由 `test_wait` 产生时自动弹框，
使"关窗 → 重开 → 点掉 → 注入"可手工走通离线恢复路径。

- **模态优先级**：消息框分支在等待闸门之前，等待中的 Enter/Esc 先关消息框
  （触发交付），不被闸门吞掉。

## Risks / Trade-offs

- **交付与清账之间进程被杀** → write-ahead `delivering` + transcript 查重
  （D4），最坏是重启后重放一次注入，不丢不重。
- **伴生文件被外部删除或损坏** → 读失败按"未处于等待"降级并记日志，
  会话照常可用；业务侧的 pending 对账可发现异常。
- **桥写文件失败** → 该次等待不生效（退化为普通工具结果），记日志；
  业务查询不到等待时按其异常报错路径处理。
- **Q1=c 连带封锁只读操作**（`ctrl+t`/`ctrl+o` 折叠、`ctrl+x` 复制）→
  已确认接受；鼠标选中与滚动条拖拽按"浏览"保留。
- **依赖尚未归档的 `add-tool-bridge`** → 实施前先归档该变更，或串行执行，
  避免两变更同时改 `ToolExecResult`。
- **业务假设"无并发 prompt"被破** → 闸门与 `followUp` 双保险：UI 侧拦输入，
  注入侧排队，均不报错。

## Migration Plan

无数据迁移。`wait: None` 时行为与现状逐字节一致，既有测试全绿即回归门。
回滚 = 撤代码；残留的伴生文件在无本能力时不可见（两边只认 `.jsonl`）、
无害。

## Open Questions

- 等待标识在状态行的截断长度（单行约束下超长 ticket id 如何显示）——不影响
  规格与任务拆分，实施时按现有状态行截断策略对齐即可。
- 嵌入形态是否需要"等待状态变化"的主动事件推送（当前规格为业务轮询）——
  后续若需要是在查询能力上的追加，不改变现有行为。
