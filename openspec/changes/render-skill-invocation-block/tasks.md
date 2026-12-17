# Tasks

## 1. Skill 解析与共享语义

- [ ] 1.1 新增 `src/session/skill.rs`（`ParsedSkillBlock` 与 `parse_skill_block`，严格对齐 pi `parseSkillBlock` 整条锚定与尾部 `\n\n`/trim 语义），在 `src/session/mod.rs` 导出并为公开结构/函数写中文文档注释；验证：`cargo check` 通过且模块内解析单测可编译运行。
- [ ] 1.2 补齐解析边界单测：无 args、有 args（首尾空白 trim）、空尾随文本 → `None`、content 内出现 `\n</skill>` 的回溯选择、前后带普通文字不命中、畸形标签/空 name 或 location 不命中、空 content、末尾空白 args；验证：`cargo test parse_skill_block` 全绿。

## 2. TUI 渲染、交互与缓存

- [ ] 2.1 在 `src/app/chat.rs` 实现 TUI skill 块渲染：折叠单行 `[skill] <name> (ctrl+o to expand)`、展开 `[skill]` 标签 + markdown(`**name**\n\ncontent`)、尾部用户文本走既有普通用户消息渲染；保持既有 `chat_lines` / `chat_lines_themed` 签名兼容并新增携带 skill 覆盖表的加法入口；验证：新增渲染单测（折叠隐藏正文/尾部可见、展开显示 markdown、无 args 不产生空用户行、非 skill 消息行为不变）通过。
- [ ] 2.2 在 `src/app/wrap.rs` 增加 `HitKind::Skill(usize)`，skill 块全部逻辑行打该标记、尾部用户文本行不打、`MessageStart` 仍只标首逻辑行；验证：命中表/选区相关单测断言 skill 行点击走组件语义且不被 `MessageStart` 吞掉。
- [ ] 2.3 在 `src/app/mod.rs` 增加 `skill_overrides`、`toggle_skill_expanded`、`skill_expanded_effective`，将 `Skill` 纳入点击/选区分发（点击清除选区不开始拖选），Ctrl+O 全局切换清空 skill 覆盖表，会话 `Messages` 重建与 `restore_messages` 清空覆盖表；验证：新增 app 单测覆盖单块点击、Ctrl+O 全局联动、会话重建清除单块状态、点击 skill 行清除既有选区。
- [ ] 2.4 在 `src/app/layout_cache.rs` 把 skill 生效展开态折入 `entry_fingerprint`、新增 `invalidate_skill(seq)` 精确失效（按 `base_msg`/`HitKind::Skill` 定位条目），并保持旧 `refresh`/`refresh_ctx` 签名薄包装兼容；验证：新增缓存失效单测与 oracle/cache 逐字节 parity 单测通过。
- [ ] 2.5 更新 `Docs/tui-usage.md`（界面布局/键位中补充 skill 调用块折叠与 Ctrl+O/点击说明）与 `Docs/pi-tui-interaction.md`（对齐状态/已知视觉差异），验证：文档描述与实现行为一致且 `rg "skill 调用块|\[skill\]" Docs/` 可检索到更新。

## 3. GPUI 前端对齐

- [ ] 3.1 在 `src/gpui_agent/terminal.rs` 的 `entry_element` 用户条目分支解析并渲染 skill 块（折叠单行、展开 `mermaid_markdown`、尾部用户文本独立），块挂 `id`/`test_support` 探针与点击监听（调用共享 `toggle_skill_expanded`，带 `TextSelection::has_selection` 防护）；同时更新 `entry_mermaid_texts` 仅扫描可见正文；验证：新增 GPUI 渲染/点击/折叠隐藏 mermaid 单测在 `--features gpui-support` 下通过。
- [ ] 3.2 在 `src/gpui_agent/scroll.rs` 让 `estimated_entry_px` 按 skill 生效展开态估算高度（折叠块行 + 尾部文本 / 展开正文行 + 尾部文本）；验证：新增高度估算单测（同一 skill 条目折叠 vs 展开高度不同、跟随全局/单块生效态、非 skill 用户不变）通过。
- [ ] 3.3 检查 `src/gpui_agent/terminal.rs` 中 Ctrl+O 全局切换与单块点击的既有 `EntryCtx` 回路对所有 entry 渲染路径生效，补一条端到端点击/快捷键测试；验证：`cargo test --features gpui-support` 中新增用例通过。

## 4. 集成验收

- [ ] 4.1 跑列 A：`cargo check && cargo test && cargo clippy --all-targets`；验证：零失败、零 clippy 告警。
- [ ] 4.2 跑列 B：`cargo test --features gpui-support && cargo clippy --all-targets --features gpui-support`；验证：全绿且零告警。
- [ ] 4.3 运行 `openspec validate render-skill-invocation-block --strict`；验证：校验通过零告警。
- [ ] 4.4 用真实 pi 在 PTY 手工验证一次 `/skill:<name> args` 的折叠、Ctrl+O 展开、左键单块切换与尾部 args 显示（记录到实现说明/验证记录），验证：界面不再出现原始 `<skill>` 标签与折叠态正文泄漏。

## Workflow follow-up

- 归档前按 OpenSpec 流程执行 archive/sync，将 `tui-app` 与 `gpui-agent-terminal` 的 delta 同步进主规格。
- 归档后检查 `Docs/tui-usage.md` 与 `Docs/pi-tui-interaction.md` 的差异记录是否需要补充后续视觉对齐条目（`TuiTheme` customMessage 色/padding 不在本 change 范围）。
