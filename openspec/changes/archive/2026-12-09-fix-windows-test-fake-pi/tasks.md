# Tasks

## 1. fake-pi 二进制与定位 helper

- [x] 1.1 `Cargo.toml` 声明 `[[bin]] name = "fake-pi"`（`src/bin/fake_pi.rs`，
      `test = false`，D1）；实现参数解析（`--behavior` + 旗标，忽略
      `--mode rpc` 等未知参数）与兄弟 `behavior.json` 兜底解析（D2
      顺序：CLI > 旁挂 > 默认 echo）——验证：`cargo build --bin fake-pi`
      成功，手动 `echo '{"id":"1"}' | fake-pi --behavior echo` 回
      success 行
- [x] 1.2 实现 `echo` / `stateful`（get_state 特判 sessionFile）/ `replay`
      （`{{id}}` 占位）/ `drain` / `emit` / `edit`（append/overwrite/BOM
      + 退出码）六模式 + record 正交旗标（`--fake-log`/`--fake-pwd`/
      `--fake-dump`）——验证：fake-pi 自带单测（各模式一行入一行出的
      快照断言）全绿
- [x] 1.3 实现 `reverse` 模式（攒批逆序回 id，probe 专用，D4）——验证：
      对应 probe 乱序用例的输入序列回放断言全绿

      > `cargo test --bin probe` 10/10 绿（`routes_responses_by_id_out_of_order`
      > 等 4 个场景用例迁移后断言零改动）；reverse 自身的逆序断言在
      > `tests/fake_pi.rs::reverse_replies_batch_in_reverse_arrival_order`。
- [x] 1.4 定位 helper 双轨（D3）：`src/test_util.rs`（`#[cfg(test)]`，
      `current_exe()` 上跳两级拼路径 + 落空 panic 带修复指引）与
      `tests/common/mod.rs`（`CARGO_BIN_EXE_fake-pi`）——验证：
      两侧各一个冒烟测试取到路径且可 spawn

## 2. 迁移 rpc / app 层 echo-id 与 replay 构造点

- [x] 2.1 `rpc/process.rs write_fake`、`rpc/client.rs` 各假件 → `replay`/
      `echo`——验证：`cargo test --lib rpc::` 全绿（含乱序、verbatim
      非 JSON 行用例，断言不改）

      > 36/36 绿：`fake_pi_replays_lines_over_transport`（静态序列含非
      > JSON 行）走 `replay`，`spawn_with_injects_child_environment` 走
      > `--fake-dump-env`，`stderr_is_separate_from_stdout` 走 `emit` +
      > `--fake-stderr`（新增的分流旗标），client 三用例走 `echo` 规则/
      > `drain`。
- [x] 2.2 `wait.rs fake_pi`（recv.log 旗标）、`commands.rs ctx`、
      `mod.rs stub_pi`、`host_api.rs:331` 与 `mod.rs:11006` 的
      `spawn("/bin/sh")` → `drain`——验证：`cargo test --lib app::wait
      app::commands app::host_api` 全绿
- [x] 2.3 `embed.rs` 三个假件（pwd 记录、argv+env dump、get_state 特判）
      → `stateful` + record 旗标——验证：`cargo test --lib app::embed`
      全绿，pwd.txt/dump 内容断言不改

## 3. 迁移 gpui / probe / 拷贝式 spawn

- [x] 3.1 `gpui_agent/terminal.rs write_stub`、`gpui_agent::actor` 假件、
      `tests/thread_budget.rs write_stub` → `echo`/`stateful`——验证：
      `cargo test --features gpui-support --lib gpui_agent` 全绿；
      **同批删掉** `src/gpui_agent/terminal.rs` 中
      `session_cwd_injection_stores_normalized_anchor` 上的
      `#[cfg_attr(windows, ignore = ...)]` 及其上方那段 Windows 专用
      `///` 注释（`fix-resume-list-cwd-scope`
      3.2 留下的，注释与属性均写明“假件迁移后删掉下面这行”）——验证：
      删后该用例在 Windows 上真实执行并全绿（不再是 ignored）
- [x] 3.2 `probe/scenario.rs fake_pi` 各脚本 → `replay`/`reverse` 映射
      （映射不清的按 D4 注允许新增 mode，改 fake-pi 不改断言）——验证：
      `cargo test --bin probe`（或其测试目标）全绿
- [x] 3.3 **探针**：验证 Windows CreateProcess 无扩展名按 PATH 搜索补
      `.exe`（拷 fake-pi 为 `pbpaste.exe` + PATH 注入能否被
      `Command::new("pbpaste")` 拉起）——验证：探针测试通过；若不成立
      按 design 退路改 `.cmd` 包装并记录

      > **实测成立**：`path_lookup_finds_copied_backend_by_extensionless_name`
      > 通过——Windows CreateProcess 按 PATH 查找无扩展名程序时补 `.exe`，
      > **无需 `.cmd` 包装退路**（clipboard/editor 全部走拷贝 exe + 旁挂
      > behavior.json）。
- [x] 3.4 `clipboard.rs fake_backend` → 拷贝 exe + 旁挂 `behavior.json`
      （`emit` 模式，含空输出/多行/base64 样本）；`external_editor.rs
      fake_editor` → `edit` 模式 4 个 body 映射——验证：
      `cargo test --lib app::clipboard app::external_editor` 全绿，
      断言不改

## 4. 杂项断言与双列全量验收

- [x] 4.1 `mod.rs:10080` POSIX 路径断言改平台无关（`is_absolute()`，
      proposal 已列）——验证：`paste_chain_image_text_and_empty` 双平台
      概念上均成立，Windows 上通过
- [x] 4.2 清点：全仓 `#!/bin/sh` 与 `spawn("/bin/sh")` 测试残留归零，
      `#[cfg(unix)] chmod` 分支随迁移删除——验证：`rg '#!' src tests`
      结果代码零 shebang（仅剩 `#![cfg(...)]` 属性与注释里的举例）；
      `rg 'bin.sh'` 零命中（不写前导 `/`，避免 MSYS 把模式当路径改写）；
      `#[cfg(unix)]` 全仓 0 处；且 `rg 'fix-windows-test-fake-pi' src`
      零命中（3.1 的 ignore 属性与同段 Windows 注释已同批删净）
- [x] 4.3 列 A 全量：`cargo check` + `cargo test` + `cargo clippy
      --all-targets`——**恢复字面口径：测试全绿零失败**（本 change 的
      存在意义），clippy 零告警

      > **2026-12-09 实测**：`cargo check` 通过；`cargo test` **584 passed
      > / 0 failed**（lib 560 + fake-pi 自测 10 + 集成 11 + 3，另有 5
      > 个 live 用例按设计 ignored）；`cargo clippy --all-targets` **0
      > 告警**。基线 120 个失败全部消失（零新增）。
- [x] 4.4 列 B 全量：`cargo test --features gpui-support` +
      `cargo clippy --all-targets --features gpui-support`——同口径全绿；
      顺带记录测试总耗时（对比迁移前 11.6s/12.1s，design 预期净下降）

      > **2026-12-09 实测**：**740 passed / 0 failed**（lib 710 + 集成
      > 4 + 其余同列 A），clippy **0 告警**；基线 215 个失败全部消失。
      > 耗时：列 A lib 14.9s、列 B lib 29.7s——**较基线上升**，如实
      > 记录：基线的 11.6/12.1s 是“120/215 个用例在 spawn 阶段即失败
      > 退场”的假快时长，迁移后每个用例真起 fake-pi 进程并跑完断言，
      > 且新增 fake-pi 自测 11 例；design 的“净下降”前提在基线上不
      > 成立，比较无效。
- [x] 4.5 实机复核：AGENTS.md 提交前双列命令在本机（Windows）
      逐条跑通——验证：两列命令输出零失败，"双列全绿"契约首次在
      Windows 上真实达成

      > 逐条：`cargo check` ✓、`cargo test` ✓、`cargo clippy --all-targets`
      > ✓、`cargo test --features gpui-support` ✓、`cargo clippy
      > --all-targets --features gpui-support` ✓——五条全零失败/零告警。

## 范围外发现（已随本 change 修掉，留档）

- **跨条目拖选复制在 Windows 上拿不到剪贴板**（用例
  `cross_entry_drag_both_directions_copy_all_selected_text`，基线即失败，
  但基线死在 spawn 阶段，迁移后才暴露真实原因）：拖选起点落在消息文本时
  点击本身会把焦点从输入行挪走，而 cmd-c 复制分支被外层“输入行持有焦点”
  闸门拦住 → 选区在手却复制不了。既有主规格 `gpui-agent-terminal` 的
  「输出区可选中可复制 · 跨条目选区」场景**未给复制加焦点前置条件**，故
  按该场景把 cmd-c 分支提到焦点闸门之前（选区为空仍放行，不影响其它键
  路由）；未改任何 spec 条文，`skip_specs: true` 仍成立。若不接受该行为
  变更，revert `src/gpui_agent/terminal.rs` 拦截层那一段即可（该用例会
  重新变红）。

## Workflow follow-up

- 本 change 无 delta specs（`skip_specs: true`），归档时无需同步主规格；
  走 `/opsx-archive fix-windows-test-fake-pi`。
