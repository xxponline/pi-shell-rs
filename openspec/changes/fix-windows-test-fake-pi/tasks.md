# Tasks

## 1. fake-pi 二进制与定位 helper

- [ ] 1.1 `Cargo.toml` 声明 `[[bin]] name = "fake-pi"`（`src/bin/fake_pi.rs`，
      `test = false`，D1）；实现参数解析（`--behavior` + 旗标，忽略
      `--mode rpc` 等未知参数）与兄弟 `behavior.json` 兜底解析（D2
      顺序：CLI > 旁挂 > 默认 echo）——验证：`cargo build --bin fake-pi`
      成功，手动 `echo '{"id":"1"}' | fake-pi --behavior echo` 回
      success 行
- [ ] 1.2 实现 `echo` / `stateful`（get_state 特判 sessionFile）/ `replay`
      （`{{id}}` 占位）/ `drain` / `emit` / `edit`（append/overwrite/BOM
      + 退出码）六模式 + record 正交旗标（`--fake-log`/`--fake-pwd`/
      `--fake-dump`）——验证：fake-pi 自带单测（各模式一行入一行出的
      快照断言）全绿
- [ ] 1.3 实现 `reverse` 模式（攒批逆序回 id，probe 专用，D4）——验证：
      对应 probe 乱序用例的输入序列回放断言全绿
- [ ] 1.4 定位 helper 双轨（D3）：`src/test_util.rs`（`#[cfg(test)]`，
      `current_exe()` 上跳两级拼路径 + 落空 panic 带修复指引）与
      `tests/common/mod.rs`（`CARGO_BIN_EXE_fake-pi`）——验证：
      两侧各一个冒烟测试取到路径且可 spawn

## 2. 迁移 rpc / app 层 echo-id 与 replay 构造点

- [ ] 2.1 `rpc/process.rs write_fake`、`rpc/client.rs` 各假件 → `replay`/
      `echo`——验证：`cargo test --lib rpc::` 全绿（含乱序、verbatim
      非 JSON 行用例，断言不改）
- [ ] 2.2 `wait.rs fake_pi`（recv.log 旗标）、`commands.rs ctx`、
      `mod.rs stub_pi`、`host_api.rs:331` 与 `mod.rs:11006` 的
      `spawn("/bin/sh")` → `drain`——验证：`cargo test --lib app::wait
      app::commands app::host_api` 全绿
- [ ] 2.3 `embed.rs` 三个假件（pwd 记录、argv+env dump、get_state 特判）
      → `stateful` + record 旗标——验证：`cargo test --lib app::embed`
      全绿，pwd.txt/dump 内容断言不改

## 3. 迁移 gpui / probe / 拷贝式 spawn

- [ ] 3.1 `gpui_agent/terminal.rs write_stub`、`gpui_agent::actor` 假件、
      `tests/thread_budget.rs write_stub` → `echo`/`stateful`——验证：
      `cargo test --features gpui-support --lib gpui_agent` 全绿
- [ ] 3.2 `probe/scenario.rs fake_pi` 各脚本 → `replay`/`reverse` 映射
      （映射不清的按 D4 注允许新增 mode，改 fake-pi 不改断言）——验证：
      `cargo test --bin probe`（或其测试目标）全绿
- [ ] 3.3 **探针**：验证 Windows CreateProcess 无扩展名按 PATH 搜索补
      `.exe`（拷 fake-pi 为 `pbpaste.exe` + PATH 注入能否被
      `Command::new("pbpaste")` 拉起）——验证：探针测试通过；若不成立
      按 design 退路改 `.cmd` 包装并记录
- [ ] 3.4 `clipboard.rs fake_backend` → 拷贝 exe + 旁挂 `behavior.json`
      （`emit` 模式，含空输出/多行/base64 样本）；`external_editor.rs
      fake_editor` → `edit` 模式 4 个 body 映射——验证：
      `cargo test --lib app::clipboard app::external_editor` 全绿，
      断言不改

## 4. 杂项断言与双列全量验收

- [ ] 4.1 `mod.rs:10080` POSIX 路径断言改平台无关（`is_absolute()`，
      proposal 已列）——验证：`paste_chain_image_text_and_empty` 双平台
      概念上均成立，Windows 上通过
- [ ] 4.2 清点：全仓 `#!/bin/sh` 与 `spawn("/bin/sh")` 测试残留归零，
      `#[cfg(unix)] chmod` 分支随迁移删除——验证：`rg '#!/bin/sh' src
      tests` 仅剩非测试引用（如有）并逐条说明
- [ ] 4.3 列 A 全量：`cargo check` + `cargo test` + `cargo clippy
      --all-targets`——**恢复字面口径：测试全绿零失败**（本 change 的
      存在意义），clippy 零告警
- [ ] 4.4 列 B 全量：`cargo test --features gpui-support` +
      `cargo clippy --all-targets --features gpui-support`——同口径全绿；
      顺带记录测试总耗时（对比迁移前 11.6s/12.1s，design 预期净下降）
- [ ] 4.5 实机复核：AGENTS.md 提交前双列命令在本机（Windows）
      逐条跑通——验证：两列命令输出零失败，"双列全绿"契约首次在
      Windows 上真实达成

## Workflow follow-up

- 本 change 无 delta specs（`skip_specs: true`），归档时无需同步主规格；
  走 `/opsx-archive fix-windows-test-fake-pi`。
