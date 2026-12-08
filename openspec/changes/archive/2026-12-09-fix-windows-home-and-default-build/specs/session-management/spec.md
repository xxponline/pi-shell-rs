# Spec Delta

## ADDED Requirements

### Requirement: 会话目录的家目录求值

会话根目录默认值 `~/.pi/agent/sessions` 中的 `~` MUST 按与 pi
`os.homedir()` 同源的语义求值：POSIX 上读 `$HOME`；Windows 上依次尝试
`$HOME`（仅当其为绝对路径且非盘根相对形式）、`$USERPROFILE`、
`$HOMEDRIVE`+`$HOMEPATH`，首个可用者胜出。`$HOME` 缺失、为空、或为
MSYS/盘根相对形式（如 `/c/Users/...`、`/.pi/...`）时 MUST NOT 用作家目录，
而是继续回退。所有候选均不可用时 MUST 回退到进程当前盘根并保持不崩溃。
家目录求值结果同时 MUST 作用于 settings.sessionDir 的默认推导，使会话
目录与 settings 文件指向同一个家目录。

#### Scenario: PowerShell 等无 $HOME 环境下列出历史会话

- **WHEN** Windows 上 `$HOME` 未设置但 `USERPROFILE=C:\Users\u` 存在，
  用户执行 /resume
- **THEN** 会话根解析为 `C:\Users\u\.pi\agent\sessions`，选择器列出该
  目录下当前项目的会话，不再显示"(无会话)"

#### Scenario: MSYS 形式 $HOME 被拒绝并回退

- **WHEN** Windows 上 `$HOME=/c/Users/u`（盘根相对）且
  `USERPROFILE=C:\Users\u` 同时存在
- **THEN** 不采用 `$HOME`，家目录取 `C:\Users\u`，会话根与 settings
  路径均落在 `C:\Users\u\.pi\agent\` 下

#### Scenario: 全部候选缺失时不崩溃

- **WHEN** Windows 上 `$HOME`、`$USERPROFILE`、`$HOMEDRIVE`/`$HOMEPATH`
  均不可用
- **THEN** 回退到当前盘根拼接 `.pi\agent\sessions`，/resume 显示空态
  提示而非崩溃，/reload 通知条如实显示解析出的根目录
