# Tasks

## 1. spawn 收口剔除 ambient 桥变量

- [x] 1.1 `src/rpc/process.rs` `spawn_rpc_with`：在应用调用方 `env` 对之前，对 `[ENV_BRIDGE_ADDR, ENV_BRIDGE_TOKEN]` 逐个 `cmd.env_remove`，并更新函数中文文档注释（说明「子进程桥环境只由本次启动决定：先剔除再注入」）。验证：`cargo check` 通过。
- [x] 1.2 新增回归单测（同区 `spawn_with_injects_child_environment` 旁）：测试进程 `set_var` 两个桥变量为假值 → `spawn_rpc_with(..., &[])` 拉起假 pi dump 桥环境 → 断言落盘为空 `|`，测后 `remove_var` 还原。验证：`cargo test spawn_strips_ambient_bridge_env` 通过；且**带污染环境跑**（`PI_SHELL_TOOL_BRIDGE_ADDR=x PI_SHELL_TOOL_BRIDGE_TOKEN=y cargo test …`）同样通过。
- [x] 1.3 新增覆盖单测：`set_var` ambient 残留 → `spawn_rpc_with` 注入新 addr/token → 断言落盘为注入值而非 ambient 值。验证：`cargo test spawn_injected_bridge_env_overrides_ambient` 通过（同样带污染环境跑）。

## 2. 既有缺陷测试转绿

- [x] 2.1 验证 `src/app/embed.rs` 的 `tool_injection_reaches_child_argv_and_env` 在污染环境（`env PI_SHELL_TOOL_BRIDGE_ADDR=127.0.0.1:1 PI_SHELL_TOOL_BRIDGE_TOKEN=stale …`）下通过——即「桥 env 必须为空」断言不再依赖宿主 shell 干净。验证：污染环境下 `cargo test tool_injection_reaches_child_argv_and_env` 全绿。

## 3. 双矩阵验收

- [x] 3.1 列 A：`cargo check` + `cargo test` + `cargo clippy --all-targets` 全绿，失败集合与基线 diff 零新增（既有 `probe_failure…` 时序偶发如再现，单跑复核确认非本 change 引入）。
- [x] 3.2 列 B：`cargo test --features gpui-support` 全绿 + `cargo clippy --all-targets --features gpui-support` 零告警。

## Workflow follow-up

- 提交前运行 `openspec validate fix-bridge-env-ambient-leak --strict`。
- 实现完成后 `/opsx-archive` 归档，随归档把 delta 同步进 `openspec/specs/tool-bridge/spec.md`。
