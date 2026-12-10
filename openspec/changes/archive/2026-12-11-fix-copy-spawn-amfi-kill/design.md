# Design

## Context

见 proposal.md「Why」的问题陈述与实测数据。这里只补实现层面的现状约束：

- 拷贝式 spawn 共三处实现，**刻意各自一份**（`src/test_util.rs` 是 `#[cfg(test)]`
  的 `pub(crate)` 模块，bin target 与 `tests/` 拿不到；`tests/common/mod.rs` 与
  `tests/fake_pi.rs` 各带同构 helper，`fix-windows-test-fake-pi` design D3 定的轨），
  三处都是 `std::fs::copy(源, 目标)` **原地截断写**。
- 拷贝目标路径带语义，不能随意改名：
  - `copy_fake(dir, name, behavior)` 的 `name` 被按名查找依赖（clipboard 的
    `pbpaste`/`pbcopy`、假编辑器 `ed`）；
  - 旁挂 `behavior.json` 必须与可执行件**同目录**（`fake-pi` 用
    `current_exe().parent()` 找它），所以 exe 不能搬进新子目录。
- stub 目录名是 `gpui-term-{name}-{pid}`（`write_stub`/`open_focused`），进程内
  pid 固定 → **区分名重复即目录复用**。当前 `tool_call`、`tool_edit` 各被两个用例
  共用（4507/8357、8454/8586），后者会覆盖前者已执行的拷贝件。
- `tests/fake_pi.rs::run_with` 的 `copy: Some(dir)` 分支在同一目录连拷两次
  （sibling 用例：先按旁挂跑、再 `--behavior echo` 覆盖跑），6 次抓到的失败全部
  落在第二次。
- 三处失败均在子进程 `main()` 之前发生（`--fake-pid` 文件未落、stderr 空、
  `signal=9`、`elapsed=0ms`），故任何"读不到应答就重试"的方案都只能事后补救。
- 现有工作区已有一份未提交的取证诊断（`tests/fake_pi.rs`：失败路径打
  code/signal/stderr/耗时），本 change 会把它收编为正式实现的一部分。

## Goals / Non-Goals

**Goals:**

- 每次拷贝式 spawn 拿到的可执行件都是**从未被 exec 过的新 inode**（充分条件，
  微基准实测 0/800）。
- 保留被测语义：目录、文件名、旁挂 `behavior.json` 位置、CLI 参数一律不变。
- 消除用例间 stub 目录复用这一隐患（防御纵深）。
- 留住失败现场诊断，且正常路径零噪音。
- 验收可复现：双列门禁 + 重复全量跑零失败 + 失败集合与基线 diff 零新增。

**Non-Goals:**

- 不修两条已确认**与本题无关**的 flake：`probe::scenario::tests::
  timeout_fails_and_preserves_records`（超时时序）、`gpui_agent::terminal::tests::
  streaming_overlay_key_priority`（键位时序）——各另开 change。
- 不改 `fake-pi` 自身行为（D4 模式表、旁挂/CLI 合并顺序、占位符语义）。
- 不动产品 spawn 路径（`rpc::process`、`RpcSession::spawn`）与任何 `src/session/*`、
  `src/rpc/*`。
- 不做 `codesign` 重签名、不做 SIGKILL 重试、不串行化测试（理由见 D1）。
- 微基准探针（本次排查用的 `/tmp/amfi_probe.rs`）**不入库**；结论以本 design 的
  数据表与回归用例承载。

## Decisions

### D1 用「拷到临时名 + `fs::rename` 原子替换」，不用其它四条路

| 方案 | 微基准结果 | 否决/采纳理由 |
|---|---|---|
| 原地覆盖（现状） | 8 线程 468/800 失败 | 缺陷本体 |
| 每次新文件名 | 0/800 | **否**：文件名有语义（`pbpaste`/`ed`），且 sibling 用例要求 exe 与 `behavior.json` 同目录，改名/搬目录都会改变被测语义 |
| `codesign --force --sign -` 重签名 | 0/800 | **否**：macOS 专属子进程（每次 +20ms）、Windows 需 `cfg` 分叉、引入外部命令依赖 |
| 检测到 SIGKILL 后重拷重试 | 未测 | **否**：掩盖问题；`RpcSession::spawn` 是生产路径，重试要么动生产码要么散落在各用例 |
| 全局串行化 copy+exec | 0/800 | **否**：拖慢 740 个并行用例，且挡不住跨进程并发 |
| **临时名 + `rename`（采纳）** | **0/800** | 新 inode（充分条件）、路径与名字不变、跨平台、零新依赖 |

### D2 临时文件放同目录、带点前缀，`rename` 直接覆盖目标

- 临时名 `<dir>/.<目标名>.tmp-<纳秒时间戳>`：同目录才能 `rename`（跨设备不可
  rename）；点前缀避免被按名查找的 helper 误认成真件。
- 目标已存在时 `fs::rename` 原子替换（Unix 上旧 inode 被 unlink，仍被进程持有的
  执行中进程不受影响）。
- Windows：`fs::rename` 覆盖已存在目标要求其未被占用；现有用例一律**先等子进程
  退出再二次拷贝**，满足该条件；若将来出现占用，Windows 会显式报错——比 macOS
  静默被杀更早暴露，属可接受的行为差异。
- 三处 helper 各自实现同一段 4 行逻辑（保持 `fix-windows-test-fake-pi` D3 的
  「同构、各自一份」结构），**不**新建共享模块。

### D3 stub 区分名按用例唯一名化，而不是给 `write_stub` 自动加随机后缀

- 采纳：只改 4 个重复调用点的名字（`tool_call` → 各自用例语义名；`tool_edit`
  同理），一眼可读、与用例名对应。
- 否决：在 `write_stub`/`copy_fake` 内部自动拼随机后缀——虽然能一劳永逸，但会让
  「同名即同目录」的隐式约定失效、路径类断言与人工排查（看 temp 目录名定位用例）
  变难；且 D1 落地后目录复用本身已不再致命，此处只需消除已知重复。

### D4 诊断只在失败路径输出

- 触发条件：stdout 为空 **或** 子进程被信号终止（`ExitStatus::signal()`，
  `#[cfg(unix)]`，非 unix 恒 `None`）。
- 输出：exe 路径、argv、退出码、信号、stdout 长度、耗时、stderr 全文。
- 去掉无条件的 `[fake-pi spawn] pid=…` 行（排查期产物，正式实现不需要）。
- `sibling` 用例的两处解析断言保留「带 stdout/code/现场」的 panic 文案（比
  `expect("合法应答")` 多打出现场），并保留 `--fake-pid` 现场取证参数。

### D5 回归守门用「inode 必须变化」的确定性断言，不靠概率

- 在 `src/test_util.rs` 与 `tests/fake_pi.rs` 各加一条单测：同一目标路径连续拷贝
  两次，断言第二次的 `st_ino` 与第一次不同、且内容一致（`#[cfg(unix)]` 才断言
  inode；非 unix 只断言内容，AMFI 问题本就只在 macOS）。
- 这条断言能直接抓住「退回 `fs::copy` 原地写」的回归，不依赖 1~3% 的偶发复现。

## Risks / Trade-offs

- [rename 在 Windows 对被占用目标会失败] → 现状用例均「先 wait 再拷」；若未来
  出现并发占用，Windows 显式报错，比 macOS 静默 SIGKILL 更早暴露
- [旧 inode 在仍有进程持有时短暂双份（~1.5MB）] → 测试目录按 pid/时间隔离、
  用例结束即清理，量级可忽略
- [拷贝与 rename 之间崩溃会留下 `.tmp-*` 残留] → 点前缀 + 目录本身按用例隔离；
  temp 目录泄漏是既有现象（本仓测试本就不保证清理），不新增清理义务
- [AMFI 行为可能随 macOS 版本漂移] → 修复不依赖 AMFI 内部实现细节：新 inode 是
  充分条件，且有确定性 inode 断言守门
- [D1 只覆盖拷贝面；若产品侧将来出现「覆盖后 exec 同一路径」] → 已在 Non-Goals
  记录；`src/app/mod.rs` 的 `fs::copy` 拷的是会话数据文件（非 Mach-O），AMFI 不参与

## Migration Plan

无部署面。单 commit revert 即回滚；`.openspec.yaml` 与本 change 目录随归档迁移。
