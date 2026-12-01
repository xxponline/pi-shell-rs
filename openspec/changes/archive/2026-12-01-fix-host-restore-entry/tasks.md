# Tasks

## 1. 状态机探活扩字段与计数清点（session-state）

- [x] 1.1 `SessionState` 增加 `pending_count` 字段，`apply_get_state` 扩展
      应用 `isStreaming`（→phase）、`isCompacting`（→compacting）、
      `pendingMessageCount`（→pending_count），缺失字段保留既有值；
      验证：新增单测——三字段应用生效、缺字段不覆盖旧值（spec:
      应用 get_state 响应 4 个场景）
- [x] 1.2 `load_messages` 重建时清零 `pending_count`（与队列清空同点）；
      验证：单测——预置计数后重建，计数与队列一并清空（spec: 从消息
      快照重建「重复重建替换旧状态」场景断言更新）

## 2. 共享重建臂补清本地压缩排队

- [x] 2.1 `AsyncKind::Messages` 臂增加 `compact_queue.clear()`（与服务端
      队列清空同点，切换链同步对齐 tui-app「旧队列状态被重置」）；
      验证：单测——预置压缩排队后走重建臂，本地排队清空；tui-app 会话
      切换既有测试零改动全绿（spec: 宿主恢复链注入「客户端态为默认」）

## 3. 恢复入口叠加 pi 侧运行态保持

- [x] 3.1 `App::restore_messages` 在共享臂前后保存/回写
      `phase`/`compacting`/`pending_count`（仅此入口，切换链不走）；
      验证：单测——流式中注入后仍为 Streaming、压缩中注入后 compacting
      保持、探活计数注入后存续；直调 `handle_async_data`（切换链路径）
      仍回 Idle/清计数，语义不变（spec: 恢复注入的 pi 侧运行态保持
      4 个场景）

## 4. 迟到事件收束（session/transcript.rs）

- [x] 4.1 新增 `blocks_equivalent` 纯函数（同类型序列、逐块文本全等），
      `on_message_end` 在无在途块且内容与末条 assistant 等价时原地收束
      不新增；验证：单测——迟到 message_end 不产生重复条目、真新消息
      仍正常落条目（spec: 迟到 message_end 不产生重复）
- [x] 4.2 `correct_existing_from_message` 收窄为四分支：在途回填 /
      等价回填 / 非空不等价追加新条目 / 空内容 no-op；验证：单测矩阵
      覆盖四分支（含「turn_end 不改写快照条目」「窗口内完成的消息不
      丢失」两场景），且 text_only/tool_call/steer/follow_up fixture
      离线回放零新增条目、既有 transcript 测试全绿

## 5. 探活 sessionFile 落地与队列计数显示

- [x] 5.1 组件 `build` 把 probe 的 `sessionFile` 落到 `App::session_file`
      （与启动探活同源逻辑）；验证：GPUI 测试——from_parts 携带
      sessionFile 构造后 `/export` 不再报「无当前会话文件」，会话列表
      当前标记生效（spec: 构造即带会话文件）
- [x] 5.2 `view::queue_lines` 增计数行：内容队列全空且 `pending_count>0`
      时渲染 `…N pending`，内容非空/计数为 0 时不显示；验证：单测——
      计数行渲染、`queue_update` 内容到达后让位、清零后消失（spec:
      队列条可见「探活计数呈现」「内容到达取代计数」）

## 6. 恢复入口收尾（BREAKING 签名）

- [x] 6.1 `GPUIAgentTerminal::restore_messages` 改签名收
      `cx: &mut Context<Self>`，依次：共享臂+叠加（任务 3）、
      `refresh_completion`、`sync_scroller`、`scroll_to_end`、
      `cx.notify()`；验证：GPUI 测试——注入即 render_frame 呈现 40 条
      （无需按键/新事件）、滚动半空且注入前后条目数相同时注入后贴底
      跟随（spec: 恢复注入的渲染收尾 2 个场景）
- [x] 6.2 更新既有 restore 测试与调用点至新签名，补「压缩中注入后仍
      本地排队」「构造即知流式与压缩」两条 GPUI 场景测试；
      验证：`cargo test --features gpui-support` 中 restore 相关测试
      全绿（spec: 构造即知流式与压缩、压缩中注入后仍本地排队）

## 7. 回归矩阵

- [x] 7.1 `cargo test`（默认构建）全绿，既有测试零语义改动；
      验证：命令通过
- [x] 7.2 `cargo test --features gpui-support` 全绿；验证：命令通过
- [x] 7.3 `cargo clippy --all-targets` 零告警；验证：命令通过
- [x] 7.4 `openspec validate fix-host-restore-entry --strict` 通过；
      验证：命令通过

## Workflow follow-up

- 归档本变更（openspec archive），确认 `gpui-agent-terminal` 与
  `session-state` 规格同步。
- 下游 balabala-agent-gui pin 跟进：恢复链调用点补 `cx` 参数（宿主仓
  变更，不在本仓）。
