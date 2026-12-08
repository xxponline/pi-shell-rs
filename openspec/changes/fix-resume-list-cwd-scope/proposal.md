# Proposal

## Why

会话列表的项目作用域用的是 **pi-shell 进程自己的 `current_dir()`**，而 pi
子进程的运行目录可以与之不同：gpui 独立窗口的 `--cwd` 与 embed 形态的
`EmbedConfig.cwd` 都只传给 pi spawn（`window.rs:217` / `embed.rs:107`），
不改变 pi-shell 进程 cwd。两者不一致时，`/resume` 选择器、宿主
`list_session`、删除/导入导出的目录校验全部派生到**错误的项目子目录**
（`--<启动目录>--` 而非 `--<会话目录>--`），列表恒空或列出他项目会话。
TUI 形态进程 cwd 恒等于 pi cwd，问题被掩盖——这正是本缺陷只在
gpui/embed 形态暴露的原因（诊断见 change
`fix-windows-home-and-default-build` 的环节 B，已确认非那次
"/resume 恒空"的主因，另行立案）。

## What Changes

- **作用域锚点改为"会话工作目录"**：列表与目录派生以 **pi 的运行 cwd**
  （spawn 时注入的 `--cwd` / `EmbedConfig.cwd`，未注入 = pi-shell 进程
  cwd）为准，而非 pi-shell 进程 cwd。
- **显式注入而非改进程 cwd**：`App` 增加 `session_cwd` 槽（默认 `None` =
  与现行为一致），embed 在 `App::new()` 后写入 `EmbedConfig.cwd`；gpui
  窗口把 `opts.cwd` 写入组件状态；`HostApi` 构造链同步携带。**不做**
  `set_current_dir`——embed 形态会污染宿主进程 cwd。
- **同源口径一次修**：`project_sessions_dir` / `list_current_sessions`
  增加带 cwd 参数的变体，选择器、`HostApi::list_session`、删除/导入导出
  校验、自定义根 `filter_by_cwd` 的比较目标全部改用会话 cwd。
- **回退链**：会话 cwd 未注入（`None`）→ 回退进程 `current_dir()`，
  TUI 与未带 `--cwd` 的启动行为逐字节不变。
- 不含 trust.json 的 `current_cwd_key` 与路径补全的 cwd 消费（同源但
  独立的消费者，另行评估，见 Non-Goals/design）。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `session-management`: 新增"会话列表的作用域锚定"需求——列表范围由
  **pi 会话工作目录**派生（spawn 注入 cwd，未注入回退进程 cwd），覆盖
  默认根子目录派生与自定义根 header.cwd 过滤两种情形，并补 gpui `--cwd`
  启动场景。
- `host-session-api`: 「宿主列出可切换会话」中"按当前工作目录过滤"的
  歧义收紧为"按 pi 会话工作目录过滤（与选择器同源）"，与新锚点一致。

## Impact

- 代码：`src/app/sessions.rs`（cwd 参数化 + 单测）、`src/app/mod.rs`
  （App 槽位与调用点）、`src/app/embed.rs`（EmbedConfig.cwd 注入）、
  `src/app/host_api.rs`（构造链）、`src/gpui_agent/window.rs` +
  `terminal.rs`（opts.cwd 注入组件）。
- 行为：gpui `--cwd` / embed `cwd` 启动时 `/resume`、宿主 `list_session`、
  删除与 `/import` 目标目录改指正确项目；TUI 与未注入 cwd 的行为不变
  （回退链保证）。
- 测试：sessions 纯函数单测（Some/None × 默认/自定义根 × 过滤）、
  embed/gpui 注入链测试、既有同源断言（`list_session` 与选择器一致）
  需在注入 cwd 场景下复跑。
- 风险：管线接点多（App/HostApi/embed/gpui 两形态），漏接一处即回退
  进程 cwd——tasks 以编译器 + 同源断言测试双保险。
