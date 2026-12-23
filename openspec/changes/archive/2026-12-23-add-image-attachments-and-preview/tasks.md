# Tasks: add-image-attachments-and-preview

## 1. 附件状态与提交链路（共享层）

- [x] 1.1 新增 `Attachment` 模型（`id` / `mime` / `bytes` / 宽高）、
      `DEFAULT_ATTACHMENTS_MAX = 4`、`clamp_attachments_max`（1..=16）与 `App` 字段
      （`attachments`、`attachment_seq`、`attachments_max`、`set_attachments_max`
      下调不裁剪）；验证 = 单测覆盖 id 不复用、显示序号删除后重排连续、clamp 边界、
      下调上限保留已有附件。
- [x] 1.2 重写 ctrl+v：`read_image()` 命中 → 上限检查（超限黄条且不改状态）→ 推入
      附件（mime 由 ext 映射）；删除临时文件写盘与插路径分支；文本/空剪贴板回退不变；
      更新既有 `paste_chain_image_text_and_empty`（不再产生临时文件、断言附件表）；
      验证 = `cargo test` 相关单测全绿。
- [x] 1.3 提交链路：`build_command_payload` 增 `images` 数组（base64 + mimeType，
      顺序 = 附件条）、`can_submit` 放宽为「文本非空或附件非空」、`submit_as` 提交后
      清空附件且历史只推文本、空文本 + 图片可提交；验证 = 单测断言 `prompt` /
      `steer`（带 `streamingBehavior`）/ `follow_up` payload 与历史/清空行为。
- [x] 1.4 连带语义：`compact_queue` 改为带附件的队列项（队列行文本后 `[+N img]`、
      补发 payload 带 images）；斜杠命令与 `!` bash 丢弃附件；`alt+up`/流式 esc 取回
      只回填文本；空 text 块 + image 块的 `extract_user_text` 不产生多余换行；
      验证 = 单测覆盖以上四条。

## 2. TUI 附件条与交互

- [x] 2.1 `app/view.rs` 布局新增附件条 chunk（queue/widget 之后、editor 之前，无附件
      高度 0）与渲染：每张 `[i] <ext> <WxH|-> <size> ✕`、最多 2 行、超出 `… N more`；
      验证 = 渲染单测覆盖有/无附件、多附件折叠、输入框完整可见。
- [x] 2.2 附件条 2D 命中：渲染期按 `unicode-width` 回写 `StripHit { x0, x1, y, id }`
      到 App；`handle_pointer_down` 顺序调整（浮层遮挡 → 附件条命中 → 滚动条 → 聊天
      区 → 选区）：点 `✕` 删除对应张（剩余序号重排）、点条目其它位置消费掉不进入
      选区；验证 = 单测覆盖命中删除、点本体无操作、不误触选区。
- [x] 2.3 键盘删除：TUI `Edit` 分支前置换——空编辑器 + Backspace 删最后一张附件
      （非空时正常删字符）、`ctrl+c` 清空输入连带清全部附件；验证 = 单测覆盖两者与
      非空退格不动附件。
- [x] 2.4 `Docs/tui-usage.md` 键位表与差异清单更新：ctrl+v 图片→附件（不再插路径）、
      附件条与 `✕`/空输入 Backspace/`ctrl+c` 语义、上限默认 4 不可配于 settings、
      队列取回仅文本的限制；验证 = 文档 diff 检查。

## 3. 嵌入方配置（embedder-contract）

- [x] 3.1 `EmbedConfig.attachments_max: Option<usize>`（`None` = 默认）；
      `EmbeddedApp::set_attachments_max(&self, n)` 经新增 `UiEvent::AttachmentsMax`
      入队应用；`GPUIAgentTerminal::set_attachments_max(&mut self, n)` 直接改共享
      App 并 `notify`；全部经 `clamp_attachments_max` 夹取；验证 = 单测覆盖默认、
      Some 启动生效、运行时生效、0/100 夹取为 1/16、下调不裁剪。
- [x] 3.2 `Docs/embedding-usage.md` 记入受支持嵌入用法（启动配置 + 运行时 setter +
      夹取范围 + 不落盘）；验证 = 文档 diff + 既有 embed 集成测试全绿。

## 4. GPUI 粘贴、缩略图条与预览覆盖层

- [x] 4.1 GPUI 粘贴链：`route_keystroke_inner` 增 `ctrl+v → ToApp`，平台 `Paste`
      动作同样汇入共享粘贴链；文本粘贴回退不回归；验证 =
      `cargo test --features gpui-support` 覆盖「剪贴板图片 → 出现缩略图、不插入
      文本」与既有文本粘贴测试全绿。
- [x] 4.2 GPUI 缩略图条渲染：输入区上方条（无附件不占空间）、单项高 48px 按宽高比
      定宽（受可用宽约束）、右上角 `✕`（`on_click` 删除且不触发预览）、坏图文字
      占位、解码复用前置变更管线与按内容指纹缓存并随附件集合回收；验证 =
      `cargo test --features gpui-support` 测试覆盖缩略图存在/比例/删除不触发预览/
      坏图回退/缓存复用。
- [x] 4.3 GPUI 预览覆盖层：组件本地 `attachment_preview: Option<u64>`、全窗口遮罩 +
      居中 90% 等比缩放显示原图、点击任意处或 Esc 关闭、打开时吞掉全部键鼠（先于
      共享 overlay/补全）、附件删除/清空/提交时自动关闭、解码失败显示文字信息；
      验证 = `cargo test --features gpui-support` 测试覆盖开/关/吞交互/自动关闭。
- [x] 4.4 GPUI 空输入 Backspace 拦截：空 Textarea + 有附件时删最后一张并
      `stop_propagation`；非空时照常交内建编辑器；验证 = gpui 测试。
- [x] 4.5 新增代码补齐中文 `///` 注释（功能/输入/输出三要素），双列 clippy 零告警；
      验证 = `cargo clippy --all-targets` 与
      `cargo clippy --all-targets --features gpui-support` 零告警。

## 5. 集成验收

- [x] 5.1 双列全绿（列 A：`cargo check && cargo test && cargo clippy --all-targets`；
      列 B：`cargo test --features gpui-support` +
      `cargo clippy --all-targets --features gpui-support`）且
      `openspec validate add-image-attachments-and-preview --strict` 通过；
      验证 = 命令输出全绿。
- [x] 5.2 独立 GPUI 窗口手工验证：粘贴图片 → 缩略图 → 点 `✕` 删除 → 点缩略图开
      覆盖层 → 再点/Esc 关闭 → 提交后气泡占位与 payload 正确；验证 = 窗口手工确认
      并记录到 `Docs/gpui-window-bench.md`。

## Workflow follow-up

- 归档：`openspec archive add-image-attachments-and-preview`（同步 delta 到
  `openspec/specs/tui-app/spec.md`、`gpui-agent-terminal/spec.md`、
  `embedder-contract/spec.md`）。
- 前置依赖：`add-image-placeholder-and-gpui-rendering` 须先归档（图片尺寸解析与
  GPUI 解码/缓存管线）。
