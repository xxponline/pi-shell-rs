# Tasks: add-image-placeholder-and-gpui-rendering

## 1. 共享图片纯逻辑（app 层）

- [x] 1.1 把 `app/clipboard.rs` 内的 `base64_decode` 抽到公共纯模块并让剪贴板复用
      （行为不变）；验证 = 既有剪贴板单测全绿 + 新模块单测（padding/空白/非法字符）。
- [x] 1.2 实现 `image_dimensions(bytes, mime) -> Option<(u32, u32)>`：PNG IHDR /
      JPEG SOF / GIF 逻辑屏描述符 / WebP VP8·VP8L·VP8X 头解析；验证 = 单测覆盖四格式
      成功 + 截断/坏头/未知 mime 返回 None，`cargo test` 全绿。
- [x] 1.3 实现 `result_images(result) -> Vec<ImageBlockRef>`（借用 mime/data + dims +
      `placeholder_text()` → `[Image: <mime> <W>x<H>]` / 尺寸缺失 `[Image: <mime>]`）
      与新增 `SegRole::ImagePlaceholder`；验证 = 单测覆盖 text+image 混合、多图顺序、
      partial 回退、尺寸缺失，列 A `cargo check` 通过。

## 2. ToolCardModel 与 TUI 占位

- [x] 2.1 `ToolCardModel` 增 `images: Vec<ImagePlaceholder>`（mime / dims /
      placeholder / fingerprint，**不含 base64**），`tool_card_model_ctx` 在 body 末尾
      （`collapse_rows` 之前）追加 `SegRole::ImagePlaceholder` 行；验证 = 单测覆盖任意
      工具生效、多图顺序、无 image 块时卡片与变更前一致、模型不含大字段。
- [x] 2.2 TUI 渲染走通（必要时 `app/view.rs` 薄适配），断言含 image 块的 `read` 卡片
      显示 `[Image: image/png 800x600]` 占位行并参与折叠；验证 = 渲染单测 +
      `cargo test`（列 A）全绿。
- [x] 2.3 连续多图占位/折叠/展开的 TUI 单测；验证 = `cargo test` 相关单测全绿。
- [x] 2.4 `Docs/tui-usage.md` 差异清单补"工具卡图片块显示 `[Image: …]` 占位行（pi 在
      有图形能力终端内联渲染）"，`Docs/roadmap.md` 挂账第 ③ 条同步为"GPUI 侧已渲染、
      TUI 只占位"；验证 = 文档 diff 检查。

## 3. GPUI 图片解码与缓存（gpui-support）

- [x] 3.1 `Cargo.toml` 增加 `image = { version = "0.25", optional = true,
      default-features = false, features = ["png", "jpeg", "gif", "webp"] }`，
      `gpui-support` 加 `dep:image`；验证 = 列 A `cargo check` 绿且默认构建依赖树不含
      `image`，列 B `cargo check --features gpui-support` 绿且 `Cargo.lock` 无新增 package。
- [x] 3.2 实现图片解码/缩放纯函数：`decode_tool_image(bytes, mime) ->
      Result<Arc<RenderImage>, Fallback>`（按 mime 解码 → EXIF 方向 → 超预算等比缩小 →
      RGBA→BGRA 通道交换 → `image::Frame` → `RenderImage::new`）与预算缩放系数函数；
      验证 = `cargo test --features gpui-support` 单测覆盖 png 成功、坏数据回退、
      4096/2M 超限缩小、纯色图通道正确。
- [x] 3.3 实现 `thread_local` 图片缓存：键 = 内容指纹、失败也缓存；`prune` 按 live 集合
      对账裁剪且指纹未变跳过；验证 = 单测覆盖多帧只解码一次、坏图只失败一次、条目删除/
      切会话后裁剪、prune 幂等（`cargo test --features gpui-support`）。

## 4. GPUI 工具卡渲染接线

- [x] 4.1 工具卡渲染：过滤 body 中 `SegRole::ImagePlaceholder` 行，文本之后按
      `model.images` 顺序输出图片元素（`max_w` = `min(容器宽, 480px, 原宽)`、
      `aspect_ratio`、`img`），单张失败回退该张 `placeholder` 文本行；验证 =
      `cargo test --features gpui-support` 集成测试覆盖出图元素/宽度约束/坏图回退/多图顺序。
- [x] 4.2 渲染路径接入缓存对账（`prune` 挂到现有每帧/条目变化路径）；验证 =
      切会话/条目删除既有测试 + 新单测断言缓存释放。
- [x] 4.3 新增代码补齐中文 `///` 注释（功能/输入/输出三要素），双列 clippy 零告警；
      验证 = `cargo clippy --all-targets` 与
      `cargo clippy --all-targets --features gpui-support` 零告警。
- [x] 4.4 `Docs/gpui-window-bench.md` 记录手工验证入口（`read` 一张 png 的工具卡在窗口
      中出图），验证 = 独立窗口手工确认并记录结果。

## 5. 集成验收

- [x] 5.1 双列全绿（`cargo check && cargo test && cargo clippy --all-targets` 与
      `--features gpui-support` 对应三条）且
      `openspec validate add-image-placeholder-and-gpui-rendering --strict` 通过；
      验证 = 命令输出全绿。

## Workflow follow-up

- 归档：`openspec archive add-image-placeholder-and-gpui-rendering`（同步 delta 到
  `openspec/specs/tui-app/spec.md` 与 `openspec/specs/gpui-agent-terminal/spec.md`）。
- 本变更归档后，变更 `add-image-attachments-and-preview` 的 GPUI 缩略图/预览覆盖层
  才具备可复用的图片解码与缓存设施。
