# Design: add-gpui-mermaid-rendering

## Context

- gpui 消息区助手文本走 `TextView::markdown`（gpui-kit 内建），当前 ```` ```mermaid ```` 围栏
  被当成普通代码块显示源码；gpui-kit 暴露 `markdown_block_parser` / `markdown_block_renderer`
  扩展钩子，可在 mdast 解析期拦下指定围栏并自绘（`MarkdownNode` 的 text/markdown 双表示
  支持选区回源码）。
- pi 原生 TUI 的做法是渲染前文本变换（`lovely-mermaid` 出 Unicode 字符画），仅作语义参照；
  本 change 范围只有 gpui（roadmap 第三档按需解锁一项）。
- 选型 spike 已完成：字符画库 6 个横评（`/tmp/mermaid-spike`，`spike-out3.txt` 有全部输出）；
  `merman` 0.12.5 出 SVG 验证通过（`/tmp/merman-spike`：flowchart 35KB / 冷 27ms / 热 2.5ms，
  精简配方新增 71 包，flowchart-v2 硬性要求 `layout-elk` 能力，ELK 为纯 Rust 移植）。
- 约束：`gpui-support` 默认关闭（D4 门控，关时零依赖零行为）；共享层只加法演进；纯逻辑
  抽无 TTY 函数配单测；提交前双列全绿。

## Goals / Non-Goals

**Goals:**

- gpui 窗口里 mermaid 围栏出**矢量图**，能看懂图、宽度自适应、画不了回退原文。
- 源码保真（选区/copy 仍是围栏源码）、流式不重复渲染、主题切换不漏旧色。
- 特性关闭时编译面与行为零变化。

**Non-Goals:**

- 终端 TUI（ratatui 路径）与 embed 管线的 mermaid（保持源码代码块）。
- 与 pi 字符画的逐像素/逐字形一致；不复刻 pi 的 `markdown.mermaid` 设置项。
- DrawList 自绘渲染器（本 change 不做，见 D1 决策门）。

## Decisions

**D1 渲染路线：SVG 字符串 → gpui `SvgRenderer::render_single_frame` 栅格化 → `img()`，设一道验收决策门。**
备选：(B) merman `render_draw_list` + 自写 GPUI 画家——最锐、无 SVG 中间层，但要实现
图元重放，工作量大；(C) 字符画库（vt-mermaid / mermaid-text）——与 pi TUI 观感一致、
依赖个位数，但不是"图"。**决策：先走 A**，因为它复用 gpui 内建 resvg/usvg 与系统字体库、
代码量最小。
**【实施期修正 D1-a】不能用 gpui 的 `svg()` 元素**：该元素把 SVG 渲成**单色 alpha 蒙版**再按
`text_color` 着色（`Window::paint_svg` → `SvgRenderer::render_alpha_mask`），mermaid 图的
填色/描边/文字全部并成不透明一色，标签直接消失。改用 `cx.svg_renderer()
.render_single_frame(bytes, scale)` 得**全彩** `Arc<RenderImage>` + `img(image)` 元素；
缩放系数 = 可用宽 × dpi / 视框宽（gpui 再乘 2 倍平滑系数），缓存后无逐帧开销。**决策门（tasks 1.1）结论：A 通过，但必须改用 `SvgPipeline::resvg_safe()`。**
实测（usvg 0.46 + resvg 0.46，与 gpui-pre 0.3.11 同版本，离屏栅格化落 PNG 人工看图）：

- **Parity（默认）管线出图不可用**：usvg 直接丢弃 `<foreignObject>`，flowchart / class /
  state 三种图的**全部文字标签消失**，只剩空框（对照图
  `/tmp/mermaid-spike-out/flow-parity.png`）。
- **ResvgSafe 管线出图可读**：`with_pipeline(SvgPipeline::resvg_safe())` 后 SVG 内
  `foreignObject=false`、`keyframes=false`，标签以 `<text>` 叠出；flowchart(822x187) /
  sequence(450x376) / gantt(800x148) / class(135x311) / state(152x299) 五图标签齐全
  （`/tmp/mermaid-spike-out/*-resvgsafe.png`）。
- 其余 usvg 告警无害（`transform="none"` 解析失败、`:not/:first-of-type/:nth-of-type` 与
  `@keyframes` 选择器跳过、7 条空 width 的 rect 跳过），出图内容不受影响。
- 剩余 `filter=`（sequence 的 drop-shadow）与 `marker-` 箭头均正常：箭头在，滤镜降级而已。
- 根节点仍是 `width="100%"` + `viewBox` + `style="max-width:…"`，D5 假设成立。
- 代价：resvg-safe 收尾让 render 变慢（flowchart 16ms→30ms，class 4ms→30ms，state 4ms→37ms），
  仍在一次性缓存（D6）可接受范围；栅格化由 gpui 另计。

**回落条件不变**：若后续图种在 ResvgSafe 下仍出白图/丢标签，则该图回退原文代码块（D8 回退），
整体不回落 C；C 保留给"若 A 路线在实机窗口被否"的情形。

**D2 库选型：`merman` 0.12.5，精简 feature 配方。**
理由：Zed 已用作 Rust mermaid 后端（同为 GPUI 生态）、活跃度与下载量最高（324k）、
34 个图族、mermaid 12.4.1 语法对齐、自带 `SvgPipeline` 的 resvg-safe 收尾与 `svg`/`ascii`
双输出（后续 ratatui 若要解锁可复用同一依赖）。备选 mermaid-text（114k、成熟但 class 图
有断框 bug、无矢量）与 vt-mermaid（画质最好、仅 3 个依赖、但 3 周大）——都作为 D1 回落 C
的候选。**配方**：`default-features = false` + `svg` + 常用图族（flowchart/sequence/state/
class/er/gantt/pie/mindmap…）+ `layout-elk` + `layout-shoal`；**不取** `all-diagrams` 默认全开。
**钉版本 `=0.12.5`**（与 gpui-kit `=0.9.0` 同策略，merman 处于 0.x 高频迭代期）。
**出图调用固定带 ResvgSafe 管线**（D1 结论）：
`renderer.render_svg_with(src, renderer.default_svg_request().with_pipeline(SvgPipeline::resvg_safe()), OperationControl::new())`；
`SvgPipeline` 从 `merman::svg` 导入。

**D3 接线位置：gpui-kit 扩展钩子，而非 pi 式文本前置变换。**
`markdown_block_parser` 在 mdast 期拦 `lang == mermaid` 的顶层 Code → `MarkdownNode::new`
（text/markdown 都填源码），`markdown_block_renderer("mermaid", …)` 出图。理由：源码保真
（spec「选区与复制保真」）、不污染 TextView 文本模型、渲染期能拿到容器宽度；文本变换则要
在每帧重算宽度且 copy 拿到的是图。备选的"共享纯函数放 app 给两渲染器用"本次不做（范围只有
gpui），但渲染纯函数仍写在 `src/gpui_agent/mermaid.rs`，接口保持无 gpui 类型依赖，便于
日后上移到 `app/`。

**D4 依赖门控：`merman` 作为 `gpui-support` 下的 optional 依赖。**
`Cargo.toml` 中 `merman = { …, optional = true, default-features = false, features = [...] }`，
`gpui-support = [..., "dep:merman"]`；列 A 编译不触碰 merman，`rg mermaid src/` 在非 gpui
路径零命中由单测守住（spec「特性门控与范围边界」）。

**D5 尺寸与溢出：按容器宽定尺寸，viewBox 缩放，不截断。**
SVG 出参为 `width="100%"` + `viewBox`，元素用 `w_full()` + `aspect_ratio(viewBox 宽/高)`，
高度由容器宽推得（不需在渲染期知道宽度）；过宽时整体缩放（矢量无损），MUST NOT 截断。
可用宽度只用于两件事：可读性阈值（`MIN_READABLE_SCALE`）与栅格像素量，取
`window.viewport_size().width - MERMAID_H_PADDING(48)` 估算（消息区左右各 8px 内边距 +
markdown 块留白）。

**【实施后修复：卡顿】首版上真窗口后用户反馈"卡顿很严重"**，实测两个原因：

1. **纹理尺寸算大了 4 倍**：gpui 的 `ScaleFactor` 内部还要再乘 `SMOOTH_SVG_SCALE_FACTOR(2)`，
   首版少除了一次 → Retina 上纹理宽 = 可用宽×4。flowchart 2800x717，细高的 class 图
   **2800x6119**（1.7M？不，18M 像素 = 72MB），gpui atlas 按图像尺寸开 Metal 纹理。
2. **dev 构建下依赖未优化**：resvg/tiny-skia/usvg 未优化时栅格一张 2800x717 要 **1.0s**
   （2800x2264 的 sequence 要 **4.6s**）——而 `cargo run` 默认就是 dev。

修法（三条）：
- 缩放先除回 `SMOOTH_SVG_SCALE_FACTOR`（目标纹理宽 = 逻辑宽 × dpi）+ **硬上限**：
  总像素 ≤ 2M（约 8MB RGBA）、边长 ≤ 4096，超出等比缩小（`mermaid_raster_scale`，纯函数有单测）。
- 宽度量化到 **32px 桶**（缓存键也用桶值），拖窗口边时不按每像素重栅格。
- `Cargo.toml` 加 `[profile.dev.package."*"] opt-level = 2`（只优化依赖、本仓代码保持未优化
  以不拖慢增量编译）——顺带把 gpui 本体在 dev 下的帧耗时也降下来。

修复后实测（同一台机、dev 构建）：flowchart 首图 107ms（含字体库首次加载）纹理 1408x360；
class 16ms 纹理 956x2090；sequence 70ms 纹理 1408x1138（均已受预算限制）。

**【实施后修复：尺寸过大】用户反馈「渲染仍然过于太大」**：元素用 `w_full()` 会把**小图**也拉满
容器宽——classDiagram 视框只有 136x297，却被拉到 700 宽 → 高 1500+ px（比窗口还高）。
修法：对齐浏览器里 SVG 的语义 `width:100%; max-width:视框自然宽` —— 元素加
`max_w(px(art.width))`（小图保持原大、大图才按容器宽缩放），栅格化也改用
`min(容器宽, 自然宽)` 作目标宽（小图不再按容器宽栅格出大图）。单测
`mermaid_diagram_layout_respects_natural_size` 用图前/图后文本间距反推图高把两个方向钉住。

**D6 缓存与流式：围栏闭合后才渲染，键 (源码, 宽度, 主题)，按条目生命周期持有。**
未闭合围栏走原生代码块（spec 场景「流式中未闭合的围栏」）；缓存挂在组件/渲染线程状态上，
随条目移除释放，避免无界增长。渲染放渲染期同步执行（热路径 2.5ms），**若窗口 spike 实测
首图冷渲染 27ms 造成可感知卡顿，再改为后台预渲染 + 占位**（不改 spec，只改实现）。
**【实施期细化】两级缓存都在主线程 `thread_local`**（`MermaidRenderState`）：SVG 级
（`MermaidCache`，键 = 源码 + 宽度 px + 主题）+ 栅格级（多带 dpi，值 `Arc<RenderImage>`，
失败结果也缓存）。不用 gpui Global 是因为 `RenderImage` 非 `Sync`，且 renderer 闭包是
`Fn` 且要 `Send + Sync`（拿不到 `&mut`）；不用组件字段是因为行回调里只能读实体。
生命周期回收：每帧零成本地对账（条目数/尾块数/文本总字节指纹不变则跳过），变了则用
轻量行扫描（`mermaid_sources_in`）求出存活源码集，`retain_live` 剪两级缓存。

**D7 主题：gpui 主题 → mermaid 主题映射（暗/亮二值），缓存键含主题。**
不追求与 pi-shell palette 逐色一致（Non-Goal）；映射表放 `src/gpui_agent/theme.rs` 侧，
切换主题时缓存键失效自然重渲染。

**D8 回退判定集中在一处纯函数。**
`render_mermaid(src, width, theme) -> Result<Art, Fallback>`：库返回的 Unsupported/Invalid/
TooWide/资源超限/未知错误**一律映射为 Fallback**，renderer 收到 Fallback 时渲染**无 mermaid
扩展的 `TextView::markdown(fenced)`** 作为回退（用户看到的仍是带语言标签的原生代码块）。
判定与错误分类可无 TTY 单测。

**D9 测试与验收：纯函数单测 + 窗口手工 spike + 双列。**
单测覆盖：SVG/字符画生成、回退分类、缓存键与命中、未闭合围栏判定；窗口 spike 用
`Docs/gpui-window-bench.md` 的独立窗口入口人工验证（出图、复制、缩放、主题切换、回退）；
提交前 `cargo check && cargo test && cargo clippy --all-targets`（列 A）+
`cargo test --features gpui-support` + 带特性 clippy（列 B）。

## Risks / Trade-offs

- **usvg 吃不下 mermaid SVG 构造**（foreignObject 标签丢失、滤镜/标记降级）→ D1 决策门先验；
  merman 侧可用 `SvgPipeline` 的 resvg-safe 收尾与 `svg-fallback` 特性兜底；仍不行回落 C。
- **+71 个新包拖慢列 B 编译** → 精简 features 不取 `all-diagrams`；spike 阶段记录列 B 增量，
  超预期再裁图族。
- **merman 0.x API 漂移** → 钉 `=0.12.5`；升级单独走 change。
- **首图冷渲染 27ms 卡帧** → D6 缓存 + 视实测改后台预渲染。
- **主题只做暗/亮二值**，图内部配色与 pi-shell palette 不一致 → 接受（Non-Goal，用户已确认
  "能看懂图即可"）；文档差异清单记一笔。
- **roadmap/文档漂移** → 归档时同步 `Docs/roadmap.md` 第三档与 `Docs/tui-usage.md` 差异清单。

## Migration Plan

1. 窗口 spike（D1 决策门）→ 记录验收结论，确定 A 或回落 C。
2. 依赖门控 + `mermaid.rs` 纯函数 + 单测（列 A 全绿）。
3. gpui 接线（parser/renderer + 尺寸 + 缓存 + 主题）→ 列 B 全绿。
4. 窗口手工验收清单逐项过 → 文档同步 → `openspec validate --strict`。
   回滚 = 移除 optional 依赖与 `gpui_agent` 接线（全为加法，无既有行为修改）。

## Open Questions

- 字符画回落（C）时选 vt-mermaid 还是 mermaid-text：验收不过时再定，两者接口同为
  `src -> lines`，不影响任务分解。
- 是否给图加"点击查看原图/复制源码"交互：超出本次范围，留待后续 change。
