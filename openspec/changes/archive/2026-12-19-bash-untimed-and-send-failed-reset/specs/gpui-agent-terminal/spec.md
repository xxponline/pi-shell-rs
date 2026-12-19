# Spec Delta

## ADDED Requirements

### Requirement: !bash 与 TUI 同语义

GPUI 组件提交 `!cmd` MUST 与终端 TUI 走同一无期限等待路径（不受客户端命令超时限制），运行态在结果到达 / 被中止 / 传输中断前保持。bash 来源的异步失败到达时 MUST 与 TUI 同规则复位运行态（清空命令行与输出、尾槽消失）并给出含「bash 执行失败」的失败提示；非 bash 来源的异步失败 MUST NOT 复位 bash 运行态。

#### Scenario: 长命令运行态保持

- **WHEN** 经 GPUI 组件提交 `!sleep 90`，运行时间超过客户端其它异步命令的响应期限
- **THEN** 不出现超时失败提示，尾槽持续显示运行中；结果到达后落条目并复位运行态

#### Scenario: 运行中收到 bash 失败复位

- **WHEN** bash 运行中组件收到 bash 来源的发送/传输失败事件
- **THEN** `bash_running` 复位、bash 命令行与输出清空、尾槽消失，notice 文案含「bash 执行失败」

#### Scenario: 复位后门控解除

- **WHEN** 上述复位后用户在组件中再提交 `!echo hi`
- **THEN** 不再命中「A bash command is already running」门控，命令正常发出并重新进入运行态

#### Scenario: 其它命令失败不复位 bash

- **WHEN** bash 运行中另一条异步命令（如斜杠命令）失败
- **THEN** 仅写入红色失败通知，bash 运行态与尾槽保持不变
