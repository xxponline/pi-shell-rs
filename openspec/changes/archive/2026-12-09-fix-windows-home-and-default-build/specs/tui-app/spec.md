# Spec Delta

## ADDED Requirements

### Requirement: 全局设置文件的家目录求值

全局设置文件 `~/.pi/agent/settings.json`（doubleEscapeAction、
externalEditor 等键的读写）中的 `~` MUST 与会话目录默认根使用同一套家
目录求值语义（POSIX 读 `$HOME`；Windows 依次 `$HOME` 绝对路径 →
`$USERPROFILE` → `$HOMEDRIVE`+`$HOMEPATH`，盘根相对/MSYS 形式的
`$HOME` 不采用），保证 settings 文件与会话目录落在同一个家目录下。
家目录不可用时 MUST 按"文件缺失"处理（读回落默认值、写失败给出可读
错误），不得崩溃。

#### Scenario: 无 $HOME 的 shell 中读写设置

- **WHEN** Windows PowerShell（无 `$env:HOME`，有 `USERPROFILE`）中
  双击 Esc 读取 doubleEscapeAction，或在 /settings 中写回开关
- **THEN** 读写均命中 `C:\Users\<user>\.pi\agent\settings.json`，行为
  与 Git Bash（有 `$HOME`）下一致

#### Scenario: 设置与会话同源

- **WHEN** 任一可用家目录候选被解析出来
- **THEN** settings.json 路径与会话根目录 `~/.pi/agent/sessions` 基于
  同一个家目录，不出现"设置在 A 目录、会话在 B 目录"的分裂
