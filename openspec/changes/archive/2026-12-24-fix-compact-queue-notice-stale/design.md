# Design

## Context

`App.notice` 是状态栏单槽提示（`Option<(String, Color)>`），无 TTL，只能被下一条提示覆盖或显式置 `None`。压缩期提交在 `src/app/mod.rs` 提交分发处写入「压缩进行中，已排队 N 条」黄条，其生命周期本应绑定 `compact_queue`，但两个清理点都只清队列：

- `flush_compact_queue`（`compaction_end` 边沿，`apply_core_event` 调用）：清队列 + 补发 steer prompt，不碰 notice；
- 会话重建清 `compact_queue` 处（`load_messages` 应答臂）：同样不碰 notice。

对照 pi 原生：`queueCompactionMessage` 也 `showStatus("Queued message for after compaction")`，但 `compaction_end` 处理器紧接着写入压缩结果状态，把旧提示顶掉；本仓压缩结果走 transcript 的 `Entry::Notice`（消息区），不经状态栏 notice 槽，所以顶不掉。详见 proposal.md - Why。

## Goals / Non-Goals

**Goals:**

- 排队提示与 `compact_queue` 生命周期一致：队列清空（补发 / 会话重建）即提示消失。
- 清除是条件式的：只动「压缩进行中，已排队」这一条，不误伤压缩期间其它来源的提示。
- ratatui 与 GPUI 双前端一处生效（共用 `App`，无前端分叉）。

**Non-Goals:**

- 不给 `App.notice` 引入来源标签 / TTL 等结构性改造（选项 B）。
- 不新增「已补发 N 条」绿色提示（选项 C）；补发的可见性已由队列行消失 + 消息进入对话流承担。
- 不改变排队、补发 payload、扩展命令例外等既有语义。

## Decisions

**D1：条件清除，文案前缀匹配。**
在 `flush_compact_queue` 与会话重建清队列两处，`notice` 文案以「压缩进行中，已排队」开头时置 `None`。
- 备选 B（notice 加 `NoticeKind` 来源标签，按 kind 清）：精确但触碰 40+ 处赋值与双前端渲染签名，为单条提示引入结构改动，性价比低，否。
- 备选 C（flush 时替换为绿色补发提示）：信息更准但偏离 pi（pi 不显示补发提示），暂不做，可后续单独提。
- 取前缀而非全等：文案含动态条数（「已排队 N 条」），全等匹配会随条数变化失效。

**D2：清除点与 `compact_queue` 清理点一一对应，抽同一助手。**
`flush_compact_queue`（空队列早退，早退前不需清提示——提示只在入队时写入，队列空即无提示可清，但防御性上早退保持原样即可）与会话重建处调用同一小助手（如 `clear_compact_queue_notice`），避免两处复制前缀判断再次漂移。

**D3：不误清的判据即「前缀不符则不动」。**
压缩期间若附件上限、parse_error 等覆盖了 notice，前缀不符 → flush 保留它。这是条件清除的自然属性，无需额外状态。

## Risks / Trade-offs

- [前缀字符串是弱契约：文案改写会静默失效] → 前缀常量与写入点同文件定义，单测断言写入与清除用同一常量；文案改动时测试同步失败。
- [压缩失败 / 中止（`compaction_end` 带 error/aborted）同样走 flush 清提示] → 符合预期：无论成败队列都已处置，提示都应消失；失败本身另有红色错误通知呈现。
- [会话重建清提示可能覆盖刚写入的、属于新会话的提示] → 重建发生在 `load_messages` 应答臂，重建后不会先于其它事件写入新提示；且前缀不符即保留，实际窗口极窄。

## Migration Plan

纯行为修正，无数据/协议迁移。回滚即还原两处清除调用。

## Open Questions

（无）
