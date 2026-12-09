//! 线程计数守卫的确定性验证（spec: embedder-contract「每会话线程预算可声明与核对」）。
//!
//! 本用例原先在 `src/thread_budget.rs` 的单测里，与其余 500+ 用例同进程并行：
//! 计数是**进程级全局量**，别的测试同时起落 Session/Transient 线程会让
//! 「结束后回到基线」的等式快照偶发落空（实测约 1/3 全量跑会红）。放在独立
//! 测试目标里 = 独立进程，只有本用例在动计数，断言恢复确定性；断言本身
//! 一字未改。

use pi_shell_rs::thread_budget::{self, ThreadKind};

/// 守卫语义：spawn 后 +1、线程结束后 -1（含 panic 路径）。
#[test]
fn counters_increment_and_decrement() {
    let before = thread_budget::count(ThreadKind::Transient);
    let h = thread_budget::spawn(ThreadKind::Transient, || 42);
    assert_eq!(
        thread_budget::count(ThreadKind::Transient),
        before + 1,
        "spawn 后应 +1"
    );
    assert_eq!(h.join().expect("线程体不应 panic"), 42, "返回值原样透传");
    assert_eq!(
        thread_budget::count(ThreadKind::Transient),
        before,
        "结束后应 -1"
    );

    // panic 路径同样减计数（守卫在展开期间 drop）
    let before = thread_budget::count(ThreadKind::Session);
    let h = std::thread::spawn(move || {
        let inner = thread_budget::spawn(ThreadKind::Session, || panic!("故意 panic"));
        let _ = inner.join();
    });
    let _ = h.join();
    assert_eq!(
        thread_budget::count(ThreadKind::Session),
        before,
        "panic 后同样 -1"
    );
}
