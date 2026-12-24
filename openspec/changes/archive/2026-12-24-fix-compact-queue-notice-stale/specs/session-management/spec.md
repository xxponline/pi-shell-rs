# Spec Delta

## MODIFIED Requirements

### Requirement: 手动 compact 流程

`/compact [自定义指令]` MUST 发送 `compact`（可带 customInstructions）；进行中界面 MUST 显示压缩状态（compacting 标志与通知），完成 MUST 显示结果通知（压缩前后 token 量），业务失败（如会话过小）MUST 以红色错误通知呈现。**compaction 期间提交输入 MUST 本地排队而不立即发送**（直接发送会被 pi 拒绝），压缩结束后按序补发，补发的 prompt MUST 携带 `streamingBehavior:"steer"` 以兼容进入流式的情形。**例外**：命中动态扩展命令的输入 MUST 立即发送（pi 的扩展命令执行先于其压缩检查，排队反而会延迟执行）；skill 与模板命令无此例外，仍走排队。压缩期排队写入的状态栏提示 MUST 随本地队列清空（压缩结束补发或会话重建）而消失，且清除时 MUST NOT 移除压缩期间由其它来源写入的状态栏提示。

#### Scenario: 触发与完成通知

- **WHEN** 用户执行 /compact 回车
- **THEN** 界面出现压缩进行中状态，完成后显示含 token 压缩量的结果通知，输入框清空

#### Scenario: 压缩期间排队补发

- **WHEN** compaction 进行中用户输入消息并回车
- **THEN** 消息进入本地队列并可见（不立即发送、不出现红色错误），压缩结束的通知后该消息被自动发出

#### Scenario: 排队提示随补发消失

- **WHEN** compaction 进行中提交消息使状态栏出现「压缩进行中，已排队 N 条」提示，随后压缩结束、队列补发完毕
- **THEN** 本地队列行与状态栏排队提示同时消失，不留陈旧文案

#### Scenario: 不误清其它提示

- **WHEN** compaction 进行中排队后、压缩结束前，另一事件写入了不同文案的状态栏提示（如附件上限黄条）
- **THEN** 压缩结束补发只清空队列，保留该提示不被清除

#### Scenario: 压缩期扩展命令立即执行

- **WHEN** compaction 进行中用户输入已注册的扩展命令 /my-ext 回车
- **THEN** 该行立即作为 prompt 发送（不入本地队列、不出现排队提示），输入框清空

#### Scenario: 压缩失败可见

- **WHEN** compact 返回业务错误（如会话过小）
- **THEN** 红色错误通知显示原因，界面回到空闲

### Requirement: 切换后界面反映新会话内容

任何改变当前会话的操作（switch_session / fork / clone / new_session）成功后，界面 MUST 反映目标会话：消息区替换为目标会话的对话（经 `get_messages` 重建），进行中流式与旧队列状态被重置——包括压缩期本地排队及其状态栏提示，失败（cancelled）时界面保持不变并提示。

#### Scenario: 切换后消息区重建

- **WHEN** 成功切换到含多轮对话的会话
- **THEN** 消息区显示该会话的用户与 assistant 消息（含工具调用块），phase 回到空闲

#### Scenario: 取消操作不改状态

- **WHEN** switch_session 或 fork 返回 cancelled=true
- **THEN** 消息区与状态保持原样，并显示取消提示

#### Scenario: 重建清空排队提示

- **WHEN** 压缩期排队写入状态栏提示后发生会话重建（切换、/new、import 等）
- **THEN** 本地队列清空的同时该排队提示消失，不带入新会话
