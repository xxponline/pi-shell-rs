# Spec Delta

## ADDED Requirements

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
