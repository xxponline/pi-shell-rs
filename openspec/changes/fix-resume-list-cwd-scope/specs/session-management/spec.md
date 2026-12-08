# Spec Delta

## ADDED Requirements

### Requirement: 会话列表的作用域锚定

会话列表与项目会话目录的派生 MUST 锚定在 **pi 会话的工作目录**上，而非
pi-shell 进程自身的 `current_dir()`：spawn 时注入了工作目录（gpui 窗口
`--cwd`、embed `EmbedConfig.cwd`）时以注入值为准，未注入时回退 pi-shell
进程 cwd（TUI 与默认启动行为不变）。该锚点同时作用于默认根的项目子目
录派生（`--<cwd>--`）、自定义根的 `header.cwd` 过滤、删除与 `/import`
的目标目录校验，以及宿主 `list_session` 的范围——所有消费方 MUST 同源。
注入值与进程 cwd 不一致时，/resume MUST 列出 pi 所在项目的会话，而非
启动目录对应的会话。

#### Scenario: gpui 窗口带 --cwd 启动

- **WHEN** 从 `C:\launch` 目录以 `pi-shell-gpui --cwd D:\proj` 启动，
  会话实际运行在 `D:\proj`，用户执行 /resume
- **THEN** 选择器列出 `--D--proj--` 项目子目录下的会话（当前会话在列
  表中有标记），不列出 `--C--launch--` 下的无关会话

#### Scenario: 未注入 cwd 时回退进程目录

- **WHEN** TUI 或不带 `--cwd` 的 gpui 启动（pi 继承 pi-shell 进程 cwd），
  用户执行 /resume
- **THEN** 列表作用域与现行为一致（进程 cwd 派生的项目子目录），无
  行为变化

#### Scenario: 删除与导入校验同锚点

- **WHEN** 注入 cwd 与进程 cwd 不一致时，用户在选择器中 ctrl+d 删除，
  或执行 /import
- **THEN** 目标目录校验与写入位置基于 pi 会话工作目录派生的项目目录，
  不因进程 cwd 不同而误判越界或写错目录
