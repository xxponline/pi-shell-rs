# Spec Delta

## MODIFIED Requirements

### Requirement: 配置重读

`/reload` MUST 在空闲时经注入扩展命令驱动 pi 核心全量重载（skills、扩展、提示模板、
主题与上下文文件的重扫及扩展重启），待 pi 侧重载完成后 MUST 重拉 `get_commands`
回填动态命令缓存、失效本地参数缓存（模型/级别），随后给出绿色完成提示与界面重绘；
提示文案 MUST 只描述实际生效的内容，不得在 pi 侧重载未发生时声称资源已重载。
流式响应或压缩进行中 MUST 以黄条拒绝并说明原因，不中断当前运行。
预检未确认 reload 命令可用时 MUST NOT 把该命令文本作为 prompt 发送（避免被当普通
消息发给模型），此时 MUST 降级为「仅本地缓存失效」的如实提示。

#### Scenario: 空闲时重读

- **WHEN** 空闲状态下输入 /reload 回车
- **THEN** 本地配置重新加载，出现完成提示，界面正常重绘

#### Scenario: 空闲时全量重载

- **WHEN** 空闲状态下输入 /reload 回车，且注入扩展的 reload 命令可用
- **THEN** pi 核心完成资源重载，随后的 `get_commands` 返回反映会话期间新增/修改/删除的 skill 与扩展，新 `skill:` 项可补全、可调用；出现绿色完成提示，界面正常重绘

#### Scenario: 运行中拒绝

- **WHEN** 流式响应进行中输入 /reload 回车
- **THEN** 黄条提示等待当前响应完成，不发生重读，流式不受影响

#### Scenario: 压缩中拒绝

- **WHEN** 压缩进行中输入 /reload 回车
- **THEN** 黄条提示等待压缩完成，不发生重读，压缩不受影响

#### Scenario: reload 命令不可用时降级

- **WHEN** 预检 `get_commands` 未发现注入扩展的 reload 命令（扩展缺席或加载失败）时输入 /reload 回车
- **THEN** 不发送任何 prompt，仅失效本地缓存，并给出如实说明「pi 侧资源未重载」的提示，而非全量完成文案

### Requirement: 动态斜杠命令补全

应用 MUST 在启动时（及 `/reload` 后）经 `get_commands` RPC 获取动态命令列表
（扩展命令、提示模板、`skill:` 命令，含 name/description/source/sourceInfo）并缓存，
作为 `/` 补全菜单的候选来源之一（与内置 24 个命令合并）。`/reload` 后的拉取 MUST
在 pi 侧重载完成之后发起，保证列表反映会话期间磁盘上新增/修改/删除的资源。
合并规则对齐 pi：与内置命令
**同名的扩展命令 MUST 被过滤**（不出现且不遮蔽内置项）；描述 MUST 带源标签
（`[extension]` / `[prompt]` / `[skill]`，置于描述前）；全局设置 `enableSkillCommands`
为 false 时 MUST 过滤全部 `skill:` 候选（缺省视为 true）。拉取失败 MUST 降级为仅内置
候选且不崩溃；动态命令在菜单中的行为（模糊过滤、预选、Tab/Enter 应用）与内置一致。

#### Scenario: 动态命令出现在补全

- **WHEN** 扩展注册了 `/my-ext`（描述 "Do thing"），用户键入 `/my`
- **THEN** 菜单出现 `my-ext` 候选且描述带 `[extension]` 标签，Tab 应用为 `/my-ext `

#### Scenario: 冲突过滤与 skill 开关

- **WHEN** 扩展注册了与内置同名的 `/tree`，或 `enableSkillCommands=false` 时键入 `/ski`
- **THEN** 同名扩展项不出现在候选中；`skill:` 候选全部被过滤，菜单不显示

#### Scenario: 拉取失败降级

- **WHEN** `get_commands` 请求失败或超时
- **THEN** 补全仍可用（仅内置 24 项），界面无错误弹层

#### Scenario: /reload 后列表反映新增资源

- **WHEN** 会话期间在磁盘新增了一个 skill，用户输入 /reload 回车且 pi 侧重载成功
- **THEN** 随后的 `get_commands` 返回包含该新 skill 的 `skill:` 项，补全菜单立即出现该候选
