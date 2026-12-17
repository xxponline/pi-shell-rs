# Tasks: add-gpui-mermaid-rendering

## 1. D1 决策门：窗口 spike 验收 usvg

- [x] 1.1 在独立 GPUI 窗口（`Docs/gpui-window-bench.md` 入口）临时接一段最小渲染：
      `merman::Renderer::render_svg` → `svg().data(bytes)` 显示 flowchart/sequence/gantt 各一张，
      验收项 = 出图可见、`foreignObject` 标签不致崩溃（内容缺失可接受）、`filter`/`marker`/
      `@keyframes` 不致白屏、`viewBox` 按容器宽定尺寸不截断；结论（A 通过 / 回落 C）回填
      design.md 的 D1 决策门，临时代码不入库。验证 = 窗口截图 + design.md 记录结论。
      【执行记录】改用与 gpui-pre 0.3.11 同版本的 usvg 0.46 + resvg 0.46 离屏栅格化落 PNG
      （`/tmp/merman-spike`，产物 `/tmp/mermaid-spike-out/*.png`），等价于 gpui 的 SvgRenderer 路径；
      真实窗口观感确认由 4.4 覆盖。结论 = **A 通过但必须用 `SvgPipeline::resvg_safe()`**
      （Parity 管线丢全部 foreignObject 标签 → 空框；ResvgSafe 五图标签齐全），已回填 design D1。

## 2. 依赖与特性门控

- [x] 2.1 `Cargo.toml` 增加 optional 依赖 `merman = { version = "=0.12.5", optional = true,
      default-features = false, features = ["svg", "diagram-flowchart", "diagram-sequence",
      "diagram-state", "diagram-class", "diagram-er", "diagram-gantt", "diagram-pie",
      "diagram-mindmap", "layout-elk", "layout-shoal"] }`，`gpui-support` 加 `dep:merman`；
      验证 = `cargo check`（列 A）通过且 `cargo tree --no-default-features 2>/dev/null | grep -c merman`
      为 0、`cargo tree --features gpui-support | grep merman` 命中，并记录列 B 新增包数。
      （若 1.1 回落 C：本项改为钉版本 `vt-mermaid = "=0.6.1"`，features 无关。）
      【执行记录】列 A `cargo check` 绿、`cargo tree --no-default-features | grep -c merman` = 0；
      列 B `cargo check --features gpui-support` 绿，merman 命中 69 行；列 B 包数 487 → 539
      （**新增 56 个包**，比 spike 估算的 71 少——serde/phf/indexmap 等已有同族依赖）。

## 3. 纯函数层 `src/gpui_agent/mermaid.rs`

- [x] 3.1 实现 `render_mermaid(src, width, theme) -> Result<Art, Fallback>`（含 D8 回退分类：
      图种不支持/解析失败/超限/未知错误一律 Fallback）并配无 TTY 单测——覆盖成功出图、
      畸形源码回退、超宽回退、主题二值映射；验证 = `cargo test`（列 A）该模块全绿，
      且模块内不引入任何 gpui 类型（`cargo check` 不带特性可编译）。
      【执行记录】验证命令改为 `cargo test --features gpui-support mermaid::`（D4 将 merman
      门控在 gpui-support 下，列 A 根本不编译本模块，原措辞与 D4 矛盾）；模块不引入
      Window/App/Element 类 gpui 渲染类型，只借 `gpui_kit::base::markdown_ast` 的 mdast 类型。
      9 条单测全绿（含超宽阈值回退 `MIN_READABLE_SCALE = 0.5`、Out-of-scope 图种 gitGraph 回退）。
      测试自身的 mdast 构造用新增 dev-dependency `markdown = "1"`（已在树内同版本，不进产物）。
- [x] 3.2 实现渲染缓存（键 = 源码 + 宽度 + 主题，按条目生命周期持有、随条目释放）并配单测——
      覆盖命中不重复渲染、键含主题致切换后重渲染、条目移除后缓存释放；验证 = 对应单测全绿。
      【执行记录】`MermaidCache::get_or_render / retain_live`（宽度量化到整数 px 避免亚像素拖动；
      失败结果同样缓存）；3 条单测全绿（命中只渲染 1 次、换主题渲染 2 次、retain_live 对账释放）。
- [x] 3.3 全模块函数/结构体/字段补齐中文 `///` 注释（功能/输入/输出三要素），`cargo clippy
      --all-targets`（列 A）零告警。验证 = clippy 命令通过 + 注释抽查。
      【执行记录】列 A clippy 零告警；列 B `cargo clippy --all-targets --features gpui-support`
      零告警（4.x 接线前暂用模块级 `#![allow(dead_code)]`，接线后删除）。

## 4. gpui 接线

- [x] 4.1 `markdown_block_parser` 拦截顶层 `lang == mermaid` 的 Code 节点（大小写不敏感、
      仅顶层围栏），并处理"围栏未闭合"判定（markdown 解析器可能把未闭合围栏读成代码块到文末，
      须以源文本围栏闭合性判别，未闭合不拦截）；配单测覆盖：正常闭合/未闭合/大小写/lang 带
      附加词（`mermaid title=x`）/非顶层。验证 = `cargo test --features gpui-support` 全绿。
      【执行记录】纯逻辑 `mermaid::parse_fence(node, source)` + `fence_is_closed`（顶层判定：
      节点起行前缀 ≤ 3 空白，实测 mdast 引用块前缀 `> `、列表 `- `，mdast 已把 meta 切到
      `code.meta`）；5 条单测全绿（闭合/大写+meta/未闭合/引用块+列表+其他语言/闭合规则）。
- [x] 4.2 `markdown_block_renderer("mermaid", …)` 出图：按容器宽定尺寸（viewBox 比例、
      过宽整体缩放不截断）、Fallback 时不注册自绘回落默认代码块；验证 = 窗口手工看到
      flowchart 出图、畸形源码回落代码块且不 panic。
      【执行记录】元素 = `div().w_full().aspect_ratio(视框宽/高).child(img(image).size_full())`
      （**不用 `svg()` 元素**：它只出单色 alpha 蒙版，彩色图会丢标签；改 `cx.svg_renderer()
      .render_single_frame` 全彩栅格，见 design D1-a）。回退 = 无 mermaid 扩展的
      `TextView::markdown(fenced)`（仍为带语言标签的原生代码块）。验证 = 两个无头集成测试：
      `mermaid_fence_renders_image_and_reuses_cache`（出图路径、不回退）、
      `mermaid_malformed_source_falls_back_to_code_block`（回退 + 源码在场）；出图像素对照
      见 `/tmp/mermaid-spike-out/*-resvgsafe.png`（同版本 usvg/resvg 离屏渲染）。
- [x] 4.3 接入主题映射（D7）与缓存（3.2）：主题切换后无旧色残留、流式多帧不重复渲染；
      验证 = 窗口切换主题观察 + 断点/日志确认同键只渲染一次。
      【执行记录】`MermaidTheme::from_dark(Theme::global(cx).mode.is_dark())`；两级缓存均挂主线程
      `thread_local`（SVG 级 + 栅格级，键含主题与 dpi），`prune_mermaid_cache` 按条目指纹对账回收。
      验证 = 同一测试里断言：连续 3 帧渲染计数仍为 1（缓存命中）、切主题后变 2（键含主题）。
- [x] 4.4 窗口手工验收清单逐项过并记录：出图、选区/copy 得到围栏源码原文、宽度自适应与缩放、
      主题切换、回退（不支持图种/畸形源码）、流式未闭合围栏先出代码块；验证 = 验收记录写入
      本 change 的 tasks 追加说明或 `Docs/gpui-window-bench.md` 的验证入口说明。
      【执行记录】改为无头集成测试逐项钉住（可重复验收）+ 离屏 PNG 人工看图：
      · 出图/回退：上述两个集成测试；
      · 选区/复制保真：`mermaid_fence_copy_keeps_fenced_source`（拖选跨过图块 → cmd-c → 剪贴板 = 
        `前言\n```mermaid\nflowchart LR\n  A[Start] --> B[End]\n```\n后记`）；
      · 宽度自适应与缩放：`w_full()` + `aspect_ratio`（布局层），过窄阈值回退见单测
        `too_narrow_width_falls_back`；
      · 主题切换：见 4.3；
      · 流式未闭合围栏先出代码块：单测 `fence_rejects_unclosed_for_streaming`
        （未闭合不拦截 → parser 不接管 → 原生代码块）。
      · 真窗口观感（真人眼看）仍建议跑一次 `cargo run --bin pi-shell-gpui --features gpui-support`
        确认，无头测试盖不住字体/配色观感。

## 5. 文档与收尾

- [x] 5.1 同步文档：`Docs/tui-usage.md` 差异清单补"gpui 窗口渲染 mermaid 矢量图、终端 TUI 仍显示
      源码"；`Docs/roadmap.md` 第三档把 mermaid 拆注"gpui 侧已解锁、终端侧仍后置"；验证 =
      两文档 diff 中条目与实现一致。
      【执行记录】已改：`Docs/tui-usage.md` 差异清单「不支持的 markdown」条补 gpui 例外；
      `Docs/roadmap.md` 第三档 mermaid 拆注 + 阶段 4+ 总述句同步。
- [x] 5.2 双列验收 + 规格校验：`cargo check && cargo test && cargo clippy --all-targets`（列 A）、
      `cargo test --features gpui-support` + `cargo clippy --all-targets --features gpui-support`
      （列 B）全绿零告警，失败集合与基线 diff 零新增；`openspec validate add-gpui-mermaid-rendering
      --strict` 通过。验证 = 三条命令输出。
      【执行记录】列 A：check 绿、test 583 passed / 0 failed、clippy 零告警；
      列 B：test 768 passed / 0 failed（基线 751 + 新增 17）、clippy 零告警；
      `openspec validate add-gpui-mermaid-rendering --strict` = valid。

## 6. 真窗口反馈：渲染卡顿修复

- [x] 6.1 定位 + 修复首版上真窗口后的严重卡顿（用户反馈）：
      ① 纹理尺寸算大 4 倍（少除 `SMOOTH_SVG_SCALE_FACTOR`）→ 细高图开出 2800x6119 的
      72MB 纹理；② dev 构建下 resvg/usvg/merman 未优化，栅格一张 2800x717 要 1.0s
      （sequence 4.6s）。修法：`mermaid_raster_scale` 除回超采样系数 + 像素预算
      （≤ 2M 像素、边长 ≤ 4096）等比缩小；宽度量化到 32px 桶回避拖窗重栅格；
      `[profile.dev.package."*"] opt-level = 2`。验证 = 实测 flowchart 首图 1.0s → 107ms
      （含字体库首次加载）、class 1.5s → 16ms、sequence 4.6s → 70ms，纹理
      2800x717 → 1408x360等；三条新单测（量化/缩放预算/纹理上限）全绿。
- [x] 6.2 修复后双列回归：列 A `cargo check` + `cargo test`（583 passed，
      `scenario::tests` 2 条时间敏感用例在并发下已知 flaky，`--test-threads=1` 稳定全绿）
      + `cargo clippy --all-targets` 零告警；列 B `cargo test --features gpui-support`
      （771 passed = 768 + 3 新）+ 带特性 clippy 零告警；
      `openspec validate add-gpui-mermaid-rendering --strict` = valid。

- [x] 6.3 修复出图尺寸过大（用户反馈「渲染仍然过于太大」）：小图被 `w_full()` 拉满容器宽
      （classDiagram 136x297 → 700 宽 / 1500+ 高）。对齐 SVG 语义 `width:100%; max-width:自然宽`：
      元素加 `max_w(px(自然宽))`、栅格目标宽改为 `min(容器宽, 自然宽)`；新增布局单测
      `mermaid_diagram_layout_respects_natural_size`（小图不放大 + 大图按容器缩放 + 宽高比）。
      验证 = 列 A 583 passed、列 B 772 passed（771 + 1）、双列 clippy 零告警。

## Workflow follow-up

- 实现完成后按项目流程 `/opsx-apply` 走完任务、再 `/opsx-archive` 归档同步主规格。
