# Proposal

## Why

压缩期间提交消息会把「压缩进行中，已排队 N 条」写入状态栏 notice 槽，但压缩结束补发（`flush_compact_queue`）与会话重建清队列两条路径只清 `compact_queue`、不清 notice——队列早已发空，状态栏却永远挂着这条陈旧提示（notice 无 TTL，只能被下一条提示覆盖）。用户在压缩完成后看到的是一条与事实矛盾的状态栏文案。

## What Changes

- `flush_compact_queue`（`compaction_end` 补发边沿）在清空本地压缩队列时，条件清除同源的排队提示：仅当当前 notice 文案以「压缩进行中，已排队」开头时置 `None`，不误伤压缩期间由其它事件写入的提示。
- 会话重建/切换清 `compact_queue` 的同点，同样条件清除该提示（旧会话运行态不带入新会话）。
- 不引入 notice 来源标签等结构性改动（选项 B 被否），不新增「已补发」提示文案（选项 C 暂不做）。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `session-management`: 「手动 compact 流程」要求补充——压缩期本地排队写入的状态栏提示 MUST 随队列清空（补发或会话重建）而消失，且不得清除其它来源的提示；「切换后界面反映新会话内容」中「旧队列状态被重置」明确包含该提示。

## Impact

- 代码：`src/app/mod.rs`（`flush_compact_queue`、会话重建清队列处）；ratatui 与 GPUI 双前端共用 `App`，一处修复两前端生效。
- 测试：`src/app/mod.rs` 既有 `submit_during_compaction_queues_locally` 等用例补断言；新增补发后 notice 清除、压缩期间被覆盖提示不受影响、会话重建清除三类用例。
- 规格：`openspec/specs/session-management/spec.md` 随归档同步（delta 见本 change `specs/`）。
