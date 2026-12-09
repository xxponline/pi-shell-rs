# Design

## Context

119/215 个失败全部源于"测试假件 = `#!/bin/sh` 脚本"这一 Unix 假设
（取证见 proposal.md - Why）。现有假件 5 类语义、~14 个构造点：

```
echo-id      wait/embed/commands/mod/gpui-terminal/thread_budget/rpc-client
             （读行 → sed 抽 id → 回 success，部分特判 get_state 回 sessionFile）
replay       rpc/process、rpc/client、probe scenario（吐固定行/乱序 id/事件混排）
record       embed pwd.txt、工具注入 argv+env dump、wait recv.log
dummy        host_api:331、mod.rs:11006 直接 spawn("/bin/sh")（只要活着读 stdin）
emit/edit    clipboard 假后端（pbpaste/wl-paste/osascript 固定输出）、
             external_editor 假编辑器（改写临时文件 + 退出码）
```

spawn 链：`RpcClient::spawn_with(bin, extra_args, cwd, env)` →
`<bin> --mode rpc <extra_args>`；clipboard 走 `Command::new("pbpaste")`
+ PATH 注入；editor 走 `Command::new(program)` 单路径无参。

## Goals / Non-Goals

**Goals:**
- Windows 双列 `cargo test` 失败归零，恢复 AGENTS.md"全绿"字面口径。
- 单一 Rust 假件二进制跨平台，无 shell 依赖；测试代码删掉全部
  `#[cfg(unix)] chmod` 分支。
- 迁移后既有断言语义不变（同一批测试、同一断言，只换假件供给方式）。

**Non-Goals:**
- 不改任何生产 spawn 语义（`rpc/process.rs` 的 `--mode rpc` 协议、
  PATHEXT 解析均不动）。
- 不做 Unix 上的 shell 脚本清理之外的产品代码重构。
- 不处理 `cargo test --lib` 单跑时假件缺失的自动构建（见 Risks）。

## Decisions

**D1：独立 bin target `fake-pi`（`src/bin/fake_pi.rs`），不用"测试二进制
自 re-entry"方案。**
备选（曾认真考虑）：测试 spawn `current_exe()` + `--exact <专用 test>`
+ env 触发假件循环——免新增 target，但 libtest 的 `running 1 test` /
`test xxx ...` 头尾行会混入 RPC stdout，污染 recv.log 断言与 verbatim
事件序列，且 test 永不结束导致 harness 输出不可控。独立 bin 输出干净、
语义直观。`[[bin]]` 惰性成本：release 也多编一个 ~几 KB 的小 bin，
不被 `default-run` 引用，可接受。显式声明 `[[bin]] name = "fake-pi"`
（与 `probe`/`pi-shell-gpui` 并列，`test = false` 避免给它跑 harness）。

**D2：行为接口 = CLI 参数优先、旁挂 `behavior.json` 兜底。**
- 直接 spawn（有 extra_args 通道）：`--behavior <mode>` + 模式旗标
  （`--fake-log <path>`、`--fake-session <path>`、`--fake-emit <text>`…）。
  `--mode rpc` 由 transport 固定拼接——fake-pi 忽略未知参数即可。
- **拷贝式 spawn**（clipboard 按名找 `pbpaste`、editor 拿单路径）无法
  注入参数：测试把 fake-pi **复制**为 `<dir>/pbpaste.exe` 等，并在同目录
  写 `behavior.json`；fake-pi 用 `current_exe()` 的兄弟文件解析。
  解析顺序：CLI `--behavior` > 兄弟 `behavior.json` > 默认 `echo`。
  **不用进程环境变量**传行为——clipboard/editor 测试无全局锁，env 会
  在并行测试间串扰；旁挂文件天然每测独立。
- Windows 下 CreateProcess 对无扩展名按名搜索会补 `.exe`，PATH 注入的
  `pbpaste` 能命中 `pbpaste.exe`（与 `find_pi_on_path` 的
  PATHEXT 认知同源，实现时以实测为准，见 tasks 3.3）。

**D3：定位方案双轨。**
- 集成测试（`tests/`）：`env!("CARGO_BIN_EXE_fake-pi")`（cargo 保证
  `cargo test` 先构建 bin）。
- 单测（`src/` 内，占大头）：`current_exe()` 上跳两级
  （`target/{profile}/deps/xxx` → `target/{profile}/`）拼 `fake-pi(.exe)`；
  落空时 panic 并打印修复指引（"跑完整 `cargo test` 而非 `--lib`，
  或先 `cargo build --bin fake-pi`"）。
- 共享 helper：`src/test_util.rs`（`#[cfg(test)] pub(crate) mod`，覆盖
  全部 src 单测）+ `tests/common/mod.rs`（集成测试标准模式，重复
  ~15 行可接受）。

**D4：行为模式表（覆盖 5 类语义）。**

| mode | 语义 | 迁移来源 |
|---|---|---|
| `echo` | 读行→抽 id→回 success（`data` 默认 `{}`） | echo-id 类 7+ 构造点 |
| `stateful` | 同 echo，但 `get_state` 回 `sessionFile`（`--fake-session`） | embed get_state 特判、gpui 终端 |
| `replay` | 逐行吐 `--fake-file` 中的固定应答（支持 `{{id}}` 占位） | rpc/process、rpc/client、probe 静态序列 |
| `reverse` | 攒批后按到达逆序回 id（probe 乱序路由专用） | probe scenario |
| `emit` | 打印 `--fake-emit`/旁挂文本（可含 `\n`/BOM 字节）后退出 | clipboard 各后端、空输出 |
| `drain` | 只读 stdin 到 EOF，不应答不退出循环外 | 两处 `spawn("/bin/sh")` |
| `edit` | 按旁挂 `op` 变换 argv[1] 文件（append/overwrite/BOM）+ 退出码 | external_editor 4 个 body |

record 类（recv.log / pwd.txt / argv+env dump）**不是独立 mode**，是
`echo`/`stateful` 的正交旗标（`--fake-log`、`--fake-pwd`、
`--fake-dump <path>`）——与现有脚本"顺手记录再应答"的结构一一对应。

**D5：迁移按模块分批，断言零改动。**
每个构造点 helper 换实现、签名尽量不变（如 `write_stub()` 仍返回可
spawn 的路径），调用点仅在需要传行为参数时改。`mod.rs:10080` 的
`starts_with("BEFORE /")` 单独改为平台无关断言（`Path::new(...).is_absolute()`
+ 文件存在性已有断言兜底）。probe 的复杂脚本逐个映射到 `replay`/`reverse`，
映射不清的（事件与响应混排）允许新增专用 mode——模式表是开放集。

## Risks / Trade-offs

- [`cargo test --lib` 单跑找不到 fake-pi] → D3 落空 panic 带修复指引；
  AGENTS.md 命令本就是全量 `cargo test`，不受影响。
- [拷贝 exe 每测几十 KB × 并发] → temp 目录测试后清理已有惯例
  （`remove_dir_all`），成本可忽略。
- [`pbpaste` 无扩展名搜索是否真补 `.exe` 未实测] → tasks 3.3 先做
  探针验证再迁移 clipboard；若不成立，退路是 helper 直接生成
  `.cmd` 包装（仅此一处，不回退整体策略）。
- [probe 乱序/混排脚本难以一一映射] → 模式表开放（D4 注），迁移时
  允许新增 mode；以"该测试断言不变且通过"为唯一验收。
- [迁移面 14 处漏一处] → 最终双列全量全绿是硬验收，漏迁即红，
  编译器与测试共同兜底。
- [测试运行时长变化] → Rust 假件启动更快，预期净下降；不设硬指标，
  实测记录在 tasks 4.4。

## Migration Plan

按模块分批迁移（rpc → app → gpui → 集成测试 → 杂项断言），每批
`cargo test` 对应模块绿后再进下一批；全部完成后双列全量验收。
回滚即 revert——测试基础设施无数据/协议迁移。

另有一处**跨界回收**：`fix-resume-list-cwd-scope` 3.2 在
`gpui_agent/terminal.rs` 的 `session_cwd_injection_stores_normalized_anchor`
上留了 `#[cfg_attr(windows, ignore)]`（假 pi 为 .sh 时 Windows 无法
spawn）。它依赖 `gpui write_stub` 迁移，故随 3.1 同批删除，不计入
14 处构造点；删除动作与核验分别在 tasks 3.1 / 4.2。

## 实现期修订（D4 开放集落地记录）

- **新增 `exec` 模式**：`embed` 的 bun 假件原本要 `#!/bin/sh` 包一层
  `exec bun fake-pi.ts <manifest>`（pi 固定传 `--mode rpc`，bun 脚本解析
  不了），改为 `mode: exec` + `program`/`exec_args`（固定参数、不透传），
  实现后全仓零 shell 残留。
- **新增 `--fake-stderr`**：`stderr_is_separate_from_stdout` 要往 stderr 写
  一行（原脚本 `>&2`），emit/replay 启动时打一段 stderr 原文。
- **规则字段 `silent` / `text` / `when_argv`**：`reply: Option<Value>` 无法
  表达“显式不回”（serde 把 JSON null 解成 `None`），故用 `silent: true`；
  emit 模式的 stdout 原文用 `text`（与 RPC 事件行 `emit` 区分）；`when_argv`
  支撑 clipboard 按参数分支（原 `$1`/`$*` case）。
- **D3 双轨补充**：`src/bin/probe/scenario.rs` 的测试在 bin target 里，编译
  lib 时 `cfg(test)` 关闭、拿不到 `test_util`，按 design 既定的“重复 ~15 行
  可接受”自带一份同构 helper。
- **`--fake-dump` 拆成两个旗标**：`--fake-dump`（argv 逐行 + 桥环境，embed
  argv 断言）与 `--fake-dump-env`（仅桥环境，`spawn_with_injects_child_env`
  断言单行 `ADDR|TOKEN`）格式不同，合一个会破坏既有断言。
- **迁移暴露的既有 spec 缺口**：跨条目拖选复制在 Windows 上拿不到剪贴板
  （拖选挪走输入焦点 + cmd-c 分支被焦点闸门拦住），按既有 spec「跨条目
  选区」把该分支提到闸门之前——详见 tasks「范围外发现」与 proposal
  What Changes。

## Open Questions

（无——bin target、行为接口、定位方案、模式表均已定案；
`pbpaste` 搜索行为留作实现期探针，已有退路。）
