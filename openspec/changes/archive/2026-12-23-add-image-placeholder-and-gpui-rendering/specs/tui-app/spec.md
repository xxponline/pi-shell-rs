# Spec Delta: tui-app

## ADDED Requirements

### Requirement: 工具结果图片块占位行

终端 TUI 的工具卡 MUST 把结果 `content[]` 中的 `image` 块以占位行显示在文本正文之后，
格式对齐 pi 的图片回落：`[Image: <mime> <W>x<H>]`（尺寸无法从图片数据解析时省略尺寸，
为 `[Image: <mime>]`）。占位 MUST 对任意工具生效（`read` 读图、扩展/MCP 返回图等），
MUST 与文本正文同规则参与折叠/展开计数，MUST NOT 因坏数据 panic。结果不含 `image` 块
时卡片渲染 MUST 与本变更前一致。

#### Scenario: read 读图显示占位行

- **WHEN** 工具结果的 `content[]` 含一个 `image` 块（如 `image/png`，图片头可解析出 800x600）
- **THEN** 卡片正文末尾显示一行 `[Image: image/png 800x600]`，正文不再近乎空白

#### Scenario: 尺寸不可解析

- **WHEN** `image` 块的 base64 数据无法解析出图片尺寸（或 mime 未知）
- **THEN** 显示 `[Image: <mime>]`（无尺寸段），不 panic、不阻塞卡片其余内容

#### Scenario: 多图按序占位

- **WHEN** 结果 `content[]` 含多个 `image` 块
- **THEN** 按出现顺序逐行显示各自的占位行

#### Scenario: 无图片块保持原样

- **WHEN** 工具结果只含 `text` 块
- **THEN** 卡片正文与变更前一致，不出现任何占位行

#### Scenario: 占位随折叠

- **WHEN** 含图片占位行的卡片处于折叠态，再 `ctrl+o` 展开（或反过来）
- **THEN** 占位行与文本正文按同一折叠策略显示/隐藏，不额外常驻
