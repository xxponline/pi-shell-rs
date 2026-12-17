# Spec Delta

## ADDED Requirements

### Requirement: skill 调用消息块语义对齐

GPUI 消息区 MUST 与终端 TUI 同语义渲染 skill 调用用户消息：整条匹配 pi skill 块格式时渲染独立可折叠块，折叠态显示单行 `[skill] <name> (ctrl+o to expand)` 并隐藏技能正文，展开态显示 `[skill]` 标签与含名称标题的 markdown 技能正文；尾部用户文本 MUST 作为独立普通用户消息渲染；未匹配消息保持既有用户消息渲染。块 MUST 默认折叠、随全局 `ctrl+o` 切换并清除单块状态、支持左键单块切换（不应误触拖选）。折叠态 MUST NOT 将隐藏正文纳入渲染或 mermaid 缓存；条目高度估算 MUST 按生效展开态区分。

#### Scenario: 折叠与展开渲染

- **WHEN** 会话包含整条匹配 pi skill 块格式的用户消息，默认折叠后按 `ctrl+o` 展开
- **THEN** 折叠态显示 `[skill] <name> (ctrl+o to expand)` 且不含技能正文，尾部用户文本独立可见；展开态显示 `[skill]`、名称标题与 markdown 技能正文

#### Scenario: 单块点击与全局联动

- **WHEN** 左键点击一个 skill 调用块，或点击切换后按 `ctrl+o`
- **THEN** 点击仅切换该块展开/收起且不改变全局开关；`ctrl+o` 使全部 skill 块跟随新全局状态并清除单块独立状态

#### Scenario: 折叠态隐藏正文不参与渲染

- **WHEN** skill 正文含 mermaid 围栏且块处于折叠态，随后展开
- **THEN** 折叠态不渲染该围栏且不将其纳入 mermaid 缓存；展开态按现有 markdown/mermaid 语义渲染

#### Scenario: 高度估算跟随生效展开态

- **WHEN** 同一 skill 调用用户条目分别处于折叠态与展开态
- **THEN** 虚拟滚动高度估算按生效展开态给出不同高度（展开态包含技能正文行），不通过点击改变全局开关

#### Scenario: 非 skill 用户消息行为不变

- **WHEN** 用户消息不匹配 pi skill 块格式
- **THEN** 仍按既有 `You:` 与 markdown 用户消息形态渲染，不出现 `[skill]` 折叠块
