# Design

## Context

见 `proposal.md` 的 Why。约束与现状（均已实测 `ref/pi/`）：

- pi `main.ts:849` 的启动信任提示器条件是
  `hasUI: isInitialRuntime && trustPromptMode === "interactive"`；RPC 模式下为假
  → 无提示、未信任即跳过项目资源（fail closed）。
- RPC `get_state` 不回报信任状态（`modes/rpc/rpc-mode.ts:466-481` 只有 model /
  streaming / sessionFile 等字段），壳与宿主无处可读。
- pi 扩展可见 `ctx.isProjectTrusted()`（`core/extensions/types.ts:381`），其实现是
  `() => settingsManager.isProjectTrusted()`（`core/agent-session.ts:3687`），与 pi
  自身判定**同源**。
- pi 扩展的 `bindUI` 与 `bindCore` 发生在 `bindExtensions`（`core/agent-session.ts:3500`）；
  `session_start` 在绑定之后 emit（`modes/rpc/rpc-mode.ts:331` 的注释承诺此时输出能到达
  客户端），`/reload` 会再 emit 一次（`core/agent-session.ts:3945`）。
  反例：扩展 factory 运行期 `createContext` 仍是 `notInitialized`、
  `isProjectTrustedFn` 默认 `() => true`（`core/extensions/runner.ts:377`）、
  `uiContext` 仍是 `noOpUIContext` → **factory 里查一定是错的**。
- 本仓已有先例：`bridge-extension/bridge.ts` 经 `include_str!` 内嵌
  （`src/rpc/bridge.rs:713`）+ `write_extension_file()` 写 tmp + `-e <path>` 注入；
  `HostApi::SURFACE` 是冻结承诺面，`src/gpui_agent/debug/subsystem.rs:226` 的
  `SURFACE_BUTTONS` 与之逐项对齐，两处都有契约测试。
- 本仓三条 pi 拉起路径：终端 TUI（`src/app/mod.rs:720`）、embed
  （`src/app/embed.rs:107`）、GPUI 窗口（`src/gpui_agent/window.rs:217`）。

## Goals / Non-Goals

**Goals:**

- 信任状态的**唯一来源是 pi**，壳只做搬运与显示。
- 未信任可见、可信时静默、未知不撒谎（三态，不用布尔蒙混）。
- 宿主能同步查询，且不引入命令往返。
- `approve` 只在 embed 入口暴露，默认关闭且默认路径 argv 不变。

**Non-Goals:**

- 不在 Rust 侧复刻 pi 的信任判定（资源探测 / `trust.json` 最近祖先 / `defaultProjectTrust`
  / 进程级 cwd 缓存）。
- 不实现 `/trust` 选择器的新选项（`Trust parent` / session-only 三项）——本次只做可见性。
- 不改 `trust.json` 的写入方式（不加锁语义），不解决与 pi 的并发写竞态。
- 不给 standalone TUI 加 CLI `--approve` 解析；不修改 GPUI 窗口的 `RunOptions`。

## Decisions

### D1 用注入扩展 + `session_start` 取值，而不是本地推断

pi 的信任结论有四个壳无法观测的分支：启动选择器的 session-only 决策、扩展
`project_trust` 事件的裁决、全局 `defaultProjectTrust`、以及进程级 `projectTrustByCwd`
缓存。任一分支都能让本地推断误报或漏报，且这些分支会随 pi 演进。扩展里
`ctx.isProjectTrusted()` 读的就是 pi 自己那个 `SettingsManager` 字段，**零复刻成本**。

代价：多一个注入文件 + `-e` 参数；信号必须等 `session_start`（探活绑定之后）才到，启动到
首帧之间处于未知态——这正好落在「未知不显示、不撒谎」的三态语义里。

### D2 扩展只在 `session_start` 取值，不在 factory 取值

见 Context 的绑定时序：factory 期查到的 `isProjectTrusted()` 恒为默认值 `true`，`ui.notify`
打向 `noOpUIContext`（静默丢失）。`session_start` 在 `bindUI`/`bindCore` 之后 emit，且 pi 承诺
此时扩展输出能到达客户端。`/reload` 会再 emit，天然覆盖重载刷新。

### D3 走 `setStatus` 状态格，不走 `notify`

三态要能「存在」「消失」「被覆盖」，`notify` 是瞬时横幅（会被后一条顶掉），`setStatus`
支持写与清（`statusText: null`）且本仓已实现（`src/app/mod.rs:4399` 写入
`status_texts`，`status_text_joined` 按 key 字母序拼接渲染，与 pi footer
`sortedStatuses.join(" ")` 对齐）。

口径：**只在未信任时写入状态格**，信任时写回空/清除 → 可信时界面与今天逐字节一致。
状态格 key 取专属名 `pi-shell-trust`（避免与其它扩展常用的 `status`/`model` 撞键），
扩展只写机器记号 `trusted` / `untrusted`，**显示文案由壳侧决定**
（`project untrusted (/trust)`，指向本仓已有的 `/trust` 命令）；壳侧在该 key 上把记号
解成三态后自行决定占不占格。

### D4 三态用 `Option<bool>`，不用 `bool`

`None` = 未知（未收到报告、切会话瞬间、扩展缺席）；`Some(false)` = 未信任；
`Some(true)` = 信任。存 `Option<bool>` 才能让「未报告」和「已报告未信任」区分开——
否则启动瞬间会误报未信任，对端不回报时会把猜测当结论。

### D5 状态生命周期按会话重建

`session_start` 每次重报覆盖旧值（D2 已保证）；切会话 / 新建 / 分叉的边沿先把状态清回
`None`（与 `session_handle` 同步点同处），避免在新报告到达前显示上一会话的结论。
清空动作不依赖 pi 回报。

### D6 宿主查询走共享句柄 + `SURFACE` 四件套

复刻 `session_handle` 模式（`Arc<RwLock<...>>`，App 与 `HostApi` 同一份真相）：
本机读，无命令往返，headless 可构造（`HostApi::headless` 天然带得动）。
不经过 `commander` 发 RPC（`get_state` 本来也没有这个字段）。

`HostApi::SURFACE` 是成文冻结面（`src/app/host_api.rs:55`），新增方法 MUST 同步：
① `HostApi` 方法、② `SURFACE` 表项、③ `SURFACE_BUTTONS` 调试台入口
（`src/gpui_agent/debug/subsystem.rs:226`）、④ 两侧契约测试。
`EmbeddedApp::trust_state` 再透一层，与 `session_id` / `list_sessions` 一致。

### D7 `approve` 只加在 `EmbedConfig`，映射为 `--approve`

`EmbedConfig.approve: bool`（`Default` = false）→ 为 true 时 argv 追加 `--approve`。
不动 `pi_args` 透传（那本来就能传，新字段的价值是**有类型、有默认值、可被文档与测试钉住**）。
不动 GPUI 窗口的 `RunOptions`（它是本仓夹具，宿主形态由 embed 承担）。

注意语义：pi 的 `--approve` 覆盖 `trust.json` 里已存的 `false` 且作用于本次进程所有 cwd，
比「信任当前项目」更宽。这是 pi 的既有语义，本文不改变，但要在文档里写明。
`approve = false` 时**不追加 `--no-approve`**——默认路径只多出 D8 的信任扩展 `-e`，
**不出现任何信任相关旗标**（`--approve` / `--no-approve` 都没有）。

实现修正（apply 期发现）：D8 的无条件注入使默认 argv 由 `["--mode","rpc"]` 变为
`["--mode","rpc","-e",<trust.ts>]`，因此既有 `argv.txt` 夹具的「默认无 `-e`」断言
必须改成「默认只加载信任报告扩展、不加载桥扩展」——这是 D8 的预期后果，不是回归。

### D8 三条 pi 拉起路径共用同一注入装配

trust 报告不是 embed 专有：终端 TUI 与 GPUI 窗口同样需要这条提示，否则三种形态行为分裂。
把「写临时扩展文件 + 拼 `-e`」抽成一个与工具桥并列的共用函数（不依赖桥、不依赖
`ToolInjection`），三条路径各自调用。`-e` 可多次出现（pi `args.ts:230` 支持多个 `-e`），
与工具桥的 `-e` 不冲突；`--no-extensions` 只关项目/全局扩展而保留 CLI `-e`
（`resource-loader.ts:624`），所以用户关扩展不误伤信任报告。

## Risks / Trade-offs

- **[注入扩展被拒加载 → 永远未知]** 用户若同时传 `--no-extensions` 以外的禁用手段、
  或 pi 未来收紧 `-e` 语义，报告缺席且界面沉默 → 缓解：未知态不显示「未信任」也不声称
  「已信任」，宿主查询返回未知；文档写明这条依赖。
- **[扩展异常导致 pi 启动失败]** 报告扩展抛错 → 缓解：`session_start` handler 内部
  整体 try/catch 吞掉，宁可无信号也不影响会话。
- **[状态格与后续 setStatus 的 key 冲突]** 其它扩展用同一 key 会互相覆盖 → 缓解：
  用专属 key 名（不与常见 key 撞），并在文档记录。
- **[`approve` 语义比用户预期更宽]** 用户以为「只信任这个项目」，实际压过 trust.json 且
  全 cwd 生效 → 缓解：接口文档明写语义，不代其写盘。
- **[文档/接口漂移]** 新增控制面方法必须同批更新接口文档，否则 `embedder-contract`
  「变更后成文」要求落空 → 缓解：列进 tasks 的必做项与契约测试。
- **[跨双矩阵回归]** 只在 `gpui-support` 下编译的 `SURFACE_BUTTONS` 会漏检 → 缓解：
  列 B 必须跑 `cargo test --features gpui-support` 与 clippy。

## Migration Plan

无数据迁移、无既有行为破坏：默认路径（未开启 `approve`、未信任时）行为与今天一致，
只是多了一个注入扩展与一个状态格；信任时界面逐字节不变。回滚 = 移除注入装配与
`EmbedConfig.approve` 字段（无落盘副作用）。
