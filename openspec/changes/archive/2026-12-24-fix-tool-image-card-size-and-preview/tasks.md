# Tasks

## 1. 共享尺寸纯函数

- [x] 1.1 在 `src/app/image.rs` 新增 `TOOL_IMAGE_MAX_WIDTH`（480）、`TOOL_IMAGE_MAX_HEIGHT`（100）常量与 `tool_image_display_size(img_w, img_h, avail_w)`（`scale = min(1, min(avail_w,480)/w, 100/h)`，非法尺寸回退 1×1）；把 `gpui_agent/image.rs` 的同名宽上限常量改为引用共享常量。验证：`cargo test --lib image::` 通过、`cargo check` 无未用告警
- [x] 1.2 为 `tool_image_display_size` 补单测：1000×500 → 200×100、100×50 → 100×50（不放大）、800×1200 → ≈66.7×100、4000×1000 在 `avail_w=200` 下 → 200×50、非法尺寸回退。验证：`cargo test --lib image::` 全绿

## 2. 工具卡图片显式尺寸（修高度）

- [x] 2.1 在 `src/gpui_agent/terminal.rs` 的 `render()` 由 `viewport.width - 56` 算 `avail_w` 并经 `EntryCtx` 新字段传入工具卡；`tool_card_images` 改用 `tool_image_display_size` 并同时 `.w(px(w)).h(px(h))`（删除 `w_full`/`max_w`/`aspect_ratio`）；给 images col 加稳定元素 id + `test_support()` 供布局观测。验证：`cargo check --features gpui-support`
- [x] 2.2 更新/新增无头测试：1000×500 图在 800 窗口下图片元素为 200×100；images col 高度等于图片高度（无多余空白，作废原先只断言子元素比例的隐式前提）；窄窗口下宽受 `avail_w` 约束；多图顺序与坏图单张回退仍成立。验证：`cargo test --features gpui-support --lib tool_card_image` 全绿
- [x] 2.3 同步 `Docs/gpui-window-bench.md` 4.5：显示约束改为宽 ≤ `min(容器宽, 480px)`、高 ≤ 100px、等比不放大，并记卡片高度无空白的观察点。验证：文档步骤与测试数值一致

## 3. 统一预览状态与工具卡图片点击预览

- [x] 3.1 把 `attachment_preview: Option<u64>` 改为 `preview: Option<PreviewTarget>`（`Attachment(u64)` / `ToolImage(u64)` 指纹），统一 Esc 拦截、关闭与覆盖层渲染入口；覆盖层与图像元素 id 统一为 `image-preview` / `image-preview-image`（同步既有附件预览测试引用）。验证：`cargo test --features gpui-support --lib attachment` 全绿
- [x] 3.2 工具卡图片元素加 `cursor_pointer` + `on_click`：`stop_propagation`（不切卡展开）、`TextSelection::has_selection` 为真时不打开预览、只存指纹不拷 base64；预览覆盖层复用 `preview_display_size` 与 `TOOL_IMAGE_RENDER` 缓存纹理（缓存缺失/失败出通用占位文本）；`ensure_preview_valid` 扩展 `ToolImage`（指纹不在 live 集合则自动关闭）。验证：`cargo test --features gpui-support --lib` 编译通过
- [x] 3.3 新增无头测试：点 `tool-img-*` 打开预览且卡片展开态不变；预览图 ≤ 窗口 90% 等比居中；预览打开时键入/点击下层被吞；点遮罩与 Esc 关闭；移除条目/切会话后自动关闭；全流程解码计数仍为 1。验证：`cargo test --features gpui-support --lib tool_image_preview` 全绿
- [x] 3.4 同步 `Docs/gpui-window-bench.md`：4.5 增补「点图片打开大图预览、点任意处/Esc 关闭、点图不切卡」步骤；§5 用途冻结记录本次操作者确认的例外（高度缺陷修复 + 图片点击预览）。验证：文档描述与实现/测试一致

## 4. 双矩阵与规格校验

- [x] 4.1 列 A：`cargo check && cargo test && cargo clippy --all-targets` 全绿、零告警；列 B：`cargo test --features gpui-support` 与 `cargo clippy --all-targets --features gpui-support` 全绿、零告警。验证：命令输出与失败集合相对基线零新增
- [x] 4.2 `openspec validate fix-tool-image-card-size-and-preview --strict` 通过。验证：命令退出码 0

## Workflow follow-up

- 实现完成并经项目评审后，按 `/opsx-archive` 归档并同步 `gpui-agent-terminal` 主规格。
- 归档后核对主规格「工具结果图片渲染为图像」与新增「工具卡图片点击预览覆盖层」内容无误。
