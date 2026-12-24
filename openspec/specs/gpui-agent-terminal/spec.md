# gpui-agent-terminal Specification

## Purpose

GPUI 构建模式下的原生 Agent 终端组件：以默认关闭的编译特性门控零成本引入，经 kameo 薄层路由交互 RPC，以 gpui-kit 内建控件原生渲染会话并支持独立窗口运行，v1 与现有终端 TUI 的 P0 功能语义对齐。

## Requirements

### Requirement: GPUI 构建模式的编译期门控
构建 MUST 由默认关闭的特性 `gpui-support` 门控。特性关闭时，构建 MUST NOT 依赖任何 GPUI 渲染框架或 actor 运行时，产物行为与未引入本变更时一致；特性开启时才编入 GPUI 模块树与独立窗口 bin。

#### Scenario: 默认构建不受影响
- **WHEN** 以默认特性集执行 `cargo build` / `cargo test` / `cargo clippy --all-targets`
- **THEN** 不编译 GPUI 模块树、不链接 GPUI/actor 依赖，现有测试全部通过且行为不变

#### Scenario: 开启特性构建 GPUI 模式
- **WHEN** 以 `--features gpui-support` 构建与测试
- **THEN** GPUI 模块与 `pi-shell-gpui` bin 被编入，GPUI 路径测试随矩阵执行

### Requirement: 核心薄层 RPC 路由
GPUI 构建模式 MUST 提供单一 RPC 路由层：拥有 RPC 客户端，交互命令以请求-应答形态转发并返回结果，会话事件以通知形态扇出给订阅方；该层 MUST NOT 承担会话状态归约。

#### Scenario: 命令经路由层往返
- **WHEN** 前端经路由层发送 prompt / abort / set_model 等命令
- **THEN** 路由层转发至 RPC 客户端、按 id 匹配响应并把结果交还请求方

#### Scenario: 事件扇出
- **WHEN** RPC 客户端收到无 id 的会话事件
- **THEN** 路由层把事件原样通知全部订阅前端，状态归约由前端各自完成

### Requirement: 内建控件渲染模型
GPUIAgentTerminal MUST 优先以宿主框架内建控件渲染：消息区 MUST 以内建虚拟滚动承载会话条目、助手文本以内建 markdown 渲染（代码高亮随框架特性生效）；仅在无内建对应物处（如工具卡）自绘。卡片与通知的**内容语义**（头行参数、折叠策略、截断、状态行文案等）MUST 来自共享层的中性语义模型，GPUI 侧 MUST NOT 另存一份语义副本。MUST 展示 markdown、thinking 折叠、工具卡、错误/重试提示；不要求与终端 TUI 的换行位置或 cell 坐标一致。

#### Scenario: 会话内容渲染
- **WHEN** 同一会话在 GPUI 组件中打开
- **THEN** 助手 markdown（含代码高亮）、thinking 折叠态、工具卡与错误提示均可见，未知工具不 panic

#### Scenario: 虚拟滚动回看
- **WHEN** 长会话向上滚动
- **THEN** 可回看更早内容，新事件到达不打断回看位置

#### Scenario: 语义与 TUI 同源
- **WHEN** 同一工具调用分别渲染于终端 TUI 与 GPUI 窗口
- **THEN** 两者的头行参数、折叠保留行数、提示行文案、受保护尾部内容一致（换行位置可不同）

### Requirement: 全局键位与内建编辑
全局键位 MUST 映射为现有输入语义并送入共享状态层：enter 提交（流式中携带 steer）、alt+enter 排队提交、esc 流式中断/空闲无操作、ctrl+c 清空输入区、ctrl+t 切换 thinking 全局展开、ctrl+o 切换工具卡全局展开；补全菜单打开时的导航/应用键 MUST 由共享层消费。文本编辑 MUST 交由内建编辑器处理（插入/换行/撤销/移动为其自身能力；Up/Down 的历史分派例外由「输入历史浏览」需求定义），不要求与终端 TUI 逐键一致。

#### Scenario: 全局键位语义
- **WHEN** 流式中按 enter、或按 esc / ctrl+c
- **THEN** 分别发送带 steer 的 prompt、发送 abort 并回填队列、清空输入区

#### Scenario: 展开切换键可达
- **WHEN** 空闲时按 ctrl+t 或 ctrl+o
- **THEN** 分别切换 thinking 全局展开与工具卡全局展开，消息区历史与流式内容即时重渲染，按键不落入输入编辑器

#### Scenario: 编辑交内建编辑器
- **WHEN** 用户输入多行文本并撤销
- **THEN** 缓冲内容与光标正确，提交时发送整个缓冲

### Requirement: 启动探活与错误提示
组件宿主启动时 MUST 拉起 `pi --mode rpc` 并以 `get_state` 探活；pi 不可执行或未就绪时 MUST 展示可读错误并干净结束，不悬挂、不崩溃。

#### Scenario: pi 缺失
- **WHEN** 指定的 pi 二进制不存在
- **THEN** 展示可读错误信息，窗口/组件不崩溃

#### Scenario: 探活失败
- **WHEN** `get_state` 超时或返回失败
- **THEN** 展示可读错误并终止已拉起的子进程

### Requirement: prompt 流式与 steer 语义
用户提交 MUST 经路由层发送 `prompt` 并持续渲染流式中的用户、assistant、thinking 内容；会话流式中提交 MUST 携带 `streamingBehavior:"steer"`，MUST NOT 发送缺省该字段的 prompt。

#### Scenario: 流式渲染
- **WHEN** prompt 提交后会话事件持续到达
- **THEN** 消息区实时增量渲染，无需等待生成结束

#### Scenario: 流式中提交
- **WHEN** 会话处于流式状态时用户提交
- **THEN** prompt 携带 steer 字段发送

### Requirement: 中断、清空与队列恢复
流式中 esc MUST 发送 `abort` 并把排队消息恢复回输入框；空闲时 esc MUST 为无操作（不退出、不清空）；ctrl+c MUST 清空输入区。

#### Scenario: 流式中 esc
- **WHEN** 生成进行中按 esc
- **THEN** 发送 abort，排队消息回填输入框，回到可输入状态

#### Scenario: 空闲 esc
- **WHEN** 空闲状态按 esc
- **THEN** 界面无变化（不退出、不清空）

#### Scenario: ctrl+c 清空
- **WHEN** 输入区非空时按 ctrl+c
- **THEN** 输入缓冲被清空，会话不中断

### Requirement: 多行编辑器（内建）
输入区 MUST 为内建多行编辑器，具备字符插入、多行换行、光标移动、删除与撤销能力（功能语义正确即可）；提交时发送整个缓冲。

#### Scenario: 编辑操作正确
- **WHEN** 用户执行插入、换行、删除、撤销操作
- **THEN** 缓冲与光标状态正确

#### Scenario: 提交整个缓冲
- **WHEN** 多行输入被提交
- **THEN** 发送的 message 为完整多行文本

### Requirement: 三分区布局与状态行
组件 MUST 渲染滚动消息区、输入区与状态指示（model、thinking、tokens/cost）；输入区高度随行数增长但有上限，MUST NOT 挤压消息区致其不可见。

#### Scenario: 布局分区
- **WHEN** 会话有流式内容且输入区为多行
- **THEN** 消息区可见、状态行显示 model 与 tokens，输入区不遮挡消息区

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

### Requirement: 消息区渲染面（P0）
组件 MUST 渲染 assistant markdown（含代码块高亮）、thinking 折叠态、read/bash/edit 工具卡片与未知工具通用卡（不 panic）、错误与重试提示；MUST 支持消息区滚动回看。

#### Scenario: 工具卡渲染
- **WHEN** 会话包含 read/bash/edit 调用与未知工具调用
- **THEN** 三种卡片按现有语义渲染，未知工具走通用卡且界面不崩溃

#### Scenario: 滚动回看
- **WHEN** 用户向上滚动查看长会话
- **THEN** 可回看更早内容，新事件到达不强制打断回看位置

### Requirement: 独立窗口运行形态
`gpui-support` 构建 MUST 提供独立窗口入口：创建窗口并内嵌 GPUIAgentTerminal 组件。
该入口 MUST 支持两条构造路径且**既有按值接管路径为默认**：接管路径下关闭窗口 MUST
退出会话并回收 pi 子进程、进程干净结束；宿主构造路径下窗口只作宿主用——关闭组件
MUST NOT 关闭会话，会话生死归窗口的持有者。

#### Scenario: 启动独立窗口
- **WHEN** 运行 `pi-shell-gpui`
- **THEN** 打开包含组件的窗口，会话建立且可交互

#### Scenario: 关闭窗口
- **WHEN** 用户在默认（接管）路径下关闭窗口
- **THEN** 事件循环退出、pi 子进程被回收，进程干净结束

#### Scenario: 宿主路径下关窗不杀会话
- **WHEN** 用户以宿主构造路径启动并关闭窗口
- **THEN** 组件被释放而会话进程存活，可再次挂入新界面继续使用该会话

### Requirement: 共享代码仅加法演进
为 GPUI 路径扩展共享模块（`rpc/`、`session/`、`app/`）时 MUST 只新增 API 与行为分支，
MUST NOT 改变既有导出的行为；既有测试套件 MUST 保持全绿。唯一例外：**成文的宿主消费
面**在消费方完成适配前 MUST 可修订，修订 MUST 与宿主适配说明同批落地并覆盖既有测试；
未成文的内部导出不在例外之内，仍按仅加法演进处理。

#### Scenario: 共享模块回归
- **WHEN** 本变更加入共享模块的加法扩展后执行默认特性测试
- **THEN** 全部既有测试通过，未开启 `gpui-support` 的行为与变更前一致

#### Scenario: 成文宿主面的修订不算破坏
- **WHEN** 修订已成文的宿主控制面签名并同步适配说明与测试
- **THEN** 该修订被视为契约内变更，不因"改变既有导出"而被禁止

### Requirement: 悬浮层渲染
GPUIAgentTerminal MUST 从共享浮层状态渲染全部浮层变体：模型/思考级别/会话/scoped-models 选择器、信息查看、会话树、设置、快捷键、信任确认、导入确认、扩展 select/confirm/input/editor 对话，以遮罩加居中面板呈现；渲染 MUST NOT 改写共享浮层状态，浮层行为以共享层为唯一源。

#### Scenario: 选择器渲染
- **WHEN** 模型选择器打开且列表已加载
- **THEN** 面板显示标题、可选项列表、选中行高亮与计数

#### Scenario: 扩展对话渲染
- **WHEN** RPC 扩展请求入队扩展 select/confirm/input/editor 对话
- **THEN** 对应对话渲染标题与内容（含多行编辑展示），界面不崩溃

#### Scenario: 加载态渲染
- **WHEN** 浮层处于 loading（数据未返回）
- **THEN** 显示加载态，而非空面板或崩溃

### Requirement: 悬浮层按键与滚轮路由
浮层打开时全部按键 MUST 经共享键处理分发且不得落入输入编辑器：Esc 关闭浮层先于流式中断，ctrl+c 保持全局优先（与终端 TUI 分支序一致）；滚轮在浮层打开时 MUST 被忽略，不滚动被遮住的消息区。浮层关闭时键鼠行为保持现状。

#### Scenario: 浮层内导航与关闭
- **WHEN** 浮层打开时按上下/翻页键、enter、esc
- **THEN** 分别移动选中、应用选择、关闭浮层，输入区内容不被这些按键改动

#### Scenario: 浮层下滚轮忽略
- **WHEN** 浮层打开时滚动滚轮
- **THEN** 消息区不滚动、浮层不位移

#### Scenario: ctrl+c 浮层下仍全局
- **WHEN** 浮层打开时按 ctrl+c
- **THEN** 走全局清空输入语义，不被浮层吞掉

### Requirement: 悬浮层入口
浮层入口 MUST 可用：打开键（alt+t 打开思考级别选择器、ctrl+l 打开模型选择器）经拦截进入共享键分发；可开浮层的斜杠命令分发后打开对应浮层；扩展对话由既有 RPC 事件入队。

#### Scenario: 打开键
- **WHEN** 空闲时按 alt+t 或 ctrl+l
- **THEN** 分别打开思考级别选择器与模型选择器

#### Scenario: 斜杠开浮层
- **WHEN** 输入 /tree、/settings 等可开浮层命令并提交
- **THEN** 打开对应浮层（与终端 TUI 一致），不显示"暂不支持"桩

### Requirement: 输入区简约边框
输入区 MUST 呈现为纯矩形边框：浅色模式下黑色、深色模式下浅色系（与 pi dark
主题边框语义一致），直角、无阴影；未聚焦时边框为 1px，获得焦点（可输入）时
MUST 加粗为 2px。输入区 MUST NOT 渲染框架内建的底色、圆角与聚焦光环。
外观改动 MUST NOT 影响内建编辑语义（插入 / 换行 / 撤销 / 提交）。

#### Scenario: 常态外观
- **WHEN** 输入区未获得焦点
- **THEN** 浅色模式下黑色 1px 直角边框、白色底（与消息区同底）；深色模式下浅色系 1px 直角边框、深色底（与消息区同底），均无圆角、无内建装饰

#### Scenario: 聚焦加粗
- **WHEN** 输入区获得焦点（可输入）
- **THEN** 边框加粗为 2px，其余外观与常态一致

#### Scenario: 编辑语义不变
- **WHEN** 聚焦态下执行插入、换行、撤销与提交
- **THEN** 行为与内建编辑器既有语义一致（外观改动不引入行为差异）

### Requirement: 工具卡语义对齐
工具卡 MUST 以与终端 TUI 相同语义渲染：头行含 `●` 状态点、工具名、pi 对齐关键参数（bash 为 `$ 命令`（含 timeout）、read 为行范围、grep 为 `/模式/ in 路径` 等）、状态文字与计时（运行中 `Elapsed`、结束 `Took`）；结果体按工具折叠（bash/powershell 尾 5 行、grep 15、find/ls 20、其余头 10 行）并显示 `... (N more lines, ctrl+o to expand)` 类提示行；bash 的 exit 状态行与各工具截断警告 MUST 不参与折叠、始终可见；面板底色随状态三态（运行灰/失败暗红/成功墨绿）。已有最终结果的卡片 MUST 支持点击切换该卡展开；运行中卡片点击无响应。

#### Scenario: 头行与计时
- **WHEN** 一条 bash 调用执行结束（durationMs=830）
- **THEN** 头行显示 `● bash · $ <命令> · done · Took 830ms` 语义的内容，运行中显示 `running` 与走字的 `Elapsed`

#### Scenario: 折叠与提示
- **WHEN** bash 结果 40 行、处于折叠态
- **THEN** 显示尾部 5 行 + 隐藏行数提示行，exit 状态行仍在其后可见

#### Scenario: 单卡点击展开
- **WHEN** 已有最终结果的工具卡被左键点击
- **THEN** 仅该卡切换展开/收起，其它卡与全局展开标志不变

### Requirement: edit 卡 diff 渲染
edit 工具卡 MUST 以红绿行文本呈现 diff：`-` 前缀旧行红色、`+` 前缀新行绿色、`@@` 行青色（结果无 diff 字段时按 old/new 行级对比降级）。恰 1 行改 1 行（连续 `-` 块与 `+` 块各恰好一行）时 MUST 对该对行做词级行内分段：共同前导缩进不染、首个 removed/added 段的前导空白保留不染、变更词以反视频高亮（行色保持红/绿）；多行块 MUST 维持整行着色；降级路径产出单行修改对时 MUST 同样分段。渲染 MUST 使用内建文本样式，MUST NOT 引入框架的文件级 diff 查看组件。

#### Scenario: 结果含 diff
- **WHEN** edit 结果 details.diff 存在
- **THEN** 卡体逐行按前缀着色呈现，界面不引入独立滚动的 diff 面板

#### Scenario: 单行修改对行内高亮
- **WHEN** details.diff 中一段恰为 1 行 `-` 紧邻 1 行 `+`（如只改一个词）
- **THEN** 两行保持红/绿，行内仅变更词反视频、共同缩进与未变词不染

#### Scenario: 多行块维持整行
- **WHEN** 连续多行 `-` 与多行 `+` 相邻
- **THEN** 各行整行红/绿，不做行内分段

#### Scenario: diff 降级
- **WHEN** edit 结果无 diff 字段但有 old/new
- **THEN** 行级对比产出红绿行且单行修改对同染行内高亮，卡片不 panic

### Requirement: thinking 块语义对齐
thinking 块 MUST 与终端 TUI 同语义：空块 MUST NOT 占行（折叠态也不显示占位符）；非空块折叠为 `<thinking N chars>` 占位、展开显示完整正文（弱化样式）；每个非空块 MUST 支持点击切换该块展开，全局 ctrl+t 切换时 MUST 清单块级覆盖并即时生效于历史与流式块。

#### Scenario: 空块不占行
- **WHEN** assistant 消息含一个 text 为空的 thinking 块
- **THEN** 消息区不为该块渲染任何行

#### Scenario: 单块点击展开
- **WHEN** 非空 thinking 块被左键点击
- **THEN** 仅该块切换展开/收起，全局标志与其它块不变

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

### Requirement: 通知行内联渲染
通知（错误/重试/普通提示）MUST 以对话流内联行渲染，含 `[kind]` 前缀：error 红色加粗、retry 黄色、其余弱化斜体；MUST NOT 以自动消失的 toast 弹窗形态呈现。

#### Scenario: 错误通知
- **WHEN** 会话到达 error 类通知
- **THEN** 消息区出现 `[error] ...` 红色加粗行，不弹出浮层

### Requirement: bash 条目语义对齐
`!` bash 条目 MUST 与终端 TUI 同语义：输出保留**尾部** 500 行、超出时在前部显示 `…（已截断 N 行）`；命令行黄色加粗、`（不进上下文）` 标记（excludeFromContext）可见；状态行区分运行中（`⟳ 运行中…（esc 中止）`）、`cancelled`、`exit 0`（绿）、`exit N`（N≠0 红粗）、`done`；`full_output_path` 与 `truncated` 标记可见。

#### Scenario: 长输出截断
- **WHEN** bash 条目输出 600 行
- **THEN** 显示尾部 500 行，前部含 `…（已截断 100 行）`，状态行按 exit_code 着色

#### Scenario: 运行中尾槽可见
- **WHEN** `!cmd` 执行期间收到输出分片
- **THEN** 消息区尾部出现命令行与 `⟳ 运行中…（esc 中止）` 行、输出实时增长，完成后收敛为带 exit 状态行的落盘条目（尾槽消失）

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

### Requirement: extension widget 面板
收到 `setWidget` 的 widgetLines 数据时 MUST 渲染带 ` widget ` 标题边框的面板（青色文字）；收到清除数据时 MUST 移除面板；数据缺失或为 null 时 MUST 清空而非报错。

#### Scenario: widget 设置与清除
- **WHEN** RPC 事件携带 widgetLines 数组、随后携带 null
- **THEN** 面板先出现后消失，消息区与输入区不被挤压至不可见

### Requirement: 运行中计时走字
存在运行中工具时，组件 MUST 每秒触发一次重绘使 `Elapsed` 计时走字；无运行中工具时 MUST NOT 周期重绘。

#### Scenario: 运行中走字
- **WHEN** 一个工具处于 Running 且已运行 3 秒
- **THEN** 卡片计时显示约 3s 并持续递增

#### Scenario: 空闲不空转
- **WHEN** 无运行中工具
- **THEN** 不产生周期性重绘

### Requirement: 全局键位补全（P1）
除既有已路由键外，以下键 MUST 进入共享键分发且 MUST NOT 落入输入编辑器：
`alt+up` 把全部排队消息取回到输入框、`ctrl+p` / `ctrl+shift+p` 循环切换模型
（下一个 / 上一个）、`shift+tab` 循环 thinking 级别、`tab` 在菜单关闭时强制
路径补全。补全菜单打开时这些键 MUST 保持既有菜单行为；浮层打开时 MUST 遵守
浮层消费焦点键的既有规则。

#### Scenario: 队列取回与循环键
- **WHEN** 空闲时分别按 `alt+up`、`ctrl+p`、`shift+tab`
- **THEN** 分别把排队消息取回到输入框、切换到下一个模型、切换到下一个 thinking 级别，且输入区既有文本不被这些按键改动

#### Scenario: 强制路径补全
- **WHEN** 补全菜单关闭时按 `tab`
- **THEN** 打开路径补全菜单（与终端 TUI 一致），按键不落入输入编辑器

### Requirement: 消息区滚动命令对齐
消息区滚动 MUST 由内建虚拟滚动状态承载（唯一滚动真相，不经过应用层滚动
状态）：`PageUp` / `PageDown` 按约一个视口的量回看（宿主虚拟滚动的条目
粒度近似，方向与端点语义 MUST 与终端 TUI 一致，粒度差异记为已知差异）、
`shift+PageUp` / `shift+PageDown` 反向约半页且 MUST 确有移动、`ctrl+home` /
`ctrl+end` 绝对顶 / 底（底 = 恢复贴底跟随）、`ctrl+↑` / `ctrl+↓`
（`ctrl+shift` 同义）按消息边界跳转——消息 = 用户与 assistant 条目，通知与
`!` bash 不构成跳转点；到端点后继续跳转 MUST 归顶 / 贴底恢复跟随。
补全菜单打开时 `PageUp` / `PageDown` MUST 保持菜单整页翻页、`ctrl+↑/↓`
照常跳转消息区；浮层打开时 MUST NOT 滚动。所有滚动键 MUST NOT 改动输入
编辑器内容。

#### Scenario: 整页与半页回看
- **WHEN** 内容超出视口时按 `PageUp`、随后按 `shift+PageDown`
- **THEN** 视口先向回看方向移动约一页、再反向移动约半页（方向正确且确有移动），输入区内容不变

#### Scenario: 消息边界跳转与端点
- **WHEN** 连续按 `ctrl+↑` 直到最早消息、再连续按 `ctrl+↓` 直到最末消息之后
- **THEN** 视口依次移到各消息起点；到端点后分别停在绝对顶部、贴底并恢复跟随

#### Scenario: 一键顶底
- **WHEN** 按 `ctrl+home` 或 `ctrl+end`
- **THEN** 视口分别定位到消息区绝对顶部、绝对底部（底部恢复贴底跟随）

#### Scenario: 菜单与浮层下的滚动键
- **WHEN** 补全菜单打开时按 `PageDown`、浮层打开时按 `ctrl+end`
- **THEN** 菜单整页翻页（消息区不动）；浮层下消息区不滚动

### Requirement: 消息区滚动条
消息区 MUST 具备垂直滚动条以指示可视区间位置：内容总高度不超过视口时 MUST
NOT 显示；超出视口时 MUST 显示，位置与长度随可视区间成比例移动，并支持按住
拖动连续改变视口。滚动条的显示时机与交互表现以宿主内建组件为准，MUST NOT
承诺与终端 TUI 的瞬态显隐 / 悬停加粗语义一致（已知差异）。浮层打开时滚动条
MUST 被遮罩覆盖、不可交互。

#### Scenario: 超视口显示且可拖动
- **WHEN** 内容超出视口，按住滚动条拖动
- **THEN** 滚动条可见，视口随拖动连续变化，抬起后停在对应位置

#### Scenario: 不足一屏不显示
- **WHEN** 内容总高度不超过视口高度
- **THEN** 滚动条不渲染（无论是否滚动过）

#### Scenario: 浮层下不可交互
- **WHEN** 浮层打开时在滚动条位置按住拖动
- **THEN** 消息区视口不变化（遮罩覆盖）

### Requirement: 窗口形态剪贴板复制
`ctrl+x` MUST 把最后一条 assistant 文本复制到启动本窗口的终端剪贴板（经
与终端 TUI 相同的复制通路写启动终端），并给出相同提示；无回复时 MUST 红条
提示。`/copy` MUST 与 `ctrl+x` 经同一出口。`ctrl+v` 文本粘贴 MUST 以宿主内建
编辑器的粘贴行为把剪贴板文本插入光标处；图片粘贴链不在本能力范围（已知差异）。
（注：`/export` 的 jsonl 为本地文件复制，不经剪贴板出口，与 TUI 一致。）

#### Scenario: 复制最后回复
- **WHEN** 会话已有 assistant 回复时按 `ctrl+x`
- **THEN** 该文本进入终端剪贴板并有成功提示；无回复时红条提示

#### Scenario: 文本粘贴
- **WHEN** 系统剪贴板含文本时按 `ctrl+v`
- **THEN** 该文本插入输入区光标处，剪贴板为空时无操作、无错误提示

### Requirement: 斜杠命令全集分发
GPUI MUST 与终端 TUI 同分发全部已知斜杠命令：查讯型展示结果、可开浮层型
打开浮层、本地执行型执行其共享语义、桩型给出同款提示；MUST NOT 因子集
闸门把可执行命令降级为"暂不支持"桩。未知 `/xxx` MUST 按普通文本发送。

#### Scenario: 查讯与浮层命令
- **WHEN** 输入 `/changelog`，或无参 `/model`、`/tree`
- **THEN** 分别展示结果、打开选择器与会话树浮层，与终端 TUI 一致

#### Scenario: 本地执行型命令
- **WHEN** 输入 `/compact`、`/new` 等本地或发送型命令并提交
- **THEN** 与终端 TUI 相同执行，不显示"暂不支持"桩

#### Scenario: 桩与未知命令
- **WHEN** 输入 `/share` 或 `/未知名`
- **THEN** 分别显示与 TUI 一致的桩提示、按普通文本发送

### Requirement: 启动时拉取动态斜杠命令

GPUI 组件在启动探活成功后 MUST 静默发起一次 `get_commands` 拉取，把返回的动态命令（扩展 / 提示模板 / `skill:` 命令）与全局设置 `enableSkillCommands` 一并回填共享缓存，使随后的 `/` 补全菜单候选与终端 TUI 启动时一致。拉取 MUST 失败静默（不产生通知、不阻塞启动）；拉取成功前菜单仅含内置候选，成功后立即重算补全。`/reload` 重新拉取的既有语义保持不变。

#### Scenario: 启动后补全含 skill 候选

- **WHEN** GPUI 窗口启动探活成功、`get_commands` 返回含 `skill:` 项的动态命令后，用户在空输入框键入 `/`
- **THEN** 补全菜单除 24 个内置命令外还列出动态候选，`skill:` 项带 `[skill]` 源标签

#### Scenario: 拉取失败静默降级

- **WHEN** 启动时 `get_commands` 请求失败（超时 / RPC 错误）
- **THEN** 组件正常运行不报错，补全菜单仅含内置候选，无任何失败通知

#### Scenario: 拉取成功后补全重算

- **WHEN** 用户在 `get_commands` 尚未返回时已打开过补全菜单，随后拉取返回
- **THEN** 补全缓存被回填，下一次打开（或继续输入）的菜单包含动态候选

### Requirement: 独立窗口主题三模式
GPUI 独立窗口主题 MUST 支持 light / dark / system 三模式：启动默认 system，
跟随操作系统外观并随其变化热切换；light / dark 固定对应模式。mode MUST 为
窗口内存态——不持久化、不读写 pi `settings.json` 的 `theme` 键，重启回默认。
渲染 MUST 由随 mode 解析的两套调色板驱动：语义 token（工具卡三态、通知、
bash/exit、滚动条、文字角色）与 pi 内置 `light.json` / `dark.json` 同源，
面板底色类维持自有值（浅色现值、深色自有值）；工具卡 MUST 随模式取色
（浅色浅卡深字、深色深卡浅字）。框架内建控件 MUST 与所选 mode 同步切换；
宿主嵌入时以框架全局主题注入为准。

#### Scenario: 启动默认跟随系统外观
- **WHEN** 运行 `pi-shell-gpui` 独立窗口且未手动选择模式
- **THEN** mode 为 system，窗口渲染随操作系统外观的深浅变化热切换

#### Scenario: 手动切换立即生效且不落盘
- **WHEN** 在 `/settings` 选择 light 或 dark
- **THEN** 面板、工具卡与内建控件立即按该模式重绘；选择不写入任何文件，重启后回到 system

#### Scenario: 浅色模式工具卡为浅卡
- **WHEN** mode 为 light 且渲染工具卡
- **THEN** 面板与卡片为浅色系（pi light 主题同源）、卡上文字为深色系，不再呈现白面板加深卡的混血

#### Scenario: 深色模式全套深色
- **WHEN** mode 为 dark 且渲染三分区、补全菜单与工具卡
- **THEN** 面板为深色系、工具卡深卡浅字，语义色与 pi dark 主题一致

### Requirement: edit 执行前预览

edit 工具卡 MUST 在参数齐全且结果未到达（进行中）时先行展示执行前预览：
app 层异步读取目标文件、按 `edits`（或 `oldText`/`newText`）计算与结果同源
的红绿 diff（含行内高亮）先行渲染；结果到达后 MUST 以 `details.diff`
替换预览；文件不存在或 oldText 不匹配 MUST 以错误态呈现（红底头行 +
错误文案，不 panic）；会话切换/整体重建 MUST 清空预览态。预览计算 MUST
NOT 阻塞事件循环，MUST NOT 引入框架的文件级 diff 查看组件。

#### Scenario: 先行展示与结果替换
- **WHEN** edit 调用参数齐全、结果未到，随后结果携带 details.diff 到达
- **THEN** 进行中先显示预览 diff（红绿 + 行内高亮），结果到达后卡片以结果 diff 呈现，无重复/残留

#### Scenario: 预览错误态
- **WHEN** 目标文件不存在或 oldText 在文件中不匹配
- **THEN** 卡头呈错误态（红底）与错误文案，结果到达后按结果正常渲染，全程不 panic

#### Scenario: 会话重建清空
- **WHEN** 切换会话或树导航导致 transcript 整体重建
- **THEN** 此前的预览态全部清空，不串到新会话的卡片上

### Requirement: 输入历史浏览

GPUI 输入区的 Up/Down MUST 按与终端 TUI 相同的共享历史语义分派
（`EditorBuffer` 同一状态与规则）：空编辑器、浏览中、或光标位于首行且
列 == 0 等分派条件成立时 MUST 交共享层翻历史并把结果回写内建编辑器；
首行行中的首次 Up MUST 先把光标移到行首（与 TUI 一致）；非浏览态在
末行 MUST 到行尾（与 TUI 一致）；其余情形 MUST 放行内建编辑器原生光标
移动。补全菜单打开时 Up/Down MUST 仍由共享层作菜单导航；浮层打开时
MUST 遵守浮层既有键路由。历史的重建/入栈/草稿捕获与还原/退出浏览
语义与 TUI 一致；到界 MUST no-op。

#### Scenario: 空输入翻历史并可回空
- **WHEN** 输入框为空且历史非空，按 Up 载入最新条目，再按 Down 翻过最新
- **THEN** 输入框依次显示历史条目（光标在开头）、随后还原为空（草稿）

#### Scenario: 分派条件外放行原生移动
- **WHEN** 多行输入中光标不在首行时按 Up、或不在末行时按 Down（均未在浏览态）
- **THEN** 按内建编辑器原生光标移动处理，历史不翻动

#### Scenario: 菜单与浮层优先
- **WHEN** 补全菜单打开时按 Up、浮层打开时按 Up
- **THEN** 菜单选中项上移（历史不动）；浮层打开时按既有键路由处理、历史不翻动

#### Scenario: 浏览中内容变更退出
- **WHEN** 浏览历史条目时在输入框键入字符
- **THEN** 浏览态结束，条目文本就地成为普通草稿（回写内建编辑器且不再跳变）

### Requirement: 宿主形态构造（会话外持）

组件 MUST 提供宿主形态构造入口：从调用方持有的会话组装组件——接收路由 actor
引用、命令句柄与探活快照三件可复制的值，组件自行建立事件订阅并启动归约；
该形态 MUST NOT 转移会话所有权、MUST NOT 在组件销毁或应用退出时关闭会话
（会话生死归宿主）。既有按值接管形态 MUST 保留且行为不变。两条构造路径产出
的组件在渲染面、输入语义与事件归约上 MUST 完全一致。

#### Scenario: 宿主外持会话构造

- **WHEN** 宿主持有会话句柄并以宿主形态构造组件挂入自己的窗口
- **THEN** 组件正常渲染会话内容、接收输入并经命令句柄发送，组件销毁后宿主
  仍可继续使用该会话（进程存活、可再次构造组件接入）

#### Scenario: 退出不接管会话

- **WHEN** 宿主形态构造的组件所在应用退出
- **THEN** 应用退出钩子 MUST NOT 关闭会话进程；会话回收由宿主自行负责

#### Scenario: 独立窗口形态不变

- **WHEN** 以既有按值形态构造并运行独立窗口
- **THEN** 关窗仍然回收会话进程、干净退出（既有行为不变）

#### Scenario: 主订阅不积压

- **WHEN** 宿主以宿主形态构造组件并持续接收会话事件（构造前已废弃
  主订阅，组件经自订阅接收）
- **THEN** 会话事件流中不存在无人消费的订阅方：扇出不向已废弃的主
  订阅投递、无界缓冲不随事件数增长，组件侧事件接收不中断

### Requirement: 会话存活观察口

会话句柄 MUST 暴露同步的存活观察口，读取三个位：进程存活、是否已见会话事件、
是否已关闭。该观察口 MUST 可在任意线程同步调用、不产生事件订阅、不改变事件
流向；宿主据此推导会话三态徽章（已创建未见事件 / 已见事件且存活 / 已关闭或
进程终止），而无需订阅数据面事件流。

#### Scenario: 三态推导

- **WHEN** 依次观察到"进程存活且未见事件"、"已见事件"、"已关闭"
- **THEN** 宿主分别推导为 starting、running、exited 三态

#### Scenario: 观察口不介入数据面

- **WHEN** 宿主通过观察口读取存活位
- **THEN** 组件的事件订阅与归约不受影响，观察本身不产生新的事件订阅方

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

### Requirement: 输出区可选中可复制

工具卡（头行、结果体、截断提示行）、`!bash` 条目（命令行与输出）、通知行
MUST 支持文本拖选与跨条目选区，选区高亮与 `Cmd+C` 复制 MUST 与消息文本
选区走同一套机制与同一键位语义；复制结果 MUST 为选中的原文文本。选区存在时
MUST NOT 改变既有渲染语义：头行参数、折叠策略、截断提示、状态着色与快照
断言所钉的文本内容保持不变。

#### Scenario: 工具卡拖选复制

- **WHEN** 在工具卡结果体上按下并拖动选中一段文本，按 `Cmd+C`
- **THEN** 系统剪贴板收到该段选中文本，工具卡其余渲染（着色、折叠、提示行）
  不变

#### Scenario: !bash 输出拖选复制

- **WHEN** 在 `!bash` 输出行上拖选若干行并复制
- **THEN** 剪贴板收到选中行的原文（含行内着色对应的文本内容），状态行与
  截断标记不受影响

#### Scenario: 通知行选中

- **WHEN** 在通知行文本上拖选
- **THEN** 该行进入选区并可复制，通知的前缀、颜色与内联位置不变

#### Scenario: 跨条目选区

- **WHEN** 拖选起点位于消息文本、终点位于其后的工具卡（或反向）
- **THEN** 选区跨越两类输出区连续成立，复制包含选区内的全部文本；
  同类输出区内（消息文本之间、输出行之间）按文档顺序拼接，跨类之间的
  拼接顺序不作承诺

#### Scenario: 渲染语义不变

- **WHEN** 同一会话内容分别以旧元素与新可选中元素渲染
- **THEN** 快照断言所钉的文本内容逐字一致（仅承载元素壳变化）


### Requirement: 等待期间编辑器通路吞键

键路由判定 MUST 包含等待维度：等待期间本应交内建编辑器的键 MUST 被吞下
（不落入编辑器、不产生编辑），滚动键与共享语义键 MUST 照常分派至各自通路。

#### Scenario: 等待中打字无效

- **WHEN** 等待期间键入字符
- **THEN** 内建编辑器内容不变，无编辑产生

#### Scenario: 等待中滚动与语义键照常

- **WHEN** 等待期间按滚动键或退出键
- **THEN** 消息区滚动、退出行为与空闲时一致

### Requirement: 等待期间输入区禁用态渲染

等待期间输入区 MUST 按不可编辑态渲染：边框不因聚焦加粗、显示等待状态说明的
占位文本；交付完成 MUST 恢复可输入态与原有聚焦边框。

#### Scenario: 等待中输入区禁用

- **WHEN** 会话处于等待
- **THEN** 输入区呈禁用态并显示等待说明，不呈现可输入外观

#### Scenario: 交付后恢复

- **WHEN** 交付完成、等待清除
- **THEN** 输入区恢复可输入态与聚焦边框

### Requirement: 等待期间消息框优先于闸门

等待期间由 `test_wait` 弹出的消息框 MUST 优先于等待闸门接收 Enter/Esc：
关闭消息框 MUST 正常触发交付，MUST NOT 被等待闸门吞掉。

#### Scenario: 等待中按 Enter 关闭消息框

- **WHEN** 等待期间消息框打开并按下 Enter
- **THEN** 消息框关闭并触发交付，消息框语义不被闸门拦截

### Requirement: 状态行等待标识单行约束

状态行 MUST 在单行高度约束内显示等待标识：等待标识与既有左段内容共存，MUST NOT
撑高状态行、MUST NOT 遮挡输入区。

#### Scenario: 等待中状态行仍单行

- **WHEN** 会话处于等待且渲染状态行
- **THEN** 状态行为单行、含等待标识，输入区未被遮挡


### Requirement: 调试子系统的三类控件注册表
窗口 MUST 提供调试子系统，宿主侧代码可向其注册调试项；调试项 MUST 仅为按
钮、输入框与输出框三类，且 MUST 按注册顺序呈现在调试视图中。

#### Scenario: 注册按钮

- **WHEN** 注册一个带标签的按钮项
- **THEN** 调试视图中出现该标签的按钮

#### Scenario: 注册输入框与输出框

- **WHEN** 注册一个输入框项与一个输出框项
- **THEN** 调试视图中出现可编辑的输入框与只读输出框

### Requirement: 调试视图入口按钮
主窗口 MUST 提供打开调试视图的按钮，位于状态行右端；打开与关闭调试视图 MUST
不改变会话内容、输入与运行态。

#### Scenario: 打开调试视图

- **WHEN** 点击状态行右端的调试按钮
- **THEN** 调试视图呈现已注册的调试项

#### Scenario: 关闭不扰动会话

- **WHEN** 打开后又关闭调试视图
- **THEN** 会话内容、输入与运行态与打开前一致

### Requirement: 调试视图承载宿主会话接口测试
调试视图 MUST 提供宿主会话接口的测试控件：会话标识查询、会话列表、新建会
话各对应一个按钮，切换会话对应一个会话标识输入框与一个按钮，接管与解除接管
各对应一个按钮；每个动作的结果 MUST 回填到输出框。

#### Scenario: 查询会话标识

- **WHEN** 点击会话标识查询按钮
- **THEN** 输出框显示当前会话标识

#### Scenario: 切换会话回填结果

- **WHEN** 在输入框给出会话标识并点击切换
- **THEN** 输出框显示成功与否及原因

#### Scenario: 接管与解除各有入口

- **WHEN** 点击接管按钮，再点击解除接管按钮
- **THEN** 两次点击各自回填结果，且接管状态随点击切换

### Requirement: 阻塞类调试动作不阻塞渲染
可能阻塞的调试动作（切换会话、新建会话）MUST 在渲染线程之外执行；动作进行
中窗口 MUST 照常响应输入与重绘，完成后 MUST 将结果回填输出框。

#### Scenario: 切换期间窗口可动

- **WHEN** 点击切换会话且切换尚未完成
- **THEN** 窗口照常响应输入与重绘，输出框显示进行中

#### Scenario: 完成后回填

- **WHEN** 切换动作结束
- **THEN** 输出框被更新为最终结果

### Requirement: 调试子系统不进入嵌入形态
调试子系统 MUST 随默认关闭的 GPUI 构建特性一同门控；特性关闭时构建 MUST NOT
编入调试子系统，嵌入形态的代码与产物 MUST NOT 依赖或触达调试子系统。

#### Scenario: 默认构建不含调试子系统

- **WHEN** 未启用 GPUI 构建特性
- **THEN** 产物不含调试子系统，构建不引入 GPUI 渲染框架依赖

#### Scenario: 嵌入形态零触达

- **WHEN** 以嵌入形态启动会话
- **THEN** 不注册、不打开也不读取调试子系统

### Requirement: 独立窗口作为宿主路径的自证夹具
独立窗口 MUST 能在本仓内以宿主构造路径运行，用以自证宿主形态的核心语义——会话外持、
组件释放后会话存活并可重挂、会话被外部关闭时组件呈现断开态、探活快照注入后状态完整。
这些语义 MUST NOT 只能在消费方仓库内才能观察到。

#### Scenario: 本仓复现宿主挂载流程
- **WHEN** 以宿主路径启动独立窗口并挂载会话
- **THEN** 可在本仓窗口内直接观察到外持会话的挂载、断开态呈现与重挂行为

#### Scenario: 语义回归不再依赖外部仓
- **WHEN** 修改宿主形态相关的归约或渲染逻辑
- **THEN** 可仅在本仓经该夹具验证，无需等消费方 bump 后回报缺陷
### Requirement: 窗口的启动注入与用途冻结
独立窗口 MUST 支持最小启动注入（指定可执行文件、工作目录、初始输入），使夹具可被
脚本化驱动复现特定场景；该窗口 MUST 定位为验证夹具，MUST NOT 继续承载新的产品特性
（已完成的外观、剪贴板、主题等能力冻结为现状）。

#### Scenario: 注入工作目录复现会话
- **WHEN** 以指定工作目录与初始输入启动独立窗口
- **THEN** 会话在给定目录下建立并按注入内容开始，无需人工输入即可复现场景

#### Scenario: 新特性请求被引走
- **WHEN** 有人请求为独立窗口新增交互或外观特性
- **THEN** 该请求按形态分级判定归入宿主组件或一等形态，不在窗口上追加

### Requirement: 会话句柄的优雅退出

会话句柄 MUST 提供 `quit(force, timeout)`：转调库层退出请求并把四态回执
（`ExitedGracefully` / `KilledAfterTimeout` / `Signaled` / `AlreadyExited`）原样
交给宿主，作为宿主"确定关闭"的凭证——`Signaled`（零超时只发信号）下退出与否
由宿主自行观察。该调用会阻塞（`Signaled` 除外，其立即返回），宿主 MUST 在后台
执行器/工作线程上调用；本层 MUST NOT 在内部另起线程。既有 `shutdown()` MUST
保留且语义不变（≡ `quit(true, _)` 的强杀路径）。

#### Scenario: 宿主凭回执确认关闭

- **WHEN** 宿主在后台线程调用 `quit(false, timeout)` 并收到 `ExitedGracefully`
- **THEN** 宿主可直接进入后续移除流程，无需再查进程存活或订阅退出事件

#### Scenario: 优雅超时以强杀收尾

- **WHEN** `quit(false, timeout)` 超时触发兜底强杀
- **THEN** 返回 `KilledAfterTimeout`，子进程已被回收，宿主可据回执记录日志并继续

#### Scenario: 既有强杀入口不变

- **WHEN** 宿主或组件调用既有 `shutdown()`
- **THEN** 行为与本 change 之前一致（立即强杀回收），既有测试不改仍通过

#### Scenario: 零超时只发信号立即返回

- **WHEN** 宿主在后台线程调用 `quit(false, Duration::ZERO)` 且子进程仍在运行
- **THEN** 返回 `Signaled`（不阻塞、不强杀），宿主随后自行观察存活位或等待退出

### Requirement: 优雅在途期间销毁句柄不掐断退出

`quit(false)` 在途期间（已关 stdin、pi 正在 dispose），会话句柄被销毁（`Drop`）
MUST NOT 立即强杀：MUST 先等待优雅退出完成（以 `quit` 的剩余 timeout 与短窗
下界取小），等待内仍未退出才兜底强杀。`quit` 未在途时的销毁 MUST 保持既有强杀
语义不变。

#### Scenario: 退出在途时句柄被销毁

- **WHEN** `quit(false, timeout)` 尚未返回时另一持有方销毁了会话句柄
- **THEN** pi 的 dispose 链不被中途 SIGKILL 掐断，优雅退出照常完成或按短窗兜底

#### Scenario: 无优雅在途时销毁即杀

- **WHEN** 没有 `quit(false)` 在途时销毁会话句柄
- **THEN** 与既有行为一致：立即强杀并回收子进程

### Requirement: 会话活动观察口

会话句柄 MUST 暴露同步的活动观察口，读取一个忙闲位：agent run 活跃期（流式与
工具执行）与压缩期间为忙，等待用户输入为闲；构造时 MUST 以探活快照的
`isStreaming` / `isCompacting` 播种。该观察口 MUST 可在任意线程同步调用、
不产生事件订阅、不改变事件流向，且翻转 MUST 先于对应事件向订阅方转发。
宿主据此渲染活动徽章，无需订阅数据面事件流。该位在会话关闭时 MUST NOT 由
组件主动复位：已关闭且忙 = 关闭前正在执行（宿主可据此区分「执行中被中断」与
「空闲时退出」）。宿主推算徽章 MUST 先判存活/已关闭状态（存活观察口三态），
已关闭时忙位不参与推算。该位不包含独立 bash 执行（`bash` 命令）：其期间 pi
侧 `isIdle` 为真，活动位与之一致读作闲；宿主若需呈现命令执行态，应读组件
状态行或自有输入，MUST NOT 期待活动位表达该状态。

#### Scenario: 执行期为忙、回到输入期为闲

- **WHEN** 会话依次经历流式输出、工具执行与压缩，随后回到等待用户输入
- **THEN** 活动位在各执行期为忙、相应结束事件后翻闲，翻转随事件即刻可读，
  宿主无需轮询

#### Scenario: 探活快照播种

- **WHEN** 会话构造时探活快照的 `isStreaming` 或 `isCompacting` 为真
- **THEN** 活动位初值即为忙，不存在"已在执行却读到闲"的窗口

#### Scenario: 观察口不介入数据面

- **WHEN** 宿主通过观察口读取活动位
- **THEN** 组件的事件订阅与归约不受影响，观察本身不产生新的事件订阅方

#### Scenario: 翻转先于事件转发

- **WHEN** 造成翻转的会话事件到达事件泵并向订阅方转发
- **THEN** 订阅方收到该事件后读取活动位，已反映该事件造成的翻转

#### Scenario: 会话关闭后忙位保留关闭前状态

- **WHEN** agent run 活跃期间 pi 进程退出（事件泵退出、会话已关闭）
- **THEN** 存活观察口推导为 exited，活动位仍为忙；宿主按三态优先生成徽章，
  不渲染「执行中」

### Requirement: 宿主形态的退出意图

宿主形态构造的组件收到退出意图（`/quit`、500ms 内双击 ctrl+c、空输入 ctrl+d）
时 MUST NOT 移除或关闭宿主窗口，MUST 把该意图以宿主可观察的方式抛出，会话
处置权归宿主；接管形态行为不变——置退出标志后关窗、退出会话并回收 pi 子进程。
两条路径的键位语义与共享状态层的退出标志行为 MUST 保持一致。每次真实的退出
动作 MUST 至多产生一次意图；意图产生后的其它按键 MUST NOT 追加意图。

#### Scenario: 宿主形态退出意图不动宿主窗口

- **WHEN** 宿主形态组件中执行 `/quit`（或 500ms 内双击 ctrl+c、空输入 ctrl+d）
- **THEN** 宿主窗口不被移除、宿主应用不退出，退出意图可被宿主观察到，
  组件 MUST NOT 擅自关闭会话进程

#### Scenario: 接管形态关窗即退不变

- **WHEN** 接管形态组件中触发退出意图并关闭窗口
- **THEN** 事件循环退出、pi 子进程被回收，行为与既有规格一致

#### Scenario: 意图未被宿主消费无副作用

- **WHEN** 宿主观察到退出意图但不作处置（或尚未处置）
- **THEN** 组件不 panic、不关闭会话、不移除窗口，共享层退出标志与输入区
  清空语义照旧

#### Scenario: 同一退出动作至多一次意图

- **WHEN** 宿主形态组件已抛出一个退出意图，用户随后按下任意语义键
  （Enter / Esc / 500ms 内双击 ctrl+c）
- **THEN** MUST NOT 产生新的退出意图，宿主窗口与会话进程不受影响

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

### Requirement: 工具结果图片渲染为图像

GPUI 工具卡 MUST 把结果 `content[]` 中的 `image` 块绘制为真实图像，位于该卡文本正文
之后、按出现顺序排列。显示尺寸 MUST 同时受「容器可用宽度」、「宽 480px」、「高
100px」三重上限约束（逻辑 px），保持原始宽高比且小图不放大；显示元素高度 MUST 与图
片实际显示高度一致，MUST NOT 在图像下方多占空白撑高卡片。须套用边长 4096px 与总像
素 2M 的栅格预算（超出等比缩小，矢量=像素无损）。单个图片块解码失败、数据畸形或尺
寸不可得时 MUST 仅回退该块的占位文本行（`[Image: <mime> <W>x<H>]`，同 TUI），MUST
NOT panic、MUST NOT 影响同卡文本与其它图片块的显示。

#### Scenario: 工具卡内 png 出图

- **WHEN** 工具结果 `content[]` 含一个合法 `image/png` 块
- **THEN** 卡片文本之后显示该图片，宽度不超过 `min(容器宽, 480px)`、高度不超过 100px 且宽高比与原始一致

#### Scenario: 高图按高度上限缩放

- **WHEN** 结果图片等比换算后高度超过 100px（如 1000x500、800x1200）
- **THEN** 显示高度压到 100px、宽度按宽高比同步缩小（分别为 200x100、约 67x100）

#### Scenario: 卡片高度不含多余空白

- **WHEN** 工具卡结果含一张合法图片并被渲染
- **THEN** 图片容器的布局高度等于图片实际显示高度，卡片底部不出现在图像下方的大块空白

#### Scenario: 超大图受栅格预算约束

- **WHEN** 结果图片换算后超过 4096px 边长或 2M 像素
- **THEN** 纹理按预算等比缩小后显示，不超限、不 panic

#### Scenario: 坏图回退占位

- **WHEN** `image` 块的 base64 数据损坏或无法解码
- **THEN** 该块位置显示 `[Image: <mime> ...]` 占位文本行，卡片其余内容与其它图片正常显示

#### Scenario: 多图按序显示

- **WHEN** 结果 `content[]` 含多个 `image` 块
- **THEN** 按出现顺序依次显示各图片，与文本正文顺序一致

### Requirement: 工具卡图片点击预览覆盖层

点击工具卡内已渲染的图片 MUST 打开与附件预览同型的覆盖层（全窗半透明遮罩 + 居中
≤ 窗口 90% 等比大图）；再点击任意处或按 Esc MUST 关闭。覆盖层打开时 MUST 吞掉全部
按键与鼠标点击。点击图片本体 MUST NOT 切换该工具卡的展开/收起；拖选收尾的鼠标松
开 MUST NOT 打开预览。图片不再 live（条目删除/切会话）时覆盖层 MUST 自动关闭；同
一时刻至多一个预览覆盖层（附件与工具图片共用一份预览状态）。

#### Scenario: 点图片打开大图预览

- **WHEN** 点击工具卡内一张已渲染图片
- **THEN** 覆盖层出现并居中显示该图，等比缩放且不超过窗口 90%

#### Scenario: 点击图片不切换卡片折叠

- **WHEN** 点击已有最终结果的工具卡内的图片
- **THEN** 仅打开预览覆盖层，该卡展开/收起状态保持不变

#### Scenario: 再点或 Esc 关闭

- **WHEN** 工具图片预览层打开时点击任意处或按 Esc
- **THEN** 预览层关闭，消息区与输入区回到原状态

#### Scenario: 覆盖层吞掉底层交互

- **WHEN** 工具图片预览层打开时点击/键入
- **THEN** 下层输入框、消息区与其它控件不响应任何点击或按键（除关闭动作外）

#### Scenario: 图片来源失效自动关闭

- **WHEN** 预览层打开时其所属条目被移除或会话被切换
- **THEN** 预览层自动关闭，不显示已不存在的图片

### Requirement: 工具结果图片的缓存与回收

同一内容指纹的图片 MUST 只解码/构建纹理一次并在重绘间复用；流式推进或普通重绘每帧
MUST NOT 重复解码。缓存 MUST 随会话条目与工具卡的 live 集合对账释放（条目更新/删除、
切会话、切主题等导致指纹变化时裁剪），MUST NOT 无界增长。

#### Scenario: 多帧重绘不重复解码

- **WHEN** 含工具结果图片的界面连续多帧重绘（图片内容未变）
- **THEN** 该图片只解码一次，后续帧复用缓存纹理

#### Scenario: 条目删除后释放

- **WHEN** 工具卡所属条目被移除或切会话导致该图片不再 live
- **THEN** 对应缓存项被裁剪释放，不残留

### Requirement: 工具结果图片的特性门控与范围边界

`gpui-support` 关闭时构建 MUST NOT 依赖图片解码库，产物行为与本变更前一致；终端 TUI
在含工具结果图片时 MUST 只显示占位行；markdown `![](...)` 图片语法与 user 消息图片
的渲染行为 MUST NOT 受本变更影响。

#### Scenario: 默认构建不带新依赖

- **WHEN** 以不带 `gpui-support` 的默认构建编译并运行终端 TUI
- **THEN** 依赖树不含图片解码库，含图片块的工具卡仍只显示 `[Image: ...]` 占位行

#### Scenario: markdown 图片语法不变

- **WHEN** assistant 文本含 `![alt](url)` 图片语法
- **THEN** GPUI 与 TUI 的渲染结果与本变更前一致（不因本能力被替换成图片）

### Requirement: GPUI 粘贴链与附件同源

GPUI 输入区的粘贴（`ctrl+v` 与宿主/平台粘贴动作）MUST 走与终端 TUI 相同的共享粘贴
链：剪贴板含图片时作为附件加入附件条（不插入文本），无图片时文本插入光标处，空则
无操作；附件状态 MUST 与共享应用状态同源（超限拒绝与提示、提交携带 `images`、
`ctrl+c` 清空连带清空、空输入 Backspace 删最后一张均与 TUI 一致）。

#### Scenario: 图片粘贴进附件条

- **WHEN** 系统剪贴板含图片时在 GPUI 输入区触发粘贴（未达上限）
- **THEN** 附件条出现该图片缩略图，输入框文本不被插入路径或乱码

#### Scenario: 文本粘贴不回归

- **WHEN** 剪贴板只有文本时触发粘贴
- **THEN** 文本插入光标处（与既有内建编辑器粘贴语义一致）

#### Scenario: 超限提示与清空

- **WHEN** 已有 4 张附件时再粘图片，或按 `ctrl+c`
- **THEN** 前者提示上限且不新增，后者文本与附件一并清空

### Requirement: 附件缩略图条

GPUI MUST 在输入区上方渲染附件条（无附件不占空间）：每张附件渲染为缩略图（高度
48px、按原图宽高比定宽，受可用宽度约束）并在右上角叠加 `✕` 按钮；点击 `✕` MUST
删除该张且 MUST NOT 触发预览；单张解码失败 MUST 回退为该位置的文字占位（序号 +
mime/尺寸），MUST NOT panic、MUST NOT 影响其它缩略图。缩略图与预览共用一次解码
结果并按内容指纹缓存、随附件删除/清空回收。

#### Scenario: 缩略图渲染

- **WHEN** ctrl+v 加入一张 800x600 png
- **THEN** 输入区上方出现高 48px、宽高比约 4:3 的缩略图与右上角 `✕`

#### Scenario: 点 ✕ 删除不触发预览

- **WHEN** 点击缩略图右上角 `✕`
- **THEN** 对应附件被删除，预览覆盖层不被打开

#### Scenario: 坏图回退文字占位

- **WHEN** 附件字节无法解码为图片
- **THEN** 该位置显示序号 + mime 的文字占位，其余缩略图正常，不 panic

### Requirement: 附件预览覆盖层

点击附件缩略图 MUST 打开覆盖整个窗口的预览层显示该图原图（按窗口可用尺寸 90%
等比缩放、居中、半透明遮罩）；再点击任意处或按 Esc MUST 关闭。覆盖层打开时 MUST
吞掉全部按键与鼠标点击（不落到下层控件/输入框/消息区）；附件被删除或全部清空时
覆盖层 MUST 自动关闭；解码失败 MUST 显示文字信息与关闭提示，MUST NOT panic。

#### Scenario: 点缩略图打开预览

- **WHEN** 点击一张附件的缩略图本体
- **THEN** 覆盖层出现并居中显示该图，等比缩放且不超过窗口 90%

#### Scenario: 再点或 Esc 关闭

- **WHEN** 预览层打开时点击任意处或按 Esc
- **THEN** 预览层关闭，回到原输入状态（文本与附件不变）

#### Scenario: 覆盖层吞掉底层交互

- **WHEN** 预览层打开时点击/键入
- **THEN** 下层输入框、消息区与控件不响应任何点击或按键（除关闭动作外）

#### Scenario: 附件清空自动关闭

- **WHEN** 预览层打开时对应附件被删除或提交清空全部附件
- **THEN** 预览层自动关闭，不显示已不存在的附件
