# Proposal

## Why

pi 会把用户 `/skill:<name> args` 展开成带 `<skill name="..." location="...">...</skill>` 的用户消息，并在 TUI 中解析成独立的可折叠 skill 调用块（默认单行 `[skill] <name> (ctrl+o to expand)`，展开显示 markdown 正文），用户追加的参数单独渲染。当前 Rust TUI/GPUI 把整段展开文本当作普通用户消息直接渲染，屏幕会暴露原始 `<skill>` 标签与整篇 SKILL.md 正文，既不符合 pi 体验，也淹没用户真正输入的内容。

## What Changes

- 新增纯逻辑 skill 块解析：严格对齐 pi `parseSkillBlock` 的整条消息锚定语义，返回 `name` / `location` / `content` / 可选 `userMessage`；不匹配时按普通用户消息处理。
- TUI 与 GPUI 的用户消息渲染识别 skill 块：
  - 折叠态（默认）渲染单行 `[skill] <name> (ctrl+o to expand)`，隐藏技能正文；
  - 展开态渲染 `[skill]` 标签行与 markdown 技能正文（含名称标题，复用现有 markdown 渲染）；
  - 尾部用户文本作为独立普通用户消息渲染，不混入 skill 块；
  - 与全局 `ctrl+o`（`expand_tools`）联动，全局切换清除单块覆盖；
  - 支持左键点击 skill 块单块展开/收起，命中/选区遵循现有组件行语义。
- 布局缓存/虚拟滚动高度估算与 mermaid 缓存对账适配 skill 块折叠态与展开态；非 skill 用户消息行为不变。
- 范围边界：不做像素级视觉复刻——不新增 `TuiTheme` 的 `customMessageBg/Text/Label` 字段、不铺整块背景色、不做上下空白行或左右 padding；复用现有 ANSI 配色与行式布局。不顺手改普通用户消息的 `You:` 渲染形态。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `tui-app`: 新增「skill 调用消息块」需求（解析、折叠/展开、尾部用户文本独立、Ctrl+O 与单块点击）；同步修订选区排除与组件点击优先规则，将 skill 块纳入组件行。
- `gpui-agent-terminal`: 新增「skill 调用消息块语义对齐」需求（与 TUI 同语义的解析、折叠/展开、尾部用户文本、点击与 Ctrl+O、折叠不影响 mermaid 缓存/高度估算的正确性）。

## Impact

- `src/session/`：新增 skill 块解析纯逻辑模块；视需要修正 `extract_user_text` 的 text block 拼接口径（图片/多 text block 兼容）。
- `src/app/`：`chat.rs` 用户条目布局、`wrap.rs` 命中类型、`layout_cache.rs` 指纹与精确失效、`mod.rs` 单块覆盖表/点击/全局切换/会话重建清理；保持既有公开函数签名兼容（仅加法演进）。
- `src/gpui_agent/`：`terminal.rs` 用户条目渲染与点击、`scroll.rs` 高度估算、mermaid 文本对账。
- 规格与文档：`tui-app` / `gpui-agent-terminal` delta；`Docs/tui-usage.md`、`Docs/pi-tui-interaction.md` 同步说明。
- 不涉及 RPC 协议、`Entry` 公开形状、`TuiTheme` 公共结构或 pi 核心改动。
