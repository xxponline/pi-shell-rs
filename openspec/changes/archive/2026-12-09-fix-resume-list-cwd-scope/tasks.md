# Tasks

## 1. sessions 层：作用域参数化（纯函数 + 单测）

- [x] 1.1 `src/app/sessions.rs` 新增 `project_sessions_dir_at(cwd: &Path)`与 `list_current_sessions_at(cwd: &Path)`（D2），原零参函数改为
      `current_dir()` 包装且行为不变——验证：既有 `project_dir_uses_cwd_subfolder_for_default_root`
      等测试不改断言即通过
- [x] 1.2 `filter_by_cwd` 比较目标参数化并按 D4 canonicalize 归一
      （大小写/尾分隔符/盘符）——验证：新增单测「注入 `d:\proj` 与
      header `D:\proj` 判等」「不同目录判不等」全绿
- [x] 1.3 `project_sessions_dir_at` 直测覆盖默认根子目录派生与自定义根
      过滤两分支在**注入 cwd ≠ 进程 cwd** 时指向注入值——验证：
      `cargo test --lib app::sessions` 全绿

## 2. App 槽位与消费方接线

- [x] 2.1 `App` 增加 `session_cwd: Option<PathBuf>` 字段 + setter +
      `session_cwd()` 读取器（`None` = 回退进程 cwd，D1/D4）——验证：
      `cargo check` 通过，默认构造下既有测试全绿
- [x] 2.2 选择器链接线：`open_session_selector` 的异步闭包与
      `request_delete_session`、`/import` 目标目录（`mod.rs:2130/2675`）
      改用 `session_cwd()` 锚点——验证：新增用例「注入 cwd ≠ 进程 cwd 时
      /resume 列出注入项目会话、删除校验以注入项目目录为父」全绿
- [x] 2.3 `HostApi` 加 `session_cwd` builder setter（不改 `new` 签名，
      D3），`list_session` 的 `None` 分支改用锚点——验证：既有
      `list_session_matches_selector_source_and_carries_id` 不改即过

## 3. 注入点（embed + gpui 两形态）

- [x] 3.1 embed：`EmbeddedApp::spawn` 在 `App::new()` 后注入
      `config.cwd`，`embed.rs:172/425` 两处 `HostApi` 构造同步传入——
      验证：新增用例「`EmbedConfig.cwd = temp_dir` 而进程 cwd 为别处时，
      `list_session` 与选择器同指 temp_dir 项目」全绿
- [x] 3.2 gpui：`window.rs::run_with` 构造组件后注入 `opts.cwd`
      （Takeover/Host 两路径同一注入点，D3），注入前统一 canonicalize
      （相对 `--cwd` 归一为绝对路径）——验证：`cargo test --features
      gpui-support --lib gpui_agent::window`（或就近窗口测试）新增
      「`--cwd` 注入后 `state.app.session_cwd` 等于规范化值」断言全绿

      > 实现：`GPUIAgentTerminal::set_session_cwd` → `App::set_session_cwd`
      > （规范化在 App 侧，相对路径绝对化）；用例
      > `session_cwd_injection_stores_normalized_anchor` 在
      > `gpui_agent::terminal::tests`。**Windows 上暂时 `ignore`**（原因写在
      > 属性里）：本模块假 pi 为 `.sh`，spawn 即 os error 193；待 change
      > `fix-windows-test-fake-pi` 迁移假件后删掉该行即恢复执行。
- [x] 3.3 漏接清点：grep 全部 `project_sessions_dir()`/`list_current_sessions()`
      零参调用点，逐一确认属"进程 cwd 语义"（保留）或"会话 cwd 语义"
      （改锚点）——验证：清单写入本任务注释，无未归类调用点

      > **清点结果**（全部归为"进程 cwd 语义（回退）"，无需改锚点）：
      > - `host_api.rs:151` `list_session` 的 `None` 分支 = D4 回退链
      > - `host_api.rs:387` 既有测试的比较基准（同一零参函数，自洽）
      > - `mod.rs:2043` 选择器闭包 `None` 分支 = 回退
      > - `mod.rs:2169`/`2175` 删除校验与刷新列表 `None` 分支 = 回退
      > - `mod.rs:2720` `/import` 目标目录 `None` 分支 = 回退
      > - `mod.rs:9071` `/import` 测试的复核基准（App 未注入锚点）
      > - `sessions.rs:78/131/530` 零参包装自身与 `list_sessions_json` 内部
      >
      > 会话 cwd 语义的四处消费方（选择器、宿主 `list_session`、删除
      > 校验、`/import` 目标目录）均已接 `session_cwd()` 锚点。

## 4. 同源断言与双列验收

- [x] 4.1 D5 回归钉子：新增锚点敏感测试「注入 cwd ≠ 进程 cwd 下，
      `HostApi::list_session` == `/resume` 选择器集合且指向注入项目」——
      验证：该测试在人为改回进程 cwd 语义时会失败（防退化自证）
- [x] 4.2 列 A：`cargo check` + `cargo test` + `cargo clippy --all-targets`
      ——验收口径与既有 change 一致：clippy 零告警、失败集合与基线 diff
      零新增（假 pi `.sh` 平台失败见 change `fix-windows-test-fake-pi`）

      > **实测**（改动前后各跑一遍全量，比对失败测试名集合）：
      > 列 A 失败集合与基线**逐条相同（120 条全为 `.sh` 平台失败，零新增）**；
      > 新增 8 个单测全部绿；`cargo check` / `clippy --all-targets` 零告警。
- [x] 4.3 列 B：`cargo test --features gpui-support` +
      `cargo clippy --all-targets --features gpui-support`——同口径零新增

      > **实测**：列 B 失败集合与基线**零新增**（1 ignored = 3.2 的 gpui
      > 用例；集合 diff 仅差基线里本就 flaky 的
      > `layout_cache::bench_streaming_tail_under_budget`）；clippy 零告警。
- [x] 4.4 实机冒烟：`pi-shell-gpui --cwd D:\pi-shell-rs` 从别的目录启动
      → `/resume` 列出 `--D--pi-shell-rs--` 会话；不带 `--cwd` 启动行为
      与改前一致——验证：两场景截图或口述确认

      > **已完成**（场景①：从 `C:\Users\xxpon` 启动并带 `--cwd`，窗口内
      > 输入 `/resume` 后用户目视确认列表正常——`--D--pi-shell-rs--` 项目
      > 的 4 条会话；诊断日志同时记到 `overlay open session selector`）。
      > 场景②（不带 `--cwd` 的回退）另用真实 pi 无头验证（与窗口同一条
      > spawn→HostApi 链路）：注入临时 cwd 时 `list_session = []`（不列
      > 启动目录的 4 条）、不注入时列出 `--D--pi-shell-rs--` 的 4 条，
      > 回退行为与改前一致。

## Workflow follow-up

- 实现完成后跑 `openspec validate fix-resume-list-cwd-scope --strict`。
- 归档走 `/opsx-archive`（同步两条 delta 到主规格）。
