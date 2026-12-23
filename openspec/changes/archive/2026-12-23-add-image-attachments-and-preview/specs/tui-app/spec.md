# Spec Delta: tui-app

## MODIFIED Requirements

### Requirement: 剪贴板复制与粘贴

`ctrl+x` MUST 把最后一条 assistant 文本复制到终端剪贴板（OSC52，复用 `/copy`
通路），无内容时红条提示。`ctrl+v` MUST 按链式回退粘贴剪贴板：优先图片（按平台
后端读取图片字节）→ **作为图片附件加入附件条**（不写临时文件、不插入路径文本）；
无图片则读取文本 → 光标处插入；剪贴板为空则无操作。平台后端 MUST 覆盖：macOS 图片
经 `osascript` JXA（NSPasteboard）、文本经 `pbpaste`；Linux 经 `wl-paste`/`xclip`；
Windows 经 PowerShell；后端不存在或读取失败 MUST 静默降级到下一环（图片失败→试
文本→无操作），不得弹错误、不得阻塞超过数秒。本 TUI 无选区特性，ctrl+x 不做"复制
选区"分支（记入文档差异）。

#### Scenario: 复制最后回复

- **WHEN** 会话已有 assistant 回复时按 ctrl+x
- **THEN** 该文本进入终端剪贴板并有成功提示；无回复时红条

#### Scenario: 图片粘贴为路径

- **WHEN** 系统剪贴板含图片时按 ctrl+v（未达附件上限）
- **THEN** 该图片加入附件条（取代旧行为：不写入临时文件、不向输入框插入路径或乱码字节）

#### Scenario: 文本回退与空剪贴板

- **WHEN** 剪贴板只有文本时按 ctrl+v，或剪贴板为空
- **THEN** 文本插入光标处；为空时无操作、无错误提示

#### Scenario: 后端缺失降级

- **WHEN** 平台图片后端命令不存在（如 Linux 无 wl-paste/xclip）
- **THEN** 静默尝试文本后端，仍失败则无操作，界面无红条

## ADDED Requirements

### Requirement: 附件条渲染

终端 TUI MUST 在输入框上方渲染附件条（有附件时占行、无附件 MUST 不占任何行）：
每张附件一项，含当前序号（从 1 连续编号）、mime 类型（png/jpeg/webp/gif 简写）、
尺寸（可从图片头解析时显示 `WxH`）、字节数与可点击的 `✕` 删除钮。附件条最多占 2 行，
超出时末行折叠显示 `… N more`。附件条 MUST NOT 占用聊天区或遮挡输入框。

#### Scenario: 附件条显示摘要

- **WHEN** 通过 ctrl+v 加入一张可解析为 800x600 的 png 附件
- **THEN** 输入框上方出现一行含 `[1]`、`png`、`800x600`、字节数与 `✕` 的附件项

#### Scenario: 无附件不占行

- **WHEN** 当前没有任何附件
- **THEN** 输入框上方不出现附件条、布局不因此多占一行

#### Scenario: 多附件摘超出折叠

- **WHEN** 附件项超出可用宽度/2 行上限
- **THEN** 末行显示 `… N more`，输入框仍完整可见、可编辑

### Requirement: 附件删除交互

用户 MUST 能删除任意一张附件：点击该项的 `✕` MUST 删除该张（命中按坐标精确到项，
判定优先于聊天区与滚动条），点击条目本体 MUST 无操作（不删除、不打开浮层、不开始
选区）；编辑器为空时按 Backspace MUST 删除最后一张附件；`ctrl+c` 清空输入 MUST
一并清空全部附件。删除后剩余项的序号 MUST 重新连续编号。

#### Scenario: 点 ✕ 删除指定张

- **WHEN** 有两张附件，鼠标点击第 1 张的 `✕`
- **THEN** 第 1 张被移除，剩余张序号变为 `[1]`，其它状态不变

#### Scenario: 点条目本体无操作

- **WHEN** 鼠标点击附件项的摘要文字（非 `✕` 区域）
- **THEN** 不删除附件、不改输入内容、不打开浮层、不开始文本选区

#### Scenario: 空输入退格删最后一张

- **WHEN** 编辑器为空且存在附件时按 Backspace
- **THEN** 删除最后一张附件，编辑器保持为空

#### Scenario: 非空输入退格不动附件

- **WHEN** 编辑器非空时按 Backspace
- **THEN** 按既有语义删除光标前字符，附件不变

#### Scenario: ctrl+c 清空连带清附件

- **WHEN** 存在文本与附件时按 ctrl+c（单击）
- **THEN** 文本与全部附件一并清空

### Requirement: 提交携带图片附件

提交类命令 `prompt` / `steer` / `follow_up` 的 RPC payload MUST 在存在附件时携带
`images` 数组（元素 `{type:"image", data:<base64>, mimeType}`，顺序 = 附件条顺序）；
文本为空但存在附件时 MUST 允许提交；提交后附件 MUST 清空。附件 MUST NOT 以临时
文件路径或文本 token 拼入 `message`。

#### Scenario: 图文提交带 images

- **WHEN** 输入文本并附一张 png 后回车
- **THEN** 发出的 `prompt` payload 含 `message` 原文与 `images` 一项（base64 +
  `mimeType`），附件条清空

#### Scenario: 纯图片可提交

- **WHEN** 编辑器为空但存在一张附件时回车
- **THEN** 仍发出 `prompt`（`message` 为空串 + `images`），不被空输入校验拦截

#### Scenario: 流式排队与打断同样携带

- **WHEN** 流式中带附件按 alt+enter（follow_up）或回车（steer）
- **THEN** 对应 payload 携带 `images`（`prompt` 另带 `streamingBehavior`）

### Requirement: 附件上限与超限提示

附件数量上限默认 MUST 为 4（代码内常量，夹取范围 1..=16；嵌入方覆盖见
`embedder-contract`）。达到上限后再粘贴图片 MUST 被拒绝且不改变现有附件与输入，
并 MUST 给出黄色提示条。上限值 MUST NOT 写入 `~/.pi/agent/settings.json`，MUST NOT
在 `/settings` 浮层新增行。

#### Scenario: 超限拒绝并提示

- **WHEN** 已有 4 张附件时剪贴板含图片并触发粘贴
- **THEN** 附件仍为 4 张、输入不变、界面出现黄色上限提示

#### Scenario: 删除后可继续添加

- **WHEN** 超限后删除一张再触发粘贴
- **THEN** 新图片正常加入附件条

#### Scenario: 不落盘不进设置浮层

- **WHEN** 查看 `/settings` 浮层与 `~/.pi/agent/settings.json`
- **THEN** 无附件上限相关的行或键

### Requirement: 附件与队列命令历史的连带语义

压缩期间本地排队项 MUST 携带其附件（队列行在文本后显示 `[+N img]`），补发时 MUST
还原为带 `images` 的提交；斜杠命令与 `!` bash 提交 MUST 丢弃当前附件（随输入清空
一并丢弃、不发送）；输入历史 MUST 只保存文本；`alt+up` 与流式 `esc` 的队列取回 MUST
只恢复文本、附件不回填（pi `clear_queue` 只回文本的限制）。

#### Scenario: 压缩期排队带附件补发

- **WHEN** 压缩进行中带一张附件提交，随后压缩结束
- **THEN** 队列行显示文本 + `[+1 img]`，补发的 `prompt` payload 含 `images`

#### Scenario: 本地命令丢弃附件

- **WHEN** 存在附件时输入 `/copy` 并回车
- **THEN** 本地命令照常执行，附件被清空且不随任何 RPC 发送

#### Scenario: 历史只回填文本

- **WHEN** 带附件提交过一条消息后按 ↑ 浏览历史
- **THEN** 输入框只回填该消息文本，附件条保持为空

#### Scenario: 队列取回仅文本

- **WHEN** 流式中带附件排队 follow_up 后按 alt+up（或 esc）取回
- **THEN** 输入框只回填排队文本，附件条为空
