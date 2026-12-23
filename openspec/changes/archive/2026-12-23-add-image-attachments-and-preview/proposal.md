# Proposal: add-image-attachments-and-preview

## Why

现在 `ctrl+v` 粘到图片只写临时文件并插入路径（与 pi 一致），模型要自己决定去 `read`
这个文件——多一步且不保证；RPC 的 `prompt` / `steer` / `follow_up` 本身就支持
`images?: ImageContent[]`，且 pi 核心的 `_normalizePromptImages` 会自动缩放/转 PNG。
把图片作为真附件直接随消息发出去，就要解决临时附件的**展示（preview）与删除（del）**
问题；同时本项目作为被嵌入依赖时，附件上限要能被宿主配置。

## What Changes

- `ctrl+v` 读到图片改为**直接附件**：加入 App 附件表（`id` / `mime` / `bytes` /
  宽高），不再写临时文件、不再插路径文本；无图片时的文本粘贴与空剪贴板回退不变。
- 附件条（strip）位于输入框上方（queue / widget 之后），双前端同源模型：
  - TUI：文字摘要 `[1] png 800x600 124KB ✕`（超宽折叠 `… N more`）；点 `✕` 删除
    该张（2D 命中：x 区间 + 屏行 + id）；点条目本体无操作；空输入按 Backspace
    删除最后一张；`ctrl+c` 清空输入连带清空附件。
  - GPUI：缩略图条 + `✕` 角标（点击删除）；点击缩略图打开预览覆盖层，再点任意处
    （或 Esc）关闭；附件被删/清空时自动关闭。
- 提交：`prompt` / `steer` / `follow_up` payload 携带
  `images: [{type:"image", data:<base64>, mimeType}]`；`can_submit` 放宽为「文本
  非空 **或** 有有效附件」；提交后清空附件。
- 连带语义：compact 期间本地排队项带附件（队列行显示 `[+N img]`）；斜杠命令 /
  `!` bash 执行时清空输入连带丢弃附件；`↑` 历史只存文本；`alt+up` / 流式 `esc`
  取回仅文本（pi `clear_queue` 只回文本的限制，文档注明）。
- 上限：代码写死默认 `DEFAULT_ATTACHMENTS_MAX = 4`，超限拒绝 `ctrl+v` 并黄条提示；
  不写 `settings.json`、不加 `/settings` 行；嵌入方经
  `EmbedConfig.attachments_max: Option<usize>` 与运行时 setter 覆盖（夹取 1..=16）。
- 无 **BREAKING**。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `tui-app`：剪贴板粘贴（图片→附件）、附件条渲染与鼠标 `✕` 命中、空输入 Backspace
  删最后一张、提交 payload 携带 `images` 与 `can_submit` 放宽、清空/排队连带语义、
  上限拒绝提示。
- `gpui-agent-terminal`：附件缩略图条、点 `✕` 删除、点击缩略图预览覆盖层（再点或
  Esc 关闭）与附件清空自动关闭。
- `embedder-contract`：附件上限的硬编码默认与嵌入方配置覆盖（启动配置 + 运行时
  setter，夹取范围写进受支持嵌入用法）。

## Impact

- **前置**：GPUI 缩略图与预览覆盖层复用变更
  `add-image-placeholder-and-gpui-rendering` 引入的图片解码管线（`image` crate →
  `RenderImage`）与图片尺寸解析；建议先归档该变更再实施本变更。
- **代码**：`app/mod.rs`（附件状态、提交 payload、`can_submit`、`ctrl+c`、
  `compact_queue`、strip 命中）、`app/view.rs`（strip 布局/渲染/2D 命中回写）、
  `app/clipboard.rs`（返回字节即可）、`app/embed.rs`（`EmbedConfig.attachments_max`
  + setter）、`gpui_agent/terminal.rs`（缩略图条 / 预览覆盖层 / 键鼠拦截）。
- **依赖**：无新增第三方 crate。
- **文档**：`Docs/tui-usage.md` 键位表与差异清单、`Docs/embedding-usage.md`
  （配置公开项）、`Docs/roadmap.md`。
- **流程**：`openspec validate add-image-attachments-and-preview --strict`；提交前
  双列全绿（列 A 默认构建 + 列 B `--features gpui-support`）。
