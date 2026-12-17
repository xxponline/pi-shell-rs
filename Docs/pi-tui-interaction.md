# pi TUI 操作逻辑整理（复刻基准）

> 从 pi 源码梳理的完整操作逻辑，作为我们复刻交互行为的对照基准。
> 来源：`core/keybindings.ts`、`modes/interactive/components/custom-editor.ts`、
> `modes/interactive/interactive-mode.ts`、`packages/tui/src/keybindings.ts`、`packages/tui/src/tui.ts`。
> 配套文档：[`roadmap.md`](./roadmap.md)、[`tui-usage.md`](./tui-usage.md)。

## 1. 按键分发模型（三层优先级）

```
原始字节 → crossterm 解析
    │
    ▼
┌─ 第1层: 焦点组件 ─────────────────────────────────────┐
│ tui.ts: focusedComponent.handleInput(raw)             │
│ · 选择器/弹层打开时 → 焦点在弹层，编辑器完全不收键      │
│ · 关闭后焦点回编辑器                                   │
└──────────────────┬───────────────────────────────────┘
                   ▼ 焦点在编辑器时
┌─ 第2层: CustomEditor.handleInput 优先级链 ────────────┐
│ 1. 扩展注册快捷键 (onExtensionShortcut) —— 最高优先    │
│ 2. autocomplete 打开时的 pageUp/pageDown → 交给菜单    │
│ 3. ctrl+v 粘贴 (app.clipboard.pasteImage)             │
│ 4. esc (app.interrupt)：autocomplete 打开时让给菜单    │
│ 5. ctrl+d (app.exit)：仅编辑器为空时；有字时落入编辑器  │
│    （作为 delete-char-forward）                        │
│ 6. 历史键 (historyPrevious/Next) 优先于 app 动作       │
│    —— 用户可把 ctrl+p 绑回历史而不触发模型循环          │
│ 7. 其余已注册 app 动作（按注册顺序遍历 actionHandlers）│
│ 8. 都不匹配 → super.handleInput                       │
└──────────────────┬───────────────────────────────────┘
                   ▼
┌─ 第3层: Editor 基类 ──────────────────────────────────┐
│ tui.editor.* 编辑操作（光标/删除/yank/undo…）          │
│ tui.input.* ：enter=提交、shift+enter/ctrl+j=换行、    │
│               tab=自动补全                             │
│ autocomplete 菜单交互                                  │
└──────────────────────────────────────────────────────┘
```

**要点**：动态行为靠 `onEscape` / `onCtrlD` / `onSubmit` 三个可替换回调实现——
同一按键在不同状态下行为不同；弹层打开时焦点转移，编辑器整层退出分发链。

## 2. 状态相关的核心操作语义（复刻的精髓）

### Enter（提交，`onSubmit`）

```
trim 空 → 忽略
├─ 本地 slash 命令（见 §4）→ 本地执行，清空输入
├─ "!cmd" / "!!cmd" → bash 模式（!! = 不进上下文）
│    └─ 已有 bash 在跑 → 警告 "Press Esc to cancel it first"，保留文本
├─ compaction 中 → 排队（steer 语义；扩展命令除外，立即执行）
├─ 流式中 → prompt(text, {streamingBehavior:"steer"})   ← 打断重定向
└─ 空闲 → 正常 prompt → addToHistory
```

### Esc（动态 handler，按状态分派）

```
流式中 → abort + 把排队消息恢复回编辑器
bash 在跑 → abortBash
bash 模式（输入以 ! 开头）→ 清空输入、退出 bash 模式
编辑器为空 → 双击 esc（500ms 内）→ 按设置打开 tree/fork（默认 none）
空闲且有文本 → 什么都不做（pi 的 esc 不清空、不退出）
```

### Ctrl+C / Ctrl+D / Ctrl+Z

```
ctrl+c (app.clear)  → 单击=清空编辑器；500ms 内双击=退出程序
ctrl+d (app.exit)   → 仅编辑器为空时退出（有字时=向前删字符）
ctrl+z              → 挂起后台
```

### 队列操作

```
alt+enter (followUp)：
  流式中 → prompt(followUp) 排队，等当前生成完再执行
  compaction 中 → 排队
  空闲时 → 等同普通 Enter
alt+up (dequeue)   → 取回【全部】排队消息到编辑器
                      （空队列 → 状态栏 "No queued messages to restore"）
```

### 编辑器辅助

```
ctrl+g (external) → 打开外部 $EDITOR 编辑当前输入
ctrl+x (copy)     → 复制选区或最后一条 assistant 消息
ctrl+v (paste)    → macOS 粘贴文件 / 图片 / 文本
输入以 ! 开头     → 进入 bash 模式（边框变色，onChange 检测）
```

## 3. 键位全表

### 应用层（`APP_KEYBINDINGS`，macOS 默认）

| 键 | 动作 | 键 | 动作 |
|---|---|---|---|
| esc | interrupt/abort | ctrl+c | clear（双击退出） |
| ctrl+d | exit（空输入） | ctrl+z | suspend |
| shift+tab | thinking 级别循环 | ctrl+s | 保存 thinking 级别 |
| ctrl+p | 模型循环下一个 | shift+ctrl+p | 模型循环上一个 |
| ctrl+l | 模型选择器 | ctrl+o | 工具输出展开 |
| ctrl+t | thinking 块显隐 | ctrl+g | 外部编辑器 |
| ctrl+x | 复制消息 | alt+enter | 排队 follow_up |
| alt+up | 取回队列 | ctrl+v | 粘贴文件/图片 |
| ctrl+n | 会话命名过滤 | | |

**会话树内**（弹层上下文，同名键复用）：ctrl+p/s/d/r、
ctrl+a/t/u/l/o、shift+ctrl+o、alt+left/right（折叠/展开）。
其中 pi 的 **shift+l（编辑标签）/ shift+t（标签时间戳）不做**，原因见差异表 #14。

**Windows/Linux 差异**：模型循环上一个=alt+p、followUp=ctrl+q、dequeue=alt+q、
paste=alt+v、undo=ctrl+z、search=ctrl+f 等（`windowsKeybindings` 分支；本项目仅按
macOS 实现）。

### 编辑器层（`tui.editor.*`，Emacs 风格）

| 类别 | 键 |
|---|---|
| 光标 | ↑↓、left/ctrl+b、right/ctrl+f、home/ctrl+a、end/ctrl+e、alt+left/right（词）、ctrl+] / ctrl+alt+]（跳转）、pageUp/pageDown |
| 删除 | backspace、delete/ctrl+d、ctrl+w/alt+backspace（词）、alt+d（向前词）、ctrl+u（到行首）、ctrl+k（到行尾） |
| 历史 | historyPrevious/Next（**默认未绑定**，留空供用户绑） |
| yank | ctrl+y 粘贴、alt+y yank-pop |
| undo | ctrl+- |

### 输入 / 选择 / 全屏层

| 类别 | 键 |
|---|---|
| 输入 | enter=提交、shift+enter/ctrl+j=换行、tab=补全、ctrl+c=复制选区 |
| 选择列表 | ↑↓、pageUp/Down、enter=确认、esc/ctrl+c=取消 |
| 全屏(alt-screen) | ctrl+shift+f 搜索、enter/ctrl+g 下一个、shift+enter 上一个、esc 关闭、ctrl+up/down 上/下一条 prompt、pageUp/Down、ctrl+home/end 顶/底 |

### 可配置性

用户可在 `~/.pi/agent/keybindings.json` 覆盖任意绑定（含旧名迁移表
`cursorUp → tui.editor.cursorUp` 等）。

## 4. 本地 slash 命令（提交时拦截，不发给模型）

`/settings` `/model` `/thinking` `/scoped-models` `/session` `/new` `/resume`
`/tree` `/fork` `/clone` `/compact` `/name` `/export` `/import` `/share`
`/bug` `/copy` `/login` `/logout` `/trust` `/reload` `/debug` `/hotkeys`
`/changelog` `/quit`（+ 两个彩蛋命令）

—— `/thinking` 无参即开级别选择器（我们用 alt+t 替代的原因）。

## 5. 与当前实现的差异（复刻待办清单）

| # | pi 行为 | 我们现状 | 优先级 |
|---|---|---|---|
| 1 | **Enter 流式中 = steer**（prompt 带 streamingBehavior） | ✅ 已对齐（流式 prompt 自动携带 steer） | ~~高~~ 已完成 |
| 2 | **ctrl+c = 清空，双击退出**；esc 空闲不退出 | ✅ 已对齐（q 退化为普通字符，退出=ctrl+d 空/双击 ctrl+c） | ~~高~~ 已完成 |
| 3 | esc 流式 = abort **+ 恢复队列回编辑器** | ✅ 已对齐（abort + clear_queue 回填） | ~~中~~ 已完成 |
| 4 | alt+enter 空闲时 = 普通 Enter | ✅ 已对齐（空闲=prompt，流式=follow_up） | ~~中~~ 已完成 |
| 5 | **双击 esc**（500ms）开 tree/fork（可设置） | ✅ 空输入双击开树（500ms 窗口、`doubleEscapeAction` 三态、`/settings` 行可写回；fork=树沿用简化） | ~~低~~ 已完成 |
| 6 | `!cmd` bash 模式（边框变色、!! 排除上下文） | ✅ 分流/流式输出/运行门控/Esc 中止/`bashExecution` 重建全落地；user_bash 扩展拦截未做（无扩展运行时） | ~~中~~ 已完成 |
| 7 | 本地 slash 命令（26 个） | ✅ 24 个内置命令全部落地 + **斜杠补全菜单** + **动态命令**（扩展/skill/模板的发现、补全标签与压缩期语义，`add-dynamic-slash-commands`）；详见 `Docs/slash-commands.md` | ~~分批~~ 已完成 |
| 8 | 编辑器 Emacs 全套（词移动/删除、yank、undo、历史） | ✅ 已对齐（多行+光标+词行删除+kill-ring/yank+undo；历史 pi 默认未绑定→不做） | ~~高~~ 已完成 |
| 9 | ctrl+g 外部编辑器、ctrl+x 复制、ctrl+v 粘贴图片 | ✅ 三键全落地（外部编辑器挂起/回填、复制=OSC52 同 /copy、粘贴 图片→路径→文本链）；差异：无选区复制、无剪贴板文件列表粘贴 | ~~中~~ 已完成 |
| 10 | shift+enter 换行（编辑器内多行） | ✅ 已对齐（shift+enter/ctrl+j 换行，输入区动态增高） | ~~高~~ 已完成 |
| 11 | 扩展快捷键最高优先级 | 未实现 | 低 |
| 12 | 选择列表分页（pageUp/Down）、历史键可覆盖 | 选择器仅 ↑↓ | 低 |
| 13 | Windows 键位分支 | 仅 macOS | 忽略（个人项目） |
| 14 | **树内标签编辑**（shift+L 改消息 label） | **不做**：三重排除——① 消息 label 只能经扩展 API 写入，**RPC 无写 label 方法**，不加新 RPC 就无法落地；② pi 自身的 `app.tree.editLabel` 键位是**未接线的死键**（`TreeSelector.onLabelEdit` 回调从未被 interactive-mode 传入），无既有行为可对齐；③ 会话显示名编辑已由 `/name`（现有 `set_session_name` RPC）覆盖 | 忽略（约束排除） |
| 15 | **tab 纯路径补全**（force 下钻、单条直插）；`@`/Path 菜单回车只应用不提交 | ✅ 已对齐（`add-path-tab-completion`：Tab 列 cwd/路径候选、force 态持续重过滤退格不关、恰 1 条直接插入；Enter 语义修正为仅斜杠菜单 fall-through 提交） | ~~中~~ 已完成 |
| 16 | 工具卡片状态**仅**背景色（运行灰/成功绿/失败红），无 `running/done` 状态文字 | ✅ 保留圆点+状态文字——规格 `tui-app`「工具调用卡片」明文要求“显示状态（进行中/成功/失败）与耗时”；后续工具卡片对齐 change 可叠加背景面板，但不替代文字 | 忽略（规格背离，保持现状） |
| 17 | read 卡片折叠态**不显示**结果（仅头行 + expand 提示） | ✅ 保留折叠预览（头部 10 行）——规格要求“read 显示文件路径与**内容预览**”；折叠即预览是刻意的可用性差异 | 忽略（规格背离，保持现状） |
| 18 | **工具卡片渲染**：运行中流式输出、Elapsed/Took 计时、背景面板、bash 折叠取尾、截断警告带数字、头行 prompt/行范围/limit/compact 分类 | ✅ 已对齐（`align-tool-card-rendering`：partialResult 进状态并实时渲染、计时格式对齐 pi、三态背景面板、exit 行与警告不受折叠、各工具 limit 警告与行数提示） | ~~中~~ 已完成 |
| 19 | **skill 调用消息块视觉**：`SkillInvocationMessageComponent` 用 `customMessageBg` 铺整块背景、`paddingY=1`/`outputPad` 留白、`customMessageLabel/Text` 主题色 | ✅ 语义已对齐（`render-skill-invocation-block`：折叠 `[skill] <name> (ctrl+o to expand)` / 展开 `[skill]` 标签 + markdown 正文 / 尾部用户文本独立 / Ctrl+O 全局清覆盖 / 左键单块切换）；**视觉差异保留**——复用现有 ANSI 配色与行式布局，不铺背景、不加空白/padding、不扩展 `TuiTheme` | 忽略（视觉差异，语义对齐） |

## 6. 已实现且对齐的部分

- Enter 提交（空输入忽略）、流式中断（esc → abort）
- 模型选择器（ctrl+l）与循环（ctrl+p / shift+ctrl+p）、thinking 循环（shift+tab）
- thinking 块折叠切换（ctrl+t）、工具输出展开（ctrl+o）、skill 调用消息块
  折叠/展开（`[skill] <name> (ctrl+o to expand)`、展开 markdown 正文、尾部用户
  文本独立、Ctrl+O 全局与左键单块切换；差异 #19 的视觉项不复刻）
- follow_up 排队（alt+enter）与取回（alt+up，按 pi 语义修正为 clear_queue 全部取回）
- 扩展 UI 9 种 method、read/bash/edit/write/grep/find/ls 工具卡片
- 空闲退出（我们为 esc/q，pi 为 ctrl+d 空输入——差异 #2）
- Tab 纯路径补全（force 态下钻/单条直插）与菜单回车分流（仅斜杠菜单提交）
  （差异 #15，`add-path-tab-completion`）

## 7. 后续建议归属

- ~~差异 **#1、#2、#3、#4、#8、#10** → "操作逻辑对齐" change~~
  → ✅ 已由 change `align-interaction-semantics` 完成（真机 13 项验收通过）。
- ~~差异 #5、#7 依赖 4b~~ → **#7 已由 `add-remaining-slash-commands`、
  #5 已由 `add-double-escape-action` 完成**。
- ~~#6 bash 模式依赖 RPC~~ → **#6 已由 change `add-bash-command-mode` 完成**。
- ~~其余低优先项~~ → **#9 已由 change `add-clipboard-and-external-editor` 完成**。
- 后续分批：**树内搜索 → ✅ 已由 change `add-tree-search` 完成**（键序/分词 AND/
  叠加/状态行，假 pi PTY 11 项验收）；**`@文件` 补全 → ✅ 已由
  change `add-at-file-completion` 完成**（token 提取/打分排序/菜单接线/
  fd 递归，假 pi PTY 10 项验收）。两项差异：① `fd` 缺失时回落基础目录候选
  （pi 为完全无候选）；② 消息内 `@path` 为字面量入上下文（pi 会解析为附件）。
- **纯路径 Tab 补全 → ✅ 已由 change `add-path-tab-completion` 完成**
  （Tab 触发/force 生命周期/单条自动应用/Path 应用规则，`@`/Path 回车
  只应用不提交、主列按 label 渲染——差异 #15）。
- **明确不做**：扩展命令参数补全（需上游 RPC，违反“不入侵 pi 源码”约束）、
  树内标签编辑（差异 #14 三重排除）。

## 8. 独立窗口运行形态（GPUI，`set-host-form-contract` 6.1/6.2）

独立窗口 = **form 3a**：形态本身跑通两条构造路径、保持产品功能冻结
（不新增功能，只补可驱动性与可观测性）。

### 8.1 两条构造路径（会话所有权）

| 路径 | 命令 | 会话所有权 | 关窗/释放后 |
|---|---|---|---|
| **默认（接管）** | `pi-shell-gpui` | 组件 `session: Some`（按值移交） | 组件 Drop → `client.shutdown()` → **pi 被回收** |
| **宿主形态** | `pi-shell-gpui --host-form` | 窗口进程外持（`from_parts`，组件三件可复制值） | 组件释放 → 会话**存活**，可**再次挂载**；由宿主回收 |

- 两条路径渲染/输入/归约语义完全一致（in-crate `both_forms_render_identically` 逐字快照钉住）。
- 行为验证：`tests/gpui_embed_contract.rs`
  `takeover_form_component_release_recycles_session`（默认路径释放即回收）与
  `host_form_release_allows_remount`（宿主路径释放后存活 + 重挂出历史）。

### 8.2 启动注入（`--prompt`）

`--prompt "<文本>"` 启动即提交初始输入——走与回车**完全相同**的提交通路
（`GPUIAgentTerminal::submit_prompt` → 共享编辑器写入 → `App::handle_key(Enter)`），
因此会真正发起对话而非仅预填。配合 `--cwd`（会话工作目录）与 `--pi-bin`
（pi 二进制），可**无需人工输入**复现指定目录下的对话场景。

```bash
pi-shell-gpui --cwd /path/to/project --pi-bin /path/to/pi --prompt "把 README 拆成三节"
pi-shell-gpui --host-form --prompt "..."   # 宿主构造路径 + 注入
pi-shell-gpui --help                        # 全部参数
```

### 8.3 已知边界

- 参数错误（未知参数/缺值）→ stderr 打印用法 + **退出码 2**；启动探活失败 → 退出码 1。
- 假 pi（无工具桥扩展）启动会打印「工具桥握手超时」告警——预期内，非崩溃。
- 关窗退出：默认路径由组件的 `on_app_quit` + Drop 回收；`--host-form` 由窗口进程在事件循环退出后回收（宿主形态不注册退出钩子）。
