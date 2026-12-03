# Spec Delta

## MODIFIED Requirements

### Requirement: 状态行 tokens 与费用

状态行 MUST 显示模型名与**全会话累计** token 用量（输入/输出/缓存读/缓存写，形如 `↑1.2k ↓340 R8k W0`）与累计费用（cost），数据 MUST 来自 pi `get_session_stats` 的 `tokens`/`cost`（与 pi footer 同源），并在 stats 刷新后随之更新。费用为 0 或缺失时 MUST 优雅降级（不显示误导值、不 panic）。状态行不再显示"上次请求"的瞬时用量。

#### Scenario: 流式刷新

- **WHEN** message_update 携带新的 usage 且触发的 get_session_stats 响应到达
- **THEN** 状态行的累计 token 数与累计费用随之更新

#### Scenario: 累计 totals 刷新

- **WHEN** get_session_stats 响应到达（刷新时机见「状态行 stats 刷新时机」）
- **THEN** 状态行的累计 token 数与累计费用随之更新，数值随会话推进单调增长

#### Scenario: 无费用信息

- **WHEN** stats 快照缺失（启动后未到达）或累计 cost 为 0
- **THEN** 状态行不显示误导性费用，其余字段正常显示

#### Scenario: 流式中节流刷新

- **WHEN** 流式过程中 message_update 持续到达
- **THEN** stats 刷新最多每秒一次，状态行数字滞后不超过约 1 秒且不产生请求风暴

## ADDED Requirements

### Requirement: 状态行上下文档与自动压缩指示

状态行 MUST 显示上下文档：`<percent>%/<contextWindow>`（如 `45.2%/1.0M`），数据 MUST 来自 pi `get_session_stats` 的 `contextUsage`（压缩失效判定与尾部估算在 pi 侧完成）；`percent` 为 null（压缩后尚无新响应）时 MUST 显示 `?/<contextWindow>`。百分比 >70% MUST 黄色、>90% MUST 红色。`autoCompactionEnabled=true` 时 MUST 在上下文档后追加 `(auto)` 后缀，false 或未知时 MUST 不显示该后缀（开关值来自 get_state 并在本地 toggle 后同步翻转）。CH%（缓存命中率）段 MUST 由最近一次 usage 计算（`cacheRead/(input+cacheRead+cacheWrite)`），usage 未到达时 MUST 隐藏该段。stats 快照未到达或 contextWindow 缺失时 MUST 隐藏上下文档（优雅降级，不 panic）。

#### Scenario: 正常显示与阈值着色

- **WHEN** stats 快照含 percent=45.2、contextWindow=1024000 且 autoCompactionEnabled=true
- **THEN** 状态行显示 `45.2%/1.0M (auto)`，百分比不高亮（未超 70%）

#### Scenario: 高占比告警

- **WHEN** percent=75 或 percent=92
- **THEN** 上下文档分别以黄色、红色显示

#### Scenario: 压缩后未知

- **WHEN** stats 快照的 contextUsage.percent 为 null 且 contextWindow=1024000
- **THEN** 状态行显示 `?/1.0M`，不显示误导性百分比

#### Scenario: 自动压缩关闭或未知

- **WHEN** autoCompactionEnabled 为 false，或 get_state 尚未到达（未知）
- **THEN** 上下文档后不出现 `(auto)` 后缀

#### Scenario: 缓存命中率隐藏与显示

- **WHEN** 最近一次 usage 未到达（如切会话后首个响应前），或 prompt tokens 为 0
- **THEN** CH% 段隐藏；usage 到达后按公式显示（如 `CH95.0%`）

### Requirement: 状态行 stats 刷新时机

状态行累计 totals 与上下文档的数据 MUST 在以下边沿刷新 get_session_stats：启动握手后、切会话链（与 get_state 同点）、agent_end、compaction_end、换模型（set_model/cycle_model 应用后）；流式期间 MUST 节流（≥1s 间隔）随 message_update 刷新。刷新失败或超时 MUST 保留上一次的快照值（同会话内数字略旧但正确），MUST NOT 清空或报错打断界面。

#### Scenario: 回合结束刷新

- **WHEN** agent_end 事件到达
- **THEN** 发出 get_session_stats，状态行 totals/上下文档在响应到达后更新

#### Scenario: 刷新失败保留旧值

- **WHEN** get_session_stats 请求失败（pi 退出前兆、超时）
- **THEN** 状态行保留上一次快照的数字，界面无错误弹条

### Requirement: 切会话空窗隐藏

切换会话（或 new/fork/树导航/import 等 transcript 整体重建）时 MUST 立即清空 stats 快照，状态行的累计 totals 与上下文档整段隐藏，直至新会话的 get_session_stats 响应到达后恢复；CH% 同样因 usage 清空而隐藏。快照缺失期间状态行其余部分（phase、会话名、model、thinking、notice）MUST 照常显示。

#### Scenario: 切会话瞬间

- **WHEN** 切会话链完成 transcript 重建、stats 尚未返回
- **THEN** 状态行不显示旧会话的 totals/费用/上下文档（不出现错误信息），其余字段正常

#### Scenario: 新会话 stats 到达

- **WHEN** 新会话的 get_session_stats 响应到达
- **THEN** 累计 totals 与上下文档恢复显示，数值属于新会话
