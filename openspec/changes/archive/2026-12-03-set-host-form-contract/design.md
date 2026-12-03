# Design

## Context

本项目是**上级依赖**。本仓只知道"存在一个把本项目当依赖使用的嵌入方（宿主）"这一
事实，不掌握也不假设其内部信息（代码、配置、pin 位置、测试数量均不在本仓可知范围）。
因此本设计的**接口权威方向**：受支持的嵌入用法由本仓单侧定义（见下 D0）。

**本仓可自证的事实**（逐条可在代码里核对）：

- `gpui_agent/terminal.rs` 有 7 处 `#[cfg(not(test))]` / `#[cfg(test)]` 站点，其中 4 处是
  **结构体字段**（`_ui_task` / `ui_rx` / `_reduce_task` / `sub_rx`）。`cfg(test)` 只对本
  crate 的直接构建成立、对任何依赖方恒为 false，于是本仓测的与被消费的是两个类型形状；
  被消费的两条泵（std → tokio → `cx.spawn`）在本仓 `cargo test` 下**一行都不执行**。
- 本仓留存的 `Docs/embedder-testing-notes.md`（第一份来自嵌入方的缺陷记录）与
  `gpui_agent/actor.rs` 等处的注释自陈：测试用的手动泵入口为非 `pub`，依赖方不可达，
  于是只能改用"放弃确定性调度"的规避手段。
- `HostApi::new(commander, session_handle, ui_tx)`（`app/host_api.rs:50`）的第三原料是
  组件体内的 `Sender<UiEvent>`；组件对外的 `TerminalState { app: AppState, … }` 中 `app`
  字段为私有（`terminal.rs:456`），组件公开方法集合里**没有任何等待入口**；
  `register_session_handle()`（`terminal.rs:1017`）的存在本身即"控制面晚于界面"的反向
  补焊——形状上就要求不了"先控制、后挂载"的使用顺序。
- `App::deliver(&mut self, …)`（`app/mod.rs:534`）需要 `&mut App`；`EmbeddedApp::deliver`
  的做法是把 `UiEvent::Deliver { reply }` 塞进事件循环再阻塞等回执（`embed.rs:262`）——
  该做法隐含"必须有一个活着的事件循环"。而 `EmbeddedApp::is_wait` 只是
  `session_handle → wait::read_wait(path)` 的磁盘读，**与界面无关**。
- 本仓规定的提交前门禁是 `cargo test` + `cargo clippy --all-targets`，而 `gpui-support`
  不在 default，`lib.rs` 用该特性门控整棵 `gpui_agent`（14,790 行 / 51 条规格）——默认
  门禁不编译嵌入方使用的那棵树。本仓**无任何 CI**（无 `.github/`、无 Makefile/justfile、
  钩子目录为空）。
- 本项目自行创建的线程按会话线性增长：事件循环与 RPC 读写、组件回报泵与归约泵各一条
  std 线程、独立窗口另有一条消息框泵线程——具体上界待实测（D4）。本仓 12 项规格无任何
  线程数约束。
- 形态 2（ANSI 帧管线）在本仓的地位：3 个 `tests/*_live.rs` 全部以 `EmbeddedApp::spawn`
  起真实 pi 并以 `take_ansi()` 断言屏幕内容——它是本仓**唯一无 tty 的端到端观测口**。其
  断言用的 `visible()`（`tests/session_wait_live.rs:126`）是手搜 CSI 吞符器，得到的是
  **绘制顺序文本**而非屏幕；本仓已有整帧取形的先例——`app/mod.rs:10577` 包住
  `VirtualBackend` 只数 `draw` 次数的计数装饰器。
- 既有规格「共享代码仅加法演进」（`gpui-agent-terminal`）当初为保护 TUI 而写，实际效果
  是把"从 `app` 撬口子（`pub(crate)` → `pub`、仅加法放宽）"制度化；本设计的 `HostApi`
  签名修订与该条正面冲突，故必须同时修订其作用域。

**外部信号（只用于提示本仓自查，不作需求来源与验收依据）**：嵌入方反馈过"依赖方拿不到
确定性测试缝"与"会话数上升时线程数上升"两类关注。本仓不引用其具体数值与文件，而是从上列
本仓可自证的接口形状直接推导后果：凡在挂载前需要操作会话的调用方，都会被现有形状**逼着
绕道**（弃用控制面、直连底层命令句柄发裸 RPC）——这不是某家的用法偏好，而是我们接口形状的
必然结果。

动机见 `proposal.md - Why`。

## Goals / Non-Goals

**Goals:**

- 一处机制同时消掉"泵随编译配置变形状"与"控制面依附界面实体"两个问题，不留两条
  平行缝。
- 宿主控制面成为**唯一**对外承诺入口，且其能力集合覆盖"受控后端"所需（含等待查询与
  交付），不再出现"锁了输入却无法交付"的功能死角。
- 独立 GPUI 窗口在本仓内能复现**宿主构造路径**与会话语义（会话外持、关窗不杀 pi、
  外部关闭呈现断开态），使该形态的回归不需要任何外部仓参与即可发现。
- 让形态分级、承诺面与线程预算成为成文可核对的规格，而非注释与传统。

**Non-Goals:**

- 不拆 `src/app/mod.rs`（10,701 行）与 `gpui_agent/terminal.rs`（10,681 行）这对孪生
  巨石；不做 `Wake` 全量依赖注入重构（`(b-full)`）——只把 7 处 `cfg` 站点与 `build()`
  的入参收敛，不改骨架、不改渲染面。
- 不做发布仪式：不打 tag、不写 CHANGELOG、不承诺 semver（项目离对外发布尚早）。
- 不给形态 1/形态 2 追加产品特性（alt-screen 搜索、kitty/sixel 图片、`/settings`
  写回、Linux/Windows 键位仍为挂账或不做）。
- 不扩 `crossterm` 键位全集（`gpui_agent/input.rs` 翻译层封存），不改 `gpui-kit` 版本
  配对，不动 pi 核心。
- 本次不改外部仓代码，也不声称了解其适配进度；只交付一份本仓单侧写定的**受支持嵌入
  用法**文档（外部可直接照抄，但文档内容不受其现有用法约束）。

## Decisions

### D0 接口权威在本仓（其余决策的前提）

本项目是上级依赖："受支持的嵌入用法"（接口集合、装配顺序、阻塞责任）只由本仓规格与
接口文档定义。因此：

- 判定某用法是否受支持，依据只能是本仓成文集合，不能是"外部正在这样用"；
- 外部现状用法即使能跑，若与本仓定义不符，只登记为待修信号，不进入契约；
- 本仓 MUST NOT 写任何"因为某家这么做所以我们配合"的需求，也 MUST NOT 在规格里声称
  自己知晓外部仓的事实（包括其测试数量、pin 位置、已删代码）；
- 本仓不保留双份门面作为对外部习惯的兼容：外部适配尚未开始，正是把接口定义干净的时机。

被否决：**以外部调用点反推 API**。那会把上级依赖的接口定义权交给下游，且本仓根本
无从核对那些调用点的存在与形态。

### D1 用一条运行期注入缝替代 `cfg(test)` 分叉

`build()` 不再自行决定"装不装泵"，改为接收调用方给的**回流注入点**（暂名 `EventSink`），
组件内部两条通道（回报 `UiEvent`、归约 `ClientEvent`）的"后台 → 前台"唤醒动作全部经它
分派：

```
  sink = 自动泵     生产 / 独立窗口 / 宿主生产码路
                    std 接收线程 → tokio unbounded → cx.spawn 批量应用（现逻辑不动）
  sink = 显式推进   本仓测试、宿主测试、无 UI 消费方
                    事件只入队不唤醒；调用方在等待点显式 drain（现有 pump 语义对外化）
```

被否决的替代方案：

- **运行期判定 `test_scheduler_created()`**（notes 里的建议修法 1）：仍是"由全局
  副作用推断我该不该装泵"。它让依赖方"至少能装上泵"，但没给消费方**选择权**，依赖方
  想要确定性推进依旧做不到，且本仓集成测试（`cfg(test)=false`）依然只能靠放弃确定性
  检测的规避手段。它修的是症状的一半。
- **新增 cargo feature（如 `testing`）**：feature 在全依赖图内统一，宿主在
  `[dev-dependencies]` 打开会同时污染其自身 lib 构建（notes 建议修法 3 已自陈此害）。
- **完整 `Wake` trait 抽象 + 字段合体重写**（`(b-full)`）：动 10,681 行文件的骨架与
  16 个测试的等待点，收益与本次目标不匹配；留作后续。

选择"注入点由调用方给"的理由：它同时是 D2 的原料，一次设计解两题；且它把
`pump_ui_events` 从"私有测试专用"变成"对外的显式推进"，正是宿主记录里点名要的那条缝。

### D2 `HostApi` 的第三原料由通道改为 sink

```
  现：HostApi::new(commander, session_handle, ui_tx: Sender<UiEvent>)
  改：HostApi::new(commander, session_handle, sink: EventSink)
      + 提供 headless 构造（sink 不接管回流），供服务侧在组件存在前使用
```

被否决：**拆成 `SessionQuery` + `SessionControl` 两个句柄**。它把"对外门面写了两遍"
（`EmbeddedApp` 的 10 个方法 vs 组件 `host()`）恶化成三遍，且查询/控制本属同一契约。
`register_session_handle()` 这类反向补焊随之消失——控制面不再需要在组件挂载后被替换。

### D3 交付逻辑下沉为 UI 无关核心，两个门面薄封装

把 `App::deliver` 的磁盘与 RPC 部分（读伴生文件校验 → write-ahead 意向 → 经
`commander` 注入 `[反馈 <id>] …` → 清账 / 失败保留意向）抽成 `wait` 层的无终端依赖纯
函数，`App::deliver` 与 `HostApi::deliver` 都成为它 + 回流通知的薄封装。等待查询
（`HostApi::wait_state()`）与 `EmbeddedApp::is_wait` 同源：纯磁盘读，无需任何回流。

被否决：**让 `HostApi::deliver` 复用 `UiEvent::Deliver { reply }` 往返**（即照搬
`EmbeddedApp` 做法）。它隐含"有活着的事件循环"，无组件时直接死锁在 `rx.recv()` 上——
正是本设计要消除的耦合，且会把"控制面可脱离界面"这条规格当场证伪。

风险控制：抽取时**语义逐条对齐既有实现**（校验失败不注入、注入失败保留意向、重启按
transcript 幂等补齐三条现有单测先迁移再改调用方），避免"为了接口而改行为"。

### D4 线程预算用自建 spawn 计数器声明，不测 OS 线程数

在 `rpc` / `app` / `gpui_agent` 的线程创建点统一经过一个带类别的工厂，内部
`AtomicUsize` 计数；规格核对口径 = "每会话常驻线程上界"成文数值 + 单测断言（会话建立
后计数、关闭后归零）。

被否决：读 OS 线程数（macOS 无稳定的按进程/按用途拆分手段，且 gpui/tokio 内部线程
无法归因到会话），以及"只在文档写一句大概 5 条"（不可核对，等于没写）。

数值本身待实测后填入文档，本设计只定"必须有上界且可核对"。

### D5 门禁改为显式覆盖宿主形态所在构建

提交前命令显式加特性：`cargo test --features gpui-support` + `cargo clippy --all-targets
--features gpui-support`，并把该要求写进 `AGENTS.md` 的提交前一行（与现有"全绿/零告警"
同批）。

被否决：`--all-features`（当前等价，但将来加任何重特性都会把门禁拖慢并引入无关失败）；
以及"只在需要时手动跑"（现状就是如此，正是这次缺陷能埋住的直接原因之一）。

### D6 依赖方形态的集成测试照**本仓成文的受支持用法**写

`tests/` 下新增一条以依赖方形态（`cfg(test)` 为 false）编译并运行的 GPUI 测试，路径
即本仓定义的受支持用法：数据面句柄外持 → 以宿主构造入口装配 → 恢复注入 → 输入与命令
发出。断言点为"事件确实驱动了组件且无需关闭调度器的确定性检测"。

被否决：**照外部现状用法写**。那会把接口定义权交给下游（违反 D0），且本仓无从核对那些
调用点是否真的存在；本仓要覆盖的是"我们承诺怎么用"，不是"别人现在怎么用"。

### D7 整帧观测用 Backend 装饰器取格子，不引入 vt100 重放

现有 `VirtualBackend` 产出的是 diff 流（`CrosstermBackend` 只发变化格 + 绝对定位），
`tests/session_wait_live.rs` 里手搓的 `visible()` 只是"吞 CSI 后拼文本"，得到的是**绘制
顺序**而非屏幕。补一条 Backend 装饰器：在 `draw` 收到的 `(x, y, &Cell)` 序列上重建整帧
格子（或直连一个整帧缓冲后端），作为 `render-oracle` 的承诺口径。本仓已有该形状的先例
——`app/mod.rs:10577` 包住 `VirtualBackend` 只数 `draw` 次数的计数装饰器。

被否决：引入 `vt100` 解析 crate 做重放（新增依赖、要维护转义子集，而格子序列本就在手
上）；以及"维持 strip+contains 现状"（弱断言，滚动与覆盖会给出假绿/假红）。

### D8 形态 2 改名不删码，门面冻结

`EmbeddedApp` / `VirtualBackend` 保留并明确为"渲染观测口"（见 `render-oracle`），其
对外方法集合视为冻结面：新增宿主能力一律落控制面，不再在观测口上长第二份门面。形态 2
的宿主产品定位在文档里撤除，但**代码删除不在本次范围**——它是 3 条 live 测试的基座，
删之即失去唯一的无 tty 端到端能力。

## Risks / Trade-offs

- [D1 改动触及 `terminal.rs` 构造骨架，16 个 in-crate 测试的等待点要迁] → 保留既有
  手动泵语义作为显式推进的实现，测试仅把"调私有 `pump_ui_events`"换成"构造时选显式
  sink + 公开推进"；分批迁移，每步 `cargo test --features gpui-support` 全绿。
- [范围膨胀：顺手做成 D1 的完整版（字段合体、渲染面重构）] → Non-Goals 已明写；
  任务表按"只改 7 处 cfg 站点 + build 入参"设硬边界，越界即另开 change。
- [D3 抽取交付核心时行为漂移（幂等/write-ahead 语义被简化）] → 先迁移三条现有单测到
  纯函数层，再切换调用方；`App::deliver` 在切换后必须只是薄封装（代码走查点）。
- [外部一次升级同时吃到三套新能力（tool-bridge / session-wait / host-session-api）
  与 D2 的破坏性签名，一次接入面过大] → 本仓可单方面做的缓解：接口文档按能力分层写，
  并给出分批接入顺序（先签名与注入点、再等待入口、再工具桥）；外部何时接入不在本仓
  控制范围，本仓不得为它保留兼容双套门面。
- [误把"形态 2 降级"读成"可以删 EmbeddedApp"，live 测试当场失去基座] →
  `render-oracle` 规格显式声明"不退役、只撤承诺"；任务顺序上先落观测口能力再动门面。
- [独立窗口加宿主构造路径后，默认行为被改变（关窗不回收 pi）导致既有验收失效] →
  显式开关、默认仍为接管路径；MODIFIED 后的「独立窗口运行形态」按路径分别规定。
- [线程计数与真实占用不一致（gpui/tokio 内部线程不计入）] → 口径写明"本项目自行创建
  的线程"，外部框架内部线程另计并在文档标注量级，不假装能归因。
- [无 CI，纪律靠人] → D5 把覆盖写进 `AGENTS.md` 提交前行，使"忘了跑"至少是一次可查证
  的流程违规；本次不引入 CI 搭建（发布前不做），但保留一条挂账。
- [`HostApi` 签名破坏性变更后外部尚未接入，出现"接口已定但无人用"的空转期] → 这是
  上级依赖应有的形状：本仓以成文接口文档为唯一交接物，空转期不构成保留旧签名的理由；
  若日后发现定义不合理，按 D0 同样由本仓单侧修订并同步文档。

## Migration Plan

1. **门禁先行**：`AGENTS.md` 提交前行改为带 `--features gpui-support`，本地跑一次全量
   （此时 `gpui_agent` 首次进入例行门禁，可能暴露既有失败——先修或记录，再进 2）。
2. **D1 sink 缝**：定义 `EventSink` 与两种实现 → `build()` 取 sink → 消掉 7 处 `cfg`
   站点与字段分叉 → 迁移 in-crate 测试等待点。验收：默认与带特性构建均全绿，
   `grep -rn "cfg(not(test))" src/gpui_agent` 为空。
3. **D6 依赖方形态测试**：此时新增测试应可在不开"放弃确定性调度"类开关的前提下通过；若不过，回到
   步骤 2 修正（顺序有意为之：先修形状，再加执法）。
4. **D2 + D3 控制面**：`HostApi` 改 sink 构造 + headless 构造 → 抽交付纯函数 →
   补 `wait_state()` / `deliver()` → 调试台补齐逐项入口（同步性作为验收项）。
5. **D4 线程计数**：统一线程工厂 + 计数单测 → 实测数值写入文档。
6. **夹具**：独立窗口加宿主构造路径与最小 CLI 注入 → 写 `Docs/gpui-window-bench.md`。
7. **观测口**：整帧格子装饰器 + 单测；`Docs/embedder-testing-notes.md` 由"已知缺陷"
   改写为"契约 + 已修"。
8. **定位落字**：`Docs/roadmap.md` 新增"阶段 5 / 形态分层"（一等 / 基线 / 资产 / 夹具
   + 各自验证者与冻结清单）；`README.md` 差异表与规格数目同步。
9. **发布接口文档**：一页《受支持嵌入用法》（注入点用法、控制面方法与集合、阻塞责任、
   宿主构造路径的装配顺序），由本仓单侧写定；外部何时接入、是否分批属外部事项。

回滚策略：本变更无数据与外部状态迁移；步骤 2 之前各步可独立回退。步骤 2 起若需回退，
整段 `git revert` 对应提交即可（`HostApi` 旧签名不保留，回退即恢复旧形状）。

## Open Questions

- `EventSink` 的最终命名与形状（`Arc<dyn Fn(UiEvent) + Send + Sync>` 还是带两个方法的
  trait），以及是否需要为归约通道单独区分类型（可在实现时按编译反馈定，不影响规格）。
- 每会话线程上界的**具体数值**（待步骤 5 实测填入文档）。
- 接口文档在 `Docs/` 下的文件名与是否同时在 `AGENTS.md` 开一行登记（外部仓是否镜像
  不在本仓范围）。
- 整帧观测口的取格 API 是否对外（还是仅 `pub(crate)` + 测试内可用）。

## 附录 A：改造前 `cfg(test)` 站点基线（任务 1.2，收口对照用）

清点时间：改造前（HEAD `a4b9fe7`）。`src/gpui_agent/terminal.rs` 共
7 处 `cfg(not(test))` + 17 处 `#[cfg(test)]` 属性（另有 2 处注释提及）。

### A.1 改变依赖方可见形状 —— 第 2 组必须归零（14 处，7 对）

| 行号 | 属性 | 内容 | 类别 |
| --- | --- | --- | --- |
| 403 / 406 | `not(test)` / `test` | 结构体字段 `_ui_task: Task<()>` vs `ui_rx: Receiver<UiEvent>` | 字段 |
| 422 / 426 | `not(test)` / `test` | 结构体字段 `_reduce_task: Task<()>` vs `sub_rx: Option<Receiver<ClientEvent>>` | 字段 |
| 538 / 540 | `not(test)` / `test` | `new()` 内 `events` = `Some(session.take_events())` vs `None` | 事件源接管 |
| 668 | `not(test)` | 回报泵 `ui_task` 构建（std → tokio → `cx.spawn`） | 泵 |
| 801 | `not(test)` | 归约泵 `reduce_task` 构建（同上） | 泵 |
| 843 | `test` | `let sub_rx = events;`（泵不装时留存接收端） | 装配 |
| 873 / 875、882 / 884 | `not(test)` / `test` | `Self { … }` 字面量里两组字段分叉 | 字段 |
| 1464 | `test` | `fn pump_ui_events`（私有，依赖方不可达） | 方法 |

判定口径：这些站点使**同一构造入口在本仓测试构建与依赖方构建下产出不同形状**，
直接违反 `embedder-contract`「宿主可见形状不随内部编译配置改变」。

### A.2 不改变对外形状 —— 本次保留（20 处）

| 位置 | 内容 | 保留理由 |
| --- | --- | --- |
| `terminal.rs` 210 / 285 / 326 / 333 / 343 / 349 / 355 / 3020 | `#[cfg(test)] mod …` 测试容器 | 仅本 crate 参与编译，对外无形状影响 |
| `terminal.rs` 1566、2442 | `render()` 与工具卡渲染内的测试探针写入（`PROBE_*` thread-local） | 纯副作用观测点，不改类型/签名 |
| `gpui_agent/actor.rs` 190、193 | `#[cfg(test)] pub struct SubscriberCount` + `impl Message` | 测试观测消息：依赖方少一项能力，非形状分叉 |
| `gpui_agent/{scroll,window,theme,overlay,input,message_box}.rs`、`debug/{subsystem,view}.rs` | 各自 `#[cfg(test)] mod tests` | 同上 |
| `app/mod.rs` 649、1930 | `handle_ctrl_c_for_test` 等私有测试辅助 | 私有项，不对外 |
| `app/*.rs`（25 处）与 `app/view.rs` 746/979 | `#[cfg(test)] mod tests` 容器 | 同上 |

### A.3 归入其它任务处理的对外测试专用项

- `src/app/host_api.rs:68` `#[cfg(test)] pub fn with_session_dir` → 任务 4.6 归置。
- 本表 A.1 的 14 处在第 2 组完成后 MUST 全部消失，`grep -c "cfg(not(test))"
  src/gpui_agent/terminal.rs` MUST 为 0。
