# Proposal

## Why

pi 的项目信任（project trust）决定 cwd 派生的可执行与可注入资源（`.pi/settings.json`、
`.pi/mcp.json`、`.pi/extensions|skills|prompts|themes`、`SYSTEM.md`、`.agents/skills`）
是否参与启动加载。pi-shell-rs 以 `pi --mode rpc` 拉起无头核心，RPC 模式没有交互式信任
选择器（pi `main.ts` 的 `hasUI: isInitialRuntime && trustPromptMode === "interactive"`
恒为假），于是未信任项目**静默**跳过上述全部资源：用户看到的现象是 skills / 设置莫名
「缺了」，界面上没有任何说明。pi 自己的 TUI 会把这件事画成聊天区一行黄字
（`renderProjectTrustWarningIfNeeded`），而这条路径在 RPC 形态下不会执行。

同时，`--approve` 是 pi 现成的、可让一次运行无视未信任状态的一次性放行开关，但
pi-shell-rs 的嵌入入口没有把它暴露出来，宿主无从选择。

RPC `get_state` 不回报信任状态，因此「当前 Agent 是否已信任」目前对壳与宿主都不可知。

## What Changes

- 新增一个**无条件注入**的信任报告扩展：`session_start` 时用 pi 权威 API
  `ctx.isProjectTrusted()` 取值，经 `ctx.ui.setStatus("trust", ...)` 回报，
  不落盘、不在壳里重新实现 pi 的信任判定链。
- `App` 收到该 `setStatus` 后：footer 仅在**未信任**时显示状态格（对齐 pi「只在未信任
  时提示」），并把状态共享出去供宿主查询；扩展没有回报时为「未知」，不显示。
- 嵌入宿主新增控制面查询接口（`HostApi::trust_state` + `EmbeddedApp::trust_state`），
  按 `HostApi::SURFACE` 的成文契约同步加入承诺面、调试台入口与契约测试。
- `EmbedConfig` 新增 `approve: bool`（默认 `false`）。为 `true` 时向 pi 追加
  `--approve`，为 `false` 时不追加任何参数（保持既有 argv 逐字节一致）。
- 明确不改：不在 Rust 侧推断信任状态（复刻 8 项探测 / trust.json 最近祖先查找 /
  `defaultProjectTrust` 读取），该路线被扩展查询取代；不新增 CLI flag；GPUI 窗口夹具
  路径不引入 `approve`。

## Capabilities

### New Capabilities

- `project-trust`: 项目信任状态在 pi-shell-rs 内的可见性契约——注入式信任报告扩展的
  取值与回报方式、footer 状态格显示口径、状态生命周期（每次 `session_start` 重报、
  切会话先清为未知）、以及 `approve` 启动参数对 pi 进程的一次性放行语义。

### Modified Capabilities

- `host-session-api`: 控制面新增「宿主查询项目信任状态」要求；`SURFACE` 承诺面
  必须同步包含该方法。

## Impact

- 新增：`bridge-extension/trust.ts`（内嵌源码，与 `bridge-extension/bridge.ts` 并列）。
- 修改：`src/rpc/bridge.rs`（或并列新模块）写临时扩展文件并拼 `-e` argv；
  `src/app/mod.rs`（`setStatus` 特例处理 + 状态格条件渲染 + 共享句柄）；
  `src/app/host_api.rs`（新增查询 + `SURFACE` 表）；`src/app/embed.rs`
  （`EmbedConfig.approve` + `EmbeddedApp::trust_state`）；GPUI 调试台入口；
  `Docs/embedding-usage.md`、`Docs/tui-usage.md`。
- 依赖方向不变（`app -> session -> rpc -> pi`），不新增外部依赖。
- 双矩阵均需验证：列 A（默认构建）与列 B（`--features gpui-support`）。
