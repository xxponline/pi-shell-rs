//! 工具桥（tool-bridge）：宿主侧协议类型与 wire 编解码。
//!
//! 桥把宿主配置的扩展工具注入到 `pi --mode rpc` 会话（`Docs/tool-bridge-protocol.md`、
//! `openspec/changes/add-tool-bridge`）。传输为 loopback TCP 上的 JSONL，pi 侧固定扩展
//! `bridge-extension/bridge.ts` 连接、鉴权、取清单并注册工具，执行期把 `call` 转上桥。
//!
//! v1 的消息方向恒为「pi 发起、宿主应答」：宿主从不主动发消息（design D4）。

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::wait::WaitMarker;

/// 一条要注入 pi 的工具声明（对应 pi 扩展 API 的 `ToolDefinition` 子集）。
///
/// 只承载「模型可见面」所需字段：名称、描述、参数 schema 与提示词片段；渲染与
/// 执行细节（execute/renderCall 等）由 pi 侧固定扩展补齐。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolSpec {
    /// 工具名（模型调用时使用）；与 pi 内置工具重名会在握手校验中被拒。
    pub name: String,
    /// UI 展示名；缺省时 pi 侧回退为 `name`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// 给模型的工具描述。
    pub description: String,
    /// 参数 schema（JSON Schema 对象；pi 侧直接交给模型请求）。
    pub parameters: Value,
    /// 默认 system prompt 「Available tools」段的一行摘要；缺省时该工具不进该段。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_snippet: Option<String>,
    /// 追加到默认 system prompt 「Guidelines」段的条目；缺省不追加。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_guidelines: Option<Vec<String>>,
}

/// 工具执行结果（宿主 executor → pi）。
///
/// v1 只支持文本内容：pi 侧扩展把它包装成 `{content:[{type:"text",text}]}`
/// 并带上 `isError` 写入会话（design D5）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolExecResult {
    /// 返回给模型的文本内容。
    pub text: String,
    /// 是否失败（true 时 pi 把该调用标为错误，assistant 继续生成）。
    #[serde(default)]
    pub is_error: bool,
    /// 等待标记（`add-session-wait` design D2）：宿主据此写入伴生等待文件。
    ///
    /// 只在宿主侧消费，不随应答回传 pi；`None`（缺省）时与既有行为逐字节一致。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<WaitMarker>,
    /// 工具批后提前收束（pi `AgentToolResult.terminate` 透传）：同批结果
    /// **全部**为 true 时 agent-loop 不再发起下一次模型请求，会话直接进空闲
    ///（`add-session-wait` Q1——省掉「等待确认中」那轮生成）。
    ///
    /// 缺省 false，且不序列化（无标记时应答帧与既有逐字节一致）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub terminate: bool,
}

impl ToolExecResult {
    /// 构造成功结果；输入 text 进入模型可见内容；输出无副作用。
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
            wait: None,
            terminate: false,
        }
    }

    /// 构造失败结果；输入 text 为错误文案；输出 `is_error = true`。
    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
            wait: None,
            terminate: false,
        }
    }

    /// 附上等待标记；输入 marker 为业务给定的等待标识与载荷；输出新结果。
    pub fn with_wait(mut self, marker: WaitMarker) -> Self {
        self.wait = Some(marker);
        self
    }

    /// 标记「工具批后提前收束」；输出自身（链式）。同批结果全为 true 才生效。
    pub fn with_terminate(mut self) -> Self {
        self.terminate = true;
        self
    }
}

/// 一次工具调用的宿主执行器：给定工具名与参数，阻塞返回结果。
///
/// 输入: 工具名 + 调用参数（manifest 中声明过的工具才会被路由到这里）
/// 输出: [`ToolExecResult`]；实现可以长时间阻塞（如等待用户关闭消息框），
///       桥服务端为每次调用起独立线程，不阻塞事件循环（design D5）
pub type ToolExecutor = Arc<dyn Fn(&str, Value) -> ToolExecResult + Send + Sync>;

/// 一次会话的工具注入配置：清单 + 执行器。
///
/// 清单里的每个 [`ToolSpec`] 都会出现在模型请求的工具声明中；调用被路由到
/// [`ToolExecutor`]。`EmbedConfig` 以 `Option<ToolInjection>` 承载它，`None`
/// 即「不注入」（与本能力引入前行为一致）。
#[derive(Clone)]
pub struct ToolInjection {
    /// 注入的工具清单（未过滤；握手时经 [`sanitize_manifest`] 校验）。
    pub tools: Vec<ToolSpec>,
    /// 工具执行器（每次调用一个线程，可阻塞）。
    pub executor: ToolExecutor,
}

impl std::fmt::Debug for ToolInjection {
    /// 调试输出（executor 闭包不可打印，只报清单长度）。
    ///
    /// 输入: 自身；输出: 含工具名列表的简短描述
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.tools.iter().map(|t| t.name.as_str()).collect();
        f.debug_struct("ToolInjection")
            .field("tools", &names)
            .finish()
    }
}

/// 构造 manifest 应答帧：`{"id":..,"ok":true,"manifest":[ToolSpec..]}`。
///
/// 输入: id — 请求的 id 原样回显；specs — 已校验的工具清单
/// 输出: 可序列化为一行 JSON 的对象（清单为空时 `manifest: []`）
pub fn manifest_response(id: &Value, specs: &[ToolSpec]) -> Value {
    json!({ "id": id, "ok": true, "manifest": specs })
}

/// 构造执行结果应答帧：`{"id":..,"ok":true,"result":{"text":..,"isError":..}}`。
///
/// 只取 `text` 与 `isError` 两个字段——等待标记不进应答帧，保证它不出现在
/// pi 侧与模型上下文（`add-session-wait` spec「标记不进入模型与 pi」）。
/// `terminate` 为 true 时才追加该键：无收束标记的应答帧与既有逐字节一致。
///
/// 输入: id — 请求 id；result — executor 返回值（其 `wait` 被忽略）
/// 输出: 可序列化为一行 JSON 的对象
pub fn result_response(id: &Value, result: &ToolExecResult) -> Value {
    let mut payload = json!({ "text": result.text, "isError": result.is_error });
    if result.terminate {
        payload["terminate"] = Value::Bool(true);
    }
    json!({ "id": id, "ok": true, "result": payload })
}

/// 构造错误应答帧：`{"id":..,"ok":false,"error":"<message>"}`。
///
/// 输入: id — 请求 id（无法配对时为 `null`）；message — 人类可读原因
/// 输出: 可序列化为一行 JSON 的对象；pi 侧据此把调用标为失败，不崩溃
pub fn error_response(id: &Value, message: &str) -> Value {
    json!({ "id": id, "ok": false, "error": message })
}

/// 一条入站帧（pi → 宿主），按 `method` 字符串判别（design D4：前向兼容）。
#[derive(Debug, Clone, PartialEq)]
pub enum BridgeFrame {
    /// 连接建立后的首帧：携带共享 token 完成鉴权。
    Hello { token: String },
    /// 请求工具清单（握手完成信号）。
    Manifest { id: Value },
    /// 转发一次工具调用。
    Call {
        id: Value,
        call_id: String,
        name: String,
        arguments: Value,
    },
    /// 无法识别的方法名（v1.5 的 `update`/`abort` 会先落到这里）。
    Unknown { id: Value, method: String },
    /// 非 JSON 行（保留原文，作为证据而非崩溃源）。
    Malformed { raw: String },
}

/// 把一行文本解析为入站帧。
///
/// 输入: line — 一行 wire 文本（不带换行）
/// 输出: [`BridgeFrame`]；非 JSON → `Malformed`（保留原文），JSON 但无 `method`
///       字符串 → `Unknown`（method 为 `<missing>`），`call` 缺 `name`/
///       `callId` 时用空串兜底（由路由层判为未知工具/错误应答）
pub fn parse_frame(line: &str) -> BridgeFrame {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return BridgeFrame::Malformed {
            raw: line.to_string(),
        };
    };
    let id = v.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = v.get("method").and_then(|m| m.as_str()) else {
        return BridgeFrame::Unknown {
            id,
            method: "<missing>".to_string(),
        };
    };
    match method {
        "hello" => BridgeFrame::Hello {
            token: v
                .get("token")
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .to_string(),
        },
        "manifest" => BridgeFrame::Manifest { id },
        "call" => {
            let text = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
            BridgeFrame::Call {
                id,
                call_id: text("callId"),
                name: text("name"),
                arguments: v.get("arguments").cloned().unwrap_or(Value::Null),
            }
        }
        other => BridgeFrame::Unknown {
            id,
            method: other.to_string(),
        },
    }
}

/// 把一帧编码成一行 wire 文本（不含换行；JSONL 由调用方补 `\n`）。
///
/// 输入: frame — 应答对象（由 `*_response` 构造）
/// 输出: 单行 JSON 字符串；`Value` 恒可序列化，失败时回退错误帧文本
pub fn encode_frame(frame: &Value) -> String {
    serde_json::to_string(frame).unwrap_or_else(|_| {
        // Value 序列化不会失败；兜底只为绝不 panic。
        "{\"id\":null,\"ok\":false,\"error\":\"encode failed\"}".to_string()
    })
}

/// 纯路由：把一帧请求映射为应答帧（含「回包前落盘等待」这一副作用）。
///
/// 输入: frame — 入站帧；specs — 已校验清单；exec — 工具执行器；session —
///       当前会话文件路径（`None` = 尚未探活到会话，带标记的结果降级为
///       不落盘并记日志）
/// 输出: `Some(应答帧)` 需要回写；`None` = 不需要应答（`hello` 由服务端
///       鉴权阶段消化、`malformed` 无法配对）；未知方法名/未知工具都返回
///       显式错误应答而非断开连接（design D4）
pub fn route_frame(
    frame: &BridgeFrame,
    specs: &[ToolSpec],
    exec: &ToolExecutor,
    session: Option<&std::path::Path>,
) -> Option<Value> {
    match frame {
        BridgeFrame::Hello { .. } | BridgeFrame::Malformed { .. } => None,
        BridgeFrame::Manifest { id } => Some(manifest_response(id, specs)),
        BridgeFrame::Unknown { id, method } => Some(error_response(
            id,
            &format!("unknown method: {method}"),
        )),
        BridgeFrame::Call {
            id,
            call_id,
            name,
            arguments,
        } => {
            if !specs.iter().any(|s| s.name == *name) {
                // 清单外的工具名：不作为协议错误，而是失败结果（模型可读）。
                return Some(result_response(
                    id,
                    &ToolExecResult::error(format!("unknown tool: {name} (call {call_id})")),
                ));
            }
            let result = exec(name, arguments.clone());
            // 回包前落盘：pi 随后才 emit tool_execution_end，UI 重读必见新状态。
            record_wait(session, &result, name, call_id);
            Some(result_response(id, &result))
        }
    }
}

/// 结果带等待标记时，在把结果回给 pi 之前写入伴生等待文件（design D2）。
///
/// 输入: session — 当前会话文件路径；result — executor 返回值；tool / call_id —
///       触发调用（写入等待状态供诊断与对账）
/// 输出: 无返回值；无标记不做事，无会话路径或写入失败只记日志，
///       结果照常回传（等待不生效，不阻断工具调用）
fn record_wait(
    session: Option<&std::path::Path>,
    result: &ToolExecResult,
    tool: &str,
    call_id: &str,
) {
    let Some(marker) = &result.wait else {
        return;
    };
    let Some(session) = session else {
        eprintln!("工具 {tool} 携带等待标记，但尚未探活到会话文件，等待未落盘");
        return;
    };
    let state = crate::wait::WaitState::waiting(marker, tool, call_id);
    if let Err(e) = crate::wait::write_wait(session, &state) {
        eprintln!("等待状态落盘失败（结果照常回传）: {e}");
    }
}

/// pi 内置工具名（名称冲突黑名单）。
///
/// 导出自 `ref/pi` 提交 `7bfc17716`（2026-11-30）：
/// `core/tools/{bash,powershell,read,edit,write,grep,find,ls}.ts` 的 `name` 字段，
/// 以及内置扩展注册的 `codemode`（`@earendil-works/durable` codemode.ts:262）与
/// `tool_search`（`extensions/tool-search/tool.ts:21`）。
///
/// 为何需要：pi 的注册表先放内置、后 `set()` 自定义，同名会**静默覆盖**内置
/// 工具（agent-session.ts 约 1690 行）；注入清单里同名条目必须在这里拦下。
pub const PI_BUILTIN_TOOL_NAMES: &[&str] = &[
    "bash",
    "powershell",
    "read",
    "edit",
    "write",
    "grep",
    "find",
    "ls",
    "codemode",
    "tool_search",
];

/// MCP 工具的保留名前缀（`mcp__<server>__<tool>`，pi 扩展 MCP 自动占用）。
pub const RESERVED_TOOL_PREFIX: &str = "mcp__";

/// 检查工具名是否被 pi 占用。
///
/// 输入: name — 注入清单里的工具名
/// 输出: `None` = 可用；`Some(原因)` = 必须拒绝（内置同名或 MCP 保留前缀）
pub fn reserved_tool_name(name: &str) -> Option<String> {
    if PI_BUILTIN_TOOL_NAMES.contains(&name) {
        return Some(format!("与 pi 内置工具同名（{name}）"));
    }
    if name.starts_with(RESERVED_TOOL_PREFIX) {
        return Some(format!("使用保留前缀 {RESERVED_TOOL_PREFIX}"));
    }
    if name.trim().is_empty() {
        return Some("工具名为空".to_string());
    }
    None
}

/// 校验并过滤注入清单（纯函数）。
///
/// 输入: specs — 原始清单（顺序保留）
/// 输出: `(接受项, 拒绝理由)`；每条拒绝理由都是可直接写日志的一行文案。
///       重名条目只保留首次出现的那个（pi 注册表后者覆盖前者，这里显式拒绝）
pub fn sanitize_manifest(specs: Vec<ToolSpec>) -> (Vec<ToolSpec>, Vec<String>) {
    let mut accepted: Vec<ToolSpec> = Vec::new();
    let mut rejected: Vec<String> = Vec::new();
    for spec in specs {
        let name = spec.name.clone();
        if let Some(reason) = reserved_tool_name(&name) {
            rejected.push(format!("注入工具「{name}」已拒绝：{reason}"));
            continue;
        }
        if accepted.iter().any(|s| s.name == name) {
            rejected.push(format!("注入工具「{name}」已拒绝：清单内重名，保留首个"));
            continue;
        }
        accepted.push(spec);
    }
    (accepted, rejected)
}

/// 环境变量：桥监听地址（`127.0.0.1:<port>`）。
pub const ENV_BRIDGE_ADDR: &str = "PI_SHELL_TOOL_BRIDGE_ADDR";
/// 环境变量：本次会话的一次性共享 token。
pub const ENV_BRIDGE_TOKEN: &str = "PI_SHELL_TOOL_BRIDGE_TOKEN";

/// 警告日志出口（默认 `eprintln!`，宿主已有日志体系）。
pub type WarnFn = Arc<dyn Fn(&str) + Send + Sync>;

/// 桥服务端配置。
#[derive(Clone)]
pub struct BridgeConfig {
    /// 握手超时：spawn 后超过该时长未收到 `manifest` 请求即告警（静默降级）。
    pub handshake_timeout: std::time::Duration,
    /// 告警出口；`None` = `eprintln!`（测试可注入收集器）。
    pub warn: Option<WarnFn>,
}

impl Default for BridgeConfig {
    /// 默认：5s 握手超时 + `eprintln!` 告警（design D7）。
    fn default() -> Self {
        Self {
            handshake_timeout: std::time::Duration::from_secs(5),
            warn: None,
        }
    }
}

impl BridgeConfig {
    /// 取生效的告警出口。
    ///
    /// 输入: 自身；输出: 注入的 sink，缺省时包一个 `eprintln!` 闭包
    fn warn_fn(&self) -> WarnFn {
        match &self.warn {
            Some(f) => f.clone(),
            None => Arc::new(|msg: &str| eprintln!("pi-shell-rs: {msg}")),
        }
    }
}

/// 运行中的桥服务端：监听地址、token 与生命周期把手。
///
/// 生命周期跟随持有者：`Drop` 置停止位，接纳线程在下一个轮询周期退出；
/// 已建立的连接与在途调用不被强制切断（断链语义见 design D7）。
pub struct BridgeServer {
    addr: std::net::SocketAddr,
    token: String,
    manifest_served: Arc<std::sync::atomic::AtomicBool>,
    /// 清单被取走的累计次数（每帧 Manifest +1）。
    ///
    /// change `reload-pi-resources-via-extension` 3.1 的重连验收观测点：
    /// pi 侧重载后桥接扩展重连并重新取清单，次数 MUST 递增。
    manifest_served_count: Arc<std::sync::atomic::AtomicUsize>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    /// 当前会话文件的共享句柄（写伴生等待文件时据此定位，design D2）。
    ///
    /// `None` = 尚未探活到会话或已切走；由宿主在探活后与会话切换时更新。
    session: Arc<std::sync::RwLock<Option<std::path::PathBuf>>>,
}

impl BridgeServer {
    /// 当前会话文件的共享句柄（供宿主在探活后/会话切换时写入）。
    ///
    /// 输入: 自身；输出: `Arc<RwLock<Option<PathBuf>>>` 克隆，读写两端共享
    pub fn session_handle(
        &self,
    ) -> Arc<std::sync::RwLock<Option<std::path::PathBuf>>> {
        self.session.clone()
    }

    /// 设置当前会话文件（`None` = 清空）。
    ///
    /// 输入: path — 会话文件路径；输出: 无副作用（更新共享句柄）
    pub fn set_session_file(&self, path: Option<std::path::PathBuf>) {
        let mut guard = self.session.write().unwrap_or_else(|e| e.into_inner());
        *guard = path;
    }

    /// 启动桥服务端：校验清单 → 绑定 `127.0.0.1:0` → 起接纳/握手超时线程。
    ///
    /// 输入: injection — 清单与执行器；cfg — 握手超时与告警出口
    /// 输出: 就绪的 [`BridgeServer`]（`addr`/`token` 供 spawn 前写 env）；
    ///       绑定失败返回 `io::Error`。被拒绝的清单条目只写告警，不阻断启动
    pub fn start(injection: ToolInjection, cfg: BridgeConfig) -> std::io::Result<Self> {
        let warn = cfg.warn_fn();
        let (specs, rejected) = sanitize_manifest(injection.tools);
        for line in rejected {
            warn(&line);
        }
        let specs = Arc::new(specs);
        let exec = injection.executor;
        let token = random_token();

        let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;

        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let manifest_served = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let manifest_served_count =
            Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let session = Arc::new(std::sync::RwLock::new(None::<std::path::PathBuf>));
        let (hs_tx, hs_rx) = std::sync::mpsc::channel::<()>();

        // 接纳线程：非阻塞轮询 + 停止位（不引入额外依赖）。
        {
            let stop = stop.clone();
            let specs = specs.clone();
            let exec = exec.clone();
            let token = token.clone();
            let warn = warn.clone();
            let served = manifest_served.clone();
            let served_count = manifest_served_count.clone();
            let hs_tx = hs_tx.clone();
            let session = session.clone();
            crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Session, move || {
                // 保活发送端：否则无连接时 watch 端会立刻收到 Disconnected。
                let _keep_alive = hs_tx.clone();
                while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            // macOS/BSD 上 accept 继承 listener 的非阻塞标志，
                            // 必须显式恢复，否则连接读循环立刻 WouldBlock 退出。
                            let _ = stream.set_nonblocking(false);
                            let specs = specs.clone();
                            let exec = exec.clone();
                            let token = token.clone();
                            let warn = warn.clone();
                            let served = served.clone();
                            let served_count = served_count.clone();
                            let hs_tx = hs_tx.clone();
                            let session = session.clone();
                            crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Session, move || {
                                handle_connection(
                                    stream, &token, specs, exec, warn, served, served_count,
                                    hs_tx, session,
                                )
                            });
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(std::time::Duration::from_millis(10));
                        }
                        Err(_) => break,
                    }
                }
            });
        }

        // 握手超时watchdog：收到首个 manifest 即取消，否则到点告警（不阻断启动）。
        {
            let warn = warn.clone();
            let timeout = cfg.handshake_timeout;
            crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
                if hs_rx.recv_timeout(timeout).is_err() {
                    warn(&format!(
                        "工具桥握手超时（{:.1}s）：pi 侧扩展未连接，本会话注入工具将缺席",
                        timeout.as_secs_f64()
                    ));
                }
            });
        }

        Ok(Self {
            addr,
            token,
            manifest_served,
            manifest_served_count,
            stop,
            session,
        })
    }

    /// 监听地址（写环境变量用）。
    pub fn addr(&self) -> std::net::SocketAddr {
        self.addr
    }

    /// 本次会话的共享 token。
    pub fn token(&self) -> &str {
        &self.token
    }

    /// 交给 pi 子进程的环境变量（只含连接信息，清单走桥，design D2）。
    ///
    /// 输入: 自身；输出: `(变量名, 值)` 对，顺序固定便于断言
    pub fn env_pairs(&self) -> Vec<(String, String)> {
        vec![
            (ENV_BRIDGE_ADDR.to_string(), self.addr.to_string()),
            (ENV_BRIDGE_TOKEN.to_string(), self.token.clone()),
        ]
    }

    /// 是否已有连接成功取走清单（测试/诊断用）。
    pub fn manifest_served(&self) -> bool {
        self.manifest_served
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// 清单被取走的累计次数（测试/诊断用）。
    ///
    /// 输入: 自身；输出: ≥1 = 至少一次握手注册；次数再增 = 连接被替换后
    ///       重新注册（pi 侧重载验收的观测点，change reload-pi-resources 3.1）
    pub fn manifest_served_count(&self) -> usize {
        self.manifest_served_count
            .load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Drop for BridgeServer {
    /// 释放时置停止位（接纳线程几十毫秒内自行退出）。
    fn drop(&mut self) {
        self.stop
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// 生成 128 位随机 token（两条 `RandomState` 随机种子哈希拼接）。
///
/// 功能: 产生本机唯一、无需额外依赖的鉴权串。
/// 输入: 无；输出: 32 个十六进制字符
fn random_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::with_capacity(32);
    for i in 0..2u32 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u32(std::process::id());
        h.write_u32(i);
        if let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            h.write_u128(now.as_nanos());
        }
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

/// 现取当前会话文件路径（不跨阻塞的 executor 持读锁）。
///
/// 输入: session — 桥持有的共享句柄
/// 输出: `Some(PathBuf)` = 已探活到会话；未设置或锁中毒 → `None`
fn current_session_path(
    session: &std::sync::RwLock<Option<std::path::PathBuf>>,
) -> Option<std::path::PathBuf> {
    session.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// 写一帧到连接（加锁串行化：多个在途调用的应答互不穿插）。
///
/// 输入: write — 共享写半；frame — 应答帧
/// 输出: `true` = 已发出；`false` = 写失败（连接已断，调用方应停手）
fn send_frame(write: &std::sync::Mutex<std::net::TcpStream>, frame: &Value) -> bool {
    use std::io::Write as _;
    let Ok(mut stream) = write.lock() else {
        return false;
    };
    let line = encode_frame(frame);
    stream
        .write_all(line.as_bytes())
        .and_then(|_| stream.write_all(b"\n"))
        .and_then(|_| stream.flush())
        .is_ok()
}

/// 处理一条已接纳的桥连接：鉴权 → 请求循环（manifest 同步应答，call 起线程）。
///
/// 输入: stream — 已接纳的 TCP 连接；token — 合法共享 token；specs/exec —
///       已校验清单与执行器；warn — 告警出口；served — 握手完成标志；
///       served_count — 清单取走累计计数（每帧 Manifest +1，重连验收用）；
///       hs_tx — 握手完成信号；session — 当前会话文件共享句柄（每次 call
///       现取现用，不跨阻塞的 executor 持锁）
/// 输出: 无返回值；连接断开或鉴权失败时线程结束。断链时若有在途调用，
///       写告警（宿主侧无悬挂资源释放动作）
#[allow(clippy::too_many_arguments)] // 逐参语义直白优于打包（与 render_chat 同取舍）
fn handle_connection(
    stream: std::net::TcpStream,
    token: &str,
    specs: Arc<Vec<ToolSpec>>,
    exec: ToolExecutor,
    warn: WarnFn,
    served: Arc<std::sync::atomic::AtomicBool>,
    served_count: Arc<std::sync::atomic::AtomicUsize>,
    hs_tx: std::sync::mpsc::Sender<()>,
    session: Arc<std::sync::RwLock<Option<std::path::PathBuf>>>,
) {
    use std::io::BufRead as _;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let write = Arc::new(std::sync::Mutex::new(stream));
    let mut reader = std::io::BufReader::new(read_half);

    // 首帧必须是以共享 token 鉴权的 hello。
    let mut first = String::new();
    if reader.read_line(&mut first).unwrap_or(0) == 0 {
        return;
    }
    match parse_frame(first.trim_end()) {
        BridgeFrame::Hello { token: got } if got == token => {
            send_frame(&write, &json!({"ok": true, "hello": true}));
        }
        _ => {
            send_frame(&write, &error_response(&Value::Null, "auth failed"));
            return;
        }
    }

    let in_flight = Arc::new(AtomicUsize::new(0));
    for line in reader.lines() {
        let Ok(text) = line else { break };
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let frame = parse_frame(text);
        match frame {
            BridgeFrame::Hello { .. } => continue,
            BridgeFrame::Manifest { .. } => {
                served.store(true, Ordering::SeqCst);
                served_count.fetch_add(1, Ordering::SeqCst);
                let _ = hs_tx.send(());
                if let Some(reply) = route_frame(&frame, &specs, &exec, None) {
                    send_frame(&write, &reply);
                }
            }
            BridgeFrame::Call { .. } => {
                // 每次调用一个线程：慢调用（等用户关框）不阻塞后续调用/心跳。
                let write = write.clone();
                let specs = specs.clone();
                let exec = exec.clone();
                let in_flight = in_flight.clone();
                let session_path = current_session_path(&session);
                in_flight.fetch_add(1, Ordering::SeqCst);
                crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
                    if let Some(reply) = route_frame(
                        &frame,
                        &specs,
                        &exec,
                        session_path.as_deref(),
                    ) {
                        send_frame(&write, &reply);
                    }
                    in_flight.fetch_sub(1, Ordering::SeqCst);
                });
            }
            other => {
                if let Some(reply) = route_frame(&other, &specs, &exec, None) {
                    send_frame(&write, &reply);
                }
            }
        }
    }

    // 断链（pi 退出或扩展崩溃）：在途调用随连接一起消失。
    let pending = in_flight.load(Ordering::SeqCst);
    if pending > 0 {
        warn(&format!(
            "工具桥连接已断开，{pending} 个在途工具调用将无结果返回"
        ));
    }
}

/// 桥接扩展源码：编译期嵌入（design D3）。
///
/// 为何用 `include_str!` 而非随仓库读文件：被当库引用（上游 GUI）时依赖方的
/// 构建产物里没有本仓库目录树，静态嵌入使桥成为二进制的一部分——无需配置、
/// 无需随发行物分发 .ts、不依赖 CWD。
pub const BRIDGE_EXTENSION_SOURCE: &str = include_str!("../../bridge-extension/bridge.ts");

/// 写出本次 spawn 专用的桥接扩展临时文件（design D3：路径按 spawn 唯一）。
///
/// 功能: 把嵌入源码落到系统临时目录，供 `pi -e <path>` 加载。
/// 输入: 无；`pid` + 全局自增序号命名，避开多宿主实例的「A 写、B 读半截」交错。
/// 输出: 写好的文件路径；写入失败返回 `io::Error`。文件名形如
///       `<tmp>/pi-shell-bridge-<pid>-<n>.ts`；不自动删除（临时目录自回收）
pub fn write_extension_file() -> std::io::Result<std::path::PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "pi-shell-bridge-{}-{n}.ts",
        std::process::id()
    ));
    std::fs::write(&path, BRIDGE_EXTENSION_SOURCE)?;
    Ok(path)
}

/// 一次 spawn 的工具桥装配产物（task 4.2）。
///
/// 持有 `server` 即维持桥存活；`env` 与 `args` 分别拼进子进程环境与命令行。
pub struct LaunchBridge {
    /// 运行中的桥服务端。
    pub server: BridgeServer,
    /// 子进程环境变量对（仅 addr + token）。
    pub env: Vec<(String, String)>,
    /// 追加到 pi 命令行的参数（恒为 `-e <临时文件>` 两段）。
    pub args: Vec<String>,
}

/// 为一次 spawn 准备工具桥：起服务 → 写扩展文件 → 组装 env 与 `-e` 参数。
///
/// 输入: injection — 清单与执行器（上游或 standalone 提供）；cfg — 桥配置
/// 输出: [`LaunchBridge`]；绑定或写文件失败回 `io::Error`，由调用方决定是否降级
pub fn prepare_launch(
    injection: ToolInjection,
    cfg: BridgeConfig,
) -> std::io::Result<LaunchBridge> {
    let server = BridgeServer::start(injection, cfg)?;
    let path = write_extension_file()?;
    Ok(LaunchBridge {
        env: server.env_pairs(),
        args: vec!["-e".to_string(), path.to_string_lossy().into_owned()],
        server,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造一个最小可用工具声明（测试用）。
    fn spec(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.to_string(),
            label: None,
            description: format!("{name} 的描述"),
            parameters: json!({"type": "object", "properties": {}}),
            prompt_snippet: None,
            prompt_guidelines: None,
        }
    }

    /// ToolSpec 序列化用 camelCase，且可选字段缺省时不出现（省字节、pi 侧回退默认）。
    #[test]
    fn tool_spec_roundtrip_uses_camel_case_and_skips_defaults() {
        let mut s = spec("test_msgbox");
        s.prompt_snippet = Some("一行摘要".into());
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["name"], "test_msgbox");
        assert_eq!(v["promptSnippet"], "一行摘要");
        assert!(v.get("label").is_none(), "label 缺省不序列化");
        assert!(v.get("promptGuidelines").is_none(), "guidelines 缺省不序列化");
        let back: ToolSpec = serde_json::from_value(v).unwrap();
        assert_eq!(back, s, "往返必须无损");
    }

    /// 参数 schema 原样透传（弱类型边界：不解析、不重排）。
    #[test]
    fn parameters_schema_passes_through_verbatim() {
        let params = json!({
            "type": "object",
            "properties": {"text": {"type": "string"}},
            "required": ["text"],
        });
        let mut s = spec("t");
        s.parameters = params.clone();
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["parameters"], params);
    }

    /// ToolExecResult：成功/失败两种构造，`isError` 缺省为 false。
    #[test]
    fn exec_result_serializes_is_error() {
        assert_eq!(
            serde_json::to_value(ToolExecResult::ok("ok")).unwrap(),
            json!({"text": "ok", "isError": false})
        );
        assert_eq!(
            serde_json::to_value(ToolExecResult::error("boom")).unwrap(),
            json!({"text": "boom", "isError": true})
        );
        let parsed: ToolExecResult = serde_json::from_value(json!({"text": "x"})).unwrap();
        assert!(!parsed.is_error, "isError 缺省视为成功");
    }

    /// wait 字段：None 时序列化与引入前逐字节一致，Some 往返相等，
    /// 且应答帧不携带 wait（标记不进 pi 侧）。
    #[test]
    fn exec_result_wait_field_serializes() {
        // 无标记 → 与旧格式逐字节一致
        assert_eq!(
            serde_json::to_value(ToolExecResult::ok("ok")).unwrap(),
            json!({"text": "ok", "isError": false})
        );

        // 带标记 → 往返相等，缺省 wait 的解析仍为 None
        let marked = ToolExecResult::ok("waited")
            .with_wait(WaitMarker {
                id: "w1".into(),
                payload: json!({"ticket": 7}),
            });
        let v = serde_json::to_value(&marked).unwrap();
        assert_eq!(v["wait"]["id"], "w1");
        assert_eq!(v["wait"]["payload"]["ticket"], 7);
        let back: ToolExecResult = serde_json::from_value(v).unwrap();
        assert_eq!(back, marked, "Some 往返相等");
        let plain: ToolExecResult = serde_json::from_value(json!({"text": "x"})).unwrap();
        assert_eq!(plain.wait, None, "缺省 wait 为 None");

        // 应答帧只取 text/isError，标记不随结果回传 pi
        let frame = result_response(&json!("c1"), &marked);
        assert_eq!(frame["result"]["text"], "waited");
        assert_eq!(frame["result"]["isError"], false);
        assert!(
            frame["result"].get("wait").is_none(),
            "等待标记不得出现在应答帧里"
        );
    }

    /// terminate 透传（add-session-wait Q1）：只有 true 才进应答帧，
    /// 缺省不序列化（无收束标记时与既有应答帧逐字节一致）。
    #[test]
    fn terminate_only_enters_frame_when_set() {
        let plain = ToolExecResult::ok("ok");
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            json!({"text": "ok", "isError": false}),
            "缺省不序列化 terminate"
        );
        let frame = result_response(&json!("c1"), &plain);
        assert!(frame["result"].get("terminate").is_none(), "无标记不进帧");

        let term = ToolExecResult::ok("done").with_terminate();
        assert!(term.terminate, "with_terminate 置位");
        assert_eq!(
            serde_json::to_value(&term).unwrap()["terminate"],
            true,
            "true 时序列化"
        );
        let frame = result_response(&json!("c2"), &term);
        assert_eq!(frame["result"]["terminate"], true, "有标记进帧");
        assert_eq!(frame["result"]["text"], "done");

        // 解析：缺省 false
        let parsed: ToolExecResult = serde_json::from_value(json!({"text": "x"})).unwrap();
        assert!(!parsed.terminate, "缺省不收束");
    }

    /// 编解码往返：`encode_frame` 输出单行，`parse_frame` 读回等价帧。
    #[test]
    fn frames_roundtrip_through_jsonl() {
        let line = encode_frame(&json!({"method":"manifest","id":"m1"}));
        assert!(!line.contains('\n'), "一帧必须单行: {line}");
        assert_eq!(
            parse_frame(&line),
            BridgeFrame::Manifest { id: json!("m1") }
        );

        let call = json!({
            "method":"call","id":2,"callId":"toolu_9",
            "name":"test_msgbox","arguments":{"text":"hi"}
        });
        assert_eq!(
            parse_frame(&encode_frame(&call)),
            BridgeFrame::Call {
                id: json!(2),
                call_id: "toolu_9".into(),
                name: "test_msgbox".into(),
                arguments: json!({"text":"hi"}),
            }
        );
    }

    /// 多帧交错（同一连接上 manifest 之后跟多次 call）逐行解析互不串味。
    #[test]
    fn interleaved_frames_parse_independently() {
        let lines = [
            encode_frame(&json!({"method":"hello","token":"tok"})),
            encode_frame(&json!({"method":"manifest","id":"1"})),
            encode_frame(&json!({"method":"call","id":"2","name":"a","callId":"c1"})),
            encode_frame(&json!({"method":"call","id":"3","name":"b","callId":"c2"})),
        ];
        let parsed: Vec<BridgeFrame> = lines.iter().map(|l| parse_frame(l)).collect();
        assert!(matches!(parsed[0], BridgeFrame::Hello { .. }));
        assert!(matches!(&parsed[1], BridgeFrame::Manifest { id } if id == "1"));
        assert!(matches!(&parsed[2], BridgeFrame::Call { name, .. } if name == "a"));
        assert!(matches!(&parsed[3], BridgeFrame::Call { name, .. } if name == "b"));
    }

    /// 未知方法名 / 畸形行：都不断连，未知方法名回显式错误应答。
    #[test]
    fn unknown_method_gets_explicit_error_and_malformed_is_flagged() {
        let exec: ToolExecutor = Arc::new(|_, _| ToolExecResult::ok(""));
        let specs = vec![spec("a")];

        let frame = parse_frame("{\"method\":\"abort\",\"id\":\"7\"}");
        assert_eq!(
            frame,
            BridgeFrame::Unknown {
                id: json!("7"),
                method: "abort".into()
            }
        );
        let reply = route_frame(&frame, &specs, &exec, None).unwrap();
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"], "unknown method: abort");
        assert_eq!(reply["id"], "7");

        match parse_frame("not json at all") {
            BridgeFrame::Malformed { raw } => assert_eq!(raw, "not json at all"),
            other => panic!("畸形行必须保留原文: {other:?}"),
        }
        // 无法配对 id 的畸形帧不回写（服务端继续读下一行）。
        assert!(route_frame(&parse_frame("not json"), &specs, &exec, None).is_none());

        // 缺 method 的 JSON 也走 Unknown 分支，不 panic。
        assert!(matches!(
            parse_frame("{\"id\":1}"),
            BridgeFrame::Unknown { .. }
        ));
    }

    /// 路由：manifest 回清单、清单内工具走 executor、清单外工具得失败结果。
    #[test]
    fn router_dispatches_manifest_and_calls() {
        let exec: ToolExecutor = Arc::new(|name, args| {
            ToolExecResult::ok(format!("{name}:{}", args["text"].as_str().unwrap_or("")))
        });
        let specs = vec![spec("echo")];

        let m = route_frame(
            &parse_frame("{\"method\":\"manifest\",\"id\":1}"),
            &specs,
            &exec,
            None,
        )
        .unwrap();
        assert_eq!(m["manifest"][0]["name"], "echo");

        let hit = route_frame(
            &parse_frame("{\"method\":\"call\",\"id\":2,\"name\":\"echo\",\"arguments\":{\"text\":\"hi\"}}"),
            &specs,
            &exec,
            None,
        )
        .unwrap();
        assert_eq!(hit["result"]["text"], "echo:hi");
        assert_eq!(hit["result"]["isError"], false);

        let miss = route_frame(
            &parse_frame("{\"method\":\"call\",\"id\":3,\"name\":\"nope\"}"),
            &specs,
            &exec,
            None,
        )
        .unwrap();
        assert_eq!(miss["result"]["isError"], true, "清单外工具给失败结果而非协议错误");
    }

    /// 等待落盘：标记结果先写文件再回包；无标记不产生文件；写失败不影响回包。
    #[test]
    fn marked_result_writes_wait_file_before_reply() {
        use crate::wait::{read_wait, wait_file_path};

        let dir = std::env::temp_dir().join(format!(
            "pi-shell-bridge-wait-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let session = dir.join("s.jsonl");
        let specs = vec![spec("ticket")];

        // 1) 带标记 → 回包时文件已在，内容含标识/工具/调用 id；回包不带 wait
        let exec: ToolExecutor = Arc::new(|_, _| {
            ToolExecResult::ok("已受理").with_wait(WaitMarker {
                id: "t-9".into(),
                payload: json!({"queue": "biz"}),
            })
        });
        let reply = route_frame(
            &parse_frame(
                "{\"method\":\"call\",\"id\":1,\"callId\":\"c7\",\"name\":\"ticket\",\"arguments\":{}}",
            ),
            &specs,
            &exec,
            Some(&session),
        )
        .expect("有应答");
        // 回包时点：文件已存在 → pi 收到结果时 UI 必能读到等待
        let state = read_wait(&session).expect("回包前已落盘");
        assert_eq!(state.wait_id, "t-9");
        assert_eq!(state.tool, "ticket");
        assert_eq!(state.tool_call_id, "c7");
        assert_eq!(state.status, crate::wait::WaitStatus::Waiting);
        // 应答帧不携带等待标记
        assert!(reply["result"].get("wait").is_none());
        assert_eq!(reply["result"]["text"], "已受理");
        assert!(wait_file_path(&session).exists());

        // 2) 无标记 → 不产生文件
        let plain_session = dir.join("plain.jsonl");
        let plain: ToolExecutor = Arc::new(|_, _| ToolExecResult::ok("ok"));
        let reply = route_frame(
            &parse_frame(
                "{\"method\":\"call\",\"id\":2,\"callId\":\"c8\",\"name\":\"ticket\",\"arguments\":{}}",
            ),
            &specs,
            &plain,
            Some(&plain_session),
        )
        .expect("有应答");
        assert_eq!(reply["result"]["text"], "ok");
        assert!(read_wait(&plain_session).is_none(), "无标记不产生文件");

        // 3) 写失败（父路径是文件，建目录必败）→ 结果照常回传、不 panic
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, "x").expect("写阻挡文件");
        let bad_session = blocker.join("s.jsonl");
        let reply = route_frame(
            &parse_frame(
                "{\"method\":\"call\",\"id\":3,\"callId\":\"c9\",\"name\":\"ticket\",\"arguments\":{}}",
            ),
            &specs,
            &exec,
            Some(&bad_session),
        );
        let reply = reply.expect("写失败也要回包");
        assert_eq!(reply["result"]["text"], "已受理");
        assert_eq!(reply["ok"], true);

        // 4) 无会话路径（未探活）→ 同样回包不崩
        let reply = route_frame(
            &parse_frame(
                "{\"method\":\"call\",\"id\":4,\"callId\":\"ca\",\"name\":\"ticket\",\"arguments\":{}}",
            ),
            &specs,
            &exec,
            None,
        )
        .expect("无会话也要回包");
        assert_eq!(reply["result"]["text"], "已受理");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 内置名与 `mcp__` 前缀被拒，普通名通过；拒绝理由可读。
    #[test]
    fn reserved_names_are_rejected() {
        assert!(reserved_tool_name("bash").is_some(), "内置名必须被拒");
        for name in PI_BUILTIN_TOOL_NAMES {
            assert!(reserved_tool_name(name).is_some(), "{name} 应在黑名单内");
        }
        assert!(reserved_tool_name("mcp__srv__tool").is_some(), "mcp__ 前缀保留");
        assert!(reserved_tool_name("").is_some(), "空名被拒");
        assert!(reserved_tool_name("test_msgbox").is_none(), "普通名可用");
    }

    /// sanitize：保留合法项与顺序，拒绝同名/保留名，清单内重名只留首个。
    #[test]
    fn sanitize_keeps_order_and_drops_reserved_and_duplicates() {
        let specs = vec![
            spec("my_tool"),
            spec("bash"),
            spec("second"),
            spec("my_tool"),
            spec("mcp__x__y"),
        ];
        let (accepted, rejected) = sanitize_manifest(specs);
        let names: Vec<&str> = accepted.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["my_tool", "second"], "顺序保留且去重");
        assert_eq!(rejected.len(), 3, "bash / 重名 / mcp__ 各一条: {rejected:?}");
        assert!(rejected[0].contains("bash") && rejected[0].contains("内置"));
        assert!(rejected[1].contains("重名"));
        assert!(rejected[2].contains("mcp__"));
    }

    /// 测试用桥客户端：一条 TCP 连接 + 行读缓冲。
    struct TestClient {
        writer: std::net::TcpStream,
        reader: std::io::BufReader<std::net::TcpStream>,
    }

    impl TestClient {
        /// 连接并完成鉴权握手。
        ///
        /// 输入: server — 已启动的桥；token — 要发送的 token（可故意错）
        /// 输出: 客户端 + 首帧应答（正确 token 为 `{"ok":true,"hello":true}`）
        fn connect(server: &BridgeServer, token: &str) -> (Self, Value) {
            let stream = std::net::TcpStream::connect(server.addr()).expect("connect bridge");
            let mut c = Self {
                reader: std::io::BufReader::new(stream.try_clone().unwrap()),
                writer: stream,
            };
            c.send(json!({"method": "hello", "token": token}));
            let ack = c.recv();
            (c, ack)
        }

        /// 写一帧。
        fn send(&mut self, frame: Value) {
            use std::io::Write as _;
            let mut line = encode_frame(&frame);
            line.push('\n');
            self.writer.write_all(line.as_bytes()).unwrap();
            self.writer.flush().unwrap();
        }

        /// 读一帧（超时 5s 失败则 panic）。
        fn recv(&mut self) -> Value {
            use std::io::BufRead as _;
            let mut line = String::new();
            self.reader.read_line(&mut line).expect("read bridge frame");
            serde_json::from_str(line.trim_end()).unwrap_or_else(|e| panic!("非 JSON 帧 {line:?}: {e}"))
        }
    }

    /// 收集告警的 sink（测试用）。
    fn warn_sink() -> (WarnFn, std::sync::mpsc::Receiver<String>) {
        let (tx, rx) = std::sync::mpsc::channel();
        (
            Arc::new(move |msg: &str| {
                let _ = tx.send(msg.to_string());
            }),
            rx,
        )
    }

    /// 启动一个带给定清单/执行器的桥（告警告到 sink）。
    fn start_with(
        tools: Vec<ToolSpec>,
        exec: ToolExecutor,
        timeout: std::time::Duration,
    ) -> (BridgeServer, std::sync::mpsc::Receiver<String>) {
        let (warn, rx) = warn_sink();
        let server = BridgeServer::start(
            ToolInjection {
                tools,
                executor: exec,
            },
            BridgeConfig {
                handshake_timeout: timeout,
                warn: Some(warn),
            },
        )
        .expect("start bridge");
        (server, rx)
    }

    /// 错误 token 被拒：回显式错误应答，且不取走清单。
    #[test]
    fn wrong_token_is_rejected() {
        let (server, _warn) = start_with(
            vec![spec("echo")],
            Arc::new(|_, _| ToolExecResult::ok("x")),
            std::time::Duration::from_secs(5),
        );
        let (_client, ack) = TestClient::connect(&server, "wrong-token");
        assert_eq!(ack["ok"], false);
        assert_eq!(ack["error"], "auth failed");
        assert!(!server.manifest_served(), "鉴权失败不得计为握手完成");
    }

    /// 正确 token：manifest 回清单，call 路由到 executor，未知方法回错误帧。
    #[test]
    fn manifest_and_call_are_served_over_tcp() {
        let exec: ToolExecutor = Arc::new(|name, args| {
            ToolExecResult::ok(format!("{name}|{}", args["text"].as_str().unwrap_or("")))
        });
        let (server, _warn) = start_with(
            vec![spec("echo")],
            exec,
            std::time::Duration::from_secs(5),
        );
        let (mut client, ack) = TestClient::connect(&server, server.token());
        assert_eq!(ack["ok"], true, "正确 token 必须通过: {ack}");

        client.send(json!({"method": "manifest", "id": "m1"}));
        let manifest = client.recv();
        assert_eq!(manifest["id"], "m1");
        assert_eq!(manifest["manifest"][0]["name"], "echo");
        assert!(server.manifest_served(), "收到 manifest 即握手完成");

        client.send(json!({
            "method": "call", "id": "c1", "callId": "toolu_1",
            "name": "echo", "arguments": {"text": "hi"}
        }));
        let result = client.recv();
        assert_eq!(result["id"], "c1");
        assert_eq!(result["result"]["text"], "echo|hi");
        assert_eq!(result["result"]["isError"], false);

        client.send(json!({"method": "future_method", "id": "u1"}));
        let err = client.recv();
        assert_eq!(err["ok"], false);
        assert_eq!(err["id"], "u1");

        // 未知方法后连接仍可用（不断连）。
        client.send(json!({"method": "manifest", "id": "m2"}));
        assert_eq!(client.recv()["id"], "m2");
    }

    /// 环境注入对：只含地址与 token，不含任何清单内容。
    #[test]
    fn env_pairs_carry_only_connection_info() {
        let (server, _warn) = start_with(
            vec![spec("echo")],
            Arc::new(|_, _| ToolExecResult::ok("x")),
            std::time::Duration::from_secs(5),
        );
        let env = server.env_pairs();
        assert_eq!(env.len(), 2, "只有 addr + token: {env:?}");
        assert_eq!(env[0].0, ENV_BRIDGE_ADDR);
        assert!(env[0].1.starts_with("127.0.0.1:"), "只监听回环");
        assert_eq!(env[1].0, ENV_BRIDGE_TOKEN);
        assert_eq!(env[1].1, server.token());
        assert!(
            !env.iter().any(|(_, v)| v.contains("echo")),
            "清单不得进 env"
        );
    }

    /// 清单里有内置名时：该条目被拒、清单里看不到它，且写告警。
    #[test]
    fn builtin_name_in_manifest_is_rejected_with_warning() {
        let (server, warn) = start_with(
            vec![spec("bash"), spec("ok_tool")],
            Arc::new(|_, _| ToolExecResult::ok("x")),
            std::time::Duration::from_secs(5),
        );
        let warning = warn
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("必须写拒绝日志");
        assert!(warning.contains("bash"), "日志需指名工具: {warning}");

        let (mut client, _ack) = TestClient::connect(&server, server.token());
        client.send(json!({"method": "manifest", "id": 1}));
        let manifest = client.recv();
        let names: Vec<&str> = manifest["manifest"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(names, vec!["ok_tool"], "bash 不得进入清单");
    }

    /// 握手超时：无连接时到点告警（静默降级，不阻断启动）。
    #[test]
    fn handshake_timeout_warns_when_nobody_connects() {
        let (server, warn) = start_with(
            vec![spec("echo")],
            Arc::new(|_, _| ToolExecResult::ok("x")),
            std::time::Duration::from_millis(150),
        );
        let msg = warn
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("超时必须告警");
        assert!(msg.contains("握手超时"), "日志文案: {msg}");
        assert!(msg.contains("缺席"), "需说明工具缺席: {msg}");
        assert!(!server.manifest_served());
        // 告警后服务端仍可正常接纳（启动不失败）。
        let (mut client, ack) = TestClient::connect(&server, server.token());
        assert_eq!(ack["ok"], true);
        client.send(json!({"method": "manifest", "id": 1}));
        assert_eq!(client.recv()["manifest"][0]["name"], "echo");
    }

    /// 握手成功则不告警（超时计时被取消）。
    #[test]
    fn successful_handshake_cancels_timeout_warning() {
        let (server, warn) = start_with(
            vec![spec("echo")],
            Arc::new(|_, _| ToolExecResult::ok("x")),
            std::time::Duration::from_millis(150),
        );
        let (mut client, _ack) = TestClient::connect(&server, server.token());
        client.send(json!({"method": "manifest", "id": 1}));
        let _ = client.recv();
        assert!(
            warn.recv_timeout(std::time::Duration::from_millis(400)).is_err(),
            "握手成功后不得再告警"
        );
    }

    /// 运行期断链：在途调用存在时连接断开→写告警；服务端不崩，后续连接照常。
    #[test]
    fn disconnect_with_in_flight_call_warns_and_server_survives() {
        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        let gate_rx = Arc::new(std::sync::Mutex::new(gate_rx));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let exec: ToolExecutor = Arc::new(move |_name, _args| {
            let _ = entered_tx.send(());
            let _ = gate_rx.lock().unwrap().recv();
            ToolExecResult::ok("late")
        });
        let (server, warn) = start_with(
            vec![spec("slow")],
            exec,
            std::time::Duration::from_secs(5),
        );

        let (mut client, ack) = TestClient::connect(&server, server.token());
        assert_eq!(ack["ok"], true);
        client.send(json!({"method": "manifest", "id": 1}));
        let _ = client.recv();
        client.send(json!({"method": "call", "id": 2, "name": "slow", "callId": "c"}));
        // 等待预算 2s→10s：全量并行时本机同时在跑大量 fake-pi 子进程，
        // 2s 偶发被调度饿死（隔离跑 10/10 稳定通过）；断言语义不变。
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("调用必须在途（阻塞于 executor）");

        // 客户端（pi 侧）断开：在途调用随之失效。
        // 显式 shutdown 再 drop：全量并行高负载下，仅靠 Drop 关闭偶发不被
        // 对端读循环及时看见（实测 10s 未退出），shutdown 强制立即发 FIN。
        let _ = client.writer.shutdown(std::net::Shutdown::Both);
        drop(client);
        let msg = warn
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("断链时必须写告警");
        assert!(msg.contains("在途"), "告警需说明在途调用: {msg}");

        // 释放 executor：写回应必然失败，但不得 panic（线程静默收尾）。
        let _ = gate_tx.send(());

        // 服务端仍在：新连接取清单照常。
        let (mut again, ack2) = TestClient::connect(&server, server.token());
        assert_eq!(ack2["ok"], true);
        again.send(json!({"method": "manifest", "id": 9}));
        assert_eq!(again.recv()["manifest"][0]["name"], "slow");
    }

    /// 每次调用一个线程：两个阻塞调用同时在途，不会互相串行化。
    #[test]
    fn concurrent_calls_run_in_parallel() {
        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        let gate_rx = Arc::new(std::sync::Mutex::new(gate_rx));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<String>();
        let exec: ToolExecutor = Arc::new(move |name, _args| {
            let _ = entered_tx.send(name.to_string());
            // 两个调用共享同一个闸门：谁先到都能进，证明并行而非串行。
            let _ = gate_rx
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(3));
            ToolExecResult::ok(format!("{name}-done"))
        });
        let (server, _warn) = start_with(
            vec![spec("a"), spec("b")],
            exec,
            std::time::Duration::from_secs(5),
        );
        let (mut client, _ack) = TestClient::connect(&server, server.token());
        client.send(json!({"method": "manifest", "id": 1}));
        let _ = client.recv();

        client.send(json!({"method": "call", "id": "A", "name": "a", "callId": "ca"}));
        client.send(json!({"method": "call", "id": "B", "name": "b", "callId": "cb"}));

        let first = entered_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("第一个调用必须已开始");
        let second = entered_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("第二个调用必须在第一个未完成时已开始（否则被串行化）");
        assert_ne!(first, second);

        // 释放两个调用，回收两条应答（顺序无关，按 id 配对）。
        let _ = gate_tx.send(());
        let _ = gate_tx.send(());
        let mut ids: Vec<String> = Vec::new();
        for _ in 0..2 {
            let reply = client.recv();
            let id = reply["id"].as_str().unwrap_or("").to_string();
            assert!(reply["result"]["text"].as_str().unwrap_or("").ends_with("-done"));
            ids.push(id);
        }
        ids.sort();
        assert_eq!(ids, vec!["A".to_string(), "B".to_string()]);
    }

    /// 嵌入的扩展源码与仓库文件逐字节一致（include_str! 未漏更新）。
    #[test]
    fn embedded_extension_matches_repo_file() {
        let on_disk = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/bridge-extension/bridge.ts"
        ))
        .expect("仓库里的 bridge.ts 必须存在");
        assert_eq!(BRIDGE_EXTENSION_SOURCE, on_disk);
        assert!(!BRIDGE_EXTENSION_SOURCE.is_empty());
        assert!(
            BRIDGE_EXTENSION_SOURCE.contains("PI_SHELL_TOOL_BRIDGE_ADDR"),
            "嵌入的必须是桥接扩展本体"
        );
    }

    /// 临时文件：内容与嵌入源码一致，且两次写出路径不同（并发 spawn 不交错）。
    #[test]
    fn extension_file_is_written_uniquely_per_spawn() {
        let first = write_extension_file().expect("写临时文件");
        let second = write_extension_file().expect("写临时文件");
        assert_ne!(first, second, "每次 spawn 必须独有路径");
        for path in [&first, &second] {
            let written = std::fs::read_to_string(path).expect("文件必须存在");
            assert_eq!(written, BRIDGE_EXTENSION_SOURCE, "写出内容逐字节一致");
            assert!(path.to_string_lossy().ends_with(".ts"), "pi 需按 TS 加载");
        }
        // 同一路径在同一 spawn 内保持不变（pi 一次性加载，不要求跨启动持久）。
        assert_eq!(
            std::fs::read_to_string(&first).unwrap(),
            std::fs::read_to_string(&first).unwrap()
        );
        let _ = std::fs::remove_file(&first);
        let _ = std::fs::remove_file(&second);
    }

    /// prepare_launch：起桥 + 写出 `-e` 参数 + env 只含连接信息。
    #[test]
    fn prepare_launch_assembles_args_and_env() {
        let launch = prepare_launch(
            ToolInjection {
                tools: vec![spec("my_tool")],
                executor: Arc::new(|_, _| ToolExecResult::ok("x")),
            },
            BridgeConfig {
                handshake_timeout: std::time::Duration::from_secs(5),
                warn: Some(Arc::new(|_: &str| {})),
            },
        )
        .expect("prepare launch");
        assert_eq!(launch.args.len(), 2);
        assert_eq!(launch.args[0], "-e");
        assert!(
            std::path::Path::new(&launch.args[1]).is_file(),
            "-e 指向的文件必须已写出: {:?}",
            launch.args[1]
        );
        assert_eq!(launch.env.len(), 2, "env 只有 addr + token");
        assert!(launch.env.iter().all(|(_, v)| !v.contains("my_tool")));
        let _ = std::fs::remove_file(&launch.args[1]);
    }

    /// prepare_launch 起的桥确实能送出注入清单（装配→送达闭环）。
    #[test]
    fn prepare_launch_exposes_injected_manifest() {
        let launch = prepare_launch(
            ToolInjection {
                tools: vec![spec("my_tool"), spec("bash")],
                executor: Arc::new(|name, _| ToolExecResult::ok(name)),
            },
            BridgeConfig {
                handshake_timeout: std::time::Duration::from_secs(5),
                warn: Some(warn_sink().0),
            },
        )
        .expect("prepare launch");
        let token = launch.server.token().to_string();
        let (mut client, ack) = TestClient::connect(&launch.server, &token);
        assert_eq!(ack["ok"], true);
        client.send(json!({"method": "manifest", "id": 1}));
        let manifest = client.recv();
        let names: Vec<&str> = manifest["manifest"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(names, vec!["my_tool"], "注入清单原样送达（内置名已过滤）");

        client.send(json!({"method": "call", "id": 2, "name": "my_tool", "callId": "c"}));
        assert_eq!(client.recv()["result"]["text"], "my_tool");
        let _ = std::fs::remove_file(&launch.args[1]);
    }

    /// 应答帧形状：manifest / result / error 三种各自带 id 与 ok。
    #[test]
    fn response_frames_have_expected_shape() {
        let m = manifest_response(&json!("1"), &[spec("a")]);
        assert_eq!(m["ok"], true);
        assert_eq!(m["id"], "1");
        assert_eq!(m["manifest"][0]["name"], "a");

        let r = result_response(&json!(2), &ToolExecResult::ok("hi"));
        assert_eq!(r["ok"], true);
        assert_eq!(r["result"]["text"], "hi");

        let e = error_response(&Value::Null, "unknown method: x");
        assert_eq!(e["ok"], false);
        assert_eq!(e["error"], "unknown method: x");
        assert!(e["id"].is_null());
    }
}
