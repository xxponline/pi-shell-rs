# Spec Delta

## MODIFIED Requirements

### Requirement: 应用 get_state 响应

状态机 MUST 提供把 `get_state` 响应（RpcSessionState）应用到自身的方法：
设置模型标识、会话名与 thinking 级别，并应用 isStreaming（流式相位）、
isCompacting（压缩标志）与 pendingMessageCount（待处理消息计数）；字段
缺失时保留既有值。

#### Scenario: 应用模型与会话名

- **WHEN** 用含 model/thinkingLevel/sessionName 的 get_state 响应调用该方法
- **THEN** 状态中的模型、thinking 级别与会话名被更新

#### Scenario: 缺失字段保留旧值

- **WHEN** 响应缺少 sessionName 字段且状态中已有会话名
- **THEN** 会话名保持不变

#### Scenario: 应用流式与压缩标志

- **WHEN** 用含 isStreaming=true、isCompacting=true 的 get_state 响应调用
  该方法
- **THEN** 相位为流式、压缩标志置位；响应缺少这两个字段时相位与压缩标志
  保持既有值

#### Scenario: 应用待处理计数

- **WHEN** 用含 pendingMessageCount=3 的 get_state 响应调用该方法
- **THEN** 待处理计数记为 3，供上层队列呈现；响应缺少该字段时计数保持
  既有值

### Requirement: 从消息快照重建

状态机 MUST 提供从 `get_messages` 响应（消息数组）整体重建 transcript 的
入口：system 消息跳过，user/assistant 消息映射为对应条目（assistant 内容块
按 content 解析），toolResult 消息按 toolCallId 并入最近的 assistant ToolCall
块；重建后 phase 为 Idle、流式缓冲、队列与待处理计数清空。重建 MUST 可重复
调用（切换会话时以新快照整体替换旧 transcript），输入非法或字段缺失不得
panic。pi 侧运行态（流式、压缩、待处理计数）的注入保持由上层恢复入口叠加，
本重建入口自身语义不变。

#### Scenario: 从快照重建完整对话

- **WHEN** 用含 system/user/assistant/toolResult/assistant 的消息数组调用重建
- **THEN** transcript 依次为用户消息、含工具调用（结果已并入）的 assistant、最终 assistant 文本，phase 为 Idle

#### Scenario: 重复重建替换旧状态

- **WHEN** 已有旧 transcript 时再次用新会话的消息数组调用重建
- **THEN** 旧条目被完全替换，队列、in-flight 与待处理计数清空

#### Scenario: 缺字段与空数组不 panic

- **WHEN** 消息对象缺少 content 字段，或传入空数组
- **THEN** 跳过无法解析的消息、空数组清空 transcript，均不报错
