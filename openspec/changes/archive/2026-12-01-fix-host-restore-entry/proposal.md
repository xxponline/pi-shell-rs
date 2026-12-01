# Proposal

## Why

add-host-restore-entry 归档后的复盘发现"上层注入"契约在宿主形态有六处缺口：
GPUI 滚动真相未复位且入口不触发重绘（规格"贴底跟随/全部渲染"落空）、注入把
进行中的流式 phase 打回 Idle（R1 场景 Esc 无法 abort）、探活快照半边有损
（sessionFile/isStreaming/isCompacting/pendingMessageCount 全丢，/export 失效、
压缩中误提交、队列显示失真）、注入与在途事件竞态的"重复/窜改"负路径无收束、
本地压缩排队未随重建清空、规格措辞与命名漂移。全部收进本变更一次修净。

## What Changes

- **恢复入口收尾（BREAKING）**：`GPUIAgentTerminal::restore_messages` 增加实体
  上下文参数——注入后触发重绘，并把 GPUI 虚拟滚动（组件实际滚动真相）复位到
  贴底跟随；宿主调用点需同步改签名。
- **pi 侧运行态保持**：`get_messages` 快照不携带流式/压缩/待处理计数，恢复
  注入不再把它们打回默认（注入前流式则注入后仍流式，Esc 仍可 abort；压缩中
  提交仍本地排队；探活计数不被注入清掉）；会话切换链的"切换重置"语义保持
  不变——两者在同一重建臂之上以入口层区分。
- **探活快照全字段落地**：`isStreaming`/`isCompacting`/`pendingMessageCount`
  进状态机运行态，`sessionFile` 落到会话文件（宿主形态 `/export`、会话列表
  当前标记、删除保护恢复可用）；队列条在内容未到达时以待处理计数呈现。
- **迟到事件收束**：注入后到达的 `message_end`/`turn_end` 不产生重复条目、
  不改写快照既有条目；被注入窗口吞掉的已完成消息由随后到达的权威事件补回。
- **本地压缩排队随重建清空**：清在共享重建臂（切换链同步对齐 tui-app 既有
  "旧队列状态被重置"规格），恢复链经复用同一臂获得该行为。
- **规格措辞与命名漂移修正**：明确"展开开关回默认"指单卡覆盖表、澄清"已知
  缺口"指重连前浏览位置不保留、设计文档不再沿用 AppState 旧名。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `gpui-agent-terminal`：恢复链注入需求增补（排队清空涵盖本地压缩排队、
  措辞澄清）；新增恢复注入的渲染收尾、流式相位保持、迟到事件收束三条需求；
  探活快照注入需求扩到全字段；队列条可见需求增补待处理计数呈现。
- `session-state`：应用 get_state 响应需求扩到 isStreaming/isCompacting/
  pendingMessageCount（字段缺失保留既有值语义不变）。

## Impact

- **代码**：`src/gpui_agent/terminal.rs`（入口签名 +cx、重绘与滚动复位、
  探活 sessionFile 落地、负路径测试）；`src/app/mod.rs`（restore 包装层相位
  保持与补全刷新、共享重建臂清 compact_queue、队列条计数装配）；
  `src/session/transcript.rs`（apply_get_state 扩字段、message_end 等价收束、
  turn_end 回填收窄）；`src/app/view.rs`（队列条计数行）。
- **依赖**：无新增。
- **下游**：balabala-agent-gui 的恢复链调用点随签名跟进（BREAKING，pin 跟进）；
  其 R1 集成测试继续钉自愈语义，负路径由本仓单测覆盖。
- **回归网**：默认构建与 `--features gpui-support` 测试矩阵全绿；切换链既有
  测试零语义改动（相位保持/计数呈现只在恢复入口与探活路径生效）。
