//! 会话级等待状态（`add-session-wait`）：等待标记类型与伴生等待文件。
//!
//! 等待是与流式/空闲相位**正交**的会话级标志（design D7）：工具结果携带
//! [`WaitMarker`] → 桥在把结果回给 pi 之前写入伴生等待文件（design D2）→
//! UI 与上层业务读该文件查询/交付。
//!
//! 本模块是叶子（不依赖其它层），因为写入方在 `rpc::bridge`、读取与交付在
//! `app`，按 `app → session → rpc` 的单向依赖，两侧共用的类型只能放在更低处。
//! 等待文件与会话文件同目录同 stem（`<session>.wait.json`），pi 与本仓的
//! 会话列举都只认 `.jsonl`，故伴生文件对两边都不可见。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 工具结果携带的等待标记：告诉宿主「这个结果让会话进入等待」。
///
/// 只在宿主侧消费（写入伴生等待文件），不随应答回传 pi，模型看到的仍只有
/// [`crate::rpc::ToolExecResult::text`]（design D2）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitMarker {
    /// 等待标识（业务侧 ticket 号）；交付时拼成 `[反馈 <id>]` 前缀作幂等键。
    pub id: String,
    /// 不透明载荷（业务自定义 JSON，缺省 `null`），查询时原样返回。
    #[serde(default)]
    pub payload: Value,
}

impl WaitMarker {
    /// 构造等待标记。
    ///
    /// 输入: id — 等待标识（非空，由业务给定）；payload — 不透明载荷
    /// 输出: `payload` 为 `null` 的标记
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            payload: Value::Null,
        }
    }
}

/// 等待文件格式版本（写入时固定；读取时不校验，避免未来升版丢状态）。
pub const WAIT_VERSION: u32 = 1;

/// 等待文件的交付进度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitStatus {
    /// 等待中（工具结果已落盘，尚未交付反馈）。
    #[default]
    Waiting,
    /// 交付中（已写交付意向、注入是否完成未知，重启时需按 transcript 幂等补齐）。
    Delivering,
}

/// 伴生等待文件的内容（design D1）。
///
/// 与会话文件同目录同 stem，`<session>.wait.json`；pi 与本仓的会话列举都只认
/// `.jsonl`，故该文件对两边都不可见。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitState {
    /// 格式版本（当前 [`WAIT_VERSION`]）。
    #[serde(default = "default_version")]
    pub version: u32,
    /// 等待标识（业务侧 ticket 号）。
    pub wait_id: String,
    /// 触发等待的工具名（诊断用）。
    #[serde(default)]
    pub tool: String,
    /// 触发等待的工具调用 id（诊断用，与 transcript 对齐）。
    #[serde(default)]
    pub tool_call_id: String,
    /// 不透明载荷（业务自定义 JSON，缺省 `null`），查询时原样返回。
    #[serde(default)]
    pub payload: Value,
    /// 落盘时刻（Unix 秒，诊断用）。
    #[serde(default)]
    pub created_at: i64,
    /// 交付意向中的完整注入消息（`delivering` 时写入）。
    ///
    /// 重启遇 `delivering` 靠它重注——没有原文就无法完成 spec 要求的
    /// "未含则重新注入"；`waiting` 时为 `None`。
    #[serde(default)]
    pub message: Option<String>,
    /// 交付进度。
    #[serde(default)]
    pub status: WaitStatus,
}

/// 缺省格式版本。
///
/// 输入: 无；输出: [`WAIT_VERSION`]
fn default_version() -> u32 {
    WAIT_VERSION
}

impl WaitState {
    /// 构造"等待中"状态。
    ///
    /// 输入: marker — 业务给的等待标识与载荷；tool / tool_call_id — 触发调用
    /// 输出: `status = waiting`、`created_at = 当前 Unix 秒` 的状态
    pub fn waiting(marker: &WaitMarker, tool: &str, tool_call_id: &str) -> Self {
        let created_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        Self {
            version: WAIT_VERSION,
            wait_id: marker.id.clone(),
            tool: tool.to_string(),
            tool_call_id: tool_call_id.to_string(),
            payload: marker.payload.clone(),
            created_at,
            message: None,
            status: WaitStatus::Waiting,
        }
    }
}

/// 由会话文件路径推导伴生等待文件路径（同目录、同 stem）。
///
/// 输入: session — 会话文件路径（如 `.../<name>.jsonl`）
/// 输出: `.../<name>.wait.json`；无文件名时退化为 `wait.json`
pub fn wait_file_path(session: &std::path::Path) -> std::path::PathBuf {
    let mut p = session.to_path_buf();
    p.set_file_name(format!(
        "{}.wait.json",
        session
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    ));
    p
}

/// 读取会话的伴生等待状态。
///
/// 输入: session — 会话文件路径
/// 输出: `Some(WaitState)`；文件缺失 → `None`（无日志，正常情形）；
///       文件损坏、非对象或读失败 → `None` 并记一行日志（降级为"未处于等待"，
///       不 panic、不阻塞会话）
pub fn read_wait(session: &std::path::Path) -> Option<WaitState> {
    let path = wait_file_path(session);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            eprintln!("等待文件读取失败, 按未处于等待处理: {path:?}: {e}");
            return None;
        }
    };
    match serde_json::from_str::<WaitState>(&text) {
        Ok(state) => Some(state),
        Err(e) => {
            eprintln!("等待文件损坏, 按未处于等待处理: {path:?}: {e}");
            None
        }
    }
}

/// 原子写入会话的伴生等待状态（tmp + rename，父目录自动创建）。
///
/// 输入: session — 会话文件路径；state — 完整等待状态
/// 输出: `Ok(())`；写入/替换失败返回 `Err`（调用方记日志并降级）
pub fn write_wait(
    session: &std::path::Path,
    state: &WaitState,
) -> std::io::Result<()> {
    let path = wait_file_path(session);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    let body = serde_json::to_string_pretty(state)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, &path)
}

/// 清除会话的伴生等待状态（交付完成或会话删除时调用）。
///
/// 输入: session — 会话文件路径
/// 输出: `Ok(())`（文件本就不存在也视为成功）；其它错误返回 `Err`
pub fn clear_wait(session: &std::path::Path) -> std::io::Result<()> {
    match std::fs::remove_file(wait_file_path(session)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// 建一个独立临时目录（测试结束由进程退出回收）。
    ///
    /// 输入: tag — 目录名后缀
    /// 输出: 新建目录路径
    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "pi-shell-wait-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    /// 路径推导：与会话文件同目录、同 stem，只换扩展名。
    #[test]
    fn wait_path_pairs_with_session_stem() {
        assert_eq!(
            wait_file_path(std::path::Path::new("/a/b/s.jsonl")),
            std::path::Path::new("/a/b/s.wait.json")
        );
        // 多点 stem 只替换最后一段
        assert_eq!(
            wait_file_path(std::path::Path::new("/a/b/foo.bar.jsonl")),
            std::path::Path::new("/a/b/foo.bar.wait.json")
        );
    }

    /// 写读往返：waiting 与 delivering 两种状态都原样读回。
    #[test]
    fn write_then_read_roundtrips() {
        let dir = temp_dir("roundtrip");
        let session = dir.join("s.jsonl");

        let mut state = WaitState::waiting(&WaitMarker::new("w1"), "test_wait", "tc1");
        state.payload = json_like("ticket");
        write_wait(&session, &state).expect("写入成功");
        assert_eq!(read_wait(&session), Some(state.clone()), "waiting 往返");

        state.status = WaitStatus::Delivering;
        write_wait(&session, &state).expect("改写成功");
        assert_eq!(
            read_wait(&session).map(|s| s.status),
            Some(WaitStatus::Delivering),
            "delivering 往返"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 构造一个非 null 载荷。
    ///
    /// 输入: key — 键名；输出: `{key: 1}` 的 JSON 对象
    fn json_like(key: &str) -> Value {
        serde_json::json!({ key: 1 })
    }

    /// 降级：文件缺失 → None（无日志）；文件损坏 → None 且不 panic。
    #[test]
    fn read_degrades_on_missing_or_corrupt() {
        let dir = temp_dir("degrade");
        let session = dir.join("s.jsonl");

        assert_eq!(read_wait(&session), None, "缺失按未处于等待");

        // 损坏：非 JSON
        std::fs::write(wait_file_path(&session), "not json{{").expect("写垃圾");
        assert_eq!(read_wait(&session), None, "损坏按未处于等待");

        // 损坏：JSON 但类型不对
        std::fs::write(wait_file_path(&session), "[1,2,3]").expect("写数组");
        assert_eq!(read_wait(&session), None, "结构不符按未处于等待");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 原子写不留临时文件；clear_wait 删除且可重复调用。
    #[test]
    fn atomic_write_leaves_no_tmp_and_clear_is_idempotent() {
        let dir = temp_dir("atomic");
        let session = dir.join("s.jsonl");
        let state = WaitState::waiting(&WaitMarker::new("w2"), "t", "c");
        write_wait(&session, &state).expect("写入成功");

        let leftovers: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "原子写不应留 tmp: {leftovers:?}");

        clear_wait(&session).expect("清除成功");
        assert_eq!(read_wait(&session), None, "清除后读不到");
        clear_wait(&session).expect("重复清除仍成功");

        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// 交付结果（pi 的 `PromptDisposition` 映射；业务据此判断反馈是否已入队）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliverOutcome {
    /// 反馈已开新一轮（pi: `started`）。
    Started,
    /// 反馈已被接收（pi: `handled`；应答缺 disposition 时的保守取值）。
    Handled,
    /// 会话正在跑，反馈排队等当前轮结束（pi: `queued`）。
    Queued,
}

impl DeliverOutcome {
    /// 从 `prompt` 应答解析交付结果。
    ///
    /// 输入: resp — `{"success":true,"data":{"disposition":..}}` 应答对象
    /// 输出: `started`/`queued` 映射到对应变体；缺字段或未知值记 [`Handled`]
    ///       （注入已成功，disposition 只是附加信息，不因它判定失败）
    pub fn from_disposition(resp: &Value) -> Self {
        match resp
            .get("data")
            .and_then(|d| d.get("disposition"))
            .and_then(|d| d.as_str())
        {
            Some("started") => Self::Started,
            Some("queued") => Self::Queued,
            _ => Self::Handled,
        }
    }
}

/// 拼交付消息（幂等键前缀 + 业务正文）。
///
/// 输入: wait_id — 等待标识；body — 业务反馈正文（原样保留）
/// 输出: 形如 `[反馈 <id>] <正文>` 的完整消息；deliver 与重启重注共用此函数，
///       保证两次注入字节一致（transcript 查重才可靠）
pub fn feedback_message(wait_id: &str, body: &str) -> String {
    format!("[反馈 {wait_id}] {body}")
}

/// 检查会话 transcript 是否已含某条交付消息（幂等判据）。
///
/// 输入: session — 会话文件路径；needle — 待查消息（[`feedback_message`] 产物）
/// 输出: `true` = 已注入；文件读取失败 → `false`（保守视为未注入——重注比
///       丢反馈安全，最坏是模型收到两次，`add-session-wait` spec 交付幂等）
pub fn transcript_contains(session: &std::path::Path, needle: &str) -> bool {
    std::fs::read_to_string(session)
        .map(|text| text.contains(needle))
        .unwrap_or(false)
}
