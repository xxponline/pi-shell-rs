# Proposal

## Why

macOS 上测试假件 `fake-pi` 的**拷贝式 spawn** 会被内核 AMFI 间歇性判为签名无效而
SIGKILL（崩溃报告实录：`EXC_CRASH / SIGKILL (Code Signature Invalid)`；系统日志：
`AMFI: ... Unrecoverable CT signature issue, bailing out.`），子进程在 `main()` 之前
即死、无任何输出，导致 `cargo test` 与 `cargo test --features gpui-support` 出现约
1~3% 的随机失败（`tests/fake_pi`、`gpui_agent::terminal`、`probe::scenario` 用例均
有中招记录），双列门禁的"零新增失败"验收不可信。

实测根因（微基准 8 线程 × 100 次：原地覆盖 58.6% 失败，其余模式 0%）：
`std::fs::copy` 对目标文件是**原地截断重写**；当目标此前已被 exec 过（AMFI 对该
inode 已有校验缓存），在多线程并发下再次 exec，AMFI 间歇性给出无效判定。必须
"原地重写已执行过的文件" + "并发"两个条件同时成立。

## What Changes

- 三处拷贝 helper 改为**拷到同目录临时名 + `fs::rename` 原子替换**，让每次 spawn
  拿到的都是**从未被执行过的新 inode**（微基准实测 0/800 失败）：
  - `src/test_util.rs::copy_fake`（库单测轨）
  - `tests/common/mod.rs::copy_fake`（集成测试轨）
  - `tests/fake_pi.rs::run_with` 的 `copy: Some(dir)` 分支（fake-pi 自身行为单测）
- 消除 stub 目录跨用例复用：`src/gpui_agent/terminal.rs` 测试中 `tool_call`、
  `tool_edit` 两个区分名各被两个用例共用（同名 → 同目录 → 后者覆盖前者已执行的
  拷贝件），改为每用例唯一名
- 保留并精简失败取证诊断（子进程被信号杀死时打印退出码/信号/stderr/耗时；正常
  路径静默），为下次同类问题留现场
- 不引入 `codesign` 重签名（macOS 专属、每次 +20ms、Windows 需分叉）、不做
  SIGKILL 重试（掩盖问题且要动生产 spawn 路径）、不串行化测试（拖慢 740 个并行
  用例且挡不住跨进程）
- **BREAKING**：无。纯测试面修复，产品代码路径与对外行为零改动

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

（无）

本 change 是测试基础设施缺陷修复，不改变任何规格层可观察行为，`.openspec.yaml`
已设 `skip_specs: true`（与前例 `fix-windows-test-fake-pi` 同例）。

## Impact

- 受影响代码（均在测试面，不触碰 `src/session/*`、`src/rpc/*`）：
  - `src/test_util.rs`（`copy_fake` 拷贝实现）
  - `tests/common/mod.rs`（`copy_fake` 拷贝实现）
  - `tests/fake_pi.rs`（`run_with` 拷贝分支 + 失败诊断）
  - `src/gpui_agent/terminal.rs`（仅 `mod tests` 内两个重复 stub 名）
- 不改 `src/bin/fake_pi.rs` 行为（假件语义、D4 模式表、旁挂 `behavior.json` 契约
  全部保持）
- 平台：修复针对 macOS AMFI；`fs::rename` 在 Windows/Linux 同样可用，Windows 既有
  平台失败集合不新增（`fix-windows-test-fake-pi` 口径）
- 依赖/构建：无新增依赖、无新增外部命令调用
- 验收口径：双列门禁（列 A / 列 B `--features gpui-support`）+ 重复全量跑零失败
