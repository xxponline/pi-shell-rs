# Design

## Context

动态斜杠命令（skill/扩展/模板）的拉取逻辑已存在且被两条启动路径使用：

- `App::run`（ratatui 独立 TUI，`src/app/mod.rs`）：探活后调 `fetch_commands_quiet`
- `EmbeddedApp::spawn`（嵌入式 ANSI，`src/app/embed.rs`）：同上

`fetch_commands_quiet`（`pub(crate)`，`src/app/mod.rs`）在后台线程发 `get_commands`、同线程读全局 `settings.json` 的 `enableSkillCommands`，成功后经 `UiEvent::CommandsFetched` 回报；`apply_commands_fetched` 回填 `dynamic_commands` 与开关；`refresh_completion` 在下次输入时用新缓存重算候选。

GPUI 路径的缺口：`GPUIAgentTerminal::build`（`src/gpui_agent/terminal.rs`，`new()` 与宿主形态 `from_parts()` 的共享构造体）从未调用它。回报侧已就绪——`apply_ui_event` 已处理 `CommandsFetched`（回填 + `refresh_completion`）。

关键时序事实：`build()` 内回报通道 `let (ui_tx, ui_rx) = ...` 在构造中段才创建（订阅与文本桥之后），启动拉取必须放在该行之后。

## Goals / Non-Goals

**Goals:**

- GPUI 两条构造路径（独立窗口 `new()`、宿主形态 `from_parts()`）启动后 `/` 补全候选与终端 TUI 一致（含 `skill:` 项）
- 复用既有 `fetch_commands_quiet` / `CommandsFetched` 链路，共享层零行为改动（「共享代码仅加法演进」需求）
- 启动拉取失败静默，不引入新的启动失败面

**Non-Goals:**

- 不改 `tui-app` 的「动态斜杠命令补全」需求文本（其"启动时"语义已覆盖本缺口，本次只是让 GPUI 路径履约）
- 不做 `get_commands` 的按需懒拉取 / 重试 / 轮询
- 不动 `/reload`、`enableSkillCommands` 读取、合并过滤等既有语义
- 不处理宿主（balabala-agent-gui 仓）侧可能的独立调用——本仓只管组件自身

## Decisions

### D1：调用点放 `build()` 中段，`ui_tx` 创建之后

在 `let (ui_tx, ui_rx) = ...` 之后（回报泵/拦截器之前即可）追加：

```rust
App::fetch_commands_quiet(&commander, &ui_tx, state.app.settings_path());
```

- **为什么是 `build()` 而非 `window::run()`**：`build()` 是 `new()` 与 `from_parts()` 的唯一共享体，一处调用同时覆盖独立窗口与宿主形态；放 `run()` 会漏掉宿主形态。
- **为什么不是懒拉取**（首次打开 `/` 菜单时才拉）：与 TUI/embed 的"启动即拉"语义不一致，且首次按键会引入 RPC 往返延迟。
- **备选（否决）**：在 `update_completion` 里加"缓存空则拉取"——改变共享层行为，违反仅加法演进，且模型/级别缓存的按需拉取模式不适用于此处（TUI 已是启动拉取）。

`settings_path` 目前是 `App` 的私有方法（`fn settings_path`）——需提为 `pub(crate)`（仅放宽可见性，属加法）。测试可经既有 `override_settings_path` 注入隔离路径，启动拉取自然读到测试设置。

### D2：测试用录制桩扩展 `get_commands` 应答

现有 `write_recording_stub` 的兜底应答是 `{"type":"response","success":true}`（无 `commands` 字段），`apply_commands_fetched` 会归约为**空**动态列表——足够断言"启动确实发出了 `get_commands`"，但不足以断言"skill 候选出现"。

因此测试分两层：

1. **启动即拉（通路断言）**：新测试——spawn 后轮询命令日志出现 `get_commands`（`wait_log` 现成）；再 `pump_ui_events` 断言 `dynamic_commands` 回填。
2. **候选呈现（端到端断言）**：给桩加一个 `get_commands` 分支，返回含 `{"name":"skill:demo","description":"...","source":"skill"}` 的载荷；启动拉取回填后输入 `/`，断言补全菜单含 `skill:demo` 且带 `[skill]` 标签（渲染断言复用 `gpui_slash_full_set_e2e` 的输入/菜单读取模式）。
3. **失败静默**：指向不存在的 settings 与不可达 RPC 不易在桩内模拟——以 `fetch_commands_quiet` 既有单测（`mod.rs` 死客户端用例）覆盖"Err → 静默"，GPUI 侧不重复。

### D3：`cfg(test)` 下照常发起（不加测试门控）

`fetch_commands_quiet` 自身 spawn 后台线程 + std mpsc 回报，与 gpui 测试调度器无冲突（测试在等待点 `pump_ui_events` 手动拉取即可）。**不**加 `#[cfg(not(test))]`，否则测试无法覆盖启动通路。

## Risks / Trade-offs

- [既有测试的 `get_commands` 断言变"空转"：`gpui_slash_full_set_e2e` 断言 `/reload` 后日志含 `get_commands`，启动拉取会让日志**提前**出现该串，断言不再证明是 `/reload` 发的] → 该测试在 `/reload` 前清空（truncate）命令日志，或改断言"清空后出现"；实施时全量跑 GPUI 测试套件逐个排查同类受影响断言（凡轮询 `commands.log` 的）。
- [启动多一条后台 RPC，慢速/挂起的 pi 会把拉取拖到 15s 超时] → 纯后台线程，不阻塞窗口呈现与按键；超时后静默丢弃，与 TUI 行为一致。
- [`settings_path` 提可见性是共享层改动] → 仅 `fn` → `pub(crate) fn`，无行为变化，既有测试全绿即可证明（仅加法演进）。
- [宿主形态若由宿主自行做过拉取，会出现重复 `get_commands`] → 幂等回填，无副作用；且宿主仓现状无此调用（本仓 grep 无果）。

## Migration Plan

单次落地、无数据迁移；回滚即删除 `build()` 中那一行调用与新增测试。无配置/协议变化。

## Open Questions

（无——通路、调用点、测试策略均已在探索中确认。）
