# TUI 使用说明（阶段 2：最小可见界面）

路线图阶段 2 的产物：用 ratatui 在通用终端里复刻 pi 的最小交互闭环。
协议与库层见 [`rpc-protocol-notes.md`](./rpc-protocol-notes.md)、
[`library-and-replay.md`](./library-and-replay.md)。

## 前置条件

- 本机已安装 `pi`（实测 v1.5.0），并**用原生 pi 完成过登录**
  （`~/.pi/agent/auth.json`）。本 TUI 不做交互式登录。
- 必须在**真实交互终端**里运行（需要 raw mode；非 TTY 会报
  "无法进入终端 raw/alt-screen 模式"并退出）。

## 启动

```bash
cargo run                       # 默认运行 TUI（default-run）
# 或指定：cargo run --bin pi-shell-rs
# 或先构建：cargo build && ./target/debug/pi-shell-rs
```

- `pi` 不在 PATH 时：`PI_BIN=/path/to/pi cargo run`
  （Windows 会自动在 PATH 上按 `pi.exe` → `pi.cmd` → `pi.bat` 解析，
  覆盖安装器放在 `~\.pi\agent\bin\` 的 `pi.cmd`；非 Windows 仍需 `pi` 在 PATH 上）
- 启动流程：进入 TUI → 拉起 `pi --mode rpc` → `get_state` 探活（15s）→
  进入界面。任何一步失败都会**恢复终端**后打印可读原因并以非零码退出。

## 斜杠命令（24 个全部可用）

完整命令表、每个命令的实现/简化/桩状态与差异原因见
[`slash-commands.md`](./slash-commands.md)。要点：

- 会话类：`/resume`（选择器+两段式删除）· `/tree`（导航/折叠/过滤/**即时搜索**/分支）·
  `/new` · `/clone` · `/fork` · `/session` · `/name` · `/compact`（压缩中本地排队）·
  `/quit`
- 选择器入口：`/model [搜索]`（精确匹配直切）· `/thinking [级别]`（未知级别红条）
- 信息与文件：`/copy`（OSC52）· `/changelog` · `/hotkeys` · `/export` · `/import`（确认后导入并切换）
- 设置类：`/settings`（简化：两开关）· `/scoped-models`（只读）· `/trust` · `/reload`
- 🚫 提示桩：`/share` `/bug`（网络上报）· `/login` `/logout`（不做交互式登录，靠预登录）
- 未命中的 `/xxx` 作为普通消息照常发送（与 pi 一致）——其中**扩展/skill/模板
  命令由 pi 内部拦截执行**；补全菜单会列出它们（描述带 `[extension]`/`[prompt]`/
  `[skill]` 标签），`/reload` 可让磁盘上新增/修改/删除的 skill、扩展、模板
  **立即生效**（驱动 pi 核心全量重载 + 刷新补全列表；扩展缺席时降级黄条如实说明）

### bash 模式（`!` 前缀）

- `!ls -la` 回车 → 走 `bash` RPC 执行，输出在消息区**实时增长**，完成后落为
  条目（`exit N` / `cancelled` / `truncated → 路径` 状态行）
- `!!cmd` → 结果**不进模型上下文**（条目带"（不进上下文）"标记）
- 仅 `!` 无命令体 → 按普通消息发送
- 运行中再提交 `!cmd` → 黄条警告（Esc 可中止）且**输入保留**；Esc 中止当前命令
- 压缩期间 `!cmd` 也可执行（对齐 pi：bash 先于压缩排队）

### 外部编辑器与剪贴板

- **Ctrl+G** 挂起 TUI（退出 alt-screen/raw、暂停键盘读取）→ 编辑器于
  `pi-editor-*/prompt.md` 打开当前输入 → 退出码 0 读回去 BOM/末尾换行回填；
  命令不存在/非零退出 → 黄条提示且输入不变
- **Ctrl+V** 平台后端（零第三方依赖）：macOS 图片 `osascript` JXA / 文本
  `pbpaste`；Linux `wl-paste`→`xclip`；Windows PowerShell。后端缺失/超时
  静默降级到下一环，均失败则无操作（不弹红条）。因图片直接作为**附件**加入附件条
  （不写临时文件、不插路径文本），提交时随 `prompt`/`steer`/`follow_up` 的
  `images[]` 发送；无图片时文本插入光标处；剪贴板为空则无操作。
- **附件条**（输入框上方，无附件时不占行）：每张一项 `[i] <ext> <WxH|-> <size> ✕`，
  最多 2 行（超出末行 `… N more`）；点 `✕` 删对应张（剩余序号重排连续），点条目本体
  无操作（不开浮层、不开始选区）；空输入按 Backspace 删最后一张；`ctrl+c` 清空输入
  连带清全部附件。上限默认为 4（代码常量，夹取 1..=16），超限粘贴给黄条且不改状态；
  上限**不写** `~/.pi/agent/settings.json`、`/settings` 无对应行（嵌入方经 `EmbedConfig.
  attachments_max` / setter 覆盖，见 `Docs/embedding-usage.md`）。
- 连带语义：压缩期本地排队项带附件（队列行 `[queued] <text> [+N img]`，补发 payload
  带 `images`）；斜杠命令与 `!` bash 执行时丢弃当前附件；`↑` 历史只存文本；
  `alt+up` / 流式 `esc` 取回**只恢复文本**（pi `clear_queue` 只回文本的限制，附件不回填）。
- 差异（对齐 pi 时省略）：无"复制选区"分支（本 TUI 无选区）、无剪贴板
  **文件列表**粘贴（链为 图片→文本）。

### 补全菜单

输入行首 `/` 即弹出候选：模糊过滤（说明列 = `参数提示 — 说明`）、↑↓/PageUp/PageDown
导航、Tab 应用、**Enter 补全并立即提交**、Esc 只关菜单；`/model `/`/thinking `
空格后有参数候选。最多 5 条，超出显示 `(i/n)` 滚动。菜单主列展示候选
label（条目名；`/` 菜单中 value==label 视觉不变）。

**`@文件` 补全**：输入 `@`（或 `@"带空格路径`）即弹文件候选——基础目录前缀
匹配 + `fd` 递归模糊（打分：文件名精确/前缀/子串、目录优先，取前 20）；
↑↓ 选中、**Tab 应用：文件补空格、目录不补空格可继续下钻**（含空格/标点路径
自动包 `@"…"`）、**Enter 只应用不提交**（对齐 pi：仅斜杠菜单回车 fall-through
到提交；再按一次回车才发送）、Esc 只关菜单；支持 `~`、`./`、绝对路径写法；
零命中或目录不存在静默收起。`fd` 不存在时回落为基础目录候选（差异见
`pi-tui-interaction.md`）。

**纯路径 Tab 补全**：菜单未开时按 **Tab** 触发，按光标前的路径 token 列出
文件/目录候选（无需 `@` 前缀）：光标前为空白或输入为空 → 列 cwd 顶层；
`src/mai` → 列 `src/` 下前缀匹配项。候选仅 readdir（不调 `fd`、无条数
上限，目录优先→字母序）；目录带 `/` 后缀。Tab 打开的菜单处于 **force 态**：
继续输入保持打开并按新 token 重过滤（可逐级下钻），退格至空白退回 cwd
列表不关，候选为空才静默关闭。恰 1 条候选时 Tab **直接插入不开菜单**。
应用规则：无 `@`、无尾随空格、目录保 `/`、含空白/标点路径自动包 `"…"`；
**Enter 只应用不提交**（同 `@` 菜单）。行首 `/` 且其后无空白时 Tab 不触发
（斜杠命令上下文由斜杠菜单负责）。

### 工具卡片

工具调用以结构化卡片渲染（头行 + 结果体），对照原生 pi：

- **运行中流式输出**：`tool_execution_update` 的部分结果实时进卡片，长命令
  执行期间可见已到达的输出，无需等结束。
- **计时**：运行中显示 `Elapsed 4.2s`（每秒刷新），结束后 `Took 4.2s`
  （服务端 `durationMs` 优先）；格式 `4.2s` / `1m 30s` / `2h 3m 4s`。
- **背景面板**：整卡背景按状态着色（运行灰 / 成功墨绿 / 失败暗红），
  叠加在状态文字之上。
- **头行**：`● name · 关键参数 · 状态 · 计时`。bash 为 `$ <cmd>` +
  `(timeout Ns)`；read 带行范围（`:1-20`）与折叠态 compact 分类
  （`[skill] <目录名>`、`resource`、`docs`）；grep/find/ls 带 glob/limit；
  未知工具为 `name key="value"` 参数摘要（展开态逐参数分行）。
- **折叠预览**（Ctrl+O 切换）：按工具保留行数——bash **尾部** 5 行
  （exit code 在末尾可见）、grep 15、find/ls 20、write 10（带总行数）、
  其余头部 10 行；截断时带 `... (N earlier/more lines, ctrl+o to expand)`
  提示。exit 状态行与截断警告不参与折叠，始终可见。
- **语法高亮**：read/write 卡片的文件内容按扩展名着色（与聊天区代码块
  同一主题）；未知扩展降级纯文本，折叠预览与展开态着色一致。
- **edit 行内变更高亮**（`align-edit-diff-rendering`）：diff 的 `-`/`+`
  行整体红/绿；**恰 1 行改 1 行**时行内做词级分段——共同前导缩进与未变
  词不染，仅变更词反视频标出（多行块维持整行）；无 `details.diff` 的
  降级路径（old/new 行级对比）对单行修改对同样处理。
- **edit 执行前预览**：参数齐全、结果未到（运行中）时卡片先行展示将要
  发生的 diff（app 层独立线程读文件计算，不阻塞界面）；文件缺失或
  oldText 不匹配 → 红底卡头 + 错误文案；结果到达后自动以结果 diff 替换、
  预览态清除（会话切换/树导航重建时一并清空，不串卡）。
- **截断警告**：带具体数字/路径——bash `[Full output: <path>]` + 行数/字节
  详情，grep/find/ls 各自 limit（`500 matches limit` 等），read 三形态
  （首行超限/行数/字节）。

### skill 调用消息块

pi 把 `/skill:<name> args` 展开成 `<skill name="..." location="...">…</skill>` 用户消息后，
本 TUI 会把它渲染成独立可折叠块（不再直接露原始标签与整篇技能正文）：

- **折叠态（默认）**：单行 `[skill] <name> (ctrl+o to expand)`，隐藏技能正文。
- **展开态**（`Ctrl+O` 全局或左键点击该块）：`[skill]` 标签行 + 含名称标题的
  markdown 技能正文。
- 尾部追加的用户文本（`\n\n` 分隔）作为独立普通用户消息 `You: …` 渲染；
  无追加文本时不产生空用户行；不匹配整条格式的消息仍按普通用户消息显示。
- `Ctrl+O` 使 skill 块与工具卡一起跟随全局展开/折叠并清除单块覆盖；左键点击
  单个 skill 块只切换该块（不清全局、不影响他块），点击会清除当前选区。
- 视觉差异（已知）：复用现有 ANSI 配色与行式布局，**不**铺整块背景色、不加
  上下空白行/左右 padding，也不新增主题字段（`customMessage*` 未复刻）。

## 界面布局

```
○ idle  session-name  thinking:off  model:xxx  ↑1.2k ↓340 R8.0k W0 $0.012  CH98.3%  45.2%/1.0M (auto)
                                          ← 状态行（phase·会话名·模型·累计用量·上下文·提示）
┌────────────────────────────────────┐
│ You: 你的消息                       │  滚动消息区（PageUp/PageDown 回看，默认贴底跟随）
│ # H1 heading                       │  assistant 回复按 markdown 渲染
│ **bold** 与 `code`、列表、引用        │  （标题/粗体/斜体/行内代码/链接）
│ ┌─ rust ─                          │  代码块：边框+语言标签+语法高亮
│ │ fn main() { … }                  │
│ └─                                 │
│ <thinking N chars>                 │  思考块（默认折叠，Ctrl+T 展开，点击单块切换）
│ [skill] deploy (ctrl+o to expand)  │  skill 调用块（默认折叠，Ctrl+O/左键单块切换；展开显示 markdown 正文）
│ You: 追加的用户文本                  │  尾部用户文本独立普通用户消息
│ ● read Cargo.toml · done · Took 0.0s│  工具卡片（红=error 黄=running 绿=done）
│ exit 0                             │  运行中流式输出+Elapsed；展开态含结果/diff（Ctrl+O 切换）
└────────────────────────────────────┘
[queue] 排队中的 follow_up 消息        ← 队列带（空队列不占行，最多 2 行）
[widget] 扩展 setWidget 的行              ← widget 区（未设置不占行）
┌ input (enter: send · q/esc: quit) ┐  输入框
│ 输入的文本                         │
└───────────────────────────────────┘

浮层（居中覆盖，Esc 关闭后底层无损）：
┌─ Model (ctrl+l) ─────────────┐   模型/thinking 选择器、
│ > MiMo-V2.6-Pro   (provider) │   扩展 select/confirm/input/editor
└──────────────────────────────┘   对话（editor 为多行：Enter 提交·Alt+Enter 换行）
```

### 状态行用量段（add-status-line-context-usage）

左段依次为：**累计用量** `↑input ↓output RcacheRead WcacheWrite`、**累计费用**
`$x.xxx`（为 0 时省略）、**缓存命中率** `CHxx.x%`、**上下文占用**
`45.2%/1.0M (auto)`。

- **累计语义**：上一段数字来自 pi `get_session_stats` 的全会话累计
  `tokens`/`cost`（含 compaction / toolResult usage），不是"上一次请求"。
- **刷新时机**：启动握手、切会话链、`agent_end`、`compaction_end`、换模型
  各刷一次；流式期间按 1s 节流随 `message_update` 刷新。刷新失败静默保留
  上一次数字（同一会话内滞后 ≤1s），不弹错误条。
- **切会话空窗**：transcript 重建瞬间清空快照，累计段/上下文档/CH% 整段
  隐藏，新会话 stats 到达后恢复（避免旧会话的 `$0.012` 挂在新会话上）。
- **CH%**：由最近一次 usage 计算 `cacheRead/(input+cacheRead+cacheWrite)`；
  usage 未达（切会话后首响应前）或分母为 0 时隐藏。
- **上下文档**：百分比来自 pi `contextUsage.percent`；`>70%` 黄、`>90%` 红；
  压缩后 pi 返回 `percent: null` → 显示 `?/1.0M`（尚无新响应，不能给出可信
  百分比）；`contextUsage` 缺失（模型无上下文窗口）时整段隐藏。
- **`(auto)`**：`autoCompactionEnabled=true` 时追加；关闭或未知不显示。
  来源 `get_state`，`/settings` 里切换 `autoCompact` 后本地同步翻转。
- **单行约束**：左段变宽会收紧右端提示预算；左段满载时提示让位（不撑高
  状态行、不遮挡输入区）。

## 键位

> **键位语义已对齐原生 pi**（见 [`pi-tui-interaction.md`](./pi-tui-interaction.md)）。
> 注意：`Shift+Enter` 与 `Ctrl+-`（undo）依赖 **kitty 键盘增强协议**（启动时自动探测，
> iTerm2/kitty/wezterm 支持；不支持的终端请用 Ctrl+J 换行）。启动探测最多等待 2 秒。

| 按键 | 行为 |
|---|---|
| 可打印字符 / 退格 | 编辑输入（多行缓冲，光标处编辑） |
| Enter | 发送 prompt（空/空行不发送）；流式中 = **steer 打断重定向**（带 streamingBehavior） |
| Shift+Enter / Ctrl+J | 换行（多行输入，输入区随行数增高、上限 8 行） |
| Alt+Enter | 流式中排队 follow_up；**空闲时等同普通 Enter** |
| Alt+Up | 取回全部排队消息到输入框（clear_queue；队列空时无操作） |
| 光标 | ←→/Ctrl+B/F、↑↓ 跨行、Home/Ctrl+A、End/Ctrl+E、Alt+←→（词） |
| 删除 | Delete（向后删）、Ctrl+W/Alt+Backspace（后删词）、Alt+D（前删词）、Ctrl+U（删至行首）、Ctrl+K（删至行尾） |
| kill-ring | Ctrl+K/U/W/D 的删除入环；Ctrl+Y 粘贴、Alt+Y 回退粘贴（yank-pop） |
| Undo | Ctrl+-（kitty 终端）撤销最近一次编辑 |
| Ctrl+C | **单击=清空输入；500ms 内双击=退出** |
| Esc ×2（空输入，500ms 内） | **打开会话树**（按 `doubleEscapeAction` 设置：tree/fork=开树，none=禁用；`/settings` 可改）——单次 Esc 无动作 |
| `!command` 回车 | **执行 bash**（不发给模型）；输入以 `!` 起始时边框变黄提示；`!!command` 结果不进模型上下文 |
| Esc（bash 运行中） | 中止当前 bash 命令（优先于双击开树；输入非空也生效） |
| Ctrl+G | **外部编辑器**：挂起 TUI 打开编辑器（`settings.json externalEditor` → `$VISUAL`/`$EDITOR` → nano），保存退出回填输入；失败黄条且输入不变 |
| Ctrl+X | 复制最后一条回复到终端剪贴板（OSC52，同 `/copy`） |
| Ctrl+V | 粘贴剪贴板：图片→加入输入框上方附件条（不写临时文件/不插路径），否则文本→光标处插入；空则无操作；超限给黄条 |
| ↑ / ↓ | **输入历史浏览**（`add-input-history`，与 pi 同源）：输入区首行且（空 / 浏览中 / 行首）按 ↑ 进入或上翻历史（行中先回行首、再按才进）；末行浏览中 ↓ 下翻、翻过最新完整还原草稿（含光标）；内容变更（打字/粘贴/删除）与提交退出浏览（草稿丢弃、浏览文本就地留驻）；历史 = 本会话 user 消息（启动/切会话/树导航幂等重建、提交入栈、上限 100）；补全菜单打开时仍为菜单导航 |
| Ctrl+D | **仅输入为空时退出**（非空 = 光标处向后删字符） |
| Esc（流式中） | 发送 abort **并恢复排队消息到输入框**，回到空闲 |
| Esc（空闲） | **无操作**（不退出、不清空——对齐 pi） |
| Ctrl+T | 切换 thinking 块展开/折叠（默认折叠为单行占位；**并重置单块状态**——所有 thinking 跟随新全局） |
| PageUp / PageDown | **消息区整页回看**：上/下滚动一屏（保留 4 行上下文重叠）；上滚后新内容不抢位（视口钉住），滚回底部恢复贴底跟随；补全菜单打开时仍为菜单翻页 |
| 鼠标滚轮 | **消息区按行滚动**：慢速 1 行/事件，快速连滚按速度加速（至多 6 行/事件）；Alt+滚轮 5 倍行数；浮层打开时忽略（不滚被遮住的消息区） |
| 滚动条（消息区右列） | **瞬态显示**：内容超视口时滚动即显、1 秒无滚动即隐（内容不超一屏不显示，仅内容增长不触发）；悬停 → 拖动条加粗 `█` 常显；点轨道跳转 / 拖 thumb 跟手（该列按下不穿透为卡片/thinking 点击；浮层打开时忽略） |
| Ctrl+↑ / Ctrl+↓ | **跳到上/下一条消息起点**（用户与 assistant 条目；ctrl+shift+↑/↓ 同义）；到端点分别归顶 / 贴底恢复跟随；跳转同样点亮滚动条；补全菜单不消费该键、浮层打开时无效。**macOS 注意**：若 plain `ctrl+↑/↓` 被系统 Mission Control / App Exposé 抢占（终端收不到，pi 同样收不到），改用 **`ctrl+shift+↑/↓`**（pi 同款备用键，系统默认未占用） |
| Ctrl+Home / Ctrl+End | 消息区绝对**顶 / 底**（底 = 贴底恢复跟随） |
| Shift+PageUp / Shift+PageDown | **半页滚动**（页长一半、至少 1 行）；补全菜单打开时仍为菜单整页翻页 |
| 鼠标左键点击 | **消息区背景：拖拽选中文本**（双击选词含路径整体、三击选行、贴边自动滚动，释放即自动复制 + `Copied!`）；**组件行**（工具卡片 / thinking 块 / skill 调用块）：单块展开/收起切换（运行中卡点击无效；skill 尾部用户文本行不属组件块可正常起选；点普通文本行即起选）；Ctrl+O / Ctrl+T 全局切换并**重置对应单块状态**（全部跟随新全局；Ctrl+O 同时覆盖 skill 与工具卡）；滚动条列维持滚动条语义（不开始选区） |
| /resume·/tree 内 ctrl+d | 会话两段式删除（再按一次确认；拒绝删除活跃会话） |
| /tree 内 ctrl+o / ←→ | 过滤模式循环 / 折叠展开子树 |
| /tree 内直接键入 | **即时搜索**：可打印字符入查询（空白分词、全部命中、大小写不敏感子串）；backspace 删字符；Esc 先清查询（面板保持）再按才关；标题区显示 `filter:… · search:"…" (n 命中)`，零命中黄字提示；搜索与过滤/折叠正交叠加 |
| Ctrl+O | 切换工具卡片输出与 skill 调用块展开/折叠（默认按工具折叠：bash 尾 5 行 / grep 15 / find·ls 20 / 其余头 10 行，带隐藏行数提示；skill 默认折叠单行 `[skill] <name> (ctrl+o to expand)`），并清除对应单块覆盖 |
| Ctrl+L | 打开模型选择器（↑/↓ 导航，Enter 应用，Esc 取消） |
| Ctrl+P / Shift+Ctrl+P | 循环切换模型（下一个 / 上一个） |
| Shift+Tab | 循环 thinking 级别 |
| Alt+T | 打开 thinking 级别列表选择 |
| Ctrl+F1 等 | F 系列与未绑定组合均被忽略（不插入字符） |

**退出方式只有两种**：`Ctrl+D`（输入为空）与 `Ctrl+C` 双击。`q` 不退出；空闲 `Esc`
单击无动作、**双击（空输入）打开会话树**
（`q` 是普通字符——输入含 q 的单词不会误退出，与 pi 一致）。

流式期间按 q **不会**退出（会作为文本进入输入框），与 pi 的"esc 中断优先"语义一致。

## 等待反馈状态（session-wait）

工具结果携带等待标记后，会话进入**等待反馈**状态（业务用 ticket 换反馈的
场景）。等待与空闲/流式**正交**，状态落在会话旁的伴生文件
`<会话名>.wait.json`（pi 与本仓的会话列举都只认 `.jsonl`，该文件两边都看不见）。

**外观**

- 状态行 phase 段：空闲且等待时显示黄色 `◐ waiting <等待标识>`（取代
  `○ idle`）；**流式时仍显示 `● streaming`**，等待不掩盖相位区分。
- 黄条提示（每次被拦按键刷新）：
  `等待反馈中（<等待标识>）：输入已禁用，滚动/退出仍可用`。

**禁入范围**（等待期间全禁，只放行白名单）

| 放行 | 拦截 |
|---|---|
| 消息区滚动：PageUp/PageDown、Shift+PageUp/Down 半页、Ctrl+↑/↓ 提示跳转、Ctrl+Home/End 顶底 | 字符编辑、退格、方向键/Home/End 光标移动、粘贴 |
| 退出：`Ctrl+C` 双击、**空输入** `Ctrl+D` | 提交：Enter / Alt+Enter、Shift+Enter 换行 |
| 中止生成：流式 `Esc` | 斜杠命令（`/...` 不发送）、`Ctrl+L` 模型选择器等浮层/选择器入口 |
| 鼠标滚轮与选区（指针事件不经按键闸门） | 补全菜单、`Tab` 路径补全、双击 `Esc` 开会话树/分支入口 |

细节：

- 被拦截时**输入框内容保留不清空**，且不发出任何 RPC 命令。
- `Ctrl+D` 仅**空输入**时放行（退出）；输入非空时它是删字符，属编辑，同样拦截。
- 双击 `Esc` 在等待期一律不触发 `doubleEscapeAction`（`tree`/`fork`/`none`
  均不打开入口，`tree`/`fork` 给出上述黄条说明）。
- 等待置位时会**关闭已打开的浮层与补全菜单**，避免浮层先吃掉按键导致闸门
  够不着。
- **终端 TUI 无交付入口**：本形态不起工具桥，进不了新等待，只可能打开一个
  已在等待的会话——此时同样禁入并给黄条说明，关掉即可；反馈交付由有桥的
  形态（`pi-shell-gpui` 窗口 / 嵌入 `EmbeddedApp::deliver`）完成。

## 业务接管状态（host-session-api）

宿主可以把输入**交给业务层接管**：Agent 只与业务对话，人不再直接介入。
与等待一样，接管与空闲/流式**正交**，只是一把独立的输入闸门开关。

**触发与解除**

- 进入：宿主调 `EmbeddedApp::lock_input()`（GPUI 窗口另经 DebugView 的
  `lock_input` 按钮，入口在状态行右端）。
- 解除：宿主显式调 `EmbeddedApp::unlock_input()`——**没有自动解除条件**，
  何时恢复人机交互只有业务方知道。
- 终端 TUI 无入口（同等待：本形态不起宿主通路）。

**外观**

- 黄条提示（每次被拦按键刷新）：
  `由业务接管中：输入已禁用，滚动/退出仍可用`。
- 输入区占位：GPUI 窗口在**空输入**时显示 `由业务接管中…`；终端 TUI 与
  embed 的 ANSI 输出无占位机制，以黄条为准——**与等待逐表面同构**。

**禁入范围**：与上节「等待反馈状态」的白名单**逐项一致**（同一函数
`wait_gate_allows`）——放行 = 消息区滚动 + 退出/中止，其余（编辑、提交、
斜杠命令、浮层/选择器入口、补全、双击 Esc）全拦；`Ctrl+D` 仅空输入放行。
被拦时输入保留不清空，且不发出任何 RPC 命令。

**与等待叠加**：两者可同时成立；此时黄条与占位**呈现等待优先**（等待带
标识、信息量更大），闸门行为本身不受影响。

## 项目未信任提示（trust-visibility-and-approve）

pi 的项目信任是**加载门**：未信任时 `.pi/settings.json`、`.pi/mcp.json`、
`.pi/extensions|skills|prompts|themes`、`SYSTEM.md`、`APPEND_SYSTEM.md` 与
（含祖先目录的）`.agents/skills` 全部**被跳过**。RPC 模式没有 pi 的交互式信任
选择器，所以本仓用一条注入扩展把状态报回来：

```
bridge-extension/trust.ts   session_start → ctx.isProjectTrusted()
        │  ctx.ui.setStatus("pi-shell-trust", "trusted" | "untrusted")
        ▼
App（解成三态）  Some(false) → 状态格写 `project untrusted (/trust)`
                Some(true) / None → 不占格
```

- **只在未信任时显示**：已信任与「未知」（扩展未回报、启动未完成、切会话空窗）
  都不占状态格，界面与无此能力时一致。
- **未知不猬**：没有报告时不会当作已信任，宿主查询也返回未知。
- **每次 `session_start` 重报**（启动/新建/恢复/分叉/`/reload`）；切会话瞬间先
  回未知，不串上一个会话的结论。
- 注入是**无条件**的（任何形态、无论有没有工具注入）；写临时文件失败只打一行
  stderr 降级为未知，不阻断启动。
- 消除提示的办法与 pi 一致：`/trust` 落盘信任决定后**重启**（本仓 `/trust` 只
  写当前 cwd 一条，不含 pi 的 Trust parent / session-only 三项）。
- `--approve`（仅嵌入侧 `EmbedConfig.approve`）：一次性放行，**比「信任当前项目」
  更宽**——压过 `trust.json` 里已存的 `false`、对本次进程所有 cwd 生效，且不写盘；
  standalone TUI 无此开关（需要时用 `pi_args` 透传）。

## 与原生 pi 的已知差异

- **不支持的 markdown**：表格按原文纯文本显示；LaTeX/mermaid 不渲染
  （降级为暗色原文/代码样式）；图片不显示（显示 `(image: url)` 提示）。
  例外：**GPUI 窗口**（`--features gpui-support` 的 `pi-shell-gpui`）会把顶层已闭合的
  ```` ```mermaid ```` 围栏渲染成矢量图（change `add-gpui-mermaid-rendering`）——
  图种未编入 / 语法错 / 过窄放不下时仍回落原生代码块；终端 TUI 保持不渲染；
  图的配色只跟 gpui 暗/亮二值，不与 pi-shell palette 逐色对齐。
- **工具结果图片块**（change `add-image-placeholder-and-gpui-rendering`）：
  工具结果 `content[]` 的 `image` 块不再被静默丢弃。终端 TUI 按 pi 的回落格式
  在卡片正文之后显示占位行 `[Image: <mime> <W>x<H>]`（尺寸解析不出时为
  `[Image: <mime>]`），随正文同规则折叠；GPUI 窗口则真正解码渲染图片
  （宽 ≤ `min(容器宽, 480px)` 等比、4096px/2M 像素预算、按内容指纹缓存并随
  live 集合回收、单张解码失败回退占位行）。终端内联图片（Kitty/iTerm2 协议）
  仍不做（见 `Docs/roadmap.md` 第三档挂账）。
- **skill 调用块的视觉差异**：语义已对齐 pi（折叠单行 `[skill] <name>
  (ctrl+o to expand)`、展开标签+markdown 正文、尾部用户文本独立、Ctrl+O 全局
  与左键单块切换），但**不复刻** pi 的 `customMessageBg` 整块背景、`paddingY=1`
  上下空白与 `outputPad` 左右 padding，也不新增 `TuiTheme` 主题字段，沿用现有
  ANSI 配色与行式布局。
- Windows 键位差异（pi 在 Windows 用 ctrl+q 等）未做平台分支——当前只按
  macOS 键位实现。
- **Windows 家目录解析与 pi `os.homedir()` 对齐**（`fix-windows-home-and-default-build`）：
  会话根 `~/.pi/agent/sessions` 与全局 `settings.json` 的 `~` 在 Windows 上
  依次取 `$HOME`（仅限绝对路径形式，MSYS 形式 `/c/Users/...` 不采信）→
  `$USERPROFILE` → `$HOMEDRIVE`+`$HOMEPATH`，因此 PowerShell/cmd 等
  **无 `$HOME` 环境**下 `/resume`、`/settings` 仍指向真实家目录（实测
  `/reload` 通知条应显示 `C:\Users\<user>\.pi\agent\sessions`，不再
  是 `/.pi\...`）；POSIX 行为不变。
- 鼠标选区已由应用自建落地（`add-select-to-copy`，pi select-to-copy
  同款）：背景**拖拽选中文本**（双击选词、三击选行、贴视口边自动滚动），
  **释放即自动复制**并提示绿色 `Copied!`；原先的 Shift 透传 workaround
  不再需要。thinking/工具卡行与滚动条列按下仍走各自语义。
- 工具卡片覆盖 read/bash/edit/write/grep/find/ls（其余走通用卡片兜底）。
- **Alt+T 打开 thinking 列表**与 `/thinking` 斜杠命令**都可用**（两者等价，
  pi 原生只有后者）；级别循环 Shift+Tab 与 pi 一致。
- 扩展 `editor` 弹层为终端内最小多行编辑（Enter 提交 / Alt+Enter 换行）；
  外部 $EDITOR（Ctrl+G）已由差异 #9 落地，不含 pi 编辑器的 kill-ring/undo 高级能力。
- 选择器暂无输入即筛（fuzzy filter），靠 ↑/↓ 导航。
- 斜杠命令 24 个全部可执行（实现/简化/桩见 `slash-commands.md`）；树内搜索已落地
  （`add-tree-search`），`@文件` 补全已落地（`add-at-file-completion`，fd 缺失时
  回落基础目录候选、消息内为字面量而非 pi 附件语义）；标签编辑不做（差异 #14）。
- 会话列表仅当前项目（pi 的 listAll 双列表未实现）。
- **Shift+Enter / Ctrl+- 依赖 kitty 键盘协议**（启动时探测，最多 2s；不支持的
  终端上换行请用 Ctrl+J，undo 无替代键）。
- 输入区超长单行按水平滚动显示（不视觉换行）；Tab 纯路径补全已落地
  （`add-path-tab-completion`）。
- **未信任提示位置不同**：pi 在聊天区画一行黄色文字（`This project is not trusted…`），
  本仓改为状态栏常驻状态格 `project untrusted (/trust)`（见「项目未信任提示」）；
  已信任时两边都不提示。

## GPUI 构建模式（可选特性 `gpui-support`）

默认构建不依赖 gpui-kit/kameo、行为与既往逐字节同源。双矩阵验证命令：

```bash
# 列 A（现状，必须始终全绿）
cargo test
cargo clippy --all-targets

# 列 B（GPUI 路径）
cargo test --features gpui-support
cargo clippy --all-targets --features gpui-support

# 独立窗口（仅特性构建存在；PI_BIN 可指定 pi 二进制）
PI_BIN=/path/to/pi cargo run --bin pi-shell-gpui --features gpui-support

# 独立窗口启动参数（set-host-form-contract 6.1/6.2；--help 看全部）
#   --host-form         宿主构造路径：会话留在窗口进程，组件不持有会话所有权
#   --pi-bin <路径>     覆盖 pi 二进制（等价 PI_BIN 环境变量）
#   --cwd <目录>        会话工作目录（pi 在该目录下运行）
#   --prompt <文本>     启动即提交初始输入（无需人工输入即可复现场景）
pi-shell-gpui --host-form --cwd /path/to/project --pi-bin /path/to/pi --prompt "..."

# 渲染探针：打印每帧构帧耗时与行数（定位卡顿）
PI_GPUI_RENDER_PROBE=1 cargo run --bin pi-shell-gpui --features gpui-support
```

注：Cargo.lock 会记录 gpui-kit/kameo 条目（Cargo 锁全特性图，无法避免），
但列 A 不下载、不编译、不链接它们（`cargo tree -e normal` 无该两系条目）。

窗口形态要点（`add-gpui-support`，与 ratatui 路径并存）：

- **独立窗口的两条构造路径与启动注入**（`set-host-form-contract` 6.1/6.2）：
  默认路径 `new()` 把会话按值移交组件（关窗由组件 `on_app_quit` + Drop
  回收 pi）；`--host-form` 走 `from_parts()`——会话留在窗口进程、组件只取
  三件可复制值（actor/commander/probe），组件释放后会话**存活且可再次挂载**，
  事件循环退出后由窗口进程回收（宿主形态不注册退出钩子）。`--prompt` 经
  `GPUIAgentTerminal::submit_prompt` 走与回车相同的提交通路发起对话，
  配合 `--cwd`/`--pi-bin` 可零人工输入复现场景。行为验证见
  `tests/gpui_embed_contract.rs`（`takeover_form_*` / `host_form_*`），
  真机冒烟用法见 §「独立窗口启动参数」与 `Docs/pi-tui-interaction.md` §8。

- 独立窗口主题三模式（`add-gpui-theme-modes`）：`light | dark | system`
  三态，默认 **system**——启动按 OS 外观解析、运行中随系统外观热切换
  （`observe_window_appearance` 订阅，回调仅 system 态动作）；`/settings`
  浮层新增 `theme` 行循环选择（system → light → dark），**只改内存态
  不落盘**（重启回默认 system；与 doubleEsc 行回写文件的行为不同，pi
  `settings.json` 的 `theme` 键由主项目持久化，本仓不读不写）。配色 =
  双调色板：语义 token 与 pi `light.json`/`dark.json` 同源预计算（pi-tui
  同算法），面板底自有（浅色现值 / 深色手调）；**工具卡随模式取色**
  （浅色浅卡深字——替换早期白面板+深卡混血，为 pi 同源新基准）；滚动条
  track/thumb 覆写为 pi 值；内建控件随 kit Theme 同 mode 切换。已知边界：
  pi auto（`light/dark` 配对）与自定义主题名不解析；syntect 语法主题两
  模式同用 `base16-ocean.dark`。
- 输入区形态（`simplify-gpui-input-chrome`）：白底（与消息区同底）+ 直角
  边框——**浅色纯黑、深色浅色系（pi dark 同源）**；常态 1px、聚焦加粗 2px；
  `Textarea` 加 `appearance(false)`
  剥除 kit 内建底色/圆角/聚焦光环，编辑语义仍由内建编辑器自理。
- 渲染优先用 gpui-kit 内建控件：消息区 = 内建虚拟滚动 + 内建 markdown
  （代码高亮随 kit 特性），输入区 = 内建 TextArea（auto_grow 1..6 行、
  内建光标/撤销），状态行 = 内建 status_bar（phase/model/累计用量/上下文档 +
  提示右段，语义与 TUI 同源）。
- 全局键位与 TUI 语义一致：enter 提交（流式带 `steeringBehavior:"steer"`）、
  alt+enter 排队、esc 流式中断/空闲无操作、ctrl+c 清空；shift+enter 换行；
  **ctrl+t / ctrl+o 切换 thinking / 工具卡全局展开**（与 `key_intent` 同源
  经三区路由进共享分发，不落入输入框，切换时同 TUI 清单块/单卡覆盖）；
  编辑键（撤销 cmd-z/ctrl-z、kill、词移等）由内建编辑器自理，不逐键对齐 TUI。
- 输入历史（`add-input-history`）：↑/↓ 与 TUI 同源共享分派——首行/末行
  条件成立交共享层（历史步进/行首/行尾，ToApp 自带回写桥），条件外原生
  移动；行位读 Textarea 实时光标（原生移动不回写镜像）；内容变更退出
  浏览、程序化回写不误退出。已知差异：行位判定用逻辑行（pi 用视觉行，
  折行长条目边界近似）；纯鼠标点击不退出浏览（pi 点击退出）。
- P1 键位补线（`align-gpui-input-scroll`）：`alt+up` 取回排队消息到输入框、
  `ctrl+p` / `ctrl+shift+p` 循环切换模型（下一个/上一个）、`shift+tab` 循环
  thinking 级别、菜单关闭时 `tab` 强制路径补全、`ctrl+x` 复制最后回复
  （注入 sink 优先、否则 OSC52 写启动终端，与 `/copy` 同通路）、`ctrl+v`
  文本粘贴（内建编辑器 Paste 行为，光标处插入）；补全菜单打开时这些键
  保持菜单语义、`ctrl+↑/↓` 照常跳消息区。
- GPUI 对 TUI 的键位差异：`ctrl+j` 内建无换行绑定（实测记录，**不桥接**
  `App.editor`——文本所有权留内建编辑器）；外部编辑器 `ctrl+g` 未接
  （窗口形态单拎）、`ctrl+d` 退出语义不映射（窗口走关闭键）。
  `ctrl+v` / 平台粘贴（Cmd+V、Paste 动作）已与 TUI 同源（change
  `add-image-attachments-and-preview`）：图片→附件条、文本→光标处插入；
  GPUI 附件条为缩略图（高 48px、按宽高比定宽、右上角 `✕`），点缩略图打开
  预览覆盖层（居中 90% 等比、再点任意处或 Esc 关闭、附件删/清空自动关闭）。
- 消息区滚动（`align-gpui-input-scroll`；滚动真相 = 内建虚拟滚动状态，
  不经共享 `App.scroll`、不碰输入区）：`PageUp`/`PageDown` 整页回看、
  `shift+PageUp/Down` 半页、`ctrl+home`/`ctrl+end` 绝对顶 / 底（底 = 恢复
  贴底跟随）、`ctrl+↑`/`ctrl+↓`（`ctrl+shift` 同义）按消息边界跳转——消息 =
  用户与 assistant 条目，通知与 `!` bash 不构成跳转点，到端点归顶/贴底。
  补全菜单打开时 `PageUp/Down` 归菜单翻页、`ctrl+↑/↓` 照常跳消息区；
  浮层打开时不滚动。**页粒度差异（已知）**：GPUI 为条目粒度估算步进
  （段落拼接 + 容量定律 760px/64 字符，spike 实测落点误差 ≪ 1/3 视口，
  见 change tasks 1.1 结论），与 TUI 行级页长存在粒度差，方向/端点语义一致。
- 消息区滚动条（`align-gpui-input-scroll`）：内建滚动条显式启用——内容
  超视口时消息区右缘轨道（16px）可见、点/拖改变视口，不足一屏不显示，
  浮层遮罩下不可交互；**与 TUI 瞬态语义差异（已知）**：显示时机/淡入淡出/
  悬停手感以宿主内建组件为准（滚动后短暂驻留 + 悬停显示），不做 TUI 的
  “滚动即显、1 秒无操作即隐、悬停加粗常显”逐语义对齐（绘制与连续拖动手感
  由组件自身套件覆盖）。
- 卡片/通知/bash/thinking 语义与 TUI 同源（`align-gpui-card-rendering`）：
  消息区条目全部消费共享中性模型——工具卡（头行参数/折叠策略/计时/红绿
  diff runs/受保护尾部，面板底色三态）、thinking（空块不占行、折叠
  `<thinking N chars>` 占位、单块点击切换）、通知（`[kind]` 前缀 + 粗/斜/色）、
  bash 条目（**运行中尾槽** `$ cmd` + 实时输出 + `⟳ 运行中…（esc 中止）`，
  落条目后收敛为尾部 500 行截断 + `…（已截断 N 行）` + `exit` 状态行；
  命令行黄粗与 TUI 同，浅底用暗黄适配）；
  **仅已有结果的卡/thinking 块点击翻转共享覆盖表**（运行中卡点击无效），
  运行中工具每 1s 自动重绘 `Elapsed` 走字（结束即停）；**skill 调用块**与 TUI
  同语义：折叠单行 `[skill] <name> (ctrl+o to expand)`、展开 `[skill]` 标签 +
  markdown 正文、尾部用户文本独立 `You:` 渲染、左键单块点击（带选区防护）与
  `ctrl+o` 全局切换清覆盖，折叠态不渲染正文/不纳入 mermaid 缓存。
- 消息区与输入区之间两条可选带（空则不占位）：**队列条**（复用
  `view::queue_lines`：`[steer]`/`[queue]` 前缀、最多 2 行 + `… N more`）与
  **扩展 widget 面板**（` widget ` 标题上边框、青色文字；`setWidget` 数据
  写入即显、`widgetLines` 为 null 清除）。
- 悬浮层/选择器（`add-gpui-overlays`）：14 个变体从共享 `App.overlay`
  直绘（全窗遮罩 + 居中面板，样式取主题 token）；浮层打开时全部按键进
  共享分发（esc 关闭 / enter 应用 / ↑↓ 导航，Tree 搜索中 esc 先清查询，
  ctrl+c 仍全局清空）、滚轮被遮罩忽略（不滚被遮住的消息区）；打开键
  alt+t（thinking 选择器）、ctrl+l（model 选择器，与 `key_intent` 同源）。
- 斜杠命令全集分发（`align-gpui-input-scroll` 拆除子集闸门）：全部已知
  命令与终端 TUI 同分发——查讯型展示结果、可开浮层型开浮层（无参
  `/model`、`/thinking` 开选择器）、本地执行型执行共享语义（`/new /clone
  /name /export /reload /compact /copy …`）、桩型同款提示（`/share /bug
  /login /logout`）；未知 `/xxx` 按普通文本发送；`/mo` 补全 Tab 应用回写
  内建编辑器。
- 流式事件经泵攒批合并为单帧重绘；空帧构帧实测 ~0.1ms（字体族进程级缓存）。

## 调试视图（DebugView，host-session-api）

standalone GPUI 窗口的**测试台**：由**状态行右端按钮**（`debug ○` / `debug ●`）
开/关。开关只翻标志，**不改变会话内容、输入与运行态**。

**打开方式**：点状态行最右端的 `debug ○`（打开后变 `debug ●`，再点关闭）。

**控件清单**（按注册序，只有按钮 / 输入框 / 输出框三类）：

| 控件 | 类型 | 作用 |
|---|---|---|
| `session_id` | 按钮 | 查询当前会话标识 → 回填结果框 |
| `list_session` | 按钮 | 列出可切换会话（cwd 作用域，同 `/resume`）→ 回填 |
| `switch_session → session_id` | 输入框 | 填目标会话标识 |
| `switch_session` | 按钮 | 切换（**阻塞类**，起线程回填） |
| `new_session` | 按钮 | 新建（**阻塞类**，起线程回填） |
| `lock_input` / `unlock_input` | 按钮 | 业务接管 / 解除 |
| `result` | 输出框 | 各动作回填（先「进行中…」后最终结果） |

**行为说明**：

- 阻塞类动作（切换/新建）在**渲染线程之外**执行：窗口全程可动，输出框先显示
  `… → 进行中…`，完成后回填 `(true, -)` 或 `(false, 原因)`。
- `lock_input` 后主输入区禁用、黄条提示 `由业务接管中：输入已禁用，滚动/退出
  仍可用`；`unlock_input` 恢复（与等待期间同一套白名单）。
- 该视图随 `gpui-support` 特性门控，**embed 模式零触达**。

**冒烟步骤**：

1. `cargo run --features gpui-support --bin pi-shell-gpui`
2. 点状态行右端 `debug ○` → 面板出现，8 个控件齐全
3. 点 `session_id` → 结果框显示 `session_id = <标识>`
4. 输入框填一个会话标识 → 点 `switch_session` → 见 `进行中…` 后回填结果
5. 点 `lock_input` → 主输入禁用 + 黄条；点 `unlock_input` → 恢复
6. 再点状态行按钮 → 面板关闭（会话状态与打开前一致）

## 工具注入（tool-bridge）冒烟步骤

注入只发生在 **embed/GPUI 路径**（上游经 `EmbedConfig.tools` 给清单与
executor）；standalone 终端 TUI 保持零装配——命令行只有 `--mode rpc`，
没有 `-e`、没有桥环境变量。

三个形态的注入待遇：

| 形态 | 是否注入 | 谁提供工具 |
|---|---|---|
| 终端 TUI（`cargo run`） | 否 | —（命令行只有 `--mode rpc`） |
| standalone GPUI 窗口（`cargo run --features gpui-support --bin pi-shell-gpui`） | 是，注入 `test_msgbox` + `test_wait` | `gpui_agent/message_box`（窗口层，不入核心） |
| 嵌入（`EmbeddedApp`） | 看上游 | 上游 `EmbedConfig.tools` |

GPUI 窗口自检：启动后 12s 内 stderr 若没有
`工具桥握手超时（5.0s）…` 即说明 pi 侧扩展已连上桥、清单已取走；再让模型
「调用 test_msgbox，text 填任意内容」，窗口弹出消息框，Enter/Esc 关闭后
模型收到 `已弹出`。

真实链路冒烟（需要 `pi` 已登录 + 可用模型，会真实调用一次模型）：

```bash
cargo test --test tool_bridge_live -- --ignored --nocapture
```

该文件含两条用例：

| 用例 | 验证 |
|---|---|
| `live_model_calls_injected_tool` | 起桥 → pi 加载 `bridge-extension/bridge.ts` → 取清单 → 模型调用 `host_echo` → 宿主 executor 收到参数 → `host-echo-ok` 回到会话 |
| `unreachable_bridge_does_not_block_startup` | 带 `-e` 但桥地址无人监听 → pi 启动与 `get_state` 探活照常（静默降级） |

在 GPUI 宿主里做手工冒烟时：

1. 构造 `EmbedConfig { tools: Some(ToolInjection { tools, executor }), .. }`
   并 `EmbeddedApp::spawn`。
2. 宿主日志出现 `<工具名>` 相关行、且会话里模型能列出该工具 = 清单注入成功。
3. 让模型调用它，executor 被触发 = 执行路由成功；返回 `ToolExecResult` 后
   assistant 继续 = 结果回传成功。
4. 若 5 秒内桥没被连上，宿主 stderr 会出现
   `工具桥握手超时（5.0s）：pi 侧扩展未连接，本会话注入工具将缺席`，
   会话其余功能不受影响。

## 等待反馈（session-wait）GPUI 冒烟步骤

前置：`pi` 已登录 + 可用模型（会真实调用一次模型）。

```bash
cargo run --features gpui-support --bin pi-shell-gpui
```

**链路 A：调用 → 禁入 → 点掉 → 模型续跑**

1. 输入「调用 `test_wait`，text 填“等你确认”，feedback 填“已确认”」回车。
2. 等待出现（约 1–3s）：状态行 phase 段变为黄色 `◐ waiting <等待标识>`、
   输入区变禁用态（1px 边框 + `等待反馈中…` 占位）、弹出消息框；
   此时敲字/回车/`/` 命令均无效，并出现黄条
   `等待反馈中（<id>）：输入已禁用，滚动/退出仍可用`；
   PageUp/Down、Ctrl+Home/End 与 `Ctrl+C` 双击、空输入 `Ctrl+D` 仍可用。
3. 在消息框上按 Enter 或 Esc → 框关闭，状态行出现绿色
   `反馈已交付（<id>），模型继续`，模型收到 `[反馈 <id>] 已确认` 并继续生成，
   输入恢复可编辑。
4. 旁证：`ls ~/.pi/agent/sessions/**/` 下同名的 `*.wait.json` 在交付后消失。

**链路 B：离线 → 恢复 → 交付（关窗重开的恢复路径）**

1. 走完链路 A 的第 1 步、**在消息框未关时直接关窗**（等待文件保留，
   `status: waiting`）。
2. 重开 `pi-shell-gpui`，用 `/resume` 选回刚才那个等待中的会话。
   ⚠️ 窗口每次启动都是**新会话**（不带 `--continue`，pi 走
   `SessionManager.create`），不会自动续上——这是已知行为，不是链路故障。
3. 切回后即复现：状态行 `◐ waiting <id>`、输入禁用、**自动弹出同一个消息框**
   （会话切换也会补框，不只启动时——`maybe_replay_wait_box`）。
4. 点掉 → 与链路 A 第 3 步相同：注入 `[反馈 <id>] …`、清等待、模型续跑。

> 终端 TUI 打开一个已在等待的会话只会**禁入 + 黄条说明**（不起桥、没有
> 交付入口）；交付请用 GPUI 窗口或嵌入形态的 `EmbeddedApp::deliver`。
> 其余禁入范围见上文「等待反馈状态（session-wait）」。

**实测记录**（本机 `pi` 已登录 + `MiMo-V2.6-Flash`，2026-12-02）

| 验证 | 方式 | 结果 |
|---|---|---|
| 窗口启动 + 桥握手 | `timeout 14 ./target/debug/pi-shell-gpui` | stderr 空、无 `工具桥握手超时` |
| 链路 A（调用→落盘→查询→交付→续跑） | `cargo test --features gpui-support --test session_wait_live -- --ignored --nocapture` 的 `live_wait_marker_then_deliver_continues` | **通过（5.9s）**：模型调 `test_wait` → executor `Tock 0.0s` 非阻塞返回 → `is_wait()` 拿到 `w-*`（载荷含 text/feedback）→ `deliver` 后等待清除、二次交付被拒 → 会话出现 `[反馈 w-*] 已确认` → 模型回「已收到反馈：已确认。」→ 回到 `○ idle` |
| 链路 B（离线→启动→交付） | 同上 `live_wait_survives_restart_then_delivers` | **通过（8.3s）**：等待中关进程 → `--continue` 重开 → 同一 `wait_id` 与载荷恢复 → 交付清账、注入入会话 |
| `terminate` 收束（Q1：省掉工具后那轮生成） | 对比 live 会话 transcript 里 `test_wait` 的 toolResult 之后那一条 | **通过**：改前 `toolResult → assistant「已调用 test_wait，进入等待状态…」`；改后 `toolResult → user「[反馈 …]」`，**中间再无 assistant 生成**，会话直接进等待 |
| 手工 GUI 验证（task 7.2） | 用户在 `pi-shell-gpui` 窗口按上列链路 A/B 步骤实测 | **通过（用户确认跑通）**；附带发现：`cargo run … --continue` 透传不可用（cargo 需 `--`，且本二进制不读 argv），回等待会话走窗口内 `/resume` |
| 状态行/输入区/消息框视觉 | 无头渲染单测 | `wait_status_label_keeps_single_line`、`wait_disables_input_area`、`closing_wait_box_delivers_feedback`、`recovered_wait_box_only_for_test_wait_source` 全绿 |

上述用例默认 `#[ignore]`（会真实调模型），手动复跑用文首那条命令。
GUI 上的肉眼确认（状态行变黄、输入置灰、关框瞬间）仍建议按链路 A/B
步骤过一遍。

## 排查

- **启动报"无法启动 pi"**：检查 `which pi` / `PI_BIN`，或先用原生 pi 登录。
- **报"pi 探活失败 (get_state)"**：模型/网络未就绪，先在原生 pi 里跑通一次。
- 退出后终端乱码/卡 raw mode：Ctrl-C 或 Ctrl-\ 退出；正常路径与 panic
  都会自动恢复（alt screen + 光标 + canonical mode）。
- 疑似"没反应/不显示回复"：先用 `PI_RUST_TUI_LOG=/tmp/prt.log cargo run`
  复现，再看日志里的 `rpc` 行（模型错误会以红色 `[error]` 通知显示）。
