# Proposal

## Why

嵌入形态的宿主要把 Agent 当**受控后端**用：查当前会话 id、列出可切换的会话、
切换/新建会话、以及把输入锁死让 Agent 只与业务层对话（人不再直接介入）。
这些能力今天只有**人机路径**（斜杠命令 + 会话选择器），非交互宿主拿不到——
选择器要人点、斜杠命令要人敲，而 embed 侧根本没有终端。

同时这些接口在 embed 里**无 UI 可验**，需要一个 standalone 窗口内的测试台，
否则每次改动都得写一次性脚本才能确认接口还活着。

## What Changes

- 新增共享句柄 `HostApi`（`commander` + `session_handle` + `ui_tx` 三原料），
  embed 与 GPUI DebugView **同源调用同一份实现**，不是两套平行逻辑。
- 5 个宿主接口：
  - `lock_input()` / `unlock_input()` —— 非交互接管；输入闸门白名单与
    **等待期间逐字一致**（滚动/退出放行），输入区占位符 `由业务接管中…`。
  - `session_id()` —— 由会话文件名第 2 段派生，纯读零 RPC。
  - `list_session()` —— cwd 作用域（与 `/resume` 选择器同口径）。
  - `switch_session(session_id) -> (bool, reason)` —— id 无效或即当前会话时
    **不发起切换**直接返回 false；否则三连 RPC 后**有界等待**本地会话句柄
    同步（500ms），超时返回 false。
  - `new_session() -> (bool, reason)` —— 同样的严格等待语义。
- **BREAKING** `SessionItem` 增加 `id: String` 字段（由文件名派生，
  `parse_session_file` 内完成，零额外 I/O）。
- GPUI 外围新增 `DebugSubsystem` + `DebugView`：只有按钮/输入框/输出框三种
  控件的通用注册表，由状态行右端新按钮打开；上述 5 个接口在其中各占一组
  测试控件，阻塞类动作起线程回填、渲染线程永不阻塞。

## Capabilities

### New Capabilities

- `host-session-api`: 宿主侧对会话的程序化控制面——查询会话身份与列表、
  切换与新建会话、以及非交互接管（输入闸门）的接口契约与错误语义。
  与 `session-management`（人机路径：选择器/斜杠命令）互补，不重叠。

### Modified Capabilities

- `gpui-agent-terminal`: 增加调试子系统与调试视图（注册表、控件形态、
  入口按钮、阻塞动作异步回填），以及 5 个宿主接口在窗口内的测试通路。

## Impact

- **新增**：`src/app/host_api.rs`（共享句柄与 5 接口实现）、
  `src/gpui_agent/debug/`（DebugSubsystem / DebugView / 入口按钮）。
- **修改**：`src/app/embed.rs`（保留 `commander` 克隆 + 5 个委托方法）、
  `src/app/event.rs`（新增 `SetInputLocked`）、`src/app/mod.rs`
  （`input_locked` 字段 + 闸门条件由 `wait.is_some()` 扩为两者取或）、
  `src/app/sessions.rs`（`SessionItem.id`）。
- **不受影响**：pi 核心零改动、RPC 协议零新增命令、session 归约零改动、
  终端 TUI 人机路径零改动（`/resume` `/new` 行为不变）。
- **隔离**：Debug 全部落在 `gpui-support` 特性门控内，embed 模式对
  `gpui_agent` 保持零引用（现状已成立，本变更不打破）。
