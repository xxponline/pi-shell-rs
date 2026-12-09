//! Session-style RPC client over [`Transport`].
//!
//! Responsibilities beyond the raw transport:
//! - assign/forward a unique command `id`
//! - resolve a `response` to the caller waiting on that id
//! - fan every id-less top-level message out on the events receiver
//!
//! A single background pump thread owns the transport and multiplexes queued
//! commands, the stdout event stream, and per-command deadlines.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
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
    /// Kill the child process and stop the pump (session shutdown).
    Shutdown,
}

struct Waiter {
    value: Value,
    deadline: Instant,
    policy: ResponsePolicy,
    reply: Sender<Result<Value, ClientError>>,
}

pub struct RpcClient {
    events: Option<Receiver<ClientEvent>>,
    to_pump: Sender<PumpMessage>,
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
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Session, move || pump(transport, event_tx, from_caller));
        RpcClient {
            events: Some(event_rx),
            to_pump,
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
            deadline: Instant::now() + timeout,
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
            deadline: Instant::now() + timeout,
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

fn pump(
    mut transport: Transport,
    event_tx: Sender<ClientEvent>,
    from_caller: Receiver<PumpMessage>,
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
                PumpMessage::Shutdown => {
                    transport.shutdown();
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

        // 2. Expire waiters whose deadline passed.
        let now = Instant::now();
        waiters.retain(|_, w| {
            if w.deadline <= now {
                let _ = w.reply.send(Err(ClientError::Timeout));
                false
            } else {
                true
            }
        });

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
                let _ = event_tx.send(ClientEvent::Closed);
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                for (_, w) in waiters.drain() {
                    let _ = w
                        .reply
                        .send(Err(ClientError::Transport("stdout closed".into())));
                }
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
}
