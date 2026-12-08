//! 会话目录读取与列表解析（RPC 之外的文件系统只读访问）。
//!
//! 会话列表在 pi 中由 SessionManager 直接读目录完成（RPC 无 list 命令），
//! 这里复刻其数据面：目录优先级 env > settings > 默认；每文件解析
//! header（首行必须 type=session）+ 最后一条 session_info 名称 + 首条
//! user 消息预览；坏行跳过、坏文件整条跳过。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

use crate::wait::clear_wait;

/// 会话列表项（选择器渲染单元）。
#[derive(Debug, Clone, PartialEq)]
pub struct SessionItem {
    /// 会话文件绝对路径。
    pub path: PathBuf,
    /// 会话标识（与 pi `header.id` 同源，由文件名派生）；文件名不满足
    /// `<时间戳>_<id>.jsonl` 形态时为空串。
    pub id: String,
    /// 用户命名（来自最后一条 session_info），无则 None。
    pub name: Option<String>,
    /// 首条 user 消息预览（截断 60 字符），无则空串。
    pub first_message: String,
    /// 文件修改时间（排序键）。
    pub modified: Option<SystemTime>,
    /// 会话创建时的工作目录（header.cwd；旧会话可能为空串）。
    pub cwd: String,
}

/// 从会话文件路径派生会话标识。
///
/// 功能: 取文件名中首个 `_` 之后、`.jsonl` 之前的段作为会话标识。pi 侧
///       文件名为 `<ISO时间戳>_<id>.jsonl`，时间戳段的 `[:.]` 已被换成
///       连字符、不含 `_`，故首个 `_` 即标识起点，标识内部的 `_` 原样保留。
/// 输入: path — 会话文件路径
/// 输出: Some(标识)；非 `.jsonl`、不含 `_` 或标识为空时返回 None（不猜测）
pub fn session_id_from_path(path: &Path) -> Option<String> {
    if path.extension()?.to_str()? != "jsonl" {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    let (_, id) = stem.split_once('_')?;
    if id.is_empty() {
        return None;
    }
    Some(id.to_string())
}

/// 解析会话根目录：env > settings.sessionDir > ~/.pi/agent/sessions。
///
/// 输入: 无（读环境变量与文件系统）
/// 输出: 会话**根**目录路径（各层解析失败逐级回退到默认）
pub fn resolve_sessions_dir() -> PathBuf {
    let env = std::env::var("PI_CODING_AGENT_SESSION_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let home = home_dir();
    let settings = settings_session_dir(&home);
    resolve_from(env.as_deref(), settings.as_deref(), &home)
}

/// 默认会话根目录（~/.pi/agent/sessions）。
fn default_sessions_root() -> PathBuf {
    home_dir().join(".pi").join("agent").join("sessions")
}

/// 当前项目会话目录：pi 按 cwd 分组存储——默认根下为
/// `--<cwd 去首分隔符、/ \ : 换 -->--` 子目录；自定义根则直接用根目录
/// （并由调用方按 header.cwd 过滤到当前项目）。
///
/// 输入: 无（锚点取 pi-shell 进程 cwd；需要显式锚点请用
///       [`project_sessions_dir_at`]）
/// 输出: 本项目会话文件所在目录 + 是否需按 header.cwd 过滤
pub fn project_sessions_dir() -> (PathBuf, bool) {
    // 进程 cwd 取不到时保持旧行为：直接用根、不过滤（不派生 `----` 子目录）。
    match std::env::current_dir() {
        Ok(cwd) => project_sessions_dir_at(&cwd),
        Err(_) => (resolve_sessions_dir(), false),
    }
}

/// 以指定工作目录为锚点求项目会话目录（会话作用域的可测入口，design D2）。
///
/// 功能: 与 [`project_sessions_dir`] 同一派生公式，但锚点由调用方给定
///       （pi 的运行 cwd）而非读进程 cwd——gpui `--cwd` / embed
///       `EmbedConfig.cwd` 与进程 cwd 不一致时修正列表作用域；
/// 输入: cwd — 会话工作目录（pi 实际运行目录）
/// 输出: 注入 cwd 派生的项目目录 + 是否需按 header.cwd 过滤
///       （自定义根时为 true）
pub fn project_sessions_dir_at(cwd: &Path) -> (PathBuf, bool) {
    project_sessions_dir_in(&resolve_sessions_dir(), &default_sessions_root(), cwd)
}

/// 项目会话目录派生（根与锚点全部注入的纯函数，便于分支配对单测）。
///
/// 功能: `root == default_root` 时派生 `--<cwd>--` 子目录且不过滤；否则
///       直用自定义根并置过滤标志（与 pi `SessionManager.list(cwd)` 同构）；
/// 输入: root — 会话根目录；default_root — 默认根（~/.pi/agent/sessions）；
///       cwd — 会话工作目录
/// 输出: (项目会话目录, 是否需按 header.cwd 过滤)
fn project_sessions_dir_in(root: &Path, default_root: &Path, cwd: &Path) -> (PathBuf, bool) {
    if root == default_root {
        return (root.join(safe_dir_name(cwd)), false);
    }
    (root.to_path_buf(), true) // 自定义根：需按 header.cwd 过滤
}

/// 把 cwd 编码为安全目录名（复刻 pi 的 getDefaultSessionDirPath 公式）。
///
/// 输入: cwd — 工作目录
/// 输出: 形如 `--Users-x-proj--` 的目录名
pub fn safe_dir_name(cwd: &Path) -> String {
    let raw = cwd.to_string_lossy();
    let stripped = raw.trim_start_matches(['/', '\\']);
    let replaced: String = stripped
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | ':') { '-' } else { c })
        .collect();
    format!("--{replaced}--")
}

/// 列出**当前项目**的会话（对齐 pi 的 SessionManager.list(cwd) 语义）。
///
/// 输入: 无（锚点取 pi-shell 进程 cwd；需要显式锚点请用
///       [`list_current_sessions_at`]）
/// 输出: 当前项目的会话列表（mtime 倒序）；自定义根时按 header.cwd 过滤
pub fn list_current_sessions() -> Vec<SessionItem> {
    match std::env::current_dir() {
        Ok(cwd) => list_current_sessions_at(&cwd),
        // 进程 cwd 取不到：旧行为为「默认根目录不派生、不过滤」。
        Err(_) => list_sessions(&resolve_sessions_dir()),
    }
}

/// 以指定工作目录为锚点列出项目会话（会话作用域的可测入口，design D2）。
///
/// 功能: 与 [`list_current_sessions`] 同一语义，锚点由调用方给定——
///       `/resume`、宿主 `list_session` 与删除/导入校验共用本入口；
/// 输入: cwd — 会话工作目录（pi 实际运行目录）
/// 输出: 该项目的会话列表（mtime 倒序）；自定义根时按 header.cwd 过滤
pub fn list_current_sessions_at(cwd: &Path) -> Vec<SessionItem> {
    list_current_sessions_in(&resolve_sessions_dir(), &default_sessions_root(), cwd)
}

/// 项目会话列表（根与锚点全部注入的纯函数，便于分支配对单测）。
///
/// 功能: 派生项目目录 → 读目录 → 自定义根时按注入锚点过滤 header.cwd；
/// 输入: root — 会话根目录；default_root — 默认根；cwd — 会话工作目录
/// 输出: 该项目的会话列表（mtime 倒序）
fn list_current_sessions_in(
    root: &Path,
    default_root: &Path,
    cwd: &Path,
) -> Vec<SessionItem> {
    let (dir, filter_cwd) = project_sessions_dir_in(root, default_root, cwd);
    let items = list_sessions(&dir);
    if filter_cwd {
        filter_by_cwd(items, cwd)
    } else {
        items
    }
}

/// 按工作目录过滤会话列表（自定义会话根时收敛到当前项目）。
///
/// 功能: 保留 `header.cwd` 与锚点目录一致的条目，两侧经 [`cwd_key`] 归一
///       （canonicalize / 去尾分隔符 / Windows 折大小写），避免注入值
///       `d:\proj` 与 pi 写入的 `D:\proj` 字符串不等而漏配；
/// 输入: items — 待过滤的会话列表；cwd — 锚点工作目录
/// 输出: 过滤后的列表（保持原顺序）；锚点为空路径（含空串）时只保留
///       header.cwd 亦为空的条目
fn filter_by_cwd(items: Vec<SessionItem>, cwd: &Path) -> Vec<SessionItem> {
    let target = cwd_key(&cwd.to_string_lossy());
    items
        .into_iter()
        .filter(|i| cwd_key(&i.cwd) == target)
        .collect()
}

/// 剥掉 Windows verbatim 前缀（`\\?\`），非 verbatim 原样返回。
///
/// 功能: `fs::canonicalize` 在 Windows 上返回 `\\?\D:\proj` 形式，直接
///       拿去派生目录名会得到 `--?-D-proj--`，与 pi 写入的 `--D-proj--`
///       不符，故比较与注入前统一剥前缀；
/// 输入: s — 路径字符串
/// 输出: 去掉 `\\?\` 前缀的切片（无前缀即原切片）
fn strip_verbatim_prefix(s: &str) -> &str {
    s.strip_prefix(r"\\?\").unwrap_or(s)
}

/// 归一化工作目录字符串为比较键（折大小写行为可注入，跨平台可测）。
///
/// 功能: 路径可用时取 canonicalize 结果（消解 `..`、尾分隔符、Windows
///       短名/verbatim 前缀）；不可用（路径不存在、他平台会话的 header）
///       回退词法归一：去首尾空白、去尾分隔符；
/// 输入: raw — 待归一的路径字符串；fold_case — 是否折 ASCII 小写
///       （Windows 卷大小写不敏感，POSIX 保持原样）
/// 输出: 比较键；空串输入返回空串（保持"取不到目录"的既有语义）
fn cwd_key_fold(raw: &str, fold_case: bool) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    let resolved = match std::fs::canonicalize(Path::new(s)) {
        Ok(p) => p.to_string_lossy().into_owned(),
        Err(_) => s.to_string(),
    };
    let trimmed = strip_verbatim_prefix(&resolved).trim_end_matches(['/', '\\']);
    if fold_case {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_string()
    }
}

/// 归一化工作目录字符串为比较键（按当前平台折大小写，见 [`cwd_key_fold`]）。
///
/// 功能: 平台分派包装——Windows 折大小写，POSIX 保序；
/// 输入: raw — 待归一的路径字符串
/// 输出: 比较键
fn cwd_key(raw: &str) -> String {
    cwd_key_fold(raw, cfg!(windows))
}

/// 规范化会话工作目录（注入槽专用）：绝对化并剥 verbatim 前缀。
///
/// 功能: 注入锚点前做一次规范化——相对 `--cwd`（如 `../proj`）以进程 cwd
///       为基准绝对化，可 canonicalize 时取其结果（消解 `..` 与符号链接），
///       并剥掉 Windows 的 `\\?\` 前缀，使 `safe_dir_name` 派生的目录名
///       与 pi 写入的一致；
/// 输入: cwd — 待规范化的注入目录
/// 输出: 绝对路径（规范化失败且无法拼接时回退原值，不 panic）
pub(crate) fn normalize_cwd(cwd: &Path) -> PathBuf {
    let abs = match std::fs::canonicalize(cwd) {
        Ok(p) => p,
        Err(_) if cwd.is_absolute() => cwd.to_path_buf(),
        Err(_) => std::env::current_dir()
            .map(|d| d.join(cwd))
            .unwrap_or_else(|_| cwd.to_path_buf()),
    };
    PathBuf::from(strip_verbatim_prefix(&abs.to_string_lossy()))
}

/// 目录解析优先级（纯函数，便于测试）。
///
/// 输入: env — 环境变量值；settings — settings.sessionDir 解析结果；home — 家目录
/// 输出: 最终会话目录
fn resolve_from(env: Option<&str>, settings: Option<&Path>, home: &Path) -> PathBuf {
    if let Some(e) = env {
        return PathBuf::from(e);
    }
    if let Some(s) = settings {
        return s.to_path_buf();
    }
    home.join(".pi").join("agent").join("sessions")
}

/// 从 settings.json 读 sessionDir（解析失败返回 None）。
///
/// 输入: home — 家目录（settings 位于 ~/.pi/agent/settings.json）
/// 输出: Some(路径) / None（文件缺失或字段非字符串）
fn settings_session_dir(home: &Path) -> Option<PathBuf> {
    let path = home.join(".pi").join("agent").join("settings.json");
    let content = fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&content).ok()?;
    let dir = v.get("sessionDir")?.as_str()?;
    if dir.trim().is_empty() {
        return None;
    }
    Some(PathBuf::from(dir))
}

/// 判定字符串是否为 Windows 绝对家目录形式（纯函数，跨平台可测）。
///
/// 功能: 家目录候选的可用性闸门——盘符绝对（`X:\\` / `X:/`）或 UNC
///       （`\\\\server`）才可采信；MSYS 形式（`/c/Users/...`）、盘根相对
///       （`/.pi/...`）、盘符相对（`C:`、`C:foo`）与空串/相对路径一律拒绝
///       （在 Windows 上它们会被解析到当前盘根，指错家目录）。
/// 输入: v — 候选家目录字符串
/// 输出: true = 可采信；false = 应回退下一候选
fn is_windows_home_candidate(v: &str) -> bool {
    let b = v.as_bytes();
    // 盘符绝对: [字母] ':' ('\\' | '/')
    if b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'\\' || b[2] == b'/')
    {
        return true;
    }
    // UNC: \\\\server\share
    b.len() >= 3 && b[0] == b'\\' && b[1] == b'\\'
}

/// Windows 家目录候选链求值（纯函数；env 注入使回退链在任意平台可测）。
///
/// 功能: 按 `$HOME` → `$USERPROFILE` → `$HOMEDRIVE`+`$HOMEPATH` 顺序取
///       首个通过 [`is_windows_home_candidate`] 的候选（与 pi
///       `os.homedir()` 对齐：不采信非 Windows 形式的 `$HOME`）；
/// 输入: env — 环境变量读取器（键 → Some(值) / None）
/// 输出: 首个可用候选的路径；全部不可用 → `"/"`（仅作默认拼接底座，
///       落到当前盘根，调用方经 /reload 可观测）
fn resolve_home_windows(env: &impl Fn(&str) -> Option<String>) -> PathBuf {
    if let Some(v) = env("HOME").filter(|v| is_windows_home_candidate(v)) {
        return PathBuf::from(v);
    }
    if let Some(v) = env("USERPROFILE").filter(|v| is_windows_home_candidate(v)) {
        return PathBuf::from(v);
    }
    if let (Some(drive), Some(path)) = (env("HOMEDRIVE"), env("HOMEPATH"))
        && is_windows_home_candidate(&format!("{drive}{path}"))
    {
        return PathBuf::from(format!("{drive}{path}"));
    }
    PathBuf::from("/")
}

/// 家目录求值（环境读取注入的纯分派，POSIX 行为与旧实现逐字一致）。
///
/// 功能: Windows 走候选链 [`resolve_home_windows`]，POSIX 直取 `$HOME`、
///       缺失回退 `"/"`；`cfg!` 分派使两条分支在所有平台都参与编译与测试；
/// 输入: env — 环境变量读取器（键 → Some(值) / None）
/// 输出: 家目录路径（全候选缺失时为 `"/"`，非真实家目录）
fn resolve_home(env: impl Fn(&str) -> Option<String>) -> PathBuf {
    if cfg!(windows) {
        resolve_home_windows(&env)
    } else {
        env("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
    }
}

/// 家目录（与 pi `os.homedir()` 对齐的候选语义，见 [`resolve_home`]）。
///
/// 功能: 读进程环境求家目录——POSIX 取 `$HOME`；Windows 依次
///       `$HOME`（绝对形式）→ `$USERPROFILE` → `$HOMEDRIVE`+`$HOMEPATH`；
/// 输入: 无（读环境变量）
/// 输出: 家目录路径；全候选缺失时为 `"/"`（仅作默认拼接底座）
pub(crate) fn home_dir() -> PathBuf {
    resolve_home(|k| std::env::var(k).ok())
}

/// 列出目录下全部会话（.jsonl），按修改时间倒序。
///
/// 输入: dir — 会话目录
/// 输出: 解析成功的会话列表；目录不存在/不可读返回空
pub fn list_sessions(dir: &Path) -> Vec<SessionItem> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items: Vec<SessionItem> = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        if let Some(item) = parse_session_file(&path) {
            items.push(item);
        }
    }
    items.sort_by_key(|a| std::cmp::Reverse(a.modified));
    items
}

/// 解析单个会话文件（防御式：坏行跳过、首行非 header 整条跳过）。
///
/// 输入: path — .jsonl 文件路径
/// 输出: Some(SessionItem) / None（不可读、空文件、首行非法）
pub fn parse_session_file(path: &Path) -> Option<SessionItem> {
    let content = fs::read_to_string(path).ok()?;
    let mut name: Option<String> = None;
    let mut first_message: Option<String> = None;
    let mut cwd = String::new();
    let mut saw_header = false;

    for line in content.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue; // 坏行跳过
        };
        if !saw_header {
            // 首个可解析条目必须是 session header
            if v.get("type").and_then(|t| t.as_str()) != Some("session") {
                return None;
            }
            cwd = v
                .get("cwd")
                .and_then(|c| c.as_str())
                .unwrap_or("")
                .to_string();
            saw_header = true;
            continue;
        }
        match v.get("type").and_then(|t| t.as_str()) {
            Some("session_info") => {
                // 最后一条 wins（含显式清空：name 缺失时置 None）
                name = v
                    .get("name")
                    .and_then(|n| n.as_str())
                    .map(String::from);
            }
            Some("message")
                if first_message.is_none()
                    && v.pointer("/message/role").and_then(|r| r.as_str()) == Some("user") =>
            {
                first_message = preview_text(&v["message"]).map(|t| truncate(&t, 60));
            }
            _ => {}
        }
    }
    if !saw_header {
        return None; // 空文件
    }
    let modified = fs::metadata(path).ok()?.modified().ok();
    Some(SessionItem {
        path: path.to_path_buf(),
        // 畸形文件名回退空串（`list_sessions` 只喂 `.jsonl`，此处不再判扩展名）。
        id: session_id_from_path(path).unwrap_or_default(),
        name,
        first_message: first_message.unwrap_or_default(),
        modified,
        cwd,
    })
}

/// 提取消息可显示文本（字符串或 text 内容块）。
///
/// 输入: message — 消息对象
/// 输出: Some(文本) / None（无文本内容）
fn preview_text(message: &Value) -> Option<String> {
    if let Some(s) = message.get("content").and_then(|c| c.as_str()) {
        return Some(s.to_string());
    }
    let arr = message.get("content").and_then(|c| c.as_array())?;
    let parts: Vec<&str> = arr
        .iter()
        .filter_map(|i| i.get("text").and_then(|t| t.as_str()))
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

/// 字符安全截断。
///
/// 输入: text — 原文；max — 最大字符数
/// 输出: 截断后的字符串（超长以 … 结尾）
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let taken: String = text.chars().take(max.saturating_sub(1)).collect();
        format!("{taken}…")
    }
}


/// 删除会话文件（安全校验：canonical 在会话目录内、.jsonl、非活跃会话）。
///
/// 删除成功时联动清除伴生等待文件（会话消亡则等待消亡，不留孤儿）。
///
/// 输入: path — 目标文件；sessions_dir — 会话目录；current — 当前会话路径（可空）
/// 输出: Ok(()) 删除成功；Err(原因) 拒绝或失败（原因可直接展示）
pub fn delete_session_file(
    path: &Path,
    sessions_dir: &Path,
    current: Option<&str>,
) -> Result<(), String> {
    let canon = path.canonicalize().map_err(|e| format!("无法解析路径: {e}"))?;
    if canon.extension().and_then(|e| e.to_str()) != Some("jsonl") {
        return Err("目标不是 .jsonl 会话文件".to_string());
    }
    let dir = sessions_dir
        .canonicalize()
        .map_err(|e| format!("会话目录不可用: {e}"))?;
    if canon.parent() != Some(dir.as_path()) {
        return Err("路径不在会话目录内，拒绝删除".to_string());
    }
    if let Some(cur) = current {
        let cur_canon = Path::new(cur)
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from(cur));
        if cur_canon == canon {
            return Err("不能删除当前活跃会话".to_string());
        }
    }
    if try_trash(&canon) {
        clear_wait_best_effort(&canon);
        return Ok(());
    }
    std::fs::remove_file(&canon).map_err(|e| format!("删除失败: {e}"))?;
    clear_wait_best_effort(&canon);
    Ok(())
}

/// 联动清除伴生等待文件（会话已删，等待随之消亡，不留孤儿）。
///
/// 输入: session — 已删除的会话文件路径
/// 输出: 无返回值；失败只记一行日志（会话已不在，残留文件不可见且无害）
fn clear_wait_best_effort(session: &Path) {
    if let Err(e) = clear_wait(session) {
        eprintln!("伴生等待文件清除失败（会话已删，无害）: {e}");
    }
}

/// 尝试用 `trash` 命令移入废纸篓（对齐 pi）；不可用返回 false 走 unlink。
///
/// 输入: path — 已校验的目标文件
/// 输出: true = trash 成功或文件已消失
fn try_trash(path: &Path) -> bool {
    use std::process::Command;
    let existed = path.exists();
    match Command::new("trash").arg(path).status() {
        Ok(st) if st.success() => true,
        _ => existed && !path.exists(),
    }
}

/// 把**当前项目**列表序列化为 AsyncData 载荷 {"sessions":[...]}。
///
/// 输入: 无（锚点取 pi-shell 进程 cwd）
/// 输出: JSON（modified 存为毫秒时间戳）
pub fn list_sessions_json() -> Value {
    sessions_json(list_current_sessions())
}

/// 把指定锚点项目的列表序列化为 AsyncData 载荷（选择器异步闭包用）。
///
/// 功能: 与 [`list_sessions_json`] 同格式，锚点由调用方给定——
///       `/resume` 在注入 cwd 形态下用它保证列表与宿主 `list_session`
///       同源；
/// 输入: cwd — 会话工作目录（pi 实际运行目录）
/// 输出: JSON 载荷（modified 存为毫秒时间戳）
pub fn list_sessions_json_at(cwd: &Path) -> Value {
    sessions_json(list_current_sessions_at(cwd))
}

/// 把给定列表序列化为载荷（测试与复用）。
///
/// 输入: items — 会话列表
/// 输出: JSON 载荷
fn sessions_json(items: Vec<SessionItem>) -> Value {
    let sessions: Vec<Value> = items
        .into_iter()
        .map(|it| {
            serde_json::json!({
                "path": it.path.to_string_lossy(),
                "name": it.name,
                "firstMessage": it.first_message,
                "modifiedMs": it.modified
                    .map(|m| m.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64)
                    .unwrap_or(0),
                "cwd": it.cwd,
            })
        })
        .collect();
    serde_json::json!({ "sessions": sessions })
}

/// 解析 AsyncData 载荷回列表（handle_async_data 用）。
///
/// 输入: data — list_sessions_json 的输出
/// 输出: SessionItem 列表；字段缺失的条目跳过
pub fn parse_sessions_json(data: &Value) -> Vec<SessionItem> {
    let Some(arr) = data.get("sessions").and_then(|s| s.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|v| {
            let path = PathBuf::from(v.get("path")?.as_str()?);
            let id = session_id_from_path(&path).unwrap_or_default();
            Some(SessionItem {
                path,
                id,
                name: v.get("name").and_then(|n| n.as_str()).map(String::from),
                first_message: v
                    .get("firstMessage")
                    .and_then(|m| m.as_str())
                    .unwrap_or("")
                    .to_string(),
                modified: None,
                cwd: v.get("cwd").and_then(|c| c.as_str()).unwrap_or("").to_string(),
            })
        })
        .collect()
}

/// 相对时间格式化（选择器显示用）。
///
/// 输入: modified — 修改时间；now — 当前时刻（注入便于测试）
/// 输出: "刚刚" / "N 分钟前" / "N 小时前" / "N 天前" / "未知时间"
pub fn rel_time(modified: Option<SystemTime>, now: SystemTime) -> String {
    let Some(m) = modified else {
        return "未知时间".to_string();
    };
    let Ok(elapsed) = now.duration_since(m) else {
        return "刚刚".to_string();
    };
    let secs = elapsed.as_secs();
    match secs {
        0..=59 => "刚刚".to_string(),
        60..=3599 => format!("{} 分钟前", secs / 60),
        3600..=86_399 => format!("{} 小时前", secs / 3600),
        _ => format!("{} 天前", secs / 86_400),
    }
}

#[cfg(test)]
pub(crate) mod anchor_fixture {
    //! 会话作用域锚点的测试夹具（`fix-resume-list-cwd-scope` 的锚点敏感
    //! 用例共用：选择器、宿主 `list_session`、embed 注入三处）。

    use std::path::{Path, PathBuf};

    /// 在给定锚点的**项目会话目录**里放一条会话文件。
    ///
    /// 功能: 造唯一临时锚点目录 → 用生产派生公式取其项目会话目录 → 写
    ///       一条合法会话头（header.cwd = 锚点：默认根分支不过滤、自定义根
    ///       分支过滤，两分支下该文件均属"注入项目的会话"）；锚点经
    ///       [`super::normalize_cwd`] 规范化，与 `App::set_session_cwd` /
    ///       `HostApi::with_session_cwd` 存储的值一致；
    /// 输入: tag — 会话标识与文件名后缀（同一测试内唯一）
    /// 输出: (规范化锚点, 项目会话目录, 会话文件路径)；调用方用完调
    ///       [`cleanup`]。注意：项目目录可能落在真实会话根下（默认根时为其
    ///       子目录），故目录名必须唯一且清理只删自建的空目录
    pub(crate) fn plant(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let raw = std::env::temp_dir().join(format!(
            "anchor-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&raw).unwrap();
        let anchor = super::normalize_cwd(&raw);
        let (dir, _) = super::project_sessions_dir_at(&anchor);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("20260101-000000_{tag}.jsonl"));
        let header = serde_json::json!({
            "type": "session",
            "id": tag,
            "cwd": anchor.to_string_lossy(),
        });
        std::fs::write(&file, format!("{header}\n")).unwrap();
        (anchor, dir, file)
    }

    /// 清理 [`plant`] 造的文件与目录（尽力而为，不掩盖断言失败）。
    ///
    /// 功能: 删会话文件 → 删自建的空项目目录（非空则跳过，**不碰**用户
    ///       真实会话）→ 删临时锚点目录；
    /// 输入: anchor/project_dir/file — [`plant`] 的返回三元组
    /// 输出: 无返回值；全部错误忽睥
    pub(crate) fn cleanup(anchor: &Path, project_dir: &Path, file: &Path) {
        let _ = std::fs::remove_file(file);
        let _ = std::fs::remove_dir(project_dir);
        let _ = std::fs::remove_dir_all(anchor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 造一个临时会话目录。
    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sessions-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_file(dir: &Path, name: &str, content: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, content).unwrap();
        p
    }

    #[test]
    fn parse_normal_session_without_name() {
        let dir = temp_dir("normal");
        let p = write_file(
            &dir,
            "20260101-000000_abc.jsonl",
            concat!(
                r#"{"type":"session","id":"abc","timestamp":"2026-01-01T00:00:00Z","cwd":"/w"}"#,
                "\n",
                r#"{"type":"message","id":"m1","message":{"role":"user","content":[{"type":"text","text":"hello there"}]}}"#,
                "\n",
                r#"{"type":"message","id":"m2","message":{"role":"assistant","content":[{"type":"text","text":"hi"}]}}"#,
                "\n"
            ),
        );
        let item = parse_session_file(&p).expect("parse ok");
        assert_eq!(item.name, None);
        assert_eq!(item.first_message, "hello there");
        assert!(item.modified.is_some());
        assert_eq!(item.id, "abc", "应由文件名首段下划线之后派生");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_id_from_path_covers_four_inputs() {
        // 有会话：标准 pi 文件名（时间戳段已把 [:.] 换成连字符）
        assert_eq!(
            session_id_from_path(Path::new(
                "/d/2026-12-02T10-30-00-000Z_1764abc123.jsonl"
            ))
            .as_deref(),
            Some("1764abc123")
        );
        // 自定义 id 内含 `_` 与 `.`：整段保留，不得截断
        assert_eq!(
            session_id_from_path(Path::new("/d/2026-01-01T00-00-00-000Z_my_id.v2.jsonl"))
                .as_deref(),
            Some("my_id.v2")
        );
        // 非 .jsonl
        assert_eq!(session_id_from_path(Path::new("/d/2026-01-01_abc.txt")), None);
        // 无下划线段
        assert_eq!(session_id_from_path(Path::new("/d/abc123.jsonl")), None);
        // 标识为空 / 路径为空：不猜测
        assert_eq!(
            session_id_from_path(Path::new("/d/2026-01-01T00-00-00-000Z_.jsonl")),
            None
        );
        assert_eq!(session_id_from_path(Path::new("")), None);
    }

    #[test]
    fn parse_session_file_malformed_name_yields_empty_id() {
        let dir = temp_dir("badname");
        let p = write_file(
            &dir,
            "no-underscore.jsonl",
            concat!(
                r#"{"type":"session","id":"x","timestamp":"2026-01-01T00:00:00Z","cwd":"/w"}"#,
                "\n"
            ),
        );
        let item = parse_session_file(&p).expect("parse ok");
        assert_eq!(item.id, "", "畸形文件名回退空串且不 panic");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn filter_by_cwd_keeps_only_current_project() {
        let mk = |path: &str, cwd: &str| SessionItem {
            path: PathBuf::from(path),
            id: String::new(),
            name: None,
            first_message: String::new(),
            modified: None,
            cwd: cwd.to_string(),
        };
        // 项目模式：只留当前 cwd，尾部 `/` 不敏感，原顺序保持
        let items = vec![
            mk("/a/1.jsonl", "/w/proj"),
            mk("/a/2.jsonl", "/w/other"),
            mk("/a/3.jsonl", "/w/proj/"),
        ];
        let got = filter_by_cwd(items, Path::new("/w/proj"));
        assert_eq!(got.len(), 2, "应只留当前项目: {got:?}");
        assert_eq!(got[0].path, PathBuf::from("/a/1.jsonl"));
        assert_eq!(got[1].path, PathBuf::from("/a/3.jsonl"));

        // cwd 取不到（空串）→ 只保留 header.cwd 亦为空的条目
        let got = filter_by_cwd(
            vec![mk("/a/4.jsonl", ""), mk("/a/5.jsonl", "/w")],
            Path::new(""),
        );
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].path, PathBuf::from("/a/4.jsonl"));
    }

    #[test]
    fn cwd_key_folds_case_and_trailing_separators() {
        // Windows 语义（注入 fold_case=true）：盘符大小写、尾分隔符均不影响判等
        assert_eq!(
            cwd_key_fold(r"d:\proj", true),
            cwd_key_fold(r"D:\proj\", true),
            "注入 d:\\proj 与 header D:\\proj\\ 应判等"
        );
        // 不同目录不得误判等
        assert_ne!(
            cwd_key_fold(r"d:\proj", true),
            cwd_key_fold(r"d:\other", true)
        );
        // POSIX 语义（fold_case=false）：大小写敏感
        assert_ne!(cwd_key_fold("/W/proj", false), cwd_key_fold("/w/proj", false));
        assert_eq!(
            cwd_key_fold("/w/proj/", false),
            cwd_key_fold("/w/proj", false),
            "尾分隔符归一"
        );
        // 空串保持空串（"取不到目录"语义不变）
        assert_eq!(cwd_key_fold("  ", false), "");
        // verbatim 前缀被剥除
        assert_eq!(cwd_key_fold(r"\\?\d:\proj", true), cwd_key_fold(r"D:\proj", true));
    }

    #[test]
    fn verbatim_prefix_only_stripped_when_present() {
        assert_eq!(strip_verbatim_prefix(r"\\?\D:\proj"), r"D:\proj");
        assert_eq!(strip_verbatim_prefix("D:\\proj"), "D:\\proj");
        assert_eq!(strip_verbatim_prefix("/w/proj"), "/w/proj");
    }

    #[test]
    fn project_dir_and_filter_follow_injected_cwd_not_process_cwd() {
        // 注入 cwd 与进程 cwd 不同：目录派生必须指向注入值
        let injected = PathBuf::from("/tmp/injected-project");
        let process_cwd = std::env::current_dir().unwrap_or_default();
        assert_ne!(
            injected.as_path(),
            process_cwd.as_path(),
            "前提：注入 cwd 必须不同于进程 cwd"
        );
        let root = PathBuf::from("/tmp/root-sessions");
        let default_root = root.clone();

        // 分支一：默认根 → `--<注入 cwd>--` 子目录，不过滤
        let (dir, filter) = project_sessions_dir_in(&root, &default_root, &injected);
        assert!(!filter, "默认根不按 header.cwd 过滤");
        assert_eq!(dir, root.join(safe_dir_name(&injected)));
        assert!(
            dir.to_string_lossy().ends_with("--tmp-injected-project--"),
            "子目录应由注入 cwd 派生: {dir:?}"
        );

        // 分支二：自定义根 → 直用根，需按 header.cwd 过滤
        let custom = PathBuf::from("/tmp/custom-sessions");
        let (dir, filter) = project_sessions_dir_in(&custom, &default_root, &injected);
        assert!(filter, "自定义根需按 header.cwd 过滤");
        assert_eq!(dir, custom);
    }

    #[test]
    fn list_current_sessions_in_filters_by_injected_cwd_with_custom_root() {
        // 自定义根：两项目会话同处一层，过滤锚点必须是注入 cwd
        let root = temp_dir("anchor-custom");
        let injected = Path::new("/tmp/injected-project");
        write_file(
            &root,
            "20260101-000000_keep.jsonl",
            concat!(
                r#"{"type":"session","id":"keep","cwd":"/tmp/injected-project"}"#,
                "\n"
            ),
        );
        write_file(
            &root,
            "20260101-000001_drop.jsonl",
            concat!(
                r#"{"type":"session","id":"drop","cwd":"/somewhere/else"}"#,
                "\n"
            ),
        );
        let items = list_current_sessions_in(&root, Path::new("/default-root"), injected);
        assert_eq!(items.len(), 1, "只留注入 cwd 的会话: {items:?}");
        assert_eq!(items[0].id, "keep");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn normalize_cwd_makes_relative_absolute() {
        // 相对路径以进程 cwd 为基准绝对化；不存在也必须是绝对路径
        let got = normalize_cwd(Path::new("no-such-dir-xyz"));
        assert!(got.is_absolute(), "必须绝对化: {got:?}");
        assert!(got.ends_with("no-such-dir-xyz"), "保留尾段: {got:?}");
        // 绝对路径且不可 canonicalize → 原值（已绝对）
        let abs = std::env::current_dir().unwrap_or_default();
        assert!(normalize_cwd(&abs).is_absolute());
    }

    #[test]
    fn parse_name_uses_last_session_info() {
        let dir = temp_dir("renamed");
        let p = write_file(
            &dir,
            "a.jsonl",
            concat!(
                r#"{"type":"session","id":"a","timestamp":"t","cwd":"/w"}"#,
                "\n",
                r#"{"type":"session_info","name":"old name"}"#,
                "\n",
                r#"{"type":"message","id":"m1","message":{"role":"user","content":[{"type":"text","text":"q"}]}}"#,
                "\n",
                r#"{"type":"session_info","name":"new name"}"#,
                "\n"
            ),
        );
        let item = parse_session_file(&p).unwrap();
        assert_eq!(item.name.as_deref(), Some("new name"), "取最后一条");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_skips_bad_first_line_and_bad_lines() {
        let dir = temp_dir("badfirst");
        // 首个可解析条目不是 session → 整条跳过
        let p = write_file(
            &dir,
            "bad.jsonl",
            "{\"type\":\"message\",\"id\":\"x\"}\n{\"type\":\"session\",\"id\":\"y\"}\n",
        );
        assert!(parse_session_file(&p).is_none());
        // 中间坏行跳过，仍能解析
        let p2 = write_file(
            &dir,
            "ok.jsonl",
            concat!(
                r#"{"type":"session","id":"a","timestamp":"t","cwd":"/w"}"#,
                "\n",
                "not-json-at-all\n",
                r#"{"broken":"#,
                "\n",
                r#"{"type":"session_info","name":"n"}"#,
                "\n"
            ),
        );
        let item = parse_session_file(&p2).unwrap();
        assert_eq!(item.name.as_deref(), Some("n"));
        // 空文件 → None
        let p3 = write_file(&dir, "empty.jsonl", "");
        assert!(parse_session_file(&p3).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_sessions_filters_sorts_and_ignores_non_jsonl() {
        let dir = temp_dir("list");
        // 先写旧文件，再写新文件，保证 mtime 倒序可断言
        write_file(&dir, "older.jsonl", concat!(
            r#"{"type":"session","id":"o","timestamp":"t","cwd":"/w"}"#, "\n"
        ));
        std::thread::sleep(std::time::Duration::from_millis(30));
        write_file(&dir, "20260101-000000_newer.jsonl", concat!(
            r#"{"type":"session","id":"n","timestamp":"t","cwd":"/w"}"#, "\n",
            r#"{"type":"session_info","name":"newer"}"#, "\n"
        ));
        write_file(&dir, "notes.txt", "not a session");
        write_file(&dir, "broken.jsonl", "garbage");

        let items = list_sessions(&dir);
        assert_eq!(items.len(), 2, "只收 jsonl 且能解析的: {items:?}");
        assert_eq!(items[0].name.as_deref(), Some("newer"), "mtime 倒序");
        assert_eq!(items[0].id, "newer", "id 由文件名首段下划线之后派生");
        assert_eq!(items[1].name, None);
        assert_eq!(items[1].id, "", "无下划线段回退空串");

        // 目录不存在 → 空
        assert!(list_sessions(&dir.join("nope")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_priority_env_settings_default() {
        let home = PathBuf::from("/tmp/fake-home");
        // env 最高
        assert_eq!(
            resolve_from(Some("/env/dir"), Some(Path::new("/settings/dir")), &home),
            PathBuf::from("/env/dir")
        );
        // settings 次之
        assert_eq!(
            resolve_from(None, Some(Path::new("/settings/dir")), &home),
            PathBuf::from("/settings/dir")
        );
        // 默认
        assert_eq!(
            resolve_from(None, None, &home),
            home.join(".pi").join("agent").join("sessions")
        );
        // 注：空字符串 env 的过滤发生在 resolve_sessions_dir 调用前，
        // resolve_from 只消费已过滤的值。
    }

    #[test]
    fn resolve_home_windows_four_branches() {
        use std::collections::HashMap;
        /// 构造键值环境读取器（测试用）。
        ///
        /// 输入: pairs — (键, 值) 对；输出: 闭包（命中 → Some，否则 None）
        fn env_of<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
            let map: HashMap<&str, &str> = pairs.iter().copied().collect();
            move |k| map.get(k).map(|v| (*v).to_string())
        }

        // ① 无 HOME → 落 USERPROFILE
        assert_eq!(
            resolve_home_windows(&env_of(&[("USERPROFILE", "C:\\Users\\u")])),
            PathBuf::from("C:\\Users\\u")
        );
        // ② MSYS 形式 HOME（/c/Users/u，盘根相对）被拒 → 回退 USERPROFILE
        assert_eq!(
            resolve_home_windows(&env_of(&[
                ("HOME", "/c/Users/u"),
                ("USERPROFILE", "C:\\Users\\u"),
            ])),
            PathBuf::from("C:\\Users\\u")
        );
        // ③ Windows 形式 HOME（C:\Users\u）被采信，优先于 USERPROFILE
        assert_eq!(
            resolve_home_windows(&env_of(&[
                ("HOME", "C:\\Users\\u"),
                ("USERPROFILE", "C:\\Users\\other"),
            ])),
            PathBuf::from("C:\\Users\\u")
        );
        // ④ 全候选缺失 → 回退盘根底座 "/"
        assert_eq!(
            resolve_home_windows(&env_of(&[])),
            PathBuf::from("/"),
            "全候选缺失应回退盘根"
        );
        // 补充: HOMEDRIVE+HOMEPATH 拼接采信、盘符相对（C:foo）拒绝
        assert_eq!(
            resolve_home_windows(&env_of(&[
                ("HOMEDRIVE", "C:"),
                ("HOMEPATH", "\\Users\\u"),
            ])),
            PathBuf::from("C:\\Users\\u")
        );
        assert_eq!(
            resolve_home_windows(&env_of(&[
                ("HOME", "C:foo"),
                ("USERPROFILE", "C:\\Users\\u"),
            ])),
            PathBuf::from("C:\\Users\\u"),
            "盘符相对路径不可作家目录"
        );
    }

    #[test]
    fn settings_session_dir_reads_and_falls_back() {
        let home = temp_dir("settings-home");
        let agent = home.join(".pi").join("agent");
        std::fs::create_dir_all(&agent).unwrap();

        // 文件缺失 → None
        assert_eq!(settings_session_dir(&home), None);

        // 合法 sessionDir
        std::fs::write(agent.join("settings.json"), r#"{"sessionDir":"/custom/sessions"}"#).unwrap();
        assert_eq!(
            settings_session_dir(&home),
            Some(PathBuf::from("/custom/sessions"))
        );

        // 坏 JSON → None
        std::fs::write(agent.join("settings.json"), "{bad json").unwrap();
        assert_eq!(settings_session_dir(&home), None);

        // sessionDir 非字符串 → None
        std::fs::write(agent.join("settings.json"), r#"{"sessionDir":123}"#).unwrap();
        assert_eq!(settings_session_dir(&home), None);

        // 空字符串 → None
        std::fs::write(agent.join("settings.json"), r#"{"sessionDir":"  "}"#).unwrap();
        assert_eq!(settings_session_dir(&home), None);

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn rel_time_buckets() {
        let now = SystemTime::now();
        assert_eq!(rel_time(None, now), "未知时间");
        assert_eq!(rel_time(Some(now), now), "刚刚");
        assert_eq!(
            rel_time(Some(now - std::time::Duration::from_secs(300)), now),
            "5 分钟前"
        );
        assert_eq!(
            rel_time(Some(now - std::time::Duration::from_secs(7200)), now),
            "2 小时前"
        );
        assert_eq!(
            rel_time(Some(now - std::time::Duration::from_secs(3 * 86400)), now),
            "3 天前"
        );
        // 未来时间 → 刚刚
        let future = now + std::time::Duration::from_secs(10);
        assert_eq!(rel_time(Some(future), now), "刚刚");
    }

    #[test]
    fn list_json_roundtrip() {
        let dir = temp_dir("json-rt");
        write_file(&dir, "a.jsonl", concat!(
            r#"{"type":"session","id":"a","timestamp":"t","cwd":"/w"}"#, "\n",
            r#"{"type":"session_info","name":"named"}"#, "\n"
        ));
        let data = sessions_json(list_sessions(&dir));
        let parsed = parse_sessions_json(&data);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name.as_deref(), Some("named"));
        assert!(parsed[0].path.to_string_lossy().ends_with("a.jsonl"));
        // 坏载荷 → 空
        assert!(parse_sessions_json(&serde_json::json!({})).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn safe_dir_name_matches_pi_formula() {
        // 复刻 pi: --${cwd 去首分隔符、/ \ : 换 -}--
        assert_eq!(
            safe_dir_name(Path::new("/Users/b.f.peng/LLMLearn/pi-shell-rs")),
            "--Users-b.f.peng-LLMLearn-pi-shell-rs--"
        );
        assert_eq!(safe_dir_name(Path::new("/tmp/a:b")), "--tmp-a-b--");
        assert_eq!(safe_dir_name(Path::new("/x/y")), "--x-y--");
    }

    #[test]
    fn project_dir_uses_cwd_subfolder_for_default_root() {
        // 默认根 → 当前 cwd 的安全名子目录（filter=false）
        let home = PathBuf::from("/tmp/proj-home");
        let (dir, filter) = {
            // 直接验证公式组合：default root + safe_dir_name
            let root = resolve_from(None, None, &home);
            assert_eq!(root, home.join(".pi").join("agent").join("sessions"));
            let cwd = std::env::current_dir().unwrap_or_default();
            (root.join(safe_dir_name(&cwd)), false)
        };
        assert!(!filter);
        assert!(dir.to_string_lossy().ends_with("--"), "{dir:?}");
        assert!(dir.to_string_lossy().contains("pi-shell-rs"), "当前项目子目录");

        // 自定义根 → 直接用根（不派生 cwd 子目录）
        let custom = resolve_from(None, Some(Path::new("/custom/sessions")), &home);
        assert_eq!(custom, PathBuf::from("/custom/sessions"));
    }

    #[test]
    fn delete_safety_checks() {
        let dir = temp_dir("del");
        let victim = write_file(&dir, "victim.jsonl", r#"{"type":"session","id":"v"}"#);
        // 非会话目录 → 拒绝（canonical 不在 dir 内——用临时目录外文件模拟）
        let outside = temp_dir("del-outside");
        let outside_file = write_file(&outside, "x.jsonl", "data");
        let err = delete_session_file(&outside_file, &dir, None).unwrap_err();
        assert!(err.contains("会话目录"), "{err}");
        // 活跃会话 → 拒绝
        let err = delete_session_file(&victim, &dir, Some(victim.to_str().unwrap())).unwrap_err();
        assert!(err.contains("活跃"), "{err}");
        assert!(victim.exists(), "拒绝后文件仍在");
        // 非 .jsonl → 拒绝
        let txt = write_file(&dir, "note.txt", "x");
        let err = delete_session_file(&txt, &dir, None).unwrap_err();
        assert!(err.contains(".jsonl"), "{err}");
        // 正常删除（无 trash 时走 unlink）
        delete_session_file(&victim, &dir, None).expect("删除成功");
        assert!(!victim.exists());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// 删除会话时联动清除伴生等待文件；非 .jsonl 目标仍被既有校验拒绝。
    #[test]
    fn delete_session_clears_companion_wait_file() {
        use crate::wait::{WaitMarker, WaitState, read_wait, wait_file_path, write_wait};

        let dir = temp_dir("del-wait");
        let victim = write_file(&dir, "victim.jsonl", r#"{"type":"session","id":"v"}"#);
        write_wait(&victim, &WaitState::waiting(&WaitMarker::new("w1"), "t", "c"))
            .expect("写等待状态");
        assert!(wait_file_path(&victim).exists(), "前置：等待文件存在");
        assert!(read_wait(&victim).is_some(), "前置：能读到等待");

        // 非 .jsonl 目标 → 既有校验仍拒绝，等待文件不受影响
        let txt = write_file(&dir, "note.txt", "x");
        let err = delete_session_file(&txt, &dir, None).unwrap_err();
        assert!(err.contains(".jsonl"), "{err}");
        assert!(txt.exists());

        delete_session_file(&victim, &dir, None).expect("删除成功");
        assert!(!victim.exists(), "会话已删");
        assert!(
            !wait_file_path(&victim).exists(),
            "伴生等待文件随之清除，不留孤儿"
        );
        assert_eq!(read_wait(&victim), None, "读不到即未处于等待");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
