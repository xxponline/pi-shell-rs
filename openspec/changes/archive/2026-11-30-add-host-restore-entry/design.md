# Design

## Context

- add-host-embed 把恢复链整体划给宿主（Non-Goal："组件只提供状态整体
  重放的入口复用（`load_messages` 已存在）"），但实现只开了探活注入
  （`build` → `apply_get_state(probe)`）；`load_messages` 的可达路径是
  组件内部私有回报通道（`UiEvent::AsyncData{Messages}` →
  `App::handle_async_data`），宿主形态拿不到 `ui_tx`，入口实缺。
- 下游宿主的恢复链形状已定（balabala-agent-gui change
  `embed-gpui-agent-terminal` D5）：组件挂载（自订阅建立）→ 宿主跑
  `get_state` + `get_messages` → 整快照注入 → 在途事件与快照应答的
  双通道竞态（R1）靠 `message_end` 全量内容自愈。需要的注入语义 =
  **整体替换**（幂等、无重复）；逐事件重放做不到幂等，也重建不了
  `bashExecution` 历史条目（`finish_bash` 只在命令响应路径可达）。

## Decisions

### D1 入口 = `restore_messages(data)`，复用切换链后半段同一实现

```rust
// app/mod.rs —— 复位副作用的单点（切换链 AsyncKind::Messages 臂同源）
impl AppState {
    pub fn restore_messages(&mut self, data: &serde_json::Value) {
        self.handle_async_data(AsyncKind::Messages, 0, data);
    }
}

// gpui_agent/terminal.rs —— 宿主持实体处的入口
impl GPUIAgentTerminal {
    pub fn restore_messages(&mut self, data: &serde_json::Value) {
        self.state.app.restore_messages(data);
    }
}
```

- **为什么两层**：`AsyncKind` 在私有模块 `app::event`，`AppState` 的复位
  副作用字段（edit_previews/thinking_overrides 等）是模块私有——整体重建
  必须落在 `AppState` 层；组件层只做宿主可达的入口转发（宿主持
  `Entity<GPUIAgentTerminal>`，`update` 内直调）。
- **为什么不直接包 `SessionState::load_messages`**：客户端态复位（滚动/
  展开/输入历史/预览）是切换链重建点的既有副作用，"客户端态为默认"
  是恢复契约的一部分；只包 `load_messages` 会漏一半语义。
- **幂等**：`load_messages` 整体替换天然幂等——同一载荷注入两次结果一致。
- **不开 get_state 侧入口**：探活元数据已由 `from_parts` 的 probe 注入
  （宿主挂载前取新探活即可），不再开第二个口。

### D2 流式中注入的收束语义 = 既有 `message_end` 自愈

整体替换把注入瞬间的在途增量一并抹平（含重建窗口内误入的旧 delta）；
注入后仍在途的 turn 由 `message_end` 全量内容覆写收束——与切换链同款
窗口，不做屏障同步（下游 R1 集成测试钉此语义）。

## Risks / Trade-offs

- [注入与在途事件的双通道竞态] → 整体替换 + `message_end` 自愈（D2）；
  重建窗口内**已完成**消息的误入属窄窗瞬时态，与上游切换链同款，
  记录为已知瞬态。
- [入口仅服务宿主形态] → 接管形态（`new()`）同样可用（同组件体），
  无行为分叉；测试以宿主形态为准（唯一消费方）。
