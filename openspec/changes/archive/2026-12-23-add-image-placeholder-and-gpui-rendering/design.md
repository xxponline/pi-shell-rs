# Design: add-image-placeholder-and-gpui-rendering

## Context

- 工具结果 `result.content[]` 是 `text | image` 块数组（`image` 块形如
  `{type:"image", data:<base64>, mimeType:"image/png"}`，pi 的 `read` 读图、
  扩展/MCP 产图都会产出）。`partialResult`（运行中）同形。
- 本仓卡片语义唯一真相源是 `app/tools.rs` 的 `ToolCardModel`（`tool_card_model_ctx`
  每帧/GUI 重绘时构建）：TUI 经薄适配渲染行，GPUI 用同一模型的文本段渲染。
- GPUI 已有完整的"栅格图 → `RenderImage` → `img()`"设施（mermaid 变更）：
  `thread_local` 缓存（`MermaidRenderState` + `prune_mermaid_cache` 按 live 集合对账）、
  栅格预算（边长 4096px / 总像素 2M）、`aspect_ratio` + `w_full()` 布局。
- `image` crate（0.25.10）已在 gpui-pre 依赖树且 png/jpeg/webp/gif 等特性已开；
  gpui 侧 `Image::from_bytes(format, bytes).to_image_data(svg_renderer)` 负责
  解码 + EXIF 旋转 + BGRA 转换，`RenderImage::new(Frame)` 亦可直接构造。
- 终端 TUI 是文本网格模型，无 kitty/iTerm2 图形协议（`Docs/roadmap.md` 第三档挂账）。
- pi 参照：`core/tools/render-utils.ts getTextOutput` 在无图形能力时把 image 块追加为
  `imageFallback`（`tui/src/terminal-image.ts:835`）：`[Image: <mime> <W>x<H>]`；
  `tool-execution.ts` 把图片组件挂在文本正文之后。

## Goals / Non-Goals

**Goals:**

- 任意工具结果里的 `image` 块都不再被吞：TUI 有 pi 同格式占位行；GPUI 真正把图画出来。
- 共享层只做一次的纯逻辑（提取 + 尺寸解析 + 占位文本），两条前端同源。
- 默认构建零新依赖、零行为变化；`gpui-support` 下不新增包（`image` 已在树内）。
- GPUI 渲染有预算、有缓存、有回收、失败可回退，不 panic、不卡死。

**Non-Goals:**

- TUI 的 kitty/iTerm2 图形协议渲染（仍挂账 `Docs/roadmap.md`）。
- markdown `![](...)` 语法渲染、user 消息附件（另见变更
  `add-image-attachments-and-preview`）。
- 客户端图片缩放/转码/EXIF 重写（pi 核心的 `normalizeToolResultImages` 已处理历史
  里的尺寸规范；我们只渲染现有数据，EXIF 旋转交给 gpui 解码路径）。

## Decisions

**D1 共享纯逻辑放 `app` 层（`session` 不动），三件函数。**
- `result_images(result: &Value) -> Vec<ImageBlockRef<'_>>`：从 `effective_result(tool)`
  （终态 `result` 优先、运行中回落 `partial`——复用现有 `effective_result` 语义）的
  `content[]` 提取 `type=="image"` 块，返回**借用**的 `mime: &str`、`data: &str`
  （base64）、`dims: Option<(u32,u32)>`、`placeholder: String`。
- `image_dimensions(bytes: &[u8], mime: &str) -> Option<(u32, u32)>`：头部解析
  PNG IHDR / JPEG SOF / GIF 逻辑屏描述符 / WebP VP8·VP8L·VP8X；纯函数、无 TTY。
- 占位文本 `[Image: <mime> <W>x<H>]`，尺寸缺失为 `[Image: <mime>]`（对齐 pi
  `imageFallback`，工具结果无 filename）。
- base64 解码复用现有实现（`app/clipboard.rs` 里的 `base64_decode` 抽到公共纯模块，
  剪贴板与图片模块共用；不引第三方 crate）。
- 备选：把模块放 `session/`——但这是"工具结果的渲染语义"而非状态归约，`app` 层
  已有 `effective_result`/`ToolCardModel` 的归属，放一起更顺。

**D2 `ToolCardModel` 增 `images: Vec<ImagePlaceholder>`，但不带 base64。**
- `tool_card_model_ctx` 在 GPUI 每帧都调用，若模型里塞 base64 字符串会每帧深拷贝
  多 MB；因此模型只带轻量元数据：`mime`、`dims`、`placeholder` 文本、`fingerprint`
  （对 base64+mime 的内容哈希，供 GPUI 缓存键用）。
- GPUI 真要解码时经共享 `result_images(tool)` 从 `tool.result`/`partial` **零拷贝借用**
  原始 base64（渲染回调里有 `&ToolExecution`）。
- 备选：模型只放占位行文本、GPUI 自己重新扫 result——重复解析且顺序容易对不上；
  保留 `images` 列表让占位行与图片块一一对应。

**D3 占位行追加在 body 末尾、`collapse_rows` 之前，并打 `SegRole::ImagePlaceholder`。**
- 顺序对齐 pi：文本之后、每张一行。参与折叠（与 pi 的回落文本进 `contentText`
  同一语义）。TUI 无需任何新渲染代码（body 行照常画）。
- 新角色 `SegRole::ImagePlaceholder` 是 GPUI 的过滤锚：GPUI 能渲染图片时把 body 里
  该角色行剔掉（避免"图 + 文本占位"双显）；单张解码失败时按 `model.images` 顺序在
  文本之后回退该张的 `placeholder` 文本行（与 TUI 逐字节一致）。
- 备选：占位行不标角色、GPUI 按"内容等于 `[Image:` 前缀"识别——脆，内容可能撞车。

**D4 GPUI 解码管线：`image` crate 直接依赖（`gpui-support` 下可选），走 gpui 同款 BGRA 转换。**
- `Cargo.toml`：`image = { version = "0.25", optional = true, default-features = false,
  features = ["png", "jpeg", "gif", "webp"] }`，`gpui-support = [..., "dep:image"]`；
  版本/特性与 gpui-pre 树内一致，`Cargo.lock` 不新增包。
- 解码：base64 → bytes → `image` 解码（按 mime 指定格式）→ EXIF 方向 →
  （超预算时）等比缩小 → RGBA→交换 R/B 成 BGRA → `image::Frame` →
  `RenderImage::new`。与 gpui 内建 `decode_static_image_from_decoder`
  （`gpui-pre/src/platform.rs:3371`）同款转换，避免颜色错位。
  另选路径是 `gpui::Image::from_bytes(format, bytes).to_image_data(...)`（自动做
  EXIF+BGRA），但超预算需要先自行解码缩放，两条路径混用反而多一次解码——统一走
  直接解码。
- 解码在渲染线程同步执行（与 pi 的同步 transcoder 一致）；命中缓存后零解码开销。

**D5 显示尺寸与栅格预算。**
- 元素宽 = `min(容器可用宽, 480px)`（容器宽取 `window.viewport_size()` 减消息区
  左右 padding，量化到 32px 桶避免逐像素重算）；`aspect_ratio = W/H`；小图不放大：
  `max_w` 取图片原始逻辑宽（`min(容器宽, 480, 原宽)`）。
- 栅格预算沿用 mermaid 常数（边长 4096 / 总像素 2M）：超限先按比例缩小解码尺寸再
  构建纹理；纹理与容器宽无关（容器宽只影响布局缩放），所以缓存键不需要宽度。
- 备选：缓存键含宽度（mermaid 那样）——但 mermaid 是矢量重栅格，位图只需布局缩放，
  按宽度切缓存会白吃内存。

**D6 缓存与回收：thread_local、内容指纹键、按 live 集合对账。**
- `thread_local`（`RenderImage` 非 Sync）+ `HashMap<u64, Result<Arc<RenderImage>, ()>>`
  （失败也缓存，避免坏图每帧重试）；另存 `rendered` / `fallbacks` 计数供测试观测
  （抄 mermaid 的测试探针口径）。
- 对账：遍历当前会话条目里所有工具块（`entries()` 的 `Block::ToolCall`，含
  `effective_result`）提取 `fingerprint` 集合，非 live 即裁剪；沿用 mermaid 的
  "指纹未变跳过对账"优化。
- 备选：按条目删事件逐个清——树上 fork/切会话/重载有太多失效路径，集合对账更稳。

**D7 回退粒度：单图失败只回退该图占位文本，不影响同卡其余内容。**
- `Fallback` 与 mermaid 同口径（不支持格式/解码失败/超限无法处理）→ 保留该块
  `placeholder` 文本行。已解码成功的同卡其它图片照常显示。

**D8 门控与范围。**
- 默认构建（列 A）：不编入 `gpui_agent` 与 `image`；TUI 只走 D1/D3 的占位逻辑。
- `gpui-support`（列 B）：GPUI 工具卡按 D4–D7 渲染。markdown 图片语法、user 消息
  附件不在范围。

## Risks / Trade-offs

- [主线程解码大图卡顿（几十~几百 ms）] → pi 归一化后工具图通常 ≤2000×2000；预算先缩小
  再建纹理；结果缓存后无逐帧开销。若实测体感卡，再把解码挪后台线程（接口不变，见
  Open Questions）。
- [每帧构建 `ToolCardModel` 的分配成本] → D2 只带元数据，不搬 base64；模型单测断言
  `images` 不含大字段。
- [BGRA/RGBA 通道错位导致颜色发蓝红] → 对照 gpui 自家解码实现交换通道，并配"已知纯色
  像素图解码后颜色"的纯函数单测。
- [GPUI 与 TUI 占位行数量/顺序不一致] → 二者同源 `model.images`；单测断言顺序与文本
  一致、`ImagePlaceholder` 行数 = 图片数。
- [工具结果一直流式更新导致重复解码] → partial 结果内容指纹变才解码；不变命中缓存。
