# Design

## Context

- 消息文本（user/assistant/thinking）经 `TextView::markdown` 渲染，默认
  `selectable: true`，已接入 `gpui-base` 窗口级选区体系
  （`TextSelection` + `Root` 的 `Copy` action + `TextSelectionLayer` 高亮）。
- 工具卡、通知、`!bash` 的行全部经 **`segs_row(&[Seg], pal, row_bg)`**
  单点构造：它把语义段合成为**多 run 的 `StyledText`**（含字重/字形/反视频
  背景），套在 `div().test_text(full)` 里——文本与着色都已就位，唯独
  **没有注册进选区体系**，所以不可选中。共 10 个调用方（工具卡头行/结果体/
  提示行/尾行、通知行、`!bash` 行、assistant 内联段行）。
- 框架选区机制（源码核实，gpui-base 0.9.0/0.9.1 同款）：
  - 参与者注册 = `TextSelectionHandle`（实体，靠稳定 element id 跨帧
    保留）+ hitbox + bounds/text_bounds + `document_order`；注册发生在
    prepaint，paint 中还需 `update_runs` 提供 `TextSelectionRun`
    （TextLayout）供命中、行内子区间投影与复制文本。
  - **高亮没有统一绘制层**：`TextSelectionLayer`/`paint_text_selection`
    只注册鼠标事件与调度帧，不画任何选区 quad；`SelectableText` 与
    TextView 的 inline 流都在**自己的 paint 里**按 projection ranges
    画高亮（`colors.selection`）。→ 行必须自绘高亮（见 D4）。
  - `document_order` 有**两套互不相通的编号空间**（见 D2）：
    paint-order 参与者（TextView 经 `selection_adapter` 走
    `in_paint_order()`，每帧按绘制序重编为密集 1..K，该 API 为
    `pub(crate)` 不可用）与显式 `with_document_order(u64)` 参与者
    （`SelectableText` 走这条）；复制拼接 `resolve_copy_items` 按
    `document_order` 统一排序。
- 约束：`gpui-support` 特性门控、默认构建零影响；既有大量 `test_text`
  快照断言钉着行文本；`gpui-kit` 钉 `=0.9.0`（不能依赖未发布的上游 API）。

## Goals / Non-Goals

**Goals:**
- 输出区（工具卡 / `!bash` / 通知）可拖选、可跨条目、可 `Cmd+C` 复制。
- 行渲染的文本、着色、折叠、快照断言逐字不变（只换承载壳）。
- 与消息文本选区同一套机制、同一份键位语义。

**Non-Goals:**
- 不改补全菜单、状态行、输入区、widget 面板的选中行为（非输出区）。
- 不改 `Ctrl+X`/`/copy`（复制最后回复）通路。
- 不做选区的持久化/跨重建存活（第四类客户端态，宿主侧已定不恢复）。
- 不动共享层 `Seg`/`notice_model`/`tool_card_model_ctx` 语义模型。

## Decisions

### D1 改造单点 `segs_row`，但改造面 = 完整参与者协议

- **选定**：`segs_row` 仍是唯一改造点，但"加注册"不止挂个 hitbox——
  按框架参与者协议，行元素需要四件事：
  1. **稳定 element id**：`with_element_state` 按 id 跨帧保留
     `TextSelectionHandle`（虚拟滚动重挂载按 id 复用句柄）；
  2. **prepaint 注册**：`insert_hitbox` + `TextSelectionRegistration`
     （bounds/text_bounds/document_order/scope），`handle.register(...)`；
  3. **paint 提供 runs**：`handle.update_runs([TextSelectionRun{
     行文本, TextLayout, bounds}])`——命中与行内子区间复制靠它；
  4. **自绘选区高亮**（D4）。
  行的完整文本（现成的 `full`）作参与文本，多 run `StyledText` 原样绘制。
- **签名必变**：注册要 element id 与行序号 → `segs_row` 增参（行序/
  条目上下文），10 个调用方全部接参——现成的 `index`/`bi`（`tool_card`
  /`notice_row` 里目前 `let _ =` 丢弃）接回来即可。单点收益仍在：
  注册协议只实现一次。
- **机制取舍（实现期定）**：纯 `Div` 没有 prepaint 钩子——薄自定义
  element 实现 Element 协议，或 `ElementExt::on_prepaint` + 组件状态里
  按行 id 存句柄；两者都满足上述四件事，按测试可测性选。
- **替代 A（否决）**：调用点逐个换 `TextView`——`TextView` 面向 markdown，
  换它要转义/重排 `Seg` 文本，反视频背景、逐 run 字重语义难保真，
  且 `test_text` 快照壳要逐点重接。改动面 10 处、回归风险大。
- **替代 B（否决）**：换 `SelectableText`——实测它只支持单一
  `text_style`（`StyledText::new(text)` 无 runs API），会丢掉行内着色
  （状态点红、计时暗灰、`exit 0` 绿……正是工具卡语义的一部分）。
- **Cmd+C 复制通路（task 2.1 实测定夺）**：行元素**不改焦点**——
  `focus_with` 改焦会打断组件键位拦截层的输入焦点门控（滚动键
  `ctrl-home` 实测回归），且 Input 上下文的 cmd-c Copy 会以空输入
  选区覆写剪贴板、Root 的 Copy 又因 Input 焦点先行而不达。改为在
  **键位拦截层**处理 cmd-c：窗口选区非空 → 直接写剪贴板并吞键（与
  Root Copy 同 trim 口径）；选区为空则放行（既有键位行为不变）。
  消息文本在输入失焦时仍走 TextView 自己的 Copy 通路（原生行为）。

### D2 `document_order`：同类显式序号，跨类序号受框架限制（spike 前置）

- **同类内（行 ↔ 行）**：`document_order = f(条目索引, 块内序, 行序)`
  显式 u64——帧间稳定、虚拟滚动重挂载后序不变，序号从调用方传入
  （D1 增参）。这部分无争议。
- **跨类（消息文本 ↔ 输出行）是已知限制，spike 已实测钉死（task 0.1）**：
  源码核实 + 无头四场景实测（`spike_cross_class_copy_order_records_numbering_spaces`，
  消息 TextView 走绘制序、行 stand-in 走显式 u64 0/1000）：
  - **两处相撞点**：`participates()` 按 `document_order` 区间
    [min(anchor,cursor), max(...)] 过滤参与者；`resolve_copy_items` 按同一
    字段统一排序拼接。绘制序每帧密集重编 1..K（无空隙），静态 u64 无法
    静态交错。
  - **实测场景1**（消息A→消息B，两行几何在带内）：两行（显式 0/1000）
    **完全未进复制**——落在区间 [1,2] 外被 `participates()` 剔除；
    消息按绘制序 A→B 正确。
  - **实测场景2**（消息A→显式0行）：row0(0) 排在 A(绘制1) **之前**，
    与文档序（A 在上）**倒挂**；区间 [0,1] 外的参与者被剔。
  - **实测场景3**（显式0行→消息B）：row0+B 在选区；row_big(1000)
    **几何在带内但落在区间 [0,2] 外被剔**（内容缺失）；A 几何在带外不贡献。
  - **实测场景4**（显式0行→显式1000行，同类）：顺序正确（0 < 1000），
    与文档序一致——**同类内显式序号无问题**。
  - **结论**：跨类既有**排序倒挂**（场景2）也有**内容剔除**（场景1/3），
    比源码预判的“仅顺序错”更重；同类内顺序保证成立（场景4）。
  - 拖选的**成立与高亮不受影响**（端点命中按几何，不按序号）——实测四
    场景 `has_selection` 均为 true。
- **处置：已拍板分支 B（2026-11-28，用户确认）**：
  - **分支 A（否决）**：推动 gpui-base 开放绘制序注册 API（`in_paint_order`
    现为 `pub(crate)`），输出行与消息文本同走绘制序——可完整满足
    「按文档顺序拼接」，但外部前置（上游发版）不可控，会卡死宿主
    直嵌链路（宿主 change 以两变更均归档为 pin 前提）。
  - **分支 B（选定）**：收窄 spec delta「跨条目选区」场景——跨类只
    承诺“选区成立、复制含全部选中文本”，顺序承诺收窄到同类内
    （spec delta 已同步收窄，见该场景新文本）。
  - 分支 B 不影响本变更其余任务；若日后上游开放绘制序 API，可提
    后续 change 恢复跨类顺序承诺（回退本收窄）。
- **行序号取值约束（分支 B 内容完整性的前提，task 1.2 遵循）**：行
  `document_order` 必须按视觉序单调递增，且整体高于所有绘制序
  （绘制序 = 1..K，K 为虚拟滚动挂载的 TextView 数、有界；行序号取
  `BASE + 视觉序`，BASE 远大于 K）。如此「消息 ↔ 其后工具卡」拖选的
  区间 [min,max] 恒覆盖全部带内参与者 → spec「跨条目选区」的
  「复制包含全部选中文本」成立。反例（spike 用 0/1000 极值）：行序号
  低于或散落在绘制序中会随机剔除带内参与者（实测场景1/3 内容缺失）。
- **高亮与复制同门控（源码事实，`project_ranges`）**：两者都经
  `participates()` 区间过滤 + 几何投影——区间外的参与者既不高亮也
  不复制（snapshot=None → projection 全 None），不存在“高亮了但没
  复制”的分裂。因此消息→消息拖选不包含其间的输出行（与改造前
  “行不可选”可见结果一致，非回归）。
- **分支 B 的内容完整性边界**：保证——spec 场景对（消息↔其后工具卡）
  与同类内拖选（含工具卡/!bash/通知各自内部）；不保证——其它跨条目
  方向（工具卡→其后消息、工具卡→工具卡跨条目）可能不含其间的异类
  参与者（均不属 spec 承诺场景，task 2.4 断言不越界）。
- 行加入**与消息文本相同的选区 scope**（注册时取当前 scope，与
  `TextView` 同路径），保证拖选可跨越两类元素。

### D3 `test_text` 快照壳原样保留

- `div().test_text(full)` 的嵌套与文本内容不动——既有快照断言
  （工具卡头行/提示行/通知前缀/`bash` 状态行……）**零修改通过**，
  这正是规格"渲染语义不变"场景的回归网：元素壳换、断言不换。

### D4 选区高亮由行自绘（源码核实修正：不存在"交框架"）

- 事实：`TextSelectionLayer` 只注册鼠标事件与调度帧，不画选区 quad；
  `SelectableText` 与 TextView inline 流都在自身 paint 中按
  `update_runs` 得到的 projection ranges 画高亮。→ 行必须自绘：
  拿 projection ranges 按主题 `colors.selection` 画 quad，选区颜色用
  默认值，本变更不引入配色参数。
- **绘制次序是 task 1.3 的钉点**：高亮在文字之上/之下各有取舍——
  之下则反视频行的 run 背景可能盖掉高亮，之上则高亮可能压住字形；
  `SelectableText` 先画高亮再画文字，本变更以视觉测试定夺，不预设。
- **已定夺（task 1.3 实测，2026-11-28）：按行分叉**——含 InverseFg 段的
  行**先文字后高亮**（高亮须盖住不透明 run 背景才可见）；其余行
  **先高亮后文字**（保持框架 `SelectableText`/TextView 同序，字形不叠
  色）。钉点测试 `inverse_fg_row_selection_highlight_visible_and_text_discernible`
  在 scene quad 层断言：高亮 quad 绘制序在反视频词块之后（可见）+ 高亮
  alpha ∈ (0.05, 0.9)（半透明保字形对比 = 可辨）——经典链 TestPlatform
  无 HeadlessRenderer（`render_to_image` 仅 gpui-fast 链实现），像素读回
  不可用，故取“栅格化结果的充分条件”断言。
- **同任务实测的两条拖选几何约束**（钉点测试注释同源，task 2.4 遵守）：
  1. 卡内收尾的拖选点击会切折叠——卡体行从 `when` 分支挪进 Collapsible，
     元素路径变化使选区端点离场、选区被清（端点须落在卡外参与者上）；
  2. 框架 `point_in_selection_band` 对作为**底端点**的行只选
     `x ≤ 端点 x` 的字——跨行拖选须**向下**（锚点行作顶端点 → 选
     `x ≥ 起点 x` 的字）；反向（向上）拖选须从行的**右侧**起手，
     否则起手行入选为空。

### D5 虚拟滚动下的参与者生命周期 = 与消息文本同口径

- `MessageScroller` 只挂载可见行：行卸载即注销参与者，滚动回来按
  `document_order` 重新注册。消息文本（`TextView`）今天就是这个行为，
  输出区跟齐即可，不为本变更引入常驻参与者管理。

## Risks / Trade-offs

- [拖选中途行被虚拟滚动卸载，选区覆盖收缩] → 与既有消息文本行为一致
  （同一 scroller 同一机制），不新增风险；规格场景只承诺可见区拖选与
  跨相邻条目，不承诺跨越屏外未挂载行。
- [反视频行（行底色反转）叠选区高亮，对比度存疑] → 高亮为行自绘
  （D4），绘制次序行内可控；新增一条视觉测试：InverseFg 行处于选区
  时高亮可见、文本可辨。
- [跨类复制顺序受框架两套编号空间限制] → **已拍板分支 B**（spike
  四场景实测后收窄 spec 顺序承诺到同类内）：拖选成立/高亮/内容完整性
  不受影响，仅跨类拼接顺序不作承诺；同类顺序有保证（实测场景4）。
  上游开放绘制序 API 后可提后续 change 恢复。
- [`full` 文本含尾随空白/空行占位（单空格保行高）] → 复制文本以行
  参与文本为准；空行占位不产生选区内容（注册时跳过空文本行），
  与消息文本"选中区 trim"口径一致。
- [10 个调用方共用单点，一处回归全输出区受影响] → 单点正是收益
  （一处改全覆盖）；既有快照测试全量跑 = 回归网现成。

## Migration Plan

纯加法、无数据迁移：新元素壳与注册共存于同一渲染路径，回滚 = 撤注册。
依赖 `add-host-embed` 无先后要求（两变更独立、可并行开发），但宿主
直嵌 change 以**两变更均归档发版**为 pin 前置。

## Open Questions

- ~~**跨类复制顺序的分支选择（D2）**~~ → **已关闭（2026-11-28）**：
  spike 四场景实测确认缺陷后拍板**分支 B**（收窄 spec 顺序承诺到
  同类内）；spec delta「跨条目选区」场景已同步收窄。分支 A（上游
  绘制序 API）留作日后恢复完整顺序的候选，不再阻塞本变更。
- 跨条目拖选的自动滚动（拖到视口边缘自动滚）是否在本变更范围——
  框架 `TextView` 现状未提供，规格场景未要求；若宿主验收提出再补，
  不前置阻塞。
