# Spec Delta

## MODIFIED Requirements

### Requirement: Tab 触发与 token 提取

补全菜单未打开且焦点在输入区时，按下 Tab MUST 触发纯路径补全：按光标前文本
提取路径 token（token 以空白、`"`、`'`、`=` 或行首为边界；支持未闭合引号形态）；
光标前为空白或输入为空时 token 为空串，即列出**会话工作目录**顶层。光标前文本以 `/` 起始
且其后无空白（斜杠命令上下文）时 MUST NOT 触发。菜单已打开时 Tab 为应用键
（复用 `slash-autocomplete` 键位约定），不重新触发。

#### Scenario: 空白前缀按 Tab 列当前目录

- **WHEN** 输入框内容为 `look `（光标在末尾空格后）或输入框为空，按 Tab
- **THEN** 打开补全菜单，列出会话工作目录顶层文件与目录（目录带 `/` 后缀），输入框内容不变

#### Scenario: 路径 token 按 Tab

- **WHEN** 光标前为 `src/mai`，按 Tab
- **THEN** 打开补全菜单，列出会话工作目录下 `src/` 中以 `mai` 为前缀的条目

#### Scenario: 斜杠上下文不触发

- **WHEN** 光标前文本为 `/mo`（行首斜杠、其后无空白），按 Tab
- **THEN** 不打开路径菜单（斜杠命令菜单由 `slash-autocomplete` 负责）

#### Scenario: 注入工作目录与进程 cwd 不一致

- **WHEN** 嵌入方注入会话工作目录 `D:\proj` 而 pi-shell 进程 cwd 为 `C:\launch`，
  输入框为空按 Tab
- **THEN** 菜单列出 `D:\proj` 顶层条目，而非 `C:\launch` 顶层条目

### Requirement: 候选生成

候选 MUST 由 readdir 生成，不调用 `fd`：按 token 的目录部分定位搜索目录（相对
**会话工作目录**、支持 `~` 与绝对路径；以 `/` 结尾则列该目录，空 token 列会话工作目录），条目为
大小写不敏感 `startsWith` 前缀匹配；排序 MUST 为目录优先→字母序，且 MUST NOT
设条数上限。搜索目录不存在或不可读 MUST 返回空候选（静默，无错误提示）。

#### Scenario: 目录前缀匹配与排序

- **WHEN** token 为 `src/`，该目录含 `lib/`、`app.rs`、`main.rs`
- **THEN** 候选按目录优先、字母序列出（`lib/` 在前），总数不受 20 条截断

#### Scenario: 目录不存在静默收起

- **WHEN** token 为 `src/nope/`，该目录不存在，按 Tab
- **THEN** 不打开菜单，无任何错误提示

### Requirement: force 态生命周期

由 Tab 打开的菜单 MUST 处于 force 态：继续输入时菜单保持打开并按光标前新 token
重新过滤（可逐级下钻）；退格至光标前为空白时 MUST 保持打开并退回**会话工作目录**列表；
候选为空、按 Esc 或应用选中项时 MUST 关闭。非 force 态（斜杠/`@` 自动触发）的
关闭语义不变。

#### Scenario: 下钻目录

- **WHEN** 空白 + Tab 打开会话工作目录列表后，继续输入 `src/`
- **THEN** 菜单保持打开，候选刷新为 `src/` 目录内容

#### Scenario: 退格回空白不关菜单

- **WHEN** force 菜单打开且 token 为 `src`，按退格删至光标前为空白
- **THEN** 菜单保持打开，候选退回会话工作目录顶层列表

#### Scenario: 零候选关闭

- **WHEN** force 菜单打开，继续输入使 token 指向不存在的目录
- **THEN** 菜单静默关闭，无错误提示
