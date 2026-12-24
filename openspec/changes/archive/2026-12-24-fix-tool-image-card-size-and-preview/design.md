# Design

## Context

见 `proposal.md` 的 Why 与 `specs/gpui-agent-terminal/spec.md` 的要求。

现状与实测（无头测试探针，800×600 窗口、1000×500 png）：

```
tool-card (760×406)
├─ head row                 26px
└─ images col (flex_col)   372px   ← 多出的 132px 空白
   └─ tool-img div         480×240  ← 图像元素自身尺寸正确
```

`tool_card_images` 目前用 `div().w_full().max_w(px(480)).aspect_ratio(w/h)` 推高度：
子元素被 `max_w` 夹到 480×240，但父 `flex_col` 的高度按未夹取的 `w_full`（容器内容
宽 744）/ aspect_ratio = 372 计算，于是卡片在图像下方预留空白（744/480 ≈ 1.55 倍）。

现有可复用设施：
- 附件预览覆盖层（`attachment_preview_layer` + `preview_display_size`：窗口 90% 等比居中、
  半透明遮罩、点击任意处/Esc 关闭、`occlude()` 吞交互）与 Esc 拦截分支。
- 工具图片纹理缓存 `TOOL_IMAGE_RENDER`（指纹 → `Arc<RenderImage>`，含失败缓存与按 live
  集合对账的 `prune_tool_image_cache`）。
- `app/image.rs` 共享纯逻辑（`result_images` / `image_dimensions` 等，无 TTY 依赖）。

## Goals / Non-Goals

**Goals:**
- 显示尺寸一次算清、显式落到元素宽高上，彻底消除容器高度与图像高度不一致。
- 尺寸规则（宽 ≤ min(容器宽, 480px)、高 ≤ 100px、等比、小图不放大）抽成默认构建
  也可单测的纯函数。
- 工具卡图片点击预览复用附件预览的交互与遮罩形态，附件与工具图片共用一份预览状态。

**Non-Goals:**
- 不修 mermaid 块的同类 `w_full + max_w + aspect_ratio` 隐患（另行挂账）。
- 不改附件缩略图/预览的尺寸规则（缩略图仍 48px 高、预览仍 90% 窗口）。
- 不做图片缩放/平移/旋转等预览内交互；不改 TUI。
- 不新增依赖、不改栅格预算常数。

## Decisions

**D1 用显式宽高替代 `aspect_ratio` 推高度。**
`tool_card_images` 改为先算 `(w, h)` 再 `.w(px(w)).h(px(h))`（子元素 `img(render).size_full()`
不变）。不复用 `aspect_ratio` 是因为布局引擎在「百分比宽 + max_w + aspect_ratio」组合下
父容器测量与子元素最终尺寸不一致（即本 bug 根因）；显式宽高让父子双方用同一组数值，且
高度上限天然可表达。
备选：保留 `aspect_ratio` 但在外层显式给高度——仍是两套数值来源，窗口 resize/容器宽变化
时易再漂移；弃。

**D2 尺寸纯函数放 `app/image.rs`（默认构建可测）。**
- 常量：`TOOL_IMAGE_MAX_WIDTH = 480.0`、`TOOL_IMAGE_MAX_HEIGHT = 100.0`（逻辑 px；
  从 `gpui_agent/image.rs` 迁到共享模块，GPUI 侧引用同一常量）。
- `tool_image_display_size(img_w, img_h, avail_w) -> (f32, f32)`：
  `max_w = min(avail_w, 480)`，`scale = min(1, max_w/img_w, 100/img_h)`，输出
  `(img_w*scale, img_h*scale)`（均至少 1px；宽高 ≤ 0 时回退 `(1, 1)`）。小图不放大由
  `min(1, …)` 保证。例：1000×500 → 200×100；100×50 → 100×50；800×1200 → ≈66.7×100。
- 可用宽 `avail_w`：卡片内容宽 = 视口宽 − 56px（探针实测 800 窗口下卡片内容区 744px，
  即左右各 28px：消息区留白 + 卡片内边距）。在 `render()` 由 `window.viewport_size()`
  算出，经 `EntryCtx` 新增字段 `avail_w` 传入工具卡。
备选：把函数放 `gpui_agent/terminal.rs`——则默认构建无法单测、且与项目「纯逻辑下沉
`app`」约定相悖；弃。

**D3 预览状态统一为 `PreviewTarget` 枚举。**
`Attachment(u64)`（附件 id）/ `ToolImage(u64)`（工具结果图片内容指纹）；组件字段由
`attachment_preview: Option<u64>` 改为 `preview: Option<PreviewTarget>`。Esc 拦截、
覆盖层渲染、点击关闭、`ensure_preview_valid` 各只保留一处分支；同一时刻至多一个覆盖
层。统一后的覆盖层元素 id 用 `image-preview` / `image-preview-image`，既有附件预览
测试引用同步更新。
备选：并列两个 `Option<u64>` 字段——改动更小，但 Esc/遮罩/失效校验都要各写两遍且可能
同时打开两个覆盖层；弃。

**D4 工具图片预览取纹理只查缓存，不复制 base64。**
点击时只存内容指纹（不拷 base64，延续原 design D2 约束）；渲染覆盖层时从
`TOOL_IMAGE_RENDER.images` 取同指纹的 `Arc<RenderImage>`（与卡片共用同一份纹理，无反
复解码），尺寸复用附件预览的 `preview_display_size`（≤ 窗口 90% 等比、不放大）。缓存
未命中或解码失败时画通用文字占位 + 关闭提示，不 panic。失效判定：渲染期
`prune_tool_image_cache` → `ensure_preview_valid` 的既有顺序不变，后者检查该指纹仍在
缓存对账后的 live 集合中，不在则自动关闭（与附件删除/清空自动关闭同型）。

**D5 点击回路与卡片折叠互不干扰。**
图片元素加 `.cursor_pointer()` 与 `.on_click`：`cx.stop_propagation()` 吞掉冒泡（不触
发工具卡整卡点击的展开/收起）；与卡片点击同一门控——`TextSelection::has_selection`
为真（拖选收尾的 MouseUp）时不打开预览。仅成功解码出图像的元素挂点击；坏图回退的文
字占位行不可点。

**D6 文档同步。**
`Docs/gpui-window-bench.md` 4.5 更新手工验证步骤（宽/高上限与点击预览、关闭方式）；
§5「用途冻结」记录本次为操作者直接要求的例外（修高度缺陷 + 图片点击预览）。

## Risks / Trade-offs

- [100px 高度上限让细长图很小、细节靠预览] → 符合操作者确认的默认；预览覆盖层提供
  窗口 90% 大图。
- [mermaid 块存在同型 `aspect_ratio + max_w` 隐患] → 本变更不动它，在设计中记录，
  后续需要时单独处理。
- [统一预览状态的字段/元素 id 重命名触达既有附件预览测试] → 同批更新测试，行为断言
  不变（双矩阵全绿为验收）。
- [`ensure_preview_valid` 的 live 集合来自上一帧对账] → 调用点紧邻
  `prune_tool_image_cache` 之后（顺序已在代码中固定），并在切会话/清空/条目变更后的
  渲染帧触发校验；测试覆盖条目移除自动关闭。
- [窗口宽度变化后 `avail_w` 变化] → 每帧渲染重算尺寸并显式设宽高，无需缓存；无头测试
  用窄窗口覆盖可用宽约束。

## Migration Plan

单仓内部变更，无数据/接口迁移。验收：双矩阵（列 A：`cargo check` + `cargo test` +
`cargo clippy --all-targets`；列 B：`cargo test --features gpui-support` +
`cargo clippy --all-targets --features gpui-support`）全绿；`openspec validate <change>
--strict` 通过；按 `Docs/gpui-window-bench.md` 4.5 手工窗口确认。
