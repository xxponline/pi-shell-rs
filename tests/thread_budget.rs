//! 会话线程预算契约测试（spec: embedder-contract「每会话线程预算可声明与核对」）。
//!
//! 本文件位于 `tests/`——库以**依赖方形态**编译，计数口径与宿主看到的一致。
//! 路径照本仓成文的受支持嵌入用法：数据面句柄外持 → 起会话 → 关闭会话。
//!
//! 计数是进程级静态量，本文件内的测试必须串行（`SERIAL`），否则并发起会话
//! 会让「计数 == 上界」的断言互相污染。
#![cfg(feature = "gpui-support")]

use pi_shell_rs::gpui_agent::actor::RpcSession;
use pi_shell_rs::thread_budget::{
    self, GLOBAL_THREADS, SESSION_DATA_BOUND, SESSION_UPPER_BOUND, ThreadKind,
};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 串行闸：本文件内所有起会话的测试互斥，避免计数互相污染。
static SERIAL: Mutex<()> = Mutex::new(());

/// 写一个应答 `get_state` 的假 pi（每行回 success，非 get_state 额外打事件）。
///
/// 功能: 落盘可执行脚本并 chmod 755；
/// 输入: tag — 临时目录名标记；
/// 输出: 假 pi 脚本绝对路径
fn write_stub(tag: &str) -> String {
    let dir = std::env::temp_dir().join(format!("pi-shell-budget-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let path = dir.join("fake-pi.sh");
    let body = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  cmd=$(printf '%s' "$line" | sed -n 's/.*"type":"\([^"]*\)".*/\1/p')
  if [ "$cmd" != "get_state" ]; then
    printf '{"type":"agent_start"}\n'
  fi
  printf '{"type":"response","id":"%s","success":true,"data":{}}\n' "$id"
done
"#;
    std::fs::write(&path, body).expect("写假 pi");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    path.to_string_lossy().into_owned()
}

/// 轮询直到 `Session` 计数回到 `target`（线程回收是异步的，给有限上界）。
///
/// 功能: 每 10ms 读一次计数，命中即 true；
/// 输入: target — 期望计数；ms — 截止期毫秒；
/// 输出: `true` = 期限内归位；`false` = 超时未归位
fn wait_session_count(target: usize, ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(ms);
    loop {
        if thread_budget::count(ThreadKind::Session) == target {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 建立一个会话后计数 == 声明上界；关闭后在有限时间内归零。
///
/// 功能: 起一个数据面会话（pi 子进程 IO×3 + RPC 泵 + 事件泵）并断言
///       `Session` 计数增量恰为 `SESSION_DATA_BOUND`，随后关闭并断言归零；
/// 输入: 无（假 pi 由 [`write_stub`] 提供，会话由测试外持）；
/// 输出: 断言通过；超时未归位则失败（说明线程泄漏）
#[test]
fn one_session_hits_declared_bound_and_reclaims() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let base = thread_budget::count(ThreadKind::Session);

    let path = write_stub("one");
    let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
    let during = thread_budget::count(ThreadKind::Session) - base;
    assert_eq!(
        during, SESSION_DATA_BOUND,
        "建立一个数据面会话后 Session 计数增量应等于声明上界"
    );
    assert!(
        during <= SESSION_UPPER_BOUND,
        "计数不得超过全形态最坏上界（{SESSION_UPPER_BOUND}）"
    );

    session.shutdown();
    drop(session);
    assert!(
        wait_session_count(base, 10_000),
        "会话关闭后 Session 计数应在有限时间内归零（当前 {}）",
        thread_budget::count(ThreadKind::Session)
    );
}

/// 多会话线性核对：N 个会话 ≤ N × 上界 + 全局数，关闭后全部归零。
///
/// 功能: 连起 3 个会话断言计数线性增长且不超上界，全部关闭后归零；
/// 输入: 无（假 pi 由 [`write_stub`] 提供）；
/// 输出: 断言通过；超时未归位则失败
#[test]
fn three_sessions_scale_linearly_and_reclaim() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let base = thread_budget::count(ThreadKind::Session);

    let path = write_stub("three");
    let sessions: Vec<RpcSession> = (0..3)
        .map(|_| RpcSession::spawn(&path, &[], None).expect("spawn 应成功"))
        .collect();
    let during = thread_budget::count(ThreadKind::Session) - base;

    assert_eq!(
        during,
        3 * SESSION_DATA_BOUND,
        "3 个会话应线性增长到 3 × 数据面上界"
    );
    assert!(
        during <= 3 * SESSION_UPPER_BOUND + GLOBAL_THREADS,
        "3 个会话不得超过 上界×3 + 全局数（= {}）",
        3 * SESSION_UPPER_BOUND + GLOBAL_THREADS
    );

    drop(sessions);
    assert!(
        wait_session_count(base, 10_000),
        "全部会话关闭后 Session 计数应在有限时间内归零（当前 {}）",
        thread_budget::count(ThreadKind::Session)
    );
}
