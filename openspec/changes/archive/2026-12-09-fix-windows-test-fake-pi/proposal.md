# Proposal

## Why

Windows 上 `cargo test` 双列（默认 / `gpui-support`）合计 119/215 个
失败，根因单一且同族：测试假 pi / 假后端全部是 `#!/bin/sh` 脚本，Windows
的 CreateProcess 无法执行（os error 193）或 `/bin/sh` 不存在（os error 3）。
干净基线（3767034 worktree）实测同样失败——这是**既有平台缺口**，不是
回归，但它使 AGENTS.md 的"双列全绿"提交前契约在开发机（Windows）上永远
无法达成，列 A 的回归检测在本机长期失效（`fix-windows-home-and-default-build`
的 E0599 正是从这个盲区漏进来的）。

## What Changes

- **新增测试专用 Rust 二进制 `fake-pi`**（策略 A，已确认）：跨平台实现
  假 pi 协议，行为用参数/环境变量表达，覆盖现有 5 类脚本语义：
  - `echo`：读 JSONL 行 → 抽 `id` → 回 success（可配 data 载荷、
    按命令类型特判，如 `get_state` 回 `sessionFile`）
  - `replay`：吐固定应答行（`rpc/process`、`rpc/client`、probe 场景）
  - `record`：argv/env/cwd/收到的行落文件（embed pwd.txt、工具注入 dump、
    `recv.log`）
  - `drain`：只读 stdin 不应答（替代直接 `spawn("/bin/sh")` 的哑进程）
  - `emit`：打印固定文本后退出（clipboard 假后端 pbpaste/wl-paste 等、
    external_editor 假编辑器）
- **测试构造点迁移**：~14 个写 shell 脚本的 helper（`wait fake_pi`、
  `embed write_stub`、`commands ctx`、`gpui write_stub`、`probe fake_pi`、
  `clipboard fake_backend`、`external_editor fake_editor` 等）改为传
  行为描述给 `fake-pi`；Unix 与 Windows 同一路径，删除各处
  `#[cfg(unix)] chmod` 分支。
- **POSIX 路径断言修正**：`paste_chain` 断言临时路径以 `/` 开头
  （`mod.rs:10080`），改为平台无关的绝对路径断言。
- **双列验收恢复全绿**：Windows 上 `cargo test` 与
  `cargo test --features gpui-support` 失败数归零，clippy 双列零告警。
- 产品行为变更**仅一处，且是既有 spec 的实现对齐**（迁移后才暴露）：cmd-c
  窗口选区复制分支提到焦点闸门之前——spec `gpui-agent-terminal`「输出区
  可选中可复制 · 跨条目选区」未给复制加焦点前置条件，而 Windows 上拖选
  起点落在消息文本时点击会挪走输入焦点，原实现下选区在手却复制不了；
  选区为空仍放行，其它键路不变，不改任何 spec 条文（故 `skip_specs: true`
  仍成立）；不动 `rpc` 生产代码的 spawn 语义。

## Capabilities

### New Capabilities

（无——测试基础设施，非产品行为）

### Modified Capabilities

（无——`skip_specs: true`）

## Impact

- 代码：新增 `fake-pi` bin target（测试专用，不进产线产物路径）；
  上述 ~14 个测试 helper 与其调用点；`src/app/mod.rs:10080` 断言。
- 构建：`cargo test` 需先构建 `fake-pi`（bin target 随 test profile 构建，
  定位方案见 design D2）；release 产物不受影响（test-only bin 不被
  `cargo run`/默认 run 引用）。
- 验收：双列测试全绿 + clippy 零告警（基线 diff 口径的例外从此消失，
  恢复"全绿"字面口径）；测试运行时间预期下降（Rust 假 pi 启动快于
  每测一个 shell 进程，待实测）。
- 风险：迁移面广（14 处），漏迁一处即该测试仍红——tasks 按构造点逐一
  列条目 + 最终双列全量验收兜底。
