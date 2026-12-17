# Proposal

## Why

`@` 文件补全与 Tab 路径补全的基准目录取的是 **pi-shell 进程自己的
`current_dir()`**，而 pi 子进程的工作目录可以与之不同：gpui 独立窗口的
`--cwd` 与 embed 形态的 `EmbedConfig.cwd` 都只传给 pi spawn，不改变
pi-shell 进程 cwd。宿主从 Finder/Dock 启动打包应用（或任何进程 cwd ≠ 会话
工作目录的启动方式）时，进程 cwd 是 `/`，补全候选恒列根目录，用户看不到
当前项目的任何文件——`@` 与路径补全在打包形态下不可用。

同源的会话作用域问题已在 change `fix-resume-list-cwd-scope` 修复，其
Non-Goals 明确把"路径补全的 cwd 消费"留作另行评估；`App::session_cwd`
锚点槽与 `set_session_cwd` 注入入口已存在并被宿主接线，补全只差读取它。

## What Changes

- **补全基准目录改为"会话工作目录"**：`@` 文件补全（含 `fd` 递归搜索）与
  Tab 纯路径补全（含 force 态续算）的基准目录以 **pi 的运行 cwd**（spawn
  注入的 `--cwd` / `EmbedConfig.cwd`，未注入 = pi-shell 进程 cwd）为准，
  与 `/resume` 列表同源。
- **复用既有锚点**：`App` 统一取 "会话 cwd → 回退进程 cwd" 的读取点，
  三处 `std::env::current_dir()` 调用点（Tab 强制补全、`@` 补全、force
  路径续算）改读锚点；**不做** `set_current_dir`。
- **回退链不变**：锚点未注入（`None`）时行为与今日逐字节一致（TUI 与
  未带 `--cwd` 启动）。
- 不含同源但独立的其它消费者（trust.json 的 `current_cwd_key`、edit
  预览相对路径、`/export` 默认落点）——另行评估，见 Non-Goals。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `path-completion`: 「Tab 触发与 token 提取」「候选生成」「force 态生命
  周期」与「单条自动应用」中的"cwd"收紧为**会话工作目录**（注入锚点
  优先，未注入回退进程 cwd），并补锚点与进程 cwd 不一致的场景。
- `file-completion`: 「`@` token 触发与提取」「候选生成」中的 cwd（含
  `fd` 递归搜索根）收紧为同一**会话工作目录**锚点，并补不一致场景。

## Impact

- 代码：`src/app/mod.rs`（App 统一 cwd 读取点 + 三处补全调用点）、
  `src/app/autocomplete.rs`（若需把基准参数化签名微调）。
- 行为：gpui `--cwd` / embed `cwd` 启动时 `@` 与 Tab 路径补全列出并搜索
  会话工作目录；TUI 与未注入 cwd 的行为不变（回退链保证）。
- 测试：补全相关单测在注入锚点 ≠ 进程 cwd 场景下断言候选来自锚点目录；
  既有以进程 cwd 为基准的测试不改即通过。
- 宿主（balabala-agent-gui）已通过 `set_session_cwd` 注入根——上游落地后
  宿主只需 bump rev，无需改动。
