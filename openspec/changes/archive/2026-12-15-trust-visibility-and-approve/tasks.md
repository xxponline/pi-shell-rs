# Tasks

## 1. 信任报告扩展与注入装配

- [x] 1.1 新增 `bridge-extension/trust.ts`：在 `session_start` handler 内读取
      `ctx.isProjectTrusted()` 并经 `ctx.ui.setStatus` 写入专属 key（未信任写文本、信任写
      空/清除），handler 全程 try/catch 不向外抛；验证 —— 该文件存在，且源码仓库副本与
      内嵌常量逐字节一致（新增一条与 `src/rpc/bridge.rs:1419` 同款的一致性测试通过）
- [x] 1.2 在 `src/rpc/` 增共用注入装配（写临时扩展文件 + 拼 `-e` 参数），与工具桥并存且
      不依赖 `ToolInjection`/桥是否启动；验证 —— 单测断言 `-e` 指向已写出的文件、
      路径按 pid+序号唯一，且注入装配在无工具注入时也产出 `-e`
- [x] 1.3 三条 pi 拉起路径接入该装配：终端 TUI（`src/app/mod.rs:720`）、embed
      （`src/app/embed.rs:107`）、GPUI 窗口（`src/gpui_agent/window.rs:217`）；验证 ——
      三者 argv 均含信任扩展 `-e`，与工具桥的 `-e` 并存不冲突
- [x] 1.4 `Docs/embedding-usage.md` 记录该注入点（无条件注入、`-e` 可多次、`--no-extensions`
      不误伤）；验证 —— 文档段落可读且与实现一致

## 2. 状态落地：三态、显示与生命周期

- [x] 2.1 `App` 增加信任三态（`Option<bool>`，`None` = 未知），在
      `extension_ui_request`/`setStatus` 分发处识别专属 key 并同时更新状态与状态格；验证
      —— 单测：写入未信任 → 状态为 `Some(false)` 且状态格含文本；写入清除 → 状态回未知
- [x] 2.2 footer 按「未知与信任都不显示、仅未信任显示」渲染；验证 —— 单测/回放断言三种
      状态下状态栏拼接文本分别不含/不含/含该提示
- [x] 2.3 切会话、新建、分叉、重载边沿清空或重报：切会话/新建/分叉瞬间先置 `None`
      （与 `session_handle` 同步点同处），重载等待 `session_start` 重报；验证 —— 单测：
      切会话后立即查询为未知，新报告到达后为新值
- [x] 2.4 `Docs/tui-usage.md` 差异清单补「未信任提示以状态格显示」一节（含与 pi 聊天区
      黄字的差异、`--approve` 语义更宽的提醒）；验证 —— 文档更新且与实现一致

## 3. 宿主查询接口与承诺面

- [x] 3.1 共享句柄承载信任三态（`Arc<RwLock<...>>`，App 与 `HostApi` 同一份），
      `HostApi::trust_state()` 本机读取、无命令往返；验证 —— 单测：注入报告后查询得结论，
      未报告得未知，headless 构造可用
- [x] 3.2 `HostApi::SURFACE` 加入该方法，并同步 `src/gpui_agent/debug/subsystem.rs:226`
      的 `SURFACE_BUTTONS` 调试台入口；验证 —— 两侧契约测试通过（SURFACE 与按钮逐项对齐）
- [x] 3.3 `EmbeddedApp::trust_state()` 透出（对齐 `session_id` 做法）；验证 —— 嵌入形态
      单测可取到与 App 一致的值
- [x] 3.4 `Docs/embedding-usage.md` 控制面方法表补入该方法与三态语义；验证 —— 文档列出的
      用法可照抄编译通过

## 4. `approve` 启动参数

- [x] 4.1 `EmbedConfig` 增 `approve: bool`（`Default` = false），为 true 时 argv 追加
      `--approve`，为 false 时不追加任何信任相关参数；验证 —— 复用假 pi `argv.txt` 夹具：
      默认路径 argv 与既有断言一致（不含 `--approve`/`--no-approve`），开启后含 `--approve`
- [x] 4.2 明确不改项登记：不新增 standalone CLI flag、不改 GPUI 窗口 `RunOptions`、
      `approve` 不写 `trust.json`；验证 —— 文档与测试均体现（测试断言运行后 `trust.json`
      不存在/未被创建）
- [x] 4.3 `Docs/embedding-usage.md` 记录该字段与「覆盖已存决策且全 cwd 生效」的语义；
      验证 —— 文档与实现一致

## 5. 集成验证

- [x] 5.1 列 A 全绿：`cargo check` + `cargo test` + `cargo clippy --all-targets`；
      验证 —— 输出零告警零新增失败
- [x] 5.2 列 B 全绿：`cargo test --features gpui-support` +
      `cargo clippy --all-targets --features gpui-support`；验证 —— 输出零告警零新增失败
- [x] 5.3 `openspec validate trust-visibility-and-approve --strict` 通过

## Workflow follow-up

- 归档时把 `project-trust` 新能力写入 `openspec/specs/`，并同步 `host-session-api` 的
  修改需求。
