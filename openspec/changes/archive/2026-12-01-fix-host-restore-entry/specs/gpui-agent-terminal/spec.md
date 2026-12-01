# Spec Delta

## MODIFIED Requirements

### Requirement: 宿主恢复链注入（整体重建）

组件 MUST 提供宿主形态的整快照重建入口：接收 `get_messages` 响应载荷，
整体替换会话 transcript 并把客户端态复位到默认（排队消息清空——含服务端
steering/follow_up 队列内容与本地压缩排队、滚动状态复位、工具卡单卡展开
覆盖表回默认、输入历史重建自 transcript、预览与选区文档缓存清空）。
transcript/历史/滚动/预览/选区的重建语义与会话切换链后半段完全一致
（同一实现路径）；工具卡单卡展开覆盖表在其上叠加复位（切换链因 uuid 键
跨会话不撞而不清）。全局展开开关（ctrl+o）与 thinking 全局可见性属用户
偏好，MUST NOT 被注入重置。输入草稿不属快照内容、不被快照覆盖（与切换链
同语义；重连场景下组件为新建，草稿天然为空）。该入口 MUST 幂等（同一载荷
重复注入结果不变）、MUST NOT 重启会话进程、MUST NOT 改变事件订阅与归约泵
的行为。快照不携带瞬时客户端态，注入只能使其回默认，无法还原注入前的滚动
位置与单卡展开选择（已知缺口；重连场景组件为新建时无感）。

#### Scenario: 历史全量重建

- **WHEN** 宿主向一个刚挂载（自订阅已建立）的组件注入携带 40 条消息的
  `get_messages` 响应
- **THEN** 40 条消息全部渲染，会话进程未重启

#### Scenario: 幂等注入

- **WHEN** 同一载荷注入两次
- **THEN** transcript 与单次注入一致（无重复条目）

#### Scenario: 流式中注入后自愈

- **WHEN** 一个 turn 正在流式时组件被注入快照，随后该 turn 的
  `message_end` 携带全量内容到达
- **THEN** 注入瞬间的暂态内容被收束为该 turn 的最终消息，无重复或缺块

#### Scenario: 客户端态为默认

- **WHEN** 组件带滚动偏移与单卡展开覆盖后注入快照
- **THEN** 滚动状态回默认（GPUI 虚拟滚动的贴底跟随由「恢复注入的渲染
  收尾」定义）、单卡展开覆盖表回默认、本地压缩排队清空、输入历史重建自
  transcript（输入草稿不被快照覆盖——与切换链同语义），全局展开开关保持
  注入前值

### Requirement: 宿主形态的探活快照注入

宿主形态构造 MUST 以会话的探活快照初始化组件：模型、thinking 级别、会话名
之外，还 MUST 落地会话文件路径（供 `/export`、会话列表当前标记与删除会话的
当前文件保护）、流式与压缩标志（决定构造后的输入与提交语义）、待处理消息
计数（供队列条计数呈现）；与既有形态对探活快照的应用一致，探活数据缺失字段
MUST 按既有值或默认值处理、不 panic。

#### Scenario: 构造即带会话元数据

- **WHEN** 探活快照携带 model 与会话名，宿主形态构造组件
- **THEN** 状态行立即显示该模型与会话名，无需等待首个事件

#### Scenario: 构造即带会话文件

- **WHEN** 探活快照携带 sessionFile，宿主形态构造组件
- **THEN** `/export` 能定位当前会话文件并完成导出，会话列表标记当前会话，
  删除会话的当前文件保护生效

#### Scenario: 构造即知流式与压缩

- **WHEN** 探活快照携带 isStreaming=true 或 isCompacting=true，宿主形态
  构造组件
- **THEN** 构造后分别按流式（esc 可中断、提交携带 steer）与压缩中（提交
  本地排队）处理，不等待首个事件

#### Scenario: 构造即有待处理计数

- **WHEN** 探活快照携带 pendingMessageCount>0，宿主形态构造组件
- **THEN** 待处理计数被记录，队列条按「队列条可见」的计数规则呈现

### Requirement: 队列条可见

组件 MUST 在输入区上方渲染待处理队列条：`[queued]`（本地排队）、`[steer]`
（steering 队列）、`[queue]`（follow_up 队列）前缀行，最多 2 行、超出显示
`…N more`；队列全空时 MUST NOT 占位。探活得知存在待处理消息
（pendingMessageCount>0）而队列内容尚未到达时，MUST 以 `…N pending` 计数行
呈现；`queue_update` 到达后以内容行为准、计数行消失；计数为 0 或内容非空时
MUST NOT 显示计数行。

#### Scenario: 流式排队可见

- **WHEN** 流式中 alt+enter 提交一条 follow_up
- **THEN** 输入区上方出现 `[queue] ...` 行，队列清空后该行消失

#### Scenario: 探活计数呈现

- **WHEN** 构造探活携带 pendingMessageCount=3，且尚无 `queue_update` 到达
- **THEN** 队列条显示 `…3 pending` 计数行

#### Scenario: 内容到达取代计数

- **WHEN** 计数行在场时 `queue_update` 携带队列内容到达
- **THEN** 计数行消失，以内容前缀行呈现；队列清空后整条队列条消失

## ADDED Requirements

### Requirement: 恢复注入的渲染收尾

恢复注入 MUST 自行完成呈现收尾：注入完成即触发重绘，并把组件实际使用的
滚动状态（GPUI 虚拟滚动）复位为贴底跟随；MUST NOT 依赖后续按键或新会话
事件才能展示快照内容；注入前后条目数相同也 MUST 恢复贴底跟随。

#### Scenario: 注入即重绘

- **WHEN** 宿主对无其它事件在途的组件注入携带 40 条消息的快照
- **THEN** 组件随注入自行重绘，消息区呈现全部 40 条，无需按键或新事件

#### Scenario: 滚动贴底跟随

- **WHEN** 组件滚动停在历史半空处时注入快照（注入前后条目数相同）
- **THEN** 注入后视口贴底并恢复尾随，后续流式内容自动跟随

### Requirement: 恢复注入的 pi 侧运行态保持

`get_messages` 快照不携带 pi 侧运行态，恢复注入 MUST 保持注入前的对应状态：
注入时组件处于流式或压缩中的，注入后 MUST 维持（中断键语义、提交 steer
携带、压缩期本地排队与注入前一致）；探活记录的待处理计数 MUST NOT 被注入
清掉。会话切换链的"切换重置流式、压缩与队列"语义 MUST 不变——相位保持仅
由恢复入口叠加，不改变共享重建臂。

#### Scenario: 流式中注入后仍可中断

- **WHEN** 一个 turn 流式中组件被注入快照
- **THEN** 状态栏仍显示流式，esc 发送 abort 而非空闲无操作，流式中提交
  仍携带 steer

#### Scenario: 压缩中注入后仍本地排队

- **WHEN** 组件处于压缩中时注入快照
- **THEN** 随后的普通提交仍走本地压缩排队，不被 pi 拒绝

#### Scenario: 待处理计数不被注入清掉

- **WHEN** 构造探活记录 pendingMessageCount=3 后随即注入快照
- **THEN** 队列条仍呈现待处理计数（注入不触碰 pi 侧队列）

#### Scenario: 切换链语义不变

- **WHEN** 经会话切换链（非恢复入口）重建状态
- **THEN** 流式相位、压缩标志与队列计数回默认（既有重置语义不变）

### Requirement: 恢复注入的迟到事件收束

恢复注入与在途事件并行处理时，注入后到达的权威收束事件 MUST NOT 与快照
叠加出重复条目、MUST NOT 改写快照中不属于该事件的既有条目：内容与快照
已有条目等价的 `message_end` MUST 原地收束不新增；当前无在途 turn 的
`turn_end` 仅在能确定归属时回填，内容与末条 assistant 不等价时 MUST 追加
为新条目而非改写末条。被注入窗口吞掉的已完成消息由随后到达的携带全量内容
的权威事件补回。

#### Scenario: 迟到 message_end 不产生重复

- **WHEN** 快照已含某 assistant 消息，其 `message_end` 在注入后才被归约
- **THEN** 该消息在 transcript 中只出现一次

#### Scenario: turn_end 不改写快照条目

- **WHEN** 注入后到达的 `turn_end` 携带内容与快照末条 assistant 不等价
  且当前无在途 turn
- **THEN** 快照既有条目内容不变，该消息内容以新条目呈现

#### Scenario: 窗口内完成的消息不丢失

- **WHEN** 一条消息在快照生成后、注入前完成并被消费，其携带全量内容的
  `turn_end` 在注入后到达
- **THEN** 该消息内容出现在 transcript 末尾，而非被改写到既有条目上
