# Tasks

## 1. 拷贝式 spawn 的原子替换（核心修复）

- [x] 1.1 `src/test_util.rs::copy_fake` 改为「拷到同目录点前缀临时名 +
      `fs::rename` 覆盖目标」（design D1/D2，中文注释写清为什么不能原地
      `fs::copy`）；同组落地守护断言：同一目标连续拷贝两次，`#[cfg(unix)]`
      断言 `st_ino` 变化且内容一致；验证：`cargo test --lib` 中该用例通过，
      且把实现改回 `fs::copy` 时该用例必红
- [x] 1.2 `tests/common/mod.rs::copy_fake` 同构改造（保持 D3「同构、各自一
      份」结构），并在集成轨补同款 inode 守护断言；验证：
      `cargo test --test fake_pi common`（含 `common_helper_resolves_and_spawns`
      冒烟）通过，inode 用例在退回 `fs::copy` 时必红
- [x] 1.3 `tests/fake_pi.rs::run_with` 的 `copy: Some(dir)` 分支同构改造；
      验证：`cargo test --test fake_pi` 全绿（sibling / rules / common-copy
      等拷贝式用例均覆盖该分支）

## 2. stub 区分名去重（消除用例间目录复用）

- [x] 2.1 `src/gpui_agent/terminal.rs` `mod tests` 内 4 个重复调用点改唯一名：
      `tool_call`（4507 `switching_to_dark_repaints_panels_border_and_card`、
      8357 `tool_card_click_toggles_single_card`）、`tool_edit`（8454
      `tool_card_global_toggle_and_per_card_isolation`、8586
      `edit_card_diff_field_and_fallback_paths`）；`feed_fixture` 的夹具名
      **不动**（那是 fixture 文件名，非目录名）；验证：
      `cargo test --features gpui-support gpui_agent::terminal::tests` 全绿，
      且 `grep -oE 'open_focused\(cx, "[a-z0-9_-]+"|write_stub\("[a-z0-9_-]+"'
      src/gpui_agent/terminal.rs | sort | uniq -d` 输出为空

## 3. 失败取证诊断收编

- [x] 3.1 `tests/fake_pi.rs`：删掉排查期加的无条件 `[fake-pi spawn] pid=…`
      行，保留 design D4 的失败路径诊断（stdout 为空或被信号终止时打印
      exe/argv/退出码/信号/stderr/耗时，`signal` 取值 `#[cfg(unix)]`）；
      sibling 用例两处解析失败的 panic 文案保留现场（stdout/code/
      `pid_file_exists`）与 `--fake-pid` 取证参数；验证：
      `cargo test --test fake_pi` 全绿，且
      `grep -c "fake-pi spawn" tests/fake_pi.rs` 为 0（无条件输出已移除）

## 4. 集成与回归

- [x] 4.1 双列门禁：列 A `cargo check && cargo test && cargo clippy
      --all-targets`（不带特性）零失败零新告警；列 B `cargo test
      --features gpui-support` 全绿 + `cargo clippy --all-targets
      --features gpui-support` 零告警；验证：命令输出零失败、与基线告警
      diff 零新增
- [x] 4.2 偶发失败复现验证：连续 ≥20 次 `cargo test --features gpui-support`
      全量跑零失败（修复前基线约 1~3% 的跑次必挂一条）；验证：循环输出无
      `FAILED`
- [x] 4.3 AMFI 现场复核：4.2 的验证窗口内
      `~/Library/Logs/DiagnosticReports/fake-pi-*.ips` 无新增、
      `log show` 中 ReportCrash / `recordCrashEvent` 关联 `fake-pi` 的记录为 0；
      **`bailing out` 行数不作判据**——已知成功 exec 亦会打印（一次通过的
      `fake_pi` 二进制跑即打 10 行；20/20 全绿窗口实测 2761 行），仅作参考；
      验证：两处记录计数在窗口内为 0（实测 2026-12-11 00:49:09→01:05:31：
      `.ips` 基线 56 → 现 56、ReportCrash 关联 0）

## Workflow follow-up

- 实现完成、评审通过后归档本 change（`openspec archive`）；本 change
  `skip_specs: true`，归档**无主规格同步**步骤。
- 两条已确认与本题无关的 flake（`probe::scenario::tests::
  timeout_fails_and_preserves_records` 超时时序、`gpui_agent::terminal::
  tests::streaming_overlay_key_priority` 键位时序）各另开 change 排查。
