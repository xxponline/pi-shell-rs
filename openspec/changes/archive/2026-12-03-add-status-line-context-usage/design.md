# Design

## Context

状态行由共享层 `view::header_line` 装配，ratatui 与 GPUI 双前端同源消费（GPUI 经 `App::status_grid_line` 转 `GridLine`）。当前用量段取 `SessionState.usage`（每次 `message_update` 覆盖的"上次请求"快照），与 pi footer 的全会话累计语义不一致；上下文档与 `(auto)` 指示完全缺失。

关键前提（探索阶段已核实）：pi 在 `get_session_stats` 响应里直接给出算好的 `tokens`（累计）、`cost`（累计）与 `contextUsage{tokens, contextWindow, percent}`——压缩失效判定、chars/4 尾部估算、system sections 均在 pi 侧完成；`get_state` 给出 `autoCompactionEnabled`（现仅 `/settings` 浮层局部持有，不进 `SessionState`）。本设计因此**不移植估算器**（方案 A 的三个盲区：system 消息未入 transcript、`context_edit` 不跟踪、`usage` 类条目不进累计——全部绕开）。

约束（AGENTS.md）：session 层不依赖终端、app 层不做状态归约；纯逻辑抽成无 TTY 可测函数；每个函数中文文档注释。

## Goals / Non-Goals

**Goals:**
- 状态行与 pi footer 语义对齐：累计 totals、上下文档（含 `?` 降级与阈值着色）、CH%、`(auto)`。
- 数据链路只用已有 RPC（`get_session_stats` / `get_state`），零协议新增。
- 刷新时机可控：边沿触发 + 流式节流，失败保留旧值，切会话清空隐藏。

**Non-Goals:**
- 不移植 pi 的 `estimateTokens` / `estimateProjectedContextTokens`（方案 A，已否决）。
- 不改信息面板（`/info`）行为——它继续按需拉 `get_session_stats`，仅复用响应喂快照。
- 不做 pi footer 的右对齐 model 段、pwd/git 行、provider 前缀（本变更只动 tokens/cost/上下文/指示四段）。
- 不改 GPUI 状态行结构（恒单行、notice 右槽约束照旧）。

## Decisions

### D1：数据落点——`SessionState` 新增两个字段

```rust
/// get_session_stats 快照（累计 totals + 上下文档；None = 未到达/已清空）。
pub stats: Option<StatsSnapshot>,
/// 自动压缩开关（get_state 落入，本地 toggle 同步翻转；None = 未知）。
pub auto_compaction: Option<bool>,
```

`StatsSnapshot { tokens: CumulativeTokens, cost: f64, context_window: u64, context_percent: Option<f64> }`（session 层新结构，`apply_session_stats(&Value)` 从响应归约，缺字段按降级语义处理：`contextWindow` 缺失 → 上下文档隐藏所需形态；`percent: null` → `Some` 快照内保留 null 语义由 `Option<f64>` 表达）。

**理由**：与 `apply_get_state` 同风格，归约在 session 层（app 不做归约）；渲染层只读结构体。**备选**：存 `serde_json::Value` 直通渲染——否决，弱类型边界违反 AGENTS.md（弱类型进、强类型出）。

`apply_get_state` 补取 `autoCompactionEnabled`（与 `isStreaming` 等同点、同"缺失保留旧值"语义）。

### D2：刷新时机——边沿触发 + 流式节流，全部走现有 `spawn_async` 通道

新增 `AsyncKind::StatsSnapshot`（区别于现有喂信息面板的 `AsyncKind::Stats`，避免 seq/浮层耦合；信息面板打开时其响应可顺手写入 `stats` 快照，属实现自由度）。触发点：

| 边沿 | 位置 |
|---|---|
| 启动握手 | `get_state` 成功后（`mod.rs` 探活 Ok 分支） |
| 切会话链 | 与 `get_state` 刷新同点（`SessionSwitched` 链） |
| `agent_end` / `compaction_end` | 事件循环 `UiEvent::Rpc` 臂（与 `flush_compact_queue` 同点） |
| 换模型 | `ModelApplied` / `CycleModel` 处理后 |
| 流式节流 | `message_update` 到达时若距上次请求 ≥1s 则再发（App 侧记 `last_stats_fetch: Option<Instant>`） |

**理由**：复用 `spawn_async` 的 60s 超时 + `RequireSuccess` + `SendFailed` 通道，零新基建。**备选**：常驻轮询线程——否决，浪费且引入新线程预算项（`thread_budget`）。

失败路径：`SendFailed` 对 `StatsSnapshot` 种类**静默忽略**（不清快照、不弹 notice——spec「刷新失败保留旧值」）。

### D3：切会话空窗——重建点清空快照

`load_messages`（transcript 唯一整体重写点）内 `self.stats = None`、`self.usage = None`（已有）。渲染端 `usage_spans`/上下文档对 `None` 直接不产出 span。**备选**：保留旧快照打"过期"标记——否决，旧会话数字挂在新会话状态行上是错误信息（spec 已定：整段隐藏）。

### D4：渲染装配——全部收在 `header_line`，顺序与 pi footer 对齐

```
phase  会话名  thinking:low  model:xxx  ↑1.2k ↓340 R8k W0 CH95% $0.012  45.2%/1.0M (auto)  [status] [notice]
                                              │累计(来自stats)││本地││累计│ │──来自stats──┘ │
```

- 累计段：`stats.tokens` → 复用/改造 `fmt_tokens`；cost=0 隐藏（沿用 `fmt_cost` 语义，但基数变累计）。
- CH%：`state.usage` → `cacheRead/(input+cacheRead+cacheWrite)`，分母 0 隐藏；格式 `CH{n:.1}%`。
- 上下文档：`stats.context_percent` → `None(null 语义)` 显示 `?`，`stats` 整体 `None` 隐藏；颜色阈值 >70 黄 / >90 红（ratatui `Color::Yellow/Red`，GPUI 经 `to_hsla`——`header_line` 产 span，双端自然生效）。
- `(auto)`：`auto_compaction == Some(true)` 追加。
- 宽度：`header_line` 已按 `width` 截断 notice/status；左段变宽后 GPUI notice 预算（`cols - status_line.width() - slack`）自动收紧——无需新逻辑，但窄终端下 notice 更早截断，属已接受的单行约束代价。

**备选**：新增独立"上下文条"渲染在状态行之外——否决，spec 限定状态行单行、GPUI 三分区布局不动。

### D5：CH% 与累计段的 usage 依赖边界

CH% 取 `state.usage`（易失、切会话清空），累计段取 `stats`（切会话清空、刷新恢复）。两者空窗期表现不同（CH% 恢复需等首个 usage，累计段恢复只需 stats 响应）——spec 已按此分别描述，实现不得把两者绑定为同一开关。

## Risks / Trade-offs

- [数字滞后 ≤1s（流式节流）] → 阈值告警（70/90%）与压缩后 `?` 复位都由边沿触发保证，滞后只影响滚动数字，可接受。
- [刷新风暴：agent_end 与节流窗口同时命中] → 单点 `last_stats_fetch` 节流；**边沿触发（agent_end / compaction_end / 换模型 / 启动 / 切会话）一律 `force` 不受窗口限制**（spec 要求这些边沿必发；每回合至多一次，不构成风暴），仅流式 `message_update` 受 1s 节流。
- [pi 老版本无 `get_session_stats`] → 响应失败走 `RequireSuccess` → `SendFailed` → 静默保留；状态行整段隐藏降级，不 panic（与启动探活失败的既有降级一致）。
- [左段变宽挤占 notice/debug 槽] → 既有预算公式自动收紧；spec「状态行恒为单行」「左段不被挤出视口」两条继续由现有测试守护，新增用例覆盖左段满载时的表现。
- [既有测试断言"上次请求"语义] → 快照类测试随 D4 更新（proposal 已标 **BREAKING**）；`status_line_snapshot_shows_model_and_usage` 等 GPUI 测试同步改断言。

## Migration Plan

单 PR 内完成（session 归约 → 渲染 → 刷新接线 → 测试 → 文档），无数据迁移、无协议变更；回滚即还原该 PR。`Docs/tui-usage.md` 布局示例随代码同改。

## Open Questions

- pi 的 `get_session_stats` 是否在所有受支持 pi 版本都含 `contextUsage` 字段？（探索中实测 fixture 的 `agent_end`/`get_state` 均含 usage，但未对 `get_session_stats` 抓过真实响应）→ apply 阶段首个接线任务用假 pi/真实 pi 各验一次；字段缺失时按"上下文档隐藏"降级，不改 spec。
