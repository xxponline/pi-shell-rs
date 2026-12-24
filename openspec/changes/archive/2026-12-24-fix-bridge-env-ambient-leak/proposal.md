# Proposal

## Why

pi 子进程的 spawn 只做 `cmd.env(k, v)` 追加、从不剔除，子进程继承宿主进程全部环境——一旦宿主 shell 的 ambient 环境里残留 `PI_SHELL_TOOL_BRIDGE_ADDR/TOKEN`（实测：本机有个活着的桥进程把 env 对导出进了 shell），**未注入工具的 pi 子进程会带着陈旧桥地址启动**，可能连上一个不属于本会话的桥；`tool-injection_reaches_child_argv_and_env` 的「桥 env 必须为空」断言正是被这个真实缺陷打红的（干净环境下该测试通过）。

## What Changes

- `Transport::spawn_rpc_with`（`src/rpc/process.rs`，所有 spawn 路径的唯一收口）在注入 env 之前，对桥连接变量（`PI_SHELL_TOOL_BRIDGE_ADDR` / `PI_SHELL_TOOL_BRIDGE_TOKEN`）执行 `env_remove`：**本次未提供的键从子进程环境剔除，提供的键以本次值为准**——子进程看到的桥环境只由本次启动决定，与宿主 ambient 无关。
- 不做通用 env 白名单/沙箱（改动面与风险远超本缺陷），只针对本仓定义的两个桥变量。
- 测试侧：既有「必须为空」断言在污染环境下转为稳定通过；新增回归单测覆盖「ambient 有残留 → 未注入子进程读不到」「ambient 有残留 → 注入值覆盖 ambient」。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `tool-bridge`: 「桥连接信息经环境注入」要求补充——桥连接变量 MUST 完全由本次启动装配决定：注入时子进程只看到本次桥的 addr/token，未注入时即使宿主 ambient 环境残留同名变量也 MUST NOT 传给子进程。

## Impact

- 代码：`src/rpc/process.rs`（`spawn_rpc_with` 单点；`spawn_rpc` / `spawn_rpc_in` / `RpcClient::spawn_with` / embed `EmbeddedApp::spawn` 全部经此收口）。
- 测试：`src/rpc/process.rs` 既有 `spawn_with_injects_child_environment` 同区新增 ambient 残留回归用例；`src/app/embed.rs` 既有 `tool_injection_reaches_child_argv_and_env` 在污染环境下转绿。
- 规格：`openspec/specs/tool-bridge/spec.md` 随归档同步（delta 见本 change `specs/`）。
- 无协议、无 RPC 行为变化；不改 env 变量名与注入语义（仅补「剔除」半边）。
