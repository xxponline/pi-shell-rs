# Design

## Context

见 `proposal.md` 的 Why。当前实现的关键事实：

- pi 在核心层把 `/skill:<name> args` 展开成 `<skill name="..." location="...">\n...\n</skill>`（有 args 时追加 `\n\n<args>`），RPC/历史拿到的 `Entry::User { text }` 已是展开后的整段文本。
- TUI `src/app/chat.rs` 的 `layout_entry` 对 `Entry::User` 直接 `prefixed("You", text, ...)`；GPUI `src/gpui_agent/terminal.rs` 的 `entry_element` 渲染 `You:` + 整段 markdown。两者都未解析 skill 块。
- 现有基础设施可直接复用：`layout_cache` 条目指纹/精确失效、`wrap::HitKind` 命中表与选区优先级、GPUI `EntryCtx` 点击回路与 `ScrollMetrics` 高度估算。
- `src/session/transcript.rs::extract_user_text` 目前把多个 text block 用 `\n` 拼接并把图片记为 `[image]`；这与 pi 的 `getUserMessageText`（只取 text block、`""` 拼接、忽略图片）略有差异。
- `gpui-agent-terminal` 规格要求共享代码仅加法演进，既有导出签名/行为需保持兼容。

## Goals / Non-Goals

**Goals:**

- 语义级复刻 pi 的 skill 调用消息块：整条消息锚定解析、折叠/展开、尾部用户文本独立渲染、Ctrl+O 全局联动、单块左键点击。
- TUI 与 GPUI 共享解析与生效态规则，各自用现有 markdown 渲染器呈现展开内容。
- 保持非 skill 用户消息、`Entry::User` 公开形状、`TuiTheme` 公共结构、RPC 协议完全不变。

**Non-Goals:**

- 不复制 pi 的 `customMessageBg/Text/Label` 主题令牌、整块背景色、上下空白行与左右 1 列 padding；复用现有 ANSI 配色与行式布局（已知视觉差异）。
- 不改造普通用户消息的 `You:` 渲染形态。
- 不引入结构化图片附件模型；skill 调用带图片附件时若文本不匹配锚定格式，按普通消息降级显示。

## Decisions

### D1. 解析放在 session 层的纯逻辑模块，保留 `Entry::User`

在 `src/session/skill.rs` 提供无 TTY/无 ratatui 依赖的 `ParsedSkillBlock { name, location, content, user_message }` 与 `parse_skill_block(&str) -> Option<ParsedSkillBlock>`，由 `session` 模块导出。

- **解析规则**逐条对齐 pi 正则 `^<skill name="([^"]+)" location="([^"]+)">\n([\s\S]*?)\n<\/skill>(?:\n\n([\s\S]+))?$`：
  - 必须整串以 `<skill name="` 开始；
  - name/location 至少 1 字符且不含 `"`；
  - 开标签后必须紧跟一个 `\n`；
  - 结束标记为 `\n</skill>`，其后只能是字符串结尾，或 `\n\n` + 至少 1 个字符；该尾部 `trim()` 为空则 `user_message = None`；
  - content 内出现多个 `\n</skill>` 时，选择“后续满足结尾条件”的最早闭标记（等价非贪婪 + 整串回溯）。
- 手写解析而非引入 `regex` 依赖：规则简单、可控、无新依赖，且便于精确单测边界。
- **备选**：把解析结果作为新 `Entry` 字段/变体。否决——会破坏公开 `Entry` 形状与大量调用点/宿主 API，且解析结果不是会话事实；布局缓存已避免对未变条目重复解析。

### D2. 展开态身份与覆盖表：键用全局消息序号（`msg_seq`）

- `RenderFlags.expand_tools`（Ctrl+O）是全局展开开关，默认 `false`，skill 块默认折叠。
- App 增加 `skill_overrides: HashMap<usize, bool>`，键与现有 `HitKind::MessageStart(seq)` 的语义消息序号一致（每个用户条目消耗 1 个 `msg_seq`，append-only 稳定，且 `layout_cache` 已有 `base_msg` 前缀）。
- 生效值：`skill_overrides.get(&seq).copied().unwrap_or(flags.expand_tools)`；Ctrl+O 全局切换时清空覆盖表（所有 skill 跟随新全局，与工具卡/thinking 规则一致）。
- 会话 `Messages` 重建与 `restore_messages` 清空覆盖表（瞬时 UI 状态不跨会话恢复）。
- `HitKind` 增加 `Skill(usize)`；skill 块全部逻辑行打该标记，尾部用户文本行不打（允许正常选字）；`MessageStart` 仍只标首逻辑行。
- 点击/选区分发：`Skill` 加入组件行分支——点击切换单块并清除选区、不开始拖选（TUI `handle_pointer_down` 与 GPUI `on_click` 的 selection 防护同源）。
- **备选**：用条目下标作 key。否决——语义消息序号已与跳转/缓存基值同源，且对条目替换更稳健。

### D3. 布局缓存：把生效态折入指纹，并精确失效单个条目

- `entry_fingerprint` 纳入该条目 skill 块的生效展开态（由 `flags.expand_tools` + `skill_overrides` 计算）；指纹失配即重排该条目。
- 单块点击后 `LayoutCache::invalidate_skill(seq)` 查找 `base_msg <= seq < base_msg + msg_consumed` 的条目并收紧 `pending_from`（与 thinking 的 `invalidate_thinking` 同构）。
- 保持缓存路径与 `chat_lines_themed` oracle 的逐字节 parity 测试：新增 skill 覆盖参数后，旧导出签名保留薄包装（默认空覆盖表），新入口承接覆盖表，满足共享代码仅加法演进。
- 全局 `ctrl+o` 翻 `flags` 会触发 `LayoutKey` 整键重建，无需额外逐条失效。

### D4. 渲染模型：语义共享、表现分前端

- 共享部分：解析结果、生效展开判定、折叠行文案 `[skill] <name> (ctrl+o to expand)`、展开标题 `**<name>**\n\n<content>`、尾部用户文本拆分。
- TUI（`chat.rs`）：折叠生成单行（`[skill]` 加粗 Magenta、名称正常前景、hint DarkGray，均复用现有 ANSI 色；无背景/padding）；展开生成 `[skill]` 标签行 + `render_markdown_themed("**name**\n\ncontent", theme)`；尾部非空 `user_message` 继续走现有 `prefixed("You", ...)` 用户消息渲染。skill 块与尾部文本之间不额外插空行（沿用当前 Rust 条目间距）。
- GPUI（`terminal.rs`）：折叠/展开用现有 div 行与 `mermaid_markdown` 渲染，不加背景/padding；尾部用户文本走现有 `You:` + markdown 用户渲染；块加 `id`/`test_support` 探针与点击监听（`TextSelection::has_selection` 防护）。
- GPUI 高度估算（`scroll.rs::estimated_entry_px`）：折叠 = 折叠块行 chrome + 尾部用户文本估算；展开 = chrome + markdown 行估算（`wrapped_rows`） + 尾部文本。
- mermaid 对账（`entry_mermaid_texts`）：折叠态不扫描 skill 正文（不渲染/不保留缓存）；展开态扫描展开正文与尾部用户文本，避免隐藏正文的 mermaid 缓存常驻。

### D5. `extract_user_text` 不动

本次不修改 `extract_user_text` 的拼接/图片标记行为：它是会话文本提取，改动会影响所有非 skill 用户消息显示（违反“非 skill 行为不变”）。解析器直接作用于已存储的用户文本；图片附件与 skill 同时出现时文本带 `[image]` 非锚定格式，安全降级为普通消息（记为已知限制，后续如需支持应引入结构化附件字段）。多 text block 被 `\n` 拼接的边界同样只影响畸形拆分场景，不阻塞正常 `/skill:` 展开文本（单一 text block）。

## Risks / Trade-offs

- [解析与 pi 正则边界不一致（如 `</skill>` 在正文中、尾部空白 args）] → 单测逐条覆盖正则回溯/锚定边缘；解析器以 pi 正则语义为唯一口径。
- [现有 `chat_lines*`/`layout_cache::refresh*` 签名扩展破坏调用方/宿主] → 旧签名保留薄包装并默认空覆盖表，新入口/新结构体承接 skill 覆盖；GPUI 规格的“共享代码仅加法演进”由回归测试锁住。
- [`layout_cache` 指纹/精确失效遗漏导致点击后不重排或错排] → 指纹纳入 skill 生效态；`invalidate_skill(seq)` 单测 + oracle/cache parity 单测；全局切换走整键重建。
- [TUI 与 GPUI 语义漂移（折叠文案、点击、全局联动、高度/缓存）] → 共享解析/生效态函数；两端分别补行为测试，双列构建验收。
- [skill 正文超长影响展开性能] → 折叠态只保留解析结果不渲染 markdown（布局缓存按条目指纹免重排）；展开按需渲染并沿用现有 markdown 缓存。
- [视觉与 pi 不完全一致（无 customMessageBg/padding）] → 已确认非目标；在文档差异清单记录，后续如需视觉对齐可独立扩展 `TuiTheme` 与布局。

## Migration Plan

无数据/协议迁移。实现顺序：解析模块与单测 → TUI 渲染/命中/缓存/点击/全局切换 → GPUI 渲染/点击/高度/mermaid → 文档与规格 → 双列构建验收（默认与 `--features gpui-support`）。
