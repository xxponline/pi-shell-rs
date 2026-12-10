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
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kameo::actor::{ActorRef, Spawn};
use kameo::error::SendError;
use kameo::message::{Context, Message};
use kameo::reply::DelegatedReply;
use serde_json::Value;

use crate::rpc::{ClientError, ClientEvent, CommandSender, QuitOutcome, ResponsePolicy, RpcClient};

/// `Drop` 在优雅在途时的等待短窗上界（design D6）。
///
/// 与 `quit` 的剩余 timeout 取小后作为销毁时的退出等待上界；零超时
/// （`Signaled`）形态的优雅截止期至少也给一个短窗，保证 dispose 有机会跑完。
const DROP_GRACE_WINDOW: Duration = Duration::from_millis(500);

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

/// 会话活动观察口（spec: 会话活动观察口；design D1/D2）。
///
/// 单原子位的共享句柄：`Clone` + `Send` + `Sync`——[`RpcSession::activity`]
/// 取得后可在任意线程同步读取（不产生事件订阅、不改变事件流向）。
/// 位由事件泵线程维护：spawn 时按探活快照播种，wire 事件翻转
/// （`agent_start`/`turn_start`/`compaction_start` 置忙，
/// `agent_settled`/`compaction_end` 置闲，design D3）。
/// 与会话同寿命；非单调（忙闲可反复翻转，故不入 [`Liveness`]）。
#[derive(Clone, Debug)]
pub struct Activity(Arc<AtomicBool>);

impl Activity {
    /// 按探活快照创建观察口。
    ///
    /// 功能: 以 `isStreaming || isCompacting` 播种忙闲位（design D2 种子口径）；
    /// 输入: probe — `get_state` 的 data 对象（字段可缺失、类型可不符）；
    /// 输出: 新句柄——两字段任一为 true 即忙；缺失或非布尔一律按闲
    ///       （新会话默认闲，与“等待用户输入”一致）。
    fn from_probe(probe: &Value) -> Self {
        let flag = |key: &str| probe.get(key).and_then(Value::as_bool).unwrap_or(false);
        Self(Arc::new(AtomicBool::new(
            flag("isStreaming") || flag("isCompacting"),
        )))
    }

    /// 读忙闲位（纯原子读，任意线程可调）。
    ///
    /// 功能: 读取“执行中”位；
    /// 输入: 无；
    /// 输出: true=agent run 活跃（流式与工具执行）或压缩中，false=等待用户输入
    ///       （含队列 pending 但 run 未活跃）。会话关闭时**不复位**，故宿主
    ///       推徽章 MUST 先判存活三态（spec 场景「会话关闭后忙位保留关闭前状态」）。
    pub fn busy(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    /// 翻转忙闲位（事件泵线程写入；design D3：翻转先于事件转发）。
    ///
    /// 功能: 按 wire 事件置位（幂等）；
    /// 输入: busy — true 置忙（执行开始）、false 置闲（执行结束）；
    /// 输出: 无返回值；副作用为位更新（写 Release，读方 Acquire 同步）。
    fn set_busy(&self, busy: bool) {
        self.0.store(busy, Ordering::Release);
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

/// 单个 wire 事件对活动位的翻转意图（design D2 事件集）。
///
/// 功能: 把事件 `type` 映射为活动位取值（翻转集的唯一判定点）；
/// 输入: kind — wire 事件的 `type` 字段（未知类型合法，含非执行态事件）；
/// 输出: `Some(true)`=置忙、`Some(false)`=置闲、`None`=不翻转。
///       `turn_end` 不置闲（run 未 settled 前仍为忙，与 `get_state` 判据同口径）；
///       独立 `bash` 执行不在集合内（其结束信号不经事件泵，design D2）。
fn activity_flip(kind: &str) -> Option<bool> {
    match kind {
        "agent_start" | "turn_start" | "compaction_start" => Some(true),
        "agent_settled" | "compaction_end" => Some(false),
        _ => None,
    }
}

/// 事件泵：把 `RpcClient` 的事件流逐条 tell 进 actor 扇出。
///
/// 输入: events — `RpcClient::take_events()` 的接收端（泵线程独占）；
///       actor — 路由 actor 引用（持有其强引用直至泵退出）；
///       liveness — 存活观察口（design D3：首见会话输出置 saw_event，
///       `Closed` 转发/通道断开置 closed，泵退出清 process_alive）；
///       activity — 活动观察口（design D3：按 [`activity_flip`] 在**转发之前**
///       翻转忙闲位，故订阅方收到事件时读取必已一致）。
/// 输出: 无返回值；副作用为事件逐条转发 + 观察位翻转；`Closed` 转发后退出，
///       通道断开（显式 shutdown 路径未发 `Closed`）则补发一次 `Closed`
///       让订阅方感知会话结束；actor 已停则直接退出。
///       泵退出**不**复位活动位（spec 场景「会话关闭后忙位保留关闭前状态」）。
fn pump_events(
    events: Receiver<ClientEvent>,
    actor: ActorRef<RpcActor>,
    liveness: Liveness,
    activity: Activity,
) {
    let mut closed_forwarded = false;
    while let Ok(event) = events.recv() {
        // 会话输出（含解析错误）证明进程在产出 → 置“已见事件”。
        if matches!(event, ClientEvent::Event(_) | ClientEvent::ParseError { .. }) {
            liveness.mark_saw_event();
        }
        // 活动位：与 mark_saw_event 同位、同样先翻转后转发（design D3）。
        if let ClientEvent::Event(json) = &event
            && let Some(kind) = json.get("type").and_then(Value::as_str)
            && let Some(busy) = activity_flip(kind)
        {
            activity.set_busy(busy);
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
    /// 活动观察口（design D1/D2：单忙闲位，spawn 按探活播种、泵线程翻转；
    /// 宿主轮询读之即得徽章数据）。
    activity: Activity,
    /// 优雅退出在途截止期（design D6）：`Some(deadline)` = 已发退出信号、
    /// pi 正在优雅收尾（含 `Signaled` 返回后）；确认退出/强杀后清为 `None`。
    /// `Drop` 据此决定先等退出还是直接强杀（写 Release / 读 Acquire 同三原子约定）。
    graceful: Mutex<Option<Instant>>,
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
        // 活动位在泵启动前播种（design D2：种子数据在探活时已在手）。
        let activity = Activity::from_probe(&probe);
        let pump_activity = activity.clone();
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Session, move || {
            pump_events(events, pump_actor, pump_liveness, pump_activity)
        });

        Ok(RpcSession {
            actor,
            client,
            events: Some(primary_rx),
            probe,
            liveness,
            activity,
            graceful: Mutex::new(None),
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

    /// 活动观察口（spec: 会话活动观察口；design D1/D2）。
    ///
    /// 功能: 返回忙闲位的共享句柄——事件泵线程维护、任意线程同步读
    ///       （宿主据此渲染活动徽章），不产生事件订阅、不改变事件流向；
    /// 输入: 无；
    /// 输出: [`Activity`] 句柄（Clone + Send + Sync，读取见其方法）。
    pub fn activity(&self) -> Activity {
        self.activity.clone()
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

    /// 请求退出（优雅链或强杀），阻塞至四态回执（spec: 会话句柄的优雅退出）。
    ///
    /// 功能: 转调 [`RpcClient::quit`] 并原样透传回执；`force=false` 时维护
    ///   优雅在途截止期（design D6，供 `Drop` 决定先等还是强杀）——
    ///   阻塞形态返回即已确认退出/已强杀则清位，`Signaled`（零超时只发信号）
    ///   返回后保持在途；`force=true` 强杀完成即清位。
    /// 输入: force — 是否强杀（true 忽略 timeout）；timeout — 优雅等待上界
    ///   （ZERO = 只发信号不等待）。
    /// 输出: [`QuitOutcome`] 四态回执；**阻塞**（`Signaled` 立即返回），
    ///   宿主 MUST 在后台执行器/工作线程调用，本层不另起线程。
    pub fn quit(&self, force: bool, timeout: Duration) -> QuitOutcome {
        if force {
            let outcome = self.client.quit(true, timeout);
            // 强杀完成（或本就已退出），优雅在途状态随之结束。
            *self.graceful.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return outcome;
        }
        // 优雅截止期：自信号发出起至少一个短窗（零超时形态 Drop 仍有完整短窗）。
        let budget = timeout.max(DROP_GRACE_WINDOW);
        *self.graceful.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(Instant::now() + budget);
        let outcome = self.client.quit(false, timeout);
        if outcome != QuitOutcome::Signaled {
            // 阻塞形态返回即已确认退出（或已兑底强杀）——在途状态结束。
            *self.graceful.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        outcome
    }
}

impl Drop for RpcSession {
    /// 会话句柄销毁即回收 pi 子进程（与显式 [`RpcSession::shutdown`] 幂等叠加）。
    ///
    /// 优雅在途（design D6）：先等退出通知（上界 = 短窗与优雅截止期剩余量
    /// 取小），观察到退出则跳过强杀（不报断 pi 的 dispose）；等待内未退出
    /// 才兑底强杀。优雅不在途时行为与既有逐字节一致（立即强杀）。
    fn drop(&mut self) {
        let deadline = self
            .graceful
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(deadline) = deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if self.client.wait_exit(remaining.min(DROP_GRACE_WINDOW)) {
                return; // 优雅退出已完成：跳过 kill
            }
        }
        self.client.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Instant;

    /// 造一个拷贝式 fake pi（复制 exe + 旁挂 behavior.json，design D2）。
    ///
    /// 功能: 把 fake-pi 复制进独立目录并写旁挂行为；
    /// 输入: name — 目录区分名；behavior — 行为 JSON；
    /// 输出: 可执行路径字符串（调用方以 `&[]` 参数 spawn）。
    fn write_script(name: &str, behavior: serde_json::Value) -> String {
        let dir = std::env::temp_dir().join(format!("gpui-actor-{name}-{}", std::process::id()));
        crate::test_util::copy_fake(
            &dir,
            &format!("fake-pi{}", std::env::consts::EXE_SUFFIX),
            behavior,
        )
        .to_string_lossy()
        .into_owned()
    }

    /// 正常应答行为：get_state 回 data；`first` 先发无 id 事件再回 data。
    fn ok_behavior() -> serde_json::Value {
        serde_json::json!({
            "mode": "echo",
            "rules": [
                {
                    "when_types": ["get_state"],
                    "reply": {"type":"response","id":"{{id}}","success":true,"data":{"model":"m1"}}
                },
                {
                    "when_types": ["first"],
                    "emit": ["{\"type\":\"agent_start\"}"],
                    "reply": {"type":"response","id":"{{id}}","success":true,"data":{"a":1}}
                }
            ]
        })
    }

    /// ask 路由 + 事件扇出：ask 收到 data，主订阅与额外订阅都收到无 id 事件。
    ///
    /// 功能: 验证 spec「命令经路由层往返」「事件扇出」两条 scenario；
    /// 输入: 无（自建 fake pi）；
    /// 输出: 断言通过（probe 原样返回、ask==data、两订阅均见 agent_start）。
    #[tokio::test]
    async fn ask_routes_and_fanout_reaches_all_subscribers() {
        let path = write_script("route", ok_behavior());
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
        // 记下自身 pid 后永不应答（silent 规则吞掉一切请求）
        let path = write_script(
            "probefail",
            serde_json::json!({
                "mode": "echo",
                "pid": pidfile,
                "rules": [{"silent": true}]
            }),
        );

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
        let path = write_script("shutdown", ok_behavior());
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
    /// 输入: 无（ok_behavior 假件）；
    /// 输出: 断言通过（三阶段位序与预期一致）。
    #[tokio::test]
    async fn liveness_bits_flip_across_lifecycle() {
        let path = write_script("liveness", ok_behavior());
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

    /// 活动位按探活快照播种（task 1.1；spec: 探活快照播种）。
    ///
    /// 功能: 验证三种种子口径——`isStreaming=true` 置忙、两字段皆 false 置闲、
    ///       字段缺失置闲（兼验仅 `isCompacting=true` 置忙与类型不符按闲）；
    /// 输入: 无（就地构造探活 JSON）；
    /// 输出: 断言通过（位值与 design D2 种子口径一致）。
    #[test]
    fn activity_seeds_from_probe_snapshot() {
        let busy = |v: serde_json::Value| Activity::from_probe(&v).busy();
        assert!(
            busy(serde_json::json!({"isStreaming": true})),
            "isStreaming=true 应置忙"
        );
        assert!(
            busy(serde_json::json!({"isCompacting": true})),
            "isCompacting=true 应置忙"
        );
        assert!(
            busy(serde_json::json!({"isStreaming": true, "isCompacting": true})),
            "两字段皆真应置忙"
        );
        assert!(
            !busy(serde_json::json!({"isStreaming": false, "isCompacting": false})),
            "两字段皆假应置闲"
        );
        assert!(!busy(serde_json::json!({})), "字段缺失应置闲");
        assert!(
            !busy(serde_json::json!({"isStreaming": "yes"})),
            "类型不符应置闲"
        );
    }

    /// 发一条命令并阻塞等到它触发的**单个**事件（task 1.2/1.3 辅助）。
    ///
    /// 功能: 命令往返后从主订阅取回该命令触发的事件原文——单事件命令使
    ///       泵无后续可翻的事件，消除“读位时位已前进”的竞态；
    /// 输入: session — 会话；cmd — 命令 `type`（fake pi 规则按此发射事件）；
    /// 输出: 收到的完整事件 JSON（供断言类型或喂给 `SessionState`）；
    ///       非事件 / 超时 panic。
    async fn ask_expect_single_event(session: &RpcSession, cmd: &str) -> Value {
        session
            .ask(
                serde_json::json!({"type": cmd}),
                Duration::from_secs(5),
                ResponsePolicy::RequireSuccess,
            )
            .await
            .expect("ask 应成功");
        match session.events().recv_timeout(Duration::from_secs(2)) {
            Ok(ClientEvent::Event(v)) => v,
            other => panic!("应收到单个事件，得到 {other:?}"),
        }
    }

    /// 取事件的 `type` 字段名（缺失回 "?"）。
    ///
    /// 功能: 便于断言事件种类；
    /// 输入: v — 事件 JSON；
    /// 输出: `type` 字符串切片。
    fn event_type(v: &Value) -> &str {
        v.get("type").and_then(|t| t.as_str()).unwrap_or("?")
    }

    /// 探活回执的“忙”判据（design D2：`isStreaming || isCompacting`）。
    ///
    /// 功能: 用与活动位同口径把 `get_state` 的 data 归约为忙闲；
    /// 输入: data — 回执对象（字段可缺失、类型可不符）；
    /// 输出: true=忙；缺失/非布尔一律 false。
    fn probe_busy(data: &Value) -> bool {
        let flag = |k: &str| data.get(k).and_then(Value::as_bool).unwrap_or(false);
        flag("isStreaming") || flag("isCompacting")
    }

    /// 每个命令只发射一个 wire 事件的 fake pi 行为（task 1.2）。
    ///
    /// 功能: 构造翻转集全五事件的规则表（一命令一事件，便于逐点断言）；
    /// 输入: 无；
    /// 输出: 行为 JSON（`get_state` 回空 data，其余各命令发单个事件 + 应答）。
    fn flip_behavior() -> serde_json::Value {
        let rule = |cmd: &str, event: &str, data: serde_json::Value| {
            serde_json::json!({
                "when_types": [cmd],
                "emit": [format!("{{\"type\":\"{event}\"}}")],
                "reply": {"type":"response","id":"{{id}}","success":true,"data":data}
            })
        };
        serde_json::json!({
            "mode": "echo",
            "rules": [
                // get_state 不得发事件（探活应答不许污染事件流）。
                {
                    "when_types": ["get_state"],
                    "reply": {"type":"response","id":"{{id}}","success":true,"data":{}}
                },
                rule("e_start", "agent_start", serde_json::json!({})),
                rule("e_turnend", "turn_end", serde_json::json!({})),
                rule("e_settled", "agent_settled", serde_json::json!({})),
                rule("e_compact", "compaction_start", serde_json::json!({})),
                rule("e_compactend", "compaction_end", serde_json::json!({})),
            ]
        })
    }

    /// 活动位按 wire 事件序列翻转（task 1.2；spec: 执行期为忙、回到输入期为闲）。
    ///
    /// 功能: 逐事件验证翻转集口径——`agent_start` 置忙、`turn_end` **不**置闲
    ///       （run 未 settled）、`agent_settled` 置闲、`compaction_start` 置忙、
    ///       `compaction_end` 置闲；
    /// 输入: 无（fake pi 一命令一事件）；
    /// 输出: 断言通过（每个事件后的位与 design D2 一致）。
    #[tokio::test]
    async fn activity_flips_follow_wire_events_in_order() {
        let path = write_script("activityflip", flip_behavior());
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let act = session.activity();
        assert!(!act.busy(), "探活皆假：初始应闲");

        assert_eq!(event_type(&ask_expect_single_event(&session, "e_start").await), "agent_start");
        assert!(act.busy(), "agent_start 后应忙");

        assert_eq!(
            event_type(&ask_expect_single_event(&session, "e_turnend").await),
            "turn_end"
        );
        assert!(act.busy(), "turn_end 不置闲：run 未 settled 前仍为忙（design D2）");

        assert_eq!(
            event_type(&ask_expect_single_event(&session, "e_settled").await),
            "agent_settled"
        );
        assert!(!act.busy(), "agent_settled 后应闲");

        assert_eq!(
            event_type(&ask_expect_single_event(&session, "e_compact").await),
            "compaction_start"
        );
        assert!(act.busy(), "compaction_start 后应忙");

        assert_eq!(
            event_type(&ask_expect_single_event(&session, "e_compactend").await),
            "compaction_end"
        );
        assert!(!act.busy(), "compaction_end 后应闲");

        session.shutdown();
    }

    /// 翻转先于事件转发（task 1.2；spec: 翻转先于事件转发）。
    ///
    /// 功能: 订阅方（额外订阅）收到 `agent_start` 的那一刻读取活动位，已为忙；
    /// 输入: 无（fake pi 只发这一个事件，故无“位已前进”的竞态）；
    /// 输出: 断言通过（happens-before：翻转 -> 扇出）。
    #[tokio::test]
    async fn activity_flip_precedes_event_forwarding() {
        let path = write_script("activityorder", flip_behavior());
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let act = session.activity();
        let sub = session.subscribe().await;
        assert!(!act.busy(), "事件到达前应闲");

        session
            .ask(
                serde_json::json!({"type": "e_start"}),
                Duration::from_secs(5),
                ResponsePolicy::RequireSuccess,
            )
            .await
            .expect("ask 应成功");
        match sub.recv_timeout(Duration::from_secs(2)) {
            Ok(ClientEvent::Event(_)) => {
                assert!(act.busy(), "订阅方收到事件时活动位应已翻为忙");
            }
            other => panic!("额外订阅应收到事件，得到 {other:?}"),
        }
        session.shutdown();
    }

    /// 活动位与探活回执同真值（task 1.3a；design Risks 第一条）。
    ///
    /// 功能: 在 agent 维度逐点对账——pi 在 `agent_start` 前置真、在
    ///       `agent_settled` 前清假（源码 `_startRun` / `_emitAgentSettled`），
    ///       故“事件已被订阅端收到（位已翻）→ 再发 `get_state`”时，回执
    ///       判据与位 MUST 同真值；压缩维度不在此测（pi 是 emit 先、`finally`
    ///       清控制器后，事件后回执仍为真 —— 由 task 1.2 的事件驱动期望覆盖）；
    /// 输入: 无（fake pi 以 `when` 子串区分“事件后的 get_state”与探活握手）；
    /// 输出: 断言通过（忙与闲两个方向均一致）。
    #[tokio::test]
    async fn activity_matches_probe_snapshot_after_agent_events() {
        use serde_json::json;
        let reply = |data: Value| json!({"type":"response","id":"{{id}}","success":true,"data":data});
        let path = write_script(
            "activityprobe",
            json!({
                "mode": "echo",
                "rules": [
                    // 事件后的 get_state（when 子串命中），回执按 pi 事件后真值脚本化。
                    {"when": "after_start_marker", "when_types": ["get_state"],
                     "reply": reply(json!({"isStreaming": true}))},
                    {"when": "after_settled_marker", "when_types": ["get_state"],
                     "reply": reply(json!({"isStreaming": false}))},
                    // 探活握手：两字段皆无 → 闲（种子不干扰后续比对）。
                    {"when_types": ["get_state"], "reply": reply(json!({}))},
                    {"when_types": ["e_start"], "emit": ["{\"type\":\"agent_start\"}"],
                     "reply": reply(json!({}))},
                    {"when_types": ["e_settled"], "emit": ["{\"type\":\"agent_settled\"}"],
                     "reply": reply(json!({}))},
                ]
            }),
        );
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let act = session.activity();
        assert!(!act.busy(), "探活皆假：初始应闲");

        // 方向一：执行开始 → 位忙，回执亦忙。
        assert_eq!(
            event_type(&ask_expect_single_event(&session, "e_start").await),
            "agent_start"
        );
        let snap = session
            .ask(
                serde_json::json!({"type": "get_state", "after": "after_start_marker"}),
                Duration::from_secs(5),
                ResponsePolicy::RequireSuccess,
            )
            .await
            .expect("get_state 应成功");
        assert!(probe_busy(&snap), "回执按 pi 事件后真值应为忙");
        assert_eq!(act.busy(), probe_busy(&snap), "agent_start 后位与回执应同真值");

        // 方向二：run settled → 位闲，回执亦闲。
        assert_eq!(
            event_type(&ask_expect_single_event(&session, "e_settled").await),
            "agent_settled"
        );
        let snap = session
            .ask(
                serde_json::json!({"type": "get_state", "after": "after_settled_marker"}),
                Duration::from_secs(5),
                ResponsePolicy::RequireSuccess,
            )
            .await
            .expect("get_state 应成功");
        assert!(!probe_busy(&snap), "回执按 pi 事件后真值应为闲");
        assert_eq!(act.busy(), probe_busy(&snap), "agent_settled 后位与回执应同真值");

        session.shutdown();
    }

    /// 活动位与组件相位同屏一致（task 1.3b）。
    ///
    /// 功能: 同一条事件序列既经泵翻转活动位、又喂给 [`crate::session::SessionState`]
    ///       （组件状态行 `● streaming` / `○ idle` 的来源），逐事件断言
    ///       `bit == (phase == Streaming || compacting)` —— 守住“徽章与状态行
    ///       同屏一致”这条无规格覆盖的口径，防未来新增相位事件只改一处；
    /// 输入: 无（fake pi 一命令一事件，事件原文直接喂归约）；
    /// 输出: 断言通过（每个事件后两者一致）。
    #[tokio::test]
    async fn activity_bit_agrees_with_transcript_phase() {
        use crate::session::{Phase, SessionState};

        let path = write_script("activityphase", flip_behavior());
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let act = session.activity();
        let mut state = SessionState::new();

        for cmd in ["e_start", "e_turnend", "e_settled", "e_compact", "e_compactend"] {
            let event = ask_expect_single_event(&session, cmd).await;
            state.handle(&event);
            let phase_busy = state.phase == Phase::Streaming || state.compacting;
            assert_eq!(
                act.busy(),
                phase_busy,
                "{cmd}: 活动位应与组件相位一致（phase={:?}, compacting={}）",
                state.phase,
                state.compacting
            );
        }

        session.shutdown();
    }

    /// 关闭后忙位保留关闭前状态（task 1.2；spec: 会话关闭后忙位保留关闭前状态）。
    ///
    /// 功能: run 活跃期 shutdown → 泵退出后 `closed()==true`，而活动位**不**复位
    ///       （“已关闭且忙” = 关闭前正在执行，宿主据此区分中断与正常退出）；
    /// 输入: 无（fake pi 一命令一事件）；
    /// 输出: 断言通过（位不被泵退出抹掉，design Risks 的反向约束）。
    #[tokio::test]
    async fn activity_survives_session_close_while_busy() {
        let path = write_script("activityclose", flip_behavior());
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let act = session.activity();
        let lv = session.liveness();
        assert_eq!(
            event_type(&ask_expect_single_event(&session, "e_start").await),
            "agent_start"
        );
        assert!(act.busy(), "run 活跃期应忙");

        session.shutdown();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !(lv.closed() && !lv.process_alive()) {
            assert!(Instant::now() < deadline, "shutdown 后 2s 内应 closed 且清存活");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(lv.closed(), "关闭后 closed 应置位");
        assert!(
            act.busy(),
            "关闭后忙位 MUST NOT 复位（保留关闭前状态）"
        );
    }

    /// 探活即忙：会话句柄上的活动位构造后即已播种（task 1.1）。
    ///
    /// 功能: 验证 [`RpcSession::activity`] 暴露的位取自 `get_state` 探活快照
    ///       （不是首个事件后才生效）；
    /// 输入: 无（fake pi 的 get_state 回 `isStreaming:true`）；
    /// 输出: 断言通过（构造后即忙、且此时尚未见过任何事件）。
    #[tokio::test]
    async fn session_activity_seeded_busy_from_probe() {
        let path = write_script(
            "activityseed",
            serde_json::json!({
                "mode": "echo",
                "rules": [{
                    "when_types": ["get_state"],
                    "reply": {
                        "type":"response","id":"{{id}}","success":true,
                        "data":{"isStreaming":true}
                    }
                }]
            }),
        );
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        assert!(
            session.activity().busy(),
            "探活 isStreaming=true → 构造后活动位即忙"
        );
        assert!(
            !session.liveness().saw_event(),
            "播种不依赖事件：此时尚未见过任何会话事件"
        );
        session.shutdown();
    }

    /// 三态推导语义序列（task 1.3；spec: 三态推导 scenario）。
    ///
    /// 功能: 验证 存活未见事件=starting→已见事件=running→已关闭/进程终止
    ///       =exited 的推导口径与状态序列；
    /// 输入: 无（ok_behavior 假件）；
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

        let path = write_script("threestate", ok_behavior());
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
    /// 输入: 无（ok_behavior 假件）；
    /// 输出: 断言通过（订阅数前后一致、并发读不 panic）。
    #[tokio::test]
    async fn liveness_read_keeps_subscriber_count_and_is_thread_safe() {
        let path = write_script("livobs", ok_behavior());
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
    /// 输入: 无（ok_behavior 假件）；
    /// 输出: 断言通过（id 相同、shutdown 生效）。
    #[tokio::test]
    async fn actor_ref_is_stable_and_session_stays_usable() {
        let path = write_script("actorref", ok_behavior());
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
    /// 输入: 无（ok_behavior 假件）；
    /// 输出: 断言通过（废弃前 1、扇出后 0）。
    #[tokio::test]
    async fn discard_events_prunes_primary_subscriber_on_next_fanout() {
        let path = write_script("discard", ok_behavior());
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
    /// 输入: 无（ok_behavior 假件）；
    /// 输出: should_panic（"events already taken"）。
    #[tokio::test]
    #[should_panic(expected = "events already taken")]
    async fn discard_events_twice_panics_like_take_events() {
        let path = write_script("discard2", ok_behavior());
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

    /// 轮询等待 `Liveness::closed` 置位（shutdown 后子进程退出的观察口）。
    ///
    /// 功能: 每 20ms 读一次 closed 位直至置位或超时；
    /// 输入: session — 被观察会话；bound — 等待上界；
    /// 输出: true = 界内已 closed；false = 超时未置位。
    fn wait_closed(session: &RpcSession, bound: Duration) -> bool {
        let lv = session.liveness();
        let deadline = Instant::now() + bound;
        while Instant::now() < deadline {
            if lv.closed() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        lv.closed()
    }

    /// 造一个带 pid 记录的 fake-pi 行为（拿 pid 文件供存活断言）。
    ///
    /// 功能: 在 behavior JSON 上叠加 `pid` 字段（启动时写自身 pid）；
    /// 输入: name — 目录名；base — 基础行为；pid_file — pid 落盘路径；
    /// 输出: 可执行路径字符串（拷贝式 spawn）。
    fn write_script_with_pid(
        name: &str,
        base: serde_json::Value,
        pid_file: &std::path::Path,
    ) -> String {
        let mut beh = base;
        beh["pid"] = serde_json::Value::String(pid_file.to_string_lossy().into_owned());
        write_script(name, beh)
    }

    /// 轮询等待 pid 消失（子进程被回收）。
    ///
    /// 功能: 每 50ms 探测进程存活直至消失或超时；
    /// 输入: pid_file — fake-pi 启动时写的 pid 文件；bound — 等待上界；
    /// 输出: true = 界内进程已消失；false = 超时仍存活。
    fn wait_pid_gone(pid_file: &std::path::Path, bound: Duration) -> bool {
        let pid = fs::read_to_string(pid_file)
            .unwrap_or_default()
            .trim()
            .to_string();
        if pid.is_empty() {
            return false;
        }
        let deadline = Instant::now() + bound;
        while Instant::now() < deadline {
            if !process_alive(&pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        !process_alive(&pid)
    }

    /// task 3.1 四态回执之一：空闲会话 quit(false) → ExitedGracefully。
    ///
    /// 功能: 验证 spec「会话句柄的优雅退出」正控回执；
    /// 输入: 无（echo 假件读 EOF 即退）；
    /// 输出: 断言通过（回执 + 退出通知置位 + 二次 quit 幂等）。
    #[test]
    fn session_quit_graceful_returns_exited() {
        let path = write_script("q-graceful", serde_json::json!({"mode": "echo"}));
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        assert_eq!(
            session.quit(false, Duration::from_secs(5)),
            QuitOutcome::ExitedGracefully,
            "echo 读 EOF 即退应回 ExitedGracefully"
        );
        // 二次 quit 幂等：已退出 → AlreadyExited，不 panic 不重复发信号
        assert_eq!(
            session.quit(false, Duration::from_secs(1)),
            QuitOutcome::AlreadyExited,
            "二次 quit 应回 AlreadyExited"
        );
        let _ = fs::remove_dir_all(std::env::temp_dir().join(format!(
            "gpui-actor-q-graceful-{}",
            std::process::id()
        )));
    }

    /// task 3.1 四态回执之一：零超时只发信号 → Signaled（立即返回、不强杀）。
    ///
    /// 功能: 验证 spec「零超时只发信号立即返回」；
    /// 输入: 无（echo + linger 300ms 假件）；
    /// 输出: 断言通过（回执、返回耗时短、进程未立即被杀、最终自行退出）。
    #[test]
    fn session_quit_zero_timeout_returns_signaled() {
        let path = write_script(
            "q-signaled",
            serde_json::json!({"mode": "echo", "linger_ms": 300}),
        );
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let t0 = Instant::now();
        let outcome = session.quit(false, Duration::ZERO);
        assert_eq!(outcome, QuitOutcome::Signaled, "零超时应回 Signaled");
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "Signaled 必须立即返回，实测 {:?}",
            t0.elapsed()
        );
        assert!(
            session.liveness().process_alive(),
            "Signaled 不强杀，此刻进程应仍存活"
        );
        // 信号已送达：进程自行退出（linger 300ms 后）
        assert!(
            wait_closed(&session, Duration::from_secs(5)),
            "CloseStdin 信号应送达，子进程自行退出"
        );
        let _ = fs::remove_dir_all(std::env::temp_dir().join(format!(
            "gpui-actor-q-signaled-{}",
            std::process::id()
        )));
    }

    /// task 3.1 四态回执之一：超时未退 → 兑底强杀回 KilledAfterTimeout。
    ///
    /// 功能: 验证 spec「优雅超时以强杀收尾」；
    /// 输入: 无（echo + linger 60s 假件，quit 超时 400ms）；
    /// 输出: 断言通过（回执、子进程确实被回收、不无限期悬挂）。
    #[test]
    fn session_quit_timeout_force_kills_lingering_child() {
        let dir = std::env::temp_dir().join(format!(
            "gpui-actor-q-timeout-{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("建 pid 目录");
        let pid_file = dir.join("pid.txt");
        let path = write_script_with_pid(
            "q-timeout",
            serde_json::json!({"mode": "echo", "linger_ms": 60_000}),
            &pid_file,
        );
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let t0 = Instant::now();
        let outcome = session.quit(false, Duration::from_millis(400));
        assert_eq!(outcome, QuitOutcome::KilledAfterTimeout, "应超时强杀");
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "不得无限期悬挂，实测 {:?}",
            t0.elapsed()
        );
        assert!(
            wait_pid_gone(&pid_file, Duration::from_secs(3)),
            "强杀后子进程必须被回收（无僵尸）"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// task 3.1 四态回执之一：已退出会话 → AlreadyExited（幂等不 panic）。
    ///
    /// 功能: 验证 spec「已退出会话直接回执」；
    /// 输入: 无（先 shutdown 等退出再 quit）；
    /// 输出: 断言通过（回执）。
    #[test]
    fn session_quit_after_exit_returns_already_exited() {
        let path = write_script("q-already", serde_json::json!({"mode": "echo"}));
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        session.shutdown();
        assert!(wait_closed(&session, Duration::from_secs(5)), "shutdown 后应 closed");
        assert_eq!(
            session.quit(false, Duration::from_secs(5)),
            QuitOutcome::AlreadyExited,
            "已退出时应回 AlreadyExited"
        );
        let _ = fs::remove_dir_all(std::env::temp_dir().join(format!(
            "gpui-actor-q-already-{}",
            std::process::id()
        )));
    }

    /// task 3.2 Drop 分支：优雅在途时销毁句柄先等短窗再兑底强杀（design D6）。
    ///
    /// 功能: 验证 spec「优雅在途期间销毁句柄不掐断退出」的兑底路径；
    /// 输入: 无（quit(false, ZERO) → Signaled 后立即 drop，假件 linger 60s 不退）；
    /// 输出: 断言通过——drop 耗时 ≥ 300ms（先等短窗而非立即杀）、
    ///       ≤ 5s（不悬挂）、子进程最终被回收。
    #[test]
    fn drop_during_graceful_waits_window_then_force_kills() {
        let dir = std::env::temp_dir().join(format!(
            "gpui-actor-drop-graceful-{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("建 pid 目录");
        let pid_file = dir.join("pid.txt");
        let path = write_script_with_pid(
            "drop-graceful",
            serde_json::json!({"mode": "echo", "linger_ms": 60_000}),
            &pid_file,
        );
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        // 零超时只发信号：优雅在途（已关 stdin、pi 假件拖住不退）
        assert_eq!(
            session.quit(false, Duration::ZERO),
            QuitOutcome::Signaled,
            "应为 Signaled（优雅在途）"
        );
        let t0 = Instant::now();
        drop(session);
        let elapsed = t0.elapsed();
        assert!(
            elapsed >= Duration::from_millis(300),
            "优雅在途时 Drop 必须先等短窗（design D6），不得立即杀，实测 {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "短窗等待后应兑底强杀，不得悬挂，实测 {elapsed:?}"
        );
        assert!(
            wait_pid_gone(&pid_file, Duration::from_secs(3)),
            "兑底强杀后子进程必须被回收"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// task 3.2 Drop 分支：无优雅在途时销毁即杀（既有行为不变）。
    ///
    /// 功能: 验证 spec「quit 未在途时的销毁保持既有强杀语义」；
    /// 输入: 无（spawn 后不 quit 直接 drop，假件无 linger 但未收 EOF 不会自退）；
    /// 输出: 断言通过——drop 立即返回（< 300ms，无短窗等待）且子进程被回收。
    #[test]
    fn drop_without_graceful_kills_immediately() {
        let dir = std::env::temp_dir().join(format!(
            "gpui-actor-drop-plain-{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("建 pid 目录");
        let pid_file = dir.join("pid.txt");
        let path =
            write_script_with_pid("drop-plain", serde_json::json!({"mode": "echo"}), &pid_file);
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let t0 = Instant::now();
        drop(session);
        let elapsed = t0.elapsed();
        assert!(
            elapsed < Duration::from_millis(300),
            "无优雅在途时 Drop 应立即强杀（既有行为），不得等短窗，实测 {elapsed:?}"
        );
        assert!(
            wait_pid_gone(&pid_file, Duration::from_secs(3)),
            "强杀后子进程必须被回收"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
