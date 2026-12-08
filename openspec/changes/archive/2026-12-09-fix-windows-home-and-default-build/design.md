# Design

## Context

`home_dir()`（`src/app/sessions.rs:164`）与 `settings_file_path()`
（`src/app/settings_io.rs:69`）各自裸读 `$HOME`，回退值分别为 `"/"` 和
`"."`。Windows 上 `$HOME` 非标准变量（实测注册表与 fresh PowerShell/cmd
均无），导致会话根与 settings 路径双双指错；pi（Node `os.homedir()`）读
`USERPROFILE`，故同一机器上 pi 写得进、pi-shell 读不到。实测 `/reload`
通知条 `sessions: /.pi\agent\sessions` 为直接证据。动机详见 proposal.md。

另：HEAD 335f127 把 ratatui `UiEvent::Rpc` 臂改为调用 `apply_core_event`，
但该函数仍带 `#[cfg(feature = "gpui-support")]`（f07b1ff 时代"仅 GPUI
入口"的旧结论），列 A 默认构建 E0599。

约束：`app → session → rpc → pi` 单向依赖；session 层不依赖终端；纯逻辑
抽成无 TTY 可测函数配单测（AGENTS.md）。

## Goals / Non-Goals

**Goals:**
- 家目录求值与 pi 同源，Windows 上 /resume、settings 读写恢复正确。
- 单一求值函数供 sessions 与 settings 共用，消除两处各算一次的分裂风险。
- 列 A 恢复可编译，列 B 不回归；门与调用点失配的同批残留一并清查。
- 回退顺序各分支有纯函数单测钉住。

**Non-Goals:**
- 不改会话列表的项目作用域逻辑（`--cwd`/进程 cwd 与 pi 会话 cwd 不一致
  的环节 B——本次确认非主因，另行立案）。
- 不引入 `dirs`/`home` crate（见决策 D1）。
- 不做 POSIX 行为变更、不做 MSYS 路径到 Windows 路径的翻译。

## Decisions

**D1：自写回退链，不引第三方 crate。**
`dirs::home_dir()` 在 Windows 上读 `USERPROFILE` 但不读 `HOME` 优先级里
的"绝对路径校验"，且引入新依赖需过 Cargo.lock/离线构建面；回退链仅三个
分支、十来行，自写 + 单测成本更低，且能精确表达"`$HOME` 非绝对/盘根相
对则拒绝"这一条 pi 对齐语义（Node `os.homedir()` 对 `$HOME` 的处理在
Windows 上本就不采信非 Windows 形式路径）。

**D2：单一 `home_dir()`，`settings_file_path()` 改调它。**
备选是 settings 侧独立复制回退链——被否：两处一旦漂移就出现"设置在 A
家、会话在 B 家"的分裂（spec 场景"设置与会话同源"直接约束此点）。函数
留在 `sessions.rs`（或提到更底层的共享处），`settings_io.rs` 调用，
依赖方向不变（同在 app 层）。

**D3：判定函数纯净化。**
`resolve_home(env_get: impl Fn(&str) -> Option<String>, cwd_drive: ...) ->
PathBuf` 形态：环境读取与路径判定分离，Windows 回退链在任意平台都可测
（不依赖真跑在 Windows 上），符合"纯逻辑抽成无 TTY 可测函数"。平台差异
用 `cfg(windows)` 只包"候选集合"，判定逻辑（绝对路径、盘根相对拒绝）
跨平台共用。

**D4：拆门而非补调用点门。**
`apply_core_event` 现为双前端共用入口（ratatui 臂与 GPUI 臂同源语义），
在调用点补 `#[cfg]` 会把 ratatui 的 extension_ui_request 分发/compaction
补发/预览钩子/stats 边沿全部退回内联复制——正是 335f127 消除的重复。故
拆函数门、更新注释为"双前端共用"。同批核对其余 5 处同款门
（`preview_ctx`/`thinking_expanded_effective`/`status_grid_line`/
`queue_grid_lines`/`widget_lines`）：被默认构建引用的一并拆，仅 GPUI 渲
染用的保留（当前编译只报一个错，说明其余暂未被引用，但需 clippy 双列
验证确认无新增 dead_code 警告）。

## Risks / Trade-offs

- [拆门后默认构建出现 dead_code 警告] → 双列 `cargo clippy --all-targets`
  （带/不带特性）零告警验收；若某函数拆门后确实无默认调用方，保留其门。
- [`$HOME` 在 Windows 上偶为合法 Windows 形式（如 `C:\Users\u`）] → 判定
  为"绝对路径且非盘根相对"即采信，不因平台臆断拒绝，Windows 形式 `$HOME`
  优先级仍最高（与现行为一致，Git Bash 场景不回归）。
- [回退到盘根是错误掩盖] → 该分支本就是"全候选缺失"的最后兜底，/reload
  通知条如实显示解析结果，可观测；spec 已把"不崩溃 + 如实显示"定为契约。
- [门回归再次发生] → tasks 含列 A/列 B 双列验收；AGENTS.md 提交前命令
  当前只列列 B，属流程盲区（本次先以任务清单兜底，是否改 AGENTS.md 由
  用户决定，不在本 change 内）。

## Migration Plan

纯代码修复，无数据/协议迁移。回滚即 revert 提交。发布面：Windows 用户
升级后 /resume 立即可用；无配置项变化。

## Open Questions

- ~~AGENTS.md 提交前命令是否补列 A？~~ **已决（用户确认补上）**：
  落为任务 3.5，随本 change 一并实施。
- 环节 B（列表作用域用 pi-shell 进程 cwd 而非 pi 会话 cwd）**已另行立案**：
  change `fix-resume-list-cwd-scope`，不在本 change 范围内。
