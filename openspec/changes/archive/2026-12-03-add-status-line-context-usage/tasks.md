# Tasks

## 1. session 层归约（StatsSnapshot 与 auto_compaction）

- [x] 1.1 新增 `StatsSnapshot` 结构与 `SessionState::apply_session_stats(&Value)`（session 层，强类型归约：累计 tokens/cost/contextWindow/contextPercent，缺字段按降级语义处理），配无 TTY 单测覆盖「完整响应 / 缺 contextUsage / percent 为 null / 空对象」四种形态；验证：`cargo test --features gpui-support` 中新单测通过
- [x] 1.2 `SessionState` 新增 `stats: Option<StatsSnapshot>`、`auto_compaction: Option<bool>` 字段（中文文档注释），`apply_get_state` 补取 `autoCompactionEnabled`（缺失保留旧值语义与 `isStreaming` 一致）；验证：单测「get_state 带/不带 autoCompactionEnabled 翻转与保留」通过
- [x] 1.3 `load_messages` 整体重写点清空 `stats`（切会话空窗，D3）；验证：单测「重建后 stats=None、其余字段不受影响」通过
- [x] 1.4 实测 `get_session_stats` 真实响应含 `contextUsage` 字段（design Open Question：用真实 pi 或 probe 抓一次响应归档到 `Docs/rpc-protocol-notes.md`）；若字段缺失，确认降级路径（上下文档隐藏）仍由 1.1 单测覆盖；验证：文档记录响应样例 + 对应单测通过

## 2. 刷新时机接线（app 层）

- [x] 2.1 新增 `AsyncKind::StatsSnapshot` 并接 `spawn_async` 发送 `get_session_stats`；实现 `last_stats_fetch` 节流（≥1s）与 `SendFailed` 静默忽略（不清快照、不弹 notice）；验证：单测「节流窗口内重复触发只发一次 / 失败不清 stats」通过
- [x] 2.2 接刷新边沿：启动握手 `get_state` 成功后、切会话链与 `get_state` 同点、`UiEvent::Rpc` 臂的 `agent_end`/`compaction_end`、`ModelApplied`/`CycleModel` 之后、流式 `message_update` 节流；验证：单测各边沿各发一次 `get_session_stats`（读命令日志断言），且 `load_messages` 重建后旧快照已清
- [x] 2.3 `/settings` 的 autoCompact toggle 成功后同步翻转 `SessionState.auto_compaction`；验证：既有 settings toggle 单测扩展断言 `state.auto_compaction` 已翻转
- [x] 2.4 切会话空窗端到端单测：重建 transcript → 状态行无 totals/上下文档/CH% → stats 响应到达后恢复；验证：`cargo test --features gpui-support` 通过

## 3. 渲染（共享层 `header_line`，双前端同源）

- [x] 3.1 `usage_spans` 改累计语义：`↑↓ R W` 来自 `stats.tokens`、累计 cost 沿用 `fmt_cost`（0 隐藏），`stats=None` 整段隐藏；更新 `view.rs` 既有 header 快照测试的断言（**BREAKING**）；验证：`cargo test` 中 view 层测试通过
- [x] 3.2 新增 CH% 段：由 `state.usage` 计算 `cacheRead/(input+cacheRead+cacheWrite)`，分母 0 或 usage 缺失隐藏；验证：单测「正常95.0% / 分母 0 隐藏 / usage 缺失隐藏」通过
- [x] 3.3 新增上下文档与 `(auto)`：`45.2%/1.0M`、percent null → `?/1.0M`、>70 黄 >90 红、`auto_compaction=Some(true)` 才加后缀、stats 缺失隐藏；验证：单测覆盖 spec 全部 5 个场景（含着色断言）通过
- [x] 3.4 GPUI 侧回归：`gpui_agent/terminal.rs` 状态行快照测试更新为新形态断言，确认「状态行恒为单行」「左段不被 notice 挤出视口」既有测试在左段变宽后仍绿；验证：`cargo test --features gpui-support` 中 gpui 状态行测试通过
- [x] 3.5 窄宽度降级验证：左段满载时 notice 预算收紧不破单行（新增一个窄 cols 快照用例）；验证：新用例通过

## 4. 集成与文档

- [x] 4.1 假 pi 端到端：`agent_end` 后状态行出现累计 totals 与上下文档，`compaction_end` 后 percent 为 null 时显示 `?`；验证：既有假 pi 测试框架新增场景通过
- [x] 4.2 更新 `Docs/tui-usage.md` 状态行布局示例（新四段形态 + 刷新/空窗说明）；验证：文档示例与实现一致，按文档描述可核对
- [x] 4.3 全量门禁：`cargo test --features gpui-support` 全绿 + `cargo clippy --all-targets --features gpui-support` 零告警；验证：两条命令输出无错误无告警

## Workflow follow-up

- 提交前运行 `openspec validate add-status-line-context-usage --strict`。
- 实现完成后走 `/opsx-archive` 归档（主规格 `tui-app` 随归档同步，不手工改 `openspec/specs/`）。
