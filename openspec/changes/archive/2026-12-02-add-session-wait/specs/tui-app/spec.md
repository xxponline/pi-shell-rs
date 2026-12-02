# Spec Delta

## ADDED Requirements

### Requirement: 等待期间输入闸门

会话处于等待时，输入编辑、提交、斜杠命令、补全菜单与浮层/选择器入口 MUST 被
拦截：被拦截的提交 MUST 不发出任何命令、MUST 不清空输入，并 MUST 给出说明
等待状态的提示；消息区滚动与退出 MUST 不受影响。

#### Scenario: 等待中提交被拦

- **WHEN** 等待期间键入文本并回车
- **THEN** 没有 `prompt` 发出，输入框内容不变，出现等待状态说明提示

#### Scenario: 等待中开浮层被拦

- **WHEN** 等待期间按 `ctrl+l` 或输入以 `/` 开头的命令
- **THEN** 浮层不打开、命令不发送，并给出等待状态说明

#### Scenario: 等待中滚动照常

- **WHEN** 等待期间按 PageUp/PageDown 或触发滚动
- **THEN** 消息区照常滚动

### Requirement: 等待期间双击 Esc 不打开入口

等待期间 500ms 内第二次 Esc MUST 不执行 `doubleEscapeAction` 的打开动作：
`tree` 与 `fork` MUST 被拦截并给出等待状态说明，`none` 保持无操作。等待期间
的退出仍 MUST 可经 `ctrl+c` 双击与空输入 `ctrl+d` 完成。

#### Scenario: 动作为 tree 被拦

- **WHEN** 设置为 `tree` 且等待期间双击 Esc
- **THEN** 会话树不打开，给出等待状态说明

#### Scenario: 退出路径保持

- **WHEN** 等待期间双击 `ctrl+c`，或输入为空时按 `ctrl+d`
- **THEN** 程序正常退出

### Requirement: 状态行等待标识

空闲且处于等待时，状态行 MUST 显示等待标识（形如 `◐ waiting <等待标识>`）；
会话处于流式时 MUST 仍显示流式标识，等待 MUST NOT 掩盖流式与空闲的区分。

#### Scenario: 等待中显示等待标识

- **WHEN** 会话空闲且处于等待
- **THEN** 状态行显示含等待标识的等待状态段

#### Scenario: 流式优先显示流式

- **WHEN** 等待已置位但会话仍在流式
- **THEN** 状态行仍显示流式标识
