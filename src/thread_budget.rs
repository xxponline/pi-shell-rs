//! 自建线程的类别计数与统一入口（spec: embedder-contract「每会话线程预算」）。
//!
//! 本项目自行创建的线程一律经 [`spawn`] 起，按 [`ThreadKind`] 计数：
//! - [`ThreadKind::Session`] —— 随会话创建、随会话回收的**常驻**线程，
//!   计入每会话上界（见下方常量）；
//! - [`ThreadKind::Transient`] —— 短命任务线程（一次命令 / 一次 IO，完成即退），
//!   不计入上界，但计入诊断计数；
//! - [`ThreadKind::Global`] —— 进程级常驻线程，不随会话增长（当前为 0）。
//!
//! **不计入本计数的**：gpui、tokio 等外部框架自行创建的线程（其内部线程数
//! 随框架版本变化，属框架口径而非本仓契约）；本仓只对**自己 spawn 的**线程负责。
//!
//! 计数语义：spawn 时 +1，线程闭包结束（含 panic 展开）时 -1；因此
//! 「会话关闭后计数归零」是可断言的契约而非巧合。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;

/// 线程类别（决定计入哪一项计数与哪一条上界）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadKind {
    /// 随会话创建、随会话回收的常驻线程（计入每会话上界）。
    Session,
    /// 短命任务线程：一次命令 / 一次 IO，完成即退（不计入上界）。
    Transient,
    /// 进程级常驻线程，不随会话数增长（当前为 0）。
    Global,
}

static SESSION: AtomicUsize = AtomicUsize::new(0);
static TRANSIENT: AtomicUsize = AtomicUsize::new(0);
static GLOBAL: AtomicUsize = AtomicUsize::new(0);

/// 取该类别的计数器。
///
/// 输入: kind — 线程类别；
/// 输出: 对应的静态原子计数器
fn counter(kind: ThreadKind) -> &'static AtomicUsize {
    match kind {
        ThreadKind::Session => &SESSION,
        ThreadKind::Transient => &TRANSIENT,
        ThreadKind::Global => &GLOBAL,
    }
}

/// 当前存活的自建线程数（按类别）。
///
/// 输入: kind — 线程类别；
/// 输出: 该类别当前存活线程数（spawn 后 +1、线程结束 -1）
pub fn count(kind: ThreadKind) -> usize {
    counter(kind).load(Ordering::SeqCst)
}

/// 线程结束时自动减计数的守卫（move 进闭包，drop 即 -1）。
struct CountGuard(ThreadKind);

impl Drop for CountGuard {
    /// 线程闭包结束（含 panic 展开）时把计数减回去。
    ///
    /// 输入: 无（读 self.0 的类别）；输出: 无；副作用为计数 -1
    fn drop(&mut self) {
        counter(self.0).fetch_sub(1, Ordering::SeqCst);
    }
}

/// 起一条按类别计数的自建线程（`std::thread::spawn` 的唯一入口）。
///
/// 功能: 计数 +1 → 在新线程里执行 `f` → 无论正常返回还是 panic 都计数 -1；
/// 输入: kind — 线程类别；f — 线程体（`FnOnce`，返回值原样作为线程返回值）；
/// 输出: `JoinHandle<T>`（与 `std::thread::spawn` 同语义：detach 使用、
///       join 等待结束）；副作用为对应类别计数变化
pub fn spawn<T, F>(kind: ThreadKind, f: F) -> JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    counter(kind).fetch_add(1, Ordering::SeqCst);
    let guard = CountGuard(kind);
    std::thread::spawn(move || {
        let _guard = guard;
        f()
    })
}

/// 数据面每会话常驻线程上界（数值与用途成文，spec: embedder-contract）。
///
/// 构成（`RpcSession::spawn` 一个会话恰好起这 5 条）：
/// 1. pi 子进程**写**线程（`rpc::process`）
/// 2. pi 子进程 **stdout 读**线程（`rpc::process`）
/// 3. pi 子进程 **stderr 读**线程（`rpc::process`）
/// 4. RPC **泵**线程（`rpc::client`：命令出队 + 应答关联）
/// 5. 会话**事件泵**线程（`gpui_agent::actor`：事件流 tell 进路由扇出）
///
/// 用途: 计数断言「建立一个会话 == 本上界」；关闭会话后计数必须归零。
pub const SESSION_DATA_BOUND: usize = 5;

/// 全形态最坏单会话常驻线程上界 = 数据面 5 + UI 泵 3 + 工具桥 2。
///
/// 分层构成（每层各自成文，最坏形态取和）：
/// - 数据面 5 —— 见 [`SESSION_DATA_BOUND`]
/// - UI 泵 3 —— GPUI 组件回报泵 + 归约泵（`gpui_agent::terminal`，Auto 形态）
///   与独立窗口消息框泵（`gpui_agent::window`）
/// - 工具桥 2 —— 桥监听循环 + 连接处理（`rpc::bridge`，启用工具注入时）
///
/// 形态差异（均 ≤ 本上界）：独立终端 TUI / embed 形态为 6（RPC 4 + 键盘轮询
/// 与 RPC 事件源 / RPC 事件源与 embed 事件循环）；GPUI 组件宿主形态为 7。
///
/// 用途: 多会话核对 `N × 本上界 + 全局数`（spec: embedder-contract）。
pub const SESSION_UPPER_BOUND: usize = SESSION_DATA_BOUND + 3 + 2;

/// 进程级常驻自建线程数（不随会话增长）。
///
/// 构成: **当前为 0** —— 本仓没有不随会话创建的常驻自建线程。
///       外部框架（gpui / tokio 运行时）的内部线程不计入（见模块文档）。
///
/// 用途: 多会话核对公式的常数项 `N × SESSION_UPPER_BOUND + GLOBAL_THREADS`。
pub const GLOBAL_THREADS: usize = 0;

#[cfg(test)]
mod tests {
    use super::*;

    /// 守卫语义：spawn 后 +1、线程结束后 -1（含 panic 路径）。
    #[test]
    fn counters_increment_and_decrement() {
        let before = count(ThreadKind::Transient);
        let h = spawn(ThreadKind::Transient, || 42);
        assert_eq!(count(ThreadKind::Transient), before + 1, "spawn 后应 +1");
        assert_eq!(h.join().expect("线程体不应 panic"), 42, "返回值原样透传");
        assert_eq!(count(ThreadKind::Transient), before, "结束后应 -1");

        // panic 路径同样减计数（守卫在展开期间 drop）
        let before = count(ThreadKind::Session);
        let h = std::thread::spawn(move || {
            let inner = spawn(ThreadKind::Session, || panic!("故意 panic"));
            let _ = inner.join();
        });
        let _ = h.join();
        assert_eq!(count(ThreadKind::Session), before, "panic 后同样 -1");
    }

    /// 上界常量与构成同源（数值成文，防"大概 5 条"式漂移）。
    #[test]
    fn declared_bounds_are_consistent() {
        assert_eq!(SESSION_DATA_BOUND, 5, "数据面上界 = 5 条常驻线程");
        assert_eq!(
            SESSION_UPPER_BOUND,
            SESSION_DATA_BOUND + 3 + 2,
            "最坏上界 = 数据面 + UI 泵 3 + 工具桥 2"
        );
        assert_eq!(GLOBAL_THREADS, 0, "当前无进程级常驻自建线程");
        assert_eq!(
            SESSION_UPPER_BOUND - SESSION_DATA_BOUND,
            5,
            "UI 泵 3 + 工具桥 2 = 5 条额外常驻线程"
        );
    }
}
