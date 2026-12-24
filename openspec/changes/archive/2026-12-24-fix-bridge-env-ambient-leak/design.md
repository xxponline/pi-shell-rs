# Design

## Context

`Transport::spawn_rpc_with`（`src/rpc/process.rs`）是全部 pi 子进程 spawn 的唯一收口：`spawn_rpc` / `spawn_rpc_in` / `RpcClient::spawn_with` / embed `EmbeddedApp::spawn` 都经它。当前实现对 `env` 参数只做 `cmd.env(key, value)` 逐对追加，从不剔除——子进程继承宿主进程全部 ambient 环境。

后果：宿主 shell 若残留 `PI_SHELL_TOOL_BRIDGE_ADDR/TOKEN`（本机实测：另一项目的桥进程把 env 对导出进了 shell，且该桥至今存活在 127.0.0.1:50316），**未注入工具的 pi 子进程会带着它启动**，扩展一旦加载就可能连上不属于本会话的桥。`tool_injection_reaches_child_argv_and_env` 的「桥 env 必须为空」断言因此在污染环境下打红——它断言的正是本缺陷。详见 proposal.md - Why。

变量名常量已存在：`crate::rpc::bridge::ENV_BRIDGE_ADDR` / `ENV_BRIDGE_TOKEN`（`process.rs` 测试代码已在引用，同 crate 无依赖方向问题）。

## Goals / Non-Goals

**Goals:**

- pi 子进程看到的桥连接环境**只由本次启动决定**：注入 = 本次桥的 addr/token；未注入 = 干净（ambient 残留被剔除）。
- 单点修复：落在 `spawn_rpc_with`，所有 spawn 路径自动生效。
- 污染环境下的既有测试转为稳定通过，并有直接回归单测。

**Non-Goals:**

- 不做通用环境沙箱/白名单（只清本仓定义的两个桥变量）。
- 不改注入语义、变量名、env 叠加顺序之外的任何 spawn 行为。
- 不处理宿主 shell 环境本身的清理（那是用户环境问题，不是代码问题）。
- 不改 `tool-bridge` 其余要求（清单走桥、鉴权、注入点在宿主侧等）。

## Decisions

**D1：在 `spawn_rpc_with` 里先 `env_remove` 两个桥变量、再应用调用方 `env` 对。**
- 顺序即语义：remove 打底 → 追加本次值。未注入（`env` 空）→ 子进程读不到；注入 → 只有本次值，ambient 同名值被覆盖。
- 备选（仅在 `env` 为空时 remove）：行为等价但代码多一个分支，且「注入时 ambient 被覆盖」这一半没有显式表达，靠 `cmd.env` 恰好覆盖的巧合。选先 remove：一条路径、语义自明。
- 备选（`Command::env_clear` 后全量重建）：过激——子进程需要 PATH、HOME、PI_BIN 等全部继承环境，重建清单不现实也易碎。

**D2：剔除清单用常量数组收敛为一处。**
`[ENV_BRIDGE_ADDR, ENV_BRIDGE_TOKEN]` 定义在 `spawn_rpc_with` 内（或紧邻），新增桥连接变量时只改一处。不引入「所有 `PI_SHELL_*` 前缀清扫」——前缀通杀可能误伤未来与桥无关的变量。

**D3：回归单测直接在测试进程 set ambient 变量后 spawn。**
用 `std::env::set_var`（Rust 2024 unsafe）注入 ambient，spawn 假 pi dump 桥环境，断言落盘为空/为新值，测完 `remove_var` 还原。这正是污染现场的最小复现，不依赖开发机 shell 是否干净。

## Risks / Trade-offs

- [`env_remove` 影响所有 spawn 路径，若有调用方依赖 ambient 桥变量] → 仓库内无此用法（桥变量只由 `env_pairs` 生成、经 `spawn_rpc_with` 传入）；grep 确认无 `set_var` 桥变量的测试。
- [测试 set_var 与并行测试竞态（同进程其它测试读环境）] → 桥变量无其它读者；单测串行度由 cargo test 隔离线程池兜底，且测后 `remove_var` 还原。既有 `PI_RUST_TUI_*` 测试已同模式。
- [Windows 环境块差异] → `env_remove` 是 `std::process::Command` 跨平台 API，无平台分支。

## Migration Plan

纯行为修正，无数据/协议迁移。回滚即还原 `spawn_rpc_with` 内两行 remove。

## Open Questions

（无）
