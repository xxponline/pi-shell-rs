# Spec Delta: gpui-agent-terminal

## ADDED Requirements

### Requirement: 工具结果图片渲染为图像

GPUI 工具卡 MUST 把结果 `content[]` 中的 `image` 块绘制为真实图像，位于该卡文本正文
之后、按出现顺序排列。显示宽度 MUST 不超过「容器可用宽度」与 480px 中的较小值，并
保持原始宽高比；须套用边长 4096px 与总像素 2M 的栅格预算（超出等比缩小，矢量=像素
无损）。单个图片块解码失败、数据畸形或尺寸不可得时 MUST 仅回退该块的占位文本行
（`[Image: <mime> <W>x<H>]`，同 TUI），MUST NOT panic、MUST NOT 影响同卡文本与其它
图片块的显示。

#### Scenario: 工具卡内 png 出图

- **WHEN** 工具结果 `content[]` 含一个合法 `image/png` 块
- **THEN** 卡片文本之后显示该图片，宽度不超过 `min(容器宽, 480px)` 且宽高比与原始一致

#### Scenario: 超大图受栅格预算约束

- **WHEN** 结果图片换算后超过 4096px 边长或 2M 像素
- **THEN** 纹理按预算等比缩小后显示，不超限、不 panic

#### Scenario: 坏图回退占位

- **WHEN** `image` 块的 base64 数据损坏或无法解码
- **THEN** 该块位置显示 `[Image: <mime> ...]` 占位文本行，卡片其余内容与其它图片正常显示

#### Scenario: 多图按序显示

- **WHEN** 结果 `content[]` 含多个 `image` 块
- **THEN** 按出现顺序依次显示各图片，与文本正文顺序一致

### Requirement: 工具结果图片的缓存与回收

同一内容指纹的图片 MUST 只解码/构建纹理一次并在重绘间复用；流式推进或普通重绘每帧
MUST NOT 重复解码。缓存 MUST 随会话条目与工具卡的 live 集合对账释放（条目更新/删除、
切会话、切主题等导致指纹变化时裁剪），MUST NOT 无界增长。

#### Scenario: 多帧重绘不重复解码

- **WHEN** 含工具结果图片的界面连续多帧重绘（图片内容未变）
- **THEN** 该图片只解码一次，后续帧复用缓存纹理

#### Scenario: 条目删除后释放

- **WHEN** 工具卡所属条目被移除或切会话导致该图片不再 live
- **THEN** 对应缓存项被裁剪释放，不残留

### Requirement: 工具结果图片的特性门控与范围边界

`gpui-support` 关闭时构建 MUST NOT 依赖图片解码库，产物行为与本变更前一致；终端 TUI
在含工具结果图片时 MUST 只显示占位行；markdown `![](...)` 图片语法与 user 消息图片
的渲染行为 MUST NOT 受本变更影响。

#### Scenario: 默认构建不带新依赖

- **WHEN** 以不带 `gpui-support` 的默认构建编译并运行终端 TUI
- **THEN** 依赖树不含图片解码库，含图片块的工具卡仍只显示 `[Image: ...]` 占位行

#### Scenario: markdown 图片语法不变

- **WHEN** assistant 文本含 `![alt](url)` 图片语法
- **THEN** GPUI 与 TUI 的渲染结果与本变更前一致（不因本能力被替换成图片）
