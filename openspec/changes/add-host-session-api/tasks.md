# Tasks

## 1. 纯逻辑与数据（无 TTY 可测）

- [x] 1.1 `SessionItem` 增加 `id: String` 字段，`parse_session_file` 内由文件名第 2 段派生——验证：新增单测断言 `1764…_abc123.jsonl` 解析出 `id == "abc123"`，畸形文件名回退为空串且不 panic，既有 `sessions` 单测全绿
- [x] 1.2 抽出会话标识派生纯函数（`Path -> Option<String>`）供 `HostApi::session_id` 复用——验证：单测覆盖有会话、无会话、非 `.jsonl`、无下划线段四种输入
- [x] 1.3 确认 `list_current_sessions()` 的 cwd 过滤与目录不可读语义可直接复用——验证：单测断言项目模式下只返回当前 cwd 的会话、目录缺失返回空且不报错（已有覆盖则在该测试上补充 `id` 断言）

## 2. 输入闸门（接管与解除）

- [x] 2.1 新增 `UiEvent::SetInputLocked { on }` 与 `App.input_locked` 字段，`handle_key` 闸门条件由 `wait.is_some()` 扩为 `wait.is_some() || self.input_locked`，白名单继续调用 `wait_gate_allows` 不复制——验证：单测断言接管期间编辑/提交/斜杠/浮层被拦，滚动与退出放行，`ExitIfEmpty` 仅输入为空时放行，且与等待期间的放行集合逐项相等
- [x] 2.2 解除接管后行为完全恢复——验证：单测断言 `unlock` 后提交正常发出、输入框被清空，与未接管时一致
- [x] 2.3 输入区占位提示按状态切换：接管时显示 `由业务接管中…`、等待时仍为 `等待反馈中…`、空闲时为默认提示——验证：单测断言三种状态下占位串，且二者同时存在时至少呈现其一
- [x] 2.4 文档增补 `Docs/tui-usage.md` 的接管小节（触发方式、白名单、占位文案）——验证：文档描述与 2.1/2.3 的单测断言一致

## 3. `HostApi` 只读与入队接口

- [x] 3.1 新建 `src/app/host_api.rs`，`HostApi { commander, session_handle, ui_tx }` 构造与 `session_id()`、`list_session()`——验证：单测用假会话句柄断言 `session_id` 返回文件名派生值、`list_session` 返回带 `id` 的条目且作用域与选择器一致
- [x] 3.2 `HostApi::set_input_locked(on)` 单向入队——验证：单测断言发出且仅发出一个 `SetInputLocked` 事件，通道关闭时静默不 panic
- [x] 3.3 文档：`HostApi` 三原料与两组接口的中文 rustdoc（功能/输入/输出三要素齐全）——验证：`cargo doc` 无警告且每个公开项有 `///`（注：基线已有 15 条历史 doc 警告，非本次引入；`host_api.rs` 自身 0 警告、公开项 `///` 覆盖 6/6）

## 4. `HostApi` 会话操作（三连 RPC + 严格等待）

- [x] 4.1 `switch_session` 标识校验分支：查无或即当前会话时**不发任何命令**直接返回 `false + reason`——验证：假 pi 单测断言命令零发出、返回文案分别指明"查无"与"已是当前会话"
- [x] 4.2 `switch_session` 三连（切换 → 刷新状态 → 重建消息）+ 有界自旋等 `session_handle` 变化（500ms）——验证：假 pi 单测覆盖成功（返回 true 后 `session_id()` 立即为新值）、命令失败、同步超时三条路径各自返回 `false + reason`
- [x] 4.3 `new_session` 同严格语义——验证：假 pi 单测覆盖成功与被拒绝两条路径
- [x] 4.4 真实链路回归：`tests/` 下新增 `#[ignore]` 实测（`PI_BIN` 指向真实 pi）跑通"列会话 → 切换 → 标识即时可信 → 新建"——验证：`cargo test -- --ignored` 通过

## 5. embed 通路

- [x] 5.1 `EmbeddedApp` 保留 `command_sender()` 克隆为字段，暴露 `session_id` / `list_session` / `switch_session` / `new_session` / `lock_input` / `unlock_input` 六个委托方法——验证：集成单测经 `EmbeddedApp` 调用各接口，断言返回形状与 `HostApi` 一致
- [x] 5.2 验证 embed 模式零触达 gpui——验证：`grep -c gpui src/app/embed.rs` 为 0，且 `cargo build`（默认特性）通过

## 6. GPUI 调试子系统（外围）

- [x] 6.1 新建 `src/gpui_agent/debug/subsystem.rs`：`DebugItem::{Button, Input, Output}` 与 `DebugSubsystem::register`——验证：单测断言三类控件按注册顺序取出、未知类型不可表达
- [x] 6.2 新建 `src/gpui_agent/debug/view.rs`：`DebugView` 渲染三类控件，状态行右端新增入口按钮开关——验证：GPUI 侧测试断言点击入口出现视图、再点关闭、开关前后会话状态字段不变
- [x] 6.3 接线 5 个接口的测试控件（标识查询/列表/新建各一按钮，切换为输入框+按钮，接管与解除各一按钮），结果回填输出框——验证：测试断言各按钮触发后输出框内容符合预期
- [x] 6.4 阻塞动作（切换/新建）起线程执行、渲染线程不阻塞、完成后回填——验证：测试断言动作进行中渲染点仍可执行、输出框先显示进行中后变为最终结果
- [x] 6.5 文档：`Docs/tui-usage.md`（或 GPUI 章节）补 DebugView 打开方式与控件清单——验证：按文档步骤可打开视图并完成一次切换回填

## 7. 集成验证

- [x] 7.1 `cargo test` 全绿（默认特性）——验证：命令输出无 failed
- [x] 7.2 `cargo test --features gpui-support` 全绿——验证：命令输出无 failed
- [x] 7.3 `cargo clippy --all-targets` 与 `cargo clippy --all-targets --features gpui-support` 零告警——验证：命令输出无 warning
- [x] 7.4 `openspec validate add-host-session-api --strict` 通过——验证：命令输出 valid

## Workflow follow-up

- 归档前按仓库惯例把 `add-host-session-api` 的 delta 同步进主规格
  （`host-session-api` 新建、`gpui-agent-terminal` 追加），再移入
  `openspec/changes/archive/`。
