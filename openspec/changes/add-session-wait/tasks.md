# Tasks

## 1. 等待状态：协议类型与伴生存储

- [x] 1.1 给 `ToolExecResult` 增加 `wait: Option<WaitMarker>`（`WaitMarker{id,
     payload}`，serde 缺省 `None`、camelCase 与既有字段一致）；验证：单测断言
     `wait=None` 的序列化输出与改动前逐字节一致、`Some` 往返相等、既有 483 项
     测试不受影响。
- [x] 1.2 实现伴生等待文件读写（由会话文件路径推导 `<stem>.wait.json`、
     temp+rename 原子写、含 `status` 的 `WaitState`）；验证：单测覆盖写读往返、
     文件损坏/缺失时按"未处于等待"降级不 panic、推导路径与 `.jsonl` 同目录同 stem。
- [x] 1.3 删除会话时联动删除伴生等待文件（挂在既有 `delete_session_file`）；
     验证：单测断言删除会话后伴生文件不存在，且非 `.jsonl` 目标仍被既有校验拒绝。

## 2. 桥接落盘与状态重读

- [x] 2.1 桥服务端处理 `call` 时识别结果中的等待标记，在把结果回给 pi **之前**
     写入伴生文件（写入失败记日志、结果照常回传）；桥服务端持有当前会话文件的
     共享句柄（spawn 探活后写入、会话切换时更新）；验证：单测用假 executor 断言
     标记结果先落盘后回包、无标记结果不产生文件、写失败不影响结果回传。
- [x] 2.2 在四个确定点重读文件刷新 `App.wait`（启动探活后 / 收到
     `tool_execution_end` / `sessionFile` 变化后 / 交付完成后）；验证：单测逐点
     断言状态翻转，且不引入任何新线程或通道（对照 design D3）。
- [x] 2.3 状态置位副作用：关闭已开浮层与补全菜单、blur 输入框；验证：单测断言
     等待置位后 `overlay`/`completion` 已清且既有浮层测试不受影响。

## 3. 交付与注入

- [x] 3.1 实现 lib 层 `deliver(wait_id, 正文)`：校验当前会话处于该等待 → 写
     `delivering` → 注入 `[反馈 <wait_id>] 正文`（`streamingBehavior:"followUp"`）
     → 清文件 → 返回 disposition；验证：单测覆盖校验失败不注入、成功后文件清除、
     快速连续交付只生效一次。
- [x] 3.2 交付幂等恢复：启动时遇 `delivering` 状态，查 transcript 是否已含
     `[反馈 <wait_id>]`，有则直接清、无则重注；验证：单测覆盖两种分支（含
     transcript 查询失败时保守重注）。
- [x] 3.3 embed 封装 `EmbeddedApp::is_wait()` 与 `EmbeddedApp::deliver()`；
     验证：单测断言查询不改变状态、交付失败时返回错误且状态不变（对照 spec
     "交付反馈并重新进入对话"三个场景）。

## 4. 共享层输入闸门（终端 TUI 生效）

- [x] 4.1 在 `key_intent` 之后加等待闸门：白名单放行 `Quit` / `ExitIfEmpty` /
     `Abort` / `ScrollPage` / `ScrollHalfPage` / `JumpPrompt` / `ScrollTop` /
     `ScrollBottom`，其余吞掉并给等待说明黄条（提交不发命令、不清输入）；验证：
     单测覆盖编辑/提交/斜杠命令/浮层入口被拦、滚动与 ctrl+c、ctrl+d 照常、
     `inject_text` 逐字符路径同样被拦。
- [x] 4.2 等待期间双击 Esc 不执行 `tree`/`fork` 打开动作（给出说明），`none`
     保持无操作；验证：单测断言等待中双击 Esc 不开树、退出路径仍可用。
- [x] 4.3 状态行等待标识：空闲且等待显示 `◐ waiting <id>`，流式时仍显示流式；
     验证：渲染纯函数单测覆盖三种组合（流式、空闲无等待、空闲等待中）。
- [x] 4.4 更新 `Docs/tui-usage.md`：等待状态的外观、禁入范围与说明文案；
     验证：文档中的描述与 4.1-4.3 实测行为一致。

## 5. GPUI 层闸门与视觉

- [x] 5.1 `route_keystroke` 增加等待维度参数：等待中 `ToEditor` 吞键、
     `ToScroller` 与 `ToApp` 照常分派；验证：既有三区路由单测扩展出等待态断言，
     等待中打字不改内建编辑器内容。
- [x] 5.2 输入区禁用态渲染（不加粗边框 + 等待说明占位），交付后恢复可输入态
     与聚焦边框；验证：渲染单测断言两种状态的边框与占位文本。
- [x] 5.3 状态行等待标识在单行高度约束内显示、不遮挡输入区；验证：渲染单测
     断言行数仍为 1 且含等待标识。
- [x] 5.4 消息框模态优先于等待闸门（等待中 Enter/Esc 先关消息框并触发交付）；
     验证：单测断言消息框打开时按键不被等待闸门吞掉、关闭后走交付。

## 6. 测试工具与离线恢复

- [x] 6.1 GPUI 窗口注入 `test_wait`（参数文本）：executor 立即返回带等待标记
     的结果（非阻塞）→ 写文件 → 弹消息框；验证：单测断言 executor 返回时消息框
     尚未关闭（不阻塞）、结果携带标记且会话进入等待。
- [x] 6.2 点掉消息框走真实 `deliver`（注入 `[反馈 <id>] …`、清等待、恢复输入）；
     验证：单测断言关闭消息框后走的是与业务交付同一入口、等待清除。
- [x] 6.3 窗口启动读到由 `test_wait` 产生的等待文件时自动弹出消息框；
     验证：单测覆盖"有等待则弹、无等待不弹、非 `test_wait` 等待不弹"。
- [x] 6.4 在 `Docs/tui-usage.md` 补 GPUI 手工冒烟步骤（调用 → 禁入 → 点掉 →
     模型续跑，以及关窗重开的离线恢复路径）；验证：按文档步骤在
     `cargo run --features gpui-support --bin pi-shell-gpui` 下走通并记录结果。

## 7. 集成验证

- [x] 7.1 `cargo test` 全绿、`cargo clippy --all-targets` 与
     `cargo clippy --features gpui-support --all-targets` 零告警；验证：命令输出。
- [x] 7.2 真实链路手工验证：GPUI 窗口内让模型调用 `test_wait`，确认状态行出现
     等待标识、输入禁用、点掉后模型收到 `[反馈 …]` 并继续生成；验证：实测记录
     写入 `Docs/tui-usage.md` 的冒烟步骤。
- [x] 7.3 `openspec validate add-session-wait --strict` 通过；验证：命令输出。

## Workflow follow-up

- 先归档 `add-tool-bridge`（本变更依赖其 `ToolExecResult` 与桥），再归档本变更。
- 归档时给 `Docs/tool-bridge-protocol.md` 补状态标注（`add-tool-bridge` 遗留项）。
