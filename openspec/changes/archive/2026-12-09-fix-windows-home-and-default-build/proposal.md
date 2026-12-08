# Proposal

## Why

Windows 上 `/resume` 会话列表恒为空：`home_dir()` 只读 `$HOME`，而 `$HOME`
不是 Windows 标准变量（PowerShell/cmd 默认没有，注册表也未设置），缺失时回退
`"/"` 把会话根算成 `<盘符>\.pi\agent\sessions`——目录不存在，选择器永远显示
"(无会话)"。pi（Node `os.homedir()` → `USERPROFILE`）不受影响，会话一直正常
写在 `C:\Users\<user>\.pi\agent\sessions`，同一台机器上一好一坏。实测
`/reload` 通知条显示 `sessions: /.pi\agent\sessions`，坐实根因。

同时 HEAD（335f127）存在默认构建编译回归：ratatui 事件循环改调
`apply_core_event`，但该函数仍带 `#[cfg(feature = "gpui-support")]` 门，
列 A `cargo check`/`cargo test` 直接 E0599 失败，挡住了上述问题的验证与修复。

## What Changes

- **家目录解析对齐 pi**：`home_dir()`（`src/app/sessions.rs`）与
  `settings_file_path()`（`src/app/settings_io.rs`）不再裸读 `$HOME`——
  Windows 上按 `HOME`（若为有效绝对路径）→ `USERPROFILE` →
  `HOMEDRIVE`+`HOMEPATH` 顺序解析，与 pi `os.homedir()` 语义对齐；
  POSIX 行为不变。
- **MSYS/相对形式兜底**：`$HOME` 为 MSYS 形式（`/c/Users/...`）或其它
  盘根相对形式时不得作为家目录使用（在 Windows 上会解析到当前盘根），
  逐级回退到 `USERPROFILE`。
- **拆掉失配的编译门**：移除 `apply_core_event` 上的
  `#[cfg(feature = "gpui-support")]` 与已失效的"仅 GPUI 前端入口"注释
  （该函数现为 ratatui/GPUI 双前端共用入口），恢复列 A 默认构建可编译；
  同批核对其余同款门（`preview_ctx`/`thinking_expanded_effective`/
  `status_grid_line`/`queue_grid_lines`/`widget_lines`）是否亦被默认构建
  引用，避免同批回归残留。
- **提交前流程补列 A**：`AGENTS.md` 提交前命令补不带特性的
  `cargo check`/`cargo test`（本次回归正是只跑列 B 的盲区漏进来的）。
- 不含 `--cwd`/进程 cwd 与 pi 会话 cwd 不一致的列表作用域问题（本次
  诊断确认非主因，已另行立案 change `fix-resume-list-cwd-scope`）。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `session-management`: 会话列表目录解析需求中 `~/.pi/agent/sessions` 的
  家目录求值在 Windows 上的确定语义（与 pi 同源；`$HOME` 缺失/非绝对/
  MSYS 形式时的回退顺序），并补"PowerShell 等无 `$HOME` 环境下列出历史
  会话"场景。
- `tui-app`: `~/.pi/agent/settings.json`（doubleEscAction 等全局设置读写）
  的家目录求值同享上述 Windows 语义，避免设置文件与会话目录指到不同家
  目录。

## Impact

- 代码：`src/app/sessions.rs`（`home_dir`/`resolve_from`）、
  `src/app/settings_io.rs`（`settings_file_path`）、`src/app/mod.rs`
  （`apply_core_event` cfg 门及其同批门）。
- 行为：Windows 上 `/resume`、`/reload` 通知、settings 读写恢复正确；
  POSIX 构建行为不变。
- 构建：列 A（默认特性）`cargo check`/`cargo test` 恢复全绿；列 B
  （`gpui-support`）保持全绿。
- 风险：家目录回退顺序改变仅影响 Windows；需单测钉住各回退分支与
  "非绝对 `$HOME` 不采用"的判定。
