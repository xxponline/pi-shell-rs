# Spec Delta

## MODIFIED Requirements

### Requirement: 宿主列出可切换会话
宿主 MUST 能列出当前可切换的会话，范围与人机会话选择器一致（按 **pi 会
话工作目录**过滤——spawn 注入的 cwd，未注入回退 pi-shell 进程 cwd，与
`/resume` 作用域锚定同源），每项 MUST 含会话标识、用户命名、首条消息预
览、修改时间与工作目录。

#### Scenario: 与选择器同口径

- **WHEN** 当前处于项目会话模式且宿主列会话
- **THEN** 返回集合与 `/resume` 选择器所列一致

#### Scenario: 注入 cwd 与进程 cwd 不一致

- **WHEN** embed 以 `EmbedConfig.cwd = D:\proj` 启动而宿主进程 cwd 为
  `C:\launch`，宿主调用 `list_session`
- **THEN** 返回集合锚定 `D:\proj` 项目目录，与 /resume 选择器一致，
  不受宿主进程 cwd 影响

#### Scenario: 会话目录不可读

- **WHEN** 会话目录缺失或不可读
- **THEN** 返回空列表，不报错
