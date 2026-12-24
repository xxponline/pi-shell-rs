# Tasks

## 1. 条件清除助手与补发边沿

- [x] 1.1 在 `src/app/mod.rs` 定义排队提示前缀常量与条件清除助手（`clear_compact_queue_notice`：notice 文案以「压缩进行中，已排队」开头时置 `None`，否则不动），并加中文文档注释（功能/输入/输出三要素）。验证：`cargo check` 通过。
- [x] 1.2 `flush_compact_queue` 调用该助手，使 `compaction_end` 补发清队列时同点清提示。验证：新增单测——压缩期提交产生黄条后触发 `compaction_end`（经 `apply_core_event`）→ 队列空且 `app.notice.is_none()`，`cargo test submit_during_compaction` 系列通过。
- [x] 1.3 补「不误清」单测：排队后先用其它文案（如附件上限黄条）覆盖 notice，再 flush → 队列清空但 notice 保留原文案。验证：该单测通过。

## 2. 会话重建同点清除

- [x] 2.1 会话重建清 `compact_queue` 的同点（`load_messages` 应答臂）调用同一助手。验证：新增单测——排队产生提示后注入 `Messages` 应答 → 队列空且 notice 无排队文案（对齐既有 `session_reload_clears_compact_queue`），`cargo test` 通过。
- [x] 2.2 断言既有测试回归：`submit_during_compaction_queues_locally` 中 flush 后补一条 `notice` 已清断言（原用例只查队列）。验证：`cargo test` 该用例通过。

## 3. 双矩阵验收

- [x] 3.1 列 A：`cargo check` + `cargo test` + `cargo clippy --all-targets` 全绿，失败集合与基线零新增。
- [x] 3.2 列 B：`cargo test --features gpui-support` 全绿 + `cargo clippy --all-targets --features gpui-support` 零告警（GPUI 前端共用 `App`，确认无分叉回归）。

## Workflow follow-up

- 提交前运行 `openspec validate fix-compact-queue-notice-stale --strict`。
- 实现完成后 `/opsx-archive` 归档，随归档把 delta 同步进 `openspec/specs/session-management/spec.md`。
