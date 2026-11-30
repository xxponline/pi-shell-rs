# Proposal

## Why

宿主（balabala-agent-gui）的重连恢复链要在组件挂载后把会话的**全量历史**
灌进组件——`get_state` + `get_messages` 整快照重建（本仓 add-host-embed
design 明确："恢复链由宿主在重连时驱动……组件只提供状态整体重放的入口
复用（`load_messages` 已存在）"）。但宿主形态实际**没有**整体重放入口：
`from_parts` 只经 `apply_get_state` 注入探活元数据（model/thinkingLevel/
sessionName），`load_messages` 只在组件内部经私有回报通道可达（切换链
`UiEvent::AsyncData{Messages}` → `App::handle_async_data`，宿主拿不到
`ui_tx`）。宿主拿到 `get_messages` 响应后无处注入——只能把快照翻译成
伪事件重放（不幂等、bash 历史无法重建、窄窗重复竞态），与"整体重建
（幂等）"的恢复契约相悖。add-host-embed 的 Non-Goal 承诺的入口从未开出来。

## What Changes

- `GPUIAgentTerminal` 新增宿主恢复链入口 `restore_messages(&mut self, data)`：
  接收 `get_messages` 原始响应载荷，整体重建 transcript 并把客户端态复位
  默认——语义与切换链后半段（`AsyncKind::Messages` 臂）**同一实现路径**
  （不复制语义）。`AppState` 同名助手承接复位副作用（输入历史重建、
  预览清、滚动复位、thinking 覆盖表清）。
- 不动事件订阅、归约泵与两条构造路径的其余行为；仍在 `gpui-support`
  特性门内，默认构建零影响。

## Capabilities

### Modified Capabilities

- `gpui-agent-terminal`：新增"宿主恢复链注入（整体重建）"一条需求；
  既有需求不变。

## Impact

- **代码**：`src/app/mod.rs`（`AppState::restore_messages` 助手）、
  `src/gpui_agent/terminal.rs`（组件入口 + 测试）。
- **依赖**：无新增。
- **下游**：balabala-agent-gui 的 `embed-gpui-agent-terminal` 变更以本变更
  归档发版为前置，pin 跟进后接恢复链（3.3/3.4）。
