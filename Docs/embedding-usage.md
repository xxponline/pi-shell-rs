# 受支持嵌入用法（Embedding Contract）

> 本页是本项目作为**被嵌入依赖**时的唯一接口定义处。本项目是上级依赖：接口集合、
> 装配顺序、阻塞责任全部由本页与 `openspec/specs/` 成文规定。本页不依赖任何
> 调用方的现状用法——未列入本页的公开项不承诺稳定。

## 1. 形态分级

| 形态 | 地位 | 由谁验证 | 承诺面 |
|---|---|---|---|
| GPUI 宿主组件（`gpui_agent::terminal`） | **一等** | 依赖方形态集成测试 + 独立窗口自证 | 随需求演进 |
| 宿主控制面（`app::host_api::HostApi`） | **一等** | 调试台逐项入口 + 控制面单测 | 随需求演进 |
| 独立终端 TUI（`main`） | 基线 | 渲染观测口 + PTY 手验 | 只修缺陷，不加产品特性 |
| ANSI 渲染观测口（`app::embed` / `virtual_terminal`） | 资产 | 3 条 live 测试 | 门面冻结，不加新方法 |
| GPUI 独立窗口（`pi-shell-gpui`） | 夹具 | 人眼 + 调试台 | 已完成能力冻结为现状 |

## 2. 回流注入点：后台事件如何进入前台

`GPUIAgentTerminal` 的两条构造路径各有 `*_with_sink` 变体，`SinkMode` 决定唤醒方式：

```rust
use pi_shell_rs::gpui_agent::terminal::{GPUIAgentTerminal, SinkMode};

// 自动唤醒（默认；生产码路）
let term = GPUIAgentTerminal::new(session, window, cx);
let term = GPUIAgentTerminal::from_parts(actor, commander, probe, window, cx);

// 显式推进（确定性测试、无界面宿主）
let term = GPUIAgentTerminal::new_with_sink(session, SinkMode::Manual, window, cx);
let term = GPUIAgentTerminal::from_parts_with_sink(
    actor, commander, probe, SinkMode::Manual, window, cx,
);
```

- `SinkMode::Auto`（默认）：后台转发线程 → 前台任务批量应用并重绘，事件到达即生效。
- `SinkMode::Manual`：不建转发线程、不装泵；事件只入队，由调用方在等待点显式推进。

**字段形状与 `mode` 无关**——两条泵任务与接收端都是 `Option`，依赖方不需要知道
本 crate 是以测试态还是常态编译的（这正是历史缺陷的根因）。

## 3. 依赖方如何做确定性测试（本仓口径）

在 `Manual` 形态下，测试可以在**不关闭调度器非确定性检测**的前提下推进事件：

```rust
// 等待点：取空已到达的会话事件与回报事件
term.update(cx, |term, cx| term.advance(cx));

// 或分步推进
term.update(cx, |term, cx| term.advance_session_events(cx)); // 会话事件 → 归约
term.update(cx, |term, cx| term.advance_ui_events(cx));       // 回报事件 → apply
```

规则：

1. **只用公开 API**：`SinkMode::Manual` + `advance*`。不需要任何"放弃确定性调度"
   类开关，不需要访问 `cfg(test)` 专用符号（本 crate 已无此类符号）。
2. **`Auto` 形态下调用 `advance*` 是无操作**（接收端已交转发线程），不会重复消费。
3. **通道关闭时 `advance*` 静默返回**，不 panic。
4. 时序上先 `advance_session_events` 再 `advance_ui_events`，与"会话事件 → 回报回填"
   的自然因果一致；`advance` 已按该顺序封装。

## 4. 宿主控制面（`HostApi`）

控制面**只依赖数据面句柄**即可构造与使用，不要求界面组件已存在或存活。

```rust
// 无界面构造：三件原料（命令句柄 + 稳定会话路径槽），不碰任何界面实体
let host = HostApi::headless(commander, session_handle);
// 或带界面构造（组件内已给）：HostApi::new(commander, path_slot, sink)
let host = host.with_session_dir(dir);    // 可选：指定会话目录作用域

host.session_id()                        // 当前会话标识（纯读，零 RPC）
host.list_session()                      // 可切换会话列表（与 /resume 同口径）
host.switch_session(&id) -> (bool, String) // 阻塞：三连 RPC + 本地同步上界
host.new_session() -> (bool, String)     // 阻塞：同上
host.set_input_locked(on)                // 业务接管 / 解除（单向入队）
host.wait_state()                        // 见 §5
host.deliver(&wait_id, body)             // 见 §5
host.trust_state()                       // 项目信任三态（纯读，零 RPC）
host.commander()                         // 数据面命令句柄（直连 RPC）
```

**成文集合**：上列 8 个动作即 [`HostApi::SURFACE`]（`session_id` / `list_session` /
`switch_session` / `new_session` / `set_input_locked` / `wait_state` / `deliver` /
`trust_state`），
另有 `headless` / `with_session_dir` / `with_session_cwd` / `with_trust_slot` /
`commander` 构造与取句柄辅助。
调试台逐项入口与该集合**双向对齐**（缺任一即单测红）。**未列入本节的公开项
不承诺稳定。**

**`trust_state()` 三态语义**（嵌入侧 `EmbeddedApp::trust_state()` 同值透出）：

| 返回 | 含义 | 状态格 |
|---|---|---|
| `Some(true)` | pi 报告已信任（含 `--approve` 放行） | 不占格 |
| `Some(false)` | pi 报告未信任（`.pi/*` 资源被跳过） | 显示 `project untrusted (/trust)` |
| `None` | **未知**：尚无报告、扩展未加载、切会话空窗 | 不占格 |

纯读本机共享槽（与界面状态格同一份），**不产生命令往返**，headless 形态同样可用；
未接入槽时恒返 `None`（不猜）。每次 pi `session_start` 覆写，切会话/新建的瞬间回 `None`
（不串上一个会话的结论）。注：GPUI 内核形态的宿主用 `HostApi::with_trust_slot` 接入；
自建会话的宿主若自行 spawn（不经本仓注入），拿不到报告，恒为 `None`。

**阻塞责任**：`switch_session` / `new_session` 为同步阻塞并自带等待上界（超时返回
`false` + 原因）。本层不引入 async 运行时，也**不替调用方起线程**——线程调度归
调用方。界面线程上直接调用会阻塞渲染，消费方应在自己的工作线程调用。

等待入口与逐项动作集合见 §5。

### 4.1 注入点：项目信任报告扩展（无条件）

本仓**每次拉起 pi 进程**都会多注入一个 `-e <临时 .ts>`，用于把 pi 的项目信任状态回报
给壳（`bridge-extension/trust.ts`，源码 `include_str!` 嵌入、落 `<tmp>/pi-shell-trust-<pid>-<n>.ts`，
与工具桥扩展并列但同目录下两份文件）：

| 要点 | 行为 |
|---|---|
| 是否可选 | **不可选**：与 `EmbedConfig.tools` 无关，不提供清单也注入；三条 pi 启动路径（终端 TUI / embed / GPUI 窗口）都注入 |
| 时机 | 扩展只在 pi 的 `session_start` 事件里读 `ctx.isProjectTrusted()` 并写 `ctx.ui.setStatus("pi-shell-trust", …)`；`/reload` 会再报一次 |
| 与 `--no-extensions` | 不冲突：该参数只关项目/全局扩展，**不禁 CLI `-e`** |
| 多个 `-e` | pi 支持多个 `-e`：工具桥（若启用）与信任报告各占一个 |
| 写文件失败 | 降级不阻断启动（只打一行 stderr），信任状态留守「未知」 |
| 无回报时的语义 | 「未知」：不显示未信任提示，宿主查询也返回未知，**不猜测** |

### 4.2 一次性放行：`EmbedConfig.approve`

```rust
let app = EmbeddedApp::spawn(EmbedConfig {
    approve: true,          // 默认 false
    ..Default::default()
})?;
```

| 值 | 传给 pi 的参数 | 效果 |
|---|---|---|
| `false`（默认） | **无**（既不加 `--approve` 也不加 `--no-approve`） | 信任状态由 pi 自己定（默认 `ask` + RPC 无交互选择器 ⇒ 未信任） |
| `true` | `--approve` | 本次进程视为**全 cwd 已信任**，跳过信任门直接加载 `.pi/*` 资源 |

语义边界（写清楚以免误用）：

- **比「信任当前项目」更宽**：压过 `trust.json` 里已存的 `false`，且对本次进程的**所有** cwd
  生效（pi 的既有语义）；要只信任某个项目就走 `/trust` 写 `trust.json`。
- **不写盘**：`approve` 仅本次运行有效，不修改 `trust.json`（pi 的 `autoTrustOnReloadCwd`
  在 override 存在时不触发，不存在隐式落盘）。
- **与报告扩展自洽**：`approve = true` 时 pi 报告 `isProjectTrusted() == true` ⇒
  `trust_state() == Some(true)`，状态格不显示未信任提示。
- **不改项登记**：不加 standalone 终端 TUI 的 CLI flag（需透传用 `pi_args`）；不改
  GPUI 独立窗口的 `RunOptions`（窗口夹具路径本仓不引入 `approve`）。

### 4.3 附件数量上限：`EmbedConfig.attachments_max`

输入侧图片附件的数量上限默认为代码内常量 4（夹取范围 `1..=16`，
`app::attachment::clamp_attachments_max`）。嵌入方可经启动配置与运行时 setter 覆盖：

```rust
use pi_shell_rs::app::embed::{EmbedConfig, EmbeddedApp};

let app = EmbeddedApp::spawn(EmbedConfig {
    attachments_max: Some(8),   // None（默认）= 4；统一夹取 1..=16
    ..Default::default()
})?;
app.set_attachments_max(12);     // 运行时覆盖（经 UiEvent 入队，异步生效）

// GPUI 宿主组件（--features gpui-support）：
// terminal.set_attachments_max(12, cx);  // 直接改共享 App 并 notify
```

| 项 | 语义 |
|---|---|
| 默认值 | `DEFAULT_ATTACHMENTS_MAX = 4`（不配置时） |
| 夹取 | 传入 0 → 1；传入 100 → 16；不 panic |
| 下调上限 | **不裁剪**已有附件（保留现有图片，仅阻止继续新增直到数量低于上限） |
| 不落盘 | **不写** `~/.pi/agent/settings.json`；`/settings` 浮层无对应行 |
| 超限表现 | 再粘贴图片被拒绝且不改任何状态，界面给黄色提示条 |

## 5. 等待状态与交付

```rust
host.wait_state()                          // 同步查询等待状态，不改变状态
host.deliver(&wait_id, body) -> Result     // 校验 → write-ahead → 注入 → 清账
```

交付**不依赖界面消息框**：业务接管输入期间（人无法操作界面）必须仍能仅凭控制面
交付并清除等待，否则会话会永久滞留等待态。语义与人机路径同源：校验失败不注入、
会话忙时排队为 followUp、重启按 transcript 幂等补齐。

## 6. 宿主构造路径（会话外持）的装配顺序

```
1. 宿主自行 spawn 会话（RpcSession / RpcActor），持有其生死
2. 取三件可复制值：actor 引用、命令句柄、探活快照
3. GPUIAgentTerminal::from_parts[_with_sink](actor, commander, probe, …) 挂入窗口
4. （有桥形态）register_session_handle(共享会话句柄)
5. 窗口关闭 / 组件释放  →  会话存活，可再次挂载
   会话被外部关闭      →  组件呈现断开态
```

`Auto` 形态下组件不持有会话所有权、不注册退出钩子；会话生死归调用方。

### 6.1 关闭会话：`RpcSession::quit`（优雅退出）

会话生死归调用方，关闭走会话句柄的 `quit(force, timeout) -> QuitOutcome`：

| 要点 | 契约 |
|---|---|
| `force = false` | 优雅链：abort（等 idle 确认）→ 清空队列（`clear_queue`，回执丢弃、失败不中断）→ 关 stdin（pi 走 dispose + `session_shutdown` + 凭据 settle + 孤儿清理，rc=0）→ 等退出；超时兜底强杀 |
| `force = true` | 等价既有 `shutdown()`，立即强杀（`timeout` 被忽略） |
| 四态回执 | `ExitedGracefully`（自行退出）/ `KilledAfterTimeout`（超时已强杀）/ `Signaled`（零超时只发信号，退出未确认、宿主自行观察）/ `AlreadyExited`（调用时已无进程）——除 `Signaled` 外回执即"确定关闭"凭证，宿主无需再轮询 |
| **阻塞责任** | `quit` 阻塞至退出或超时；**宿主必须在后台执行器/工作线程上调用**，本层不内部起线程（与控制面会话操作同款约定） |
| 默认超时 | 5s（纯链路实测 <50ms；对齐上游 Windows ~5s 上限，覆盖秒级 `session_shutdown` 钩子） |
| 排队消息 | `force = false` 退出前**清空 pi 内存队列且内容丢弃**（不随回执返回）——想"把排队消息还给用户"的宿主必须**预先**自行 `clear_queue` 取回；`force = true` / `AlreadyExited` 不发清队 |
| `timeout == ZERO` | 退化为"只发信号不等待"：abort + 清队 + 关 stdin 入队后立即返回 `Signaled`（不阻塞、不强杀），供宿主自管等待节奏 |
| 句柄销毁 | `Drop` 在优雅在途期间先等退出（短窗）再兑底 kill，不掐断在途 dispose；无优雅在途时与既有行为一致（立即强杀） |

既有 `shutdown()` 保留，语义 = `quit(true, _)`，强杀路径行为不变。

验证：`src/rpc` / `src/gpui_agent/actor.rs` 单测（正控 echo 读 EOF 即退、
负控 `linger_ms` 超时强杀、`AlreadyExited` 幂等、Drop 分支、退出前清队
（abort → clear_queue → EOF 顺序 + `queue_update` 空终局事件）、清队失败不中断）；
行为契约见 `openspec/specs/rpc-client` 与 `openspec/specs/gpui-agent-terminal`。

## 7. 线程预算

本项目自行创建的线程**一律经 `pi_shell_rs::thread_budget::spawn` 起并计数**
（按类别 `Session` / `Transient` / `Global`；spawn 时 +1、线程结束含 panic 时
-1），数值与 `src/thread_budget.rs` 的成文常量**同源**——断言直接引用常量，
不存在"大概 5 条"式的口述值。

| 常量 | 数值 | 用途与构成 |
|---|---|---|
| `SESSION_DATA_BOUND` | **5** | 数据面每会话常驻上界：pi 写线程、stdout 读、stderr 读、RPC 泵、事件泵 |
| `SESSION_UPPER_BOUND` | **10** | 全形态最坏上界 = 数据面 5 + UI 泵 3（GPUI 回报/归约泵 + 独立窗口消息框泵）+ 工具桥 2（监听 + 连接处理） |
| `GLOBAL_THREADS` | **0** | 进程级常驻自建线程数；当前为 0 |

形态差异（均 ≤ `SESSION_UPPER_BOUND`）：独立终端 TUI 与 embed 形态为 6
（RPC 4 + 键盘轮询与 RPC 事件源 / RPC 事件源与 embed 事件循环）；GPUI 组件
宿主形态为 7（数据面 5 + 回报泵 + 归约泵）；独立窗口为 8（再加消息框泵）。

多会话核对公式：`N × SESSION_UPPER_BOUND + GLOBAL_THREADS`。契约测试
`tests/thread_budget.rs` 断言「建立一个会话 == `SESSION_DATA_BOUND`」「3 个会话
线性增长且 ≤ 3×上界 + 全局数」「关闭后有限时间内归零」。

**不计入本计数**：gpui、tokio 等外部框架自行创建的线程——其线程数随框架版本
变化，属框架口径而非本仓契约；本仓只对**自己 spawn 的**线程负责。

## 8. 渲染观测口（整帧取格，`render-oracle`）

无 tty、无图形界面、无外部终端模拟器时，终端渲染结果在**进程内**即可被机器读取：
观测口挂在 ratatui 绘制链路上，在 `draw` 收到的 `(x, y, &Cell)` 序列上**重建整帧**，
断言以最终格子为准——不是把增量绘制流剥转义拼成文本（那只是绘制顺序，滚动、覆盖、
重绘都会让它偏离真实屏幕）。

### 8.1 用法

```rust
use pi_shell_rs::app::embed::{EmbedConfig, EmbeddedApp};
use pi_shell_rs::app::render_oracle::FrameOracle;

// 1) 建句柄并注入（不注入 = 不叠帧，绘制链路纯透传）
let frame = FrameOracle::new(100, 30);
let app = EmbeddedApp::spawn(EmbedConfig {
    cols: 100, rows: 30,
    frame: Some(frame.clone()),
    ..Default::default()
})?;

// 2) 随时取当前完整屏幕（逐格字符与样式）
assert!(frame.contains("[反馈 w-…]"));          // 整屏子串
let rows: Vec<String> = frame.rows();            // 逐格行（按格子行比较）
let snap = frame.snapshot();                     // 不可变副本，可做值相等断言
assert_eq!(snap.width(), 100);                   // 形状由内层后端给出
```

要点：

- **句柄与终端一一对应**：`FrameCapture::new` 构造时会把句柄重置为空白帧
  （新终端的前帧是空白的，首帧只发非空格子）。跨终端复用同一句柄不会串屏。
- **宽字符**：占 2 列的字符只占一个符号格，其尾列在 ratatui 缓冲里是空格；
  `Frame::row()` 会跳过尾列，`cell()` 读到的尾列在叠格时被清空。
- **尺寸**：每次 `draw` 前按内层 `size()` 同步帧形状，改列行数后下一帧即按新尺寸
  排布，不查询真实终端。
- 断言建议用 `rows()` / `snapshot()`；CJK内容如需容忍空白差异，可自行按空白归一。

### 8.2 门面冻结（不新增 `EmbeddedApp` 方法）

观测口的**方法集合是冻结面**：`EmbeddedApp` 的公开方法自本变更加入整帧观测后
未因观测口新增任何一条（本变更加的是 `EmbedConfig.frame` 句柄字段与独立的
`app::render_oracle` 模块；后续变更 `add-image-attachments-and-preview` 的
`set_attachments_max` 属于运行时配置面、与观测口无关）。规则：

- **新增宿主能力一律落控制面**（`HostApi`，见 §4），不在观测口上长第二份门面；
- 观测口既有方法只随控制面同步、不自行扩张；
- 某消费方完全不使用观测口渲染输出也不受影响——它仅是本仓验证设施。

## 9. 逐条样例对照（照抄可跑）

本页每节都有本仓内可执行的对应物——不是"文档说能用"，而是**测试就在跑**：

| 本页章节 | 执行它的测试 | 覆盖点 |
|---|---|---|
| §2 注入点 `SinkMode` | `tests/gpui_embed_contract.rs` | `from_parts_with_sink(Manual)` 构造与推进 |
| §3 确定性推进 `advance*` | `tests/gpui_embed_contract.rs` | 不关调度器确定性检查即通过 |
| §4 控制面方法与集合 | `src/app/host_api.rs` 单测 + `tests/gpui_embed_contract.rs` | 无界面实体可构造、可查询、可交付；`SURFACE` 与调试台按钮逐项对齐 |
| §5 等待与交付 | `src/wait.rs` 单测 + `tests/session_wait_live.rs` | 校验失败不注入 / 忙时排队 / 重启幂等 / 真链路交付 |
| §6 宿主构造路径装配顺序 | `tests/gpui_embed_contract.rs` | 挂载 → 恢复注入 → 输入提交 → 释放后存活与重挂 → 外部关闭呈断开态 |
| §7 线程预算 | `tests/thread_budget.rs` | 单会话 == `SESSION_DATA_BOUND`、3 会话线性、关闭归零 |
| §8 渲染观测口 | `src/app/render_oracle.rs` 单测 + `tests/session_wait_live.rs` | 同状态两帧一致 / 滚动不残留 / 行覆盖取末值 / 尺寸跟随 / 真链路按格子行断言 |
| 独立窗口两条路径 | `tests/gpui_embed_contract.rs` + `Docs/gpui-window-bench.md` §4 | 接管路径释放即回收、宿主路径释放后存活可重挂 |

运行：

```bash
cargo test --offline --features gpui-support
# 真实链路（需 pi + 已登录，会真实调模型）
PI_BIN=/path/to/pi cargo test --offline --features gpui-support \
  --test session_wait_live -- --ignored --test-threads=1
```
