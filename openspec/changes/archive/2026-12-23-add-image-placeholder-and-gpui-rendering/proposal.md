# Proposal: add-image-placeholder-and-gpui-rendering

## Why

工具结果里的 image 内容块在本仓两条渲染路径上都被静默吞掉：TUI 的 `result_text()`
只拼 text 块，连占位都没有——模型用 `read` 读一张图时卡片正文近乎空白；GPUI 窗口
同样不显示。pi 在没有图形能力的终端会回落 `[Image: image/png 800x600]`，在有
kitty/iTerm2 的终端直接内联渲染；本仓按既定方向：**TUI 不渲染图、必须给占位**，
**GPUI 渲染真实图片**（它已有 mermaid 的 SVG→RenderImage 栅格化与缓存回收基础设施）。

## What Changes

- 共享层新增工具结果 image 块提取（`effective_result` 的 `content[]`：终态 result
  优先、运行中回落 partial）与图片头尺寸解析（PNG IHDR / JPEG SOF / GIF / WebP
  VP8·VP8L·VP8X，纯函数、无 TTY 可单测），并生成 pi 同格式占位文本
  `[Image: <mime> <W>x<H>]`（尺寸解析不出时省略尺寸）。
- `ToolCardModel` 新增 `images` 字段；工具卡 body 末尾追加占位行（新
  `SegRole::ImagePlaceholder`，随正文参与折叠）。
- TUI：工具卡显示占位行（`read` 读图、扩展/MCP 产图等任意工具统一覆盖）。
- GPUI：工具卡在文本之后绘制真实图片（`image` crate 解码 → `RenderImage` →
  `img()`）；宽度上限 `min(容器宽, 480px)` 等比缩放并套用 mermaid 同款 4096px /
  2M 像素预算；按内容指纹缓存并随 live 集合对账裁剪；解码失败回退占位行。
- 范围外：TUI 的 kitty/iTerm2 图形协议渲染（`Docs/roadmap.md` 第三档仍挂账）；
  markdown `![](...)` 渲染不变；user 消息图片附件由另一个变更
  `add-image-attachments-and-preview` 承担。
- 无 **BREAKING**：共享层只加法演进，既有测试保持全绿。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `tui-app`：工具卡渲染新增需求——结果 image 块 MUST 以 `[Image: mime WxH]` 占位行
  呈现（参与折叠、任意工具一致、无尺寸不 panic）。
- `gpui-agent-terminal`：工具卡渲染新增需求——结果 image 块 MUST 渲染为真实图片
  （宽度适配、等比、像素预算、解码失败回退占位、缓存与回收、特性门控）。

## Impact

- **依赖**：`gpui-support` 下新增直接可选依赖 `image`（已在 gpui-pre 依赖树、png /
  jpeg / webp / gif 特性已开，Cargo.lock 不新增包）；默认构建零新依赖。
- **代码**：共享层图片块提取与尺寸解析（纯逻辑模块 + 单测）、`app/tools.rs`
  （`ToolCardModel.images`、占位行、`SegRole::ImagePlaceholder`）、
  `gpui_agent/terminal.rs`（工具卡图片渲染、解码缓存与对账裁剪）、必要时
  `app/view.rs` 薄适配。
- **文档**：`Docs/tui-usage.md` 差异清单（TUI 占位 vs pi 内联图）、
  `Docs/roadmap.md` 挂账项第 ③ 条状态。
- **流程**：`openspec validate add-image-placeholder-and-gpui-rendering --strict`；
  提交前双列全绿（列 A 默认构建 + 列 B `--features gpui-support`）。
