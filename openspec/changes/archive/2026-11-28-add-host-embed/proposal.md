# Proposal

## Why

宿主（balabala-agent-gui，gpui-kit 应用）要把 `GPUIAgentTerminal` 直嵌进自己的
dock 面板、替换现有 "ratatui → ANSI → vt100 → 画字符格" 管线，但组件当前的
构造入口 `GPUIAgentTerminal::new()` 按值吃进 `RpcSession`、接管主事件订阅、并在
`on_app_quit` 时关闭会话——这要求**组件拥有 pi 进程的生死**。宿主的会话架构
相反：服务侧（AgentEntity）持有 `RpcSession`，会话必须在 UI 断开后继续执行，
组件只是视图（可销毁、可重连）。构造入口的归属语义与宿主的生命周期模型冲突，
直嵌被卡在这里。

## What Changes

- 新增**宿主形态构造入口**：组件从外部持有的 `RpcSession` 组装——接收路由
  actor 引用、命令句柄与探活快照三件**可 Clone 的值**（无所有权转移、无一次性
  take 语义），组件自行建立事件订阅并启动归约泵；不接管会话生死、不注册
  关闭钩子。
- 现有 `new(session, ...)`（按值接管 + 退出关闭）**保留为独立窗口入口的形态**，
  行为不变；两条构造路径共享同一组件体与渲染面。
- `RpcSession` 暴露路由 actor 引用的只读访问（组装宿主形态入口所需）。
- 新增**会话存活观察口**：同步读取"进程存活 / 已见事件 / 已关闭"三个位，
  供宿主服务侧推导 `starting → running → exited` 三态徽章——宿主不订阅数据面
  事件流（那是组件的地盘），只观察存活位。
- 对共享代码（`rpc/`、`session/`、`app/`）维持**仅加法演进**，既有测试全绿。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `gpui-agent-terminal`：新增宿主形态构造（外部持有会话、组件自订阅、不接管
  生死）与会话存活观察口两条需求；既有"独立窗口运行形态"（组件持有会话、关窗
  回收）保持不变——两条构造路径的退出语义差异成为规格的一部分。

## Impact

- **代码**：`src/gpui_agent/terminal.rs`（新构造入口 + 组装逻辑复用）、
  `src/gpui_agent/actor.rs`（actor 引用访问、liveness 位）、可能的
  `src/lib.rs` 导出调整；全部在 `gpui-support` 特性门内，默认构建零影响。
- **依赖**：无新增（kameo/gpui-kit/tokio 均随既有特性编入）。
- **下游**：宿主 balabala-agent-gui 的直嵌 change 以本变更**归档发版为前置**，
  pin 跟进后开工；本变更不依赖宿主侧任何改动。
- **回归网**：默认特性测试矩阵（`cargo test` / `--features gpui-support`）
  全绿不变；新增宿主形态构造的无头测试。
