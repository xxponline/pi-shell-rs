# Spec Delta

## ADDED Requirements

### Requirement: 状态行恒为单行高度

状态行 MUST 恒为单行高：瞬时提示显示在状态行右端，提示文本含换行或超出可用宽度时 MUST 折叠为单行并按可用宽度截断（截断处带省略标记），MUST NOT 撑高状态行、MUST NOT 遮挡输入区；左段（phase、会话名、model、用量等）MUST NOT 因提示被挤出视口。提示文案与颜色仍来自共享层 notice，GPUI 侧 MUST NOT 另存语义副本；无提示时状态行布局与既有行为一致。

#### Scenario: 多行提示不撑高状态行

- **WHEN** 扩展 notify 推送含换行的多行提示（如 `MCP servers need attention:\n  <server>: failed\nRun /mcp to fix.`）
- **THEN** 状态行以单行显示该提示（换行被折叠为行内衔接），状态行高度与无提示时一致，输入区不被遮挡

#### Scenario: 超宽提示按可用宽度截断

- **WHEN** 单行提示宽度超过状态行在左段与栏内边距之外的可用宽度
- **THEN** 提示在可用宽度内截断并带省略标记，状态行仍是单行，左段内容不被挤出视口

#### Scenario: 无提示时状态行不变

- **WHEN** 当前没有瞬时提示
- **THEN** 状态行照常单行显示左段内容，三分区布局与改动前一致
