# Tasks

## 1. App 统一 cwd 读取点

- [x] 1.1 `src/app/mod.rs` 的 `App` 新增 `effective_cwd(&self) -> PathBuf`
      （D1：`session_cwd()` 优先，`None` 回退 `std::env::current_dir()`，
      失败回退空路径），带中文三要素文档注释——验证：`cargo check` 通过，
      默认构造（`session_cwd = None`）既有测试全绿
- [x] 1.2 单测：`set_session_cwd(Some(dir))` 后 `effective_cwd()` 返回注入
      目录（含规范化），`None` 时返回进程 cwd——验证：新增用例通过

## 2. 补全调用点接线

- [x] 2.1 `open_path_completion`（`mod.rs:3567`）的
      `std::env::current_dir()` 改读 `self.effective_cwd()`（D2）——
      验证：`cargo test --lib app` 既有补全测试不改断言即通过
- [x] 2.2 `refresh_completion`（`mod.rs:3651`）的 base 改读
      `self.effective_cwd()`，`@` 补全与 force 路径续算共用同一 base
      （D2）——验证：同上

## 3. 注入锚点回归测试

- [x] 3.1 新增单测「注入锚点 ≠ 进程 cwd 时 Tab 路径补全列锚点目录」：
      临时目录建 `anchor-only.txt` 与 `launch-only.txt`，注入 anchor 后
      `open_path_completion(false, true)` 候选含前者不含后者（D4）——
      验证：新用例全绿
- [x] 3.2 新增单测「注入锚点 ≠ 进程 cwd 时 `@` 补全列锚点目录」：编辑器
      输入 `@` 后触发 `refresh_completion`，候选来自锚点目录（D4）——
      验证：新用例全绿
- [x] 3.3 端到端复跑嵌入形态注入链：`set_session_cwd` 注入后的组件补全
      候选来自锚点（仿 `session_cwd_injection_stores_normalized_anchor`）
      ——验证：`cargo test --features gpui-support --lib gpui_agent`
      相关用例全绿

## 4. 双列验收

- [x] 4.1 列 A：`cargo check && cargo test && cargo clippy --all-targets`
      全绿、零告警——验证：命令输出
- [x] 4.2 列 B：`cargo test --features gpui-support` +
      `cargo clippy --all-targets --features gpui-support` 全绿、零告警
      ——验证：命令输出
- [x] 4.3 `openspec validate fix-completion-cwd-scope --strict` 通过——
      验证：命令输出

## Workflow follow-up

- 归档后通知宿主仓（balabala-agent-gui）bump pi-shell-rs rev 并复跑打包
  形态 `@` / Tab 路径补全。
