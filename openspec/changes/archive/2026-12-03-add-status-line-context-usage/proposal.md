# Proposal

## Why

状态行缺少 pi 原生 footer 的两块关键信息：**上下文用量**（`45.2%/1.0M`，逼近上下文窗口时的唯一预警）与**自动压缩开关指示**（`(auto)`）；同时已有的 token/费用段语义与 pi 不一致——我们显示"上次请求"用量，pi 显示**全会话累计**，同一个状态行里将出现两种语义的数字。这些是阶段 3 体验对齐的补口，且两块数据在 wire 上均已存在（`get_session_stats` / `get_state`），只是没有落地到状态行。

## What Changes

- 状态行 token/费用段语义从"上次请求用量"改为 **pi 同源的全会话累计**（`↑input ↓output RcacheRead WcacheWrite` + 累计 cost），数据来自 `get_session_stats` 的 `tokens`/`cost`（**BREAKING**：既有状态行快照测试与 `Docs/tui-usage.md` 布局示例随之更新）。
- 状态行新增**上下文档**：`<percent>%/<contextWindow>`，数据来自 `get_session_stats` 的 `contextUsage`（pi 侧完成压缩失效判定与尾部估算，`percent=null` 时显示 `?/<contextWindow>`）；百分比 >70% 黄、>90% 红。
- 状态行新增 **CH%（缓存命中率）** 段：由现有 `state.usage` 本地计算，usage 未到达前隐藏。
- 状态行新增 **`(auto)` 后缀**：`autoCompactionEnabled=true` 时显示，false/未知不显示；该开关从 `get_state` 落入 `SessionState`（此前仅 `/settings` 浮层局部持有），本地 toggle 后同步翻转。
- 新增 `get_session_stats` 快照的**刷新时机**：启动握手后、切会话链、`agent_end`、`compaction_end`、换模型、流式中 `message_update` 节流 1s；刷新失败保留旧值（同会话内滞后 ≤1s）。
- **切会话空窗**：切会话时清空快照，累计 totals 与上下文档整段隐藏，stats 到达即恢复；同会话刷新保留旧值。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `tui-app`：「状态行 tokens 与费用」requirement 从"上次请求 usage"改为"全会话累计 totals"，并新增上下文档、CH%、`(auto)` 后缀、stats 刷新时机与切会话空窗的显示要求（delta spec 覆盖该 requirement 及新增 requirement）。

## Impact

- **代码**：`src/session/transcript.rs`（`SessionState` 新增 `stats` 快照与 `auto_compaction` 字段、`apply_get_state` 补取开关、新增 `apply_session_stats`）；`src/app/view.rs`（`header_line`/`usage_spans` 渲染新形态，ratatui 与 GPUI 双前端同源生效）；`src/app/mod.rs`（刷新边沿接入现有 `spawn_async`/`AsyncKind` 通道，切会话清空快照，settings toggle 同步翻转）。
- **协议**：复用已有 `get_session_stats`、`get_state` 命令，无协议新增。
- **测试**：状态行快照/单测更新（`view.rs` header 测试、`gpui_agent/terminal.rs` 状态行测试）；新增 stats 归约与降级路径单测。
- **文档**：`Docs/tui-usage.md` 状态行布局示例。
- **GPUI 侧**：无独立改动——状态行语义来自共享层 `header_line`，spec「状态行恒为单行」的约束继续生效（左段变宽会自然收紧 notice 预算）。
