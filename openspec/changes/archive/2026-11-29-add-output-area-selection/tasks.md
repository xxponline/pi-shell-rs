# Tasks

## 0. Spike：跨类复制顺序的框架限制（design D2 分支前置）

- [x] 0.1 无头测试钉死实测行为：同帧内消息文本（TextView 走绘制序
      1..K）与工具卡行（显式 u64 `document_order`）并存，拖选跨两类后
      `TextSelection::selected_text` 的拼接顺序与文档序对比；
      验证：测试输出记录两套编号空间的实际排序结果（作为 D2 分支
      A/B 的决策依据；测试本身按实测结果断言，不臆断顺序）
- [x] 0.2 按 0.1 结果回写工件并拍板分支：分支 A = 记录"等 gpui-base
      开放绘制序注册 API"为外部前置；分支 B = 收窄 spec delta
      「跨条目选区」场景的顺序承诺（仅同类内保证文档序）；
      验证：design D2 的 Open Question 关闭、spec delta 与选定分支
      一致（分支 B 才动 spec）

## 1. 行元素选区接入（单点 `segs_row`）

- [x] 1.1 `segs_row` 产出元素走完整参与者协议：稳定 element id
      （跨帧保留 `TextSelectionHandle`）→ prepaint 注册（hitbox +
      bounds/text_bounds/document_order/scope）→ paint 中
      `update_runs` 提供 `TextSelectionRun`（TextLayout）→ 自绘选区
      高亮（主题 `colors.selection`）；多 run `StyledText` 原样绘制；
      空文本行（单空格保行高）跳过注册；`segs_row` 签名增参（行序/
      条目上下文），10 个调用方接回现有 `index`/`bi`；验证：无头测试——
      对含工具卡头行的帧注入拖选（MouseDown→MouseMove→MouseUp），选区
      存在且 `TextSelection::selected_text` 返回行原文
- [x] 1.2 同类 `document_order` 由条目/块/行序号推导（显式 u64）、
      加入与消息文本相同的选区 scope；验证：测试——同一帧内消息文本
      与工具卡两参与者共存，拖选起点在消息、终点在工具卡，选区跨两类
      元素**连续成立**（拼接顺序归 task 0，不在本任务断言）
- [x] 1.3 反视频行（InverseFg 行底反转）叠选区高亮的视觉验证，
      同时定夺高亮绘制次序（高亮在文字之上/之下，design D4）；
      验证：新增视觉测试——InverseFg 行处于选区时高亮可见、文本可辨
      （design 风险项的回归钉）

## 2. 三类输出区的行为验收

- [x] 2.1 工具卡拖选复制：结果体拖选→`Cmd+C`→剪贴板收到选中原文，
      着色/折叠/提示行不变；验证：测试断言剪贴板内容与快照文本
- [x] 2.2 `!bash` 输出拖选复制：输出行拖选复制得原文，状态行与截断
      标记不受影响；验证：测试断言
- [x] 2.3 通知行选中：通知行可拖选可复制，前缀/颜色/内联位置不变；
      验证：测试断言
- [x] 2.4 跨条目选区：起点消息文本、终点其后工具卡（与反向），选区
      连续成立、复制包含全部选中文本；拼接顺序按 task 0 选定分支断言
      （分支 A = 按文档顺序；分支 B = 仅断言同类内文档序）；
      验证：测试断言两个方向

## 3. 渲染语义不变（回归网）

- [x] 3.1 既有 `test_text` 快照断言零修改通过：工具卡头行/提示行/尾行、
      通知前缀、`bash` 状态行等全部既有渲染测试不改断言、只过新元素壳
      （`segs_row` 增参后调用方只透传序号，不改行文本）；
      验证：`cargo test --features gpui-support` 中相关测试原样通过
- [x] 3.2 虚拟滚动下参与者生命周期与消息文本同口径：行卸载注销、
      重挂载按 `document_order` 恢复；验证：测试——滚动出视口再滚回，
      选区与注册行为无重复参与者、无失序

## 4. 回归与集成

- [x] 4.1 默认特性矩阵全绿：`cargo test`、`cargo clippy --all-targets`
      （不开 `gpui-support`）行为与变更前一致；验证：命令通过、无新告警
- [x] 4.2 `cargo test --features gpui-support` 全绿（含 0/1/2 组新增
      选区测试）；验证：命令通过

## Workflow follow-up

- 归档本变更（openspec archive），确认 `gpui-agent-terminal` 规格同步。
- 与 `add-host-embed` 一并发版后，宿主仓 pin 一并跟进（宿主直嵌 change
  的前置是两变更均归档）。
