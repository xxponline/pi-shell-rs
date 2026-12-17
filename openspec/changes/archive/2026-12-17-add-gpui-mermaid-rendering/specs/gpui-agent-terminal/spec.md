# Spec Delta: gpui-agent-terminal

## ADDED Requirements

### Requirement: mermaid 围栏渲染为矢量图

GPUI 消息区 MUST 把 assistant/user 文本中**顶层** ```` ```mermaid ```` 围栏渲染为矢量图，
绘制尺寸 MUST 适配消息区可用宽度；同一文本中的其它 markdown（含非 mermaid 代码块）渲染
MUST 不受影响。流式过程中围栏未闭合时 MUST 先按原生代码块显示源码，闭合后才出图。

#### Scenario: 正常 mermaid 流程图出图

- **WHEN** assistant 消息含已闭合的 ```` ```mermaid ```` flowchart 围栏
- **THEN** 该位置显示矢量流程图，围栏内的 `graph`/`flowchart` 源码不再以代码块形式显示

#### Scenario: 流式中未闭合的围栏

- **WHEN** 流式消息刚输出 ```` ```mermaid ```` 与部分图源码、围栏尚未闭合
- **THEN** 按原生代码块显示已到达的源码，不渲染半张图、不 panic

### Requirement: 图区域的选区与复制保真

用户选中或复制 mermaid 图所在区域时，MUST 得到原始 mermaid 源码（含围栏与语言标记），
MUST NOT 得到图形的字符转写或空串。

#### Scenario: 复制图区域

- **WHEN** 用户选中消息区的 mermaid 图并复制
- **THEN** 剪贴板内容为 ```` ```mermaid ```` 围栏源码原文，粘贴回可再渲染

### Requirement: 画不了就保留原文的回退语义

当图种不支持、源码解析失败、资源/尺寸超限或图无法在可用宽度内呈现时，MUST 回退为原生
代码块显示源码；回退 MUST NOT 丢内容、MUST NOT panic、MUST NOT 显示残缺的图。

#### Scenario: 不支持的图种

- **WHEN** 围栏内是当前渲染器不支持的图种（如某些图表类语法）
- **THEN** 按原生代码块显示源码原文，界面无错误弹窗、无崩溃

#### Scenario: 畸形源码

- **WHEN** 围栏内 mermaid 源码语法错误
- **THEN** 按原生代码块显示源码原文，不 panic

### Requirement: 渲染结果缓存与流式开销

同一 (源码, 可用宽度, 主题) 的图 MUST 只渲染一次并复用结果；流式每帧推进 MUST NOT 重复
触发渲染。缓存 MUST 有上限或随条目生命周期释放，MUST NOT 无界增长。

#### Scenario: 流式推进不重渲染

- **WHEN** 含 mermaid 图的消息在流式中连续多帧推进（图源码已闭合且未变化）
- **THEN** 该图只渲染一次，后续帧复用缓存结果

### Requirement: 主题切换一致性

图的配色 MUST 跟随 gpui 当前主题；主题切换后 MUST NOT 漏出旧主题的渲染结果，
MUST NOT 因主题切换 panic 或改变图的几何布局以外的内容。

#### Scenario: 运行时切换主题

- **WHEN** 消息区已有渲染出的 mermaid 图，用户切换 gpui 主题
- **THEN** 该图按新主题重新着色（或以含主题的缓存键重渲染），无旧配色残留

### Requirement: 特性门控与范围边界

`gpui-support` 关闭时构建 MUST NOT 依赖任何 mermaid 渲染库，产物行为与本变更前一致；
终端 TUI（ratatui 路径）与 embed 管线渲染同一会话时 MUST 保持既有行为（mermaid 仍按源码
代码块显示），MUST NOT 受本变更影响。

#### Scenario: 默认构建不带新依赖

- **WHEN** 以不带 `gpui-support` 的默认构建编译并运行终端 TUI
- **THEN** 依赖树不含 mermaid 渲染库，含 mermaid 的会话仍按代码块显示源码

#### Scenario: 两条渲染路径互不影响

- **WHEN** 同一会话分别在终端 TUI 与 gpui 窗口打开
- **THEN** 终端 TUI 显示源码代码块，gpui 窗口显示矢量图，各自行为稳定
