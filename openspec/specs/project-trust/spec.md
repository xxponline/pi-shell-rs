# project-trust Specification

## Purpose

定义项目信任状态在 pi-shell-rs 内的可见性：由 pi 侧权威取值并主动回报、界面按未信任
才提示的口径显示、状态生命周期随会话重建、以及一次性 `approve` 放行的启动语义。

## Requirements

### Requirement: 信任状态以 pi 侧权威取值为唯一来源

本项目 MUST NOT 在 Rust 侧自行推断项目信任状态（不得复刻资源探测、`trust.json` 祖先
查找或 `defaultProjectTrust` 读取）。信任状态 MUST 取自 pi 进程内扩展可见的权威值
`ctx.isProjectTrusted()`。

#### Scenario: 由 pi 报告取值

- **WHEN** pi 会话启动完成并进入 `session_start`
- **THEN** 注入扩展读到 pi 的当前信任值，而不是壳本地计算的结果

#### Scenario: 会话内信任决策不产生本地推断

- **WHEN** 项目未落盘任何信任记录但 pi 因一次性放行而为信任状态
- **THEN** 报告值为信任，界面不显示未信任提示

### Requirement: 注入扩展无条件报告信任状态

本项目每次拉起 pi 进程（终端 TUI、嵌入形态与独立窗口形态）MUST 注入一个信任报告扩展；
该注入 MUST NOT 依赖工具注入是否启用、MUST NOT 依赖桥是否启动、MUST NOT 因宿主未提供
任何可选配置而缺席。扩展 MUST 只在 `session_start` 事件里取值并回报，MUST NOT 在模块
加载期取值。

#### Scenario: 未启用工具注入仍报告

- **WHEN** 宿主以 `EmbedConfig` 启动且未提供工具注入
- **THEN** 信任报告扩展仍然被注入并被 pi 加载

#### Scenario: 加载期不取值

- **WHEN** pi 正在加载扩展（界面与核心上下文尚未绑定）
- **THEN** 扩展不读取也不回报信任状态，直到收到 `session_start`

### Requirement: 未信任提示以扩展状态格显示

界面 MUST 在未信任时显示一条常驻提示，且 MUST 在信任时不显示任何 trust 提示。提示
MUST 经扩展状态文本通道送达并在状态栏按扩展状态格规则渲染。

#### Scenario: 未信任时显示

- **WHEN** pi 报告的信任状态为未信任
- **THEN** 状态栏出现 trust 状态格文本，且该提示不随其它瞬时提示变化而消失

#### Scenario: 信任时不显示

- **WHEN** pi 报告的信任状态为信任
- **THEN** 状态栏不出现 trust 状态格文本

#### Scenario: 未知状态不显示

- **WHEN** 尚无任何报告（扩展未加载、启动未完成或对端不回报）
- **THEN** 不显示 trust 状态格，也不显示未信任提示

### Requirement: 信任状态生命周期随会话重建

信任状态 MUST 在每次 `session_start`（启动、新建、恢复、分叉、重载）后重新报告并覆盖
旧值；切会话或新建会话的瞬间 MUST 先回到未知态，MUST NOT 显示上一个会话的信任结论。

#### Scenario: 重载后刷新

- **WHEN** 用户在会话内执行重载且 pi 的信任状态发生变化
- **THEN** 状态栏按重报结果更新

#### Scenario: 切会话不串旧值

- **WHEN** 会话切换到工作目录不同、信任结论不同的另一个会话
- **THEN** 在新报告到达前不显示旧会话的未信任提示

### Requirement: 嵌入启动可一次性放行项目资源

嵌入启动配置 MUST 提供一个默认为关闭的布尔开关；开启时 MUST 向 pi 进程追加一次性放行
参数 `--approve`，关闭时 MUST NOT 追加任何信任相关参数。

#### Scenario: 默认不追加

- **WHEN** 宿主未开启该开关启动
- **THEN** pi 进程命令行不含 `--approve` 与 `--no-approve`

#### Scenario: 开启后放行

- **WHEN** 宿主开启该开关启动
- **THEN** pi 进程命令行含 `--approve`，且本次运行不因未落盘信任记录而跳过项目资源
- **AND** 该放行 MUST 不写入 `trust.json`（仅本次运行有效）
