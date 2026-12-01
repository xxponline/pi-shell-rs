# Proposal

## Why

GPUI（GUI 窗口）模式启动时从未调用 `fetch_commands_quiet`（`get_commands` RPC 静默拉取），导致共享层的 `dynamic_commands` 缓存恒为空：斜杠补全菜单只列出 24 个内置命令，`skill:` / 扩展 / 模板候选全部缺失。终端 TUI 与嵌入式 ANSI 形态都在启动时拉取（`tui-app` 的「动态斜杠命令补全」需求明确要求"启动时（及 `/reload` 后）"获取），唯独 GPUI 启动路径漏了这一步——用户须先手动 `/reload` 才能看到 skill 候选，违反三形态语义对齐的承诺。

## What Changes

- GPUI 组件启动（`GPUIAgentTerminal::build`，探活成功后）补发一次 `fetch_commands_quiet`，与 ratatui 独立 TUI、嵌入式 ANSI 两条启动路径对齐；回报经既有 `UiEvent::CommandsFetched` 通道回填缓存并重算补全（该处理链已存在，无需改动）。
- 补充 GPUI 测试：启动后输入 `/`，断言补全候选包含动态命令（`skill:` 项）。
- 不改共享层行为：`fetch_commands_quiet`、`apply_commands_fetched`、`refresh_completion` 均为既有 API，本变更只在 GPUI 路径新增一次调用。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `gpui-agent-terminal`: 新增需求——GPUI 启动探活成功后 MUST 静默拉取动态斜杠命令（`get_commands`）并回填补全缓存，使 `/` 补全候选与终端 TUI 一致（含 `skill:` / 扩展 / 模板），拉取失败 MUST 静默降级为仅内置候选；`/reload` 既有语义不变。

## Impact

- 代码：`src/gpui_agent/terminal.rs`（`build()` 内新增一次启动拉取 + 新增测试）；共享层 `src/app/`（`fetch_commands_quiet` 等）只读复用，不修改。
- 行为：GPUI 独立窗口与宿主形态启动后，`/` 补全菜单出现动态候选；启动多一条后台 `get_commands` RPC（失败静默，不打扰用户）。
- 依赖：无新依赖；`gpui-support` 特性门控不变。
- 测试：既有 GPUI 测试套件须保持全绿（「共享代码仅加法演进」需求）。
