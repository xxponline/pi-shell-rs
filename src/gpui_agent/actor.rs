//! 核心薄层：kameo RPC 路由 actor（design D3）。
//!
//! 职责边界（spec: 核心薄层 RPC 路由）：拥有 `RpcClient` 的命令通道，
//! 交互命令以请求-应答（ask）转发并按 id 匹配响应，会话事件以通知（tell）
//! 扇出给全部订阅方；**不做状态归约**——归约由各前端自带的
//! [`crate::session::SessionState`] 完成。
//!
//! 生命周期（design D3 实施期细化）：[`RpcSession`] 持有 `RpcClient`
//! （shutdown / Drop 回收子进程，幂等），actor 持其 `CommandSender` 子集；
//! 事件由独立泵线程从 `take_events()` 读出后 tell 进 actor 扇出。

use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use kameo::actor::{ActorRef, Spawn};
use kameo::error::SendError;
use kameo::message::{Context, Message};
use kameo::reply::DelegatedReply;
use serde_json::Value;

use crate::rpc::{ClientError, ClientEvent, CommandSender, ResponsePolicy, RpcClient};

/// 交互命令请求（spec: 核心薄层 RPC 路由——ask 形态）。
#[derive(Debug, Clone)]
pub struct CommandRequest {
    /// 待转发的命令 JSON（如 `{"type":"prompt",...}`），id 由泵线程注入。
    pub value: Value,
    /// 等待响应的超时；超时返回 [`ClientError::Timeout`]。
    pub timeout: Duration,
    /// 成功判定策略（`RequireSuccess` / `AcceptError`）。
    pub policy: ResponsePolicy,
}

/// 登记一个事件订阅方（spec: 事件扇出——支持多订阅前端）。
pub struct Subscribe {
    /// 订阅方的事件接收端；actor 扇出时发送失败即视为失效并剔除。
    pub tx: Sender<ClientEvent>,
}

/// 会话存活观察口（spec: 会话存活观察口；design D3）。
///
/// 三个原子位的共享句柄：`Clone` + `Send` + `Sync`——[`RpcSession::liveness`]
/// 取得后可在任意线程同步读取（spec「任意线程同步调用」），不产生事件
/// 订阅、不改变事件流向。位由事件泵线程维护：
/// - `process_alive`：spawn 成功置真，事件泵退出置假；
/// - `saw_event`：泵首见会话输出（`Event`/`ParseError`）置真；
/// - `closed`：`Closed` 转发或通道断开置真——**先于** `process_alive` 清位，
///   故三态推导先判 `closed || !process_alive` 再判 `saw_event` 不会误判
///   （中间态只有“已关但尚未清存活”一种，映射同为 exited）。
#[derive(Clone, Debug)]
pub struct Liveness(Arc<LivenessBits>);

/// 存活三原子位存储（[`Liveness`] 内部；事件泵线程写、任意线程读）。
#[derive(Debug)]
struct LivenessBits {
    /// 进程存活（事件泵在跑、事件通道未断）。
    process_alive: AtomicBool,
    /// 已见会话事件（`Event`/`ParseError` 首见置位）。
    saw_event: AtomicBool,
    /// 已关闭（`Closed` 转发或通道断开置位）。
    closed: AtomicBool,
}

impl Liveness {
    /// 创建初始观察口：spawn 成功即“存活、未见事件、未关闭”。
    ///
    /// 功能: 构造三原子位的初始值（design D3 初态）；
    /// 输入: 无；
    /// 输出: 新观察口（process_alive=true，其余两位置假）。
    fn new_running() -> Self {
        Self(Arc::new(LivenessBits {
            process_alive: AtomicBool::new(true),
            saw_event: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        }))
    }

    /// 进程存活位（纯原子读，任意线程可调）。
    ///
    /// 功能: 读取“事件泵在跑”位；
    /// 输入: 无；
    /// 输出: true=进程存活（或尚未观察到断开），false=事件泵已退出。
    pub fn process_alive(&self) -> bool {
        self.0.process_alive.load(Ordering::Acquire)
    }

    /// 已见会话事件位（纯原子读，任意线程可调）。
    ///
    /// 功能: 读取“首见会话输出”位；
    /// 输入: 无；
    /// 输出: true=已收到过 `Event`/`ParseError`。
    pub fn saw_event(&self) -> bool {
        self.0.saw_event.load(Ordering::Acquire)
    }

    /// 已关闭位（纯原子读，任意线程可调）。
    ///
    /// 功能: 读取“`Closed` 转发或通道断开”位；
    /// 输入: 无；
    /// 输出: true=会话已关闭。
    pub fn closed(&self) -> bool {
        self.0.closed.load(Ordering::Acquire)
    }

    /// 置“已见会话事件”（事件泵线程；首见 `Event`/`ParseError`）。
    ///
    /// 功能: 翻转 saw_event 位；
    /// 输入: 无；
    /// 输出: 无副作用为位置真（幂等，重复调用无害）。
    fn mark_saw_event(&self) {
        self.0.saw_event.store(true, Ordering::Release);
    }

    /// 置“已关闭”（事件泵线程；`Closed` 转发前/通道断开时——须先于清
    /// process_alive，保证三态推导中间态不误判）。
    ///
    /// 功能: 翻转 closed 位；
    /// 输入: 无；
    /// 输出: 无副作用为位置真（幂等）。
    fn mark_closed(&self) {
        self.0.closed.store(true, Ordering::Release);
    }

    /// 清“进程存活”（事件泵线程退出时）。
    ///
    /// 功能: 翻转 process_alive 位为假；
    /// 输入: 无；
    /// 输出: 无副作用为位置假（幂等）。
    fn mark_pump_exit(&self) {
        self.0.process_alive.store(false, Ordering::Release);
    }
}

/// kameo 薄层路由 actor：命令交 `RpcClient` 泵线程按 id 路由，
/// 事件由泵线程 tell 进本 actor 后扇出给全部订阅方；不做状态归约。
#[derive(kameo::Actor)]
pub struct RpcActor {
    /// `RpcClient` 的命令句柄（阻塞的 `send_command` 在独立线程执行，
    /// 经 `DelegatedReply` 稍后回执，不拖住事件扇出——design D3 细化）。
    command_sender: CommandSender,
    /// 订阅方接收端列表（扇出时发送失败即剔除）。
    subscribers: Vec<Sender<ClientEvent>>,
}

impl Message<CommandRequest> for RpcActor {
    type Reply = DelegatedReply<Result<Value, ClientError>>;

    /// 把命令交给独立线程执行阻塞的 `send_command`，立即归还应答权。
    ///
    /// 输入: msg — 命令 JSON + 超时 + 成功策略；
    ///       ctx — 取得 `DelegatedReply` 标记与一次性回执句柄。
    /// 输出: `DelegatedReply` 标记（ask 方稍后收到 `Result<Value, ClientError>`）；
    ///       无回执句柄（tell 形态）时命令仍执行、结果丢弃。
    async fn handle(
        &mut self,
        msg: CommandRequest,
        ctx: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        let (delegated, reply_sender) = ctx.reply_sender();
        let sender = self.command_sender.clone();
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
            let result = sender.send_command(msg.value, msg.timeout, msg.policy);
            if let Some(reply) = reply_sender {
                reply.send(result);
            }
        });
        delegated
    }
}

impl Message<Subscribe> for RpcActor {
    type Reply = ();

    /// 把订阅方接收端登记进扇出列表。
    ///
    /// 输入: sub — 携带订阅方 `Sender` 的登记消息；
    /// 输出: 无返回值；副作用为列表追加一项（后续事件起参与扇出）。
    async fn handle(&mut self, sub: Subscribe, _: &mut Context<Self, Self::Reply>) {
        self.subscribers.push(sub.tx);
    }
}

/// 测试观测口：查询当前扇出订阅方数量（tasks 1.2/2.5 前置——`subscribers`
/// 字段私有，断言“观察口不增订阅/死订阅方已剔除”需经 actor 查询）。
#[cfg(test)]
pub struct SubscriberCount;

#[cfg(test)]
impl Message<SubscriberCount> for RpcActor {
    type Reply = usize;

    /// 返回订阅方列表当前长度。
    ///
    /// 输入: 无（观测消息）；
    /// 输出: 扇出列表项数（含主订阅；失效项下次扇出时才剔除）。
    async fn handle(&mut self, _: SubscriberCount, _: &mut Context<Self, Self::Reply>) -> usize {
        self.subscribers.len()
    }
}

impl Message<ClientEvent> for RpcActor {
    type Reply = ();

    /// 把一条会话事件扇出给全部存活订阅方，失效接收端就地剔除。
    ///
    /// 输入: event — 无 id 的会话事件 / 解析错误 / 关闭通知；
    /// 输出: 无返回值；副作用为逐订阅方投递 + 剔除断开的订阅方。
    async fn handle(&mut self, event: ClientEvent, _: &mut Context<Self, Self::Reply>) {
        self.subscribers
            .retain(|tx| tx.send(event.clone()).is_ok());
    }
}

/// 进程级共享 tokio 运行时（kameo actor 的调度宿主；多线程、自驱动，
/// 首次使用时惰性创建，进程生命周期内存活）。
///
/// 功能: 提供 `Handle::current()` 供 `RpcActor::spawn` 落任务；
/// 输入: 无；
/// 输出: `'static` 运行时引用（构建失败即 panic，无运行时则 actor 无法工作）。
fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("无法创建 tokio 运行时")
    })
}

/// 事件泵：把 `RpcClient` 的事件流逐条 tell 进 actor 扇出。
///
/// 输入: events — `RpcClient::take_events()` 的接收端（泵线程独占）；
///       actor — 路由 actor 引用（持有其强引用直至泵退出）；
///       liveness — 存活观察口（design D3：首见会话输出置 saw_event，
///       `Closed` 转发/通道断开置 closed，泵退出清 process_alive）。
/// 输出: 无返回值；副作用为事件逐条转发 + 观察位翻转；`Closed` 转发后退出，
///       通道断开（显式 shutdown 路径未发 `Closed`）则补发一次 `Closed`
///       让订阅方感知会话结束；actor 已停则直接退出。
fn pump_events(events: Receiver<ClientEvent>, actor: ActorRef<RpcActor>, liveness: Liveness) {
    let mut closed_forwarded = false;
    while let Ok(event) = events.recv() {
        // 会话输出（含解析错误）证明进程在产出 → 置“已见事件”。
        if matches!(event, ClientEvent::Event(_) | ClientEvent::ParseError { .. }) {
            liveness.mark_saw_event();
        }
        if matches!(event, ClientEvent::Closed) {
            // 先置 closed 再转发/清存活：三态推导中间态不误判（design D3）。
            liveness.mark_closed();
            closed_forwarded = true;
        }
        if actor.tell(event).blocking_send().is_err() {
            liveness.mark_pump_exit();
            return;
        }
        if closed_forwarded {
            liveness.mark_pump_exit();
            return;
        }
    }
    // 通道断开且未转发过 Closed：补发一次（spec: 事件扇出/关闭感知）。
    liveness.mark_closed();
    let _ = actor.tell(ClientEvent::Closed).blocking_send();
    liveness.mark_pump_exit();
}

/// 会话句柄：拥有 `RpcClient`（关闭权与子进程回收）+ 路由 actor + 主事件订阅。
///
/// 主订阅在事件泵启动**之前**建立， spawn 与订阅之间无事件丢失窗口；
/// 额外订阅方经 [`RpcSession::subscribe`] 登记。
pub struct RpcSession {
    /// 路由 actor 引用（ask 命令 / tell 登记订阅）。
    actor: ActorRef<RpcActor>,
    /// RPC 客户端（shutdown 幂等；Drop 时自动回收 pi 子进程）。
    client: RpcClient,
    /// 主事件订阅（spawn 时即建立，零丢失窗口）；`take_events` 后为 None。
    events: Option<Receiver<ClientEvent>>,
    /// `get_state` 探活的原始返回（核心不做归约，交前端 apply）。
    pub probe: Value,
    /// 存活观察口（design D3：三原子位，事件泵线程维护、任意线程同步读）。
    liveness: Liveness,
}

impl RpcSession {
    /// 拉起 `pi --mode rpc`、探活并建立路由 actor 与事件泵。
    ///
    /// 功能: spawn 子进程 → `get_state` 探活（15s 超时）→ 建 actor/主订阅/泵线程；
    /// 输入: binary — pi 可执行文件路径；extra_args — 透传参数（如 `-e <ext>`）；
    ///       cwd — 子进程工作目录（`None` 继承）；
    /// 输出: 成功返回 [`RpcSession`]（`probe` 字段为探活原始数据）；
    ///       失败返回中文可读 `Err`（spawn 失败 / 探活失败，且已杀子进程）。
    /// 须在任意线程调用（内部自建共享运行时，不依赖调用方 tokio 上下文）。
    pub fn spawn(
        binary: &str,
        extra_args: &[String],
        cwd: Option<&Path>,
    ) -> Result<RpcSession, String> {
        Self::spawn_with_probe_timeout(binary, extra_args, cwd, Duration::from_secs(15))
    }

    /// [`RpcSession::spawn`] 叠加子进程环境变量（工具桥：addr + token）。
    ///
    /// 功能: 同 `spawn`，但向 pi 子进程注入环境变量（工具注入装配用）。
    /// 输入: binary/extra_args/cwd 同 `spawn`；env — `(变量名, 值)` 对，
    ///       叠加在继承环境之上（空切片 = 与 `spawn` 行为一致）；
    /// 输出: 成功返回 [`RpcSession`]；失败返回中文可读 `Err`
    ///       （spawn 失败 / 探活失败，且已杀子进程）。
    pub fn spawn_with_env(
        binary: &str,
        extra_args: &[String],
        cwd: Option<&Path>,
        env: &[(String, String)],
    ) -> Result<RpcSession, String> {
        Self::spawn_with_probe_timeout_env(
            binary,
            extra_args,
            cwd,
            env,
            Duration::from_secs(15),
        )
    }

    /// [`RpcSession::spawn`] 的探活超时可调形态（测试用短超时）。
    ///
    /// 功能: 同 `spawn`，探活截止期由 `probe_timeout` 控制；
    /// 输入: 同 `spawn` + probe_timeout — `get_state` 的等待上限；
    /// 输出: 同 `spawn`。
    fn spawn_with_probe_timeout(
        binary: &str,
        extra_args: &[String],
        cwd: Option<&Path>,
        probe_timeout: Duration,
    ) -> Result<RpcSession, String> {
        Self::spawn_with_probe_timeout_env(binary, extra_args, cwd, &[], probe_timeout)
    }

    /// [`RpcSession::spawn_with_probe_timeout`] 叠加子进程环境变量。
    ///
    /// 功能: 探活超时与 env 都可调的形态（测试与工具注入共用）；
    /// 输入: binary/extra_args/cwd 同上；env — 子进程环境变量对；
    ///       probe_timeout — `get_state` 等待上限；
    /// 输出: 同 `spawn`（失败时已杀子进程）
    fn spawn_with_probe_timeout_env(
        binary: &str,
        extra_args: &[String],
        cwd: Option<&Path>,
        env: &[(String, String)],
        probe_timeout: Duration,
    ) -> Result<RpcSession, String> {
        let mut client = RpcClient::spawn_with(binary, extra_args, cwd, env)
            .map_err(|e| format!("无法启动 pi ({binary}): {e}"))?;
        let probe = match client.send_command(
            serde_json::json!({"type": "get_state"}),
            probe_timeout,
            ResponsePolicy::RequireSuccess,
        ) {
            Ok(data) => data,
            Err(e) => {
                // 探活失败：杀子进程后返回可读错误（spec: 启动探活与错误提示）。
                client.shutdown();
                return Err(format!("pi 探活失败 (get_state): {e}"));
            }
        };

        let events = client.take_events();
        let command_sender = client.command_sender();
        // 主订阅先于事件泵建立：spawn→前端订阅之间零事件丢失。
        let (primary_tx, primary_rx) = mpsc::channel();
        let actor = {
            let _guard = runtime().enter();
            RpcActor::spawn(RpcActor {
                command_sender,
                subscribers: vec![primary_tx],
            })
        };
        let pump_actor = actor.clone();
        let liveness = Liveness::new_running();
        let pump_liveness = liveness.clone();
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Session, move || pump_events(events, pump_actor, pump_liveness));

        Ok(RpcSession {
            actor,
            client,
            events: Some(primary_rx),
            probe,
            liveness,
        })
    }

    /// 主事件订阅只读访问（未被组件接管时可用；已接管则 panic——同
    /// `RpcClient::events` 口径）。
    ///
    /// 功能: 返回主订阅接收端引用；
    /// 输入: 无；
    /// 输出: 事件接收端引用（`take_events` 后 panic）。
    pub fn events(&self) -> &Receiver<ClientEvent> {
        self.events.as_ref().expect("events already taken")
    }

    /// 取走主事件订阅接收端（组件接管事件泵；再次调用 panic——同
    /// `RpcClient::take_events` 口径）。
    ///
    /// 功能: 所有权移交调用方（通常是 GPUIAgentTerminal 的归约泵）；
    /// 输入: 无（`&mut self`）；
    /// 输出: 主订阅接收端；副作用为内部槽位置空（后续 `events()` panic）。
    pub fn take_events(&mut self) -> Receiver<ClientEvent> {
        self.events.take().expect("events already taken")
    }

    /// 经路由 actor 发送一条交互命令并等待其响应。
    ///
    /// 功能: ask 形态——命令按 id 路由、超时与成功策略由载荷指定；
    /// 输入: value — 命令 JSON；timeout — 等待上限；policy — 成功判定；
    /// 输出: 成功为响应 `data`（`AcceptError` 时可为错误体），
    ///       失败为 [`ClientError`]（超时 / 错误响应 / 泵已停）。
    pub async fn ask(
        &self,
        value: Value,
        timeout: Duration,
        policy: ResponsePolicy,
    ) -> Result<Value, ClientError> {
        match self
            .actor
            .ask(CommandRequest {
                value,
                timeout,
                policy,
            })
            .await
        {
            Ok(data) => Ok(data),
            Err(SendError::HandlerError(e)) => Err(e),
            Err(SendError::Timeout(_)) => Err(ClientError::Timeout),
            Err(e) => Err(ClientError::Transport(e.to_string())),
        }
    }

    /// 登记一个额外的事件订阅方。
    ///
    /// 功能: 新建通道并经 actor 登记，自登记时点起接收事件扇出；
    /// 输入: 无；
    /// 输出: 新订阅方的事件接收端（`ClientEvent` 流，与主订阅同形）。
    pub async fn subscribe(&self) -> Receiver<ClientEvent> {
        let (tx, rx) = mpsc::channel();
        let _ = self.actor.tell(Subscribe { tx }).await;
        rx
    }

    /// 存活观察口（spec: 会话存活观察口；design D3）。
    ///
    /// 功能: 返回三原子位的共享句柄——任意线程同步读取进程存活/已见事件/
    ///       已关闭三位（宿主据此推导 starting→running→exited 三态徽章），
    ///       不产生事件订阅、不改变事件流向；
    /// 输入: 无；
    /// 输出: [`Liveness`] 句柄（Clone + Send + Sync，读取见其方法）。
    pub fn liveness(&self) -> Liveness {
        self.liveness.clone()
    }

    /// 路由 actor 引用的只读访问（宿主形态构造 `from_parts` 自订阅用）。
    ///
    /// 功能: 克隆返回路由 actor 引用（廉价，不转移所有权）；
    /// 输入: 无；
    /// 输出: `ActorRef<RpcActor>` 克隆——两次取用为同一 actor，原会话句柄
    ///       功能不变（仍可 ask/shutdown）。
    pub fn actor_ref(&self) -> ActorRef<RpcActor> {
        self.actor.clone()
    }

    /// 废弃主订阅（design D6：宿主形态构造前调用，防无界积压）。
    ///
    /// 功能: take 主订阅接收端并立即丢弃——接收端已死，扇出下次 send 即
    ///       失败、死订阅方被自动剔除，缓冲不再积压；
    /// 输入: 无（`&mut self`）；
    /// 输出: 无返回值；副作用为主订阅槽位置空。与 [`Self::take_events`]
    ///       互斥、二次调用 panic（同口径）；此后 `events()` 同样 panic。
    pub fn discard_events(&mut self) {
        drop(self.events.take().expect("events already taken"));
    }

    /// 命令发送端克隆（组件 `handle_key` 的提交/中止通道；廉价克隆，
    /// 不借用整个客户端）。
    ///
    /// 功能: 暴露可跨线程的命令句柄；
    /// 输入: 无；
    /// 输出: [`CommandSender`] 克隆（会话存活期内有效，shutdown 后发送报错）。
    pub fn command_sender(&self) -> CommandSender {
        self.client.command_sender()
    }

    /// 关闭会话：杀 pi 子进程并停泵（幂等；此后 `ask` 报 Transport 错）。
    ///
    /// 功能: 向泵线程发 Shutdown（泵退出 → 事件通道断开 → 订阅方收到
    ///       补发的 `Closed`）；
    /// 输入: 无；
    /// 输出: 无返回值；副作用为子进程回收（可重复调用）。
    pub fn shutdown(&self) {
        self.client.shutdown();
    }
}

impl Drop for RpcSession {
    /// 会话句柄销毁即回收 pi 子进程（与显式 [`RpcSession::shutdown`] 幂等叠加）。
    fn drop(&mut self) {
        self.client.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write as _;
    use std::time::Instant;

    /// 写一个可执行 fake pi 脚本到独立临时目录（模式同 `rpc/client.rs` 测试）。
    ///
    /// 功能: 落盘 shell 脚本并赋可执行位；
    /// 输入: name — 目录区分名；body — 脚本正文（含 shebang）；
    /// 输出: 脚本绝对路径字符串（unix 上 chmod 755）。
    fn write_script(name: &str, body: &str) -> String {
        let dir = std::env::temp_dir().join(format!("gpui-actor-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fake-pi.sh");
        let mut f = fs::File::create(&path).unwrap();
        f.write_all(body.as_bytes()).unwrap();
        drop(f);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        path.to_string_lossy().into_owned()
    }

    /// 正常应答脚本：get_state 回 data；`first` 先发无 id 事件再回 data。
    const OK_SCRIPT: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  cmd=$(printf '%s' "$line" | sed -n 's/.*"type":"\([^"]*\)".*/\1/p')
  if [ "$cmd" = "get_state" ]; then
    printf '{"type":"response","id":"%s","success":true,"data":{"model":"m1"}}\n' "$id"
  fi
  if [ "$cmd" = "first" ]; then
    printf '{"type":"agent_start"}\n'
    printf '{"type":"response","id":"%s","success":true,"data":{"a":1}}\n' "$id"
  fi
done
"#;

    /// ask 路由 + 事件扇出：ask 收到 data，主订阅与额外订阅都收到无 id 事件。
    ///
    /// 功能: 验证 spec「命令经路由层往返」「事件扇出」两条 scenario；
    /// 输入: 无（自建 fake pi）；
    /// 输出: 断言通过（probe 原样返回、ask==data、两订阅均见 agent_start）。
    #[tokio::test]
    async fn ask_routes_and_fanout_reaches_all_subscribers() {
        let path = write_script("route", OK_SCRIPT);
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        assert_eq!(
            session.probe,
            serde_json::json!({"model": "m1"}),
            "probe 应原样返回 get_state 的 data"
        );

        let sub2 = session.subscribe().await;
        let data = session
            .ask(
                serde_json::json!({"type": "first"}),
                Duration::from_secs(5),
                ResponsePolicy::RequireSuccess,
            )
            .await
            .expect("ask 应收到响应");
        assert_eq!(data, serde_json::json!({"a": 1}), "ask 应返回 data");

        // 主订阅（spawn 时建立）收到无 id 事件。
        match session.events().recv_timeout(Duration::from_secs(2)) {
            Ok(ClientEvent::Event(v)) => assert_eq!(
                v.get("type").and_then(|t| t.as_str()),
                Some("agent_start"),
                "主订阅应收到 agent_start"
            ),
            other => panic!("主订阅应收到 agent_start，得到 {other:?}"),
        }
        // 额外订阅（subscribe 登记）同样收到。
        match sub2.recv_timeout(Duration::from_secs(2)) {
            Ok(ClientEvent::Event(v)) => assert_eq!(
                v.get("type").and_then(|t| t.as_str()),
                Some("agent_start"),
                "额外订阅应收到 agent_start"
            ),
            other => panic!("额外订阅应收到 agent_start，得到 {other:?}"),
        }

        session.shutdown();
    }

    /// 探活失败路径：返回可读 Err 且已杀子进程（spec: 启动探活与错误提示）。
    ///
    /// 功能: 验证 get_state 超时 → spawn 返回「探活失败」Err + 子进程被回收；
    /// 输入: 无（fake pi 记录自身 pid 且永不响应）；
    /// 输出: 断言通过（Err 文案、pid 文件出现、进程最终死亡）。
    #[tokio::test]
    async fn probe_failure_returns_err_and_kills_child() {
        let dir = std::env::temp_dir().join(format!(
            "gpui-actor-probefail-{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let pidfile = dir.join("pid.txt");
        let body = format!(
            "#!/bin/sh\necho $$ > '{}'\nwhile IFS= read -r line; do sleep 1; done\n",
            pidfile.display()
        );
        let path = write_script("probefail", &body);

        let result = RpcSession::spawn_with_probe_timeout(
            &path,
            &[],
            None,
            Duration::from_millis(500),
        );
        let err = match result {
            Ok(_) => panic!("探活超时应返回 Err"),
            Err(e) => e,
        };
        assert!(err.contains("探活失败"), "Err 应含「探活失败」: {err}");

        // 子进程已被回收：pid 文件出现（脚本启动即写），随后进程消失。
        let deadline = Instant::now() + Duration::from_secs(2);
        let pid = loop {
            if let Ok(s) = fs::read_to_string(&pidfile) {
                break s.trim().to_string();
            }
            assert!(Instant::now() < deadline, "fake pi 未写出 pid 文件");
            std::thread::sleep(Duration::from_millis(20));
        };
        let dead_line = Instant::now() + Duration::from_secs(3);
        while process_alive(&pid) {
            assert!(
                Instant::now() < dead_line,
                "探活失败后子进程应被回收 (pid={pid})"
            );
            std::thread::sleep(Duration::from_millis(50));
        }

        let _ = fs::remove_dir_all(&dir);
    }

    /// 缺 bin 路径（task 6.1，参照 embed `spawn_failure` 测试）：不存在的
    /// 二进制 → 中文可读 Err（含「无法启动 pi」），不产生子进程。
    ///
    /// 输入: 构造的不存在路径；输出: 断言通过（Err 可读）。
    #[test]
    fn missing_binary_returns_readable_err() {
        let err = match RpcSession::spawn("/nonexistent/pi-binary-xyz", &[], None) {
            Ok(_) => panic!("缺 bin 应返回 Err"),
            Err(e) => e,
        };
        assert!(err.contains("无法启动 pi"), "Err 应中文可读: {err}");
    }

    /// shutdown 幂等 + 此后 ask 报错 + 订阅方收到 Closed（spec: 关闭感知）。
    ///
    /// 功能: 验证显式 shutdown 可重复调用、后续 ask 返回 Transport、
    ///       主订阅收到补发的 `Closed`；
    /// 输入: 无（fake pi 正常应答）；
    /// 输出: 断言通过。
    #[tokio::test]
    async fn shutdown_is_idempotent_and_fails_subsequent_asks() {
        let path = write_script("shutdown", OK_SCRIPT);
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");

        session.shutdown();
        session.shutdown(); // 幂等，不 panic

        let err = session
            .ask(
                serde_json::json!({"type": "first"}),
                Duration::from_secs(1),
                ResponsePolicy::RequireSuccess,
            )
            .await
            .expect_err("shutdown 后 ask 应报错");
        assert!(
            matches!(err, ClientError::Transport(_)),
            "shutdown 后应为 Transport 错，得到 {err:?}"
        );

        match session.events().recv_timeout(Duration::from_secs(2)) {
            Ok(ClientEvent::Closed) => {}
            other => panic!("订阅方应收到补发的 Closed，得到 {other:?}"),
        }
    }

    /// 查询当前扇出订阅方数量（tasks 1.2/2.5 观测口；ask 排在既有消息后，FIFO 保证读到最新）。
    ///
    /// 功能: 经 actor 观测消息取 `subscribers.len()`；
    /// 输入: session — 被观察的会话；
    /// 输出: 扇出列表项数（含主订阅；失效项下次扇出时才剔除）。
    async fn subscriber_count(session: &RpcSession) -> usize {
        session
            .actor
            .ask(SubscriberCount)
            .await
            .expect("观测口查询应成功")
    }

    /// 存活位三阶段翻转（task 1.1；spec: 会话存活观察口）。
    ///
    /// 功能: 验证 启动→首事件→关闭 三阶段 process_alive/saw_event/closed
    ///       各位翻转正确（design D3：closed 先于 process_alive 清位）；
    /// 输入: 无（OK_SCRIPT fake pi）；
    /// 输出: 断言通过（三阶段位序与预期一致）。
    #[tokio::test]
    async fn liveness_bits_flip_across_lifecycle() {
        let path = write_script("liveness", OK_SCRIPT);
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let lv = session.liveness();

        // 阶段 1：启动成功——存活、未见事件、未关闭。
        assert!(lv.process_alive(), "spawn 后进程应存活");
        assert!(!lv.saw_event(), "spawn 后不应已见事件");
        assert!(!lv.closed(), "spawn 后不应已关闭");

        // 阶段 2：首会话事件——saw_event 置位，其余不变。
        session
            .ask(
                serde_json::json!({"type": "first"}),
                Duration::from_secs(5),
                ResponsePolicy::RequireSuccess,
            )
            .await
            .expect("ask 应成功");
        // 主订阅收到事件 ⇒ 泵已先置 saw_event 再扇出（happens-before）。
        match session.events().recv_timeout(Duration::from_secs(2)) {
            Ok(ClientEvent::Event(_)) => {}
            other => panic!("主订阅应收到事件，得到 {other:?}"),
        }
        assert!(lv.saw_event(), "首事件后 saw_event 应置位");
        assert!(lv.process_alive(), "首事件后进程仍应存活");
        assert!(!lv.closed(), "首事件后不应已关闭");

        // 阶段 3：shutdown——泵退出后 closed 置位、process_alive 清位。
        session.shutdown();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !(lv.closed() && !lv.process_alive()) {
            assert!(
                Instant::now() < deadline,
                "shutdown 后 2s 内应 closed=true 且 process_alive=false"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(lv.closed(), "关闭后 closed 应置位");
        assert!(!lv.process_alive(), "关闭后 process_alive 应清位");
    }

    /// 三态推导语义序列（task 1.3；spec: 三态推导 scenario）。
    ///
    /// 功能: 验证 存活未见事件=starting→已见事件=running→已关闭/进程终止
    ///       =exited 的推导口径与状态序列；
    /// 输入: 无（OK_SCRIPT fake pi）；
    /// 输出: 断言通过（三态序列恰为 starting→running→exited）。
    #[tokio::test]
    async fn liveness_derives_three_state_sequence() {
        /// 宿主侧三态推导口径（spec: 已创建未见事件/已见事件且存活/已关闭或进程终止）。
        fn derive(lv: &Liveness) -> &'static str {
            if lv.closed() || !lv.process_alive() {
                "exited"
            } else if lv.saw_event() {
                "running"
            } else {
                "starting"
            }
        }

        let path = write_script("threestate", OK_SCRIPT);
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let lv = session.liveness();
        assert_eq!(derive(&lv), "starting", "存活未见事件应推导为 starting");

        session
            .ask(
                serde_json::json!({"type": "first"}),
                Duration::from_secs(5),
                ResponsePolicy::RequireSuccess,
            )
            .await
            .expect("ask 应成功");
        match session.events().recv_timeout(Duration::from_secs(2)) {
            Ok(ClientEvent::Event(_)) => {}
            other => panic!("主订阅应收到事件，得到 {other:?}"),
        }
        assert_eq!(derive(&lv), "running", "已见事件且存活应推导为 running");

        session.shutdown();
        let deadline = Instant::now() + Duration::from_secs(2);
        while derive(&lv) != "exited" {
            assert!(
                Instant::now() < deadline,
                "shutdown 后 2s 内应推导为 exited"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(derive(&lv), "exited", "已关闭/进程终止应推导为 exited");
    }

    /// 观察口不介入数据面 + 多线程并发读（task 1.2；spec: 观察口不介入数据面）。
    ///
    /// 功能: 验证 liveness() 调用不改变扇出订阅方数量，且观察句柄
    ///       （Clone+Send+Sync）可多线程并发读无数据竞争；
    /// 输入: 无（OK_SCRIPT fake pi）；
    /// 输出: 断言通过（订阅数前后一致、并发读不 panic）。
    #[tokio::test]
    async fn liveness_read_keeps_subscriber_count_and_is_thread_safe() {
        let path = write_script("livobs", OK_SCRIPT);
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let before = subscriber_count(&session).await;
        assert_eq!(before, 1, "spawn 后应仅主订阅一个订阅方");

        // 多次观察调用不增不减订阅方。
        for _ in 0..10 {
            let lv = session.liveness();
            let _ = (lv.process_alive(), lv.saw_event(), lv.closed());
        }
        assert_eq!(
            subscriber_count(&session).await,
            before,
            "观察口调用不应改变扇出订阅方数量"
        );

        // 观察句柄多线程并发读（Send+Sync，任意线程可调）。
        let lv = session.liveness();
        let workers: Vec<_> = (0..8)
            .map(|_| {
                let lv = lv.clone();
                crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
                    for _ in 0..1_000 {
                        let _ = (lv.process_alive(), lv.saw_event(), lv.closed());
                    }
                })
            })
            .collect();
        for w in workers {
            w.join().expect("并发读不应 panic");
        }
        assert_eq!(
            subscriber_count(&session).await,
            before,
            "并发读后订阅方数量仍应不变"
        );

        // 额外订阅后观察仍不干扰。
        let _extra = session.subscribe().await;
        assert_eq!(
            subscriber_count(&session).await,
            before + 1,
            "新订阅应可登记"
        );
        let _ = session.liveness().process_alive();
        assert_eq!(
            subscriber_count(&session).await,
            before + 1,
            "观察口不应剔除或新增订阅方"
        );
    }

    /// actor 引用只读访问（task 2.1；spec: 宿主形态构造前置）。
    ///
    /// 功能: 验证两次 actor_ref() 得到同一 actor、且原会话句柄仍可
    ///       shutdown（只读访问不转移所有权）；
    /// 输入: 无（OK_SCRIPT fake pi）；
    /// 输出: 断言通过（id 相同、shutdown 生效）。
    #[tokio::test]
    async fn actor_ref_is_stable_and_session_stays_usable() {
        let path = write_script("actorref", OK_SCRIPT);
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");

        let a1 = session.actor_ref();
        let a2 = session.actor_ref();
        assert_eq!(a1.id(), a2.id(), "两次取用应为同一 actor");
        assert!(a1.is_alive(), "取用时 actor 应存活");

        // 原句柄仍可 shutdown（actor_ref 不转移所有权）。
        session.shutdown();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !session.liveness().closed() {
            assert!(Instant::now() < deadline, "shutdown 后 closed 应置位");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// 废弃主订阅后死订阅方被剔除、无积压（task 2.5；design D6）。
    ///
    /// 功能: 验证 discard_events() 后扇出 N 条事件，观测口计数不含主订阅
    ///       （死订阅方在下次扇出时被剔除——接收端已丢弃，缓冲随之释放，
    ///       不可能积压）；
    /// 输入: 无（OK_SCRIPT fake pi）；
    /// 输出: 断言通过（废弃前 1、扇出后 0）。
    #[tokio::test]
    async fn discard_events_prunes_primary_subscriber_on_next_fanout() {
        let path = write_script("discard", OK_SCRIPT);
        let mut session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        assert_eq!(subscriber_count(&session).await, 1, "spawn 后应仅主订阅");

        session.discard_events();
        // 接收端已丢弃（积压缓冲随 drop 释放）；剔除发生在下次扇出 send 失败。
        for i in 0..3 {
            session
                .actor
                .tell(ClientEvent::Event(serde_json::json!({"i": i})))
                .await
                .expect("扇出应成功");
        }
        // ask 排在 3 条 tell 之后（FIFO）：应答时死订阅方已被 retain 剔除。
        assert_eq!(
            subscriber_count(&session).await,
            0,
            "扇出后主订阅死订阅方应被剔除、无积压"
        );
    }

    /// discard_events 二次调用 panic——与 take_events 同口径（task 2.5）。
    ///
    /// 功能: 验证 discard/take 互斥、二次废弃 panic 文案与 take_events 一致；
    /// 输入: 无（OK_SCRIPT fake pi）；
    /// 输出: should_panic（"events already taken"）。
    #[tokio::test]
    #[should_panic(expected = "events already taken")]
    async fn discard_events_twice_panics_like_take_events() {
        let path = write_script("discard2", OK_SCRIPT);
        let mut session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        session.discard_events();
        session.discard_events();
    }

    /// 查询本 pid 是否存活（`ps -p <pid> -o pid=`；unix 测试口径）。
    ///
    /// 功能: 进程存活探测；
    /// 输入: pid — 目标进程号（十进制字符串）；
    /// 输出: true = 存活（ps 成功且有输出），false = 已消失/探测失败。
    fn process_alive(pid: &str) -> bool {
        std::process::Command::new("ps")
            .args(["-p", pid, "-o", "pid="])
            .output()
            .map(|o| o.status.success() && !o.stdout.is_empty())
            .unwrap_or(false)
    }
}
