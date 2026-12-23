# Design: add-image-attachments-and-preview

## Context

- 当前 `ctrl+v` 链路：`app/mod.rs::paste_clipboard` → `clipboard::read_image()`
  （返回 `ClipboardImage { bytes, ext }`；macOS JXA / wl-paste / xclip / PowerShell）
  → `paste_from` 写 `/tmp/pi-clip-<nanos>.<ext>` 并 `editor.insert_text(path)`。
- 提交链路：`App::submit_as` → `build_command_payload(command, message, streaming)`
  → `spawn_async` 发 RPC；`can_submit()` 当前只判 `!editor.text().trim().is_empty()`。
  流式时 `prompt` 附带 `streamingBehavior:"steer"`，`alt+enter` 走 `follow_up`。
- 压缩期本地排队：`App.compact_queue: Vec<String>` → `queue_lines()` 渲染
  `[queued] …`；补发走 `flush_compact_queue`。pi 侧 `steer`/`follow_up` 队列与
  `clear_queue` 只回文本（`agent-session.ts::clearQueue`）。
- 输入历史：`EditorBuffer::push_history(text)`（上限 100，只存字符串），
  `rebuild_history` 由 user 消息文本重建。
- TUI 布局（`app/view.rs::render`）：header / chat / queue strip / extension widget /
  editor / completion 六段；鼠标点击经 `UiEvent::Click(x, y)` →
  `handle_pointer_down`（顺序：滚动条 → 浮层遮挡 → 聊天区 `Hit` 行命中 → 选区）。
  聊天 `Hit` 只有 y 行区间；滚动条已有独立的 2D 坐标判定先例。
- GPUI 输入区是 `gpui_kit` 的 `Textarea`，与共享 `App.editor` 双向同步
  （`sync_editor_from_textarea` / `push_editor_to_textarea`）；键路由
  `route_keystroke` 决定 `ToApp` / `ToEditor` / `ToScroller` / `Swallow`，
  当前 `ctrl+v` 不在 `ToApp` 列表（走编辑器原生粘贴）；浮层键鼠由共享
  `app.overlay` 与局部 `message_box` 拦截先例覆盖。
- 嵌入面：`EmbedConfig`（启动配置：theme / approve / tools …）与
  `EmbeddedApp` 运行时 setter（经 `UiEvent` 入队），GPUI 宿主形态经
  `GPUIAgentTerminal` 方法（`set_session_cwd` 先例）。
- RPC `prompt` / `steer` / `follow_up` 支持 `images?: ImageContent[]`
  （`{type:"image", data:<base64>, mimeType}`）；pi 核心 `_normalizePromptImages`
  负责缩放/转 PNG；anthropic / openai-completions 等 provider 会过滤空 text 块，
  故「空文本 + 图片」可安全发送。
- 前置变更 `add-image-placeholder-and-gpui-rendering` 提供：图片头尺寸解析
  （`image_dimensions`）、公共 base64 解码/编码、GPUI 图片解码与缓存管线。

## Goals / Non-Goals

**Goals:**

- ctrl+v 图片 → 内存附件（不再落盘/插路径），提交时走 RPC `images[]`。
- 附件条双前端同源：TUI 文字摘要 + 鼠标 `✕`；GPUI 缩略图 + `✕` + 预览覆盖层。
- 上限代码写死默认 + 嵌入方覆盖，不碰 `settings.json`。
- 删除交互：TUI/GPUI 点 `✕` 删任意张；空输入 Backspace 删最后一张；`ctrl+c` 全清。

**Non-Goals:**

- 保留 pi 的"写临时文件 + 插路径"行为（**被本变更取代**）。
- 剪贴板文件列表粘贴（pi 的 macOS Finder 文件列表，既有残差项 #9）。
- 客户端图片缩放/转码/EXIF（pi 核心归一化；客户端只发原始字节 base64）。
- 队列取回（`alt+up` / 流式 `esc`）恢复附件（pi `clear_queue` 只回文本，接受）。
- TUI 的图片渲染（保持文本占位；GPUI 预览覆盖层是唯一看图入口）。

## Decisions

**D1 附件模型：`App.attachments: Vec<Attachment>` + 独立显示序号。**

```rust
pub struct Attachment {
    pub id: u64,          // 全局自增（不复用），命中/预览/缓存绑定用
    pub mime: String,     // image/png | image/jpeg | image/webp | image/gif
    pub bytes: Vec<u8>,   // 原始字节（提交时一次性 base64）
    pub width: Option<u32>,
    pub height: Option<u32>, // 来自前置变更的头解析器
}
pub const DEFAULT_ATTACHMENTS_MAX: usize = 4;
pub const ATTACHMENTS_MAX_RANGE: std::ops::RangeInclusive<usize> = 1..=16;
```
- 显示序号用**当前列表位置**（1-based，删除后重排始终连续 `[1] [2]`）；`id` 只在
  命中与覆盖层绑定里用，不面向用户。
- `App` 持 `attachments: Vec<Attachment>`、`attachment_seq: u64`（id 游标）、
  `attachments_max: usize`（默认常量，setter 经 `clamp_attachments_max` 夹取）。
- 下调上限**不裁剪**已有附件，仅阻止新增（避免无提示丢数据）。
- 备选：附件挂进 `EditorBuffer`——但 GPUI 的 `Textarea` 是外部控件，附件是"会话/
  提交态"而非文本缓冲态；放 `App` 让两端同源且不污染编辑器撤销/光标逻辑。

**D2 ctrl+v 重写：图片 → 附件，不落盘、不动文本。**
- `paste_clipboard`：`read_image()` 命中 → 检查 `attachments.len() >= max` →
  超限：`notice = Some(("附件已达上限 N，请先删除…", Yellow))` 且**不改任何状态**；
  未超限：推入附件（`mime` 由 `ext` 映射），`log_event`，立即重绘。无图片再走
  `read_text()` → `editor.insert_text`（现状不变）。
- 删除 `paste_from` 里的临时文件写盘分支；保留可注入的 `paste_from(image, text)`
  形态供单测（更新既有 `paste_chain_image_text_and_empty` 断言：不再产生临时文件，
  改为附件表 +1，文本不被插入）。
- 备选：保留落盘另存路径——用户已确认 ctrl+v 图片直接做附件（行为分叉是有意的）。

**D3 提交 payload 与 `can_submit`。**
- `build_command_payload(command, message, streaming, attachments: &[Attachment])`：
  非空时插入 `payload["images"] = [{type:"image", data:<base64>, mimeType}]`，顺序 =
  附件条顺序；`steer`/`follow_up` 同形（它们本来就走同一 builder）。
- `can_submit()` → `!editor.text().trim().is_empty() || !attachments.is_empty()`。
- `submit_as`：先快照附件 → 在既有清空输入的路径上**一并清空附件表** → 斜杠/`!`
  分流仍优先（命中即丢弃附件、清空输入）；`push_history` 只推文本；消息 payload
  带 images。流式 `prompt` 仍带 `streamingBehavior`。
- base64 只在构造 payload 时编码一次；不长期保存 base64 双份内存。
- 空文本 + 附件直接发（`message:""`）：已核对 provider 侧过滤空 text 块；TUI 侧
  `extract_user_text` / GPUI 渲染对空 text 块 + image 块产出 `[image]` 占位
  （既有行为，需确认空串不产生前导换行——单测覆盖）。

**D4 队列 / 命令 / 历史的连带语义。**
- `compact_queue: Vec<QueuedMessage>`（`{ text: String, images: Vec<Attachment> }`）；
  `queue_lines` 显示 `[queued] <text>`（有附件时末尾 ` [+N img]`）；
  `flush_compact_queue` 用同一 `build_command_payload` 补发。
- 斜杠命令 / `!` bash 命中：清空输入时一并清空附件（丢弃、记日志、不发送）。
- `alt+up` / 流式 `esc` 的 `clear_queue` 只回文本（pi 侧限制）→ 只回填文本，附件
  不回填；`↑` 历史只存文本。以上均入 spec 场景并在 `Docs/tui-usage.md` 注明。

**D5 TUI 附件条渲染与 2D 命中。**
- 布局新增一段（位置：queue strip / widget 之后、editor 之前；
  `Constraint::Length(attachment_h)`，无附件为 0）。
- 渲染：每张一项 `[i] <ext> <WxH|?> <size> ✕`（尺寸不可解析显示 `-`）；
  项间两空格；最多 2 行，超出末行 `… N more`（沿用 `queue_lines` 的折叠风格）。
- 命中：渲染附件条时按 `unicode-width` 精确算每个 `✕` 的列区间，产出
  `StripHit { x0: u16, x1: u16, y: u16 /* 绝对屏行 */, id: u64 }` 回写 `App`
  （同 `card_hits` / `scrollbar` 的"渲染期回写"模式）；`handle_pointer_down`
  顺序调整为：浮层遮挡 → **附件条命中（✕=删除；其它位置=消费掉、不进入选区）** →
  滚动条 → 聊天区命中 → 选区。
- 备选：把附件条画进聊天区底部——会与滚动/选区/命中模型打架，否。

**D6 空输入 Backspace 删最后一张（双前端同源）。**
- TUI：`apply_intent` 的 `Edit` 分支前置判断——无修饰 Backspace &&
  `editor.is_empty()` && 有附件 → `attachments.pop()` + 日志 + 返回（不进编辑器）。
- GPUI：键拦截层在 `Route::ToEditor` 放行前做同一判断（空值 Backspace + 有附件）→
  调共享删除 + `stop_propagation` + `notify`；否则放行给内建 Textarea。
- 备选：绑定新键——键位表已满且需记忆，不取。

**D7 GPUI 粘贴链路由到共享层。**
- 现状 GPUI 的 `ctrl+v` / 平台 `Paste` 动作走 Textarea 原生粘贴（纯文本）。
  本变更要求图片能进附件条：`route_keystroke_inner` 增 `"v" if ctrl && !shift =>
  ToApp`（与 TUI `key_intent` 同名键一致）并处理宿主 `Paste` 动作分派到同一共享
  `PasteClipboard` 路径（平台 Cmd+V 在 macOS 以 action 形式到达，需在输入区捕获，
  文本插入仍落回共享 editor 再 `push_editor_to_textarea` 回写）。
- 既有"内建编辑器粘贴文本"测试（`ctrl_v_pastes_clipboard_text`）语义不变：仍是
  文本插入光标处，只是走共享链。
- 风险点：`UiEvent::PasteClipboard` 路径中 `read_image()` 是同步阻塞（macOS JXA
  最长 3s，Linux wl-paste/xclip 3s）——与 TUI 现状一致，保持同步（不引入新线程
  预算项）；若后续体感差再异步。

**D8 GPUI 缩略图条。**
- 位置与 TUI 同槽位（队列条上方/输入区上方渲染，无附件不占空间）。
- 每项：高度固定 48px，宽 = `48 * W/H`（受可用宽约束，超宽整体按比例缩）；
  右上角绝对定位 `✕` 按钮（`on_click` → 共享删除 + `stop_propagation`）；缩略图
  本体 `on_click` → 打开预览。
- 解码复用前置变更的解码/缓存（键 = 内容指纹）：同一附件缩略图与预览共用一份
  `Arc<RenderImage>`，显示尺寸靠布局缩放；如超预算按前置变更预算缩小。
  坏图 → 文字占位（`[i] <ext> …`）。
- 缓存回收随 `attachments` 集合对账（删除/清空/提交后裁剪）。

**D9 GPUI 预览覆盖层（组件本地状态，不进共享 `Overlay` 枚举）。**
- 状态：`GPUIAgentTerminal.attachment_preview: Option<u64>`（附件 id）。不进共享
  `app.overlay`：TUI 不能画图，共享枚举里放它会多一条死分支与一整套无用键路由。
- 渲染：全窗口绝对定位遮罩（半透明黑）+ 居中图片，按窗口 90% 等比缩放
  （`max_w` / `max_h` 双约束 + `aspect_ratio`）；`on_click` 遮罩（含图片）关闭。
- 键路由：拦截层最优先判 `attachment_preview.is_some()`——Esc 关闭、其余键/点击
  全部吞掉（`stop_propagation`），先于共享 `overlay` 与补全菜单。
- 生命周期：渲染/归约时校验 id 仍在 `attachments` 中，不在则自动置 `None`；
  提交清空、`ctrl+c`、删除该张都自动关闭。
- 解码失败：覆盖层显示文字信息（序号/mime/尺寸/字节数）+ "点击或 Esc 关闭"。

**D10 嵌入方可配置上限。**

```rust
// src/app/embed.rs
pub struct EmbedConfig { /* … */ pub attachments_max: Option<usize> }
impl EmbeddedApp { pub fn set_attachments_max(&self, n: usize) { … } }
// src/gpui_agent/terminal.rs
impl GPUIAgentTerminal { pub fn set_attachments_max(&mut self, n: usize) { … } }
```
- `None` → 默认 4；所有入口统一经 `clamp_attachments_max` 夹取 `1..=16`；
  `EmbeddedApp::set_attachments_max` 经新增 `UiEvent::AttachmentsMax(usize)` 事件
  入队（与 `set_theme` 同模式），事件循环应用到 `App`；GPUI 侧直接改共享 `App` 字段
  + `notify`。
- 公开承诺面写进 `Docs/embedding-usage.md`（受支持嵌入用法）；不写 `settings.json`、
  不加 `/settings` 行。

## Risks / Trade-offs

- [附件字节常驻内存（最多 4 张，原始字节）] → 上限默认 4 + 夹取 16 兜底；提交时
  base64 临时副本用后即弃；不长期保存双份。
- [GPUI Textarea 与共享 editor 镜像竞态] → 粘贴与 Backspace 拦截都走既有
  `sync_editor_from_textarea` → 共享处理 → `push_editor_to_textarea` 模式，
  `set_value` 不发 Change 不形成回环（现有机制已覆盖）。
- [TUI 2D 命中错位（CJK/宽字符、滚动）] → 渲染期用 `unicode-width` 算列区间并回写
  绝对坐标；单测覆盖 `✕` 命中与条目本体"无操作"、不会误开选区。
- [GPUI 平台 Cmd+V 与 ctrl+v 两条到达路径] → 两条都汇入共享 `PasteClipboard`；
  回归既有文本粘贴测试 + 新增图片粘贴测试。
- [空文本 + 图片消息的展示] → 既有 `extract_user_text` 对空 text 块拼接可能产生
  多余换行：补单测并把空 text 块跳过。
- [队列表取回丢附件] → 明确为行为契约（pi 限制），spec 场景 + 文档写明。
- [剪贴板后端阻塞 UI 最长 3–5s] → 与现状一致，不新增；超时上限沿用既有实现。
