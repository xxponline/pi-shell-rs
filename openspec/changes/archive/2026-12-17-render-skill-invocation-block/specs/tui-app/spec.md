# Spec Delta

## ADDED Requirements

### Requirement: skill 调用消息块渲染

用户消息文本整条匹配 pi skill 块格式（`<skill name="..." location="...">` 开头、`\n</skill>` 结尾，后可接 `\n\n` 与用户文本）时，消息区 MUST 渲染为独立技能调用块而非直接展示整段文本：折叠态（默认）MUST 显示单行 `[skill] <name> (ctrl+o to expand)` 且 MUST NOT 显示技能正文；展开态 MUST 显示 `[skill]` 标签行与含技能名称标题的 markdown 技能正文。尾部用户文本 MUST 作为独立普通用户消息渲染；不匹配该格式的用户消息 MUST 保持既有渲染行为。

#### Scenario: 折叠态显示单行标签并隐藏正文

- **WHEN** 用户消息为 pi 展开后的 `<skill name="deploy" location="/s/deploy/SKILL.md">...Run the script.</skill>\n\nnow please`
- **THEN** 消息区显示 `[skill] deploy (ctrl+o to expand)`，不显示 `Run the script.` 或原始 `<skill>` 标签，且 `now please` 作为独立用户文本可见

#### Scenario: 展开态显示 markdown 技能正文

- **WHEN** skill 调用块处于展开态
- **THEN** 消息区显示 `[skill]` 标签行、技能名称标题与完整技能正文（markdown 渲染），用户追加文本仍独立可见

#### Scenario: 无尾部用户文本只有 skill 块

- **WHEN** 用户消息只包含 skill 块且无追加文本
- **THEN** 仅渲染 skill 调用块，不产生空的普通用户消息行

#### Scenario: 非 skill 格式保持普通用户消息

- **WHEN** 用户消息含 `<skill` 但整条文本不匹配既定格式（如前后有普通文字或标签畸形）
- **THEN** 该消息按既有普通用户消息行为渲染，不折叠、不隐藏内容

### Requirement: skill 调用块展开切换

skill 调用块 MUST 默认折叠并与全局 `ctrl+o`（工具输出展开开关）联动：按 `ctrl+o` MUST 使所有 skill 块与工具输出一起切换展开/折叠并清除单块独立状态。每个 skill 块 MUST 支持左键点击切换该块展开/收起，点击仅作用于被点块且不改变全局开关或其它块。会话切换或重建 MUST 清除单块状态并恢复跟随全局。skill 块所属用户消息仍 MUST 作为消息边界参与 `ctrl+↑/↓` 跳转，目标为其首行。

#### Scenario: Ctrl+O 全局联动覆盖单块状态

- **WHEN** 单块点击切换后按 `ctrl+o`
- **THEN** 所有 skill 块（与工具卡）跟随新全局状态，单块独立状态被清除；随后单块点击仍可独立切换

#### Scenario: 左键点击单块切换

- **WHEN** 左键点击一个折叠的 skill 调用块
- **THEN** 该块展开显示技能正文，其它 skill 块与全局开关不变；再次点击该块恢复折叠

#### Scenario: 会话重建清除单块状态

- **WHEN** 单块展开后发生会话切换或 `get_messages` 重建 transcript
- **THEN** skill 块不再保留旧单块状态，跟随当前全局展开开关

#### Scenario: 消息边界跳转落在 skill 块首行

- **WHEN** 消息区存在 skill 调用用户条目并触发 `ctrl+↑`/`ctrl+↓` 跳转
- **THEN** 跳转目标落在该用户消息的首行（skill 块首行），且该消息仍计入消息边界

## MODIFIED Requirements

### Requirement: 文本选区与反视频高亮

在消息区**背景**（非滚动条列、非 thinking/工具卡/skill 块组件行、浮层关闭时）
按下左键并拖动 MUST 产生文本选区：以绝对屏行与显示列为坐标、字符粒度
跨行扩展；选中内容 MUST 以反视频（前景/背景互换、其余样式保留）高亮。
无拖动的纯点击 MUST NOT 产生选区。拖拽指针贴近视口上/下缘时 MUST 自动
滚动并让选区随内容延伸，离开边缘或释放后停止。

#### Scenario: 拖拽选区与反视频高亮

- **WHEN** 在消息区背景按下左键并拖过若干行后释放
- **THEN** 拖过的文本以反视频高亮（样式保留、仅前景背景互换）；期间
  从未拖动的纯点击不产生选区

#### Scenario: 边缘拖拽自动滚动

- **WHEN** 按住左键拖拽到视口顶部或底部边缘附近并停留
- **THEN** 消息区自动滚动、选区随滚动继续延伸；离开边缘或释放后停止

### Requirement: 选区优先级与清除

滚动条列按下 MUST 维持滚动条既有语义（优先级高于选区）；点击
thinking/工具卡/skill 块组件行 MUST 照常执行其点击语义并**清除选区**；浮层打开
时 MUST NOT 开始选区。会话切换或重建 MUST 清除选区（选区坐标指向被
替换的内容）。既有滚动条瞬态显隐、卡片/thinking/skill 块单块切换交互 MUST
保持不变。

#### Scenario: 组件与滚动条优先于选区

- **WHEN** 在 thinking/工具卡/skill 块行上按下左键，或在滚动条列上按下
- **THEN** 前者执行组件点击语义并清除既有选区；后者维持滚动条语义，
  均不开始新选区；浮层打开时背景按下不产生选区

#### Scenario: 会话切换清除选区

- **WHEN** 会话切换或重建（get_messages 应答替换 transcript）时存在选区
- **THEN** 选区与高亮立即清除
