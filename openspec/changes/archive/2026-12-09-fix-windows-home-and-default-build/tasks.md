# Tasks

## 1. 家目录求值（sessions + settings 同源）

- [x] 1.1 在 `src/app/sessions.rs` 抽出纯函数 `resolve_home`（环境读取
      注入 + 候选判定分离）：POSIX 取 `$HOME`；Windows 依次
      `$HOME`（绝对且非盘根相对才采信）→ `$USERPROFILE` →
      `$HOMEDRIVE`+`$HOMEPATH`，全缺回退 `"/"`——验证：
      `cargo test` 新增单测覆盖「无 HOME 落 USERPROFILE」「MSYS 形式
      `/c/Users/u` 被拒并回退」「`C:\Users\u` 形式 HOME 被采信」
      「全候选缺失回退盘根」四分支全绿
- [x] 1.2 `home_dir()` 改为调 `resolve_home`，`settings_io.rs` 的
      `settings_file_path()` 改为复用同一 `home_dir()`（删除其独立的
      裸读 `HOME` 与 `"."` 回退）——验证：新增单测断言会话根与
      settings 路径基于同一 `HOME`（同源），且 `cargo test` 全绿
- [x] 1.3 POSIX 行为回归确认——验证：`cargo test` 中既有的
      `resolve_priority_env_settings_default`、`settings_session_dir_reads_and_falls_back`
      等目录解析测试不改断言即通过

## 2. 拆失配编译门（列 A 恢复）

- [x] 2.1 移除 `apply_core_event`（`src/app/mod.rs:3019`）的
      `#[cfg(feature = "gpui-support")]`，注释改为「ratatui/GPUI 双前端
      共用入口」——验证：`cargo check`（不带特性）零错误，E0599 消失
- [x] 2.2 核对其余同款门（`preview_ctx` 604 / `thinking_expanded_effective`
      1622 / `status_grid_line` 3066 / `queue_grid_lines` 3086 /
      `widget_lines` 3100）：被默认构建引用的一并拆门，仅 GPUI 渲染用的
      保留——验证：`cargo check` 通过且 `cargo clippy --all-targets`
      无 dead_code 新增告警
- [x] 2.3 同批检查测试代码对门内函数的引用（`mod.rs:7474+` 直调
      `apply_core_event` 的用例）——验证：`cargo test`（不带特性）
      编译并全绿

## 3. 双列验收与文档

- [x] 3.1 列 A 全量：`cargo test` + `cargo clippy --all-targets`——
      验收口径（选项 1，2026-12-08 确认）：**零新增失败 + clippy 零告警**。
      实测：clippy 0 警告；失败集合与基线（3767034 worktree）diff 后
      仅存 335f127 新增测试的同款平台失败与 1 个 worktree cwd 假象，
      本 change 零新增（另：119 个既有失败均为假 pi `.sh` 脚本无法在
      Windows 执行，已另行立案）
- [x] 3.2 列 B 全量：`cargo test --features gpui-support` +
      `cargo clippy --all-targets --features gpui-support`——同口径：
      clippy 0 警告；215 失败与列 B 基线 diff 零新增（同款平台根因）
- [x] 3.3 Windows 实机冒烟：PowerShell（无 `$env:HOME`）里
      `cargo run --features gpui-support` → `/reload` 通知条显示
      `C:\Users\<user>\.pi\agent\sessions`（不再是 `/.pi\...`），
      `/resume` 列出 `--D--pi-shell-rs--` 下 4 个历史会话
- [x] 3.4 `Docs/tui-usage.md` 已知差异节补一条 Windows 家目录解析说明
      （与 pi `os.homedir()` 对齐；无 `$HOME` 环境可用）——验证：
      文档条目与实现行为一致
- [x] 3.5 `AGENTS.md`「提交前」命令补列 A 裸跑（`cargo check` /
      `cargo test` 不带特性）——本次 E0599 回归正是只跑列 B 的流程盲区
      漏进来的；验证：AGENTS.md 命令清单含无特性 `cargo check`，且说明
      与 `Docs/tui-usage.md` 双矩阵一致

## Workflow follow-up

- 实现完成后跑 `openspec validate fix-windows-home-and-default-build --strict`。
- 归档走 `/opsx-archive`（同步主规格到 `openspec/specs/`）。
