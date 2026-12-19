//! Session-style RPC client over [`Transport`].
//!
//! Responsibilities beyond the raw transport:
//! - assign/forward a unique command `id`
//! - resolve a `response` to the caller waiting on that id
//! - fan every id-less top-level message out on the events receiver
//!
//! A single background pump thread owns the transport and multiplexes queued
//! commands, the stdout event stream, and optional per-command deadlines.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::rpc::jsonl::OutgoingCommand;
use crate::rpc::process::Transport;
use crate::rpc::{TransportEvent, WireMessage};

/// One inbound unsolicited message.
#[derive(Debug, Clone)]
pub enum ClientEvent {
    /// Any id-less (or unmatched) JSON message: session events,
    /// extension_ui_request, extension_error, ...
    Event(Value),
    /// A stdout line that was not valid JSON, preserved verbatim.
    ParseError { raw: String },
    /// Underlying stdout closed (pi exited).
    Closed,
}

/// Error returned by command calls.
#[derive(Debug)]
pub enum ClientError {
    /// No response before the timeout.
    Timeout,
    /// The response carried `success: false`.
    Response(Value),
    /// Writing to the child failed / channel or stdout torn down.
    Transport(String),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::Timeout => write!(f, "timeout waiting for response"),
            ClientError::Response(v) => write!(
                f,
                "command error: {}",
                v.get("error").and_then(|e| e.as_str()).unwrap_or("?")
            ),
            ClientError::Transport(s) => write!(f, "transport: {s}"),
        }
    }
}

impl std::error::Error for ClientError {}

/// Whether a command call requires a successful response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponsePolicy {
    /// Return the response `data` only when `success == true`.
    RequireSuccess,
    /// Return the whole response object regardless of `success`.
    AcceptError,
}

enum PumpMessage {
    /// Send a command object and resolve on its matched response.
    Command(Waiter),
    /// Send an already-built JSON line and do not expect id routing.
    Raw(String),
    /// 关闭子进程 stdin 写端（优雅退出：管道 EOF，泵继续跑以观察退出）。
    CloseStdin,
    /// Kill the child process and stop the pump (session shutdown).
    Shutdown,
}

/// 退出通知：泵在子进程退出路径置位，`quit` / `Drop` 等待它而非事件流。
///
/// 与事件接收端解耦的原因：接收端可能已被调用方 `take_events()` 挪走，
/// 库手里没有 events（design D3）。
struct ExitNotify {
    /// 是否已观察到退出（true = 子进程已退出并回收）。
    state: Mutex<bool>,
    /// 等待/唤醒配对。
    cv: Condvar,
}

impl ExitNotify {
    /// 建初态（未退出）。
    ///
    /// 功能: 构造通知器；输入: 无；输出: 未置位的 [`ExitNotify`]。
    fn new() -> Self {
        Self {
            state: Mutex::new(false),
            cv: Condvar::new(),
        }
    }

    /// 置位并唤醒全部等待者（泵线程在退出路径调用，幂等）。
    ///
    /// 功能: 标记已退出并 notify_all；输入: 无；输出: 无返回值。
    fn set(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *guard = true;
        self.cv.notify_all();
    }

    /// 读置位标志（纯读，任意线程可调）。
    ///
    /// 功能: 非阻塞查询是否已退出；输入: 无；输出: true = 已退出。
    fn is_set(&self) -> bool {
        *self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 有界等待置位。
    ///
    /// 功能: 在锁上检查后带超时等待；已被置位时立即返回。
    /// 输入: bound — 等待上界（ZERO = 只查不等）。
    /// 输出: true = 界内观察到退出；false = 超时未观察到。
    fn wait(&self, bound: Duration) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if *guard {
            return true;
        }
        if bound.is_zero() {
            return false;
        }
        let (guard, _) = self
            .cv
            .wait_timeout(guard, bound)
            .unwrap_or_else(|e| e.into_inner());
        *guard
    }
}

/// `RpcClient::quit` 的回执：宿主据此确认关闭结果（design D2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitOutcome {
    /// pi 自行退出（观察到 stdout 关闭 / 进程消失，已回收）。
    ExitedGracefully,
    /// 超时未自行退出，已按 force 兑底强杀并回收。
    KilledAfterTimeout,
    /// 退出信号已发但未等待、未强杀、退出未确认（`timeout == ZERO` 退化形态；
    /// 宿主自管节奏：自行观察 `wait_exit` / `liveness`，需要时再 `quit(true)`）。
    Signaled,
    /// 调用时已无进程可退（幂等回执，不报错不重复发信号）。
    AlreadyExited,
}

/// 强杀路径的回收等待上界：泵内 `kill+wait` 通常瞬时完成，此为兑底上界
/// （force 路径忽略调用方 `timeout`，但仍不得无限期悬挂）。
const FORCE_KILL_WAIT: Duration = Duration::from_secs(5);

/// 一条已发出（或待发出）命令的等待项。
struct Waiter {
    /// 待发送的命令 JSON 对象（泵补 id 后写出）。
    value: Value,
    /// 响应期限；`None` = 无期限，只在响应到达或传输收束时结束
    /// （不因任何计时到期被判超时）。
    deadline: Option<Instant>,
    /// 响应校验策略（决定 `success:false` 是报错还是原样返回）。
    policy: ResponsePolicy,
    /// 向调用方回传结果的通道。
    reply: Sender<Result<Value, ClientError>>,
}

pub struct RpcClient {
    events: Option<Receiver<ClientEvent>>,
    to_pump: Sender<PumpMessage>,
    /// 退出通知（泵置位；`quit`/`Drop` 等待）。
    exit: Arc<ExitNotify>,
}

/// Cheap, `Send` + `Clone` handle for issuing commands without borrowing the
/// whole client (safe to move into a detached thread).
#[derive(Clone)]
pub struct CommandSender {
    to_pump: Sender<PumpMessage>,
}

impl RpcClient {
    /// Spawn pi and return a client. `extra_args` is forwarded to the transport
    /// (e.g. `-e <extension>` pairs).
    pub fn spawn(binary: &str, extra_args: &[String]) -> std::io::Result<Self> {
        Self::spawn_in(binary, extra_args, None)
    }

    /// Spawn with an explicit working directory for the pi child (embed mode:
    /// the session's workspace path, spec: Sidebar session creation).
    pub fn spawn_in(
        binary: &str,
        extra_args: &[String],
        cwd: Option<&std::path::Path>,
    ) -> std::io::Result<Self> {
        Self::spawn_with(binary, extra_args, cwd, &[])
    }

    /// Spawn with a working directory and extra child environment variables
    /// (tool bridge: fresh addr + token per session). Empty `env` behaves
    /// exactly like [`RpcClient::spawn_in`].
    ///
    /// 输入: binary/extra_args/cwd 同 `spawn_in`；env — 子进程环境变量对
    /// 输出: 就绪的客户端，或带上下文的 `io::Error`
    pub fn spawn_with(
        binary: &str,
        extra_args: &[String],
        cwd: Option<&std::path::Path>,
        env: &[(String, String)],
    ) -> std::io::Result<Self> {
        let transport = Transport::spawn_rpc_with(binary, extra_args, cwd, env)?;
        Ok(Self::from_transport(transport))
    }

    /// Kill the pi child process and stop the pump thread (session close,
    /// spec: Manual session close). Subsequent commands fail and the events
    /// channel closes.
    pub fn shutdown(&self) {
        let _ = self.to_pump.send(PumpMessage::Shutdown);
    }

    /// Wrap an existing transport (used by tests with fake pi processes).
    pub fn from_transport(transport: Transport) -> Self {
        let (event_tx, event_rx) = mpsc::channel::<ClientEvent>();
        let (to_pump, from_caller) = mpsc::channel::<PumpMessage>();
        let exit = Arc::new(ExitNotify::new());
        let pump_exit = exit.clone();
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Session, move || {
            pump(transport, event_tx, from_caller, pump_exit)
        });
        RpcClient {
            events: Some(event_rx),
            to_pump,
            exit,
        }
    }

    /// A clonable, `Send` command handle usable from other threads.
    pub fn command_sender(&self) -> CommandSender {
        CommandSender {
            to_pump: self.to_pump.clone(),
        }
    }

    /// Receiver for all unsolicited events.
    pub fn events(&self) -> &Receiver<ClientEvent> {
        self.events.as_ref().expect("events receiver taken")
    }

    /// 等待子进程退出通知（与事件接收端解耦，design D3）。
    ///
    /// 功能: 有界等待泵在退出路径置位的通知；事件接收端已被取走也能等。
    /// 输入: bound — 等待上界（ZERO = 只查不等）。
    /// 输出: true = 界内已观察到退出；false = 超时未观察到。
    pub fn wait_exit(&self, bound: Duration) -> bool {
        self.exit.wait(bound)
    }

    /// 非阻塞查询是否已观察到子进程退出。
    ///
    /// 功能: 读退出通知置位标志；输入: 无；输出: true = 已退出。
    pub fn exit_observed(&self) -> bool {
        self.exit.is_set()
    }

    /// 请求退出：优雅链（`force=false`）或强杀（`force=true`），阻塞至回执。
    ///
    /// 功能: `force=true` ≡ [`RpcClient::shutdown`]（立即强杀回收，忽略 `timeout`）；
    ///   `force=false` 依次：发 abort 等 idle 确认（失败不中断，design 风险项）→
    ///   发 `clear_queue` 清空 pi 内存队列（回执丢弃，失败不中断；design D2/D3）→
    ///   `CloseStdin`（管道 EOF → pi 优雅链）→ 等退出通知至 `timeout` →
    ///   超时兑底 `Shutdown`；`timeout == ZERO` 退化为"只发信号不等待"返回
    ///   `Signaled`。入口已退出 → `AlreadyExited`（幂等，不发清队）。
    /// 输入: force — 是否强杀；timeout — 优雅等待上界（force 下被忽略；
    ///   ZERO = 只发信号）。
    /// 输出: [`QuitOutcome`] 四态回执；**阻塞**，宿主必须在后台执行器/工作线程
    ///   上调用（库内不另起线程）。
    pub fn quit(&self, force: bool, timeout: Duration) -> QuitOutcome {
        if self.exit.is_set() {
            return QuitOutcome::AlreadyExited;
        }
        if force {
            // 强杀链：与 shutdown() 同一臂；等退出通知以拿到"确定关闭"回执
            // （泵内 kill+wait 同步完成后才置位，等待通常瞬时）。
            let _ = self.to_pump.send(PumpMessage::Shutdown);
            let _ = self.exit.wait(FORCE_KILL_WAIT);
            return QuitOutcome::KilledAfterTimeout;
        }
        let deadline = Instant::now() + timeout;
        // ① abort 等 idle（带剩余超时；失败不中断 quit——pi 侧 dispose 自己会 abort）
        let remaining = deadline.saturating_duration_since(Instant::now());
        let _ = self.send_command(
            serde_json::json!({"type": "abort"}),
            remaining,
            ResponsePolicy::AcceptError,
        );
        // ② 清空 pi 内存队列（abort 后队列已休眠，此刻是"从未运行"的确定快照）。
        //    回执直接丢弃——quit 不设接收者（design D2：想救内容的宿主须预清）。
        //    best-effort：超时/transport 错不中断退出（与 abort 同待遇，design D3）。
        let remaining = deadline.saturating_duration_since(Instant::now());
        let _ = self.send_command(
            serde_json::json!({"type": "clear_queue"}),
            remaining,
            ResponsePolicy::AcceptError,
        );
        // ③ 关 stdin 写端（与 abort/clear_queue 同管道 FIFO，前两行先入队先写出）
        let _ = self.to_pump.send(PumpMessage::CloseStdin);
        if timeout.is_zero() {
            // 退化形态：只发信号不等待、不强杀（spec: 零超时只发信号）
            return QuitOutcome::Signaled;
        }
        // ④ 等退出通知
        let remaining = deadline.saturating_duration_since(Instant::now());
        if self.exit.wait(remaining) {
            return QuitOutcome::ExitedGracefully;
        }
        // ⑤ 超时兜底强杀
        let _ = self.to_pump.send(PumpMessage::Shutdown);
        let _ = self.exit.wait(FORCE_KILL_WAIT);
        QuitOutcome::KilledAfterTimeout
    }

    /// Take ownership of the event receiver (e.g. move into a reader thread).
    /// Panics if called more than once.
    pub fn take_events(&mut self) -> Receiver<ClientEvent> {
        self.events.take().expect("events receiver already taken")
    }

    /// Send a command object (no `id` needed) and await its response.
    pub fn send_command(
        &self,
        value: Value,
        timeout: Duration,
        policy: ResponsePolicy,
    ) -> Result<Value, ClientError> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let waiter = Waiter {
            value,
            deadline: Some(Instant::now() + timeout),
            policy,
            reply: reply_tx,
        };
        self.to_pump
            .send(PumpMessage::Command(waiter))
            .map_err(|_| ClientError::Transport("client pump gone".into()))?;
        reply_rx
            .recv()
            .unwrap_or(Err(ClientError::Transport("no reply".into())))
    }

    /// 发送命令并等待响应，**不设响应期限**。
    ///
    /// 输入: value — 待发送的命令 JSON 对象（无需自带 id）；policy — 响应
    ///       校验策略
    /// 输出: Ok(data) 为响应数据（或 AcceptError 下的完整响应）；失败为
    ///       `Err(Response)`（RequireSuccess 且 success:false）或
    ///       `Err(Transport)`（发送失败 / 泵退出 / stdout 关闭 / 通道断开）。
    ///       不会返回 `Err(Timeout)`：无期限等待只由响应到达或传输收束结束
    pub fn send_command_untimed(
        &self,
        value: Value,
        policy: ResponsePolicy,
    ) -> Result<Value, ClientError> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let waiter = Waiter {
            value,
            deadline: None,
            policy,
            reply: reply_tx,
        };
        self.to_pump
            .send(PumpMessage::Command(waiter))
            .map_err(|_| ClientError::Transport("client pump gone".into()))?;
        reply_rx
            .recv()
            .unwrap_or(Err(ClientError::Transport("no reply".into())))
    }

    /// Send an already-built JSON object line without id routing (e.g. an
    /// `extension_ui_response` carrying its own request id).
    pub fn send_raw(&self, value: &Value) -> Result<(), ClientError> {
        let line = serde_json::to_string(value)
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        self.to_pump
            .send(PumpMessage::Raw(line))
            .map_err(|_| ClientError::Transport("client pump gone".into()))
    }
}

impl CommandSender {
    /// 构造一个「无边泵」的命令句柄（**仅测试**）。
    ///
    /// 功能: 接收端立即丢弃，因此所有 `send_*` 恒返回 `Err`；用于只走
    ///       本地数据面的控制面路径测试（如 `HostApi::list_session` 的
    ///       目录作用域），避开「先起一个假 pi 进程」的平台依赖；
    /// 输入: 无
    /// 输出: 句柄（不可发送）；产线代码不可见（`#[cfg(test)]`）
    #[cfg(test)]
    pub(crate) fn disconnected() -> Self {
        let (to_pump, rx) = mpsc::channel();
        drop(rx);
        Self { to_pump }
    }

    /// 发送一条不经 id 路由的原始 JSON 行（如 extension_ui_response）。
    ///
    /// 输入: value — 单个 JSON 对象（须自带 id 字段）
    /// 输出: Ok(()) 表示已入队；泵已退出则 Err
    pub fn send_raw(&self, value: &Value) -> Result<(), ClientError> {
        let line = serde_json::to_string(value)
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        self.to_pump
            .send(PumpMessage::Raw(line))
            .map_err(|_| ClientError::Transport("client pump gone".into()))
    }

    /// Issue a command and await its response. Mirrors [`RpcClient::send_command`].
    pub fn send_command(
        &self,
        value: Value,
        timeout: Duration,
        policy: ResponsePolicy,
    ) -> Result<Value, ClientError> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let waiter = Waiter {
            value,
            deadline: Some(Instant::now() + timeout),
            policy,
            reply: reply_tx,
        };
        self.to_pump
            .send(PumpMessage::Command(waiter))
            .map_err(|_| ClientError::Transport("client pump gone".into()))?;
        reply_rx
            .recv()
            .unwrap_or(Err(ClientError::Transport("no reply".into())))
    }

    /// 发送命令并等待响应，**不设响应期限**。镜像
    /// [`RpcClient::send_command_untimed`]。
    ///
    /// 输入: value — 待发送的命令 JSON 对象；policy — 响应校验策略
    /// 输出: Ok(data) 或 `Err(Response)` / `Err(Transport)`；不会返回
    ///       `Err(Timeout)`（无期限等待只由响应到达或传输收束结束）
    pub fn send_command_untimed(
        &self,
        value: Value,
        policy: ResponsePolicy,
    ) -> Result<Value, ClientError> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let waiter = Waiter {
            value,
            deadline: None,
            policy,
            reply: reply_tx,
        };
        self.to_pump
            .send(PumpMessage::Command(waiter))
            .map_err(|_| ClientError::Transport("client pump gone".into()))?;
        reply_rx
            .recv()
            .unwrap_or(Err(ClientError::Transport("no reply".into())))
    }
}

/// 到期的 waiter 判定：把已过期限的 waiter 移出表并回 `Err(Timeout)`。
///
/// 功能: 单点实现「什么算超时」——只有带期限且 `deadline <= now` 的 waiter
///       才判超时；`deadline: None`（无期限）永不因计时到期被移除；
/// 输入: waiters — 按命令 id 索引的等待表（原地修改）；now — 判定时刻
/// 输出: 无返回值；副作用为移出到期 waiter 并向其 reply 通道发送
///       `Err(ClientError::Timeout)`（接收端已丢弃则忽略）
fn expire_waiters(waiters: &mut HashMap<String, Waiter>, now: Instant) {
    waiters.retain(|_, w| {
        if w.deadline.is_some_and(|d| d <= now) {
            let _ = w.reply.send(Err(ClientError::Timeout));
            false
        } else {
            true
        }
    });
}

fn pump(
    mut transport: Transport,
    event_tx: Sender<ClientEvent>,
    from_caller: Receiver<PumpMessage>,
    exit: Arc<ExitNotify>,
) {
    // Outstanding commands keyed by id.
    let mut waiters: HashMap<String, Waiter> = HashMap::new();

    loop {
        // 1. Send any queued commands/raw lines (non-blocking drain).
        while let Ok(msg) = from_caller.try_recv() {
            match msg {
                PumpMessage::Raw(line) => {
                    if transport.send_raw(&line).is_err() {
                        // transport writer gone; nothing to target, loop will
                        // observe StdoutClosed soon.
                    }
                }
                PumpMessage::CloseStdin => {
                    // 关写端 → 子进程 stdin EOF → 优雅链；泵继续观察退出。
                    transport.close_stdin();
                }
                PumpMessage::Shutdown => {
                    transport.shutdown();
                    exit.set();
                    return;
                }
                PumpMessage::Command(w) => {
                    let id = w
                        .value
                        .get("id")
                        .and_then(|i| i.as_str())
                        .map(str::to_string)
                        .unwrap_or_else(next_id);
                    let outgoing = OutgoingCommand::new(id.clone(), w.value.clone());
                    match transport.send(&outgoing) {
                        Ok(()) => {
                            waiters.insert(id, w);
                        }
                        Err(_) => {
                            let _ = w.reply.send(Err(ClientError::Transport(
                                "send failed".into(),
                            )));
                        }
                    }
                }
            }
        }

        // 2. Expire waiters whose (optional) deadline passed.
        expire_waiters(&mut waiters, Instant::now());

        // 3. Read the next stdout event (short bounded wait).
        match transport.events.recv_timeout(Duration::from_millis(20)) {
            Ok(TransportEvent::Message(WireMessage::Json(v))) => {
                let is_response =
                    v.get("type").and_then(|t| t.as_str()) == Some("response");
                let id = v
                    .get("id")
                    .and_then(|i| i.as_str())
                    .map(str::to_string);
                if is_response {
                    if let Some(id) = id
                        && let Some(w) = waiters.remove(&id) {
                            let success = v
                                .get("success")
                                .and_then(|s| s.as_bool())
                                .unwrap_or(true);
                            let result = match (success, w.policy) {
                                (true, _) => {
                                    Ok(v.get("data").cloned().unwrap_or(Value::Null))
                                }
                                (false, ResponsePolicy::AcceptError) => Ok(v.clone()),
                                (false, ResponsePolicy::RequireSuccess) => {
                                    Err(ClientError::Response(v.clone()))
                                }
                            };
                            let _ = w.reply.send(result);
                            continue;
                        }
                    // Unmatched response: surface as an event rather than drop.
                    let _ = event_tx.send(ClientEvent::Event(v));
                } else {
                    let _ = event_tx.send(ClientEvent::Event(v));
                }
            }
            Ok(TransportEvent::Message(WireMessage::ParseError { raw })) => {
                let _ = event_tx.send(ClientEvent::ParseError { raw });
            }
            Ok(TransportEvent::StdoutClosed) => {
                for (_, w) in waiters.drain() {
                    let _ = w
                        .reply
                        .send(Err(ClientError::Transport("stdout closed".into())));
                }
                // 收尸：pi 自行退出后必须 wait 回收（修 Unix 僵尸，design D5）。
                let _ = transport.reap(Duration::from_secs(2));
                let _ = event_tx.send(ClientEvent::Closed);
                exit.set();
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                for (_, w) in waiters.drain() {
                    let _ = w
                        .reply
                        .send(Err(ClientError::Transport("stdout closed".into())));
                }
                let _ = transport.reap(Duration::from_secs(2));
                exit.set();
                break;
            }
        }
    }
}

use std::sync::atomic::{AtomicU64, Ordering};
static SEQ: AtomicU64 = AtomicU64::new(1);
fn next_id() -> String {
    format!("client-{}", SEQ.fetch_add(1, Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 建一个由旁挂 `behavior.json` 驱动的 fake-pi（design D2 旁挂轨）。
    ///
    /// 输入: name — 临时目录名标记；behavior — 行为 JSON（mode/rules/default…）
    /// 输出: (可执行路径, 启动参数 `--behavior-file <json>`, 行为目录——调用方清理)
    fn fake_pi(
        name: &str,
        behavior: serde_json::Value,
    ) -> (String, Vec<String>, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("rpc-client-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let args = crate::test_util::behavior_args(&dir, behavior);
        (crate::test_util::fake_pi().to_string_lossy().into_owned(), args, dir)
    }

    #[test]
    fn routes_responses_by_id_and_ignores_events() {
        // 每个命令回自己的 id；`first` 先打一条无 id 事件与一条无关应答
        let (path, args, dir) = fake_pi(
            "route",
            serde_json::json!({
                "mode": "echo",
                "rules": [
                    {
                        "when_types": ["first"],
                        "emit": [
                            "{\"type\":\"agent_start\"}",
                            "{\"type\":\"response\",\"id\":\"someone-else\",\"success\":true}"
                        ],
                        "reply": {"type":"response","id":"{{id}}","success":true,"data":{"a":1}}
                    },
                    {
                        "when_types": ["second"],
                        "reply": {"type":"response","id":"{{id}}","success":true,"data":{"b":2}}
                    }
                ]
            }),
        );
        let client =
            RpcClient::spawn(&path, &args).expect("spawn");
        let r1 = client
            .send_command(
                serde_json::json!({"type": "first"}),
                Duration::from_secs(5),
                ResponsePolicy::RequireSuccess,
            )
            .unwrap();
        assert_eq!(r1, serde_json::json!({"a": 1}));
        let r2 = client
            .send_command(
                serde_json::json!({"type": "second"}),
                Duration::from_secs(5),
                ResponsePolicy::RequireSuccess,
            )
            .unwrap();
        assert_eq!(r2, serde_json::json!({"b": 2}));
        // The id-less agent_start and unmatched response must be on the event stream.
        let mut saw_agent = false;
        let mut saw_unmatched = false;
        while let Ok(ev) = client.events().recv_timeout(Duration::from_millis(300)) {
            if let ClientEvent::Event(v) = ev {
                match v.get("type").and_then(|t| t.as_str()) {
                    Some("agent_start") => saw_agent = true,
                    Some("response") => saw_unmatched = true,
                    _ => {}
                }
            }
        }
        assert!(saw_agent, "agent_start should be an event, not a response");
        assert!(saw_unmatched, "unmatched id response should be an event");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn untimed_waiter_never_expires() {
        // 合成两个 waiter：一个无期限（None），一个已过期（now - 1s）。
        let mut waiters: HashMap<String, Waiter> = HashMap::new();
        let (untimed_tx, untimed_rx) = mpsc::channel();
        let (expired_tx, expired_rx) = mpsc::channel();
        let now = Instant::now();
        waiters.insert(
            "untimed".to_string(),
            Waiter {
                value: Value::Null,
                deadline: None,
                policy: ResponsePolicy::RequireSuccess,
                reply: untimed_tx,
            },
        );
        waiters.insert(
            "expired".to_string(),
            Waiter {
                value: Value::Null,
                deadline: Some(now - Duration::from_secs(1)),
                policy: ResponsePolicy::RequireSuccess,
                reply: expired_tx,
            },
        );

        expire_waiters(&mut waiters, now);

        // 无期限 waiter 仍在表里，且 reply 通道无消息。
        assert!(waiters.contains_key("untimed"), "无期限 waiter 不应被移除");
        assert!(
            matches!(untimed_rx.try_recv(), Err(mpsc::TryRecvError::Empty)),
            "无期限 waiter 不应收到任何回执"
        );
        // 已过期 waiter 被移除并收到 Err(Timeout)。
        assert!(!waiters.contains_key("expired"), "过期 waiter 应被移除");
        assert!(
            matches!(expired_rx.try_recv(), Ok(Err(ClientError::Timeout))),
            "过期 waiter 应收到 Timeout"
        );
    }

    #[test]
    fn command_timeout_does_not_hang() {
        // 读到也不应答（drain：只吸输入）
        let (path, args, dir) = fake_pi("timeout", serde_json::json!({"mode": "drain"}));
        let client = RpcClient::spawn(&path, &args).unwrap();
        let err = client
            .send_command(
                serde_json::json!({"type": "prompt"}),
                Duration::from_millis(300),
                ResponsePolicy::RequireSuccess,
            )
            .unwrap_err();
        assert!(matches!(err, ClientError::Timeout), "got {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn require_surfaces_error_response() {
        // 一律回失败应答
        let (path, args, dir) = fake_pi(
            "errresp",
            serde_json::json!({
                "mode": "echo",
                "default": {"type":"response","id":"{{id}}","success":false,"error":"boom"}
            }),
        );
        let client = RpcClient::spawn(&path, &args).unwrap();
        let err = client
            .send_command(
                serde_json::json!({"type": "compact"}),
                Duration::from_secs(5),
                ResponsePolicy::RequireSuccess,
            )
            .unwrap_err();
        assert!(matches!(err, ClientError::Response(_)), "got {err}");
        // AcceptError returns the body instead.
        let body = client
            .send_command(
                serde_json::json!({"type": "compact"}),
                Duration::from_secs(5),
                ResponsePolicy::AcceptError,
            )
            .unwrap();
        assert_eq!(body.get("success").and_then(|s| s.as_bool()), Some(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CloseStdin 臂：关写端 → fake-pi 读 EOF 即退 → 泵观察到退出并置通知；
    /// 事件接收端已被取走时 `wait_exit` 照常被唤醒（design D3，task 2.2）。
    #[test]
    fn close_stdin_wakes_wait_exit_without_events_receiver() {
        let (path, args, dir) = fake_pi(
            "close-stdin-pump",
            serde_json::json!({"mode": "echo"}),
        );
        let mut client = RpcClient::spawn(&path, &args).unwrap();
        // 接收端被取走（宿主形态常见），退出通知不得依赖事件流
        drop(client.take_events());
        client
            .to_pump
            .send(PumpMessage::CloseStdin)
            .expect("泵应存活");
        assert!(
            client.wait_exit(Duration::from_secs(5)),
            "CloseStdin 后子进程退出应唤醒 wait_exit"
        );
        assert!(client.exit_observed(), "退出标志应已置位");
        // 已置位时零等待立即为真（幂等读）
        assert!(client.wait_exit(Duration::ZERO));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 退出通知三处置位之一：Shutdown 强杀路径同样唤醒 `wait_exit`。
    #[test]
    fn shutdown_sets_exit_notification() {
        let (path, args, dir) = fake_pi("exit-notify", serde_json::json!({"mode": "echo"}));
        let client = RpcClient::spawn(&path, &args).unwrap();
        assert!(!client.exit_observed(), "未退出时标志应为假");
        client.shutdown();
        assert!(
            client.wait_exit(Duration::from_secs(5)),
            "Shutdown 后应置退出通知"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 正控：quit(false) → abort → 关 stdin → echo 读 EOF 即退 → ExitedGracefully；
    /// 且日志证明 abort 行先于 EOF 到达 fake-pi（顺序约束，task 2.4）。
    #[test]
    fn quit_graceful_returns_exited_and_abort_precedes_eof() {
        // fake-log 记录入站行，验证 abort 先于关 stdin 到达
        let log = std::env::temp_dir().join(format!(
            "rpc-quit-log-{}-{}.log",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let (path, args, dir) = fake_pi(
            "quit-graceful",
            serde_json::json!({"mode": "echo", "log": log.to_str().unwrap()}),
        );
        let client = RpcClient::spawn(&path, &args).unwrap();
        let outcome = client.quit(false, Duration::from_secs(5));
        assert_eq!(outcome, QuitOutcome::ExitedGracefully, "echo 应优雅退出");
        assert!(client.exit_observed(), "退出通知应已置位");
        // 子进程已回收：再次 quit 幂等回 AlreadyExited
        assert_eq!(
            client.quit(false, Duration::from_secs(1)),
            QuitOutcome::AlreadyExited,
            "二次 quit 应幂等"
        );
        // 顺序约束：abort 行必须已被 fake-pi 收到（若先关写端则写不进去）
        let logged = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(
            logged.contains(r#""type":"abort""#),
            "abort 必须先于 CloseStdin 到达 fake-pi，日志: {logged:?}"
        );
        let _ = std::fs::remove_file(&log);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 负控：fake-pi 读 EOF 后拖住不退 → 超时兑底强杀 → KilledAfterTimeout
    /// 且子进程确实被回收（退出通知置位 = 泵内 kill+wait 完成）。
    #[test]
    fn quit_timeout_force_kills_lingering_child() {
        let (path, args, dir) = fake_pi(
            "quit-linger",
            serde_json::json!({"mode": "echo", "linger_ms": 60_000}),
        );
        let client = RpcClient::spawn(&path, &args).unwrap();
        let t0 = Instant::now();
        let outcome = client.quit(false, Duration::from_millis(400));
        assert_eq!(outcome, QuitOutcome::KilledAfterTimeout, "应超时强杀");
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "不得无限期悬挂，实测 {:?}",
            t0.elapsed()
        );
        assert!(
            client.exit_observed(),
            "强杀后退出通知应置位（子进程已 kill+wait 回收）"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 零超时只发信号：立即返回 Signaled，不强杀；退出仍会发生（pi 自行退）。
    #[test]
    fn quit_zero_timeout_returns_signaled_without_killing() {
        let (path, args, dir) = fake_pi(
            "quit-zero",
            serde_json::json!({"mode": "echo", "linger_ms": 300}),
        );
        let client = RpcClient::spawn(&path, &args).unwrap();
        let t0 = Instant::now();
        let outcome = client.quit(false, Duration::ZERO);
        assert_eq!(outcome, QuitOutcome::Signaled, "零超时应回 Signaled");
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "Signaled 必须立即返回，实测 {:?}",
            t0.elapsed()
        );
        assert!(!client.exit_observed(), "未等待且未强杀，此刻不应已退出");
        // 信号已发：fake-pi 最终自行退出（linger 300ms 后）
        assert!(
            client.wait_exit(Duration::from_secs(5)),
            "CloseStdin 信号应送达，子进程自行退出"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// force=true ≡ shutdown()：立即强杀回 KilledAfterTimeout，忽略 timeout。
    #[test]
    fn quit_force_kills_immediately_ignoring_timeout() {
        let (path, args, dir) = fake_pi(
            "quit-force",
            serde_json::json!({"mode": "echo", "linger_ms": 60_000}),
        );
        let client = RpcClient::spawn(&path, &args).unwrap();
        let t0 = Instant::now();
        let outcome = client.quit(true, Duration::from_secs(60));
        assert_eq!(outcome, QuitOutcome::KilledAfterTimeout);
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "force 忽略 timeout 立即杀，实测 {:?}",
            t0.elapsed()
        );
        assert!(client.exit_observed(), "强杀后退出通知应置位");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 已退出会话直接回执：先 shutdown 等退出，再 quit → AlreadyExited。
    #[test]
    fn quit_after_exit_returns_already_exited() {
        let (path, args, dir) = fake_pi("quit-already", serde_json::json!({"mode": "echo"}));
        let client = RpcClient::spawn(&path, &args).unwrap();
        client.shutdown();
        assert!(client.wait_exit(Duration::from_secs(5)));
        assert_eq!(
            client.quit(false, Duration::from_secs(5)),
            QuitOutcome::AlreadyExited,
            "已退出时 quit 应直接回 AlreadyExited"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 建一个本次测试专用的入站日志路径（避免多测试共用文件）。
    ///
    /// 输入: tag — 文件名标记；输出: 临时目录下的唯一 `.log` 路径
    fn temp_log(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "rpc-quit-{tag}-{}-{}.log",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ))
    }

    /// 从日志里取某命令 `type` 首次出现的字节偏移。
    ///
    /// 输入: logged — 日志全文；ty — 命令 `type` 值
    /// 输出: `Some(偏移)`；未出现返回 `None`
    fn logged_offset(logged: &str, ty: &str) -> Option<usize> {
        logged.find(&format!("\"type\":\"{ty}\""))
    }

    /// 退出前队列被清空（task 1.1）：`quit(false)` 在 abort 与关 stdin 之间发
    /// `clear_queue`，回执内容被丢弃、pi 广播 `queue_update(空)` 终局事件。
    #[test]
    fn quit_clears_queue_before_eof() {
        let log = temp_log("clear");
        let (path, args, dir) = fake_pi(
            "quit-clear-queue",
            serde_json::json!({
                "mode": "echo",
                "log": log.to_str().unwrap(),
                "rules": [{
                    "when_types": ["clear_queue"],
                    // 先宣告队列已空，再回带旧内容的应答（库应把内容丢掉）
                    "emit": ["{\"type\":\"queue_update\",\"steering\":[],\"followUp\":[]}"],
                    "reply": {
                        "type": "response",
                        "id": "{{id}}",
                        "success": true,
                        "data": {"steering": ["queued-a"], "followUp": ["queued-b"]}
                    }
                }]
            }),
        );
        let client = RpcClient::spawn(&path, &args).unwrap();
        let outcome = client.quit(false, Duration::from_secs(5));
        assert_eq!(
            outcome,
            QuitOutcome::ExitedGracefully,
            "清队后仍应优雅退出"
        );
        // 终局事件：queue_update(空) 先于 Closed（退出前队列状态确定为已清空）
        let mut saw_clear_update = false;
        let mut saw_closed = false;
        while let Ok(ev) = client.events().recv_timeout(Duration::from_millis(300)) {
            match ev {
                ClientEvent::Event(v) => {
                    let is_update =
                        v.get("type").and_then(|t| t.as_str()) == Some("queue_update");
                    let empty = |key: &str| {
                        v.get(key)
                            .and_then(|a| a.as_array())
                            .is_some_and(|a| a.is_empty())
                    };
                    if is_update && empty("steering") && empty("followUp") {
                        saw_clear_update = true;
                    }
                }
                ClientEvent::Closed => {
                    saw_closed = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(saw_clear_update, "应收到 queue_update(空) 终局事件");
        assert!(saw_closed, "事件流应以 Closed 收尾");
        // 顺序约束：abort 行先于 clear_queue 行，且两行都在 EOF 之前
        // （fake-pi 读到 EOF 即停读，能进日志就证明早于关写端）
        let logged = std::fs::read_to_string(&log).unwrap_or_default();
        let abort_at = logged_offset(&logged, "abort")
            .unwrap_or_else(|| panic!("日志应含 abort，实际: {logged:?}"));
        let clear_at = logged_offset(&logged, "clear_queue")
            .unwrap_or_else(|| panic!("日志应含 clear_queue，实际: {logged:?}"));
        assert!(
            abort_at < clear_at,
            "abort 必须先于 clear_queue，日志: {logged:?}"
        );
        let _ = std::fs::remove_file(&log);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 零超时三令入队（task 1.2）：`quit(false, ZERO)` 仍按 abort → clear_queue
    /// 顺序写出后立即返 `Signaled`，不等回执、不强杀，子进程自行退出。
    #[test]
    fn quit_zero_enqueues_abort_clear_and_close() {
        let log = temp_log("zero-clear");
        let (path, args, dir) = fake_pi(
            "quit-zero-clear",
            serde_json::json!({
                "mode": "echo",
                "linger_ms": 200,
                "log": log.to_str().unwrap()
            }),
        );
        let client = RpcClient::spawn(&path, &args).unwrap();
        let t0 = Instant::now();
        let outcome = client.quit(false, Duration::ZERO);
        assert_eq!(outcome, QuitOutcome::Signaled, "零超时应回 Signaled");
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "Signaled 必须立即返回，实测 {:?}",
            t0.elapsed()
        );
        assert!(
            client.wait_exit(Duration::from_secs(5)),
            "三令入队后子进程应自行退出"
        );
        let logged = std::fs::read_to_string(&log).unwrap_or_default();
        let abort_at = logged_offset(&logged, "abort")
            .unwrap_or_else(|| panic!("零超时也要入队 abort，实际: {logged:?}"));
        let clear_at = logged_offset(&logged, "clear_queue")
            .unwrap_or_else(|| panic!("零超时也要入队 clear_queue，实际: {logged:?}"));
        assert!(
            abort_at < clear_at,
            "abort 必须先于 clear_queue，日志: {logged:?}"
        );
        let _ = std::fs::remove_file(&log);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 路径门控之一（task 1.3）：`force=true` 强杀路径不发清队。
    #[test]
    fn quit_force_does_not_clear_queue() {
        let log = temp_log("force-clear");
        let (path, args, dir) = fake_pi(
            "quit-force-clear",
            serde_json::json!({
                "mode": "echo",
                "linger_ms": 60_000,
                "log": log.to_str().unwrap()
            }),
        );
        let client = RpcClient::spawn(&path, &args).unwrap();
        assert_eq!(
            client.quit(true, Duration::from_secs(60)),
            QuitOutcome::KilledAfterTimeout
        );
        let logged = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(
            logged_offset(&logged, "clear_queue").is_none(),
            "force 路径不得发清队，日志: {logged:?}"
        );
        let _ = std::fs::remove_file(&log);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 路径门控之二（task 1.3）：`AlreadyExited` 幂等回执不发清队。
    #[test]
    fn quit_already_exited_does_not_clear_queue() {
        let log = temp_log("already-clear");
        let (path, args, dir) = fake_pi(
            "quit-already-clear",
            serde_json::json!({"mode": "echo", "log": log.to_str().unwrap()}),
        );
        let client = RpcClient::spawn(&path, &args).unwrap();
        client.shutdown();
        assert!(client.wait_exit(Duration::from_secs(5)));
        assert_eq!(
            client.quit(false, Duration::from_secs(5)),
            QuitOutcome::AlreadyExited
        );
        let logged = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(
            logged_offset(&logged, "clear_queue").is_none(),
            "已退出路径不得发清队，日志: {logged:?}"
        );
        let _ = std::fs::remove_file(&log);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 清队失败不中断退出（task 1.4）：`clear_queue` 无应答（silent）时 quit 仍在
    /// 预算量级内收尾并回收子进程，不中止、不悬挂。
    #[test]
    fn quit_clear_failure_does_not_interrupt() {
        let log = temp_log("clear-fail");
        let (path, args, dir) = fake_pi(
            "quit-clear-fail",
            serde_json::json!({
                "mode": "echo",
                "log": log.to_str().unwrap(),
                "rules": [{"when_types": ["clear_queue"], "silent": true}]
            }),
        );
        let client = RpcClient::spawn(&path, &args).unwrap();
        let t0 = Instant::now();
        let outcome = client.quit(false, Duration::from_millis(400));
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "不得无限期悬挂（清队已超时），实测 {:?}",
            t0.elapsed()
        );
        // 进入时有活进程，因此只可能是"自行退出"或"超时强杀"两态之一
        assert!(
            matches!(
                outcome,
                QuitOutcome::ExitedGracefully | QuitOutcome::KilledAfterTimeout
            ),
            "清队失败不得改判回执，实际 {outcome:?}"
        );
        assert!(
            client.wait_exit(Duration::from_secs(5)),
            "失败后仍需关 stdin 并回收子进程"
        );
        let logged = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(
            logged_offset(&logged, "clear_queue").is_some(),
            "清队命令确实已发出，日志: {logged:?}"
        );
        let _ = std::fs::remove_file(&log);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
