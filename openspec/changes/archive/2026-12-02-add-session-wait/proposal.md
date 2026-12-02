# Proposal

## Why

业务里 agent 通过 tool 送出一个 ticket 后要**长期等待**反馈（可能由人或其他
agent 处理、无超时），而 pi 只有 `idle / streaming` 两个相位，没有"会话正在
等外部反馈"这个状态：等待既无法落进会话、无法被业务查询，反馈回来也没有
"重新进入 ReAct"的受控入口。用阻塞式 executor 等待则会占住 run 导致
`session.isIdle=false`、**挡住 shutdown**，强杀还会在 transcript 里留下
悬空 toolCall 使下一次请求被 provider 拒绝。

## What Changes

- **工具结果携带等待标记**：`ToolExecResult` 新增 `wait: Option<WaitMarker{id,
  payload}>`；`None` 时与现状逐字节一致。桥服务端在把结果回给 pi 之前自行
  写入会话伴生的等待文件——`bridge.ts` 与 pi 核心零改动。
- **会话级持久等待状态**：`App.wait: Option<WaitState>` 作为与 `Phase`
  正交的旁挂标志（`wait ⊥ idle`），真相是 `<session>.wait.json` 伴生文件；
  启动探活后、`tool_execution_end`、会话切换、deliver 四个确定点重读，
  不新增通知通道。**等待不持锁**：run 照常 settle、`isIdle=true`、shutdown
  正常放行（rpc 只看 `isIdle`，对 wait 一无所知）。
- **业务查询与交付**：lib 层提供等待查询与 `deliver(wait_id, 正文)`；embed
  包成 `EmbeddedApp::is_wait() / deliver()`，standalone GPUI 窗口内直调。
  deliver = 清等待文件 → 注入 `[反馈 <id>] 正文`（`streamingBehavior:"followUp"`
  兜底）→ 新 run → 输入解禁；write-ahead 状态 + transcript 查重保证不丢不重。
- **输入闸门（等待期间全禁）**：除滚动与退出外全部交互禁用——编辑、提交、
  斜杠命令、补全、浮层/选择器一并拦截；`ctrl+c`（含双击退出）、`ctrl+d`
  空输入退出、滚动键保持可用。共享层按 `key_intent` 单点拦截（覆盖宿主
  `inject_text`），GPUI 侧在 `route_keystroke` 拦住不经共享层的编辑器通路。
  终端 TUI 打开等待中的会话同样禁入并给出黄条说明。
- **状态与视觉**：状态行在空闲且等待中显示 `◐ waiting <id>`（不掩盖流式/
  空闲区分）；GPUI 输入区置灰 + placeholder；等待置位时关闭已开浮层与补全。
- **GPUI 窗口测试工具 `test_wait`**：非阻塞 executor 立即返回并带 wait
  标记 → 弹出消息框 → 点掉走**真实 deliver**（含注入）→ 模型续跑，覆盖全
  链路；窗口启动读到等待文件时自动弹出同一消息框，可手测"离线 → 启动 →
  注入"路径。既有 `test_msgbox`（阻塞式）保留。
- **不改**：pi 核心、pi RPC 命令表、session JSONL 格式；本能力不提供业务侧
  撤销等待的入口（`clear_wait` 暂不实现）。

## Capabilities

### New Capabilities

- `session-wait`: 会话级持久等待——工具结果的等待标记、伴生文件的写入与
  启动恢复、与 idle 正交且不挡 shutdown 的状态语义、业务查询与 deliver
  注入（含幂等）、测试工具 `test_wait`。

### Modified Capabilities

- `tui-app`: 终端 TUI 在等待期间的输入闸门（编辑/提交/斜杠/浮层全禁、
  滚动与退出白名单、双击 Esc 动作的条件放行）、黄条说明与状态行等待标识。
- `gpui-agent-terminal`: GPUI 路由层的等待闸门（编辑器通路吞键、共享语义
  键放行至共享层）、输入区禁用视觉与状态行等待标识。

## Impact

- **改动文件**：`src/rpc/bridge.rs`（`ToolExecResult.wait`、伴生文件读写、
  当前会话句柄）、`src/app/{mod,view,event}.rs`（`App.wait`、`key_intent`
  闸门、状态行、四个重读点）、`src/app/embed.rs`（`is_wait`/`deliver`）、
  `src/gpui_agent/{terminal,window,message_box}.rs`（路由第三参、`test_wait`、
  启动弹框）。
- **零改动**：pi 核心、`bridge-extension/bridge.ts`（标记不回传 pi）、
  既有测试（`wait=None` 时行为逐字节不变）。
- **依赖**：建立在 `add-tool-bridge`（尚未归档）之上，复用其桥与
  `ToolExecResult`；两变更归档后 `session-wait` 拥有 `wait` 字段语义，
  `tool-bridge` 继续拥有传输与清单注入。
- **边界**：等待状态的持久记忆在离线期间归上层业务（本层只覆盖会话生命周期，
  会话文件删除即随之消亡，不留孤儿账）。
