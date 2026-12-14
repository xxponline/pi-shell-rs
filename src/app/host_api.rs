//! 宿主会话操作句柄（`add-host-session-api` D1）。
//!
//! embed 与 GPUI DebugView 各自持有 `commander` / `session_handle` / 回流注入点
//! 三样原料，本模块把它们收成一个句柄，两边调用**同一份实现**——避免为
//! 调试台另写一套平行逻辑。
//!
//! 依赖方向：`gpui_agent → app`（单向），本模块不感知任何前端。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::RwLock;

use crate::app::event::{AsyncKind, EventSink, UiEvent};
use crate::app::sessions::{list_current_sessions, session_id_from_path};
use crate::rpc::{CommandSender, ResponsePolicy};

/// 会话列表条目（宿主 API 的返回类型；定义在会话模块，此处再导出使其对
/// 宿主可命名——`app::sessions` 本身是 crate 可见）。
pub use crate::app::sessions::SessionItem;

/// 宿主会话操作句柄：5 个宿主接口的唯一实现。
///
/// 三原料各自的角色：
/// - `commander` —— 直连 pi 发命令（切换/新建的三连 RPC）
/// - `session_handle` —— 与 App / 工具桥共享的会话路径真相（判定"当前会话"
///   与有界同步等待的观察点）
/// - `sink` —— 回流注入点（design D2）：需要界面响应的事件经它入队；
///   headless（无界面实体）用 [`EventSink::Detached`]，不接管回流
#[derive(Clone)]
pub struct HostApi {
    /// 命令句柄（直连 RPC）。
    commander: CommandSender,
    /// 会话路径共享句柄（与 App / 桥同一份）。
    session_handle: Arc<RwLock<Option<PathBuf>>>,
    /// 回流注入点（单向入队，不等待处理结果；headless 时丢弃）。
    sink: EventSink,
    /// 会话列表目录覆盖。产线恒 `None`（用选择器同源的 cwd 作用域目录）；
    /// 测试注入固定临时目录，避免并发争抢全局 `PI_CODING_AGENT_SESSION_DIR`
    /// （该 env 会被其它测试读取，注入即竞态）。
    session_dir: Option<PathBuf>,
    /// 会话工作目录锚点（`fix-resume-list-cwd-scope` D3/D4）：pi 实际运行
    /// 目录，与 `App::set_session_cwd` 同一值（已规范化）。`None` = 未注入，
    /// 回退 pi-shell 进程 cwd（与选择器同源）。
    session_cwd: Option<PathBuf>,
    /// 项目信任三态槽（change `trust-visibility-and-approve` D6）：与 `App` 同一
    /// 份 `Arc`，由 `with_trust_slot` 接入；未接入时恒为 `None`（未知）。
    /// 只读，不发起任何命令往返。
    trust_slot: Arc<RwLock<Option<bool>>>,
}

impl HostApi {
    /// 控制面的成文接口集合（spec: embedder-contract「受支持嵌入用法由本仓定义并可测」）。
    ///
    /// 功能: 本仓单侧声明对外承诺的控制面方法名，供接口文档、调试台逐项入口
    ///       与契约测试三处对齐；
    /// 输入: 无（编译期常量）；
    /// 输出: 方法名切片；**本表之外的公开项不承诺稳定**，新增控制面方法 MUST
    ///       同步加入本表与调试台入口，否则契约测试报红
    pub const SURFACE: &'static [&'static str] = &[
        "session_id",
        "list_session",
        "switch_session",
        "new_session",
        "set_input_locked",
        "wait_state",
        "deliver",
        "trust_state",
    ];

    /// 构造宿主会话操作句柄。
    ///
    /// 功能: 把三样原料收成可克隆的句柄；
    /// 输入: commander — 命令句柄；session_handle — 会话路径共享句柄；
    ///       sink — 回流注入点（[`EventSink::Channel`] 接活的事件循环）
    /// 输出: `Self`；句柄可 `Clone`，多处并发持有安全（原料本身线程安全）
    pub fn new(
        commander: CommandSender,
        session_handle: Arc<RwLock<Option<PathBuf>>>,
        sink: EventSink,
    ) -> Self {
        Self {
            commander,
            session_handle,
            sink,
            session_dir: None,
            session_cwd: None,
            trust_slot: Arc::new(RwLock::new(None)),
        }
    }

    /// 构造 headless 控制面（无界面实体，回流不接管）。
    ///
    /// 功能: 等价 [`Self::new`] 但 sink 取 [`EventSink::Detached`]；
    /// 输入: commander — 命令句柄；session_handle — 会话路径共享句柄
    ///       （数据面句柄，不依赖任何界面）；
    /// 输出: `Self`；`session_id` / `list_session` / `wait_state` / `deliver`
    ///       照常可用，`set_input_locked` 与会话操作的界面回填事件被静默丢弃
    pub fn headless(commander: CommandSender, session_handle: Arc<RwLock<Option<PathBuf>>>) -> Self {
        Self::new(commander, session_handle, EventSink::Detached)
    }

    /// 用指定会话目录构造（隔离全局 env 竞态；仅测试用）。
    ///
    /// 功能: 覆盖 [`Self::list_session`] 的数据源为固定目录；
    /// 输入: dir — 会话目录
    /// 输出: `Self`；产线不使用本构造器（走 [`Self::new`] / [`Self::headless`]）
    pub fn with_session_dir(mut self, dir: PathBuf) -> Self {
        self.session_dir = Some(dir);
        self
    }

    /// 用指定会话工作目录锚点构造（`fix-resume-list-cwd-scope` D3）。
    ///
    /// 功能: 让 [`Self::list_session`] 与 `/resume` 选择器锚在同一项目——
    ///       gpui `--cwd` / embed `EmbedConfig.cwd` 与宿主进程 cwd 不一致时
    ///       仍列出 pi 所在项目的会话；注入前统一规范化（同
    ///       `App::set_session_cwd`），builder 形式不破坏既有 `new` 签名；
    /// 输入: cwd — 会话工作目录（pi 实际运行目录；相对路径以进程 cwd 为
    ///       基准绝对化）；`None` = 清空回退
    /// 输出: `Self`（链式）；不影响 `session_handle` 与回流注入点
    pub fn with_session_cwd(mut self, cwd: Option<PathBuf>) -> Self {
        self.session_cwd = cwd.map(|p| crate::app::sessions::normalize_cwd(&p));
        self
    }

    /// 接入信任三态槽（change `trust-visibility-and-approve` D6）。
    ///
    /// 功能: 让控制面读到与 `App` 同一份信任状态（`App::trust_slot()` 的克隆）；
    ///       不接入时 [`Self::trust_state`] 恒返未知；
    /// 输入: slot — 共享槽（`None` 未知 / `Some(false)` 未信任 / `Some(true)` 已信任）；
    /// 输出: `Self`（链式）；只换读点，不改变槽内值
    pub fn with_trust_slot(mut self, slot: Arc<RwLock<Option<bool>>>) -> Self {
        self.trust_slot = slot;
        self
    }

    /// 查询当前 Agent 的项目信任状态（spec: 宿主查询项目信任状态）。
    ///
    /// 功能: 读共享槽得到三态结论（与界面状态格同源）；
    /// 输入: 无；
    /// 输出: `Some(true)` 已信任 / `Some(false)` 未信任 / `None` 未知（未收到报告、
    ///       扩展缺席、切会话空窗或本句柄未接入槽）。纯读，无命令往返，锁中毒时
    ///       取中毒值继续读（不 panic）
    pub fn trust_state(&self) -> Option<bool> {
        *self.trust_slot.read().unwrap_or_else(|e| e.into_inner())
    }

    /// 取当前会话标识。
    ///
    /// 功能: 由共享会话路径派生标识（文件名首个 `_` 之后的段，与 pi
    ///       `header.id` 同源）；
    /// 输入: 无
    /// 输出: `Some(标识)` = 已有会话；`None` = 尚无会话或文件名不合规。
    ///       纯读，不产生任何命令往返
    pub fn session_id(&self) -> Option<String> {
        let path = {
            let guard = self
                .session_handle
                .read()
                .unwrap_or_else(|e| e.into_inner());
            guard.clone()
        }?;
        session_id_from_path(&path)
    }

    /// 列出当前可切换的会话。
    ///
    /// 功能: 复用人机会话选择器的同一数据源（cwd 作用域）；锚点优先取
    ///       注入的会话工作目录（`with_session_cwd`），未注入回退 pi-shell
    ///       进程 cwd——与 `/resume` 选择器同源；
    /// 输入: 无
    /// 输出: 会话列表（mtime 倒序，每项含 `id`）；目录缺失或不可读时为空。
    ///       与 `/resume` 选择器所列一致，不含任何命令往返
    pub fn list_session(&self) -> Vec<SessionItem> {
        match &self.session_dir {
            Some(dir) => crate::app::sessions::list_sessions(dir),
            None => match &self.session_cwd {
                Some(cwd) => crate::app::sessions::list_current_sessions_at(cwd),
                None => list_current_sessions(),
            },
        }
    }

    /// 设置宿主非交互接管（锁/解锁输入）。
    ///
    /// 功能: 把闸门标志单向入队给事件循环，白名单与等待期间逐字一致；
    /// 输入: on — true = 接管（锁输入），false = 解除
    /// 输出: 无返回值；**不等待处理结果**，通道已关闭或 headless 时静默丢弃
    pub fn set_input_locked(&self, on: bool) {
        self.sink.send(UiEvent::SetInputLocked { on });
    }

    /// 查询当前会话的等待状态（spec: 上层业务可查询等待状态）。
    ///
    /// 功能: 读当前会话路径的伴生等待文件，纯读、不产生命令往返；
    /// 输入: 无（读共享会话句柄 + 伴生等待文件）；
    /// 输出: `Some(WaitState)` = 处于等待（含等待标识、状态与不透明载荷）；
    ///       未等待 / 无会话 / 文件缺失损坏 → `None`；**不改变任何状态**
    pub fn wait_state(&self) -> Option<crate::wait::WaitState> {
        let path = self.current_path()?;
        crate::wait::read_wait(std::path::Path::new(&path))
    }

    /// 交付反馈（spec: 交付反馈并重新进入对话——控制面为唯一承诺入口）。
    ///
    /// 功能: 经 [`crate::wait::deliver`] 完成校验 → 写意向 → 注入 → 清账，
    ///       随后经回流注入点通知仍存活的界面重读等待状态（headless 丢弃）；
    ///       **不依赖界面实体**，输入被业务接管期间仍可交付；
    /// 输入: wait_id — 期望交付的等待标识（与当前不符即拒绝）；body — 业务
    ///       反馈正文（原样保留在 `[反馈 <id>]` 前缀之后）；
    /// 输出: `Ok(DeliverOutcome)` = 交付完成；`Err` = 校验/写意向/注入/清账
    ///       失败（文案与人机路径逐字一致）；副作用为写/清伴生等待文件与
    ///       注入一条 `prompt`（`followUp` 排队语义）
    pub fn deliver(
        &self,
        wait_id: &str,
        body: &str,
    ) -> Result<crate::wait::DeliverOutcome, String> {
        let path = self
            .current_path()
            .ok_or_else(|| "当前没有会话，无法交付".to_string())?;
        let out = crate::wait::deliver(std::path::Path::new(&path), wait_id, body, &self.commander)?;
        // 通知界面重读（无等待 → 关框解锁；有等待 → 置位），headless 静默丢弃。
        self.sink.send(UiEvent::RefreshWait);
        Ok(out)
    }

    /// 取命令句柄（切换/新建会话等需直连 RPC 的调用方使用）。
    ///
    /// 功能: 暴露克隆的命令句柄；
    /// 输入: 无
    /// 输出: `CommandSender` 克隆（通道 sender，可跨线程并发发送）
    pub fn commander(&self) -> CommandSender {
        self.commander.clone()
    }

    /// 单跳 RPC 超时（与人机切换链一致）。
    const RPC_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
    /// 本地会话句柄同步期限（`add-host-session-api` D3：有界自旋）。
    const LOCAL_SYNC_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);
    /// 同步自旋步长。
    const SYNC_POLL: std::time::Duration = std::time::Duration::from_millis(10);

    /// 切换到指定会话（严格完成语义）。
    ///
    /// 功能: 校验标识 → 三连 RPC（切换会话 → 刷新会话状态 → 重建消息）→
    ///       有界等待本地会话句柄同步为目标会话；
    /// 输入: session_id — 目标会话标识（须在 cwd 作用域内可列出）
    /// 输出: `(true, "")` = 已切换且本地已同步；`(false, reason)` = 未切换
    ///       或未完成（标识查无 / 即当前会话 / 任一步失败 / 同步超时）。
    ///       校验不通过时**不发出任何命令**
    pub fn switch_session(&self, session_id: &str) -> (bool, String) {
        // ① 即当前会话 → 不发起（先于范围校验，当前会话可能不在 cwd 作用域）
        if self.session_id().as_deref() == Some(session_id) {
            return (false, "已是当前会话".to_string());
        }
        // ② 范围内查无 → 不发起
        let Some(item) = self.list_session().into_iter().find(|i| i.id == session_id) else {
            return (false, format!("会话不存在: {session_id}"));
        };
        // ③ 三连
        let target = item.path.clone();
        if let Err(e) = self.session_chain_first(&serde_json::json!({
            "type": "switch_session",
            "sessionPath": target.to_string_lossy()
        })) {
            return (false, e);
        }
        // ④ 有界等本地同步（D3：返回 true 后 session_id() 立即可信）
        match self.wait_local_sync(|p| p == Some(target.as_path())) {
            Ok(()) => (true, String::new()),
            Err(e) => (false, e),
        }
    }

    /// 新建会话（严格完成语义）。
    ///
    /// 功能: 三连 RPC（新建会话 → 刷新会话状态 → 重建消息）→ 有界等待
    ///       本地会话句柄从旧值变为新值；
    /// 输入: 无
    /// 输出: `(true, "")` = 已新建且本地已同步；`(false, reason)` = 任一步
    ///       失败或同步超时
    pub fn new_session(&self) -> (bool, String) {
        let before = self.current_path();
        if let Err(e) = self.session_chain_first(&serde_json::json!({"type": "new_session"})) {
            return (false, e);
        }
        match self.wait_local_sync(|p| p != before.as_deref()) {
            Ok(()) => (true, String::new()),
            Err(e) => (false, e),
        }
    }

    /// 执行会话操作首跳并回填后两跳 apply（三连的骨架，`switch`/`new` 共用）。
    ///
    /// 功能: 首跳命令（含 `cancelled` 判定）→ `get_state` → `get_messages`，
    ///       后两跳的结果经 `ui_tx` 单向入队交事件循环 apply（不在此阻塞）；
    /// 输入: first — 首跳命令 JSON（`switch_session` / `new_session`）
    /// 输出: `Ok(())` = 三跳全部成功且 apply 已入队；`Err(reason)` = 任一跳
    ///       失败或被取消（此时不入队 apply）
    fn session_chain_first(&self, first: &serde_json::Value) -> Result<(), String> {
        let resp = self
            .commander
            .send_command(first.clone(), Self::RPC_TIMEOUT, ResponsePolicy::RequireSuccess)
            .map_err(|e| format!("会话操作失败: {e}"))?;
        if resp.get("cancelled").and_then(|c| c.as_bool()).unwrap_or(false) {
            return Err("操作被取消".to_string());
        }
        let state = self
            .commander
            .send_command(
                serde_json::json!({"type": "get_state"}),
                Self::RPC_TIMEOUT,
                ResponsePolicy::RequireSuccess,
            )
            .map_err(|e| format!("刷新会话状态失败: {e}"))?;
        let messages = self
            .commander
            .send_command(
                serde_json::json!({"type": "get_messages"}),
                Self::RPC_TIMEOUT,
                ResponsePolicy::RequireSuccess,
            )
            .map_err(|e| format!("重建消息失败: {e}"))?;
        self.sink.send(UiEvent::AsyncData {
            kind: AsyncKind::StateApplied,
            seq: 0,
            data: state,
        });
        self.sink.send(UiEvent::AsyncData {
            kind: AsyncKind::Messages,
            seq: 0,
            data: messages,
        });
        Ok(())
    }

    /// 读当前会话路径（共享句柄，中毒时退化读取）。
    ///
    /// 功能: 取共享句柄里的会话路径快照；
    /// 输入: 无
    /// 输出: `Some(路径)` = 已有会话；`None` = 尚无
    fn current_path(&self) -> Option<PathBuf> {
        let guard = self
            .session_handle
            .read()
            .unwrap_or_else(|e| e.into_inner());
        guard.clone()
    }

    /// 有界自旋等待本地会话句柄满足条件（`add-host-session-api` D3）。
    ///
    /// 功能: 以 [`Self::SYNC_POLL`] 步长轮询共享句柄直到条件成立或期限到；
    /// 输入: pred — 判定函数（入参为当前会话路径）；期限用
    ///       [`Self::LOCAL_SYNC_TIMEOUT`]
    /// 输出: `Ok(())` = 条件成立；`Err("本地同步超时")` = 期限内未成立
    fn wait_local_sync(&self, pred: impl Fn(Option<&Path>) -> bool) -> Result<(), String> {
        let deadline = std::time::Instant::now() + Self::LOCAL_SYNC_TIMEOUT;
        loop {
            if pred(self.current_path().as_deref()) {
                return Ok(());
            }
            if std::time::Instant::now() >= deadline {
                return Err("本地同步超时".to_string());
            }
            std::thread::sleep(Self::SYNC_POLL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// 造一个指向给定路径的共享会话句柄。
    fn handle(path: Option<&str>) -> Arc<RwLock<Option<PathBuf>>> {
        Arc::new(RwLock::new(path.map(PathBuf::from)))
    }

    /// 造一个只记录、不执行的假命令句柄（drain：只吸输入不应答）。
    fn fake_commander() -> CommandSender {
        let (bin, args) = crate::test_util::drain();
        crate::rpc::RpcClient::spawn(bin.to_str().unwrap(), &args)
            .expect("spawn 假 pi")
            .command_sender()
    }

    #[test]
    fn session_id_reads_shared_handle_without_command() {
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let api = HostApi::new(
            fake_commander(),
            handle(Some("/d/2026-12-02T10-30-00-000Z_abc123.jsonl")),
            EventSink::Channel(tx),
        );
        assert_eq!(api.session_id().as_deref(), Some("abc123"));

        // 无会话 → None，不猜测
        let (tx2, _rx2) = std::sync::mpsc::channel::<UiEvent>();
        let api2 = HostApi::new(fake_commander(), handle(None), EventSink::Channel(tx2));
        assert_eq!(api2.session_id(), None);

        // 文件名不合规 → None
        let (tx3, _rx3) = std::sync::mpsc::channel::<UiEvent>();
        let api3 = HostApi::new(fake_commander(), handle(Some("/d/no-underscore.jsonl")), EventSink::Channel(tx3));
        assert_eq!(api3.session_id(), None);
    }

    #[test]
    fn list_session_matches_selector_source_and_carries_id() {
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let api = HostApi::new(fake_commander(), handle(None), EventSink::Channel(tx));
        let items = api.list_session();
        // 同源：与 `/resume` 选择器用的是同一个函数
        assert_eq!(items.len(), list_current_sessions().len());
        // 每项的 id 与自身路径派生一致（带下划线才有值）
        for it in &items {
            assert_eq!(
                it.id,
                session_id_from_path(&it.path).unwrap_or_default(),
                "id 应与路径派生一致: {:?}",
                it.path
            );
        }
    }

    #[test]
    fn list_session_follows_injected_session_cwd() {
        // D5 回归钉子：注入锚点 != 进程 cwd 时，列表必须来自注入项目；
        // 若实现退回进程 cwd 语义，本用例会因看不到该会话而失败。
        let (anchor, project_dir, file) = crate::app::sessions::anchor_fixture::plant("host-anchor");
        // 无进程命令句柄：本用例只走本地数据面（不触碰 commander）。
        let api = HostApi::new(
            CommandSender::disconnected(),
            handle(None),
            EventSink::Detached,
        )
        .with_session_cwd(Some(anchor.clone()));
        let items = api.list_session();
        assert!(
            items.iter().any(|i| i.path == file),
            "注入项目目录的会话应在列表中: {:?}",
            items.iter().map(|i| &i.path).collect::<Vec<_>>()
        );
        for it in &items {
            assert!(
                it.path.starts_with(&project_dir),
                "列表项应落在注入项目目录 {:?}: {:?}",
                project_dir,
                it.path
            );
        }
        // 与 /resume 选择器同源：同一锚点下集合与顺序一致
        let selector: Vec<PathBuf> =
            crate::app::sessions::parse_sessions_json(&crate::app::sessions::list_sessions_json_at(
                &anchor,
            ))
            .into_iter()
            .map(|i| i.path)
            .collect();
        assert_eq!(
            items.iter().map(|i| i.path.clone()).collect::<Vec<_>>(),
            selector,
            "宿主 list_session 与选择器必须同源"
        );

        // 未注入锚点（旧语义）/ 锚点与进程 cwd 不同 → 看不到注入项目会话
        let plain = HostApi::new(
            CommandSender::disconnected(),
            handle(None),
            EventSink::Detached,
        );
        assert!(
            !plain.list_session().iter().any(|i| i.path == file),
            "防退化：未注入锚点不应列出注入项目会话"
        );
        crate::app::sessions::anchor_fixture::cleanup(&anchor, &project_dir, &file);
    }

    #[test]
    fn set_input_locked_enqueues_exactly_one_event() {
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let api = HostApi::new(fake_commander(), handle(None), EventSink::Channel(tx));

        api.set_input_locked(true);
        assert!(matches!(
            rx.try_recv(),
            Ok(UiEvent::SetInputLocked { on: true })
        ));
        assert!(rx.try_recv().is_err(), "应只发出一个事件");

        api.set_input_locked(false);
        assert!(matches!(
            rx.try_recv(),
            Ok(UiEvent::SetInputLocked { on: false })
        ));
    }

    #[test]
    fn set_input_locked_silently_drops_when_channel_closed() {
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let api = HostApi::new(fake_commander(), handle(None), EventSink::Channel(tx));
        drop(rx);
        // 通道已关闭：静默丢弃，不 panic
        api.set_input_locked(true);
        api.set_input_locked(false);
    }

    #[test]
    fn host_api_is_cloneable() {
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let api = HostApi::new(fake_commander(), handle(Some("/d/x_y.jsonl")), EventSink::Channel(tx));
        let api2 = api.clone();
        assert_eq!(api.session_id(), api2.session_id());
        let _ = Path::new("/d/x_y.jsonl");
    }

    /// 造一个按规则应答的假 pi：入站行含 `fail_on` 子串时回 `success:false`。
    ///
    /// 功能: 起一个记录全部入站命令并按规则应答的子进程（旁挂 behavior.json）；
    /// 输入: tag — 临时目录名标记；fail_on — 触发失败的子串（传不匹配值 = 全成功）
    /// 输出: (client, 临时目录, 命令日志路径)
    fn scripted_pi(tag: &str, fail_on: &str) -> (crate::rpc::RpcClient, PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "hostapi-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("recv.log");
        let behavior = serde_json::json!({
            "mode": "echo",
            "log": log,
            "rules": [
                {
                    "when": fail_on,
                    "reply": {"type":"response","id":"{{id}}","success":false,"error":"boom"}
                }
            ]
        });
        let args = crate::test_util::behavior_args(&dir, behavior);
        let bin = crate::test_util::fake_pi();
        let client = crate::rpc::RpcClient::spawn(bin.to_str().unwrap(), &args).expect("起假 pi");
        (client, dir, log)
    }

    /// 写一个合法的最小会话文件（文件名决定 id）。
    fn write_session(path: &Path) {
        std::fs::write(
            path,
            concat!(
                r#"{"type":"session","id":"x","timestamp":"2026-01-01T00:00:00Z","cwd":"/w"}"#,
                "\n"
            ),
        )
        .unwrap();
    }

    /// 4.1 标识校验：即当前会话 / 范围内查无 —— 均不发出任何命令。
    #[test]
    fn switch_session_rejects_without_sending_any_command() {
        let (client, dir, log) = scripted_pi("valid", "no-such-command");
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let api = HostApi::new(
            client.command_sender(),
            handle(Some("/d/2026-01-01T00-00-00-000Z_cur.jsonl")),
            EventSink::Channel(tx),
        )
        .with_session_dir(dir.clone());

        // 即当前会话
        let (ok, reason) = api.switch_session("cur");
        assert!(!ok, "不应切换");
        assert!(reason.contains("已是当前会话"), "{reason}");
        // 范围内查无（目录里没有任何会话文件）
        let (ok2, reason2) = api.switch_session("ghost-id");
        assert!(!ok2, "不应切换");
        assert!(reason2.contains("会话不存在"), "{reason2}");

        // 命令零发出
        let sent = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(sent.is_empty(), "校验失败不应发命令: {sent}");
        client.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 4.2 成功路径：三连后有界同步，返回 true 时 `session_id()` 立即可信。
    #[test]
    fn switch_session_success_syncs_before_return() {
        let (client, dir, _log) = scripted_pi("ok", "no-such-command");
        let a = dir.join("2026-01-01T00-00-00-000Z_aaaa.jsonl");
        let b = dir.join("2026-01-01T00-00-00-000Z_bbbb.jsonl");
        write_session(&a);
        write_session(&b);

        let shared = handle(Some(a.to_str().unwrap()));
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let api = HostApi::new(client.command_sender(), shared.clone(), EventSink::Channel(tx))
            .with_session_dir(dir.clone());
        assert_eq!(api.session_id().as_deref(), Some("aaaa"), "前置：当前为 aaaa");

        // 扮演事件循环：收到 StateApplied 就把共享句柄改成目标（apply 内联）
        let h = shared.clone();
        let b2 = b.clone();
        let consumer = crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
            while let Ok(ev) = rx.recv() {
                if matches!(
                    ev,
                    UiEvent::AsyncData {
                        kind: AsyncKind::StateApplied,
                        ..
                    }
                ) {
                    *h.write().unwrap_or_else(|e| e.into_inner()) = Some(b2.clone());
                }
            }
        });

        let (ok, reason) = api.switch_session("bbbb");
        assert!(ok, "应切换成功: {reason}");
        assert!(reason.is_empty(), "成功时 reason 应为空: {reason}");
        assert_eq!(
            api.session_id().as_deref(),
            Some("bbbb"),
            "D3：返回 true 后 session_id() 立即可信"
        );

        drop(api); // 关通道 → 消费线程退出
        let _ = consumer.join();
        client.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 4.2 失败路径：首跳被拒 → false + reason，且不入队 apply。
    #[test]
    fn switch_session_reports_command_failure() {
        let (client, dir, _log) = scripted_pi("fail", "switch_session");
        let a = dir.join("2026-01-01T00-00-00-000Z_aaaa.jsonl");
        let b = dir.join("2026-01-01T00-00-00-000Z_bbbb.jsonl");
        write_session(&a);
        write_session(&b);
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let api = HostApi::new(client.command_sender(), handle(Some(a.to_str().unwrap())), EventSink::Channel(tx))
            .with_session_dir(dir.clone());

        let (ok, reason) = api.switch_session("bbbb");
        assert!(!ok, "首跳失败不应报成功");
        assert!(reason.contains("会话操作失败"), "{reason}");
        assert!(rx.try_recv().is_err(), "失败时不应入队 apply");
        // 当前会话未变
        assert_eq!(api.session_id().as_deref(), Some("aaaa"));

        client.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 4.2 超时路径：三连成功但本地句柄不跟 → 500ms 后 false + 超时原因。
    #[test]
    fn switch_session_reports_local_sync_timeout() {
        let (client, dir, _log) = scripted_pi("timeout", "no-such-command");
        let a = dir.join("2026-01-01T00-00-00-000Z_aaaa.jsonl");
        let b = dir.join("2026-01-01T00-00-00-000Z_bbbb.jsonl");
        write_session(&a);
        write_session(&b);
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let api = HostApi::new(client.command_sender(), handle(Some(a.to_str().unwrap())), EventSink::Channel(tx))
            .with_session_dir(dir.clone());

        let t0 = std::time::Instant::now();
        let (ok, reason) = api.switch_session("bbbb");
        let elapsed = t0.elapsed();
        assert!(!ok, "未同步不应报成功");
        assert!(reason.contains("本地同步超时"), "{reason}");
        assert!(
            elapsed >= HostApi::LOCAL_SYNC_TIMEOUT,
            "应等满期限才超时: {elapsed:?}"
        );
        assert_eq!(
            api.session_id().as_deref(),
            Some("aaaa"),
            "超时后当前会话不变"
        );

        client.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 4.3 新建会话：成功（句柄变更）与被拒两条路径。
    #[test]
    fn new_session_success_and_failure() {
        // 成功：句柄从旧值变为新值
        let (client, dir, _log) = scripted_pi("newok", "no-such-command");
        let a = dir.join("2026-01-01T00-00-00-000Z_aaaa.jsonl");
        write_session(&a);
        let shared = handle(Some(a.to_str().unwrap()));
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let api = HostApi::new(client.command_sender(), shared.clone(), EventSink::Channel(tx));
        let h = shared.clone();
        let consumer = crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
            while let Ok(ev) = rx.recv() {
                if matches!(
                    ev,
                    UiEvent::AsyncData {
                        kind: AsyncKind::StateApplied,
                        ..
                    }
                ) {
                    *h.write().unwrap_or_else(|e| e.into_inner()) =
                        Some(Path::new("/d/2026-01-01T00-00-00-000Z_new.jsonl").to_path_buf());
                }
            }
        });
        let (ok, reason) = api.new_session();
        assert!(ok, "应新建成功: {reason}");
        assert_eq!(api.session_id().as_deref(), Some("new"));
        drop(api);
        let _ = consumer.join();
        client.shutdown();

        // 被拒：假 pi 对 new_session 回 success:false
        let (client2, dir2, _log2) = scripted_pi("newfail", "new_session");
        let (tx2, _rx2) = std::sync::mpsc::channel::<UiEvent>();
        let api2 = HostApi::new(client2.command_sender(), handle(Some(a.to_str().unwrap())), EventSink::Channel(tx2));
        let (ok2, reason2) = api2.new_session();
        assert!(!ok2, "被拒不应报成功");
        assert!(reason2.contains("会话操作失败"), "{reason2}");
        client2.shutdown();
        let _ = std::fs::remove_dir_all(&dir2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 4.1 headless 构造：无任何界面实体也能用控制面，回流静默丢弃。
    #[test]
    fn headless_host_api_works_without_ui() {
        let (client, dir, log) = scripted_pi("headless", "no-such-command");
        let session = dir.join("2026-01-01T00-00-00-000Z_abcd.jsonl");
        write_session(&session);

        // 完全没有界面实体：只有数据面两件句柄
        let api = HostApi::headless(client.command_sender(), handle(Some(session.to_str().unwrap())));

        // 查询类照常可用
        assert_eq!(api.session_id().as_deref(), Some("abcd"));
        let _ = api.list_session();
        assert!(api.wait_state().is_none(), "无等待文件 → None");

        // 回流事件被静默丢弃：不 panic、不产生副作用（headless 无事件循环可入队）
        api.set_input_locked(true);
        api.set_input_locked(false);
        assert!(
            std::fs::read_to_string(&log).unwrap_or_default().is_empty(),
            "查询与回流丢弃不应发出任何命令"
        );

        client.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 4.4 等待查询与交付经控制面可达（无界面实体，输入接管期间同样可交付）。
    #[test]
    fn headless_wait_state_and_deliver() {
        use crate::wait::{WaitMarker, WaitState, read_wait, write_wait};

        let (client, dir, log) = scripted_pi("waits", "no-such-command");
        let session = dir.join("2026-01-01T00-00-00-000Z_abcd.jsonl");
        write_session(&session);
        let api = HostApi::headless(client.command_sender(), handle(Some(session.to_str().unwrap())));

        // 无等待 → 查询返回 None，交付被拒且零命令
        assert!(api.wait_state().is_none());
        let err = api.deliver("w1", "hi").unwrap_err();
        assert!(err.contains("未处于等待"), "{err}");
        assert!(
            std::fs::read_to_string(&log).unwrap_or_default().is_empty(),
            "校验失败不应发命令"
        );

        // 置入等待 → 查询返回标识与载荷；接管输入后仍可仅凭控制面交付
        let mut st = WaitState::waiting(&WaitMarker::new("w1"), "test_wait", "c1");
        st.payload = serde_json::json!("ticket");
        write_wait(&session, &st).expect("写等待");
        let got = api.wait_state().expect("应处于等待");
        assert_eq!(got.wait_id, "w1");
        assert_eq!(got.payload, serde_json::json!("ticket"), "载荷原样返回");
        assert_eq!(got.tool, "test_wait", "诊断字段一并可见");

        api.set_input_locked(true); // 业务接管（headless 下静默丢弃）
        let out = api.deliver("w1", "票已处理").expect("交付成功");
        assert_eq!(
            out,
            crate::wait::DeliverOutcome::Handled,
            "注入成功即 Handled"
        );
        assert!(read_wait(&session).is_none(), "交付后清账");
        assert!(api.wait_state().is_none(), "查询随之返回 None");

        // 注入字节带幂等前缀与 followUp 排队语义
        let mut sent = String::new();
        for _ in 0..50 {
            sent = std::fs::read_to_string(&log).unwrap_or_default();
            if sent.contains("[反馈 w1]") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(sent.contains("[反馈 w1]"), "前缀即幂等键: {sent}");
        assert!(
            sent.contains(r#""streamingBehavior":"followUp""#),
            "必须带 followUp 排队语义: {sent}"
        );

        // 交付只生效一次
        let err = api.deliver("w1", "again").unwrap_err();
        assert!(err.contains("未处于等待"), "{err}");

        client.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 信任三态查询：三态可区分、headless 可用、无命令往返
    /// （change `trust-visibility-and-approve` task 3.1）。
    #[test]
    fn trust_state_reports_three_states_without_rpc() {
        let slot: Arc<RwLock<Option<bool>>> = Arc::new(RwLock::new(None));
        // headless（无界面实体）也能构造并读到未知。
        let api = HostApi::headless(fake_commander(), handle(None)).with_trust_slot(slot.clone());
        assert_eq!(api.trust_state(), None, "未报告 = 未知");

        *slot.write().unwrap() = Some(false);
        assert_eq!(api.trust_state(), Some(false), "报告未信任即可见");

        *slot.write().unwrap() = Some(true);
        assert_eq!(api.trust_state(), Some(true), "报告已信任即可见");

        // 回未知（切会话清空）时不保留旧结论。
        *slot.write().unwrap() = None;
        assert_eq!(api.trust_state(), None);

        // 未接入槽的句柄恒返未知（不猬）。
        let plain = HostApi::headless(fake_commander(), handle(None));
        assert_eq!(plain.trust_state(), None);
    }

    /// 成文接口集合（spec: embedder-contract）：控制面方法与 SURFACE 逐项对齐。
    #[test]
    fn surface_lists_every_control_plane_method() {
        // 新增控制面方法时必须同步加入 HostApi::SURFACE 与调试台入口，
        // 否则本表与 spec 的「成文」要求脱节。
        assert_eq!(
            HostApi::SURFACE,
            [
                "session_id",
                "list_session",
                "switch_session",
                "new_session",
                "set_input_locked",
                "wait_state",
                "deliver",
                "trust_state",
            ],
            "成文接口集合与实现脱节"
        );
    }
}
