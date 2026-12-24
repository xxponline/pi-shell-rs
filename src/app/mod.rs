//! Minimal ratatui TUI application (roadmap stage 2).
//!
//! Owns the terminal lifecycle, bridges keyboard and RPC events onto one
//! channel, reduces RPC events into a [`SessionState`], and renders a three-
//! region layout: header / scrollable chat / input editor.

pub(crate) mod attachment; // 图片附件模型与共享纯逻辑（add-image-attachments-and-preview）
pub mod autocomplete; // GPUI 前端复用补全纯函数（add-gpui-support D6：additive 导出）
mod ansi; // 最小 SGR 解析（setStatus 状态文本 ANSI -> Span，fix-extension-status-rendering）
mod chat;
pub(crate) mod clipboard;
pub mod commands; // GPUI 前端复用斜杠命令表与分发（同上）
pub mod editor; // GPUI 前端复用编辑缓冲 EditorBuffer（同上）
mod external_editor;
mod event;
pub(crate) mod image; // 图片块共享纯逻辑（add-image-placeholder-and-gpui-rendering）
mod markdown;
mod md_stream;
mod layout_cache;
mod render_probe; // 渲染分段计量（常驻基准归因 + PI_RENDER_PROBE 门控诊断）
pub(crate) mod overlay; // GPUI 浮层渲染只读访问（add-gpui-overlays D4：仅加法放宽）
pub mod scroll; // 宿主（GUI）引 ALT_WHEEL_MULTIPLIER — terminal-pointer-and-scroll-input D1
mod selection;
pub(crate) mod sessions; // GPUI 浮层渲染只读访问（rel_time；add-gpui-overlays D4）
mod settings_io;
pub(crate) mod tree; // GPUI 浮层渲染只读访问（TreeRow/FilterMode；add-gpui-overlays D4）
mod terminal;
pub mod embed;
pub mod host_api; // 宿主会话操作句柄（add-host-session-api D1：embed/GPUI 同源）
pub mod theme;
pub mod render_oracle; // 整帧取格观测口（render-oracle D7：draw 格子序列重建整帧）
pub mod virtual_terminal;
pub mod tools; // GPUI/跨模块经 crate::app::tools 直取（task3.3 穿参）
pub(crate) mod view; // GPUI 复用补全窗口常量等（add-gpui-overlays D4：仅加法）
mod wrap;

use std::io;
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use pi_shell_rs::rpc::{CommandSender, ResponsePolicy, RpcClient};
use pi_shell_rs::session::{Entry, Phase, SessionState};
use ratatui::style::Color;
use ratatui::text::Line;
use std::collections::{BTreeMap, HashMap, VecDeque};

use crate::app::editor::EditorBuffer;
use crate::wait::{WaitState, read_wait};
/// 核心事件回报通道载荷（GPUI 前端接 `handle_key` 回报，additive 导出）。
pub use crate::app::event::{AsyncKind, EventSink, UiEvent};
/// 中性 cell 布局行/段（wrap 抽核产物，GPUI 渲染面直绘用，additive 导出）。
pub use crate::app::wrap::{GridLine, GridSeg};
/// GPUI 条目渲染的偏好类型（additive 导出；chat 模块本身保持私有）。
#[cfg(feature = "gpui-support")]
pub(crate) use chat::{
    bash_entry_model, notice_model, skill_collapsed_text, skill_markdown, thinking_seqs,
    thinking_visible,
};
/// GPUI 工具卡中性模型与段类型（与 TUI 同源，additive 导出）。
#[cfg(feature = "gpui-support")]
pub(crate) use tools::{Seg, SegRole, tool_card_model_ctx};
use crate::app::overlay::{overlay_key, Overlay, OverlayOutcome};
pub(crate) use crate::app::terminal::{TerminalGuard, TerminalSinks};

/// 消息区滚动状态（design D1；view/wrap/App 共用）。
pub use crate::app::scroll::ChatScroll;
use crate::app::scroll::{prompt_jump_target, scrollbar_should_hide, ScrollbarDrag};
use crate::app::selection::{
    click_granularity, line_display_width, line_text, selection_exclusive_bounds,
    slice_line_cols, word_range_at, LastClick, SelectionGranularity, SelectionState,
};

/// 按键意图（`key_intent` 的纯映射产物，便于单测）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyIntent {
    /// 退出程序（ctrl+c / 空闲 esc/q）
    Quit,
    /// 切换 thinking 展开（ctrl+t）
    ToggleThinking,
    /// 切换工具输出展开（ctrl+o）
    ToggleTools,
    /// 发送 prompt（Enter）
    Submit,
    /// 发送 follow_up（alt+enter，流式中排队）
    SendFollowUp,
    /// 取回全部排队消息（alt+up → clear_queue）
    Dequeue,
    /// 打开模型选择器（ctrl+l）
    OpenModelSelect,
    /// 打开 thinking 级别选择器（alt+t）
    OpenThinkingSelect,
    /// 模型循环（ctrl+p 下一个 / shift+ctrl+p 上一个）
    CycleModelNext,
    CycleModelPrev,
    /// thinking 级别循环（shift+tab）
    CycleThinking,
    /// 退出或向后删（ctrl+d：空输入退出，非空删字符）
    ExitIfEmpty,
    /// 换行（shift+enter / ctrl+j）
    Newline,
    /// 强制路径补全（菜单未开时的 Tab；菜单开启时 Tab 为应用键不入此意图）
    ForcePath,
    /// 消息区整页滚动（PageUp=-1 上翻 / PageDown=+1 下翻；design D4）
    ScrollPage(i8),
    /// 消息区半页滚动（shift+PageUp=-1 / shift+PageDown=+1；页长一半、
    /// 至少 1 行；add-prompt-jump design D4）
    ScrollHalfPage(i8),
    /// 消息区提示跳转（ctrl+↑/↓ 或 ctrl+shift+↑/↓：-1 上一条 / +1 下一条
    /// 消息起点；add-prompt-jump design D4）
    JumpPrompt(i8),
    /// 消息区绝对顶（ctrl+home）
    ScrollTop,
    /// 消息区绝对底（ctrl+end，贴底恢复跟随）
    ScrollBottom,
    /// 中止生成（流式 esc）
    Abort,
    /// 外部编辑器（ctrl+g；经事件循环挂起/恢复）
    ExternalEditor,
    /// 复制最后回复（ctrl+x，复用 /copy 通路）
    CopyMessage,
    /// 粘贴剪贴板（ctrl+v，图片→路径 / 文本→插入）
    PasteClipboard,
    /// 普通编辑（可打印字符 / 退格）
    Edit,
    /// 忽略
    Ignore,
}

/// Tab 触发纯路径补全的开启结果（design D5）。
#[derive(Debug)]
enum PathOpen {
    /// 应开菜单（调用方写入 `completion`）。
    Menu(autocomplete::CompletionState),
    /// 恰 1 条候选已直接应用到编辑器（跳过开菜单）。
    Applied,
    /// 无路径 token / 零候选 → 无操作。
    None,
}

/// 预览输入（task3.2）：目标路径 + 有序 (old, new) 编辑对。
struct PreviewInput {
    path: String,
    edits: Vec<(String, String)>,
}

/// 从 edit 参数提取预览输入（pi `getRenderablePreviewInput` 同款门控：
/// `path`/`file_path` 二选一；`edits[]` 数组或 `oldText/newText` 单对）。
///
/// 输入: args — 工具参数 JSON；
/// 输出: Some(预览输入) / None（参数不齐或非字符串）
fn preview_input(args: &serde_json::Value) -> Option<PreviewInput> {
    let path = args
        .get("path")
        .or_else(|| args.get("file_path"))
        .and_then(|v| v.as_str())?
        .to_string();
    if let Some(edits) = args.get("edits").and_then(|v| v.as_array())
        && !edits.is_empty()
        && edits.iter().all(|e| {
            e.get("oldText").and_then(|v| v.as_str()).is_some()
                && e.get("newText").and_then(|v| v.as_str()).is_some()
        })
    {
        return Some(PreviewInput {
            path,
            edits: edits
                .iter()
                .map(|e| {
                    (
                        e["oldText"].as_str().unwrap_or_default().to_string(),
                        e["newText"].as_str().unwrap_or_default().to_string(),
                    )
                })
                .collect(),
        });
    }
    let old = args.get("oldText").and_then(|v| v.as_str())?;
    let new = args.get("newText").and_then(|v| v.as_str())?;
    Some(PreviewInput {
        path,
        edits: vec![(old.to_string(), new.to_string())],
    })
}

/// 计算 edit 执行前预览（task3.2；独立线程执行——design D5/D6）。
///
/// 功能: 读目标文件（相对路径拼 cwd；读失败/非 UTF8 → Err）→ 逐对应用
///       编辑（oldText 不包含 → Err 错误文案，spec「oldText 不匹配」；
///       包含 → replace）→ `line_diff_rows(改前, 改后)` 得行模型；
/// 输入: input — 预览输入（路径 + 编辑对）；
/// 输出: Ok(行模型) / Err(错误文案)——经 `UiEvent::EditPreview` 回填
fn compute_edit_preview(input: &PreviewInput) -> Result<Vec<tools::DiffRow>, String> {
    let path = {
        let p = std::path::Path::new(&input.path);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|e| format!("cwd unavailable: {e}"))?
                .join(p)
        }
    };
    let before =
        std::fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", input.path))?;
    let mut after = before.clone();
    for (old, new) in &input.edits {
        if !after.contains(old) {
            return Err(format!("oldText not found in {}", input.path));
        }
        after = after.replace(old, new);
    }
    Ok(tools::line_diff_rows(&before, &after))
}

/// Tab 触发的斜杠命令上下文判定（对照 pi `isInSlashCommandContext && 无空格`）。
///
/// 输入: text_before — 光标前的当前行文本
/// 输出: true = 行首（trim 后）`/` 起始且其后无空白（正在输入命令名，Tab 交由
///       斜杠补全）；false = 其余情形（可走纯路径补全）
fn is_slash_cmd_context(text_before: &str) -> bool {
    let trimmed = text_before.trim_start();
    // pi 仅查空格，此处放宽为任意空白（差异仅现于 `/x\ty` 类边缘输入）
    trimmed.starts_with('/') && !trimmed.contains(char::is_whitespace)
}

/// 应用顶层状态（输入缓冲、会话状态、瞬时提示、退出标志）。
pub struct App {
    pub(crate) state: SessionState,
    /// 消息区滚动状态（design D1；渲染端经 draw 回写，D2）。
    pub(crate) scroll: ChatScroll,
    /// 单卡工具展开覆盖表（toolCallId → 是否展开；Ctrl+O 全局切换时清空，
    /// design D1——≡ pi setToolsExpanded 遍历广播）。
    user_tool_expanded: HashMap<String, bool>,
    /// thinking 单块展开覆盖表（全局渲染序号 → 是否展开；Ctrl+T 全局切换时
    /// 清空，design D3——≡ pi setHideThinkingBlock 的 overrides.clear()）。
    thinking_overrides: HashMap<usize, bool>,
    /// skill 调用块单块展开覆盖表（全局消息序号 → 是否展开；Ctrl+O 全局
    /// 切换/会话重建时清空，覆盖优先于全局 `expand_tools`）。
    skill_overrides: HashMap<usize, bool>,
    /// 滚动条瞬态状态（add-message-scrollbar design D3）：visible 仅由滚动
    /// 活动点亮（内容超视口才亮）、activity=最近滚动移动、hovered=悬停
    /// （压制判隐）、drag=拖拽 scrub 中（4.2）。
    scrollbar_visible: bool,
    scrollbar_activity: Option<std::time::Instant>,
    scrollbar_hovered: bool,
    scrollbar_drag: Option<ScrollbarDrag>,
    /// 消息区上帧布局（滚动条列命中判定用，design D5；同 card_hits 模式）。
    chat_area: ratatui::layout::Rect,
    /// 进行中的鼠标选区（design D1；None=无。释放后保留显示，pi 同）。
    selection: Option<SelectionState>,
    /// 本次按下是否由背景起选（释放时才完成选区——pi pressActive 同义）。
    selection_press_active: bool,
    /// 连击记录（比选区寿命长——纯点击清选区后仍需计数，design D5）。
    selection_last_click: Option<LastClick>,
    /// 选区文档缓存（词/行粒度与提取共用；随选区清除，design D2）。
    selection_doc: Option<(Vec<Line<'static>>, usize)>,
    /// 可点击内容（工具卡/thinking）绝对屏行命中表（上一帧渲染反馈，
    /// design D1/D2；点击分发用）。
    card_hits: Vec<wrap::Hit>,
    /// 多行编辑器缓冲（行数组+光标+kill-ring+undo）。
    pub(crate) editor: EditorBuffer,
    /// 瞬时提示与颜色（error 红 / warning 黄 / info 默认色）。
    pub(crate) notice: Option<(String, Color)>,
    pub(crate) should_quit: bool,
    /// setStatus 的状态格（statusKey -> 文本；BTreeMap 迭代序 = key 字母序，
    /// 对齐 pi footer 的排序拼接；缺省 statusKey 落 "" 默认格）。
    status_texts: BTreeMap<String, String>,
    /// setWidget 的编辑器上方行（空 = 隐藏）。
    widget_lines: Vec<String>,
    /// 当前浮层。
    pub(crate) overlay: Option<Overlay>,
    /// 排队的扩展对话浮层（串行处理）。
    pending_overlays: VecDeque<Overlay>,
    /// 选择器异步数据序号（丢弃过期响应）。
    overlay_seq: u64,
    /// 上一次 ctrl+c 的时刻（双击退出判定）。
    last_ctrl_c: Option<std::time::Instant>,
    /// 上一次发出 `get_session_stats` 的时刻（流式节流判据，≥1s）。
    last_stats_fetch: Option<std::time::Instant>,
    /// 当前会话文件路径（get_state 刷新；选择器标记/删除校验用）。
    pub(crate) session_file: Option<String>,
    /// 会话工作目录锚点（`fix-resume-list-cwd-scope` D1/D4）：pi 实际运行的
    /// 目录（gpui `--cwd` / embed `EmbedConfig.cwd`，注入时已规范化）。
    /// `None` = 与 pi-shell 进程 cwd 相同（TUI 与默认启动）——列表作用域、
    /// 目录派生与删除/导入校验回退进程 cwd，行为与引入本槽前一致。
    session_cwd: Option<std::path::PathBuf>,
    /// 工具桥的会话文件共享句柄（仅有桥形态注册；`session_file` 变化时同步，
    /// 供桥写伴生等待文件定位——`add-session-wait` design D2）。
    session_handle: Option<std::sync::Arc<std::sync::RwLock<Option<std::path::PathBuf>>>>,
    /// 稳定会话路径槽（design D2：控制面的读取点，**身份永不更换**）。
    ///
    /// 与 `session_handle` 的分工：桥句柄晚到时只换 `session_handle`，本槽保持
    /// 同一 `Arc`——`HostApi` 持有它即可永远读到当前路径，`register_session_handle`
    /// 因此无需重建控制面（反向补焊消失）。`sync_session_handle` 每次双写两者。
    path_slot: std::sync::Arc<std::sync::RwLock<Option<std::path::PathBuf>>>,
    /// 当前会话的等待状态（伴生文件的缓存视图，与 `Phase` 正交——design D7）。
    ///
    /// 只在四个确定点重读（design D3）：探活/切会话、`tool_execution_end`、
    /// 交付完成。终端 TUI 无桥时靠它实现只读禁入（design D6）。
    pub(crate) wait: Option<WaitState>,
    /// 项目信任状态槽（change `trust-visibility-and-approve` D4/D6）：
    /// `None` = 未知（未收到报告 / 切会话空窗）、`Some(false)` = 未信任、
    /// `Some(true)` = 已信任。**唯一写入点是本 App**（信任报告扩展的
    /// `setStatus` 与切会话清空），`HostApi` 持同一 `Arc` 纯读。
    trust_slot: std::sync::Arc<std::sync::RwLock<Option<bool>>>,
    /// 宿主非交互接管标志（`add-host-session-api` D4）：为真时输入闸门生效，
    /// 白名单与等待期间逐字一致；仅由宿主显式 lock/unlock 翻转，无自动解除。
    input_locked: bool,
    /// 压缩期本地排队的提交（带附件，见 [`QueuedMessage`]）。
    compact_queue: Vec<attachment::QueuedMessage>,
    /// 输入侧图片附件表（顺序 = 附件条顺序；提交/清空时清空）。
    pub(crate) attachments: Vec<attachment::Attachment>,
    /// 附件标识游标（全局自增，删除后不复用）。
    attachment_seq: u64,
    /// 附件数量上限（默认 4；嵌入方可覆盖，统一经 clamp_attachments_max 夹取；
    /// 下调不裁剪已有附件，仅阻止新增）。
    attachments_max: usize,
    /// 附件条 `✕` 命中表（上一帧渲染回写，同 card_hits 模式）。
    pub(crate) attachment_hits: Vec<attachment::AttachmentHit>,
    /// 附件条上帧布局（无附件时为 0 尺寸；条目本体点击消费判定用）。
    pub(crate) attachment_area: ratatui::layout::Rect,
    /// 斜杠补全菜单状态（spec：斜杠命令候选触发与过滤）。
    pub(crate) completion: autocomplete::CompletionState,
    /// /model 参数补全的可用模型缓存（`provider/id`；惰性拉取一次）。
    models_cache: Vec<String>,
    /// /thinking 参数补全的可用级别缓存（惰性拉取一次）。
    levels_cache: Vec<String>,
    /// 模型/级别缓存是否已请求（防重复拉取）。
    models_requested: bool,
    levels_requested: bool,
    /// 设置文件路径覆盖（测试注入；None = 默认 ~/.pi/agent/settings.json）。
    settings_path: Option<std::path::PathBuf>,
    /// 上一次"空闲且空输入"的 Esc 时刻（双击窗口判定，500ms）。
    last_escape: Option<std::time::Instant>,
    /// 动态斜杠命令缓存（扩展/模板/skill，来自 get_commands；启动与 /reload 刷新）。
    dynamic_commands: Vec<crate::app::autocomplete::DynamicCommand>,
    /// skill 命令开关（settings.json `enableSkillCommands`，随缓存拉取刷新）。
    skill_commands_enabled: bool,
    /// thinking 是否展开（ctrl+t 切换，默认折叠）。
    show_thinking: bool,
    /// 工具输出是否展开（ctrl+o 切换，默认折叠）。
    expand_tools: bool,
    /// 诊断日志句柄；环境变量 `PI_RUST_TUI_LOG=<path>` 开启时逐条记录
    /// 收到的 UiEvent，用于排查“回复不显示”类问题；None 表示未开启。
    debug_log: Option<std::fs::File>,
    /// 终端副作用出口（标题/剪贴板）；None=standalone 走真实终端，
    /// 嵌入模式由宿主注入回调（design D4）。
    sinks: TerminalSinks,
    /// 条目级布局缓存（design D1/D2/D7）：渲染与选区文档共用，增量重排。
    layout_cache: crate::app::layout_cache::LayoutCache,
    /// edit 执行前预览（task3.1；toolId → 预览态；load_messages 整体重建时
    /// 清空）。`pub(crate)`：gpui 测试注入与跨模块读取（产线经 `preview_ctx`）。
    pub(crate) edit_previews: HashMap<String, EditPreviewState>,
    /// 预览变更序号（task3.3：入 LayoutKey，变迁即整键重建）。
    pub(crate) edit_preview_rev: u64,
    /// 注入配色（宿主配色注入 design D5）：默认 = 深底现值；embed 经
    /// `EmbedConfig.theme` 启动注入、`UiEvent::Theme` 运行时切换；
    /// standalone 恒为默认（R8 不动默认外观）。
    theme: crate::app::theme::TuiTheme,
    /// 渲染表面（GPUI 初始化时标记；决定 /settings 是否含 Theme 行）。
    surface: SurfaceKind,
}

/// 渲染表面标记（共享层只认标记、不认 GPUI 类型；`/settings` 行集判据）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SurfaceKind {
    /// 终端 TUI（默认：无 Theme 行，行为与既往逐字节一致）。
    #[default]
    Tui,
    /// GPUI 独立窗口（含 Theme 行；循环经 `UiEvent::ThemeCycle` 回流）。
    Gpui,
}

/// edit 执行前预览态（align-edit-diff-rendering design D5；App 侧状态，
/// 不进 session 层——session 不依赖终端与文件 IO）。
#[derive(Debug, Clone, PartialEq)]
pub enum EditPreviewState {
    /// 已触发、计算中（卡体维持 args 级 diff）。
    Pending,
    /// 预览就绪：行模型（-/+ 行 + 上下文，与结果 diff 同渲染器）。
    Ready(Vec<tools::DiffRow>),
    /// 预览错误（文件缺失 / oldText 不匹配）：错误文案。
    Error(String),
}

/// 预览渲染上下文（task3.3：穿布局链的 `(map, rev)` 打包——rev 进
/// `LayoutKey`，预览变迁即整键重建，免逐条目指纹失配）。
pub struct PreviewCtx<'a> {
    /// toolId → 预览态。
    pub map: &'a HashMap<String, EditPreviewState>,
    /// 变更序号（每次预览变迁 +1）。
    pub rev: u64,
}

/// 默认构造：等价 [`App::new`]。
///
/// 输入: 无；输出: 与 `App::new()` 相同的空闲态 App
impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

/// 压缩期本地排队提示的文案前缀（写入与清除共用同一常量，防文案漂移）。
const COMPACT_QUEUE_NOTICE_PREFIX: &str = "压缩进行中，已排队";

impl App {
    /// 创建应用状态。
    ///
    /// 输入: 无
    /// 输出: 空闲态 App；若设置 PI_RUST_TUI_LOG 则同时创建/截断该日志文件
    pub fn new() -> Self {
        let debug_log = std::env::var("PI_RUST_TUI_LOG")
            .ok()
            .and_then(|path| std::fs::File::create(path).ok());
        Self {
            state: SessionState::new(),
            scroll: ChatScroll::default(),
            user_tool_expanded: HashMap::new(),
            thinking_overrides: HashMap::new(),
            skill_overrides: HashMap::new(),
            scrollbar_visible: false,
            scrollbar_activity: None,
            scrollbar_hovered: false,
            scrollbar_drag: None,
            chat_area: ratatui::layout::Rect::default(),
            selection: None,
            selection_press_active: false,
            selection_last_click: None,
            selection_doc: None,
            card_hits: Vec::new(),
            editor: EditorBuffer::new(),
            notice: None,
            should_quit: false,
            status_texts: BTreeMap::new(),
            widget_lines: Vec::new(),
            overlay: None,
            pending_overlays: VecDeque::new(),
            overlay_seq: 0,
            last_ctrl_c: None,
            last_stats_fetch: None,
            session_file: None,
            session_handle: None,
            path_slot: std::sync::Arc::new(std::sync::RwLock::new(None)),
            wait: None,
            trust_slot: std::sync::Arc::new(std::sync::RwLock::new(None)),
            input_locked: false,
            compact_queue: Vec::new(),
            attachments: Vec::new(),
            attachment_seq: 0,
            attachments_max: attachment::DEFAULT_ATTACHMENTS_MAX,
            attachment_hits: Vec::new(),
            attachment_area: ratatui::layout::Rect::default(),
            completion: autocomplete::CompletionState::default(),
            models_cache: Vec::new(),
            levels_cache: Vec::new(),
            models_requested: false,
            levels_requested: false,
            settings_path: None,
            session_cwd: None,
            last_escape: None,
            dynamic_commands: Vec::new(),
            skill_commands_enabled: true,
            show_thinking: false,
            expand_tools: false,
            debug_log,
            sinks: TerminalSinks::default(),
            layout_cache: Default::default(),
            theme: crate::app::theme::TuiTheme::default(),
            surface: SurfaceKind::Tui,
            edit_previews: HashMap::new(),
            edit_preview_rev: 0,
        }
    }

    /// 注册工具桥的会话文件共享句柄（仅在有工具桥的形态调用一次）。
    ///
    /// 输入: handle — 桥侧的 `Arc<RwLock<Option<PathBuf>>>`
    /// 输出: 无返回；副作用为立即把已落地的 `session_file` 同步进去
    pub fn set_session_handle(
        &mut self,
        handle: std::sync::Arc<std::sync::RwLock<Option<std::path::PathBuf>>>,
    ) {
        self.session_handle = Some(handle);
        self.sync_session_handle();
    }

    /// 取已注册的工具桥句柄（仅有桥形态；无桥为 `None`）。
    ///
    /// 功能: 暴露桥的会话路径共享句柄（供诊断/桥侧对账）；
    /// 输入: 无
    /// 输出: `Some(桥句柄)` = 已注册；`None` = 无桥形态。
    ///       **读当前会话路径请用 [`Self::path_slot`]**
    pub fn session_handle(
        &self,
    ) -> Option<std::sync::Arc<std::sync::RwLock<Option<std::path::PathBuf>>>> {
        self.session_handle.clone()
    }

    /// 注入会话工作目录锚点（`fix-resume-list-cwd-scope` D1/D3）。
    ///
    /// 功能: 记录 pi 实际运行的工作目录（gpui `--cwd` / embed
    ///       `EmbedConfig.cwd`），供会话列表作用域、删除/导入目录校验与
    ///       宿主 `list_session` 同源取值；注入前统一规范化（相对路径
    ///       绝对化 + 剥 Windows verbatim 前缀），使派生的 `--<cwd>--`
    ///       子目录与 pi 写入的一致；**不改进程 cwd**（embed 运行在宿主
    ///       进程里，改进程 cwd 越权）；
    /// 输入: cwd — 会话工作目录；`None` = 回退进程 cwd
    /// 输出: 无返回值；副作用为改写本槽
    pub fn set_session_cwd(&mut self, cwd: Option<std::path::PathBuf>) {
        self.session_cwd = cwd.map(|p| crate::app::sessions::normalize_cwd(&p));
    }

    /// 取会话工作目录锚点（D4 回退链的读取点）。
    ///
    /// 功能: 暴露注入的锚点——消费方据此选择 `_at(cwd)` 变体；
    /// 输入: 无
    /// 输出: `Some(目录)` = 已注入（已规范化）；`None` = 未注入，
    ///       调用方回退 pi-shell 进程 cwd（TUI 与默认启动）
    pub fn session_cwd(&self) -> Option<&std::path::Path> {
        self.session_cwd.as_deref()
    }

    /// 取补全等同源消费者的**生效工作目录**（`fix-completion-cwd-scope` D1
    /// 统一读取点）。
    ///
    /// 功能: 会话工作目录锚点优先、未注入回退 pi-shell 进程 cwd——`@` 文件
    ///       补全与 Tab 路径补全的基准目录只在此处收敛回退链，避免多处各写
    ///       一份回退逻辑漂移；
    /// 输入: 无（读 `session_cwd` 槽与进程 cwd）；
    /// 输出: 已注入时返回规范化锚点（绝对路径）；未注入时返回进程 cwd；
    ///       进程 cwd 读取失败时回退空路径（消费方按空路径列目录，不 panic）
    pub fn effective_cwd(&self) -> std::path::PathBuf {
        self.session_cwd()
            .map(std::path::Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default()
    }

    /// 取稳定会话路径槽（宿主会话操作句柄的原料之一）。
    ///
    /// 功能: 暴露控制面读取点——与桥句柄、`session_file` 同一份路径真相，
    ///       且**身份永不更换**（桥句柄晚到也不影响已持有者）；
    /// 输入: 无
    /// 输出: 稳定槽句柄（恒 `Some` 包装的槽本身；无会话时槽内为 `None`）
    pub fn path_slot(
        &self,
    ) -> std::sync::Arc<std::sync::RwLock<Option<std::path::PathBuf>>> {
        self.path_slot.clone()
    }

    /// 未信任状态格的显示文案（change `trust-visibility-and-approve` D3）。
    ///
    /// 扩展只写机器记号（`untrusted`），展示文案由壳侧决定；指向本仓已有的
    /// `/trust` 命令，对齐 pi 聊天区提示里的「Use /trust to save a trust decision」。
    pub(crate) const TRUST_UNTRUSTED_LABEL: &'static str = "project untrusted (/trust)";

    /// 信任状态共享槽（控制面读点，身份永不更换，与 `path_slot` 同模式）。
    ///
    /// 功能: 把 App 内的信任三态槽交给 `HostApi` / `EmbeddedApp` 读取；
    /// 输入: 无；
    /// 输出: `Arc<RwLock<Option<bool>>>` 的克隆（`None`/`Some(false)`/`Some(true)`
    ///       分别为未知/未信任/已信任）；本方法不改状态
    pub fn trust_slot(&self) -> std::sync::Arc<std::sync::RwLock<Option<bool>>> {
        self.trust_slot.clone()
    }

    /// 写入信任三态（全仓唯一写入点）。
    ///
    /// 功能: 把信任报告结果写进共享槽并按三态口径维护状态格——未信任时写入
    ///       显示文案，信任与未知都清掉该格（spec: 未信任才显示）；
    /// 输入: `state` — `Some(false)` 未信任 / `Some(true)` 已信任 / `None` 未知；
    /// 输出: 无返回值；副作用为写共享槽与 `status_texts`。锁中毒时取中毒值继续写（不 panic）
    fn set_trust_state(&mut self, state: Option<bool>) {
        {
            let mut guard = self.trust_slot.write().unwrap_or_else(|e| e.into_inner());
            *guard = state;
        }
        if state == Some(false) {
            self.status_texts.insert(
                pi_shell_rs::rpc::TRUST_STATUS_KEY.to_string(),
                Self::TRUST_UNTRUSTED_LABEL.to_string(),
            );
        } else {
            self.status_texts
                .remove(pi_shell_rs::rpc::TRUST_STATUS_KEY);
        }
    }

    /// 把当前 `session_file` 同步进稳定路径槽与已注册的桥句柄（双写）。
    ///
    /// 输入: 无（读 self.session_file / path_slot / session_handle）；
    /// 输出: 无返回；稳定槽恒写（控制面读点），桥句柄未注册时只写槽；
    ///       锁中毒时取中毒值继续写（不 panic）
    fn sync_session_handle(&self) {
        let path = self
            .session_file
            .as_ref()
            .map(std::path::PathBuf::from);
        {
            let mut guard = self.path_slot.write().unwrap_or_else(|e| e.into_inner());
            *guard = path.clone();
        }
        if let Some(handle) = &self.session_handle {
            let mut guard = handle.write().unwrap_or_else(|e| e.into_inner());
            *guard = path;
        }
    }

    /// 从 `get_state` 结果落地会话路径并同步桥句柄（探活与 StateApplied 同源）。
    ///
    /// 输入: data — `get_state` 响应对象（取 `sessionFile` 字段，可缺省）
    /// 输出: 无返回；副作用为 `session_file` 更新与桥句柄同步
    pub(crate) fn note_session_file(&mut self, data: &serde_json::Value) {
        let next = data
            .get("sessionFile")
            .and_then(|f| f.as_str())
            .map(String::from);
        // 会话身份换了（切会话/新建/分叉）：先回「未知」，不串上一个会话的
        // 信任结论（change `trust-visibility-and-approve` D5）；新报告由 pi 的
        // `session_start` 重新送达。同会话的 get_state 刷新不动它。
        if next != self.session_file {
            self.set_trust_state(None);
        }
        self.session_file = next;
        self.sync_session_handle();
        // 确定点①③：探活落地与会话切换都经此，一并重读等待状态。
        self.refresh_wait();
    }

    /// 重读伴生等待文件，刷新 `wait`（design D3 的公共实现）。
    ///
    /// 输入: 无（读 self.session_file，写 self.wait）；输出: 无返回；
    ///       无会话路径或文件缺失/损坏 → `wait` 置 None；不引入线程或通道
    pub(crate) fn refresh_wait(&mut self) {
        let next = self
            .session_file
            .as_deref()
            .and_then(|p| read_wait(std::path::Path::new(p)));
        if next.is_some() && self.wait.is_none() {
            self.on_wait_set();
        }
        self.wait = next;
    }

    /// 等待置位时的界面副作用（design D5：否则浮层/补全先吃掉按键，
    /// 等待闸门永远够不着，用户卡死）。
    ///
    /// 输入: 无（写 overlay / pending_overlays / completion）；输出: 无返回；
    ///       关闭当前与排队中的浮层、关补全菜单。输入框的失焦表现归渲染层
    ///       （gpui 输入区禁用态，task5.2）——App 层无焦点概念
    fn on_wait_set(&mut self) {
        self.overlay = None;
        self.pending_overlays.clear();
        self.completion.close();
    }

    /// 设置宿主非交互接管标志（`add-host-session-api` D4）。
    ///
    /// 功能: 翻转输入闸门标志，白名单与等待期间逐字一致；
    /// 输入: on — true = 接管（锁输入），false = 解除；无自动解除条件
    /// 输出: 无返回值；副作用为标志变更（闸门在 `handle_key` 取用，
    ///       渲染端下一帧刷新黄条与输入区占位）
    pub fn set_input_locked(&mut self, on: bool) {
        self.input_locked = on;
    }

    /// 读取宿主非交互接管标志。
    ///
    /// 功能: 供渲染层与调试视图读取当前接管态；
    /// 输入: 无
    /// 输出: true = 接管中，false = 未接管
    pub fn input_locked(&self) -> bool {
        self.input_locked
    }

    /// 交付反馈：校验等待 → 写交付意向 → 注入 `[反馈 <id>] 正文` → 清账。
    ///
    /// 功能: 解析会话路径后交 [`crate::wait::deliver`]（磁盘与 RPC 核心，
    ///       与宿主控制面共用同一份实现）；交付完成后重读等待状态；
    /// 输入: wait_id — 期望交付的等待标识（与当前不符即拒绝）；body — 业务
    ///       反馈正文（原样保留在前缀之后）；commander — 命令句柄
    /// 输出: `Ok(`[`DeliverOutcome`]`)`；校验失败/注入失败返回 `Err` 且**不注入**；
    ///       注入失败保持交付意向不清账（重启按 transcript 幂等补齐，design D4）；
    ///       副作用为写/清伴生文件与刷新 `self.wait`
    pub fn deliver(
        &mut self,
        wait_id: &str,
        body: &str,
        commander: &CommandSender,
    ) -> Result<crate::wait::DeliverOutcome, String> {
        let path = self
            .session_file
            .clone()
            .ok_or_else(|| "当前没有会话，无法交付".to_string())?;
        let out = crate::wait::deliver(std::path::Path::new(&path), wait_id, body, commander)?;
        // 确定点④：交付完成后重读，输入随即解禁。
        self.refresh_wait();
        Ok(out)
    }

    /// 启动补齐中断的交付（write-ahead 幂等恢复，design D4）。
    ///
    /// 功能: 解析会话路径后交 [`crate::wait::recover_pending`]（磁盘与 RPC
    ///       核心）；处理完成后重读等待状态；
    /// 输入: commander — 命令句柄（仅在需要重注时用到）
    /// 输出: `Ok(None)` = 无待处理或已注入过（清账完成）；`Ok(Some(outcome))` =
    ///       本次重注的结果；`Err` = 重注失败（交付意向保留，下次启动再补）。
    ///       副作用为清账/重注与刷新 `self.wait`；不改变 `waiting` 状态
    pub fn recover_pending_delivery(
        &mut self,
        commander: &CommandSender,
    ) -> Result<Option<crate::wait::DeliverOutcome>, String> {
        let Some(path) = self.session_file.clone() else {
            return Ok(None);
        };
        let out = crate::wait::recover_pending(std::path::Path::new(&path), commander)?;
        self.refresh_wait();
        Ok(out)
    }

    /// 取预览渲染上下文（task3.3；gpui 模块跨隐私访问用——TUI 产线在
    /// 同模块内联字段借用，不经此方法）。
    ///
    /// 输入: 无（读 self.edit_previews/rev）；
    /// 输出: 当前预览上下文（map 引用 + 变更序号）
    #[cfg(feature = "gpui-support")]
    pub(crate) fn preview_ctx(&self) -> PreviewCtx<'_> {
        PreviewCtx {
            map: &self.edit_previews,
            rev: self.edit_preview_rev,
        }
    }

    /// 覆盖设置文件路径（仅测试缝：GPUI e2e 注入临时文件做字节比对；
    /// 生产不调用——默认走 `settings_path()` 解析的全局 settings.json）。
    ///
    /// 输入: path — 新的设置文件路径；
    /// 输出: 无返回；副作用为 `settings_path` 覆盖生效
    #[cfg(test)]
    // 仅 GPUI 测试缝消费；列 A 无调用方，allow 去掉 lib-test 死码告警。
    #[allow(dead_code)]
    pub(crate) fn override_settings_path(&mut self, path: std::path::PathBuf) {
        self.settings_path = Some(path);
    }

    /// 标记渲染表面（GPUI 组件初始化时调用；additive，TUI 默认不变）。
    ///
    /// 输入: surface — 表面种类；
    /// 输出: 无返回；副作用为 `App.surface` 更新（影响 `/settings` 行集）
    pub fn set_surface(&mut self, surface: SurfaceKind) {
        self.surface = surface;
    }

    /// 向诊断日志追加一行 `kind detail`；未开启或写失败时静默忽略。
    ///
    /// 输入: kind — 事件类别（如 rpc/key/send）；detail — 详情文本（超 1500 字符截断）
    /// 输出: 无返回值；副作用为向日志文件追加一行并 flush
    fn log_event(&mut self, kind: &str, detail: &str) {
        if let Some(f) = self.debug_log.as_mut() {
            use std::io::Write;
            let detail: String = detail.chars().take(1500).collect();
            let _ = writeln!(f, "{kind} {detail}");
            let _ = f.flush();
        }
    }

    /// 注入嵌入模式的终端副作用出口（标题/剪贴板）；standalone 不调用，
    /// 缺省走真实终端。
    pub fn set_terminal_sinks(&mut self, sinks: TerminalSinks) {
        self.sinks = sinks;
    }

    /// 应用注入配色（宿主配色注入 design D5；embed 启动注入与
    /// `UiEvent::Theme` arm 共用）。
    ///
    /// 输入: theme — 完整配色值（语法主题名无效时渲染层回退默认，
    ///       不 panic——`theme_by_name` 兑底）
    /// 输出: 无返回值；副作用为存储新值 + 清渲染双缓存（MD/HL 均烧入
    ///       主题色，同线程清空后下次渲染按新值重建）
    pub fn set_theme(&mut self, theme: crate::app::theme::TuiTheme) {
        self.theme = theme;
        crate::app::markdown::clear_render_caches();
    }

    /// 窗口标题出口：sink 注入优先，standalone 落回真实终端 SetTitle。
    pub(crate) fn emit_title(&self, title: String) {
        if let Some(f) = &self.sinks.set_title {
            f(title);
        } else {
            let _ = crossterm::execute!(
                std::io::stdout(),
                crossterm::terminal::SetTitle(title)
            );
        }
    }

    /// 剪贴板出口：sink 注入优先，standalone 落回 OSC52 写 stdout。
    pub(crate) fn emit_clipboard(&self, text: &str) {
        if let Some(f) = &self.sinks.copy_text {
            f(text.to_string());
        } else {
            use std::io::Write as _;
            let seq = Self::osc52_sequence(text);
            let mut stdout = std::io::stdout();
            let _ = stdout.write_all(seq.as_bytes());
            let _ = stdout.flush();
        }
    }

    /// Run the full TUI against a spawned pi RPC client.
    pub fn run(mut self) -> io::Result<()> {
        let binary = pi_shell_rs::rpc::resolve_binary();
        let mut guard = TerminalGuard::enter().map_err(|e| {
            io::Error::other(format!(
                "无法进入终端 raw/alt-screen 模式（是否在真实交互终端中运行？）: {e}"
            ))
        })?;

        // standalone 模式不装配工具桥（tool-bridge）：注入只属 embed/gpui 路径，
        // 由上游经 `EmbedConfig.tools` 提供清单与 executor（design D1）。
        // 但信任报告扩展是**无条件**注入的（change `trust-visibility-and-approve`
        // design D8）：三种运行形态都要能显示未信任提示，写文件失败时降级为「未知态」。
        let trust_args = match pi_shell_rs::rpc::trust::launch_args() {
            Ok(args) => args,
            Err(e) => {
                eprintln!("信任报告扩展注入失败（本次不显示未信任提示）: {e}");
                Vec::new()
            }
        };
        let mut client = match RpcClient::spawn(&binary, &trust_args) {
            Ok(c) => c,
            Err(e) => Self::fail_early(
                &mut guard,
                &format!("无法启动 pi ({binary}): {e}"),
                "请确认已安装 pi，并用原生 pi 完成登录（~/.pi/agent/auth.json）。",
            ),
        };

        match client.send_command(
            serde_json::json!({"type": "get_state"}),
            Duration::from_secs(15),
            ResponsePolicy::RequireSuccess,
        ) {
            // 探活成功：应用 model/sessionName/thinkingLevel 并记住会话路径。
            Ok(data) => {
                self.state.apply_get_state(&data);
                self.note_session_file(&data);
                // 启动补齐中断的交付（write-ahead 幂等恢复，design D4）。
                if let Err(e) = self.recover_pending_delivery(&client.command_sender()) {
                    self.notice = Some((format!("反馈补发失败: {e}"), Color::Yellow));
                }
            }
            Err(e) => Self::fail_early(
                &mut guard,
                &format!("pi 探活失败 (get_state): {e}"),
                "请先用原生 pi 完成登录后再启动本 TUI。",
            ),
        }

        let sources = event::spawn_event_sources(&mut client, false);
        // 启动静默拉取动态斜杠命令（design D1：失败不打扰）
        {
            let settings_path = self.settings_path();
            Self::fetch_commands_quiet(&client.command_sender(), &sources.report, settings_path);
        }
        // 状态行累计 totals / 上下文档首拉（spec「启动握手后」边沿）。
        self.request_stats_snapshot(&client.command_sender(), &sources.report, true);
        let mut terminal = guard.take_terminal();

        let commander = client.command_sender();
        let result = self.event_loop(&mut terminal, &sources.events, &commander, &sources.report);

        drop(terminal);
        guard.finish();
        result
    }

    fn event_loop<B: ratatui::backend::Backend>(
        &mut self,
        terminal: &mut ratatui::Terminal<B>,
        ui_rx: &Receiver<UiEvent>,
        commander: &CommandSender,
        report_tx: &Sender<UiEvent>,
    ) -> io::Result<()>
    where
        io::Error: From<B::Error>,
    {
        self.draw(terminal)?;
        // design D3：运行中工具的计时刷新（Elapsed 走字）——Timeout 分支按
        // 1s 粒度条件重绘；正常事件重绘不重置该窗口（多画一帧无害）。
        let mut last_tick_draw = std::time::Instant::now();
        // batch/draw 节奏诊断（[draw-probe]，`PI_RENDER_PROBE` 门控）。
        let mut last_draw_at = std::time::Instant::now();

        while !self.should_quit {
            // design D4：首个事件阻塞等待，随后 drain 积压逐个处理，整批只
            // 重绘一次（FIFO 不丢事件；合并高频 tool_execution_update 的重绘）。
            let mut batch = vec![ui_rx.recv_timeout(Duration::from_millis(200))];
            if batch[0].is_ok() {
                loop {
                    match ui_rx.try_recv() {
                        Ok(ev) => batch.push(Ok(ev)),
                        Err(mpsc::TryRecvError::Empty) => break,
                        Err(mpsc::TryRecvError::Disconnected) => {
                            batch.push(Err(mpsc::RecvTimeoutError::Disconnected));
                            break;
                        }
                    }
                }
            }
            // 本批组成诊断（门控）：input=输入类(Key/Wheel/Click/Pointer)、
            // rpc=流式 UiEvent::Rpc。
            let (probe_len, probe_input, probe_rpc) = if render_probe::enabled() {
                let input = batch
                    .iter()
                    .filter(|e| {
                        matches!(
                            e,
                            Ok(UiEvent::Key(_))
                                | Ok(UiEvent::Wheel(_))
                                | Ok(UiEvent::Click { .. })
                                | Ok(UiEvent::PointerMove { .. })
                                | Ok(UiEvent::PointerDrag { .. })
                                | Ok(UiEvent::PointerUp)
                        )
                    })
                    .count();
                let rpc = batch.iter().filter(|e| matches!(e, Ok(UiEvent::Rpc(_)))).count();
                (batch.len(), input, rpc)
            } else {
                (0, 0, 0)
            };
            // H5 修复（change 2026-11-20-streaming-input-echo-latency）：输入类
            // 事件优先 —— 稳定前置到 batch 头部（同组相对序不变），先处理 +
            // 先 draw，回显不等流式大 batch（原 D4「整批只 draw 一次」会把输入
            // 回显绑进大流式帧、跟着整批 draw，输入延迟 = 等下一次大 draw）。
            let is_input = |ev: &Result<UiEvent, mpsc::RecvTimeoutError>| {
                matches!(
                    ev,
                    Ok(UiEvent::Key(_))
                        | Ok(UiEvent::Wheel(_))
                        | Ok(UiEvent::Click { .. })
                        | Ok(UiEvent::PointerMove { .. })
                        | Ok(UiEvent::PointerDrag { .. })
                        | Ok(UiEvent::PointerUp)
                )
            };
            // 屏障（`add-host-session-api`）：首个 `SetInputLocked` **之后**
            // 到达的输入类事件不得越过锁前置——否则同批次内晚于锁的按键会
            // 先于锁生效，`lock_input()` 后立即注入的输入会穿透闸门。输入
            // 前置只对锁之前已到达的事件生效，FIFO 语义不变。
            let barrier = batch
                .iter()
                .position(|e| matches!(e, Ok(UiEvent::SetInputLocked { .. })));
            if let Some(b) = barrier {
                let mut hoisted = Vec::new();
                let mut rest = Vec::new();
                for (i, ev) in batch.into_iter().enumerate() {
                    if i < b && is_input(&ev) {
                        hoisted.push(ev);
                    } else {
                        rest.push(ev);
                    }
                }
                hoisted.extend(rest);
                batch = hoisted;
            } else {
                batch.sort_by_key(|e| if is_input(e) { 0 } else { 1 });
            }
            let mut need_draw = false;
            for ev in batch {
                let input_ev = is_input(&ev);
                match ev {
                    Ok(UiEvent::Key(key)) => {
                        self.log_event("key", &format!("{key:?}"));
                        self.handle_key(key, commander, report_tx);
                        need_draw = true;
                    }
                    Ok(UiEvent::Wheel(lines)) => {
                        self.log_event("key", &format!("wheel {lines:+}"));
                        if self.handle_wheel(lines) {
                            need_draw = true;
                        }
                    }
                    Ok(UiEvent::Click { x, y }) => {
                        self.log_event("key", &format!("click at {x},{y}"));
                        if self.handle_pointer_down(x, y) {
                            need_draw = true;
                        }
                    }
                    Ok(UiEvent::PointerMove { x, y }) => {
                        if self.handle_pointer_move(x, y) {
                            need_draw = true;
                        }
                    }
                    Ok(UiEvent::PointerDrag { x, y }) => {
                        if self.handle_pointer_drag(x, y) {
                            need_draw = true;
                        }
                    }
                    Ok(UiEvent::PointerUp) => {
                        if self.handle_pointer_up() {
                            need_draw = true;
                        }
                    }
                    Ok(UiEvent::Rpc(raw)) => {
                        self.log_event("rpc", &raw.to_string());
                        // 与 GPUI 同一入口（扩展 UI 分发 / 归约 / compaction 补发 /
                        // 预览钩子 / stats 边沿）——单点语义，不复制。
                        self.apply_core_event(&raw, commander, report_tx);
                        need_draw = true;
                    }
                    Ok(UiEvent::AsyncData { kind, seq, data }) => {
                        self.log_event("async", &format!("{kind:?} seq={seq}"));
                        self.handle_async_data_with_edges(kind, seq, &data, commander, report_tx);
                        need_draw = true;
                    }
                    Ok(UiEvent::ParseError(raw)) => {
                        self.log_event("parse_error", &raw);
                        self.notice = Some((format!("[parse_error] {raw}"), Color::Red));
                        need_draw = true;
                    }
                    Ok(UiEvent::Closed) => {
                        self.log_event("closed", "stdout closed");
                        self.notice = Some(("pi 连接已关闭".to_string(), Color::Red));
                        self.should_quit = true;
                    }
                    Ok(UiEvent::SendFailed { err, kind }) => {
                        self.handle_send_failed(&err, kind);
                        need_draw = true;
                    }
                    Ok(UiEvent::OpenExternalEditor) => {
                        self.log_event("key", "external editor: suspend");
                        // 暂停键盘闸门 → 挂起 TUI → 阻塞编辑 → 恢复 → 全量重绘
                        crate::app::terminal::set_keyboard_paused(true);
                        crate::app::terminal::suspend_for_child();
                        let cmd = crate::app::external_editor::resolve_command(&self.settings_path());
                        let content = self.editor.text();
                        let result = crate::app::external_editor::edit_in_external(&cmd, &content);
                        crate::app::terminal::resume_from_child();
                        crate::app::terminal::set_keyboard_paused(false);
                        match result {
                            Ok(new_text) => {
                                self.editor.replace(&new_text);
                                self.log_event(
                                    "key",
                                    &format!("external editor: {} bytes in", new_text.len()),
                                );
                            }
                            Err(msg) => {
                                // 失败：黄条提示，输入保持不变（spec）
                                self.notice = Some((msg, Color::Yellow));
                            }
                        }
                        // 不调用 terminal.clear()：ratatui 0.30 的 clear 会先发
                        // ESC[6n 查光标位置（无应答终端超时报错、有应答时又与
                        // 键盘线程抢 stdin）。编辑器跑在主屏，alt-screen 的 TUI
                        // 帧未被污染——直接重绘即可覆盖输入框等变更单元格。
                        need_draw = true;
                    }
                    Ok(UiEvent::CommandsFetched(data)) => {
                        self.log_event("async", "commands fetched");
                        self.apply_commands_fetched(&data);
                        self.refresh_completion();
                        need_draw = true;
                    }
                    Ok(UiEvent::OpenModelSelect) => {
                        self.log_event("info", "open model select (fallback)");
                        self.open_model_select(commander, report_tx);
                        need_draw = true;
                    }
                    Ok(UiEvent::Info(text)) => {
                        self.log_event("info", &text);
                        self.notice = Some((text, Color::Green));
                        need_draw = true;
                    }
                    Ok(UiEvent::RestoreQueued(data)) => {
                        self.log_event("dequeue", &data.to_string());
                        self.restore_queued(&data);
                        need_draw = true;
                    }
                    Ok(UiEvent::Shutdown) => {
                        self.log_event("shutdown", "host requested");
                        self.should_quit = true;
                    }
                    Ok(UiEvent::Resize) => {
                        // embed: 宿主已写共享槽；standalone: draw 内 autoresize 经 ioctl 取新尺寸。
                        need_draw = true;
                    }
                    Ok(UiEvent::Theme(theme)) => {
                        // 宿主配色注入（design D5）：应用新值 + 清渲染双缓存
                        //（MD/HL 均烧入主题色，同线程清空）+ 重绘——变色
                        // 格子随 ratatui diff 带新 SGR 重发，一帧内生效。
                        self.log_event("theme", &theme.syntax_theme);
                        self.set_theme(theme);
                        need_draw = true;
                    }
                    Ok(UiEvent::ThemeCycle) => {
                        // TUI 无 Theme 行（surface=Tui 不开该行），事件不可达；
                        // 空臂保 match 完备（实际应用在 GPUI 组件泵侧）。
                    }
                    Ok(UiEvent::AttachmentsMax(n)) => {
                        // 嵌入方运行时覆盖附件上限（D10）：应用后重绘。
                        self.set_attachments_max(n);
                        need_draw = true;
                    }
                    Ok(UiEvent::EditPreview { tool_id, result }) => {
                        // 预览回填（task3.1）：落表后重绘（Pending→Ready/Error）。
                        self.apply_edit_preview(&tool_id, result);
                        need_draw = true;
                    }
                    Ok(UiEvent::Deliver { wait_id, body, reply }) => {
                        // 宿主交付反馈：在 App 上执行（校验+注入+清账），
                        // 结果经一次性通道回传（宿主阻塞等待）。
                        let r = self.deliver(&wait_id, &body, commander);
                        let _ = reply.send(r);
                        need_draw = true;
                    }
                    Ok(UiEvent::SetInputLocked { on }) => {
                        // 宿主非交互接管（add-host-session-api D4）：只翻标志，
                        // 闸门条件在 handle_key；重绘以刷新黄条与输入区占位。
                        self.set_input_locked(on);
                        need_draw = true;
                    }
                    Ok(UiEvent::RefreshWait) => {
                        // 控制面交付后要求重读伴生等待文件（design D3）：
                        // 无等待则关框解锁、有等待则置位，与交付同源。
                        self.refresh_wait();
                        need_draw = true;
                    }
                    // Idle timeout：无状态变化不重绘；但运行中工具需要每秒走字
                    //（design D3，判定抽为纯函数便于单测）。
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if Self::timer_redraw_due(self.state.has_running_tool(), last_tick_draw.elapsed()) {
                            need_draw = true;
                            last_tick_draw = std::time::Instant::now();
                        }
                        // 滚动条瞬态判隐（单沿：仅真实隐藏才重绘，design D3）。
                        if self.tick_scrollbar(std::time::Instant::now()) {
                            need_draw = true;
                        }
                        // 选区边缘自动滚动（add-select-to-copy design D5）。
                        if self.tick_selection_autoscroll() {
                            need_draw = true;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => self.should_quit = true,
                }
                // H5 修复：输入类事件处理完立即 draw（优先回显），不等流式尾部
                if input_ev && need_draw {
                    self.draw(terminal)?;
                    need_draw = false;
                }
                if self.should_quit {
                    break;
                }
            }
            if need_draw {
                let probe_gap = last_draw_at.elapsed();
                let probe_t0 = std::time::Instant::now();
                self.draw(terminal)?;
                if render_probe::enabled() {
                    eprintln!(
                        "[draw-probe] batch={} input={} rpc={} gap={:.0}ms draw_cost={:.1}ms",
                        probe_len,
                        probe_input,
                        probe_rpc,
                        probe_gap.as_secs_f64() * 1000.0,
                        probe_t0.elapsed().as_secs_f64() * 1000.0,
                    );
                }
                last_draw_at = std::time::Instant::now();
            }
        }
        Ok(())
    }

    /// 滚轮滚动消息区（design D4 分发）。
    ///
    /// 输入: lines — 有符号行数（负=上滚看更早内容、正=下滚看更新内容；
    ///       加速与 Alt 倍率已在事件源线程算好）
    /// 输出: true = 视口变化需重绘；false = 浮层打开被忽略（或行数为 0，
    ///       不改 scroll、不触发重绘）；副作用为翻转 scroll 状态
    pub(crate) fn handle_wheel(&mut self, lines: i16) -> bool {
        // 浮层遮挡时忽略（design D4：不滚被遮住的消息区）；补全菜单
        // 打开不受影响（菜单非浮层、非滚视图）。
        if self.overlay.is_some() || lines == 0 {
            return false;
        }
        let top_before = self.scroll.top;
        if lines < 0 {
            self.scroll.scroll_up_lines(lines.unsigned_abs() as usize);
        } else {
            self.scroll.scroll_down_lines(lines as usize);
        }
        // 滚动移动才点亮滚动条（design D3，对齐 pi moved!==0 才 mark）。
        if self.scroll.top != top_before {
            self.mark_scroll_activity();
        }
        true
    }

    /// 记录一次滚动移动（滚动条瞬态显示触发，design D3）。
    ///
    /// 输入: 无（读 scroll.content_len/viewport 判 overflow）
    /// 输出: 无返回值；副作用为 activity=now、visible=内容超出视口才点亮
    ///       （不足一屏恒不显示）；调用方本就伴随重绘，无需额外回报
    fn mark_scroll_activity(&mut self) {
        self.scrollbar_activity = Some(std::time::Instant::now());
        self.scrollbar_visible = self.scroll.content_len > self.scroll.viewport as usize;
    }

    /// 事件循环超时支：滚动条瞬态判隐（单沿——仅真实隐藏时返回 true）。
    ///
    /// 输入: now — 当前时刻（测试注入）
    /// 输出: true = 发生 visible→hidden 翻转（需重绘）
    fn tick_scrollbar(&mut self, now: std::time::Instant) -> bool {
        let Some(at) = self.scrollbar_activity else {
            return false;
        };
        if scrollbar_should_hide(
            self.scrollbar_visible,
            self.scrollbar_hovered,
            now.duration_since(at),
        ) {
            self.scrollbar_visible = false;
            return true;
        }
        false
    }

    /// 当前帧滚动条几何（上帧 content_len/top + 上帧 chat_area，design D2
    /// 共用判定）；首帧前（chat_area 为空）→ None。
    ///
    /// 输入: 无
    /// 输出: Some(几何) / None（区域空或内容不足一屏）
    fn scrollbar_geometry(&self) -> Option<wrap::ScrollbarGeometry> {
        if self.chat_area.width == 0 || self.chat_area.height == 0 {
            return None;
        }
        wrap::scrollbar_geometry(
            self.scroll.content_len,
            self.chat_area.height as usize,
            self.scroll.top,
        )
    }

    /// 指针是否命中滚动条列 + 轨道行（design D5 悬停/按下共用；列 =
    /// 消息区最右列）。内容不足一屏时列判定仍成立，但消费/揭示由
    /// geometry 门控（与现状点击语义一致）。
    ///
    /// 输入: x/y — 0-based 屏幕坐标
    /// 输出: true = 命中
    fn scrollbar_hit_at(&self, x: u16, y: u16) -> bool {
        let area = self.chat_area;
        if area.width == 0 {
            return false;
        }
        x == area.x + area.width - 1
            && y >= area.y
            && y < area.y.saturating_add(area.height)
    }

    /// 左键按下 → 滚动条列消费（design D5，复刻 pi
    /// handleScrollbarMouseEvent）：命中列+轨道行且内容超视口才消费——
    /// 点 thumb 记 grabOffset；点轨道 thumb 中心跳到指针；按下即起拖并
    /// 点亮计时。浮层/未命中/不足一屏 → false（不消费，走既有
    /// handle_click）。
    ///
    /// 输入: x/y — 0-based 屏幕坐标
    /// 输出: true = 被滚动条消费（状态已变，需重绘）
    fn handle_scrollbar_press(&mut self, x: u16, y: u16) -> bool {
        if self.overlay.is_some() || !self.scrollbar_hit_at(x, y) {
            return false;
        }
        let Some(geo) = self.scrollbar_geometry() else {
            return false; // 内容不足一屏：不消费（与现状点击语义一致）
        };
        let rel = (y as usize).saturating_sub(self.chat_area.y as usize);
        let on_thumb = rel >= geo.thumb_top && rel < geo.thumb_top + geo.thumb_height;
        let grab = if on_thumb {
            rel - geo.thumb_top
        } else {
            geo.thumb_height / 2 // 点轨道：以 thumb 半高为偏移起拖（pi 同）
        };
        self.scrollbar_drag = Some(ScrollbarDrag { grab_offset: grab });
        self.scrollbar_hovered = true; // 按下即悬停（pi press → setScrollbarHover）
        if !on_thumb {
            self.scrollbar_scrub_to(y); // 点轨道立即跳转
        }
        self.mark_scroll_activity(); // 按下点亮/刷新计时（拖拽全程保持）
        self.log_event("key", "scrollbar press");
        true
    }

    /// 指针移动：拖拽中优先 scrub；否则悬停判定（design D5/D6）。
    ///
    /// 输入: x/y — 0-based 屏幕坐标
    /// 输出: true = 状态翻转（悬停进出/scrub 位置变化，需重绘）；
    ///       浮层打开 → false（三类 pointer 全忽略）
    fn handle_pointer_move(&mut self, x: u16, y: u16) -> bool {
        if self.overlay.is_some() {
            return false;
        }
        if self.scrollbar_drag.is_some() {
            return self.scrollbar_scrub_to(y);
        }
        let hit = self.scrollbar_hit_at(x, y);
        if hit == self.scrollbar_hovered {
            return false; // 无翻转不重绘（Moved 洪水，design D4）
        }
        self.scrollbar_hovered = hit;
        if hit {
            // 揭示：内容超视口即点亮（pi includeHiddenAuto，design D6）。
            self.scrollbar_visible = self.scroll.content_len > self.scroll.viewport as usize;
        } else {
            // 离开：重启 1s 计时（pi setScrollbarActive(false) → re-arm）。
            self.scrollbar_activity = Some(std::time::Instant::now());
        }
        self.log_event("key", &format!("scrollbar hover -> {hit}"));
        true
    }

    /// 左键拖拽移动：拖拽中 scrub 跟手；否则忽略（design D5）。
    ///
    /// 输入: x/y — 0-based 屏幕坐标（x 不参与——scrub 只看行）
    /// 输出: true = top 变化（需重绘）；浮层/未起拖 → false
    fn handle_pointer_drag(&mut self, x: u16, y: u16) -> bool {
        if self.overlay.is_some() {
            return false;
        }
        if self.scrollbar_drag.is_some() {
            return self.scrollbar_scrub_to(y);
        }
        // 选区拖拽扩展（add-select-to-copy design D4/D5）；无选区 → false。
        self.extend_selection(x, y)
    }

    /// 左键抬起：结束拖拽并刷新计时（design D5）；无拖拽 → false。
    ///
    /// 输入: 无
    /// 输出: 恒 false（画面不变不重绘；状态清理供后续 Move 维护悬停）
    fn handle_pointer_up(&mut self) -> bool {
        if self.scrollbar_drag.is_some() {
            self.scrollbar_drag = None;
            self.scrollbar_activity = Some(std::time::Instant::now());
        }
        // 选区完成（add-select-to-copy design D6）：仅本次按下起过选才走
        // （pi pressActive 同义——否则滚动条/组件抬起会误复制旧选区）。
        if !self.selection_press_active {
            return false;
        }
        self.selection_press_active = false;
        if let Some(sel) = self.selection.as_mut() {
            sel.auto_scroll = 0; // 停边缘自动滚
        }
        let bounds = self.selection.as_ref().and_then(selection_exclusive_bounds);
        let Some((start, end)) = bounds else {
            return false; // 空选区（纯点击）：无复制无提示
        };
        let Some(text) = self.extract_selection_text(start, end) else {
            return false;
        };
        self.emit_clipboard(&text);
        self.notice = Some(("Copied!".into(), Color::Green));
        self.log_event("key", "selection copied");
        true
    }

    /// 清除选区与文档缓存（组件按下/会话重建等，design D7）。
    ///
    /// 输入: 无
    /// 输出: true = 原本有选区（需重绘去高亮）
    fn clear_selection(&mut self) -> bool {
        self.selection_doc = None;
        self.selection.take().is_some()
    }

    /// 重建/复用选区文档（词/行粒度与提取用，design D2）：记录长度 =
    /// 实际行数，与上帧 content_len 相等才复用（append-only 同长即同文；
    /// 会话重建先清选区 → 缓存随之失效）。
    ///
    /// 输入: 无（读 state/flags/chat_area/content_len）
    /// 输出: 副作用为刷新 self.selection_doc（首帧前区域为空则不动）
    fn refresh_selection_doc(&mut self) {
        if self.chat_area.width == 0 || self.chat_area.height == 0 {
            return;
        }
        let current = self.scroll.content_len;
        if current == 0 {
            return;
        }
        if self
            .selection_doc
            .as_ref()
            .is_some_and(|(lines, _)| lines.len() == current)
        {
            return;
        }
        let flags = crate::app::chat::RenderFlags {
            show_thinking: self.show_thinking,
            expand_tools: self.expand_tools,
        };
        // D5：从条目布局缓存投影（复用缓存，删掉本函数的第二份全文排版）；
        // 全文 wrap 保留供选区绝对行号。主题必须吃 self.theme——否则默认
        // 主题渲染会把 MD_CACHE 重填为默认色（选区点击后下一帧漏回旧色）。
        let (state, cache) = (&mut self.state, &mut self.layout_cache);
        cache.refresh_ctx_with_skill(
            state,
            flags,
            &self.user_tool_expanded,
            &self.thinking_overrides,
            &self.skill_overrides,
            &self.theme,
            self.chat_area.width,
            None,
        );
        let chunks = cache.chunks();
        // 全文窗口：height = content_len → 窗口即全文（行号 = 绝对行）。
        let height = current.min(u16::MAX as usize) as u16;
        let (wrapped, _, _) = crate::app::wrap::wrap_for_viewport_windowed(
            &chunks,
            self.chat_area.width,
            height.max(1),
            &ChatScroll::default(),
            None,
            &self.theme,
        );
        let len = wrapped.len();
        self.selection_doc = Some((wrapped, len));
    }

    /// 起选（背景按下，design D4）：行界判定 → 连击词计算（仅上一击新鲜
    /// 时才算行文本，省全文重算）→ 粒度/初选 → 覆盖旧选区。
    ///
    /// 输入: x/y — 0-based 屏幕坐标
    /// 输出: true = 有视觉变化（新选区非空或旧高亮被清）需重绘；行界外 → false
    fn start_selection(&mut self, x: u16, y: u16) -> bool {
        if self.chat_area.width == 0
            || y < self.chat_area.y
            || y >= self.chat_area.y.saturating_add(self.chat_area.height)
        {
            return false;
        }
        let had_visual = self
            .selection
            .as_ref()
            .is_some_and(|s| selection_exclusive_bounds(s).is_some());
        let row = self.scroll.top + (y - self.chat_area.y) as usize;
        let col = x
            .saturating_sub(self.chat_area.x)
            .min(self.chat_area.width.saturating_sub(1));
        let now = std::time::Instant::now();
        // 连击词每次按下都算（pi getWordSelection 无条件调用——lastClick
        // 的记录依赖 word，首击不算会断连击链，apply 期实测教训；文档有
        // 缓存，命中时仅长度比较，design D5）
        self.refresh_selection_doc();
        let (mut word, mut line_w) = (None, None);
        if let Some(line) = self.selection_doc.as_ref().and_then(|(ls, _)| ls.get(row)) {
            word = word_range_at(&line_text(line), col);
            line_w = Some(line_display_width(line));
        }
        let (granularity, new_last) =
            click_granularity(self.selection_last_click.as_ref(), row, word, now);
        self.selection_last_click = new_last;
        let (anchor, focus, initial) = match granularity {
            SelectionGranularity::Word => {
                let w = word.unwrap_or((col, col));
                ((row, w.0), (row, w.1), Some(((row, w.0), (row, w.1))))
            }
            SelectionGranularity::Line => {
                let w = line_w.unwrap_or(col);
                ((row, 0), (row, w), Some(((row, 0), (row, w))))
            }
            SelectionGranularity::Character => ((row, col), (row, col), None),
        };
        let mut sel = SelectionState::new(anchor, (x, y));
        sel.granularity = granularity;
        sel.initial_range = initial;
        sel.focus = focus;
        let now_visual =
            selection_exclusive_bounds(&sel).is_some();
        self.selection = Some(sel);
        self.selection_press_active = true;
        now_visual || had_visual
    }

    /// 拖拽扩展焦点（design D5）：Character 逐点；Word/Line 按初选枢轴
    /// 延展（pi updateSelectionFocus 同式：越出初选则锚/焦互换）；记录
    /// 指针与边缘方向（原始 y 判缘，指针越界 clamp 进消息区，pi 同）。
    ///
    /// 输入: x/y — 0-based 屏幕坐标
    /// 输出: true = 选区变化（需重绘）；无选区/词行无目标 → false
    fn extend_selection(&mut self, x: u16, y: u16) -> bool {
        if self.selection.is_none() || self.chat_area.width == 0 {
            return false;
        }
        let cy = y.clamp(
            self.chat_area.y,
            self.chat_area
                .y
                .saturating_add(self.chat_area.height.saturating_sub(1)),
        );
        let cx = x.clamp(
            self.chat_area.x,
            self.chat_area
                .x
                .saturating_add(self.chat_area.width.saturating_sub(1)),
        );
        let row = self.scroll.top + (cy - self.chat_area.y) as usize;
        let col = cx - self.chat_area.x;
        let granularity = self.selection.as_ref().unwrap().granularity;
        // Word/Line 需行文本：先刷文档（&mut 先于选区借用，避冲突）
        let mut range: Option<(u16, u16)> = None;
        if granularity != SelectionGranularity::Character {
            self.refresh_selection_doc();
            if let Some(line) = self.selection_doc.as_ref().and_then(|(ls, _)| ls.get(row)) {
                range = match granularity {
                    SelectionGranularity::Word => word_range_at(&line_text(line), col),
                    _ => Some((0, line_display_width(line))),
                };
            }
        }
        let sel = self.selection.as_mut().unwrap();
        sel.dragged = true;
        sel.pointer = (x, y);
        self.selection_last_click = None; // 拖动打断连击链
        sel.auto_scroll = if y <= self.chat_area.y {
            -1
        } else if y >= self.chat_area.y + self.chat_area.height.saturating_sub(1) {
            1
        } else {
            0
        };
        match granularity {
            SelectionGranularity::Character => {
                sel.focus = (row, col);
                true // 拖拽事件频率有限，恒重绘（无洪水风险）
            }
            _ => {
                let (Some(range), Some(initial)) = (range, sel.initial_range) else {
                    return false; // pi：无词/无初选 → 不更新
                };
                let range_start = (row, range.0);
                let (na, nf) = if range_start < initial.0 {
                    (initial.1, range_start)
                } else {
                    (initial.0, (row, range.1))
                };
                let changed = sel.anchor != na || sel.focus != nf;
                sel.anchor = na;
                sel.focus = nf;
                changed
            }
        }
    }

    /// 提取选区文本（design D2：复制时按现状签名重算全文管线 → 行切 →
    /// 列切 → 行尾去空白 → join；ANSI/样式天然剥离——走文本不走屏）。
    ///
    /// 输入: start/end — exclusive 边界（selection_exclusive_bounds 产物）
    /// 输出: Some(选中文本)；文档缺失/行越界/空 → None
    fn extract_selection_text(
        &mut self,
        start: (usize, u16),
        end: (usize, u16),
    ) -> Option<String> {
        self.refresh_selection_doc();
        let (doc, _) = self.selection_doc.as_ref()?;
        if start.0 >= doc.len() {
            return None;
        }
        let last_row = end.0.min(doc.len() - 1);
        let mut out: Vec<String> = Vec::new();
        for (i, line) in doc[start.0..=last_row].iter().enumerate() {
            let row = start.0 + i;
            let s = if row == start.0 { start.1 } else { 0 };
            let e = if row == last_row {
                end.1
            } else {
                line_display_width(line)
            };
            out.push(slice_line_cols(line, s, e).trim_end().to_string());
        }
        let joined = out.join("\n");
        if joined.is_empty() {
            None
        } else {
            Some(joined)
        }
    }

    /// 边缘自动滚动 tick（design D5；事件循环 200ms 超时支调用）：方向
    /// 非 0 时每拍滚 1 行并按新视口重算焦点（复用 extend——指针未动、
    /// 内容移动 → 焦点跟随指针下的内容）；已到顶/底不动不重绘。
    ///
    /// 输入: 无
    /// 输出: true = 发生滚动（需重绘）
    fn tick_selection_autoscroll(&mut self) -> bool {
        let Some((dir, px, py)) = self
            .selection
            .as_ref()
            .map(|s| (s.auto_scroll, s.pointer.0, s.pointer.1))
        else {
            return false;
        };
        if dir == 0 {
            return false;
        }
        let top_before = self.scroll.top;
        if dir < 0 {
            self.scroll.scroll_up_lines(1);
        } else {
            self.scroll.scroll_down_lines(1);
        }
        if self.scroll.top == top_before {
            return false;
        }
        self.mark_scroll_activity(); // 滚动移动 → 滚动条点亮（既有规则）
        self.extend_selection(px, py)
    }

    /// scrub 核心（design D5，复刻 pi scrollScrollbarToPointer）：指针行 →
    /// thumb 顶偏移 → 按比例映射绝对 top。
    ///
    /// 输入: y — 0-based 屏幕行
    /// 输出: true = top 变化（需重绘）；无拖拽/几何消失/位置不变 → false
    fn scrollbar_scrub_to(&mut self, y: u16) -> bool {
        let Some(drag) = self.scrollbar_drag else {
            return false;
        };
        let Some(geo) = self.scrollbar_geometry() else {
            self.scrollbar_drag = None; // 几何消失（内容骤变）：结束拖拽
            return false;
        };
        let max_thumb = geo.track_height.saturating_sub(geo.thumb_height);
        let rel = (y as usize).saturating_sub(self.chat_area.y as usize);
        let thumb_offset = rel.saturating_sub(drag.grab_offset).min(max_thumb);
        let new_top = if max_thumb == 0 {
            0
        } else {
            ((thumb_offset as f64 / max_thumb as f64) * geo.max_scroll_top as f64).round()
                as usize
        };
        if self.scroll.top == new_top {
            return false;
        }
        self.scroll.set_top_abs(new_top);
        self.mark_scroll_activity(); // 拖动也是滚动移动（点亮/计时）
        true
    }

    /// 左键按下分发（add-select-to-copy design D4/D8）：滚动条列先被
    /// 消费；浮层早退；组件行（Tool/Thinking/Skill）走既有点击并清选区；
    /// 背景（MessageStart/普通行/行界外）落起选（行界外由 start 拒绝）。
    ///
    /// 输入: x/y — 0-based 屏幕坐标
    /// 输出: true = 状态变化（点击生效/起选有视觉/清区）需重绘
    /// 附件条点击判定（浮层遮挡之后、滚动条与聊天区之前调用）。
    ///
    /// 输入: x/y — 0-based 屏幕坐标；
    /// 输出: `None` = 点击不在附件条上（继续走后续判定）；
    ///       `Some(true)` = 命中 `✕` 并已删除对应附件（需重绘）；
    ///       `Some(false)` = 落在附件条区域内但未命中 `✕`（条目本体无操作、消费掉点击）
    fn handle_attachment_strip_press(&mut self, x: u16, y: u16) -> Option<bool> {
        let area = self.attachment_area;
        if area.width == 0 || area.height == 0 {
            return None;
        }
        let inside = x >= area.x
            && x < area.x.saturating_add(area.width)
            && y >= area.y
            && y < area.y.saturating_add(area.height);
        if !inside {
            return None;
        }
        if let Some(hit) = self
            .attachment_hits
            .iter()
            .find(|h| h.y == y && x >= h.x0 && x < h.x1)
            .copied()
        {
            let removed = self.remove_attachment(hit.id);
            self.log_event(
                "key",
                &format!("attachment ✕ id={} removed={removed}", hit.id),
            );
            return Some(removed);
        }
        // 条目本体：无操作且不进入选区（spec：点条目本体无操作）。
        self.log_event("key", "attachment strip body click: consumed");
        Some(false)
    }

    fn handle_pointer_down(&mut self, x: u16, y: u16) -> bool {
        // 顺序：浮层遮挡 → 附件条命中（✕=删除；其它位置=消费不选区）→
        // 滚动条 → 聊天区命中 → 选区（spec：判定优先于聊天区与滚动条）。
        if self.overlay.is_some() {
            return false;
        }
        if let Some(consumed) = self.handle_attachment_strip_press(x, y) {
            return consumed;
        }
        if self.handle_scrollbar_press(x, y) {
            return true;
        }
        match self.hit_at(y) {
            Some(wrap::HitKind::Tool(_))
            | Some(wrap::HitKind::Thinking(_))
            | Some(wrap::HitKind::Skill(_)) => {
                let clicked = self.handle_click(y);
                let cleared = self.clear_selection();
                clicked || cleared
            }
            _ => self.start_selection(x, y),
        }
    }

    /// 左键点击分发：行号 → 命中对象 → 按域翻转覆盖（design D4）。
    ///
    /// 输入: y — 0-based 屏幕行（x 不参与——只判行不判列，命中行满宽语义，
    ///       design D4；坐标日志在事件臂）
    /// 输出: true = 命中并翻转（需重绘）；false = 浮层打开/非聊天区/
    ///       未命中（不改状态）；副作用为写对应覆盖表（相对当前生效值取反）
    fn handle_click(&mut self, y: u16) -> bool {
        // 浮层遮挡时忽略（既有规则，与滚轮/工具卡同一分发；design D4）。
        if self.overlay.is_some() {
            return false;
        }
        let Some(kind) = self.hit_at(y) else {
            return false;
        };
        match kind {
            // 共享切换入口（design D4/D1）：TUI 命中与 GPUI 卡片/块点击同源。
            wrap::HitKind::Tool(id) => self.toggle_tool_expanded(&id),
            wrap::HitKind::Thinking(seq) => self.toggle_thinking_block(seq),
            wrap::HitKind::Skill(seq) => self.toggle_skill_expanded(seq),
            wrap::HitKind::MessageStart(_) => {
                // 消息起点行点击无动作（add-prompt-jump design D5，
                // 观察等价 pi 内容行点击；该 kind 不携带状态）。
                return false;
            }
        }
        true
    }

    /// 翻转单卡工具展开覆盖（TUI 命中分发与 GPUI 卡片点击共用，design D4/D1）。
    ///
    /// 功能: 按「覆盖优先、否则全局」的当前生效值取反写回覆盖表，记录 key
    ///       日志并精确失效该卡布局缓存（单卡覆盖只影响该条目）；
    /// 输入: id — toolCallId；
    /// 输出: 无返回值；副作用 = 写 `user_tool_expanded`、
    ///       `layout_cache.invalidate_tool(id)`。
    pub(crate) fn toggle_tool_expanded(&mut self, id: &str) {
        let effective = self.tool_expanded_effective(id);
        self.user_tool_expanded.insert(id.to_string(), !effective);
        self.log_event("key", &format!("tool card {id} expanded -> {}", !effective));
        self.layout_cache.invalidate_tool(id);
    }

    /// 单卡生效展开态（覆盖优先、否则全局；TUI 点击分发与 GPUI 渲染共用）。
    ///
    /// 输入: id — toolCallId；
    /// 输出: 是否展开（覆盖表命中取覆盖值，否则取全局 `expand_tools`）。
    pub(crate) fn tool_expanded_effective(&self, id: &str) -> bool {
        self.user_tool_expanded
            .get(id)
            .copied()
            .unwrap_or(self.expand_tools)
    }

    /// 翻转 thinking 单块展开覆盖（TUI 命中分发与 GPUI 点击共用，design D3）。
    ///
    /// 功能: 单块相对生效值翻转写回覆盖表，记录 key 日志并精确失效该块
    ///       布局缓存（单块覆盖只影响该条目）；
    /// 输入: seq — thinking 块的全局渲染序号；
    /// 输出: 无返回值；副作用 = 写 `thinking_overrides`、
    ///       `layout_cache.invalidate_thinking(seq)`。
    pub(crate) fn toggle_thinking_block(&mut self, seq: usize) {
        let effective = *self
            .thinking_overrides
            .get(&seq)
            .unwrap_or(&self.show_thinking);
        self.thinking_overrides.insert(seq, !effective);
        self.log_event(
            "key",
            &format!("thinking block {seq} expanded -> {}", !effective),
        );
        self.layout_cache.invalidate_thinking(seq);
    }

    /// 翻转 skill 调用块单块展开覆盖（TUI 命中分发与 GPUI 点击共用）。
    ///
    /// 功能: 按当前生效值取反写回覆盖表，记录 key 日志并精确失效该块
    ///       布局缓存（只影响该用户条目）；
    /// 输入: seq — skill 块的全局消息序号；
    /// 输出: 无返回值；副作用 = 写 `skill_overrides`、
    ///       `layout_cache.invalidate_skill(seq)`。
    pub(crate) fn toggle_skill_expanded(&mut self, seq: usize) {
        let effective = self.skill_expanded_effective(seq);
        self.skill_overrides.insert(seq, !effective);
        self.log_event(
            "key",
            &format!("skill block {seq} expanded -> {}", !effective),
        );
        self.layout_cache.invalidate_skill(seq);
    }

    /// skill 调用块单块渲染生效值（覆盖优先、否则全局 `expand_tools`）。
    ///
    /// 输入: seq — skill 块的全局消息序号；
    /// 输出: 渲染态是否展开（覆盖表命中取覆盖值，可压过全局展开）
    pub(crate) fn skill_expanded_effective(&self, seq: usize) -> bool {
        crate::app::chat::skill_expanded_effective(
            seq,
            crate::app::chat::RenderFlags {
                show_thinking: self.show_thinking,
                expand_tools: self.expand_tools,
            },
            &self.skill_overrides,
        )
    }

    /// thinking 单块渲染生效值（单块覆盖优先、否则全局；OR 规则与
    /// chat.rs `append_blocks` 同源——全局展开时无视单块折叠覆盖）。
    ///
    /// 输入: seq — thinking 块的全局渲染序号；
    /// 输出: 渲染态是否展开（`show_thinking || 覆盖值`，无覆盖跟全局）。
    #[cfg(feature = "gpui-support")] // 仅 GPUI 前端入口；默认构建不引入死代码
    pub(crate) fn thinking_expanded_effective(&self, seq: usize) -> bool {
        self.show_thinking
            || self
                .thinking_overrides
                .get(&seq)
                .copied()
                .unwrap_or(false)
    }

    /// 坐标 → 命中对象（design D4/D2）：`y=0` 是 header，聊天区行 = `y-1`；
    /// 越过上帧视口高无动作；绝对屏行 = 上帧 `scroll.top` + 行号，线性扫
    /// 上帧命中表（同帧一致；append-only 增长不移位既有绝对号）。
    ///
    /// 输入: y — 0-based 屏幕行
    /// 输出: Some(命中对象)；None = 非命中行/越界
    fn hit_at(&self, y: u16) -> Option<wrap::HitKind> {
        let row = y.checked_sub(1)? as usize;
        if row >= self.scroll.viewport as usize {
            return None;
        }
        let abs = self.scroll.top + row;
        self.card_hits
            .iter()
            .find(|h| abs >= h.start && abs < h.end)
            .map(|h| h.kind.clone())
    }

    /// 编辑键统一分派：字符/光标移动/删除/kill-ring/yank/undo。
    ///
    /// 输入: key — 原始按键（含修饰键）
    /// 输出: 无返回值；副作用为修改 EditorBuffer；未支持的组合忽略
    fn edit_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        // 内容类编辑退出历史浏览（design D4；纯光标与历史步进不退）。
        // 退出只清 index/draft、不碰内容，与 pi 先退后改等价，故统一后置。
        let content_change = Self::key_mutates_content(&key);
        match key.code {
            // 纯字符插入（修饰键字符不落入）
            KeyCode::Char(c) if !ctrl && !alt => self.editor.insert(c),
            // ctrl 编辑族（Emacs）
            KeyCode::Char('b') if ctrl => self.editor.move_left(),
            KeyCode::Char('f') if ctrl => self.editor.move_right(),
            KeyCode::Char('a') if ctrl => self.editor.home(),
            KeyCode::Char('e') if ctrl => self.editor.end(),
            KeyCode::Char('w') if ctrl => self.editor.kill_word_back(),
            KeyCode::Char('u') if ctrl => self.editor.kill_to_line_start(),
            KeyCode::Char('k') if ctrl => self.editor.kill_to_line_end(),
            KeyCode::Char('y') if ctrl => self.editor.yank(),
            KeyCode::Char('-') if ctrl => self.editor.undo(),
            // alt 编辑族
            KeyCode::Char('b') if alt => self.editor.word_left(),
            KeyCode::Char('f') if alt => self.editor.word_right(),
            KeyCode::Char('d') if alt => self.editor.kill_word_forward(),
            KeyCode::Char('y') if alt => self.editor.yank_pop(),
            // 方向键（alt+←→ 词级）
            KeyCode::Left if alt => self.editor.word_left(),
            KeyCode::Left => self.editor.move_left(),
            KeyCode::Right if alt => self.editor.word_right(),
            KeyCode::Right => self.editor.move_right(),
            KeyCode::Up => self.history_or_move_up(),
            KeyCode::Down => self.history_or_move_down(),
            KeyCode::Home => self.editor.home(),
            KeyCode::End => self.editor.end(),
            // 删除
            KeyCode::Delete => self.editor.delete_forward(),
            KeyCode::Backspace if alt => self.editor.kill_word_back(),
            KeyCode::Backspace => self.editor.backspace(),
            // 未支持的 ctrl/alt 组合：忽略（不插入字符）
            _ => {}
        }
        if content_change {
            self.editor.exit_history_browsing();
        }
    }

    /// 编辑键是否改变内容（历史浏览退出判定；design D4）。
    ///
    /// 输入: key — 原始按键（含修饰键）；
    /// 输出: true = 插入/删除/kill/yank/undo 类内容变更；纯光标与历史步进为 false
    fn key_mutates_content(key: &KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Char(_) if !ctrl && !alt => true,
            KeyCode::Char(c) => matches!(
                (c, ctrl, alt),
                ('w', true, false)
                    | ('u', true, false)
                    | ('k', true, false)
                    | ('y', true, false)
                    | ('-', true, false)
                    | ('d', false, true)
                    | ('y', false, true)
            ),
            KeyCode::Backspace | KeyCode::Delete => true,
            _ => false,
        }
    }

    /// 上键历史分派（spec: 输入历史浏览；design D2——pi 同源条件）。
    ///
    /// 功能: 首行且（空 | 浏览中 | 列 0）→ 历史步进；首行其余 → 回行首
    ///       （pi `moveToLineStart` 同源，替代 `move_up` 首行 no-op）；
    ///       非首行 → 普通上移；
    /// 输入: 无（读改 self.editor）；
    /// 输出: 无返回；副作用为编辑器状态/历史浏览推进
    fn history_or_move_up(&mut self) {
        if self.editor.row() == 0
            && (self.editor.is_empty()
                || self.editor.history_browsing()
                || self.editor.col() == 0)
        {
            let _ = self.editor.navigate_history(-1);
        } else if self.editor.row() == 0 {
            self.editor.home();
        } else {
            self.editor.move_up();
        }
    }

    /// 下键历史分派（spec: 输入历史浏览；design D2——pi 同源条件）。
    ///
    /// 功能: 末行且浏览中 → 历史步进；末行其余 → 行尾（pi `moveToLineEnd`
    ///       同源，替代 `move_down` 末行 no-op）；非末行 → 普通下移；
    /// 输入: 无（读改 self.editor）；
    /// 输出: 无返回；副作用为编辑器状态/历史浏览推进
    fn history_or_move_down(&mut self) {
        let last_row = self.editor.lines().len().saturating_sub(1);
        if self.editor.row() == last_row && self.editor.history_browsing() {
            let _ = self.editor.navigate_history(1);
        } else if self.editor.row() == last_row {
            self.editor.end();
        } else {
            self.editor.move_down();
        }
    }

    /// 应用一条 edit 预览回填（task3.1；TUI 事件循环与 GPUI 泵共用）。
    ///
    /// 功能: 仅当该 toolId 仍在预览表（Pending）时落表——结果已到或会话
    ///       重建后的迟到回填直接丢弃（design D5 幂等竞态防护）；
    /// 输入: tool_id — 工具调用 id；result — Ok 预览 diff / Err 错误文案；
    /// 输出: 无返回；副作用为状态更新（调用方负责 notify/need_draw 重绘）
    pub(crate) fn apply_edit_preview(
        &mut self,
        tool_id: &str,
        result: Result<Vec<tools::DiffRow>, String>,
    ) {
        if !self.edit_previews.contains_key(tool_id) {
            return; // 迟到回填丢弃（id 已被结果到达/重建移除）
        }
        let state = match result {
            Ok(rows) => EditPreviewState::Ready(rows),
            Err(msg) => EditPreviewState::Error(msg),
        };
        self.edit_previews.insert(tool_id.to_string(), state);
        self.edit_preview_rev += 1;
    }

    /// 触发 edit 执行前预览（task3.2；`after_session_event` 调用）。
    ///
    /// 功能: `tool_execution_start` 且 toolName=edit、参数齐全（`edits[]`
    ///       或 `oldText/newText`，pi `getRenderablePreviewInput` 同款门控）
    ///       → 置 Pending 并起独立线程读文件 + 算 diff（IO 不在事件/渲染
    ///       线程，spec「不阻塞事件循环」），结果经 report_tx 回填；
    /// 输入: raw — tool_execution_start 事件；report_tx — 回报通道；
    /// 输出: 无返回；副作用为预览表置 Pending + 派生计算线程
    fn begin_edit_preview(&mut self, raw: &serde_json::Value, report_tx: &Sender<UiEvent>) {
        if raw.get("toolName").and_then(|v| v.as_str()) != Some("edit") {
            return;
        }
        let Some(id) = raw.get("toolCallId").and_then(|v| v.as_str()) else {
            return;
        };
        let args = raw.get("args").cloned().unwrap_or(serde_json::Value::Null);
        let Some(input) = preview_input(&args) else {
            return; // 参数未齐（pi 门控同款）
        };
        if self.edit_previews.contains_key(id) {
            return; // 重复 start 幂等
        }
        self.edit_previews.insert(id.to_string(), EditPreviewState::Pending);
        let tool_id = id.to_string();
        let tx = report_tx.clone();
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
            let result = compute_edit_preview(&input);
            let _ = tx.send(UiEvent::EditPreview { tool_id, result });
        });
    }

    /// 会话事件归约后钩子（task3.1/3.2；TUI `UiEvent::Rpc` 臂与 GPUI
    /// `apply_core_event` 双路径共用，保持两前端语义一致）。
    ///
    /// 功能: `tool_execution_end` → 移除该 toolId 预览（结果 diff 接管
    ///       渲染，spec「结果到达替换」）；edit `tool_execution_start`
    ///       且参数齐全 → 置 Pending 并异步计算预览（task3.2 触发点）；
    /// 输入: raw — pi 事件 JSON；report_tx — 回报通道（预览回填经此）；
    /// 输出: 无返回；副作用为预览表更新 / 派生计算线程
    pub(crate) fn after_session_event(
        &mut self,
        raw: &serde_json::Value,
        report_tx: &Sender<UiEvent>,
    ) {
        match raw.get("type").and_then(|t| t.as_str()) {
            Some("tool_execution_end") => {
                if let Some(id) = raw.get("toolCallId").and_then(|v| v.as_str())
                    && self.edit_previews.remove(id).is_some()
                {
                    self.edit_preview_rev += 1;
                }
                // 确定点②：桥先落盘、pi 后发此事件，此刻重读必见新等待状态。
                self.refresh_wait();
            }
            Some("tool_execution_start") => {
                self.begin_edit_preview(raw, report_tx);
            }
            _ => {}
        }
    }

    /// 从当前 transcript 重建输入历史（design D3：`load_messages` 是
    /// transcript 唯一整体重写点，单点挂钩覆盖启动/切会话/new/fork/树导航/
    /// import；先清后灌幂等，修正 pi 渲染回灌重复入栈缺陷）。
    ///
    /// 输入: 无（读 self.state、写 self.editor）；
    /// 输出: 无返回；副作用为 history 重算、浏览态复位（当前文本留驻）
    fn rebuild_input_history(&mut self) {
        let msgs: Vec<&str> = self
            .state
            .entries()
            .iter()
            .filter_map(|e| match e {
                Entry::User { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        self.editor.rebuild_history(msgs.into_iter());
    }

    /// 构造提交类命令的 payload（纯函数，便于断言 steer 字段与 images）。
    ///
    /// 输入: command — "prompt" 或 "follow_up"；message — 提交文本；
    ///       streaming — 当前是否流式生成中；attachments — 随行附件（空则不写 images 键）；
    /// 输出: JSON payload；prompt 且流式时携带 streamingBehavior:"steer"；
    ///       附件非空时携带 `images: [{type:"image", data:<base64>, mimeType}]`（顺序 = 附件条）
    fn build_command_payload(
        command: &str,
        message: &str,
        streaming: bool,
        attachments: &[attachment::Attachment],
    ) -> serde_json::Value {
        let mut payload = serde_json::json!({ "type": command, "message": message });
        if command == "prompt" && streaming {
            payload["streamingBehavior"] = serde_json::Value::String("steer".to_string());
        }
        if !attachments.is_empty() {
            let images: Vec<serde_json::Value> = attachments
                .iter()
                .map(|a| {
                    serde_json::json!({
                        "type": "image",
                        "data": Self::base64_encode(&a.bytes),
                        "mimeType": a.mime,
                    })
                })
                .collect();
            payload["images"] = serde_json::Value::Array(images);
        }
        payload
    }

    /// 当前附件列表只读视图（附件条渲染、提交校验与测试用）。
    ///
    /// 输入: 无
    /// 输出: 附件切片（顺序 = 附件条顺序）
    pub fn attachments(&self) -> &[attachment::Attachment] {
        &self.attachments
    }

    /// 当前生效的附件数量上限。
    ///
    /// 输入: 无
    /// 输出: 上限值（恒在 1..=16）
    pub fn attachments_max(&self) -> usize {
        self.attachments_max
    }

    /// 设置附件数量上限（嵌入方覆盖入口）。
    ///
    /// 输入: n — 期望上限（任意 usize，统一夹取到 1..=16）；
    /// 输出: 无返回值；副作用为更新 `attachments_max`（下调不裁剪已有附件）
    pub fn set_attachments_max(&mut self, n: usize) {
        let clamped = attachment::clamp_attachments_max(n);
        self.attachments_max = clamped;
        self.log_event("attachment", &format!("attachments_max -> {clamped}"));
    }

    /// 追加一张剪贴板图片为附件（达上限则拒绝且不改任何状态）。
    ///
    /// 输入: image — 剪贴板读到图片（bytes + 扩展名）；
    /// 输出: `Ok(id)` = 已加入并分配标识；`Err(())` = 已达上限（调用方提示黄条）
    fn push_attachment(&mut self, image: crate::app::clipboard::ClipboardImage) -> Result<u64, ()> {
        if self.attachments.len() >= self.attachments_max {
            return Err(());
        }
        let id = self.attachment_seq;
        self.attachment_seq += 1;
        self.attachments
            .push(attachment::Attachment::from_clipboard(image, id));
        self.log_event(
            "attachment",
            &format!("added id={id} count={}", self.attachments.len()),
        );
        Ok(id)
    }

    /// 按标识删除一张附件（TUI/GPUI 的 `✕` 删除入口）。
    ///
    /// 输入: id — 附件标识；
    /// 输出: `true` = 命中并删除；`false` = 不存在（不改状态）
    pub(crate) fn remove_attachment(&mut self, id: u64) -> bool {
        let Some(pos) = self.attachments.iter().position(|a| a.id == id) else {
            return false;
        };
        self.attachments.remove(pos);
        self.log_event(
            "attachment",
            &format!("removed id={id} count={}", self.attachments.len()),
        );
        true
    }

    /// 删除最后一张附件（空输入 Backspace 入口）。
    ///
    /// 输入: 无
    /// 输出: `Some(附件)` = 已删除的末张；`None` = 无附件
    pub(crate) fn pop_last_attachment(&mut self) -> Option<attachment::Attachment> {
        let removed = self.attachments.pop()?;
        self.log_event(
            "attachment",
            &format!("popped id={} count={}", removed.id, self.attachments.len()),
        );
        Some(removed)
    }

    /// 清空全部附件（提交/ctrl+c 连带清空）。
    ///
    /// 输入: 无
    /// 输出: `true` = 确实清掉了至少一张；`false` = 本来就为空
    fn clear_attachments(&mut self) -> bool {
        if self.attachments.is_empty() {
            return false;
        }
        let n = self.attachments.len();
        self.attachments.clear();
        self.attachment_hits.clear();
        self.log_event("attachment", &format!("cleared {n} attachment(s)"));
        true
    }

    /// 取走全部附件（提交时快照，随 payload 发送）。
    ///
    /// 输入: 无
    /// 输出: 当前全部附件（顺序不变）；侧效为清空附件表
    fn take_attachments(&mut self) -> Vec<attachment::Attachment> {
        self.attachment_hits.clear();
        std::mem::take(&mut self.attachments)
    }

    /// ctrl+c 语义（对齐 pi）：单击清空输入并记时；500ms 内再次按下退出。
    ///
    /// 输入: 无（内部取当前时刻；测试经由 last_ctrl_c 注入判定）
    /// 输出: 无返回值；副作用为清空编辑器或置退出标志
    fn handle_ctrl_c(&mut self) {
        let now = std::time::Instant::now();
        if let Some(prev) = self.last_ctrl_c
            && now.duration_since(prev) < std::time::Duration::from_millis(500)
        {
            self.log_event("key", "ctrl+c double → quit");
            self.should_quit = true;
            return;
        }
        self.last_ctrl_c = Some(now);
        self.log_event("key", "ctrl+c single → clear");
        self.editor.replace("");
        // 清空输入连带清空全部附件（spec：附件删除交互）。
        self.clear_attachments();
    }

    /// 测试辅助：直接触发 ctrl+c 语义（真实时间窗内连续调用即双击）。
    #[cfg(test)]
    fn handle_ctrl_c_for_test(&mut self) {
        self.handle_ctrl_c();
    }

    /// 由 get_session_stats 响应构建信息面板行（纯函数）。
    ///
    /// 输入: data — get_session_stats 的 data；state — 会话状态（取会话名）
    /// 输出: 信息面板文本行
    fn session_info_lines(data: &serde_json::Value, state: &SessionState) -> Vec<String> {
        let name = state
            .session_name
            .clone()
            .unwrap_or_else(|| "(未命名)".to_string());
        let num = |k: &str| -> String {
            data.get(k)
                .and_then(|v| v.as_u64())
                .map(|n| n.to_string())
                .unwrap_or_else(|| "-".to_string())
        };
        let token_total = data
            .pointer("/tokens/total")
            .and_then(|v| v.as_u64())
            .map(|n| n.to_string())
            .unwrap_or_else(|| "-".to_string());
        let cost = data
            .get("cost")
            .and_then(|v| v.as_f64())
            .map(|c| format!("${c:.4}"))
            .unwrap_or_else(|| "-".to_string());
        vec![
            format!("名称: {name}"),
            format!("会话 id: {}", data.get("sessionId").and_then(|v| v.as_str()).unwrap_or("-")),
            format!(
                "消息: {} 用户 / {} 助手 / {} 工具",
                num("userMessages"),
                num("assistantMessages"),
                num("toolCalls")
            ),
            format!("总消息数: {}", num("totalMessages")),
            format!("tokens: {token_total}"),
            format!("费用: {cost}"),
        ]
    }

    /// 打开会话树浮层：置 loading 并异步拉 get_tree（序号防过期）。
    ///
    /// 输入: report_tx — 回报通道
    /// 输出: 无返回值；副作用为浮层与异步树请求
    fn open_tree(&mut self, commander: &CommandSender, report_tx: &Sender<UiEvent>) {
        self.overlay_seq += 1;
        let seq = self.overlay_seq;
        self.overlay = Some(Overlay::Tree {
            tree: Vec::new(),
            leaf_id: None,
            rows: Vec::new(),
            cursor: 0,
            folded: std::collections::HashSet::new(),
            filter: crate::app::tree::FilterMode::Default,
            search: String::new(),
            loading: true,
            seq,
        });
        self.log_event("overlay", "open tree");
        Self::spawn_async(
            commander,
            report_tx,
            serde_json::json!({"type": "get_tree"}),
            AsyncKind::Tree,
            seq,
            None,
        );
    }

    /// 打开会话信息面板：置 loading 并异步拉 get_session_stats。
    ///
    /// 输入: report_tx — 回报通道
    /// 输出: 无返回值；副作用为浮层与异步统计请求
    fn open_session_info(&mut self, commander: &CommandSender, report_tx: &Sender<UiEvent>) {
        self.overlay_seq += 1;
        let seq = self.overlay_seq;
        self.overlay = Some(Overlay::Info {
            title: " Session Info ".to_string(),
            lines: Vec::new(),
            loading: true,
            seq,
        });
        Self::spawn_async(
            commander,
            report_tx,
            serde_json::json!({"type": "get_session_stats"}),
            AsyncKind::Stats,
            seq,
            None,
        );
    }

    /// 打开会话选择器：置 loading 浮层并异步拉取会话列表（序号防过期）。
    ///
    /// 输入: commander/report_tx — 命令与回报通道
    /// 输出: 无返回值；副作用为浮层与异步列表请求
    fn open_session_selector(&mut self, report_tx: &Sender<UiEvent>) {
        self.overlay_seq += 1;
        let seq = self.overlay_seq;
        self.overlay = Some(Overlay::SessionSelect {
            items: Vec::new(),
            cursor: 0,
            loading: true,
            seq,
            confirming: false,
        });
        self.log_event("overlay", "open session selector");
        let report = report_tx.clone();
        // 作用域锚点 = pi 会话工作目录（D1/D4）：未注入回退进程 cwd。
        let anchor = self.session_cwd().map(|p| p.to_path_buf());
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
            let data = match &anchor {
                Some(cwd) => crate::app::sessions::list_sessions_json_at(cwd),
                None => crate::app::sessions::list_sessions_json(),
            };
            let _ = report.send(UiEvent::AsyncData {
                kind: AsyncKind::SessionList,
                seq,
                data,
            });
        });
    }

    /// 会话切换链：首跳命令 → (cancelled → 通知并终止) → get_state 刷新
    /// → get_messages 重建 transcript。
    ///
    /// 输入: commander — 命令句柄；report_tx — 回报通道；first — 首跳命令
    ///       （switch_session/new_session/fork/clone）；command_name — 用于
    ///       取消通知的命令名；success_notice — 成功后的绿色提示（可空）
    /// 输出: 无返回值；副作用为异步执行整条链
    pub(crate) fn spawn_session_chain(
        commander: &CommandSender,
        report_tx: &Sender<UiEvent>,
        first: serde_json::Value,
        command_name: &'static str,
        success_notice: Option<&'static str>,
    ) {
        let report = report_tx.clone();
        let cmd = commander.clone();
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
            let first_resp = match cmd.send_command(
                first,
                Duration::from_secs(30),
                ResponsePolicy::RequireSuccess,
            ) {
                Ok(r) => r,
                Err(e) => {
                    let _ = report.send(UiEvent::send_failed(e.to_string()));
                    return;
                }
            };
            let cancelled = first_resp
                .get("cancelled")
                .and_then(|c| c.as_bool())
                .unwrap_or(false);
            if cancelled {
                let _ = report.send(UiEvent::AsyncData {
                    kind: AsyncKind::SessionSwitched,
                    seq: 0,
                    data: serde_json::json!({ "command": command_name }),
                });
                return;
            }
            // 刷新 get_state（apply 模型/会话名 + session_file）
            if let Ok(state) = cmd.send_command(
                serde_json::json!({"type": "get_state"}),
                Duration::from_secs(30),
                ResponsePolicy::RequireSuccess,
            ) {
                let _ = report.send(UiEvent::AsyncData {
                    kind: AsyncKind::StateApplied,
                    seq: 0,
                    data: state,
                });
            }
            // 重建 transcript
            match cmd.send_command(
                serde_json::json!({"type": "get_messages"}),
                Duration::from_secs(30),
                ResponsePolicy::RequireSuccess,
            ) {
                Ok(messages) => {
                    let _ = report.send(UiEvent::AsyncData {
                        kind: AsyncKind::Messages,
                        seq: 0,
                        data: messages,
                    });
                    if let Some(notice) = success_notice {
                        let _ = report.send(UiEvent::Info(notice.to_string()));
                    }
                }
                Err(e) => {
                    let _ = report.send(UiEvent::send_failed(e.to_string()));
                }
            }
            // 切会话回落快照（spec「切会话链」边沿）：必须在 get_messages
            // 之后发——`load_messages` 清空旧会话快照，新快照随后覆写；
            // 失败静默（该 kind 不发 SendFailed）。
            if let Ok(stats) = cmd.send_command(
                serde_json::json!({"type": "get_session_stats"}),
                Duration::from_secs(30),
                ResponsePolicy::RequireSuccess,
            ) {
                let _ = report.send(UiEvent::AsyncData {
                    kind: AsyncKind::StatsSnapshot,
                    seq: 0,
                    data: stats,
                });
            }
        });
    }

    /// 删除会话：校验 + trash/unlink 后刷新选择器列表。
    ///
    /// 输入: overlay — 打开中的会话选择器（取 path/seq）；idx — 选中项；
    ///       report_tx — 回报通道
    /// 输出: 无返回值；副作用为异步删除并刷新列表
    fn request_delete_session(
        &self,
        overlay: &Overlay,
        idx: usize,
        report_tx: &Sender<UiEvent>,
    ) {
        let Overlay::SessionSelect { items, seq, .. } = overlay else {
            return;
        };
        let Some(item) = items.get(idx) else {
            return;
        };
        let path = item.path.clone();
        let seq = *seq;
        let current = self.session_file.clone();
        let report = report_tx.clone();
        // 作用域锚点 = pi 会话工作目录（D1/D4）：删除校验与刷新列表同源。
        let anchor = self.session_cwd().map(|p| p.to_path_buf());
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
            // 删除校验以**项目子目录**为父（文件实际所在层），锚点同选择器
            let (dir, _) = match &anchor {
                Some(cwd) => crate::app::sessions::project_sessions_dir_at(cwd),
                None => crate::app::sessions::project_sessions_dir(),
            };
            match crate::app::sessions::delete_session_file(&path, &dir, current.as_deref()) {
                Ok(()) => {
                    let data = match &anchor {
                        Some(cwd) => crate::app::sessions::list_sessions_json_at(cwd),
                        None => crate::app::sessions::list_sessions_json(),
                    };
                    let _ = report.send(UiEvent::AsyncData {
                        kind: AsyncKind::SessionList,
                        seq,
                        data,
                    });
                    let _ = report.send(UiEvent::Info("✓ 会话已删除".to_string()));
                }
                Err(e) => {
                    let _ = report.send(UiEvent::send_failed(format!("删除失败: {e}")));
                }
            }
        });
    }

    /// /compact [自定义指令]：发送 compact 命令（异步；成败经 SendFailed/
    /// compaction_end 通知呈现）。
    ///
    /// 输入: args — 指令参数（可空）；commander/report_tx — 发送与回报
    /// 输出: 无返回值；输入清空，压缩流程由事件驱动
    fn cmd_compact(
        &mut self,
        args: &str,
        commander: &CommandSender,
        report_tx: &Sender<UiEvent>,
    ) {
        self.editor.replace("");
        let mut cmd = serde_json::json!({"type": "compact"});
        if !args.is_empty() {
            cmd["customInstructions"] = serde_json::Value::String(args.to_string());
        }
        self.log_event("slash", &format!("compact: {args}"));
        Self::spawn_async(commander, report_tx, cmd, AsyncKind::CommandDone, 0, None);
    }

    /// 条件清除压缩期排队提示：仅当前状态栏提示是排队提示时才清。
    ///
    /// 功能: 排队提示的生命周期绑定 compact_queue——队列清空（补发或会话
    ///       重建）即提示消失；notice 无 TTL，不清则永久残留（fix-compact-
    ///       queue-notice-stale）。
    /// 输入: 无（读写 self.notice）
    /// 输出: 无返回值；notice 文案以 [`COMPACT_QUEUE_NOTICE_PREFIX`] 开头
    ///       时置 None，否则不动（不误清压缩期间其它来源的提示）
    fn clear_compact_queue_notice(&mut self) {
        if self
            .notice
            .as_ref()
            .is_some_and(|(text, _)| text.starts_with(COMPACT_QUEUE_NOTICE_PREFIX))
        {
            self.notice = None;
        }
    }

    /// compaction 结束边沿：把压缩期间排队的文本按序补发（每条带 steer，
    /// idle 时 pi 忽略该字段、streaming 时合法排队）。
    ///
    /// 输入: commander/report_tx — 发送与回报通道
    /// 输出: 无返回值；副作用为清空 compact_queue、同点条件清除排队提示
    ///       （[`Self::clear_compact_queue_notice`]）并异步发送
    pub(crate) fn flush_compact_queue(&mut self, commander: &CommandSender, report_tx: &Sender<UiEvent>) {
        if self.compact_queue.is_empty() {
            return;
        }
        let queued = std::mem::take(&mut self.compact_queue);
        // 队列没了，排队提示就是陈旧文案——同点条件清除（design D2）。
        self.clear_compact_queue_notice();
        self.log_event(
            "compact",
            &format!("flush {} queued message(s) after compaction", queued.len()),
        );
        for queued in queued {
            let payload = Self::build_command_payload(
                "prompt",
                &queued.text,
                /*streaming*/ true,
                &queued.images,
            );
            Self::spawn_async(
                commander,
                report_tx,
                payload,
                AsyncKind::CommandDone,
                0,
                None,
            );
        }
    }

    /// ctrl+v 粘贴链（spec：剪贴板复制与粘贴）：优先图片→附件条（不落盘、不插路径）
    /// → 无图片则文本插入光标处 → 皆空无操作；全程无红条（超限黄条除外）。
    ///
    /// 输入: self — 应用状态（副作用宿主）
    /// 输出: bool — 是否产生了变更（加入附件或插入文本）；皆空/超限拒绝为 false
    fn paste_clipboard(&mut self) -> bool {
        self.log_event("key", "paste clipboard");
        let image = crate::app::clipboard::read_image();
        let text = if image.is_none() {
            crate::app::clipboard::read_text()
        } else {
            None
        };
        self.paste_from(image, text)
    }

    /// 粘贴链核心（可注入，便于单测）：图片 → 附件；无图片 → 文本；皆空无操作。
    ///
    /// 输入: image — 剪贴板图片（None=无图片/读取失败）；text — 文本兜底；
    /// 输出: bool — 是否产生了变更（加入附件或插入文本）；皆空/超限拒绝为 false；
    ///       图片命中上限时置黄色提示条且不改任何状态
    pub(crate) fn paste_from(
        &mut self,
        image: Option<crate::app::clipboard::ClipboardImage>,
        text: Option<String>,
    ) -> bool {
        if let Some(img) = image {
            if self.push_attachment(img).is_ok() {
                self.log_event("key", "paste image → attachment");
                return true;
            }
            // 超限拒绝：不改附件与输入，只给黄色提示条（spec：附件上限与超限提示）。
            self.notice = Some((
                format!(
                    "附件已达上限 {}，请先删除已有附件再粘贴",
                    self.attachments_max
                ),
                Color::Yellow,
            ));
            self.log_event("key", "paste image rejected: attachment limit reached");
            return false;
        }
        if let Some(text) = text {
            self.editor.insert_text(&text);
            self.log_event("key", &format!("paste text {} chars", text.chars().count()));
            return true;
        }
        // 皆空 → 无操作（无红条）
        false
    }

    /// /copy：取最后一条 assistant 文本（get_last_assistant_text），
    /// 经 OSC52 转义序列写入终端剪贴板；无内容红条（spec：复制与信息展示命令）。
    ///
    /// 输入: commander/report_tx — 发送与回报通道
    /// 输出: 无返回值；副作用为清空输入（已由分发层）并异步取文本
    fn cmd_copy(&mut self, commander: &CommandSender, report_tx: &Sender<UiEvent>) {
        self.log_event("slash", "copy");
        Self::spawn_async(
            commander,
            report_tx,
            serde_json::json!({"type": "get_last_assistant_text"}),
            AsyncKind::CopyText,
            0,
            None,
        );
    }

    /// 标准 base64 编码（含 padding；OSC52 载荷用）。
    ///
    /// 输入: data — 原始字节
    /// 输出: base64 字符串
    fn base64_encode(data: &[u8]) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
        for chunk in data.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = *chunk.get(1).unwrap_or(&0) as u32;
            let b2 = *chunk.get(2).unwrap_or(&0) as u32;
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(ALPHABET[(n >> 18) as usize & 63] as char);
            out.push(ALPHABET[(n >> 12) as usize & 63] as char);
            out.push(if chunk.len() > 1 {
                ALPHABET[(n >> 6) as usize & 63] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                ALPHABET[n as usize & 63] as char
            } else {
                '='
            });
        }
        out
    }

    /// OSC52 剪贴板转义序列（`ESC ] 52 ; c ; <base64> BEL`）。
    ///
    /// 输入: text — 要复制的文本
    /// 输出: 完整转义序列字符串
    fn osc52_sequence(text: &str) -> String {
        format!("\x1b]52;c;{}\x07", Self::base64_encode(text.as_bytes()))
    }

    /// 定位 pi 的 CHANGELOG.md：env 覆盖（测试）→ PI_BIN 所在目录上溯
    /// （npm/bun 安装布局）→ 仓库内 pi 源码树。
    ///
    /// 输入: 无（读环境变量与文件系统）
    /// 输出: Some(路径) / None（未找到）
    fn resolve_changelog_path() -> Option<std::path::PathBuf> {
        if let Ok(p) = std::env::var("PI_RUST_TUI_CHANGELOG") {
            let path = std::path::PathBuf::from(p);
            if path.is_file() {
                return Some(path);
            }
        }
        let bin = pi_shell_rs::rpc::resolve_binary();
        if let Ok(real) = std::fs::canonicalize(&bin) {
            let mut dir = real.parent().map(std::path::Path::to_path_buf);
            for _ in 0..8 {
                let d = dir?;
                let candidate = d.join("CHANGELOG.md");
                if candidate.is_file() {
                    return Some(candidate);
                }
                dir = d.parent().map(std::path::Path::to_path_buf);
            }
        }
        let repo = std::path::Path::new("pi/packages/coding-agent/CHANGELOG.md");
        if repo.is_file() {
            return Some(repo.to_path_buf());
        }
        None
    }

    /// 从 CHANGELOG 文本取最新条目：首个 `## ` 小节（无小节则整篇），
    /// 超过 60 行截断并标注。
    ///
    /// 输入: content — CHANGELOG.md 全文
    /// 输出: 最新条目的行列表（可为空）
    fn newest_changelog_lines(content: &str) -> Vec<String> {
        let mut lines = content.lines();
        let mut started = false;
        let mut out: Vec<String> = Vec::new();
        for line in lines.by_ref() {
            if !started {
                if line.starts_with("## ") {
                    started = true;
                    out.push(line.trim_start_matches('#').trim().to_string());
                }
                continue; // `# ` 标题行与前言跳过
            }
            if line.starts_with("## ") {
                break; // 下一个版本小节 → 最新条目结束
            }
            out.push(line.to_string());
        }
        if out.is_empty() {
            // 无 ## 结构：退化为整篇（统一走下方截断）
            out = content.lines().map(String::from).collect();
        }
        if out.len() > 60 {
            out.truncate(60);
            out.push("…（已截断，完整内容见 CHANGELOG.md）".into());
        }
        out
    }

    /// /changelog：读 pi 包内 CHANGELOG.md 最新条目渲染进消息区（逐行
    /// Notice）；文件缺失黄条提示（spec：复制与信息展示命令）。
    ///
    /// 输入: self — 应用状态
    /// 输出: 无返回值；副作用为追加本地通知条目或设置缺失提示
    fn cmd_changelog(&mut self) {
        self.log_event("slash", "changelog");
        let Some(path) = Self::resolve_changelog_path() else {
            self.notice = Some(("未找到 CHANGELOG.md（pi 包不完整？）".into(), Color::Yellow));
            return;
        };
        let Ok(content) = std::fs::read_to_string(&path) else {
            self.notice = Some(("CHANGELOG.md 读取失败".into(), Color::Yellow));
            return;
        };
        let body = Self::newest_changelog_lines(&content);
        if body.is_empty() {
            self.notice = Some(("No changelog entries found.".into(), Color::Yellow));
            return;
        }
        // 经 session 入口追加（design D7：直改 transcript 会漏脏标记 → stale 渲染）。
        self.state.push_notice("changelog", "── What's New ──".into());
        for line in body {
            self.state.push_notice("changelog", line);
        }
        self.notice = Some(("✓ changelog 已显示".into(), Color::Green));
    }

    /// 行首命令是否为已知**动态扩展命令**（压缩期立即发送判定，design D3）。
    ///
    /// 输入: message — 提交文本（trim 后）
    /// 输出: true = 命中缓存中 source=="extension" 的命令名
    fn is_dynamic_extension(&self, message: &str) -> bool {
        let Some(rest) = message.strip_prefix('/') else {
            return false;
        };
        let Some(name) = rest.split_whitespace().next() else {
            return false;
        };
        self.dynamic_commands
            .iter()
            .any(|c| c.source == "extension" && c.name == name)
    }

    /// 静默拉取动态斜杠命令（`get_commands`）与 skill 开关。
    /// 失败静默丢弃（缓存保持旧值/空——发现性数据不打扰用户，design D1）。
    ///
    /// 输入: commander/report_tx — 发送与回报通道；settings_path — 设置文件
    /// 输出: 无返回值；副作用为线程内成功时回报 CommandsFetched
    pub(crate) fn fetch_commands_quiet(
        commander: &CommandSender,
        report_tx: &Sender<UiEvent>,
        settings_path: std::path::PathBuf,
    ) {
        let report = report_tx.clone();
        let cmd = commander.clone();
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
            let data = cmd.send_command(
                serde_json::json!({"type": "get_commands"}),
                Duration::from_secs(15),
                ResponsePolicy::RequireSuccess,
            );
            if let Ok(data) = data {
                // skill 开关同次读取（事件携带，避免主线程再读文件）
                let enabled =
                    crate::app::settings_io::read_enable_skill_commands(&settings_path);
                let _ = report.send(UiEvent::CommandsFetched(
                    serde_json::json!({ "commands": data.get("commands").cloned().unwrap_or_default(), "skillEnabled": enabled }),
                ));
            }
            // Err → 静默（design D1）
        });
    }

    /// 启动 `/reload` 后台执行链（change reload-pi-resources-via-extension design D3）。
    ///
    /// 功能: 工作线程串行执行 ① 预检 `get_commands`（确认注入扩展的 `reload`
    ///       命令在列）→ ② 命中才发 `prompt "/reload"`（pi 侧 `ctx.reload()` 的
    ///       await 完成后才回 `disposition=handled`）→ ③ 重拉 `get_commands`；
    ///       最终回报一次 [`AsyncKind::ReloadFinished`]。预检未命中 MUST NOT 发
    ///       prompt（扩展缺席时该文本会被当普通消息发给模型，design D4 行 2）。
    /// 输入: commander — RPC 命令句柄；report_tx — 回报通道；settings_path — 设置
    ///       文件（skill 开关随重拉同次读取）；sessions_dir — 会话根（进提示文案）
    /// 输出: 无返回值；副作用为线程内发至多三条 RPC 并回报一次 ReloadFinished；
    ///       任何一步失败都以降级载荷回报（黄条文案），不 panic、不静默吞掉
    fn spawn_reload_chain(
        commander: &CommandSender,
        report_tx: &Sender<UiEvent>,
        settings_path: std::path::PathBuf,
        sessions_dir: std::path::PathBuf,
    ) {
        let report = report_tx.clone();
        let cmd = commander.clone();
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
            let sessions = sessions_dir.display().to_string();
            let report_result =
                |pi_reloaded: bool, degraded: Option<String>, commands: Option<serde_json::Value>| {
                    let _ = report.send(UiEvent::AsyncData {
                        kind: AsyncKind::ReloadFinished,
                        seq: 0,
                        data: serde_json::json!({
                            "piReloaded": pi_reloaded,
                            "degraded": degraded,
                            "commands": commands,
                            "sessionsDir": sessions,
                        }),
                    });
                };
            // ① 预检：注入扩展的 reload 命令必须在列
            let pre = cmd.send_command(
                serde_json::json!({"type": "get_commands"}),
                Duration::from_secs(15),
                ResponsePolicy::RequireSuccess,
            );
            let has_reload_cmd = pre.as_ref().is_ok_and(|data| {
                data.get("commands")
                    .and_then(|c| c.as_array())
                    .is_some_and(|list| {
                        list.iter().any(|c| {
                            c.get("name").and_then(|n| n.as_str()) == Some("reload")
                                && c.get("source").and_then(|s| s.as_str())
                                    == Some("extension")
                        })
                    })
            });
            if !has_reload_cmd {
                report_result(
                    false,
                    Some(
                        "pi 侧资源未重载（注入扩展的 reload 命令不可用），仅本地缓存已失效"
                            .into(),
                    ),
                    None,
                );
                return;
            }
            // ② 驱动 pi 核心全量重载（handled = ctx.reload() await 完成）
            let prompted = cmd.send_command(
                serde_json::json!({"type": "prompt", "message": "/reload"}),
                Duration::from_secs(30),
                ResponsePolicy::RequireSuccess,
            );
            let handled = prompted.as_ref().is_ok_and(|data| {
                data.get("disposition").and_then(|d| d.as_str()) == Some("handled")
            });
            if !handled {
                let reason = match &prompted {
                    Err(e) => e.to_string(),
                    Ok(data) => format!(
                        "disposition={}",
                        data.get("disposition")
                            .and_then(|d| d.as_str())
                            .unwrap_or("null")
                    ),
                };
                report_result(
                    false,
                    Some(format!("pi 侧重载未确认（{reason}），仅本地缓存已失效")),
                    None,
                );
                return;
            }
            // ③ 重拉动态命令（此刻 pi 侧快照已刷新）
            let again = cmd.send_command(
                serde_json::json!({"type": "get_commands"}),
                Duration::from_secs(15),
                ResponsePolicy::RequireSuccess,
            );
            match again {
                Ok(data) => {
                    let skill_enabled =
                        crate::app::settings_io::read_enable_skill_commands(&settings_path);
                    let commands = serde_json::json!({
                        "commands": data.get("commands").cloned().unwrap_or_default(),
                        "skillEnabled": skill_enabled,
                    });
                    report_result(true, None, Some(commands));
                }
                Err(e) => report_result(
                    true,
                    Some(format!("pi 资源已重载，但动态命令列表刷新失败（{e}），补全保持旧值")),
                    None,
                ),
            }
        });
    }

    /// 消费 get_commands：解析为动态命令缓存（坏项跳过、不 panic）。
    ///
    /// 输入: data — {commands:[{name,description,source}], skillEnabled}
    /// 输出: 无返回值；副作用为回填 dynamic_commands 与开关
    pub(crate) fn apply_commands_fetched(&mut self, data: &serde_json::Value) {
        let list = data
            .get("commands")
            .and_then(|c| c.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|c| {
                        Some(crate::app::autocomplete::DynamicCommand {
                            name: c.get("name").and_then(|n| n.as_str())?.to_string(),
                            description: c
                                .get("description")
                                .and_then(|d| d.as_str())
                                .unwrap_or("")
                                .to_string(),
                            source: c
                                .get("source")
                                .and_then(|x| x.as_str())
                                .unwrap_or("extension")
                                .to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.dynamic_commands = list;
        self.skill_commands_enabled = data
            .get("skillEnabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        self.log_event(
            "async",
            &format!(
                "commands fetched: {} dynamic, skill={}",
                self.dynamic_commands.len(),
                self.skill_commands_enabled
            ),
        );
    }

    /// 消费 `/reload` 执行链回报：按 design D4 结果矩阵设置提示条，重载成功
    /// 且回带列表时回填动态命令缓存。
    ///
    /// 输入: data — {piReloaded, degraded, commands, sessionsDir}
    ///       （`spawn_reload_chain` 产出）
    /// 输出: 无返回值；副作用为 notice（绿=全量完成；黄=如实降级文案）与
    ///       （commands 非 null 时）dynamic_commands/skill 开关回填
    fn apply_reload_finished(&mut self, data: &serde_json::Value) {
        let pi_reloaded = data
            .get("piReloaded")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let degraded = data.get("degraded").and_then(|v| v.as_str());
        let sessions = data
            .get("sessionsDir")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if let Some(commands) = data.get("commands")
            && !commands.is_null()
        {
            self.apply_commands_fetched(commands);
        }
        self.notice = Some(match (pi_reloaded, degraded) {
            (true, None) => (
                format!(
                    "✓ 配置已重新加载（pi 资源已重载：skills/扩展/提示模板；sessions: {sessions}）"
                ),
                Color::Green,
            ),
            (_, Some(reason)) => (
                format!("{reason}（sessions: {sessions}）"),
                Color::Yellow,
            ),
            // 防御分支：未重载又没给降级文案——同样不得声称完成
            (false, None) => (
                "重载结果缺失（未确认），仅本地缓存已失效".to_string(),
                Color::Yellow,
            ),
        });
        self.log_event(
            "async",
            &format!("reload finished: pi_reloaded={pi_reloaded} degraded={degraded:?}"),
        );
    }

    /// /reload：空闲时本地缓存失效并启动 pi 侧重载执行链（预检 → prompt 驱动
    /// `ctx.reload()` → 重拉动态命令）；提示条在执行链回报
    /// [`AsyncKind::ReloadFinished`] 后按 design D4 结果矩阵如实设置——
    /// 分发瞬间不预设成功文案；流式/压缩中黄条拒绝（spec：配置重读）。
    ///
    /// 输入: self — 应用状态；commander/report_tx — RPC 句柄与回报通道
    /// 输出: 无返回值；副作用为本地参数缓存复位 + 后台执行链启动 + 清旧提示条
    fn cmd_reload(&mut self, commander: &CommandSender, report_tx: &Sender<UiEvent>) {
        self.log_event("slash", "reload");
        if self.state.phase == Phase::Streaming {
            self.notice = Some(("等待当前响应完成后再 reload".into(), Color::Yellow));
            return;
        }
        if self.state.compacting {
            self.notice = Some(("等待压缩完成后再 reload".into(), Color::Yellow));
            return;
        }
        // 重读会话目录设置（resolve_sessions_dir 每次现算，此处使其立即
        // 生效的可见动作是：参数补全缓存失效，下次 /model / /thinking 重拉）
        self.models_cache.clear();
        self.levels_cache.clear();
        self.models_requested = false;
        self.levels_requested = false;
        let dir = crate::app::sessions::resolve_sessions_dir();
        self.log_event("slash", &format!("reload sessions_dir={}", dir.display()));
        // 结果未到先清旧提示：文案必须与最终结果一致（design D4），不预设成功
        self.notice = None;
        let settings_path = self.settings_path();
        Self::spawn_reload_chain(commander, report_tx, settings_path, dir);
    }

    /// trust.json 路径（对齐 pi `~/.pi/agent/trust.json`）。
    ///
    /// 输入: 无（读 HOME）
    /// 输出: 文件路径
    fn trust_file_path() -> std::path::PathBuf {
        // 测试可用专用 env 覆盖（避免并行测试改 HOME 造成路径竞态）
        if let Ok(p) = std::env::var("PI_RUST_TUI_TRUST_FILE") {
            return std::path::PathBuf::from(p);
        }
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        std::path::Path::new(&home).join(".pi/agent/trust.json")
    }

    /// 读取 trust.json 为 (key → decision) 映射；缺失返回空、损坏返回
    /// 空并由调用方提示（pi 侧损坏会抛错，我们降级不崩溃）。
    ///
    /// 输入: path — trust.json 路径
    /// 输出: 规范化的 JSON 对象（非对象视为无效 → 空）
    fn read_trust_file(path: &std::path::Path) -> serde_json::Map<String, serde_json::Value> {
        let Ok(text) = std::fs::read_to_string(path) else {
            return serde_json::Map::new();
        };
        match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(serde_json::Value::Object(map)) => map,
            _ => serde_json::Map::new(),
        }
    }

    /// 写回 trust.json（原子写：tmp + rename，父目录自动创建）。
    ///
    /// 输入: path — 文件路径；map — 完整映射
    /// 输出: Ok(()) / Err(写入失败)
    fn write_trust_file(
        path: &std::path::Path,
        map: &serde_json::Map<String, serde_json::Value>,
    ) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(map).unwrap_or_default())?;
        std::fs::rename(&tmp, path)
    }

    /// 当前 cwd 的规范化键（对齐 pi normalizeCwd：canonicalize 解析软链）。
    ///
    /// 输入: 无
    /// 输出: 规范化路径字符串
    fn current_cwd_key() -> String {
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        std::fs::canonicalize(&cwd)
            .unwrap_or(cwd)
            .to_string_lossy()
            .to_string()
    }

    /// /export [路径]：无参/`.jsonl` 复制当前会话文件（默认
    /// `<cwd>/session-<id>.jsonl`）；非 `.jsonl` 走 export_html RPC。
    /// 无会话文件红条（spec：会话导出）。
    ///
    /// 输入: args — 输出路径（可空）；commander/report_tx — 发送与回报
    /// 输出: 无返回值；副作用为复制文件或异步导出 HTML
    fn cmd_export(&mut self, args: &str, commander: &CommandSender, report_tx: &Sender<UiEvent>) {
        self.log_event("slash", &format!("export: {args}"));
        let Some(src) = self.session_file.clone() else {
            self.notice = Some(("无当前会话文件可导出".into(), Color::Red));
            return;
        };
        let src_path = std::path::Path::new(&src);
        if !src_path.is_file() {
            self.notice = Some((format!("会话文件不存在: {src}"), Color::Red));
            return;
        }
        let target = if args.is_empty() {
            Self::default_export_path(&src, &std::env::current_dir().unwrap_or_default())
        } else {
            std::path::PathBuf::from(args)
        };
        let target_str = target.to_string_lossy().to_string();
        if args.is_empty() || target_str.ends_with(".jsonl") {
            match std::fs::copy(src_path, &target) {
                Ok(n) => {
                    self.notice = Some((
                        format!("✓ 已导出 {} 字节 → {}", n, target.display()),
                        Color::Green,
                    ));
                    self.log_event("slash", &format!("export jsonl → {}", target.display()));
                }
                Err(e) => {
                    self.notice = Some((format!("Failed to export session: {e}"), Color::Red));
                }
            }
        } else {
            // HTML（或其它扩展名，对齐 pi：非 jsonl 即 HTML）
            Self::spawn_async(
                commander,
                report_tx,
                serde_json::json!({"type": "export_html", "outputPath": target_str}),
                AsyncKind::ExportDone,
                0,
                None,
            );
        }
    }

    /// 默认导出路径：`<cwd>/session-<sessionId>.jsonl`（id 取会话文件名
    /// `ts_sessionId.jsonl` 的第二段，缺失则 `export`）。
    ///
    /// 输入: session_file — 当前会话文件路径；cwd — 输出目录
    /// 输出: 默认导出文件路径
    fn default_export_path(session_file: &str, cwd: &std::path::Path) -> std::path::PathBuf {
        let stem = std::path::Path::new(session_file)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let sid = stem.split('_').nth(1).unwrap_or("export");
        cwd.join(format!("session-{sid}.jsonl"))
    }

    /// /import <路径>：无参显示用法；带参校验（存在、.jsonl、首行可解析）
    /// 后弹二次确认（复制与切换在确认后）；校验失败红条、不开浮层。
    ///
    /// 输入: args — 源 jsonl 路径；self — 置确认浮层
    /// 输出: 无返回值
    fn cmd_import(&mut self, args: &str) {
        self.log_event("slash", &format!("import: {args}"));
        if args.is_empty() {
            self.notice = Some(("Usage: /import <path.jsonl>".into(), Color::Yellow));
            return;
        }
        let src = std::path::Path::new(args);
        if !args.ends_with(".jsonl") || !src.is_file() {
            self.notice = Some((format!("源文件不存在或非 .jsonl: {args}"), Color::Red));
            return;
        }
        if crate::app::sessions::parse_session_file(src).is_none() {
            self.notice = Some((format!("源文件非法（首行非 JSON）: {args}"), Color::Red));
            return;
        }
        self.overlay = Some(Overlay::ImportConfirm {
            path: args.to_string(),
            cursor: 0,
        });
    }

    /// 执行导入（确认后）：校验源文件（存在、.jsonl、首行可解析）→ 复制进
    /// 当前项目会话目录 → 切换链重建；任一步失败仅提示、不改状态。
    ///
    /// 输入: source — 源 jsonl 路径；commander/report_tx — 发送与回报
    /// 输出: 无返回值
    fn apply_import(&mut self, source: &str, commander: &CommandSender, report_tx: &Sender<UiEvent>) {
        let src = std::path::Path::new(source);
        if !source.ends_with(".jsonl") || !src.is_file() {
            self.notice = Some((format!("导入失败：源文件不存在或非 .jsonl: {source}"), Color::Red));
            return;
        }
        if crate::app::sessions::parse_session_file(src).is_none() {
            self.notice = Some((format!("导入失败：文件非法（首行非 JSON）: {source}"), Color::Red));
            return;
        }
        let (dir, _) = match self.session_cwd() {
            Some(cwd) => crate::app::sessions::project_sessions_dir_at(cwd),
            None => crate::app::sessions::project_sessions_dir(),
        };
        let file_name = src.file_name().expect("文件名已校验");
        let dest = dir.join(file_name);
        // 源已在项目会话目录：跳过自拷贝（fs::copy 同文件会截断），直接切换
        let src_real = std::fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
        let dest_real = std::fs::canonicalize(&dest).unwrap_or(dest.clone());
        if src_real == dest_real {
            self.log_event("slash", "import: source already in project dir, skip copy");
        } else if let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::copy(src, &dest)) {
            self.notice = Some((format!("导入失败: {e}"), Color::Red));
            return;
        } else {
            self.log_event("slash", &format!("import copy → {}", dest.display()));
        }
        // 切换到导入的会话（复用统一切换链：get_state + get_messages 重建）
        Self::spawn_session_chain(
            commander,
            report_tx,
            serde_json::json!({"type": "switch_session", "sessionPath": dest.to_string_lossy()}),
            "import",
            Some("✓ 已导入并切换"),
        );
    }

    /// /scoped-models：打开只读模型范围浮层（loading → get_available_models）。
    ///
    /// 输入: commander/report_tx — 发送与回报通道
    /// 输出: 无返回值；副作用为置 ScopedModels 浮层并异步拉列表
    fn open_scoped_models(&mut self, commander: &CommandSender, report_tx: &Sender<UiEvent>) {
        self.log_event("slash", "scoped-models");
        self.overlay_seq += 1;
        let seq = self.overlay_seq;
        self.overlay = Some(Overlay::ScopedModels {
            models: vec![],
            loading: true,
            seq,
            cursor: 0,
        });
        Self::spawn_async(
            commander,
            report_tx,
            serde_json::json!({"type": "get_available_models"}),
            AsyncKind::ScopedModels,
            seq,
            None,
        );
    }

    /// 双击 Esc 判定（对齐 pi `onEscape`）：动作非 none 且输入为空时，
    /// 500ms 内第二次空闲 Esc 触发（tree/fork → 打开会话树，none → 不动作）；
    /// 首次只记录时间戳，触发后复位。非空输入的 Esc 不触发也不刷新窗口。
    ///
    /// 输入: commander/report_tx — 打开会话树需要的通道
    /// 输出: 无返回值；副作用为开树或记录时间戳（含日志）
    fn handle_double_escape(&mut self, commander: &CommandSender, report_tx: &Sender<UiEvent>) {
        use crate::app::settings_io::DoubleEscapeAction;
        let action =
            crate::app::settings_io::read_double_escape_action(&self.settings_path());
        if action == DoubleEscapeAction::None {
            // pi：action=none 时连窗口都不追踪
            self.log_event("key", "esc (double-escape disabled)");
            return;
        }
        // 仅空（含全空白）输入参与窗口——对齐 pi 的 empty editor 条件
        if self.can_submit() {
            return;
        }
        let now = std::time::Instant::now();
        let triggered = match self.last_escape {
            Some(prev) if now.duration_since(prev).as_millis() < 500 => {
                self.last_escape = None; // 触发后复位（pi: lastEscapeTime = 0）
                true
            }
            _ => {
                self.last_escape = Some(now);
                false
            }
        };
        if !triggered {
            self.log_event("key", "esc (first of double)");
            return;
        }
        self.log_event("key", &format!("double-esc → {action:?}"));
        // fork = 树（沿用 /fork 的既有简化，design D4）
        self.open_tree(commander, report_tx);
    }

    /// 本 App 使用的设置文件路径（测试可注入覆盖）。
    ///
    /// 输入: self — 应用状态
    /// 输出: settings.json 路径
    pub(crate) fn settings_path(&self) -> std::path::PathBuf {
        self.settings_path
            .clone()
            .unwrap_or_else(crate::app::settings_io::settings_file_path)
    }

    /// /settings：打开简化设置浮层（loading → get_state 回填开关与模型）。
    ///
    /// 输入: commander/report_tx — 发送与回报通道
    /// 输出: 无返回值；副作用为置 Settings 浮层并异步拉 get_state
    fn open_settings(&mut self, commander: &CommandSender, report_tx: &Sender<UiEvent>) {
        self.log_event("slash", "settings");
        self.overlay_seq += 1;
        let seq = self.overlay_seq;
        let double_esc = Some(
            crate::app::settings_io::read_double_escape_action(&self.settings_path())
                .as_str()
                .to_string(),
        );
        self.overlay = Some(Overlay::Settings {
            cursor: 0,
            loading: true,
            seq,
            auto_compaction: None,
            auto_retry: None,
            double_esc,
            model: None,
            // Theme 行仅 GPUI 表面开（TUI 无主题能力，行为不变）。
            theme_row: self.surface == SurfaceKind::Gpui,
        });
        Self::spawn_async(
            commander,
            report_tx,
            serde_json::json!({"type": "get_state"}),
            AsyncKind::SettingsState,
            seq,
            None,
        );
    }

    /// 应用设置浮层选中项：0 = autoCompact、1 = autoRetry（翻转并发送）。
    ///
    /// 输入: overlay — 当前浮层（读开关状态）；idx — 行号；
    ///       commander/report_tx — 发送与回报
    /// 输出: 无返回值；副作用为发送 set_auto_* 并更新浮层状态
    fn apply_settings(
        &mut self,
        overlay: &mut Overlay,
        idx: usize,
        commander: &CommandSender,
        report_tx: &Sender<UiEvent>,
    ) {
        let Overlay::Settings {
            auto_compaction,
            auto_retry,
            double_esc,
            theme_row,
            ..
        } = overlay
        else {
            return;
        };
        match idx {
            0 => {
                let next = !auto_compaction.unwrap_or(false);
                *auto_compaction = Some(next);
                // 本地同步翻转（状态行 `(auto)` 即时生效，不等下一次 get_state）。
                self.state.auto_compaction = Some(next);
                Self::spawn_async(
                    commander,
                    report_tx,
                    serde_json::json!({"type": "set_auto_compaction", "enabled": next}),
                    AsyncKind::CommandDone,
                    0,
                    None,
                );
                self.log_event("slash", &format!("settings auto_compaction={next}"));
            }
            1 => {
                let next = !auto_retry.unwrap_or(false);
                *auto_retry = Some(next);
                Self::spawn_async(
                    commander,
                    report_tx,
                    serde_json::json!({"type": "set_auto_retry", "enabled": next}),
                    AsyncKind::CommandDone,
                    0,
                    None,
                );
                self.log_event("slash", &format!("settings auto_retry={next}"));
            }
            2 => {
                // doubleEsc：tree→fork→none 循环并写回 settings.json（立即生效）
                use crate::app::settings_io::{self, DoubleEscapeAction};
                let path = self.settings_path();
                let current = DoubleEscapeAction::parse(double_esc.as_deref().unwrap_or(""))
                    .unwrap_or(DoubleEscapeAction::Tree);
                let next = current.next();
                match settings_io::write_double_escape_action(&path, next) {
                    Ok(()) => {
                        *double_esc = Some(next.as_str().to_string());
                        self.log_event("slash", &format!("settings doubleEsc={next:?}"));
                    }
                    Err(e) => {
                        // 写失败：红条 + 行值回读文件（不显示未生效值）
                        self.notice = Some((format!("doubleEsc 写入失败: {e}"), Color::Red));
                        *double_esc =
                            Some(settings_io::read_double_escape_action(&path).as_str().to_string());
                    }
                }
            }
            3 if *theme_row => {
                // Theme 行（GPUI 专属）：循环请求回流 GPUI 泵应用；
                // A3 不落盘——本处不写 settings.json。
                let _ = report_tx.send(UiEvent::ThemeCycle);
                self.log_event("slash", "settings theme cycle");
            }
            _ => {}
        }
    }

    /// /trust：读当前项目的信任记录并打开决策浮层（Enter 应用）。
    ///
    /// 输入: self — 应用状态
    /// 输出: 无返回值；副作用为置 Trust 浮层
    fn open_trust(&mut self) {
        self.log_event("slash", "trust");
        let path = Self::trust_file_path();
        let map = Self::read_trust_file(&path);
        let key = Self::current_cwd_key();
        let current = map.get(&key).and_then(|v| v.as_bool());
        self.overlay = Some(Overlay::Trust { cursor: 0, current });
    }

    /// 应用信任决策：idx 0 = 信任（true）、1 = 清除（删除键）。
    ///
    /// 输入: idx — 浮层选中项
    /// 输出: 无返回值；副作用为写回 trust.json 与提示
    fn apply_trust(&mut self, idx: usize) {
        let path = Self::trust_file_path();
        let mut map = Self::read_trust_file(&path);
        let key = Self::current_cwd_key();
        match idx {
            0 => {
                map.insert(key.clone(), serde_json::Value::Bool(true));
                match Self::write_trust_file(&path, &map) {
                    Ok(()) => {
                        self.notice = Some((format!("✓ 已信任 {key}"), Color::Green));
                        self.log_event("slash", &format!("trust set {key}"));
                    }
                    Err(e) => {
                        self.notice = Some((format!("信任写入失败: {e}"), Color::Red));
                    }
                }
            }
            1 => {
                map.remove(&key);
                match Self::write_trust_file(&path, &map) {
                    Ok(()) => {
                        self.notice = Some(("✓ 已清除信任记录".into(), Color::Green));
                        self.log_event("slash", &format!("trust clear {key}"));
                    }
                    Err(e) => {
                        self.notice = Some((format!("信任写入失败: {e}"), Color::Red));
                    }
                }
            }
            _ => {}
        }
    }

    /// /hotkeys：打开键位表浮层（数据见 overlay::hotkeys_rows）。
    ///
    /// 输入: self — 应用状态
    /// 输出: 无返回值；副作用为置 Hotkeys 浮层
    fn open_hotkeys(&mut self) {
        self.log_event("slash", "hotkeys");
        self.overlay = Some(Overlay::Hotkeys { cursor: 0 });
    }

    /// 桩命令：本地拦截后给出黄条原因提示（/share /bug 网络上报类、
    /// /login /logout 交互登录类），不发送任何命令。
    ///
    /// 输入: name — 命令名（不含 `/`）
    /// 输出: 无返回值；副作用为设置黄色通知（spec：未支持命令提示桩）
    fn cmd_stub(&mut self, name: &str) {
        let reason = match name {
            "share" => "暂不支持：/share 需要网络上报（Radius artifact / GitHub gist）",
            "bug" => "暂不支持：/bug 需要网络上报到 Pi 开发者",
            "login" => "未实现交互式登录（依赖 ~/.pi/agent/auth.json 预登录）",
            "logout" => "未实现交互式登录（移除凭据请直接编辑 auth.json）",
            _ => "暂不支持",
        };
        self.log_event("slash", &format!("stub {name}: {reason}"));
        self.notice = Some((format!("🚫 {reason}"), Color::Yellow));
    }

    /// /quit：置退出标志并清空输入。
    ///
    /// 输入: 无
    /// 输出: 无返回值；副作用为 should_quit=true、输入清空
    fn cmd_quit(&mut self) {
        self.editor.replace("");
        self.should_quit = true;
    }

    /// /name <名称>：发送 set_session_name（无参时提示用法，不发送）。
    ///
    /// 输入: args — 命令参数原文（已 trim）；commander/report_tx — 发送与回报
    /// 输出: 无返回值；有参异步发命令并清空输入，无参显示用法提示
    fn cmd_set_name(
        &mut self,
        args: &str,
        commander: &CommandSender,
        report_tx: &Sender<UiEvent>,
    ) {
        if args.is_empty() {
            self.notice = Some(("用法: /name <名称>".to_string(), Color::Yellow));
            self.editor.replace("");
            return;
        }
        let name = args.to_string();
        self.editor.replace("");
        self.log_event("slash", &format!("set_session_name: {name}"));
        Self::spawn_async(
            commander,
            report_tx,
            serde_json::json!({"type": "set_session_name", "name": name}),
            AsyncKind::CommandDone,
            0,
            None,
        );
    }

    /// 判断按键是否应触发动作：Release（键抬起）不触发。
    ///
    /// 功能: handle_key 的入口闸门（纯逻辑，无 TTY 可测）。
    /// 为什么需要: Windows 控制台为每次按键同时投递 key-down/key-up 记录，
    ///   crossterm 0.29 把 key-up 解析成 Release；放行则一次按键触发两次
    ///   （事件翻译层已丢一次，这里是 embed 宿主注入路径的兜底）。
    /// 输入: key — 待判定的按键
    /// 输出: Press/Repeat → true（继续处理）；Release → false（直接忽略）
    fn key_triggers_action(key: &KeyEvent) -> bool {
        key.kind != KeyEventKind::Release
    }

    /// 应用一条核心会话事件（事件循环 `UiEvent::Rpc` 分支的等价入口）。
    ///
    /// 功能: `extension_ui_request` → App 层分发（4 对话入浮层队列）；
    ///       非扩展请求 → session 归约；`compaction_end` 边沿 → 补发压缩期
    ///       排队提交（与 ratatui `UiEvent::Rpc` 分支同源）；
    /// 输入: raw — pi 推送的事件 JSON；commander/report_tx — 排队补发通道；
    /// 输出: 无返回值；副作用为状态推进、浮层入队、可能的异步补发。
    // ratatui `UiEvent::Rpc` 臂与 GPUI 事件泵的双前端共用入口；
    // 默认构建同样引用，不得加 feature 门（曾因门与调用点失配致列 A 编译失败）。
    pub(crate) fn apply_core_event(
        &mut self,
        raw: &serde_json::Value,
        commander: &CommandSender,
        report_tx: &Sender<UiEvent>,
    ) {
        if raw.get("type").and_then(|t| t.as_str()) == Some("extension_ui_request") {
            // 扩展 UI 请求走 App 层分发，不进 session 归约（浮层渲染已
            // 落地——add-gpui-overlays D5：不再跳过，否则扩展对话无入口）。
            self.handle_extension_request(raw);
            return;
        }
        self.state.handle(raw);
        if raw.get("type").and_then(|t| t.as_str()) == Some("compaction_end") {
            self.flush_compact_queue(commander, report_tx);
        }
        // 预览触发/清理钩子（task3.1/3.2，与 TUI UiEvent::Rpc 臂同源）。
        self.after_session_event(raw, report_tx);
        // 状态行 stats 刷新边沿（spec「状态行 stats 刷新时机」，两前端同源）。
        self.on_stats_event(raw, commander, report_tx);
    }

    /// 状态栏扩展状态段文本（design D2）：所有状态格按 key 字母序以空格
    /// 拼接，对齐 pi footer 的 `sortedStatuses.join(" ")`。
    ///
    /// 输入: 无（读 self.status_texts）；
    /// 输出: Some(拼接文本)（至少一格非空时）；全空（无格或全为空串）为 None。
    fn status_text_joined(&self) -> Option<String> {
        let joined = self
            .status_texts
            .values()
            .filter(|v| !v.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(" ");
        if joined.is_empty() { None } else { Some(joined) }
    }

    /// 状态行左段内容（GPUI 前端渲染入口，task 5.3）：与 ratatui
    /// `render_header` 同源的 `view::header_line` 装配 → 中性行 → 按列
    /// cell 截断（与 ratatui 视口裁剪同口径）；瞬时提示不入左段（由
    /// status_bar 右槽单独渲染）。
    ///
    /// 输入: width — 视口列数（cell）；
    /// 输出: 单条中性屏行（phase · 会话名 · thinking · model · 用量/费用 ·
    ///       状态文本，超出 width 按 cell 截断）。
    #[cfg(feature = "gpui-support")] // 仅 GPUI 前端入口；默认构建不引入死代码
    pub(crate) fn status_grid_line(&self, width: u16) -> wrap::GridLine {
        let status = self.status_text_joined();
        let line = crate::app::view::header_line(
            &self.state,
            self.wait.as_ref().map(|w| w.wait_id.as_str()),
            None,
            status.as_deref(),
            width,
        );
        let mut grid = wrap::GridLine::from(&line);
        wrap::truncate_grid_width(&mut grid, width as usize);
        grid
    }

    /// 队列条中性行（GPUI 前端渲染入口，task 3.2）：复用 `view::queue_lines`
    /// 同源输出（`[queued]`/`[steer]`/`[queue]` 前缀、最多 2 行 + `… N more`）。
    ///
    /// 输入: 无（读会话 steering/follow_up 队列 + 本地 compact_queue）；
    /// 输出: 中性屏行序列；空队列给空 vec（渲染端不占位）。
    #[cfg(feature = "gpui-support")] // 仅 GPUI 前端入口；默认构建不引入死代码
    pub(crate) fn queue_grid_lines(&self) -> Vec<wrap::GridLine> {
        crate::app::view::queue_lines(&self.state, &self.compact_queue)
            .iter()
            .map(wrap::GridLine::from)
            .collect()
    }

    /// extension widget 行（GPUI 渲染入口，task 3.3）：`setWidget` 写入的
    /// 编辑器上方行（空 = 隐藏；null/缺失经 `handle_extension_request`
    /// 清空，主规格 tui-app「setWidget 显示与清除」）。
    ///
    /// 输入: 无（读 self.widget_lines）；
    /// 输出: 行切片（空 = 渲染端不占位）。
    #[cfg(feature = "gpui-support")] // 仅 GPUI 前端入口；默认构建不引入死代码
    pub(crate) fn widget_lines(&self) -> &[String] {
        &self.widget_lines
    }

    /// 处理一个按键：先做纯意图映射，再应用状态，最后按需走命令通道。
    ///
    /// 输入: key — 原始按键；commander/report_tx — 发送 prompt/abort 所需
    /// 输出: 无返回值；副作用为更新输入/标志/退出或异步发命令
    pub(crate) fn handle_key(
        &mut self,
        key: KeyEvent,
        commander: &CommandSender,
        report_tx: &Sender<UiEvent>,
    ) {
        if !Self::key_triggers_action(&key) {
            return;
        }
        // ctrl+c 全局优先（浮层之下也生效）：单击清空输入，500ms 内双击退出。
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.handle_ctrl_c();
            self.completion.close(); // 输入被清空，菜单随之失效
            return;
        }

        // 意图先行算出（纯函数）：等待闸门要在浮层/补全消费之前拦截，
        // 否则浮层先吞键、闸门永远够不着（design D5）。
        let intent = Self::key_intent(key, self.state.phase == Phase::Streaming);

        // 等待/接管闸门（add-session-wait Q1=c 全禁；`add-host-session-api` D4
        // 合流）：仅放行滚动与退出/中止，其余（编辑/提交/斜杠/浮层/选择器/
        // 补全/双击 Esc）一律拦下并给黄条——两个触发源共用同一白名单。
        if (self.wait.is_some() || self.input_locked)
            && !Self::wait_gate_allows(intent, self.editor.is_empty())
        {
            let msg = match &self.wait {
                Some(w) => {
                    format!("等待反馈中（{}）：输入已禁用，滚动/退出仍可用", w.wait_id)
                }
                None => "由业务接管中：输入已禁用，滚动/退出仍可用".to_string(),
            };
            self.notice = Some((msg, Color::Yellow));
            self.log_event("key", "wait gate blocked");
            return;
        }

        // 浮层优先消费按键（含关闭/应用），绝不落入主键位表。
        if let Some(mut overlay) = self.overlay.take() {
            match overlay_key(&mut overlay, key) {
                OverlayOutcome::Handled => {
                    self.overlay = Some(overlay);
                }
                OverlayOutcome::Close { reply } => {
                    self.log_event("overlay", "closed");
                    if let Some(reply) = reply {
                        self.send_reply(&reply, commander, report_tx);
                    }
                    self.close_overlay();
                }
                OverlayOutcome::Apply(idx) => {
                    self.log_event("overlay", &format!("apply #{idx}"));
                    self.apply_overlay(&mut overlay, idx, commander, report_tx);
                    self.close_overlay();
                }
                OverlayOutcome::Toggle(idx) => {
                    self.log_event("overlay", &format!("toggle #{idx}"));
                    // 设置类切换：应用后保持浮层打开（改动写回同一个浮层值）
                    let mut o = overlay;
                    self.apply_overlay(&mut o, idx, commander, report_tx);
                    self.overlay = Some(o);
                }
                OverlayOutcome::Delete(idx) => {
                    self.log_event("overlay", &format!("delete #{idx}"));
                    self.request_delete_session(&overlay, idx, report_tx);
                    // 浮层保持打开等待异步刷新，确认态复位
                    let mut o = overlay;
                    if let Overlay::SessionSelect { confirming, .. } = &mut o {
                        *confirming = false;
                    }
                    self.overlay = Some(o);
                }
            }
            self.refresh_completion();
            return;
        }

        // 补全菜单打开时优先消费导航/应用键（spec：菜单键位与应用）。
        // 各消费键直接 return——天然跳过函数末尾的补全重算（Tab 应用后
        // 保持菜单关闭，等下次输入再开）。
        if self.completion.open
            && (key.modifiers == KeyModifiers::NONE || key.modifiers == KeyModifiers::SHIFT)
        {
            match key.code {
                KeyCode::Up => {
                    self.completion_move(-1);
                    return;
                }
                KeyCode::Down => {
                    self.completion_move(1);
                    return;
                }
                KeyCode::PageUp => {
                    self.completion_move(-5);
                    return;
                }
                KeyCode::PageDown => {
                    self.completion_move(5);
                    return;
                }
                KeyCode::Esc => {
                    // spec：Esc 只关菜单，不清输入不提交
                    self.completion.close();
                    return;
                }
                KeyCode::Tab => {
                    // spec：Tab 应用补全后关菜单（不触发提交）；return 即跳过重算
                    self.apply_completion_selection();
                    return;
                }
                KeyCode::Enter if key.modifiers == KeyModifiers::NONE => {
                    // P1（design D6）：Command/Argument 应用后继续 fall-through
                    // 提交（现状）；AtFile/Path 只应用不提交（spec：回车只应用
                    // 不提交，对齐 pi 非 `/` 前缀分支）
                    let submit_after = matches!(
                        self.completion.kind,
                        Some(
                            autocomplete::CompletionKind::Command
                                | autocomplete::CompletionKind::Argument(_)
                        )
                    );
                    self.apply_completion_selection();
                    if !submit_after {
                        return;
                    }
                }
                _ => {}
            }
        }

        // Tab 强制路径补全（spec：Tab 触发与 token 提取；design D2/D5）：斜杠
        // 上下文（trim 后 `/` 起始且无空白）不触发（斜杠菜单由 slash-autocomplete
        // 负责）；其余一次性开启/单条直插后返回（跳过末尾重算，与菜单消费键同构）
        if intent == KeyIntent::ForcePath {
            if !is_slash_cmd_context(&self.cursor_text_before()) {
                match self.open_path_completion(true, true) {
                    PathOpen::Menu(state) => self.completion = state,
                    PathOpen::Applied | PathOpen::None => {}
                }
            }
            return;
        }

        // 消息区滚动/跳转（spec：整页回看 + 提示跳转/顶底/半页；design
        // D5）：菜单位置已在上方消费块处理（含 shift+PageUp 整页）、浮层在
        // overlay_key 吞键，此处仅菜单/浮层关闭时到达；滚动不影响输入，
        // 跳过末尾重算直接返回。
        let scroll_top_before = self.scroll.top;
        let scrolled = match intent {
            KeyIntent::ScrollPage(dir) => {
                if dir < 0 {
                    self.scroll.page_up();
                } else {
                    self.scroll.page_down();
                }
                true
            }
            KeyIntent::ScrollHalfPage(dir) => {
                // 半页 = 页长一半、至少 1 行（design D5：复用行数滚动，
                // 零新滚动 API——up 打断跟随、down 交给 absorb 判恢复）。
                let half = (self.scroll.page() / 2).max(1);
                if dir < 0 {
                    self.scroll.scroll_up_lines(half);
                } else {
                    self.scroll.scroll_down_lines(half);
                }
                true
            }
            KeyIntent::JumpPrompt(dir) => {
                // 上帧命中表里的消息起点绝对行（design D1）→ 纯函数目标
                // → set_top_abs（clamp + 端点恢复跟随，design D2/D5）。
                let starts: Vec<usize> = self
                    .card_hits
                    .iter()
                    .filter_map(|h| match h.kind {
                        wrap::HitKind::MessageStart(_) => Some(h.start),
                        _ => None,
                    })
                    .collect();
                let max_top = self
                    .scroll
                    .content_len
                    .saturating_sub(self.scroll.viewport as usize);
                let target = prompt_jump_target(&starts, self.scroll.top, max_top, dir);
                self.scroll.set_top_abs(target);
                true
            }
            KeyIntent::ScrollTop => {
                self.scroll.set_top_abs(0);
                true
            }
            KeyIntent::ScrollBottom => {
                self.scroll.set_top_abs(self.scroll.content_len);
                true
            }
            _ => false,
        };
        if scrolled {
            // 滚动移动才点亮滚动条（design D5，对齐 pi moved!==0 才 mark）。
            if self.scroll.top != scroll_top_before {
                self.mark_scroll_activity();
            }
            return;
        }

        // 空闲 Esc：双击判定（spec：双击 Esc 动作）。浮层/补全的 Esc 已在前序
        // 分支消费（优先且不计入窗口），流式 Esc 走 Abort 不落此分支。
        if key.code == KeyCode::Esc && key.modifiers == KeyModifiers::NONE && intent == KeyIntent::Ignore
        {
            // bash 运行中：中止执行（含非空输入；对齐 pi 的 onEscape 次序，
            // 优先于双击判定且不计入双击窗口）
            if self.state.bash_running {
                self.log_event("key", "esc → abort_bash");
                let cmd = commander.clone();
                crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
                    // 中止失败容忍：原 bash 请求会正常返回结果
                    let _ = cmd.send_command(
                        serde_json::json!({"type": "abort_bash"}),
                        Duration::from_secs(10),
                        ResponsePolicy::RequireSuccess,
                    );
                });
                return;
            }
            self.handle_double_escape(commander, report_tx);
            return;
        }
        match self.apply_intent(key, intent) {
            Some(KeyIntent::Submit) => self.submit_as(commander, report_tx, "prompt"),
            Some(KeyIntent::SendFollowUp) => {
                // 流式排队 follow_up；空闲时对齐 pi：alt+enter 等同普通回车
                if self.state.phase == Phase::Streaming {
                    self.submit_as(commander, report_tx, "follow_up");
                } else {
                    self.submit_as(commander, report_tx, "prompt");
                }
            }
            Some(KeyIntent::Abort) => self.request_abort_and_restore(commander, report_tx),
            Some(KeyIntent::Dequeue) => self.request_dequeue(commander, report_tx),
            Some(KeyIntent::OpenModelSelect) => self.open_model_select(commander, report_tx),
            Some(KeyIntent::OpenThinkingSelect) => {
                self.open_thinking_select(commander, report_tx)
            }
            Some(KeyIntent::CycleModelNext) => {
                Self::spawn_async(
                    commander,
                    report_tx,
                    serde_json::json!({"type": "cycle_model"}),
                    AsyncKind::CycleModel,
                    0,
                    None,
                );
            }
            Some(KeyIntent::CycleModelPrev) => {
                self.cycle_model_prev(commander, report_tx);
            }
            Some(KeyIntent::CycleThinking) => {
                Self::spawn_async(
                    commander,
                    report_tx,
                    serde_json::json!({"type": "cycle_thinking_level"}),
                    AsyncKind::CycleThinking,
                    0,
                    None,
                );
            }
            Some(KeyIntent::CopyMessage) => {
                // 复用 /copy 通路（get_last_assistant_text → OSC52）
                self.cmd_copy(commander, report_tx);
            }
            _ => {}
        }
        // 外部编辑器：转事件循环（只有它持有 terminal，可挂起/恢复并全量重绘）
        if key.code == KeyCode::Char('g')
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::SHIFT)
        {
            self.log_event("key", "ctrl+g → external editor");
            let _ = report_tx.send(UiEvent::OpenExternalEditor);
            return;
        }
        // 每次按键后按光标前文本重算补全（菜单内消费键已在上方 return）
        self.update_completion(commander, report_tx);
    }

    /// 取光标前的当前行文本（补全/上下文判定共用）。
    ///
    /// 输入: self — 应用状态（读编辑器行数组与光标列）
    /// 输出: 当前行光标之前的子串（多字节安全；光标越界取整行）
    fn cursor_text_before(&self) -> String {
        let row = self.editor.row();
        let line = &self.editor.lines()[row];
        let col = self.editor.col();
        let byte = line
            .char_indices()
            .nth(col)
            .map(|(b, _)| b)
            .unwrap_or(line.len());
        line[..byte].to_string()
    }

    /// 打开（或直接应用）Tab 强制路径补全（design D5）。
    ///
    /// 输入: force — force 语义（空 token 列 cwd 顶层）；explicit_tab — 是否
    ///       显式 Tab（恰 1 条候选的自动插入仅在显式 Tab 下发生，对齐 pi）
    /// 输出: PathOpen::Menu(菜单状态) = 多候选已展开；PathOpen::Applied =
    ///       恰 1 条候选已按 Path 规则写入输入框（菜单不开）；PathOpen::None =
    ///       无路径 token / 零候选（静默，无错误提示）
    fn open_path_completion(&mut self, force: bool, explicit_tab: bool) -> PathOpen {
        let text_before = self.cursor_text_before();
        // 基准目录 = 会话工作目录（fix-completion-cwd-scope D2：注入锚点优先，
        // 未注入回退进程 cwd，与 @ 补全/force 续算同源）
        let base = self.effective_cwd();
        let Some((prefix, items)) = autocomplete::path_suggestions(&text_before, &base, force)
        else {
            return PathOpen::None;
        };
        // 单条自动应用（spec：单条自动应用）：直接插入、跳过开菜单
        if force && explicit_tab && items.len() == 1 {
            let item = items[0].clone();
            let row = self.editor.row();
            let line = self.editor.lines()[row].clone();
            let (new_line, new_cursor) = autocomplete::apply_completion(
                &line,
                self.editor.col(),
                &prefix,
                &item.value,
                &autocomplete::CompletionKind::Path,
            );
            self.editor.set_line(row, new_line, new_cursor);
            self.log_event("key", &format!("path apply {}", item.value));
            return PathOpen::Applied;
        }
        PathOpen::Menu(autocomplete::CompletionState {
            open: true,
            prefix,
            items,
            selected: 0,
            kind: Some(autocomplete::CompletionKind::Path),
            force,
        })
    }

    /// 按当前光标前文本重算补全菜单（无 RPC）。
    ///
    /// 输入: self — 应用状态（读编辑器与缓存）
    /// 输出: 无返回值；副作用为更新 completion（浮层打开时强制关闭）
    pub(crate) fn refresh_completion(&mut self) {
        if self.overlay.is_some() {
            self.completion.close();
            return;
        }
        // 捕获 force 会话标记与开启态：斜杠/@ 接管重建时继承、Path 续算判定用
        //（design D1/D2，对齐 pi autocompleteState 持续为 "force"）
        let force = self.completion.force;
        let was_open = self.completion.open;
        let row = self.editor.row();
        let line = self.editor.lines()[row].clone();
        let col = self.editor.col();
        let byte = line
            .char_indices()
            .nth(col)
            .map(|(b, _)| b)
            .unwrap_or(line.len());
        let text_before = &line[..byte];
        match autocomplete::suggestions(
            text_before,
            &self.models_cache,
            &self.levels_cache,
            &self.dynamic_commands,
            self.skill_commands_enabled,
        ) {
            Some((kind, prefix, items)) => {
                let query = match &kind {
                    autocomplete::CompletionKind::Command => prefix.trim_start_matches('/').to_string(),
                    autocomplete::CompletionKind::Argument(_) => prefix.clone(),
                    // @ 文件：候选已按分数排序，预选恒为首位
                    autocomplete::CompletionKind::AtFile => String::new(),
                    // 纯路径：候选已按目录优先+字母序排序，预选恒为首位
                    autocomplete::CompletionKind::Path => String::new(),
                };
                let selected = autocomplete::best_match_index(&items, &query);
                self.completion = autocomplete::CompletionState {
                    open: true,
                    prefix,
                    items,
                    selected,
                    kind: Some(kind),
                    // 继承 force：Tab 打开的 force 会话被斜杠/@ 接管后不丢
                    //（对齐 pi autocompleteState 持续为 "force"）
                    force,
                };
            }
            None => {
                // `@文件` 补全（本地 readdir + 可选 fd；斜杠未命中时才尝试，
                // 空候选/无 @ 静默关闭——spec：目录不存在不报错）
                // 基准目录同上（D2）：@ 补全与下方 force 路径续算共用同一 base
                let base = self.effective_cwd();
                match autocomplete::at_suggestions(text_before, &base) {
                    Some((prefix, items)) => {
                        self.completion = autocomplete::CompletionState {
                            open: true,
                            prefix,
                            items,
                            selected: 0,
                            kind: Some(autocomplete::CompletionKind::AtFile),
                            force, // 同上：force 会话经 @ 接管后保持
                        };
                    }
                    None => self.completion.close(),
                }
                // ③ 纯路径续算（design D2）：仅 force 会话持续重过滤下钻；
                // 零候选静默关（spec：force 态生命周期），退格至空白 token
                // 退回 cwd 列表不关（extract_path_token force 语义）
                if was_open
                    && force
                    && !self.completion.open
                    && let Some((prefix, items)) =
                        autocomplete::path_suggestions(text_before, &base, true)
                {
                    self.completion = autocomplete::CompletionState {
                        open: true,
                        prefix,
                        items,
                        selected: 0,
                        kind: Some(autocomplete::CompletionKind::Path),
                        force: true,
                    };
                }
            }
        }
    }

    /// 重算补全，参数候选缓存为空时惰性拉取（各一次）。
    ///
    /// 输入: commander/report_tx — 发送与回报通道
    /// 输出: 无返回值；副作用为可能异步发起 get_available_* 请求
    pub(crate) fn update_completion(&mut self, commander: &CommandSender, report_tx: &Sender<UiEvent>) {
        self.refresh_completion();
        // 从光标文本判定数据需求（缓存为空时菜单尚未打开，kind 不可用）
        let row = self.editor.row();
        let line = self.editor.lines()[row].clone();
        let col = self.editor.col();
        let byte = line
            .char_indices()
            .nth(col)
            .map(|(b, _)| b)
            .unwrap_or(line.len());
        let need = autocomplete::arg_need(&line[..byte]);
        let need_models = need == Some("model");
        if need_models && self.models_cache.is_empty() && !self.models_requested {
            self.models_requested = true;
            Self::spawn_async(
                commander,
                report_tx,
                serde_json::json!({"type": "get_available_models"}),
                AsyncKind::ArgCacheModels,
                0,
                None,
            );
        }
        let need_levels = need == Some("thinking");
        if need_levels && self.levels_cache.is_empty() && !self.levels_requested {
            self.levels_requested = true;
            Self::spawn_async(
                commander,
                report_tx,
                serde_json::json!({"type": "get_available_thinking_levels"}),
                AsyncKind::ArgCacheLevels,
                0,
                None,
            );
        }
    }

    /// 移动菜单选中项（夹取边界）。
    ///
    /// 输入: delta — +1 下移 / -1 上移 / ±N 翻页
    /// 输出: 无返回值；副作用为更新 completion.selected
    fn completion_move(&mut self, delta: i32) {
        let len = self.completion.items.len() as i32;
        if len == 0 {
            return;
        }
        let next = (self.completion.selected as i32 + delta).clamp(0, len - 1);
        self.completion.selected = next as usize;
        self.log_event("key", &format!("completion select {next}"));
    }

    /// 应用当前选中补全到编辑器（替换前缀），随后关闭菜单。
    ///
    /// 输入: self — 应用状态（编辑器与菜单）
    /// 输出: 无返回值；副作用为改写当前行与光标、关闭菜单
    fn apply_completion_selection(&mut self) {
        let Some(kind) = self.completion.kind.clone() else {
            self.completion.close();
            return;
        };
        let Some(item) = self.completion.items.get(self.completion.selected).cloned() else {
            self.completion.close();
            return;
        };
        let row = self.editor.row();
        let line = self.editor.lines()[row].clone();
        let (new_line, new_cursor) = autocomplete::apply_completion(
            &line,
            self.editor.col(),
            &self.completion.prefix,
            &item.value,
            &kind,
        );
        self.editor.set_line(row, new_line, new_cursor);
        self.log_event("key", &format!("completion apply {}", item.value));
        self.completion.close();
    }

    /// /model [搜索]：无参开选择器；带参做精确匹配（`provider/id` 或 `id`，
    /// 大小写不敏感）命中直接 set_model 并绿条提示，无命中回退选择器。
    ///
    /// 输入: args — 搜索词（可空）；commander/report_tx — 发送与回报
    /// 输出: 无返回值；副作用为开浮层或异步匹配切换
    fn cmd_model(&mut self, args: &str, commander: &CommandSender, report_tx: &Sender<UiEvent>) {
        self.log_event("slash", &format!("model: {args}"));
        if args.is_empty() {
            self.open_model_select(commander, report_tx);
            return;
        }
        let search = args.to_string();
        let report = report_tx.clone();
        let cmd = commander.clone();
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
            let list = cmd.send_command(
                serde_json::json!({"type": "get_available_models"}),
                Duration::from_secs(30),
                ResponsePolicy::RequireSuccess,
            );
            let data = match list {
                Ok(d) => d,
                Err(e) => {
                    let _ = report.send(UiEvent::send_failed(e.to_string()));
                    return;
                }
            };
            let q = search.to_lowercase();
            let models: Vec<(String, String)> = data
                .get("models")
                .and_then(|m| m.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|m| {
                            let provider = m.get("provider").and_then(|x| x.as_str())?;
                            let id = m.get("id").and_then(|x| x.as_str())?;
                            Some((provider.to_string(), id.to_string()))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let hit = models.iter().find(|(provider, id)| {
                format!("{provider}/{id}").to_lowercase() == q || id.to_lowercase() == q
            });
            match hit {
                Some((provider, id)) => {
                    let applied = cmd.send_command(
                        serde_json::json!({"type": "set_model", "provider": provider, "modelId": id}),
                        Duration::from_secs(30),
                        ResponsePolicy::RequireSuccess,
                    );
                    match applied {
                        Ok(_) => {
                            // 回填状态行模型名 + 绿条提示
                            let _ = report.send(UiEvent::AsyncData {
                                kind: AsyncKind::ModelApplied,
                                seq: 0,
                                data: serde_json::json!({"name": format!("{provider}/{id}")}),
                            });
                            let _ = report.send(UiEvent::Info(format!("Model: {provider}/{id}")));
                        }
                        Err(e) => {
                            let _ = report.send(UiEvent::send_failed(e.to_string()));
                        }
                    }
                }
                None => {
                    let _ = report.send(UiEvent::Info(
                        "未找到匹配模型，打开选择器".to_string(),
                    ));
                    let _ = report.send(UiEvent::OpenModelSelect);
                }
            }
        });
    }

    /// /thinking [级别]：无参开级别列表；带参精确匹配（大小写不敏感）直接
    /// 应用，未知级别红条列出全部可用级别（spec：thinking 入口与未知级别）。
    ///
    /// 输入: args — 级别名（可空）；commander/report_tx — 发送与回报
    /// 输出: 无返回值；副作用为开浮层或异步应用
    fn cmd_thinking(&mut self, args: &str, commander: &CommandSender, report_tx: &Sender<UiEvent>) {
        self.log_event("slash", &format!("thinking: {args}"));
        if args.is_empty() {
            self.open_thinking_select(commander, report_tx);
            return;
        }
        let want = args.to_string();
        let report = report_tx.clone();
        let cmd = commander.clone();
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
            let list = cmd.send_command(
                serde_json::json!({"type": "get_available_thinking_levels"}),
                Duration::from_secs(30),
                ResponsePolicy::RequireSuccess,
            );
            let data = match list {
                Ok(d) => d,
                Err(e) => {
                    let _ = report.send(UiEvent::send_failed(e.to_string()));
                    return;
                }
            };
            let levels: Vec<String> = data
                .get("levels")
                .and_then(|l| l.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let q = want.to_lowercase();
            let hit = levels.iter().find(|l| l.to_lowercase() == q);
            match hit {
                Some(level) => {
                    let applied = cmd.send_command(
                        serde_json::json!({"type": "set_thinking_level", "level": level}),
                        Duration::from_secs(30),
                        ResponsePolicy::RequireSuccess,
                    );
                    match applied {
                        Ok(_) => {
                            let _ = report.send(UiEvent::AsyncData {
                                kind: AsyncKind::ThinkingApplied,
                                seq: 0,
                                data: serde_json::json!(level.clone()),
                            });
                            let _ = report.send(UiEvent::Info(format!("thinking: {level}")));
                        }
                        Err(e) => {
                            let _ = report.send(UiEvent::send_failed(e.to_string()));
                        }
                    }
                }
                None => {
                    let _ = report.send(UiEvent::send_failed(format!(
                        "Unknown thinking level \"{want}\". Available levels: {}",
                        levels.join(", ")
                    )));
                }
            }
        });
    }

    /// 打开模型选择器：置 loading 浮层并异步拉取模型列表（带序号防过期）。
    fn open_model_select(&mut self, commander: &CommandSender, report_tx: &Sender<UiEvent>) {
        self.log_event("overlay", "open model select");
        self.overlay_seq += 1;
        let seq = self.overlay_seq;
        self.overlay = Some(Overlay::ModelSelect {
            items: vec![],
            loading: true,
            cursor: 0,
            seq,
        });
        Self::spawn_async(
            commander,
            report_tx,
            serde_json::json!({"type": "get_available_models"}),
            AsyncKind::Models,
            seq,
            None,
        );
    }

    /// 打开 thinking 级别选择器（同上，数据为级别列表）。
    fn open_thinking_select(&mut self, commander: &CommandSender, report_tx: &Sender<UiEvent>) {
        self.log_event("overlay", "open thinking select");
        self.overlay_seq += 1;
        let seq = self.overlay_seq;
        self.overlay = Some(Overlay::ThinkingSelect {
            levels: vec![],
            loading: true,
            cursor: 0,
            seq,
        });
        Self::spawn_async(
            commander,
            report_tx,
            serde_json::json!({"type": "get_available_thinking_levels"}),
            AsyncKind::ThinkingLevels,
            seq,
            None,
        );
    }

    /// 模型上一个循环：RPC 无 backward 命令，经模型列表定位当前项的前一项
    /// 后 set_model（单线程内完成两跳）。
    fn cycle_model_prev(&self, commander: &CommandSender, report_tx: &Sender<UiEvent>) {
        let current = self.state.model.clone();
        let report = report_tx.clone();
        let cmd = commander.clone();
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
            let list = cmd.send_command(
                serde_json::json!({"type": "get_available_models"}),
                Duration::from_secs(30),
                ResponsePolicy::RequireSuccess,
            );
            let models = match list {
                Ok(v) => v,
                Err(e) => {
                    let _ = report.send(UiEvent::send_failed(e.to_string()));
                    return;
                }
            };
            let Some(arr) = models.get("models").and_then(|m| m.as_array()) else {
                return;
            };
            let items: Vec<(String, String, String)> = arr
                .iter()
                .filter_map(|m| {
                    Some((
                        m.get("provider")?.as_str()?.to_string(),
                        m.get("id")?.as_str()?.to_string(),
                        m.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                    ))
                })
                .collect();
            if items.is_empty() {
                let _ = report.send(UiEvent::AsyncData {
                    kind: AsyncKind::CycleModel,
                    seq: 0,
                    data: serde_json::Value::Null,
                });
                return;
            }
            // 定位当前项（按显示名匹配），无匹配则从末尾开始（回到最后一个）。
            let cur_idx = current
                .as_deref()
                .and_then(|name| items.iter().position(|(_, _, n)| n == name))
                .unwrap_or(items.len() - 1);
            let prev = if cur_idx == 0 {
                items.len() - 1
            } else {
                cur_idx - 1
            };
            let (provider, id, _) = &items[prev];
            match cmd.send_command(
                serde_json::json!({"type": "set_model", "provider": provider, "modelId": id}),
                Duration::from_secs(30),
                ResponsePolicy::RequireSuccess,
            ) {
                Ok(data) => {
                    let _ = report.send(UiEvent::AsyncData {
                        kind: AsyncKind::ModelApplied,
                        seq: 0,
                        data,
                    });
                }
                Err(e) => {
                    let _ = report.send(UiEvent::send_failed(e.to_string()));
                }
            }
        });
    }

    /// Timeout 分支的计时重绘判定（design D3，纯函数便于单测）：
    /// 存在运行中工具且距上次 tick 重绘 ≥1s 才重绘（Elapsed 走字）。
    ///
    /// 输入: has_running_tool — 是否存在 Running 工具；since_last — 距上次
    ///       tick 重绘的时长
    /// 输出: true = 应重绘
    fn timer_redraw_due(has_running_tool: bool, since_last: Duration) -> bool {
        has_running_tool && since_last >= Duration::from_secs(1)
    }

    /// 等待闸门白名单（`add-session-wait` Q1=c）：仅放行滚动与退出/中止。
    ///
    /// 输入: intent — `key_intent` 产物；input_empty — 输入框是否为空
    ///       （仅 `ExitIfEmpty` 用：空输入=退出放行，非空=删字符属编辑须拦）
    /// 输出: `true` = 放行；编辑/提交/斜杠/浮层入口/补全/双击 Esc（`Ignore`）
    ///       等一律拦截。`Ignore` 不在名单：`DoubleEscapeAction` 只有
    ///       tree/fork/none（无 quit），Esc 的全部作用就是开树/分支入口
    fn wait_gate_allows(intent: KeyIntent, input_empty: bool) -> bool {
        match intent {
            KeyIntent::Quit
            | KeyIntent::Abort
            | KeyIntent::ScrollPage(_)
            | KeyIntent::ScrollHalfPage(_)
            | KeyIntent::JumpPrompt(_)
            | KeyIntent::ScrollTop
            | KeyIntent::ScrollBottom => true,
            // ctrl+d：空输入=退出（放行）；非空=删字符（编辑，拦）
            KeyIntent::ExitIfEmpty => input_empty,
            _ => false,
        }
    }

    /// 纯按键 → 意图映射（不触碰状态，便于单测）。
    ///
    /// 输入: key — 原始按键；streaming — 当前是否在流式生成中
    /// 输出: KeyIntent（Quit/Toggle*/Submit/Abort/Edit/Ignore）
    fn key_intent(key: KeyEvent, streaming: bool) -> KeyIntent {
        use KeyCode::*;
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == Char('c') {
            return KeyIntent::Quit;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            Esc if streaming => KeyIntent::Abort,
            // 空闲 esc：无操作（对齐 pi；退出走 ctrl+d/双击 ctrl+c）
            Char('d') if ctrl => KeyIntent::ExitIfEmpty,
            // 多行：shift+enter / ctrl+j 换行（alt+enter 仍为 followUp）
            Enter if key.modifiers.contains(KeyModifiers::SHIFT)
                && !key.modifiers.contains(KeyModifiers::ALT) => KeyIntent::Newline,
            Char('j') if ctrl => KeyIntent::Newline,
            Char('g') if ctrl && !key.modifiers.contains(KeyModifiers::SHIFT) => {
                KeyIntent::ExternalEditor
            }
            Char('x') if ctrl && !key.modifiers.contains(KeyModifiers::SHIFT) => {
                KeyIntent::CopyMessage
            }
            Char('v') if ctrl && !key.modifiers.contains(KeyModifiers::SHIFT) => {
                KeyIntent::PasteClipboard
            }
            Char('t') if ctrl => KeyIntent::ToggleThinking,
            Char('o') if ctrl => KeyIntent::ToggleTools,
            Enter if alt => KeyIntent::SendFollowUp,
            Enter => KeyIntent::Submit,
            Up if alt => KeyIntent::Dequeue,
            // prompt 跳转（ctrl+↑/↓；ctrl+shift+↑/↓ 同动作——pi 两键同义，
            // add-prompt-jump design D4）——先于 Edit 族捕获
            Up if ctrl => KeyIntent::JumpPrompt(-1),
            Down if ctrl => KeyIntent::JumpPrompt(1),
            Char('l') if ctrl && !key.modifiers.contains(KeyModifiers::SHIFT) => {
                KeyIntent::OpenModelSelect
            }
            Char('p') if ctrl && key.modifiers.contains(KeyModifiers::SHIFT) => {
                KeyIntent::CycleModelPrev
            }
            Char('p') if ctrl => KeyIntent::CycleModelNext,
            Char('t') if alt => KeyIntent::OpenThinkingSelect,
            BackTab => KeyIntent::CycleThinking,
            // Tab：菜单未开时强制路径补全（菜单开启的 Tab 已被上方消费块截获）
            Tab if key.modifiers == KeyModifiers::NONE => KeyIntent::ForcePath,
            // 消息区滚动/跳转（spec：整页回看 + 提示跳转/顶底/半页；
            // design D4）。菜单的 PageUp/Down（含 shift）已在 handle_key
            // 前序消费块拦截、浮层在 overlay_key 吞键，均不入此意图。
            PageUp if shift => KeyIntent::ScrollHalfPage(-1),
            PageUp => KeyIntent::ScrollPage(-1),
            PageDown if shift => KeyIntent::ScrollHalfPage(1),
            PageDown => KeyIntent::ScrollPage(1),
            Home if ctrl => KeyIntent::ScrollTop,
            End if ctrl => KeyIntent::ScrollBottom,
            // 编辑族：光标移动 / 删除键 / 字符（含未绑定的 ctrl/alt 组合，
            // 由 apply_intent 的 Edit 分派决定是编辑还是忽略）
            Left | Right | Up | Down | Home | End | Delete => {
                KeyIntent::Edit
            }
            Backspace | Char(_) => KeyIntent::Edit,
            _ => KeyIntent::Ignore,
        }
    }

    /// 应用纯状态意图；需要命令通道的意图（Submit/Abort）原样返回。
    ///
    /// 输入: key — 原始按键（Edit 分支需要）；intent — key_intent 产物
    /// 输出: Some(intent) 表示需调用方走命令通道；否则 None
    fn apply_intent(&mut self, key: KeyEvent, intent: KeyIntent) -> Option<KeyIntent> {
        match intent {
            KeyIntent::Quit => {
                self.should_quit = true;
                None
            }
            KeyIntent::ToggleThinking => {
                self.show_thinking = !self.show_thinking;
                // 全局切换清单块独立状态（design D3，pi setHideThinkingBlock
                // 的 overrides.clear() parity；spec「全局切换覆盖单块状态」）。
                self.thinking_overrides.clear();
                self.log_event(
                    "key",
                    &format!("thinking toggled -> {}", self.show_thinking),
                );
                None
            }
            KeyIntent::ToggleTools => {
                self.expand_tools = !self.expand_tools;
                // 单卡覆盖清空（design D1）：≡ pi setToolsExpanded 遍历
                // 广播 setExpanded(新全局值)——全局切换后所有卡跟随新全局，
                // 此后单卡点击仍可独立切换（spec 场景 4）。
                self.user_tool_expanded.clear();
                // skill 单块覆盖同点清空（≡ pi setToolsExpanded 遍历广播）：
                // 全局切换后所有 skill 块跟随新全局，随后单块点击仍可独立切换。
                self.skill_overrides.clear();
                self.log_event("key", &format!("tools toggled -> {}", self.expand_tools));
                None
            }
            KeyIntent::Edit => {
                // 空输入 + 无修饰 Backspace 且存在附件 → 删最后一张（spec：
                // 空输入退格删最后一张；非空时照常交编辑器删字符）。
                if key.code == KeyCode::Backspace
                    && key.modifiers.is_empty()
                    && self.editor.is_empty()
                    && !self.attachments.is_empty()
                {
                    self.pop_last_attachment();
                    self.log_event("key", "backspace on empty input → remove last attachment");
                    return None;
                }
                self.edit_key(key);
                None
            }
            KeyIntent::ExitIfEmpty => {
                if self.editor.is_empty() {
                    self.should_quit = true;
                } else {
                    self.editor.delete_forward();
                    self.editor.exit_history_browsing();
                }
                None
            }
            KeyIntent::Newline => {
                self.editor.newline();
                self.editor.exit_history_browsing();
                None
            }
            KeyIntent::Ignore => None,
            KeyIntent::ForcePath => None, // handle_key 在 apply_intent 之前拦截
            KeyIntent::ScrollPage(_)
            | KeyIntent::ScrollHalfPage(_)
            | KeyIntent::JumpPrompt(_)
            | KeyIntent::ScrollTop
            | KeyIntent::ScrollBottom => None, // handle_key 在前序块拦截
            KeyIntent::ExternalEditor => None, // handle_key 单独发事件
            KeyIntent::PasteClipboard => {
                if self.paste_clipboard() {
                    self.editor.exit_history_browsing();
                }
                None
            }
            KeyIntent::CopyMessage => Some(intent), // handle_key 调 cmd_copy
            KeyIntent::Submit
            | KeyIntent::Abort
            | KeyIntent::SendFollowUp
            | KeyIntent::Dequeue
            | KeyIntent::OpenModelSelect
            | KeyIntent::OpenThinkingSelect
            | KeyIntent::CycleModelNext
            | KeyIntent::CycleModelPrev
            | KeyIntent::CycleThinking => Some(intent),
        }
    }

    /// 判断当前输入是否构成可发送的消息（文本去空白非空 或 有附件）。
    ///
    /// 输入: self — 当前应用状态（读 input 与 attachments）
    /// 输出: true 表示可以发送；false 表示应忽略 Enter
    fn can_submit(&self) -> bool {
        !self.editor.text().trim().is_empty() || !self.attachments.is_empty()
    }

    /// 斜杠命令分发（task 5.1 拆除子集闸门：恒全量分发，spec: 斜杠命令
    /// 全集分发——查讯型展示结果、可开浮层型开浮层、本地执行型执行共享
    /// 语义、桩型同款提示，未知斜杠交普通文本）。
    ///
    /// 输入: text — trim 后的完整提交文本；commander/report_tx — 发送与回报；
    /// 输出: true = 已本地处理（不再发送、输入已清空）；
    ///       false = 按普通 prompt 发送。
    pub(crate) fn dispatch_slash(
        &mut self,
        text: &str,
        commander: &CommandSender,
        report_tx: &Sender<UiEvent>,
    ) -> bool {
        crate::app::commands::dispatch(self, commander, report_tx, text)
    }

    /// 把当前输入作为指定命令（prompt/follow_up）发出；空输入忽略。
    ///
    /// 输入: commander — RPC 命令句柄；report_tx — 失败回报通道；
    ///       command — "prompt" 或 "follow_up"
    /// 输出: 无返回值；副作用为清空输入、记日志、异步发送
    fn submit_as(&mut self, commander: &CommandSender, report_tx: &Sender<UiEvent>, command: &str) {
        if !self.can_submit() {
            self.log_event("submit", &format!("skipped: empty input ({command})"));
            return;
        }
        let message = self.editor.text();
        let message = message.trim().to_string();
        // 提交退出历史浏览（spec: 提交 MUST 退出；pi submitValue 同源）——
        // 斜杠/bash/常规各路一并复位（空输入已在 can_submit 拒绝）。
        self.editor.exit_history_browsing();
        // 1) 斜杠分发（pi 次序：斜杠先于 ! 与压缩队列——压缩期也立即执行，
        //    斜杠非 prompt 不受压缩拒绝约束；dispatch 命中即清空输入）
        if command == "prompt" && self.dispatch_slash(&message, commander, report_tx) {
            self.log_event("submit", &format!("local command: {message}"));
            // 本地命令丢弃当前附件（随输入清空一并丢弃、不发送）
            if self.clear_attachments() {
                self.log_event("attachment", "dropped by local command");
            }
            return;
        }
        // 2) ! / !! bash 分流（仅 prompt 路径；`!` 空体落到常规发送）
        if command == "prompt" && message.starts_with('!') {
            let excluded = message.starts_with("!!");
            let cmd = if excluded {
                message[2..].trim()
            } else {
                message[1..].trim()
            };
            if !cmd.is_empty() {
                if self.state.bash_running {
                    // spec：运行中警告且输入保留不清空
                    self.notice = Some((
                        "A bash command is already running. Press Esc to cancel it first.".into(),
                        Color::Yellow,
                    ));
                    self.log_event("submit", "bash running: keep input");
                    return;
                }
                self.editor.replace("");
                if self.clear_attachments() {
                    self.log_event("attachment", "dropped by bash command");
                }
                self.state.start_bash(cmd, excluded);
                self.log_event("submit", &format!("bash (excluded={excluded}): {cmd}"));
                Self::spawn_async(
                    commander,
                    report_tx,
                    serde_json::json!({
                        "type": "bash",
                        "command": cmd,
                        "excludeFromContext": excluded,
                    }),
                    AsyncKind::BashDone,
                    0,
                    None,
                );
                return;
            }
            // `!` 无命令体 → 普通消息继续
        }
        // 快照并清空附件：此后各路（常规/steer/排队/扩展旁路）都携带它们
        // （spec：提交后附件 MUST 清空、附件 MUST NOT 拼入 message）。
        let images = self.take_attachments();
        // 消息类提交入栈（spec: 历史 = transcript user 消息；只存文本；
        // 斜杠/bash 已在上面分流返回——此后各路（常规/steer/排队/扩展旁路）都会成为 user
        // 消息；design D3：push 只在提交，load_messages 重建整体覆盖）。
        self.editor.push_history(&message);
        // 3) compaction 进行中：本地排队（pi 的 prompt 在压缩中直接拒绝，必须客户端排队）。
        //    例外：动态扩展命令立即发送——pi 的 _tryExecuteExtensionCommand 先于其
        //    压缩检查（skill/模板展开在其后，仍需排队，design D3）。
        if self.state.compacting {
            if command == "prompt" && self.is_dynamic_extension(&message) {
                self.editor.replace("");
                self.log_event(
                    "submit",
                    &format!("extension during compact (bypass queue): {message}"),
                );
                let payload = Self::build_command_payload(
                    command,
                    &message,
                    self.state.phase == Phase::Streaming,
                    &images,
                );
                self.send_command(commander, report_tx, payload, true);
                return;
            }
            if message.is_empty() && images.is_empty() {
                self.log_event("submit", "skipped: empty input (compact queue)");
                return;
            }
            self.compact_queue.push(attachment::QueuedMessage {
                text: message.clone(),
                images,
            });
            self.editor.replace("");
            self.notice = Some((
                format!("{COMPACT_QUEUE_NOTICE_PREFIX} {} 条", self.compact_queue.len()),
                Color::Yellow,
            ));
            self.log_event("submit", &format!("queued during compact: {message}"));
            return;
        }
        // 常规发送：清空输入（spec：命令执行后输入清空）
        self.editor.replace("");
        self.log_event("submit", &format!("{command} sent: {message}"));
        let payload = Self::build_command_payload(
            command,
            &message,
            self.state.phase == Phase::Streaming,
            &images,
        );
        self.send_command(commander, report_tx, payload, true);
    }

    /// 把 clear_queue 返回的排队消息回填输入框（非空则换行追加，避免丢字）。
    ///
    /// 输入: data — clear_queue 响应 {steering:[..], followUp:[..]}
    /// 输出: 无返回值；副作用为更新 input
    pub(crate) fn restore_queued(&mut self, data: &serde_json::Value) {
        let mut restored: Vec<String> = Vec::new();
        for key in ["steering", "followUp"] {
            if let Some(arr) = data.get(key).and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(text) = item.as_str() {
                        restored.push(text.to_string());
                    }
                }
            }
        }
        if restored.is_empty() {
            return;
        }
        let joined = restored.join("\n");
        self.editor.append_block(&joined);
    }

    /// 流式 esc：先 abort（容忍失败），再 clear_queue 把排队消息恢复回输入框
    /// （对齐 pi 的 restoreQueuedMessagesToEditor({abort:true})）。
    ///
    /// 输入: commander — RPC 命令句柄；report_tx — 结果/失败回报通道
    /// 输出: 无返回值；副作用为异步发 abort + clear_queue 两条命令
    fn request_abort_and_restore(&mut self, commander: &CommandSender, report_tx: &Sender<UiEvent>) {
        self.log_event("key", "esc streaming → abort + restore queue");
        let report = report_tx.clone();
        let cmd = commander.clone();
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
            // abort：生成可能已结束，业务失败可容忍
            let _ = cmd.send_command(
                serde_json::json!({"type": "abort"}),
                Duration::from_secs(10),
                ResponsePolicy::AcceptError,
            );
            // clear_queue：返回排队内容回填编辑器
            match cmd.send_command(
                serde_json::json!({"type": "clear_queue"}),
                Duration::from_secs(10),
                ResponsePolicy::RequireSuccess,
            ) {
                Ok(data) => {
                    let _ = report.send(UiEvent::RestoreQueued(data));
                }
                Err(e) => {
                    let _ = report.send(UiEvent::send_failed(e.to_string()));
                }
            }
        });
    }

    /// alt+up：发送 clear_queue，返回的排队消息经 RestoreQueued 事件回填输入框。
    ///
    /// 输入: commander — RPC 命令句柄；report_tx — 结果/失败回报通道
    /// 输出: 无返回值；副作用为异步发 clear_queue（队列空时仅记日志跳过）
    fn request_dequeue(&mut self, commander: &CommandSender, report_tx: &Sender<UiEvent>) {
        if self.state.steering_queue.is_empty() && self.state.follow_up_queue.is_empty() {
            self.log_event("dequeue", "skipped: queue empty");
            return;
        }
        self.log_event("dequeue", "clear_queue requested");
        let report = report_tx.clone();
        let cmd = commander.clone();
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
            match cmd.send_command(
                serde_json::json!({"type": "clear_queue"}),
                Duration::from_secs(10),
                ResponsePolicy::RequireSuccess,
            ) {
                Ok(data) => {
                    let _ = report.send(UiEvent::RestoreQueued(data));
                }
                Err(e) => {
                    let _ = report.send(UiEvent::send_failed(e.to_string()));
                }
            }
        });
    }

    /// Fire a command on a detached thread so waiting never blocks rendering.
    fn send_command(
        &self,
        commander: &CommandSender,
        report_tx: &Sender<UiEvent>,
        value: serde_json::Value,
        require_success: bool,
    ) {
        let report = report_tx.clone();
        let cmd = commander.clone();
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
            let policy = if require_success {
                ResponsePolicy::RequireSuccess
            } else {
                ResponsePolicy::AcceptError
            };
            if let Err(e) = cmd.send_command(value, Duration::from_secs(60), policy) {
                let _ = report.send(UiEvent::send_failed(e.to_string()));
            }
        });
    }

    /// 分发一条 extension_ui_request：对话 4 种入浮层，被动 5 种立即应用（不回发）。
    ///
    /// 输入: raw — 请求 JSON 对象
    /// 输出: 无返回值；副作用为入队浮层或更新 App UI 状态
    fn handle_extension_request(&mut self, raw: &serde_json::Value) {
        let id = raw.get("id").and_then(|i| i.as_str()).unwrap_or("").to_string();
        let method = raw.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let str_field = |k: &str| -> String {
            raw.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string()
        };
        match method {
            "select" => {
                let options = raw
                    .get("options")
                    .and_then(|o| o.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                self.push_dialog(Overlay::ExtSelect {
                    id,
                    title: str_field("title"),
                    options,
                    cursor: 0,
                });
            }
            "confirm" => self.push_dialog(Overlay::ExtConfirm {
                id,
                title: str_field("title"),
                message: str_field("message"),
                confirm_selected: true,
            }),
            "input" => self.push_dialog(Overlay::ExtInput {
                id,
                title: str_field("title"),
                placeholder: str_field("placeholder"),
                buffer: String::new(),
            }),
            "editor" => {
                let prefill = raw.get("prefill").and_then(|v| v.as_str()).unwrap_or("");
                let lines: Vec<String> = if prefill.is_empty() {
                    vec![String::new()]
                } else {
                    prefill.lines().map(String::from).collect()
                };
                // 光标置于 prefill 末尾（追加编辑的自然起点）。
                let row = lines.len() - 1;
                let col = lines[row].chars().count();
                self.push_dialog(Overlay::ExtEditor {
                    id,
                    title: str_field("title"),
                    lines,
                    row,
                    col,
                });
            }
            "notify" => {
                let color = match raw.get("notifyType").and_then(|t| t.as_str()) {
                    Some("error") => Color::Red,
                    Some("warning") => Color::Yellow,
                    _ => Color::Reset,
                };
                self.notice = Some((str_field("message"), color));
            }
            "setStatus" => {
                // statusKey 分格（design D2）：有 key 写/清该格，缺 key 落
                // "" 默认格；statusText 非字符串（null/缺失）只 remove 该格。
                let key = raw
                    .get("statusKey")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let text = raw.get("statusText").and_then(|v| v.as_str());
                // 信任报告专用的那一格：不进通用分支，而是解成三态（change
                // `trust-visibility-and-approve` D3：扩展只写机器记号，显示文案
                // 由壳侧决定；未知/已信任都不占格）。
                if key == pi_shell_rs::rpc::TRUST_STATUS_KEY {
                    let state = match text {
                        Some(pi_shell_rs::rpc::TRUST_STATUS_UNTRUSTED) => Some(false),
                        Some(pi_shell_rs::rpc::TRUST_STATUS_TRUSTED) => Some(true),
                        _ => None,
                    };
                    self.set_trust_state(state);
                } else {
                    match text {
                        Some(text) => {
                            self.status_texts.insert(key, text.to_string());
                        }
                        None => {
                            self.status_texts.remove(&key);
                        }
                    }
                }
            }
            "setWidget" => {
                self.widget_lines = match raw.get("widgetLines") {
                    Some(serde_json::Value::Array(arr)) => arr
                        .iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect(),
                    _ => Vec::new(),
                };
            }
            "setTitle" => {
                let title = str_field("title");
                self.emit_title(title);
            }
            "set_editor_text" => {
                self.editor.replace(&str_field("text"));
            }
            other => {
                self.log_event("extension_ui", &format!("ignored method {other}"));
            }
        }
    }

    /// 把对话浮层压入当前槽或排队（串行处理，与 pi 的 withUIPrompt 一致）。
    fn push_dialog(&mut self, overlay: Overlay) {
        if self.overlay.is_none() {
            self.overlay = Some(overlay);
        } else {
            self.pending_overlays.push_back(overlay);
        }
    }

    /// 关闭当前浮层并让排队中的下一个顶上。
    fn close_overlay(&mut self) {
        self.overlay = self.pending_overlays.pop_front();
    }

    /// 选择器确认：把选中项转成对应 RPC 命令，异步执行并回填状态。
    ///
    /// 输入: overlay — 应用时的浮层快照；idx — 选中下标；
    ///       commander/report_tx — 命令句柄与结果回报通道
    /// 输出: 无返回值；副作用为异步发 set_model / set_thinking_level
    fn apply_overlay(
        &mut self,
        overlay: &mut Overlay,
        idx: usize,
        commander: &CommandSender,
        report_tx: &Sender<UiEvent>,
    ) {
        match overlay {
            Overlay::ImportConfirm { path, .. } => {
                if idx == 0 {
                    self.apply_import(path, commander, report_tx);
                } else {
                    self.notice = Some(("Import cancelled".into(), Color::Yellow));
                }
            }
            Overlay::Settings { .. } => self.apply_settings(overlay, idx, commander, report_tx),
            Overlay::Trust { .. } => self.apply_trust(idx),
            Overlay::Tree { rows, .. } => {
                if let Some(row) = rows.get(idx) {
                    let entry_id = row.id.clone();
                    Self::spawn_session_chain(
                        commander,
                        report_tx,
                        serde_json::json!({"type": "fork", "entryId": entry_id}),
                        "fork",
                        Some("✓ 已分支到选中节点"),
                    );
                }
            }
            Overlay::SessionSelect { items, .. } => {
                if let Some(item) = items.get(idx) {
                    Self::spawn_session_chain(
                        commander,
                        report_tx,
                        serde_json::json!({
                            "type": "switch_session",
                            "sessionPath": item.path.to_string_lossy()
                        }),
                        "switch_session",
                        None,
                    );
                }
            }
            Overlay::ModelSelect { items, seq, .. } => {
                if let Some(item) = items.get(idx) {
                    let command = serde_json::json!({
                        "type": "set_model",
                        "provider": item.provider,
                        "modelId": item.id
                    });
                    Self::spawn_async(
                        commander,
                        report_tx,
                        command,
                        AsyncKind::ModelApplied,
                        *seq,
                        None,
                    );
                }
            }
            Overlay::ThinkingSelect { levels, seq, .. } => {
                if let Some(level) = levels.get(idx) {
                    let command =
                        serde_json::json!({"type": "set_thinking_level", "level": level});
                    // set_thinking_level 响应无 data，携带级别字符串回填。
                    Self::spawn_async(
                        commander,
                        report_tx,
                        command,
                        AsyncKind::ThinkingApplied,
                        *seq,
                        Some(level.clone()),
                    );
                }
            }
            // 扩展对话浮层不走此路径（由 Close reply 处理）。
            _ => {}
        }
    }

    /// 刷新状态行的累计 totals / 上下文档快照（`get_session_stats`）。
    ///
    /// 功能: 边沿（启动/切会话/agent_end/compaction_end/换模型）与流式
    ///       节流两条路径发同一条命令；节流路径 1s 内只发一次，边沿路径
    ///       （`force=true`）不受窗口限制——spec：agent_end 到达即刷新；
    /// 输入: commander/report_tx — 发送与回报通道；force — 是否跳过节流；
    /// 输出: 无返回值；副作用为记 `last_stats_fetch` 并发一次异步命令
    ///       （响应经 `AsyncKind::StatsSnapshot` 回流，失败静默保留旧值）
    pub(crate) fn request_stats_snapshot(
        &mut self,
        commander: &CommandSender,
        report_tx: &Sender<UiEvent>,
        force: bool,
    ) {
        const MIN_INTERVAL: Duration = Duration::from_secs(1);
        if !force
            && let Some(prev) = self.last_stats_fetch
            && prev.elapsed() < MIN_INTERVAL
        {
            return; // 流式节流：避免每个 message_update 都发请求
        }
        self.last_stats_fetch = Some(std::time::Instant::now());
        Self::spawn_async(
            commander,
            report_tx,
            serde_json::json!({ "type": "get_session_stats" }),
            AsyncKind::StatsSnapshot,
            0,
            None,
        );
    }

    /// 会话事件到 stats 刷新边沿的映射（spec「状态行 stats 刷新时机」）。
    ///
    /// 功能: `agent_end` / `compaction_end` → 强制刷新（回合收束、压缩后
    ///       percent 可能转 null）；`message_update` → 节流刷新；其余事件
    ///       不触发；
    /// 输入: raw — pi 事件 JSON；commander/report_tx — 发送与回报通道；
    /// 输出: 无返回值；副作用为可能发一次 `get_session_stats`
    fn on_stats_event(
        &mut self,
        raw: &serde_json::Value,
        commander: &CommandSender,
        report_tx: &Sender<UiEvent>,
    ) {
        match raw.get("type").and_then(|t| t.as_str()) {
            Some("agent_end") | Some("compaction_end") => {
                self.request_stats_snapshot(commander, report_tx, true);
            }
            Some("message_update") => {
                self.request_stats_snapshot(commander, report_tx, false);
            }
            _ => {}
        }
    }

    /// 异步命令的等待期限；`None` = 不设期限（响应/传输收束即结束）。
    ///
    /// 功能: 按异步数据类别决定客户端响应期限（design D2 单点决定）；
    /// 输入: kind — 异步命令类别
    /// 输出: `Some(60s)` = 通用响应期限；`Some(60s)` 以外的 `None` 仅
    ///       `AsyncKind::BashDone`（`!bash` 构建/长任务无合法时间上界，中止走
    ///       `abort_bash`，pi 退出由 `StdoutClosed` 兑底成 transport 错误）
    fn async_timeout(kind: AsyncKind) -> Option<Duration> {
        match kind {
            // `!bash`：构建/长任务没有合法时间上界；中止走 abort_bash，
            // pi 退出由 StdoutClosed 兑底成 transport 错误。
            AsyncKind::BashDone => None,
            _ => Some(Duration::from_secs(60)),
        }
    }

    /// 异步命令失败的唯一收口（TUI 主循环与 GPUI 组件共用，防语义漂移）。
    ///
    /// 功能: 记日志并按失败来源决定是否复位 bash 运行态（design D3/D4）——
    ///       仅当来源为 `AsyncKind::BashDone` 且 bash 运行中时复位运行态并给
    ///       「bash 执行失败: …」红条；其余失败（含非 bash 来源的命令失败）
    ///       只写原文案红条；
    /// 输入: err — 失败文案；kind — 失败来源的异步命令类别（`Some(BashDone)`
    ///       为 bash 提交自身失败，其余路径 `None`）
    /// 输出: 无返回值；副作用为日志、notice 与（必要时）bash 运行态复位
    pub(crate) fn handle_send_failed(&mut self, err: &str, kind: Option<AsyncKind>) {
        self.log_event("send_failed", err);
        if kind == Some(AsyncKind::BashDone) && self.state.bash_running {
            self.state.abort_bash_state();
            self.notice = Some((format!("bash 执行失败: {err}"), Color::Red));
        } else {
            self.notice = Some((err.to_string(), Color::Red));
        }
    }

    /// 一次性线程执行命令，结果经 AsyncData / SendFailed 回到主循环。
    ///
    /// 输入: commander — 命令句柄；report_tx — 回报通道；command — 命令对象；
    ///       kind — 异步数据类别；seq — 选择器序号；attach — 附加到 data 的载荷
    ///       （响应本身无 data 时使用，如 set_thinking_level 的级别）
    /// 输出: 无返回值；副作用为异步发命令
    fn spawn_async(
        commander: &CommandSender,
        report_tx: &Sender<UiEvent>,
        command: serde_json::Value,
        kind: AsyncKind,
        seq: u64,
        attach: Option<String>,
    ) {
        let report = report_tx.clone();
        let cmd = commander.clone();
        let timeout = Self::async_timeout(kind);
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
            let result = match timeout {
                Some(t) => cmd.send_command(command, t, ResponsePolicy::RequireSuccess),
                None => {
                    cmd.send_command_untimed(command, ResponsePolicy::RequireSuccess)
                }
            };
            match result {
                Ok(data) => {
                    let data = match attach {
                        Some(extra) => serde_json::Value::String(extra),
                        None => data,
                    };
                    let _ = report.send(UiEvent::AsyncData { kind, seq, data });
                }
                Err(e) => {
                    // 状态行快照刷新失败静默（spec：保留旧值、不告警）；
                    // 其余类别仍走红色通知通道（携带来源 kind 供失败收口判定）。
                    if kind != AsyncKind::StatsSnapshot {
                        let _ = report.send(UiEvent::SendFailed {
                            err: e.to_string(),
                            kind: Some(kind),
                        });
                    }
                }
            }
        });
    }

    /// 发送 extension_ui_response（原始行，不经 id 路由）。
    ///
    /// 输入: reply — 回复载荷；commander — 提供 send_raw 的命令句柄；
    ///       report_tx — 失败回报通道
    /// 输出: 无返回值；副作用为入队一条原始行
    fn send_reply(
        &self,
        reply: &serde_json::Value,
        commander: &CommandSender,
        report_tx: &Sender<UiEvent>,
    ) {
        if let Err(e) = commander.send_raw(reply) {
            let _ = report_tx.send(UiEvent::send_failed(e.to_string()));
        }
    }

    /// 宿主恢复链注入（add-host-restore-entry）：`get_messages` 载荷整体
    /// 重建 transcript 并复位客户端态。
    ///
    /// 功能: 直转切换链后半段同一实现（`AsyncKind::Messages` 臂）——
    ///       transcript 整体替换 + 输入历史重建 + 预览清 + 滚动复位 +
    ///       thinking 覆盖表清 + 选区清 + 本地压缩排队清（单点语义，
    ///       不复制）；叠加工具卡展开表清——切换链不清它（uuid 键跨会话
    ///       不撞），但恢复契约是瞬时客户端态一律不恢复（回默认）；
    ///       再叠加 pi 侧运行态保持（design D2）：快照不携带流式/压缩/
    ///       待处理计数，注入后回写注入前值（切换链直调共享臂不走此
    ///       路径，保持既有重置语义）；
    /// 输入: data — get_messages 的原始响应载荷（`{messages: [...]}`）；
    /// 输出: 无返回值；副作用为状态整体重建（幂等：整体替换）与
    ///       pi 侧运行态回写。
    pub fn restore_messages(&mut self, data: &serde_json::Value) {
        // get_messages 快照不携带 pi 侧运行态（design D2）：先存后回写，
        // 与 user_tool_expanded.clear() 同为恢复入口的叠加层。
        let keep_phase = self.state.phase;
        let keep_compacting = self.state.compacting;
        let keep_pending = self.state.pending_count;
        self.handle_async_data(AsyncKind::Messages, 0, data);
        self.state.phase = keep_phase;
        self.state.compacting = keep_compacting;
        self.state.pending_count = keep_pending;
        self.user_tool_expanded.clear();
    }

    /// 异步数据入口 + 缓存重算 + 换模型边沿的 stats 刷新（两前端共用）。
    ///
    /// 功能: 先走 `handle_async_data` 归约，再重算补全（如 /model 参数候选）；
    ///       `ModelApplied` / `CycleModel` 成功后强制刷新 stats（spec「换模型」
    ///       边沿，上下文窗口随模型变）；
    /// 输入: kind/seq/data — 同 [`Self::handle_async_data`]；
    ///       commander/report_tx — 刷新请求的发送与回报通道；
    /// 输出: 无返回值；副作用为状态归约 + 补全重算 + 可能的 stats 请求
    pub(crate) fn handle_async_data_with_edges(
        &mut self,
        kind: AsyncKind,
        seq: u64,
        data: &serde_json::Value,
        commander: &CommandSender,
        report_tx: &Sender<UiEvent>,
    ) {
        self.handle_async_data(kind, seq, data);
        // 缓存类数据到达后重算补全（如 /model 参数候选）
        self.refresh_completion();
        if matches!(kind, AsyncKind::ModelApplied | AsyncKind::CycleModel) {
            self.request_stats_snapshot(commander, report_tx, true);
        }
    }

    /// 消费异步数据：填充选择器 / 回填模型与 thinking 状态。
    ///
    /// 输入: kind — 数据类别；seq — 选择器序号（用于丢弃过期响应）；
    ///       data — 载荷
    /// 输出: 无返回值；副作用为更新 overlay/state/notice
    pub(crate) fn handle_async_data(&mut self, kind: AsyncKind, seq: u64, data: &serde_json::Value) {
        match kind {
            AsyncKind::Models => {
                if let Some(Overlay::ModelSelect {
                    items, loading, seq: s, ..
                }) = self.overlay.as_mut()
                    && *s == seq
                {
                        *items = data
                            .get("models")
                            .and_then(|m| m.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|m| {
                                        Some(crate::app::overlay::ModelItem {
                                            provider: m
                                                .get("provider")
                                                .and_then(|x| x.as_str())?
                                                .to_string(),
                                            id: m.get("id").and_then(|x| x.as_str())?.to_string(),
                                            name: m
                                                .get("name")
                                                .and_then(|x| x.as_str())
                                                .unwrap_or_default()
                                                .to_string(),
                                        })
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        *loading = false;
                }
            }
            AsyncKind::ThinkingLevels => {
                if let Some(Overlay::ThinkingSelect {
                    levels, loading, seq: s, ..
                }) = self.overlay.as_mut()
                    && *s == seq
                {
                        *levels = data
                            .get("levels")
                            .and_then(|l| l.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|x| x.as_str().map(String::from))
                                    .collect()
                            })
                            .unwrap_or_default();
                        *loading = false;
                }
            }
            AsyncKind::ModelApplied => {
                if let Some(name) = data
                    .get("name")
                    .or_else(|| data.get("id"))
                    .and_then(|x| x.as_str())
                {
                    self.state.model = Some(name.to_string());
                }
            }
            AsyncKind::CycleModel => {
                if data.is_null() {
                    self.notice = Some(("无可用模型".to_string(), Color::Yellow));
                } else if let Some(name) = data
                    .pointer("/model/name")
                    .or_else(|| data.pointer("/model/id"))
                    .and_then(|x| x.as_str())
                {
                    self.state.model = Some(name.to_string());
                    if let Some(level) = data.get("thinkingLevel").and_then(|x| x.as_str()) {
                        self.state.thinking_level = Some(level.to_string());
                    }
                }
            }
            AsyncKind::ThinkingApplied => {
                if let Some(level) = data.as_str() {
                    self.state.thinking_level = Some(level.to_string());
                }
            }
            AsyncKind::BashDone => {
                // bash 结果落条目（running 门控：传输失败已复位时忽略迟到结果）
                if self.state.bash_running {
                    self.state.finish_bash(data);
                    self.log_event("slash", "bash finished");
                }
            }
            AsyncKind::CommandDone => {
                // 无需回填状态；错误已由 SendFailed 通道处理。
            }
            AsyncKind::StateApplied => {
                self.state.apply_get_state(data);
                self.note_session_file(data);
            }
            AsyncKind::Messages => {
                self.state.load_messages(data);
                // 输入历史整体重建（design D3：本处为 transcript 唯一整体
                // 重写点，单点覆盖启动/切会话/new/fork/树导航/import）。
                self.rebuild_input_history();
                // 预览态同点清空（spec: 会话重建清空——不串到新会话卡片）。
                if !self.edit_previews.is_empty() {
                    self.edit_previews.clear();
                    self.edit_preview_rev += 1;
                }
                // 会话重建/切换链应答（design D5 主路径）：整段 transcript
                // 被替换，滚动恢复贴底跟随——钉住态切到更长会话时 clamp
                // 救不了（top 不越界、不恢复跟随），必须显式重置。
                self.scroll = ChatScroll::default();
                // 本地压缩排队属旧会话运行态（tui-app：任何改变当前会话的
                // 操作重置旧队列状态）；与服务端队列同点清，防陈旧补发；
                // 排队提示同为旧会话运行态，同点条件清除（fix-compact-queue-
                // notice-stale）。
                self.compact_queue.clear();
                self.clear_compact_queue_notice();
                // thinking 单块键是全局渲染序号，跨会话必撞（不同于 uuid
                // 工具 id）；load_messages 又是 transcript 唯一整体重写点，
                // 在此单点清表防旧覆盖错块（design D6）。
                self.thinking_overrides.clear();
                // skill 单块键同为全局消息序号，跨会话必撞：同点清表。
                self.skill_overrides.clear();
                // 选区坐标指向被替换的 transcript（add-select-to-copy
                // design D7，pi #9311 同理）。
                self.clear_selection();
            }
            AsyncKind::SessionSwitched => {
                let cmd = data
                    .get("command")
                    .and_then(|c| c.as_str())
                    .unwrap_or("会话操作");
                self.notice = Some((format!("{cmd} 已取消"), Color::Yellow));
            }
            AsyncKind::Tree => {
                if let Some(Overlay::Tree {
                    tree,
                    leaf_id,
                    rows,
                    folded,
                    filter,
                    search,
                    loading,
                    seq: s,
                    ..
                }) = self.overlay.as_mut()
                    && *s == seq
                {
                        *tree = data
                            .get("tree")
                            .and_then(|t| t.as_array())
                            .cloned()
                            .unwrap_or_default();
                        *leaf_id = data
                            .get("leafId")
                            .and_then(|l| l.as_str())
                            .map(String::from);
                        *rows = crate::app::tree::flatten_tree(
                            tree,
                            leaf_id.as_deref(),
                            folded,
                            *filter,
                            search,
                        );
                        *loading = false;
                }
            }
            AsyncKind::ArgCacheModels => {
                // /model 参数补全缓存：provider/id 列表（与选择器同源数据）
                self.models_cache = data
                    .get("models")
                    .and_then(|m| m.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|m| {
                                let provider = m.get("provider").and_then(|x| x.as_str())?;
                                let id = m.get("id").and_then(|x| x.as_str())?;
                                Some(format!("{provider}/{id}"))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                self.log_event("async", &format!("models cache {}", self.models_cache.len()));
            }
            AsyncKind::ArgCacheLevels => {
                self.levels_cache = data
                    .get("levels")
                    .and_then(|l| l.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                self.log_event("async", &format!("levels cache {}", self.levels_cache.len()));
            }
            AsyncKind::CopyText => {
                let text = data.get("text").and_then(|t| t.as_str()).unwrap_or("");
                if text.is_empty() {
                    self.notice = Some(("暂无可复制的 assistant 回复".into(), Color::Red));
                } else {
                    self.emit_clipboard(text);
                    self.notice = Some((
                        format!("✓ 已复制 {} 字符到剪贴板", text.chars().count()),
                        Color::Green,
                    ));
                    self.log_event("slash", &format!("copy {} chars", text.chars().count()));
                }
            }
            AsyncKind::SettingsState => {
                let mut filled = None;
                if let Some(Overlay::Settings {
                    loading,
                    seq: s,
                    auto_compaction,
                    model,
                    ..
                }) = self.overlay.as_mut()
                    && *s == seq
                {
                    *auto_compaction = data.get("autoCompactionEnabled").and_then(|v| v.as_bool());
                    *model = match data.get("model") {
                        Some(serde_json::Value::String(m)) => Some(m.clone()),
                        Some(obj) => obj
                            .get("name")
                            .or_else(|| obj.get("id"))
                            .and_then(|v| v.as_str())
                            .map(String::from),
                        None => None,
                    };
                    *loading = false;
                    filled = Some(*auto_compaction);
                }
                if let Some(v) = filled {
                    self.log_event("async", &format!("settings state compacting={v:?}"));
                }
            }
            AsyncKind::ScopedModels => {
                let mut count = None;
                if let Some(Overlay::ScopedModels {
                    models,
                    loading,
                    seq: s,
                    ..
                }) = self.overlay.as_mut()
                    && *s == seq
                {
                    *models = data
                        .get("models")
                        .and_then(|m| m.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|m| {
                                    let provider = m.get("provider").and_then(|x| x.as_str())?;
                                    let id = m.get("id").and_then(|x| x.as_str())?;
                                    Some(format!("{provider}/{id}"))
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    *loading = false;
                    count = Some(models.len());
                }
                if let Some(n) = count {
                    self.log_event("async", &format!("scoped models {n}"));
                }
            }
            AsyncKind::ExportDone => {
                let path = data
                    .get("path")
                    .and_then(|p| p.as_str())
                    .unwrap_or("(未知路径)");
                self.notice = Some((format!("✓ 已导出 HTML → {path}"), Color::Green));
                self.log_event("slash", &format!("export_html → {path}"));
            }
            AsyncKind::ReloadFinished => {
                self.apply_reload_finished(data);
            }
            AsyncKind::Stats => {
                if let Some(Overlay::Info {
                    lines,
                    loading,
                    seq: s,
                    ..
                }) = self.overlay.as_mut()
                    && *s == seq
                {
                    *lines = Self::session_info_lines(data, &self.state);
                    *loading = false;
                }
                // 同一响应顺手喂状态行快照（不额外发请求）。
                self.state.apply_session_stats(data);
            }
            AsyncKind::StatsSnapshot => {
                // 状态行累计 totals / 上下文档（失败不清快照——失败走
                // SendFailed，本臂不被调用）。
                self.state.apply_session_stats(data);
            }
            AsyncKind::SessionList => {
                if let Some(Overlay::SessionSelect {
                    items,
                    loading,
                    seq: s,
                    ..
                }) = self.overlay.as_mut()
                    && *s == seq
                {
                    *items = crate::app::sessions::parse_sessions_json(data);
                    *loading = false;
                }
            }
            AsyncKind::CycleThinking => {
                if let Some(level) = data.pointer("/level").and_then(|x| x.as_str()) {
                    self.state.thinking_level = Some(level.to_string());
                } else if data.is_null() {
                    self.notice = Some(("无可用 thinking 级别".to_string(), Color::Yellow));
                }
            }
        }
    }

    /// 渲染一帧并回写滚动状态（design D2）。
    ///
    /// 输入: terminal — ratatui 终端；self — 需 &mut 以回写 self.scroll
    /// 输出: io::Result（draw 失败时不回写）；副作用为发布 embed 状态、
    ///       绘制整帧并把渲染端吸收后的 ChatScroll 存回 self.scroll
    fn draw<B: ratatui::backend::Backend>(&mut self, terminal: &mut ratatui::Terminal<B>) -> io::Result<()>
    where
        io::Error: From<B::Error>,
    {
        let input_text = self.editor.text();
        let status_text = self.status_text_joined();
        let ui = view::ViewUi {
            input: &input_text,
            input_lines: self.editor.lines().len(),
            input_cursor: Some((self.editor.row(), self.editor.col())),
            notice: self.notice.as_ref().map(|(t, c)| (t.as_str(), *c)),
            status_text: status_text.as_deref(),
            wait_id: self.wait.as_ref().map(|w| w.wait_id.as_str()),
            widget_lines: &self.widget_lines,
            flags: crate::app::chat::RenderFlags {
                show_thinking: self.show_thinking,
                expand_tools: self.expand_tools,
            },
            overlay: self.overlay.as_ref(),
            current_session: self.session_file.as_deref(),
            local_queue: &self.compact_queue,
            attachments: &self.attachments,
            completion: if self.completion.open {
                Some(&self.completion)
            } else {
                None
            },
            scroll: self.scroll,
            tool_expanded: Some(&self.user_tool_expanded),
            thinking_overrides: Some(&self.thinking_overrides),
            skill_overrides: Some(&self.skill_overrides),
            // 任务 4.1 接瞬态状态（visible/hovered；design D3）。
            scrollbar: if self.scrollbar_visible {
                Some(wrap::ScrollbarOverlay {
                    hovered: self.scrollbar_hovered,
                })
            } else {
                None
            },
            // 宿主配色注入（design D5）：App 持值 → ViewUi 下传渲染链。
            theme: self.theme.clone(),
        };
        // 渲染回写（design D2）：ratatui 闭包返回 ()，经 Cell 带出
        // (滚动状态, 卡片命中区间)，闭包结束后存回。
        let fb = std::cell::Cell::new(view::RenderFeedback::default());
        let paint_sel = self
            .selection
            .as_ref()
            .and_then(selection_exclusive_bounds)
            .map(|(s, e)| (s, e, self.scroll.top, self.chat_area));
        // draw 耗时分解诊断（[draw-cost]/[draw-seg]；`PI_RENDER_PROBE` 门控，
        // 默认旁路零开销）：ui=闭包内 render；diff=ratatui diff 余量
        // (total−ui−ansi)；ansi=backend CSI 生成；[draw-seg] 为 render 内部
        // 分段与布局缓存重排范围。
        if render_probe::enabled() {
            let _ = render_probe::take(); // 清残留分段（含选区文档 refresh），只记本 draw
            let probe_t0 = std::time::Instant::now();
            let probe_ui_ns = std::cell::Cell::new(0u64);
            terminal.draw(|frame| {
                let ui_t0 = std::time::Instant::now();
                // 预览上下文与 state/cache 字段级不相交借用（task3.3）。
                let previews = PreviewCtx {
                    map: &self.edit_previews,
                    rev: self.edit_preview_rev,
                };
                fb.set(view::render(
                    frame,
                    &mut self.state,
                    &ui,
                    &mut self.layout_cache,
                    Some(&previews),
                ));
                // 选区反视频（add-select-to-copy design D3：paint 后 buffer
                // 后处理——pi ANSI [7m 等价，样式保留仅 fg/bg 互换）。
                if let Some((s, e, top, area)) = paint_sel {
                    view::paint_selection(frame.buffer_mut(), s, e, top, area);
                }
                probe_ui_ns.set(ui_t0.elapsed().as_nanos() as u64);
            })?;
            {
                let total_ns = probe_t0.elapsed().as_nanos() as u64;
                let (cells, ansi_ns, bytes) = crate::app::virtual_terminal::probe_take();
                let ui_ns = probe_ui_ns.get();
                let diff_ns = total_ns.saturating_sub(ui_ns).saturating_sub(ansi_ns);
                eprintln!(
                    "[draw-cost] total={:.1}ms ui={:.1}ms diff={:.1}ms ansi={:.1}ms | cells={} bytes={}B",
                    total_ns as f64 / 1e6,
                    ui_ns as f64 / 1e6,
                    diff_ns as f64 / 1e6,
                    ansi_ns as f64 / 1e6,
                    cells,
                    bytes,
                );
                let seg = render_probe::take();
                eprintln!(
                    "[draw-seg] layout={:.1}ms highlight={:.1}ms toolcard={:.1}ms wrapcount={:.1}ms wrap={:.1}ms paint={:.1}ms | relayout_from={} entries={} lines={}",
                    seg.layout_ns as f64 / 1e6,
                    seg.highlight_ns as f64 / 1e6,
                    seg.toolcard_ns as f64 / 1e6,
                    seg.wrapcount_ns as f64 / 1e6,
                    seg.wrap_ns as f64 / 1e6,
                    seg.paint_ns as f64 / 1e6,
                    if seg.relayout_from == usize::MAX {
                        "-".to_string()
                    } else {
                        seg.relayout_from.to_string()
                    },
                    seg.relayout_entries,
                    seg.relayout_lines,
                );
            }
        } else {
            terminal.draw(|frame| {
                // 预览上下文与 state/cache 字段级不相交借用（task3.3）。
                let previews = PreviewCtx {
                    map: &self.edit_previews,
                    rev: self.edit_preview_rev,
                };
                fb.set(view::render(
                    frame,
                    &mut self.state,
                    &ui,
                    &mut self.layout_cache,
                    Some(&previews),
                ));
                if let Some((s, e, top, area)) = paint_sel {
                    view::paint_selection(frame.buffer_mut(), s, e, top, area);
                }
            })?;
        }
        // 漏标对账提示（design D7）：refresh 已降级全量重建，此处断言告警
        // （直接改 transcript 不经 handle 不 bump rev，不在此路径）。
        debug_assert_eq!(
            self.layout_cache.miss_rebuilds(),
            0,
            "layout cache 漏标检测：检查变异点是否漏埋脏标记（design D7）"
        );
        let feedback = fb.take();
        self.scroll = feedback.scroll;
        self.card_hits = feedback.hits;
        self.chat_area = feedback.chat_area;
        self.attachment_hits = feedback.attachment_hits;
        self.attachment_area = feedback.attachment_area;
        Ok(())
    }

}

use std::sync::mpsc;

#[cfg(test)]
mod input_tests {
    use super::*;


    /// 测试辅助：经真实 apply_intent 判定意图是否需要命令通道。
    fn routed_intent(code: KeyCode, mods: KeyModifiers, streaming: bool) -> Option<KeyIntent> {
        let key = KeyEvent::new(code, mods);
        let intent = App::key_intent(key, streaming);
        let mut probe = App::new();
        probe.apply_intent(key, intent)
    }

    /// Windows 回归：Release（键抬起）不得触发动作，否则一次按键触发两次。
    /// 输入: kind=Release / Press 的按键；输出: false / true
    #[test]
    fn release_key_is_not_actionable() {
        let release = KeyEvent::new_with_kind(
            KeyCode::Enter,
            KeyModifiers::NONE,
            KeyEventKind::Release,
        );
        assert!(
            !App::key_triggers_action(&release),
            "Release 必须被忽略"
        );
        let press = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        assert!(App::key_triggers_action(&press), "Press 必须触发动作");
    }

    #[test]
    fn edit_intent_routes_to_editor_buffer() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let (client, dir) = test_commander();
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // 字符 → insert；CJK 字符安全
        for c in ['a', 'b', '中'] {
            app.handle_key(
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
                &commander,
                &tx,
            );
        }
        assert_eq!(app.editor.text(), "ab中");
        // 退格 → backspace（char 安全）
        app.handle_key(
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
            &commander,
            &tx,
        );
        assert_eq!(app.editor.text(), "ab");
        // 空缓冲退格 no-op
        app.editor.replace("");
        app.handle_key(
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
            &commander,
            &tx,
        );
        assert!(app.editor.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 嵌入模式注入通路：宿主经 `EventSources::keys` 送键 → 主循环消费 →
    /// `handle_key` 应用到编辑器（不 spawn crossterm poll 线程）。
    #[test]
    fn embedded_key_injection_reaches_editor() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let (mut client, dir) = test_commander();
        let sources = event::spawn_event_sources(&mut client, true);
        sources
            .keys
            .send(UiEvent::Key(KeyEvent::new(
                KeyCode::Char('a'),
                KeyModifiers::NONE,
            )))
            .unwrap();
        let key = loop {
            match sources.events.recv_timeout(std::time::Duration::from_secs(2)) {
                Ok(UiEvent::Key(k)) => break k,
                Ok(_) => continue, // 跳过可能的 RPC 事件
                Err(_) => panic!("injected key event never arrived"),
            }
        };
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.handle_key(key, &commander, &tx);
        assert_eq!(app.editor.text(), "a");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blank_input_does_not_submit() {
        let mut app = App::new();
        app.editor.replace("   \n  ");
        assert!(!app.can_submit());
        app.editor.replace("hello");
        assert!(app.can_submit());
    }

    /// 任务 1.1：Ctrl+T 翻转全局并清空单块覆盖（design D3，pi
    /// setHideThinkingBlock 的 overrides.clear() parity；spec「全局切换
    /// 覆盖单块状态」）。
    #[test]
    fn ctrl_t_flips_global_and_clears_thinking_overrides() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut app = App::new();
        app.thinking_overrides.insert(0, true);
        app.thinking_overrides.insert(3, false);
        assert!(!app.show_thinking);

        let ctrl_t = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL);
        let intent = App::key_intent(ctrl_t, false);
        assert_eq!(intent, KeyIntent::ToggleThinking);
        app.apply_intent(ctrl_t, intent);
        assert!(app.show_thinking, "全局翻转为展开");
        assert!(
            app.thinking_overrides.is_empty(),
            "单块独立状态被清空，全部跟随新全局"
        );

        // 再按：回到折叠，表仍空
        app.apply_intent(ctrl_t, intent);
        assert!(!app.show_thinking);
        assert!(app.thinking_overrides.is_empty());
    }

    /// 任务 2.3：click 路由 Skill——组件行点击切换单块并清选区，不开始新拖选；
    /// 单块独立于全局与他块；再点恢复；浮层下忽略。
    #[test]
    fn click_toggles_skill_block_and_clears_selection() {
        let mut app = selection_test_app();
        app.card_hits = vec![
            wrap::Hit { start: 2, end: 4, kind: wrap::HitKind::Skill(0) },
            wrap::Hit { start: 8, end: 10, kind: wrap::HitKind::Skill(1) },
        ];
        assert!(!app.expand_tools, "全局默认折叠");

        // 先在背景起选并拖出非空选区
        let _ = app.handle_pointer_down(5, 6); // row5，不在 Skill 命中区间
        assert!(app.selection.is_some(), "背景起选");
        let _ = app.handle_pointer_drag(10, 8);
        let _ = app.handle_pointer_up(); // 结束拖拽，保留选区显示

        // 点击 Skill(0) 行（row2 → y=3）：切换单块 + 清选区，且不开始新选区
        assert!(app.handle_pointer_down(3, 3), "组件点击需重绘");
        assert_eq!(app.skill_overrides.get(&0), Some(&true), "seq0 展开");
        assert!(!app.skill_overrides.contains_key(&1), "seq1 不动");
        assert!(!app.expand_tools, "全局开关不变");
        assert!(app.selection.is_none(), "点击 skill 块清除选区");
        assert!(!app.selection_press_active, "不开始拖选");
        assert!(app.skill_expanded_effective(0));
        assert!(!app.skill_expanded_effective(1));

        // 再点恢复折叠（覆盖写 false）
        assert!(app.handle_click(3));
        assert_eq!(app.skill_overrides.get(&0), Some(&false));

        // 点 Skill(1) 仅动 seq1
        assert!(app.handle_pointer_down(2, 9));
        assert_eq!(app.skill_overrides.get(&1), Some(&true));
        assert_eq!(app.skill_overrides.get(&0), Some(&false), "seq0 保持独立");

        // 浮层打开时点击被忽略
        app.overlay = Some(Overlay::Tree {
            tree: Vec::new(),
            leaf_id: None,
            rows: Vec::new(),
            cursor: 0,
            folded: std::collections::HashSet::new(),
            filter: crate::app::tree::FilterMode::Default,
            search: String::new(),
            loading: true,
            seq: 0,
        });
        assert!(!app.handle_click(3), "浮层下点击忽略");
        assert_eq!(app.skill_overrides.get(&0), Some(&false), "覆盖表不变");
    }

    /// 任务 2.3：Ctrl+O 全局联动覆盖单块 skill 状态——全局翻转清空覆盖表，
    /// 所有块跟随新全局，随后单块点击仍可独立切换。
    #[test]
    fn ctrl_o_clears_skill_overrides_and_all_follow_global() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut app = App::new();
        app.skill_overrides.insert(0, true);
        app.skill_overrides.insert(2, false);
        assert!(!app.expand_tools);

        let ctrl_o = KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL);
        let intent = App::key_intent(ctrl_o, false);
        assert_eq!(intent, KeyIntent::ToggleTools);
        app.apply_intent(ctrl_o, intent);
        assert!(app.expand_tools, "全局翻转为展开");
        assert!(app.skill_overrides.is_empty(), "单块覆盖被清空");
        assert!(app.skill_expanded_effective(0), "跟随新全局展开");
        assert!(app.skill_expanded_effective(2));

        // 全局展开下单块点击仍可独立折叠（覆盖优先于全局）
        app.toggle_skill_expanded(0);
        assert_eq!(app.skill_overrides.get(&0), Some(&false));
        assert!(!app.skill_expanded_effective(0));
        assert!(app.skill_expanded_effective(2), "他块仍跟随全局");

        // 再按全局 → 折叠且覆盖再次清空
        app.apply_intent(ctrl_o, intent);
        assert!(!app.expand_tools);
        assert!(app.skill_overrides.is_empty());
        assert!(!app.skill_expanded_effective(0));
    }

    /// 选区测试用会话：1 行用户 + 20 行 assistant（含一行中文）。
    fn selection_test_state() -> SessionState {
        let mut s = SessionState::new();
        s.handle(&serde_json::json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":"question"}]}}));
        s.handle(&serde_json::json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        let mut body = String::new();
        for i in 1..=18 {
            body.push_str(&format!("line{i:02}\n"));
        }
        body.push_str("中文测试行\n");
        body.push_str("last line");
        s.handle(&serde_json::json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text": body}]}}));
        s
    }

    /// 选区测试用 App（区域/视口就位；content_len 故意≠doc 长 → 每次重建，
    /// 不依赖渲染帧）。
    fn selection_test_app() -> App {
        let mut app = App::new();
        app.state = selection_test_state();
        app.chat_area = ratatui::layout::Rect::new(0, 1, 40, 20);
        app.scroll.viewport = 20;
        app.scroll.top = 0;
        app.scroll.content_len = 9999;
        app
    }

    /// 任务 2.1：按下路由优先级（add-select-to-copy design D4/D8）——
    /// 浮层早退 / 组件点击+清区 / 滚动条消费 / 背景起选 / 行界外拒绝。
    #[test]
    fn click_routing_priority_and_selection_start() {
        let mut app = selection_test_app();

        // ① 浮层：按下被忽略（不开始选区）
        app.overlay = Some(Overlay::Tree {
            tree: Vec::new(),
            leaf_id: None,
            rows: Vec::new(),
            cursor: 0,
            folded: std::collections::HashSet::new(),
            filter: crate::app::tree::FilterMode::Default,
            search: String::new(),
            loading: true,
            seq: 0,
        });
        assert!(!app.handle_pointer_down(5, 3), "浮层下按下无动作");
        assert!(app.selection.is_none(), "浮层下不起选");
        app.overlay = None;

        // ② 背景按下 → 起选（Character 空界：状态建立、无视觉）
        assert!(!app.handle_pointer_down(5, 3), "空界无视觉变化");
        assert!(app.selection.is_some(), "背景起选");
        assert!(app.selection_press_active, "按压活跃");
        assert!(app.handle_pointer_drag(12, 9), "拖出非空");
        let _ = app.handle_pointer_up(); // 抬起复位（非空则完成复制）
        assert!(!app.selection_press_active, "抬起复位按压");

        // ③ 组件行（Tool 命中 y=3 → row2）→ 既有点击 + 清选区
        app.card_hits = vec![wrap::Hit {
            start: 2,
            end: 5,
            kind: wrap::HitKind::Tool("c1".into()),
        }];
        assert!(app.handle_pointer_down(3, 3), "组件点击需重绘");
        assert_eq!(app.user_tool_expanded.get("c1"), Some(&true), "组件语义生效");
        assert!(app.selection.is_none(), "组件按下清选区");

        // ④ 滚动条列（x=39；content>viewport 几何存在）→ 消费，选区不动
        let _ = app.handle_pointer_down(5, 6);
        assert!(app.handle_pointer_drag(10, 8), "重建非空选区");
        let sel_before = app.selection.clone();
        assert!(app.handle_pointer_down(39, 5), "滚动条按下被消费");
        assert_eq!(app.selection, sel_before, "滚动条按下不动选区");
        assert_ne!(app.scroll.top, 0, "点轨道跳转生效（design D5）");
        app.scrollbar_drag = None; // 收尾（真实流中 Up 会清）
        app.scroll.top = 0;        // 归位供后续断言

        // ⑤ MessageStart 命中 → 起选（覆盖旧选区）
        app.card_hits = vec![wrap::Hit {
            start: 0,
            end: 1,
            kind: wrap::HitKind::MessageStart(0),
        }];
        let _ = app.handle_pointer_down(1, 1);
        let sel = app.selection.as_ref().expect("MessageStart 起选");
        assert_eq!(sel.granularity, SelectionGranularity::Character);
        assert_eq!(sel.anchor.0, 0, "绝对行0 起选");

        // ⑥ 行界外（编辑器区 y=38）→ 不动
        let snap = app.selection.clone();
        assert!(!app.handle_pointer_down(5, 38), "行界外无动作");
        assert_eq!(app.selection, snap, "行界外不改选区");
    }

    /// 任务 2.2：焦点扩展三粒度 + 抬起规则 + 会话重建清区
    /// （add-select-to-copy design D5/D7）。
    #[test]
    fn drag_extends_by_granularity_and_release_rules() {
        // Character：逐点扩展（行 = top + (y − area.y)）
        let mut app = selection_test_app();
        assert!(!app.handle_pointer_down(5, 3)); // row2 col5
        assert!(app.handle_pointer_drag(12, 9)); // row8 col12
        let sel = app.selection.as_ref().unwrap();
        assert_eq!(sel.anchor, (2, 5), "锚=按下点");
        assert_eq!(sel.focus, (8, 12), "Character 焦点=指针");
        assert!(sel.dragged);
        assert_eq!(sel.auto_scroll, 0, "非边缘无方向");

        // Word：初选枢轴延展（越出初选 → 锚/焦互换，pi updateSelectionFocus）
        let mut word = SelectionState::new((5, 0), (0, 0));
        word.granularity = SelectionGranularity::Word;
        word.initial_range = Some(((5, 0), (5, 4)));
        word.focus = (5, 4);
        app.selection = Some(word);
        assert!(app.handle_pointer_drag(3, 7)); // y=7 → row6（初选之后）
        let sel = app.selection.as_ref().unwrap();
        assert_eq!(sel.anchor, (5, 0), "后延：anchor=初选起点");
        assert_eq!(sel.focus.0, 6, "focus 跟到行6");
        assert!(sel.focus.1 > 0, "focus=该行词末: {:?}", sel.focus);
        assert!(app.handle_pointer_drag(3, 5)); // y=5 → row4（初选之前）
        let sel = app.selection.as_ref().unwrap();
        assert_eq!(sel.anchor, (5, 4), "前延：anchor=初选末");
        assert_eq!(sel.focus.0, 4, "focus 跟到行4");

        // Line：整行延展（行宽 = line08 宽 6）
        let mut line_sel = SelectionState::new((5, 0), (0, 0));
        line_sel.granularity = SelectionGranularity::Line;
        line_sel.initial_range = Some(((5, 0), (5, 6)));
        line_sel.focus = (5, 6);
        app.selection = Some(line_sel);
        assert!(app.handle_pointer_drag(3, 9)); // y=9 → row8
        let sel = app.selection.as_ref().unwrap();
        assert_eq!(sel.focus.0, 8, "Line 焦点跟行");
        assert_eq!(sel.focus.1, 6, "Line 焦点=行宽（line08）");

        // 抬起规则 a：按压未活跃 → 不完成
        app.selection_press_active = false;
        let snap = app.selection.clone();
        assert!(!app.handle_pointer_up(), "非按压抬起不完成");
        assert_eq!(app.selection, snap);

        // 抬起规则 b：纯点击（空界）→ 无复制无提示
        let empty = SelectionState::new((7, 3), (0, 0));
        app.selection = Some(empty);
        app.selection_press_active = true;
        app.notice = None;
        assert!(!app.handle_pointer_up(), "空选区不复制");
        assert!(app.notice.is_none(), "空选区无提示");

        // c：会话重建 → 清选区与文档缓存（design D7，pi #9311 同理）
        let mut app2 = selection_test_app();
        let _ = app2.handle_pointer_down(5, 3);
        let _ = app2.handle_pointer_drag(10, 6);
        assert!(app2.selection.is_some());
        app2.handle_async_data(
            AsyncKind::Messages,
            0,
            &serde_json::json!({"messages": [
                {"role": "user", "content": [{"type": "text", "text": "new"}]}
            ]}),
        );
        assert!(app2.selection.is_none(), "重建清选区");
        assert!(app2.selection_doc.is_none(), "文档缓存随之清");
    }

    /// 任务 3.1：边缘自动滚动 tick（add-select-to-copy design D5）——
    /// 方向判定、每拍 1 行、焦点跟随指针下内容、到顶停止、点亮滚动条。
    #[test]
    fn edge_autoscroll_ticks_and_moves_focus() {
        let mut app = selection_test_app();
        app.scroll.top = 10;
        let _ = app.handle_pointer_down(5, app.chat_area.y); // row10
        assert!(app.handle_pointer_drag(5, app.chat_area.y)); // 上缘 → dir=-1
        let sel = app.selection.as_ref().unwrap();
        assert_eq!(sel.auto_scroll, -1, "上缘方向 -1");
        assert_eq!(sel.focus.0, 10, "起选焦点=行10");

        // tick：top 10→9，焦点跟随（指针下内容变为行9）
        assert!(app.tick_selection_autoscroll(), "tick 应滚动");
        assert_eq!(app.scroll.top, 9, "每拍 1 行");
        let sel = app.selection.as_ref().unwrap();
        assert_eq!(sel.focus.0, 9, "焦点跟随指针下内容");
        assert!(app.scrollbar_visible, "滚动点亮滚动条");

        // 到顶：不动不重绘
        app.scroll.top = 0;
        assert!(!app.tick_selection_autoscroll(), "到顶不动不重绘");
        assert_eq!(app.scroll.top, 0);

        // 方向 0 → 不动
        app.scroll.top = 10;
        app.selection.as_mut().unwrap().auto_scroll = 0;
        assert!(!app.tick_selection_autoscroll(), "无方向不滚");

        // 下缘方向 +1
        app.selection.as_mut().unwrap().auto_scroll = 1;
        let top_before = app.scroll.top;
        assert!(app.tick_selection_autoscroll());
        assert_eq!(app.scroll.top, top_before + 1, "下缘每拍 +1");
    }

    /// 任务 4.1：选区文本提取（add-select-to-copy design D2）——多行
    /// join、中文宽字符列不劈、空 → None。
    #[test]
    fn extract_selection_text_multirow_and_wide_chars() {
        let mut app = selection_test_app();
        // 文档行：row0 question、row1..18 line01..line18、row19 中文、row20 last
        // 跨行：row1 col2 → row3 col4（exclusive）
        let text = app
            .extract_selection_text((1, 2), (3, 4))
            .expect("跨行提取");
        let rows: Vec<&str> = text.split('\n').collect();
        assert_eq!(rows.len(), 3, "三行: {text:?}");
        assert_eq!(rows[0], "ne01", "首行从 col2 起");
        assert_eq!(rows[1], "line02", "中间行全文");
        assert_eq!(rows[2], "line", "末行到 col4 exclusive（l-i-n-e）");

        // 中文行：起点落在字内 → 吸附整字（列1 在首字内 → s=0；e=4 恰为
        // 字界 → 文入中出）
        let text = app.extract_selection_text((19, 1), (19, 4)).expect("中文行");
        assert_eq!(text, "中文", "宽字符整字不啩: {text:?}");

        // 空区间 → None
        assert!(
            app.extract_selection_text((5, 3), (5, 3)).is_none(),
            "空选区 None"
        );
    }

    /// 任务 4.2：释放即复制（add-select-to-copy design D6）——sink 双通路
    /// 收到选中文本、绿色 Copied!；空选区静默。
    #[test]
    fn release_copies_via_dual_path_and_notifies() {
        use std::sync::{Arc, Mutex};
        let mut app = selection_test_app();
        let captured = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink_copy = captured.clone();
        app.set_terminal_sinks(crate::app::terminal::TerminalSinks {
            copy_text: Some(Box::new(move |t| sink_copy.lock().unwrap().push(t))),
            ..Default::default()
        });

        // 起选 + 拖出非空 → 抬起 → 复制一次 + Copied!
        let _ = app.handle_pointer_down(0, 3); // row2 col0
        assert!(app.handle_pointer_drag(12, 9)); // row8 col12
        assert!(app.handle_pointer_up(), "非空选区抬起 → 完成");
        let copied = captured.lock().unwrap().clone();
        assert_eq!(copied.len(), 1, "恰好复制一次: {copied:?}");
        assert!(copied[0].starts_with("line02"), "首行: {:?}", copied[0]);
        assert!(copied[0].ends_with("line08"), "末行: {:?}", copied[0]);
        assert_eq!(copied[0].lines().count(), 7, "跨7行");
        assert_eq!(
            app.notice.as_ref().map(|(t, c)| (t.as_str(), *c)),
            Some(("Copied!", Color::Green)),
            "绿色提示"
        );

        // 空选区抬起：不新增复制、无提示
        let empty = SelectionState::new((9, 2), (0, 0));
        app.selection = Some(empty);
        app.selection_press_active = true;
        app.notice = None;
        assert!(!app.handle_pointer_up(), "空选区不复制");
        assert!(app.notice.is_none(), "空选区无提示");
        assert_eq!(captured.lock().unwrap().len(), 1, "复制次数不变");
    }

    /// 任务 5.1：选区反视频（add-select-to-copy design D3）——范围内加
    /// REVERSED 修饰（=[7m，default 色文本也可见）且 fg/bg 值不动、
    /// 区外/范围外不动、scroll_top 换算生效、越界裁剪。
    #[test]
    fn selection_reverses_buffer_cells() {
        use ratatui::buffer::Buffer;
        use ratatui::layout::Rect as R;
        use ratatui::style::Style;
        let area = R::new(0, 1, 10, 5); // y1..6
        let mut buf = Buffer::empty(R::new(0, 0, 10, 6));
        // 预置：起始行格(2,3) 红底蓝字；中间行格(5,4) 绿字；末行内格(1,5) 青字；
        // 末行范围外格(5,5) 品红/黑；范围前格(0,2) 黄字
        buf[(2, 3)].set_style(Style::default().fg(Color::Red).bg(Color::Blue));
        buf[(5, 4)].set_style(Style::default().fg(Color::Green));
        buf[(1, 5)].set_style(Style::default().fg(Color::Cyan));
        buf[(5, 5)].set_style(Style::default().fg(Color::Magenta).bg(Color::Black));
        buf[(0, 2)].set_style(Style::default().fg(Color::Yellow));

        // scroll_top=0：abs2→y3、abs3→y4、abs4→y5（exclusive 列4）
        view::paint_selection(&mut buf, (2, 2), (4, 4), 0, area);

        use ratatui::style::Modifier;
        // 范围内：加 REVERSED、fg/bg 值不动（属性级反转 = [7m）
        assert!(
            buf[(2, 3)].style().has_modifier(Modifier::REVERSED),
            "起始格加 REVERSED"
        );
        assert_eq!(buf[(2, 3)].fg, Color::Red, "fg 值不动");
        assert_eq!(buf[(2, 3)].bg, Color::Blue, "bg 值不动");
        // default 色格（值交换对 default 不可见的原 bug）→ 加修饰即可见
        assert!(
            buf[(3, 3)].style().has_modifier(Modifier::REVERSED),
            "default 色格也加修饰"
        );
        assert_eq!(buf[(3, 3)].fg, Color::Reset, "default 格 fg 不动");
        // 中间行格（c0=0..width 全行）
        assert!(
            buf[(5, 4)].style().has_modifier(Modifier::REVERSED),
            "中间行在范围"
        );
        // 末行范围内格（col1 < exclusive 4）
        assert!(
            buf[(1, 5)].style().has_modifier(Modifier::REVERSED),
            "末行内格"
        );
        // 末行范围外格（col5 ≥ exclusive 4）→ 无修饰、样式原样
        assert!(
            !buf[(5, 5)].style().has_modifier(Modifier::REVERSED),
            "范围外不动"
        );
        assert_eq!(buf[(5, 5)].fg, Color::Magenta, "范围外样式原样");
        // 范围前（abs2 之前的 abs 行）→ 无修饰
        assert!(
            !buf[(0, 2)].style().has_modifier(Modifier::REVERSED),
            "范围前不动"
        );
        assert_eq!(buf[(0, 2)].fg, Color::Yellow, "范围前样式原样");

        // scroll_top 换算：top=1 → abs2 映射 y=1+(2-1)=2
        let mut buf2 = Buffer::empty(R::new(0, 0, 10, 6));
        buf2[(2, 2)].set_style(Style::default().fg(Color::Red).bg(Color::Blue));
        view::paint_selection(&mut buf2, (2, 2), (2, 3), 1, area);
        assert!(
            buf2[(2, 2)].style().has_modifier(Modifier::REVERSED),
            "scroll_top 换算生效"
        );
        assert!(
            !buf2[(2, 3)].style().has_modifier(Modifier::REVERSED),
            "行末（exclusive 3）不动"
        );
    }

    /// 任务 2.1：滚动/跳转键映射先于 Edit 族（add-prompt-jump design D4）。
    #[test]
    fn jump_and_absolute_keys_map_before_edit_family() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let k = |code, mods| KeyEvent::new(code, mods);
        let c = KeyModifiers::CONTROL;
        let s = KeyModifiers::SHIFT;
        let a = KeyModifiers::ALT;
        let none = KeyModifiers::NONE;

        // ctrl+↑/↓ → JumpPrompt（ctrl+shift+↑/↓ 同动作，pi 两键同义）
        assert_eq!(App::key_intent(k(KeyCode::Up, c), false), KeyIntent::JumpPrompt(-1));
        assert_eq!(App::key_intent(k(KeyCode::Up, c | s), false), KeyIntent::JumpPrompt(-1));
        assert_eq!(App::key_intent(k(KeyCode::Down, c), false), KeyIntent::JumpPrompt(1));
        assert_eq!(App::key_intent(k(KeyCode::Down, c | s), false), KeyIntent::JumpPrompt(1));

        // ctrl+home/end → 顶/底（pi 默认键）
        assert_eq!(App::key_intent(k(KeyCode::Home, c), false), KeyIntent::ScrollTop);
        assert_eq!(App::key_intent(k(KeyCode::End, c), false), KeyIntent::ScrollBottom);

        // shift+PageUp/Down → 半页（先于无 guard 全页）；无修饰仍全页
        assert_eq!(
            App::key_intent(k(KeyCode::PageUp, s), false),
            KeyIntent::ScrollHalfPage(-1)
        );
        assert_eq!(
            App::key_intent(k(KeyCode::PageDown, s), false),
            KeyIntent::ScrollHalfPage(1)
        );
        assert_eq!(App::key_intent(k(KeyCode::PageUp, none), false), KeyIntent::ScrollPage(-1));

        // alt+↑ 仍 Dequeue（alt 分支优先）；裸 ↑仍 Edit（族序不变）
        assert_eq!(App::key_intent(k(KeyCode::Up, a), false), KeyIntent::Dequeue);
        assert_eq!(App::key_intent(k(KeyCode::Up, none), false), KeyIntent::Edit);
    }

    /// 任务 2.2：跳转向量 + 分发（add-prompt-jump design D2/D5；spec 场景
    /// 「上一条消息跳转」「下一条消息跳转与端点」「一键顶底」「半页滚动」
    /// 「菜单与浮层下的键位语义」）。
    #[test]
    fn prompt_jump_target_vectors_and_half_page_dispatch() {
        use crate::app::scroll::prompt_jump_target;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        // ── 纯函数向量（design D2：严格不等式 + 端点）──
        let starts = [0usize, 50, 100];
        assert_eq!(prompt_jump_target(&starts, 60, 150, -1), 50, "prev=严格更小");
        assert_eq!(prompt_jump_target(&starts, 60, 150, 1), 100, "next=严格更大");
        assert_eq!(prompt_jump_target(&starts, 50, 150, -1), 0, "top 恰在 start → prev 去更前");
        assert_eq!(prompt_jump_target(&starts, 50, 150, 1), 100, "top 恰在 start → next 去下一条");
        assert_eq!(prompt_jump_target(&starts, 0, 150, -1), 0, "顶再 prev 幂等");
        assert_eq!(prompt_jump_target(&starts, 120, 150, 1), 150, "过最末 → 贴底");
        assert_eq!(prompt_jump_target(&starts, 100, 150, 1), 150, "最末 start 再 next → 贴底");
        assert_eq!(prompt_jump_target(&[], 30, 150, -1), 0, "空表 prev → 顶");
        assert_eq!(prompt_jump_target(&[], 30, 150, 1), 150, "空表 next → 贴底");

        // ── 分发（handle_key 前序块：菜单/浮层规则天然继承）──
        let (client, _dir, _log) =
            recording_commander("pjump", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.scroll.content_len = 200;
        app.scroll.viewport = 20;
        app.scroll.top = 60;
        app.scroll.following = false;
        app.card_hits = vec![
            wrap::Hit { start: 0, end: 1, kind: wrap::HitKind::MessageStart(0) },
            wrap::Hit { start: 50, end: 51, kind: wrap::HitKind::MessageStart(1) },
            wrap::Hit { start: 100, end: 101, kind: wrap::HitKind::MessageStart(2) },
        ];
        let ctrl_up = KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL);

        // ctrl+↑ 跳到上一条消息起点，跳转视为滚动移动（点亮滚动条）
        app.handle_key(ctrl_up, &commander, &tx);
        assert_eq!(app.scroll.top, 50, "跳到上一条消息起点");
        assert!(app.scrollbar_visible, "跳转点亮滚动条");

        // 已在最早消息：top 不变不 mark
        app.scroll.top = 0;
        app.scrollbar_visible = false;
        app.scrollbar_activity = None;
        app.handle_key(ctrl_up, &commander, &tx);
        assert_eq!(app.scroll.top, 0, "顶上再 prev 幂等");
        assert!(!app.scrollbar_visible, "top 未变不点亮");

        // ctrl+end → 贴底恢复跟随；ctrl+home → 顶钉住
        app.handle_key(KeyEvent::new(KeyCode::End, KeyModifiers::CONTROL), &commander, &tx);
        assert_eq!(app.scroll.top, 180, "ctrl+end → max_top");
        assert!(app.scroll.following, "底部恢复跟随");
        app.handle_key(KeyEvent::new(KeyCode::Home, KeyModifiers::CONTROL), &commander, &tx);
        assert_eq!(app.scroll.top, 0, "ctrl+home → 顶");
        assert!(!app.scroll.following, "顶部钉住");

        // 半页：page = 20−4 = 16 → half = 8
        app.scroll.top = 60;
        app.scrollbar_visible = false;
        app.handle_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::SHIFT), &commander, &tx);
        assert_eq!(app.scroll.top, 52, "shift+PageUp 半页 = page/2 = 8 行");
        app.handle_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::SHIFT), &commander, &tx);
        assert_eq!(app.scroll.top, 60, "shift+PageDown 半页回移");

        // 菜单语义（spec 场景）：菜单消费 shift+PageUp（消息区不动）、
        // 放行 ctrl+↑（照常跳转）
        app.completion.open = true;
        app.handle_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::SHIFT), &commander, &tx);
        assert_eq!(app.scroll.top, 60, "菜单打开时 shift+PageUp 被菜单消费");
        app.handle_key(ctrl_up, &commander, &tx);
        assert_eq!(app.scroll.top, 50, "菜单不消费 ctrl+↑（照常跳转）");
        app.completion.close();

        // 浮层语义（spec 场景）：loading 浮层对非 Esc 键一律吞
        app.overlay = Some(Overlay::Tree {
            tree: Vec::new(),
            leaf_id: None,
            rows: Vec::new(),
            cursor: 0,
            folded: std::collections::HashSet::new(),
            filter: crate::app::tree::FilterMode::Default,
            search: String::new(),
            loading: true,
            seq: 0,
        });
        app.scroll.top = 60;
        app.handle_key(ctrl_up, &commander, &tx);
        assert_eq!(app.scroll.top, 60, "浮层打开时跳转被吞");
    }

    #[test]
    fn ctrl_t_toggles_thinking_and_ctrl_o_toggles_tools() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut app = App::new();
        assert!(!app.show_thinking);
        assert!(!app.expand_tools);

        // 无 CONTROL 的 t → 意图为 Edit → 进输入框，不影响折叠态
        let plain = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE);
        let intent = App::key_intent(plain, false);
        assert_eq!(intent, KeyIntent::Edit);
        assert_eq!(app.apply_intent(plain, intent), None);
        assert!(!app.show_thinking);
        assert_eq!(app.editor.text(), "t");
        app.editor.replace("");

        // ctrl+t → ToggleThinking → 取反，不进输入框
        let ctrl_t = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL);
        assert_eq!(App::key_intent(ctrl_t, false), KeyIntent::ToggleThinking);
        app.apply_intent(ctrl_t, KeyIntent::ToggleThinking);
        assert!(app.show_thinking);
        app.apply_intent(ctrl_t, KeyIntent::ToggleThinking);
        assert!(!app.show_thinking);

        // ctrl+o → ToggleTools
        let ctrl_o = KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL);
        assert_eq!(App::key_intent(ctrl_o, false), KeyIntent::ToggleTools);
        app.apply_intent(ctrl_o, KeyIntent::ToggleTools);
        assert!(app.expand_tools);
    }

    /// 任务 1.2：Ctrl+O 广播语义——全局切换清空单卡覆盖（spec 场景 4，
    /// ≡ pi setToolsExpanded 遍历广播，design D1）。
    #[test]
    fn ctrl_o_clears_per_card_overrides_on_global_toggle() {
        let mut app = App::new();
        // 模拟单卡点击产生的覆盖
        app.user_tool_expanded.insert("c1".into(), true);
        app.user_tool_expanded.insert("c2".into(), false);
        assert!(!app.expand_tools, "全局默认折叠");

        let ctrl_o = KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL);
        app.apply_intent(ctrl_o, KeyIntent::ToggleTools);
        assert!(app.expand_tools, "全局翻转为展开");
        assert!(
            app.user_tool_expanded.is_empty(),
            "单卡覆盖被清空（广播后所有卡跟随新全局）"
        );

        // 再切回：同样清空（覆盖表不跨全局切换存活）
        app.user_tool_expanded.insert("c3".into(), true);
        app.apply_intent(ctrl_o, KeyIntent::ToggleTools);
        assert!(!app.expand_tools, "全局翻回折叠");
        assert!(app.user_tool_expanded.is_empty(), "覆盖表再次清空");
    }

    #[test]
    fn key_intent_mapping_matches_spec() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let k = |code, mods| KeyEvent::new(code, mods);
        // esc: 流式=中止, 空闲=无操作（退出走 ctrl+d/双击 ctrl+c，见 handle_ctrl_c 测试）
        assert_eq!(App::key_intent(k(KeyCode::Esc, KeyModifiers::NONE), true), KeyIntent::Abort);
        assert_eq!(App::key_intent(k(KeyCode::Esc, KeyModifiers::NONE), false), KeyIntent::Ignore);
        // q 恒为普通编辑字符（对齐 pi：不再承担退出）
        assert_eq!(App::key_intent(k(KeyCode::Char('q'), KeyModifiers::NONE), false), KeyIntent::Edit);
        assert_eq!(App::key_intent(k(KeyCode::Char('q'), KeyModifiers::NONE), true), KeyIntent::Edit);
        // ctrl+d: 空输入退出 / 非空向后删
        assert_eq!(App::key_intent(k(KeyCode::Char('d'), KeyModifiers::CONTROL), false), KeyIntent::ExitIfEmpty);
        // shift+enter / ctrl+j = 换行；alt+enter 仍为 followUp；普通 enter = 提交
        assert_eq!(App::key_intent(k(KeyCode::Enter, KeyModifiers::SHIFT), false), KeyIntent::Newline);
        assert_eq!(App::key_intent(k(KeyCode::Char('j'), KeyModifiers::CONTROL), false), KeyIntent::Newline);
        assert_eq!(App::key_intent(k(KeyCode::Enter, KeyModifiers::ALT), false), KeyIntent::SendFollowUp);
        assert_eq!(App::key_intent(k(KeyCode::Enter, KeyModifiers::NONE), false), KeyIntent::Submit);
        // Enter=提交, 退格/字符=编辑, 其它=忽略
        assert_eq!(App::key_intent(k(KeyCode::Enter, KeyModifiers::NONE), true), KeyIntent::Submit);
        // Tab：菜单未开 = 强制路径补全（菜单开启时 Tab 为应用键，被消费块截获）
        assert_eq!(App::key_intent(k(KeyCode::Tab, KeyModifiers::NONE), false), KeyIntent::ForcePath);
        assert_eq!(App::key_intent(k(KeyCode::Tab, KeyModifiers::CONTROL), false), KeyIntent::Ignore);
        assert_eq!(App::key_intent(k(KeyCode::Backspace, KeyModifiers::NONE), false), KeyIntent::Edit);
        assert_eq!(App::key_intent(k(KeyCode::F(5), KeyModifiers::NONE), false), KeyIntent::Ignore);
        // PageUp/PageDown：消息区整页回看（菜单/浮层优先级在 handle_key 前序块）
        assert_eq!(App::key_intent(k(KeyCode::PageUp, KeyModifiers::NONE), false), KeyIntent::ScrollPage(-1));
        assert_eq!(App::key_intent(k(KeyCode::PageDown, KeyModifiers::NONE), true), KeyIntent::ScrollPage(1));
    }

    /// 任务 3.2：菜单关闭时 PageUp/PageDown 整页滚动消息区（跟随打断/下移语义）。
    #[test]
    fn page_keys_scroll_chat_when_menu_closed() {
        let (client, _dir, _log) = recording_commander("pkey", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        // 视口 20 → 页长 16（20−4 重叠）；中段 top=50 起步
        app.scroll.viewport = 20;
        app.scroll.top = 50;
        app.scroll.following = true;

        app.handle_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE), &commander, &tx);
        assert!(!app.scroll.following, "上滚应打断贴底跟随");
        assert_eq!(app.scroll.top, 50 - 16, "整页上移（20−4 重叠）");

        app.handle_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE), &commander, &tx);
        assert_eq!(app.scroll.top, 50, "下移回原位");
        assert!(!app.scroll.following, "page_down 不直接改跟随（回底恢复由渲染端 absorb 判定）");
    }

    /// 任务 3.2：浮层打开时 PageUp 被 overlay_key 吞掉，不动消息区滚动。
    #[test]
    fn page_up_consumed_by_overlay_without_touching_scroll() {
        let (client, _dir, _log) = recording_commander("pkeyov", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.scroll.viewport = 20;
        app.scroll.top = 50;
        // loading 态浮层：overlay_key 对非 Esc 键一律 Handled（吞键）
        app.overlay = Some(Overlay::Tree {
            tree: Vec::new(),
            leaf_id: None,
            rows: Vec::new(),
            cursor: 0,
            folded: std::collections::HashSet::new(),
            filter: crate::app::tree::FilterMode::Default,
            search: String::new(),
            loading: true,
            seq: 0,
        });

        app.handle_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE), &commander, &tx);
        assert_eq!(app.scroll.top, 50, "浮层吞键，不动消息区滚动");
        assert!(app.scroll.following, "跟随标志不受影响");
    }

    /// 任务 4.1：滚轮分发——上滚打断跟随按行移动、下滚不改跟随、
    /// 浮层打开被忽略、补全菜单打开时仍滚消息区。
    #[test]
    fn wheel_dispatch_scrolls_chat_and_respects_overlay() {
        let mut app = App::new();
        app.scroll.viewport = 20;
        app.scroll.top = 50;
        app.scroll.following = true;

        // ① 上滚：打断跟随、按行数上移、触发重绘
        assert!(app.handle_wheel(-3), "上滚应触发重绘");
        assert!(!app.scroll.following, "上滚打断贴底跟随");
        assert_eq!(app.scroll.top, 47, "按行数上移（50−3）");

        // ② 下滚：饱和下移、不直接改 following
        assert!(app.handle_wheel(2), "下滚应触发重绘");
        assert_eq!(app.scroll.top, 49, "按行数下移");
        assert!(!app.scroll.following, "下滚不直接改跟随（回底恢复由 absorb 判定）");

        // ③ 浮层打开：忽略，状态不变、不重绘
        app.overlay = Some(Overlay::Tree {
            tree: Vec::new(),
            leaf_id: None,
            rows: Vec::new(),
            cursor: 0,
            folded: std::collections::HashSet::new(),
            filter: crate::app::tree::FilterMode::Default,
            search: String::new(),
            loading: true,
            seq: 0,
        });
        assert!(!app.handle_wheel(-5), "浮层打开应忽略");
        assert_eq!(app.scroll.top, 49, "浮层打开滚动不改状态");

        // ④ 补全菜单打开：仍滚消息区（菜单非浮层、非滚视图）
        app.overlay = None;
        app.completion.open = true;
        assert!(app.handle_wheel(-2), "菜单打开仍滚消息区");
        assert_eq!(app.scroll.top, 47, "菜单打开时滚动生效");
    }

    /// 任务 4.1：滚动条瞬态状态机——滚动点亮、1s 判隐单沿、hover 压制、
    /// 内容不足一屏不点亮、仅增长不触发（design D3；spec 场景「滚动后
    /// 瞬态显示随后隐藏」「内容不足一屏不显示」「仅内容增长不触发显示」）。
    #[test]
    fn scrollbar_shows_on_scroll_and_hides_after_1s() {
        let mut app = App::new();
        app.scroll.content_len = 100;
        app.scroll.viewport = 20;
        assert!(!app.scrollbar_visible);

        // 滚动点亮
        app.mark_scroll_activity();
        assert!(app.scrollbar_visible, "滚动后点亮");

        // 未到期不隐、到期单沿隐（第二次 tick 不再报重绘）
        let at = app.scrollbar_activity.unwrap();
        assert!(
            !app.tick_scrollbar(at + Duration::from_millis(999)),
            "未到期不隐"
        );
        assert!(
            app.tick_scrollbar(at + Duration::from_secs(1)),
            "到期隐藏并需重绘"
        );
        assert!(!app.scrollbar_visible);
        assert!(
            !app.tick_scrollbar(at + Duration::from_secs(2)),
            "单沿：重复判不重绘"
        );

        // hover 压制判隐
        app.mark_scroll_activity();
        app.scrollbar_hovered = true;
        assert!(!app.tick_scrollbar(at + Duration::from_secs(99)), "悬停不隐");

        // 内容不足一屏：滚动不点亮；之后仅增长也不触发
        let mut fit = App::new();
        fit.scroll.content_len = 10;
        fit.scroll.viewport = 20;
        fit.mark_scroll_activity();
        assert!(!fit.scrollbar_visible, "不足一屏不点亮");
        fit.scroll.content_len = 1000;
        assert!(!fit.scrollbar_visible, "仅内容增长不点亮");

        // 判隐纯函数真值表
        assert!(!scrollbar_should_hide(false, false, Duration::from_secs(2)));
        assert!(!scrollbar_should_hide(true, false, Duration::from_millis(999)));
        assert!(scrollbar_should_hide(true, false, Duration::from_secs(1)));
        assert!(!scrollbar_should_hide(true, true, Duration::from_secs(99)));
    }

    /// 任务 4.2：滚动条按下消费与跳转/scrub（design D5；spec 场景「列上
    /// 按下被消费并可跳转/拖动」）：列上按下不穿透为卡片点击、点轨道跳转、
    /// 拖动按比例映射、抬起结束、浮层忽略、非列上按下卡片点击回归。
    #[test]
    fn scrollbar_column_down_consumes_and_jumps() {
        let mut app = App::new();
        // 上帧状态：内容100 行、视口20、贴底 top=80；chat 区 (0,1,40,20)
        app.scroll.content_len = 100;
        app.scroll.viewport = 20;
        app.scroll.top = 80;
        app.scroll.following = true;
        app.chat_area = ratatui::layout::Rect::new(0, 1, 40, 20);
        // 列上恰有卡片命中——按下仍应被滚动条消费
        app.card_hits = vec![wrap::Hit {
            start: 0,
            end: 20,
            kind: wrap::HitKind::Tool("t1".into()),
        }];
        // geometry(100,20,80) → thumb=4、max=80、maxThumb=16、thumbTop=16
        // → thumb 屏幕行 [17,21)

        // ① 点轨道上方（y=3，非 thumb）：消费 + 跳转 + 不穿透卡片
        assert!(app.handle_scrollbar_press(39, 3), "轨道按下被消费");
        assert!(app.user_tool_expanded.is_empty(), "不穿透为卡片点击");
        assert!(app.scrollbar_drag.is_some(), "起拖");
        // rel=2 → grab=2（thumb 半高）→ offset=2−2=0 → top=0
        assert_eq!(app.scroll.top, 0, "点轨道跳到指针对应位置");
        assert!(!app.scroll.following, "中段不跟随");

        // ② 拖动：y=17 → rel=16 → offset=16−2=14 → top=round(14/16×80)=70
        assert!(app.handle_pointer_drag(39, 17), "拖动改变 top");
        assert_eq!(app.scroll.top, 70, "scrub 按比例映射");

        // ③ 抬起结束拖拽：后续拖拽事件被忽略
        app.handle_pointer_up();
        assert!(app.scrollbar_drag.is_none(), "抬起结束拖拽");
        let top_after_up = app.scroll.top;
        assert!(!app.handle_pointer_drag(39, 3), "无拖拽时拖拽事件被忽略");
        assert_eq!(app.scroll.top, top_after_up, "top 不变");

        // ④ 抓 thumb（y=17 在 thumb 内）：不立即跳转，记 grabOffset
        app.scroll.top = 80;
        assert!(app.handle_scrollbar_press(39, 17), "thumb 按下被消费");
        assert_eq!(app.scroll.top, 80, "抓 thumb 不立即跳转");
        assert_eq!(
            app.scrollbar_drag.unwrap().grab_offset,
            0,
            "grab = rel − thumbTop"
        );

        // ⑤ 浮层：按下/移动全忽略
        app.overlay = Some(Overlay::Tree {
            tree: Vec::new(),
            leaf_id: None,
            rows: Vec::new(),
            cursor: 0,
            folded: std::collections::HashSet::new(),
            filter: crate::app::tree::FilterMode::Default,
            search: String::new(),
            loading: true,
            seq: 0,
        });
        app.scrollbar_drag = None;
        assert!(!app.handle_scrollbar_press(39, 3), "浮层下按下不消费");
        assert!(!app.handle_pointer_move(39, 5), "浮层下移动忽略");

        // ⑥ 非列上按下：不消费；既有卡片点击回归（abs = top + (y−1)）
        app.overlay = None;
        assert!(!app.handle_scrollbar_press(10, 5), "非列上不消费");
        app.scroll.top = 0;
        assert!(app.handle_click(5), "非列上卡片点击照旧");
        assert_eq!(app.user_tool_expanded.get("t1"), Some(&true));
    }

    /// 任务 4.2：悬停转移与揭示（design D6；spec 场景「悬停加粗并常显」
    /// 分发段）：列上进入 → 揭示点亮 + 翻转才重绘；离开 → 重启计时；
    /// 不足一屏不揭示；浮层忽略。
    #[test]
    fn pointer_move_toggles_hover_and_reveals() {
        let mut app = App::new();
        app.scroll.content_len = 100;
        app.scroll.viewport = 20;
        app.chat_area = ratatui::layout::Rect::new(0, 1, 40, 20);
        assert!(!app.scrollbar_visible);

        // 揭示：从未滚动过、悬停列 → 点亮 + 翻转
        assert!(app.handle_pointer_move(39, 5), "悬停进入应翻转");
        assert!(app.scrollbar_hovered);
        assert!(app.scrollbar_visible, "悬停揭示（内容超视口）");

        // 无翻转不重绘（Moved 洪水）
        assert!(!app.handle_pointer_move(39, 9), "同状态 Move 不重绘");

        // 离开：翻转 + 重启计时
        assert!(app.handle_pointer_move(38, 5), "离开应翻转");
        assert!(!app.scrollbar_hovered);
        assert!(app.scrollbar_activity.is_some(), "离开重启计时");

        // 不足一屏：悬停不点亮
        let mut fit = App::new();
        fit.scroll.content_len = 5;
        fit.scroll.viewport = 20;
        fit.chat_area = ratatui::layout::Rect::new(0, 1, 40, 20);
        assert!(fit.handle_pointer_move(39, 5));
        assert!(!fit.scrollbar_visible, "不足一屏不揭示");
    }

    /// 任务 3.1：thinking 单块点击独立翻转——seq1 点开仅键 1 置位、
    /// seq0/工具覆盖不动；再点恢复；跨域点击互不干扰；浮层忽略
    /// （design D4，spec「点击展开单块」「点击收起单块」）。
    #[test]
    fn click_toggles_thinking_block_independently() {
        let mut app = App::new();
        app.scroll.viewport = 50;
        app.scroll.top = 0;
        app.card_hits = vec![
            wrap::Hit { start: 0, end: 3, kind: wrap::HitKind::Thinking(0) },
            wrap::Hit { start: 5, end: 9, kind: wrap::HitKind::Thinking(1) },
            wrap::Hit {
                start: 12,
                end: 20,
                kind: wrap::HitKind::Tool("t1".into()),
            },
        ];
        assert!(!app.show_thinking, "全局默认折叠");

        // 点 seq1（行 6 → y=7）：展开，仅键 1 置位
        assert!(app.handle_click(7), "命中应翻转并需重绘");
        assert_eq!(app.thinking_overrides.get(&1), Some(&true), "seq1 展开");
        assert!(!app.thinking_overrides.contains_key(&0), "seq0 不动");
        assert!(app.user_tool_expanded.is_empty(), "工具覆盖不动");

        // 再点 seq1：恢复折叠（相对生效值取反）
        assert!(app.handle_click(7));
        assert_eq!(app.thinking_overrides.get(&1), Some(&false), "再点恢复折叠");

        // 点工具卡行（行 12 → y=13）：只动工具覆盖（跨域隔离）
        assert!(app.handle_click(13));
        assert_eq!(
            app.user_tool_expanded.get("t1"),
            Some(&true),
            "工具卡正常切换"
        );
        assert_eq!(app.thinking_overrides.len(), 1, "thinking 覆盖不受影响");

        // 浮层打开时点击被忽略
        app.overlay = Some(Overlay::Tree {
            tree: Vec::new(),
            leaf_id: None,
            rows: Vec::new(),
            cursor: 0,
            folded: std::collections::HashSet::new(),
            filter: crate::app::tree::FilterMode::Default,
            search: String::new(),
            loading: true,
            seq: 0,
        });
        assert!(!app.handle_click(1), "浮层下点击忽略");
        assert_eq!(app.thinking_overrides.len(), 1, "浮层下覆盖表不变");
    }

    /// 任务 4.1：点击分发——命中翻转单卡且不影响他卡、非命中行/越界/
    /// 浮层均无效、已展开卡再点恢复折叠（design D3/D4）。
    #[test]
    fn click_toggles_hit_card_and_respects_bounds_overlay() {
        let mut app = App::new();
        app.scroll.viewport = 50;
        app.scroll.top = 0;
        app.card_hits = vec![
            wrap::Hit { start: 10, end: 20, kind: wrap::HitKind::Tool("c1".into()) },
            wrap::Hit { start: 30, end: 40, kind: wrap::HitKind::Tool("c2".into()) },
        ];
        assert!(!app.expand_tools, "全局默认折叠");

        // ① 点折叠卡（行 12 ∈ [10,20) → y=13）：c1 展开、c2 不变
        assert!(app.handle_click(13), "命中应翻转并需重绘");
        assert_eq!(app.user_tool_expanded.get("c1"), Some(&true), "c1 展开");
        assert!(!app.user_tool_expanded.contains_key("c2"), "他卡不变");

        // ⑤ 已展开卡再点：恢复折叠（覆盖表写入 false）
        assert!(app.handle_click(13));
        assert_eq!(app.user_tool_expanded.get("c1"), Some(&false), "再点恢复折叠");

        // ② 非命中行（如运行中卡不入表的行 25）无效
        assert!(!app.handle_click(26), "非命中行无动作");
        assert_eq!(app.user_tool_expanded.len(), 1, "覆盖表不变");

        // ④ 行号越界安全：header(y=0)、越过视口、超大 y 均无 panic
        assert!(!app.handle_click(0), "header 行无效");
        assert!(!app.handle_click(51), "越过视口无效");
        assert!(!app.handle_click(u16::MAX), "超大 y 安全");

        // ③ 浮层打开时点击被忽略
        app.overlay = Some(Overlay::Tree {
            tree: Vec::new(),
            leaf_id: None,
            rows: Vec::new(),
            cursor: 0,
            folded: std::collections::HashSet::new(),
            filter: crate::app::tree::FilterMode::Default,
            search: String::new(),
            loading: true,
            seq: 0,
        });
        assert!(!app.handle_click(31), "浮层打开时点击被忽略");
        assert_eq!(app.user_tool_expanded.len(), 1, "浮层下覆盖表不变");
    }

    #[test]
    fn alt_keys_map_to_follow_up_and_dequeue() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let k = |code, mods| KeyEvent::new(code, mods);
        // alt+enter → SendFollowUp；普通 enter → Submit（行为不变）
        assert_eq!(
            App::key_intent(k(KeyCode::Enter, KeyModifiers::ALT), true),
            KeyIntent::SendFollowUp
        );
        assert_eq!(
            App::key_intent(k(KeyCode::Enter, KeyModifiers::NONE), true),
            KeyIntent::Submit
        );
        // alt+up → Dequeue；普通 up → Edit（光标上移，编辑族）
        assert_eq!(
            App::key_intent(k(KeyCode::Up, KeyModifiers::ALT), true),
            KeyIntent::Dequeue
        );
        assert_eq!(
            App::key_intent(k(KeyCode::Up, KeyModifiers::NONE), false),
            KeyIntent::Edit
        );
    }

    #[test]
    fn dequeue_on_empty_queue_is_noop() {
        let mut app = App::new();
        // 空队列：不产生任何状态变化（发送层在 request_dequeue 内拦截）
        assert!(app.state.steering_queue.is_empty());
        assert!(app.state.follow_up_queue.is_empty());
        // restore_queued 对空数据/空列表无副作用
        app.restore_queued(&serde_json::json!({"steering": [], "followUp": []}));
        assert!(app.editor.is_empty());
    }

    #[test]
    fn restore_queued_appends_to_existing_input() {
        let mut app = App::new();
        app.editor.replace("existing");
        app.restore_queued(&serde_json::json!({
            "steering": ["s1"],
            "followUp": ["f1", "f2"]
        }));
        assert_eq!(app.editor.text(), "existing\ns1\nf1\nf2");
    }

    #[test]
    fn follow_up_and_prompt_submit_clear_input() {
        let mut app = App::new();
        app.editor.replace("  hello  ");
        assert!(app.can_submit());
        app.editor.replace("   ");
        assert!(!app.can_submit());
    }

    /// 造一个只应答不动作的假 pi，供需要 CommandSender 的测试使用。
    ///
    /// 功能: 写旁挂 behavior.json（echo 模式，无 data 字段）并起 fake-pi；
    /// 输入: 无（自建临时目录）；
    /// 输出: (RpcClient, 临时目录)——调用方负责清理目录。
    fn test_commander() -> (pi_shell_rs::rpc::RpcClient, std::path::PathBuf) {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("app-test-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let args = crate::test_util::behavior_args(
            &dir,
            serde_json::json!({
                "mode": "echo",
                "default": {"type":"response","id":"{{id}}","success":true}
            }),
        );
        let client = pi_shell_rs::rpc::RpcClient::spawn(
            crate::test_util::fake_pi().to_str().unwrap(),
            &args,
        )
        .unwrap();
        (client, dir)
    }

    #[test]
    fn overlay_focus_routing_blocks_main_keys() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let (client, dir) = test_commander();
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();

        let mut app = App::new();
        app.overlay = Some(crate::app::overlay::Overlay::ExtInput {
            id: "r1".into(),
            title: "t".into(),
            placeholder: String::new(),
            buffer: String::new(),
        });

        // 浮层内输入字符 → 进浮层缓冲，绝不进主输入框
        app.handle_key(
            KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE),
            &commander,
            &tx,
        );
        assert!(app.editor.is_empty(), "浮层键不得泄漏到主输入框");
        match &app.overlay {
            Some(crate::app::overlay::Overlay::ExtInput { buffer, .. }) => {
                assert_eq!(buffer, "z");
            }
            other => panic!("{other:?}"),
        }

        // 浮层内 ctrl+c：单击=清空（不退出），双击=退出（全局分支先于浮层路由）
        app.editor.replace("behind");
        app.handle_key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &commander,
            &tx,
        );
        assert!(!app.should_quit, "单击 ctrl+c 不退出");
        assert!(app.editor.is_empty(), "单击清空输入");
        app.handle_key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &commander,
            &tx,
        );
        assert!(app.should_quit, "500ms 内双击 ctrl+c 退出");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 录制型假 pi：把收到的每行 stdin 追加到日志文件；clear_queue 返回
    /// steering=["s1"]/followUp=["f1"]，其余命令一律 success。
    fn recording_commander(tag: &str, clear_queue_data: &str) -> (pi_shell_rs::rpc::RpcClient, std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "rec-pi-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join(format!("recv-{tag}.log"));
        // clear_queue 的 data 载荷由调用方以 JSON 文本给入（与原脚本同口径）
        let data: serde_json::Value =
            serde_json::from_str(clear_queue_data).expect("clear_queue data 应为合法 JSON");
        let args = crate::test_util::behavior_args(
            &dir,
            serde_json::json!({
                "mode": "echo",
                "log": log,
                "default": {"type":"response","id":"{{id}}","success":true},
                "rules": [
                    {"when": "clear_queue", "reply": {"type":"response","id":"{{id}}","success":true,"data": data}}
                ]
            }),
        );
        let client = pi_shell_rs::rpc::RpcClient::spawn(
            crate::test_util::fake_pi().to_str().unwrap(),
            &args,
        )
        .unwrap();
        (client, dir, log)
    }

    /// 轮询读取录制日志（异步写入，需短暂等待）。
    fn read_log_until(log: &std::path::Path, needle: &str, ms: u64) -> Option<String> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while std::time::Instant::now() < deadline {
            if let Ok(content) = std::fs::read_to_string(log)
                && content.contains(needle)
            {
                return Some(content);
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        std::fs::read_to_string(log).ok()
    }

    #[test]
    fn prompt_payload_carries_steer_only_when_streaming() {
        // 纯函数断言（7.1）：流式 prompt 带 steer，空闲不带，follow_up 恒不带
        let streaming = App::build_command_payload("prompt", "msg", true, &[]);
        assert_eq!(streaming["streamingBehavior"], "steer");
        assert_eq!(streaming["type"], "prompt");
        assert_eq!(streaming["message"], "msg");

        let idle = App::build_command_payload("prompt", "msg", false, &[]);
        assert!(idle.get("streamingBehavior").is_none(), "空闲不带 steer");

        let fu = App::build_command_payload("follow_up", "msg", true, &[]);
        assert!(fu.get("streamingBehavior").is_none(), "follow_up 自身语义即排队");
    }

    #[test]
    fn alt_enter_dispatches_by_phase() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        // 空闲 → prompt；流式 → follow_up（7.2）
        let (client, dir, log) = recording_commander("dispatch", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // 空闲
        app.editor.replace("idle msg");
        app.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT),
            &commander,
            &tx,
        );
        let content = read_log_until(&log, "idle msg", 2000).expect("应收到 prompt");
        assert!(content.contains(r#""type":"prompt""#), "空闲 alt+enter=prompt: {content}");
        assert!(!content.contains("follow_up"));

        // 流式
        app.state.phase = Phase::Streaming;
        app.editor.replace("stream msg");
        app.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT),
            &commander,
            &tx,
        );
        let content = read_log_until(&log, "stream msg", 2000).expect("应收到 follow_up");
        // 取含 stream msg 的最后一行整行断言：JSON 键序随 serde_json 特性
        // （gpui 列启用 preserve_order）而变，不能依赖 type/message 先后。
        let line = content
            .lines()
            .rev()
            .find(|l| l.contains("stream msg"))
            .unwrap_or("");
        assert!(line.contains(r#""type":"follow_up""#), "流式 alt+enter=follow_up: {line}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn streaming_esc_aborts_and_restores_queue() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        // （7.3）流式 esc → abort + clear_queue，返回内容回填输入框
        let (client, dir, log) =
            recording_commander("esc", r#"{"steering":["s1"],"followUp":["f1"]}"#);
        let commander = client.command_sender();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.state.phase = Phase::Streaming;
        app.editor.replace("orig");

        app.handle_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &commander,
            &tx,
        );
        // 等两条命令都被录制
        let content = read_log_until(&log, "clear_queue", 3000).expect("clear_queue 应被发送");
        assert!(content.contains(r#""type":"abort""#), "先发 abort: {content}");

        // 等 RestoreQueued 回报并应用（event loop 的处理逻辑在测试中手动执行）
        let restored = std::time::Instant::now();
        let mut data = None;
        while std::time::Instant::now() - restored < std::time::Duration::from_secs(3) {
            if let Ok(UiEvent::RestoreQueued(d)) =
                rx.recv_timeout(std::time::Duration::from_millis(200))
            {
                data = Some(d);
                break;
            }
        }
        let data = data.expect("应收到 RestoreQueued");
        app.restore_queued(&data);
        assert_eq!(app.editor.text(), "orig\ns1\nf1", "排队消息回填输入框");

        // 空队列场景：restore 不改变输入（7.3 空队列无副作用）
        let mut app2 = App::new();
        app2.editor.replace("keep");
        app2.restore_queued(&serde_json::json!({"steering":[],"followUp":[]}));
        assert_eq!(app2.editor.text(), "keep");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ctrl_c_single_clears_double_quits() {
        let mut app = App::new();
        app.editor.replace("hello world");
        // 单击：清空、不退出
        app.handle_ctrl_c_for_test();
        assert!(app.editor.is_empty(), "单击清空");
        assert!(!app.should_quit, "单击不退出");
        // 紧接着双击（<500ms）：退出
        app.handle_ctrl_c_for_test();
        assert!(app.should_quit, "双击退出");
    }

    #[test]
    fn ctrl_d_and_q_and_idle_esc_semantics() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let (client, dir) = test_commander();
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // 非空 ctrl+d → 删字符（不退出）；光标先到行首（replace 落在末尾，
        // 行尾向后删本无字符可删）
        app.editor.replace("abc");
        app.handle_key(
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
            &commander,
            &tx,
        );
        app.handle_key(
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
            &commander,
            &tx,
        );
        assert!(!app.should_quit);
        assert_eq!(app.editor.text(), "bc", "ctrl+d 非空 = 光标处向后删");
        // 空输入 ctrl+d → 退出
        app.editor.replace("");
        app.handle_key(
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
            &commander,
            &tx,
        );
        assert!(app.should_quit, "空输入 ctrl+d 退出");

        // q → 普通字符（不退出）
        let mut app2 = App::new();
        app2.handle_key(
            KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
            &commander,
            &tx,
        );
        assert_eq!(app2.editor.text(), "q");
        assert!(!app2.should_quit, "q 不再退出");

        // 空闲 esc → 无操作
        let mut app3 = App::new();
        app3.editor.replace("keep");
        app3.handle_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &commander,
            &tx,
        );
        assert_eq!(app3.editor.text(), "keep", "esc 不清空");
        assert!(!app3.should_quit, "esc 不退出");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn newline_keys_split_lines() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let (client, dir) = test_commander();
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        for c in "ab".chars() {
            app.handle_key(
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
                &commander,
                &tx,
            );
        }
        // shift+enter 换行
        app.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),
            &commander,
            &tx,
        );
        assert_eq!(app.editor.lines().len(), 2, "shift+enter 换行");
        // ctrl+j 再换行
        app.handle_key(
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL),
            &commander,
            &tx,
        );
        assert_eq!(app.editor.lines().len(), 3, "ctrl+j 换行");
        for c in "cd".chars() {
            app.handle_key(
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
                &commander,
                &tx,
            );
        }
        assert_eq!(app.editor.text(), "ab\n\ncd");
        // 光标移动经 Edit 路由（ctrl+a → 行首）
        app.handle_key(
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
            &commander,
            &tx,
        );
        assert_eq!((app.editor.row(), app.editor.col()), (2, 0));
        // ctrl+b/a/e 等编辑族不插入字符
        assert_eq!(app.editor.text(), "ab\n\ncd", "ctrl 组合不插入字符");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extension_request_dispatch_and_passive_methods() {
        let mut app = App::new();
        // 对话 → 浮层
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"s1","method":"select",
            "title":"pick","options":["a","b"]
        }));
        match &app.overlay {
            Some(crate::app::overlay::Overlay::ExtSelect { id, options, .. }) => {
                assert_eq!(id, "s1");
                assert_eq!(options, &vec!["a".to_string(), "b".to_string()]);
            }
            other => panic!("{other:?}"),
        }
        // 第二个对话 → 排队
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"c1","method":"confirm",
            "title":"t","message":"m"
        }));
        assert_eq!(app.pending_overlays.len(), 1, "第二个对话应排队");
        // 关闭当前 → 队列顶上
        app.close_overlay();
        assert!(matches!(
            app.overlay,
            Some(crate::app::overlay::Overlay::ExtConfirm { .. })
        ));

        // 被动 5 种
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"n1","method":"notify",
            "message":"heads up","notifyType":"warning"
        }));
        let (text, color) = app.notice.clone().expect("notice");
        assert_eq!(text, "heads up");
        assert_eq!(color, Color::Yellow);

        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"st","method":"setStatus","statusText":"busy"
        }));
        assert_eq!(app.status_text_joined().as_deref(), Some("busy"));

        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"st2","method":"setStatus","statusText":null
        }));
        assert_eq!(app.status_text_joined(), None);

        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"w","method":"setWidget",
            "widgetLines":["line-a","line-b"]
        }));
        assert_eq!(app.widget_lines, vec!["line-a".to_string(), "line-b".to_string()]);
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"w2","method":"setWidget","widgetLines":null
        }));
        assert!(app.widget_lines.is_empty(), "null 清除 widget");

        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"e","method":"set_editor_text","text":"draft text"
        }));
        assert_eq!(app.editor.text(), "draft text");

        // setTitle 不 panic（无法断言终端标题，仅验证路径安全）
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"ti","method":"setTitle","title":"proj"
        }));
        // 未知 method 忽略
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"x","method":"mystery"
        }));
        // 被动方法均未产生浮层替换（浮层仍是 confirm）
        assert!(matches!(
            app.overlay,
            Some(crate::app::overlay::Overlay::ExtConfirm { .. })
        ));
    }

    /// 信任三态：未信任写格子并记 `Some(false)`，已信任与未知都不占格
    /// （change `trust-visibility-and-approve` task 2.1/2.2）。
    #[test]
    fn trust_status_set_status_three_states() {
        let mut app = App::new();
        assert_eq!(
            *app.trust_slot().read().unwrap(),
            None,
            "初始为未知态"
        );
        assert_eq!(app.status_text_joined(), None, "未知不显示格子");

        // 未信任：写记号 → 状态格出现壳侧文案，三态为 Some(false)
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"t1","method":"setStatus",
            "statusKey": pi_shell_rs::rpc::TRUST_STATUS_KEY,
            "statusText": pi_shell_rs::rpc::TRUST_STATUS_UNTRUSTED
        }));
        assert_eq!(*app.trust_slot().read().unwrap(), Some(false));
        assert_eq!(
            app.status_text_joined().as_deref(),
            Some(App::TRUST_UNTRUSTED_LABEL),
            "未信任显示状态格"
        );

        // 已信任：写另一记号 → 三态变 Some(true)，格子清掉
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"t2","method":"setStatus",
            "statusKey": pi_shell_rs::rpc::TRUST_STATUS_KEY,
            "statusText": pi_shell_rs::rpc::TRUST_STATUS_TRUSTED
        }));
        assert_eq!(*app.trust_slot().read().unwrap(), Some(true));
        assert_eq!(app.status_text_joined(), None, "已信任不显示格子");

        // 未信任后又收到 null → 回未知态且不占格
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"t3","method":"setStatus",
            "statusKey": pi_shell_rs::rpc::TRUST_STATUS_KEY,
            "statusText": pi_shell_rs::rpc::TRUST_STATUS_UNTRUSTED
        }));
        assert_eq!(*app.trust_slot().read().unwrap(), Some(false));
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"t4","method":"setStatus",
            "statusKey": pi_shell_rs::rpc::TRUST_STATUS_KEY,
            "statusText": null
        }));
        assert_eq!(*app.trust_slot().read().unwrap(), None);
        assert_eq!(app.status_text_joined(), None);
    }

    /// 信任报告专用格不与普通状态格互相覆盖（task 2.2）。
    #[test]
    fn trust_status_slot_coexists_with_other_status_keys() {
        let mut app = App::new();
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"m1","method":"setStatus",
            "statusKey":"model","statusText":"claude"
        }));
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"m2","method":"setStatus",
            "statusKey": pi_shell_rs::rpc::TRUST_STATUS_KEY,
            "statusText": pi_shell_rs::rpc::TRUST_STATUS_UNTRUSTED
        }));
        assert_eq!(
            app.status_text_joined().as_deref(),
            Some("claude project untrusted (/trust)"),
            "按 key 字母序拼接：model 在前、pi-shell-trust 在后"
        );
        // 清掉信任格不影响其它格
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"m3","method":"setStatus",
            "statusKey": pi_shell_rs::rpc::TRUST_STATUS_KEY,
            "statusText": pi_shell_rs::rpc::TRUST_STATUS_TRUSTED
        }));
        assert_eq!(app.status_text_joined().as_deref(), Some("claude"));
    }

    /// 会话身份变更（切会话/新建/分叉）瞬间先回未知，不串旧会话结论（task 2.3）；
    /// 同会话的 get_state 刷新不动它。
    #[test]
    fn trust_status_resets_when_session_changes() {
        let mut app = App::new();
        app.note_session_file(&serde_json::json!({
            "sessionFile": "/d/2026-01-01T00-00-00-000Z_aaaa.jsonl"
        }));
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"r1","method":"setStatus",
            "statusKey": pi_shell_rs::rpc::TRUST_STATUS_KEY,
            "statusText": pi_shell_rs::rpc::TRUST_STATUS_UNTRUSTED
        }));
        assert_eq!(*app.trust_slot().read().unwrap(), Some(false));

        // 同一会话的 get_state 刷新（路径未变）：结论保留
        app.note_session_file(&serde_json::json!({
            "sessionFile": "/d/2026-01-01T00-00-00-000Z_aaaa.jsonl"
        }));
        assert_eq!(
            *app.trust_slot().read().unwrap(),
            Some(false),
            "同会话刷新不重置"
        );

        // 切到另一个会话：立刻回未知，状态格也清掉
        app.note_session_file(&serde_json::json!({
            "sessionFile": "/d/2026-01-02T00-00-00-000Z_bbbb.jsonl"
        }));
        assert_eq!(*app.trust_slot().read().unwrap(), None);
        assert_eq!(app.status_text_joined(), None);

        // 新报告到达后覆盖为新值
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"r2","method":"setStatus",
            "statusKey": pi_shell_rs::rpc::TRUST_STATUS_KEY,
            "statusText": pi_shell_rs::rpc::TRUST_STATUS_TRUSTED
        }));
        assert_eq!(*app.trust_slot().read().unwrap(), Some(true));
    }

    /// 控制面与 App 读**同一份**信任真相（task 3.1/3.3 的接线）：App 收到报告后，
    /// 持 `trust_slot()` 的 `HostApi` 立即读到同一值（与 embed/gpui 的接法同型）。
    #[test]
    fn trust_status_host_api_shares_app_state() {
        let mut app = App::new();
        let host = crate::app::host_api::HostApi::headless(
            {
                let (bin, args) = crate::test_util::drain();
                crate::rpc::RpcClient::spawn(bin.to_str().unwrap(), &args)
                    .expect("spawn 假 pi")
                    .command_sender()
            },
            app.path_slot(),
        )
        .with_trust_slot(app.trust_slot());
        assert_eq!(host.trust_state(), None, "未报告前为未知");

        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"h1","method":"setStatus",
            "statusKey": pi_shell_rs::rpc::TRUST_STATUS_KEY,
            "statusText": pi_shell_rs::rpc::TRUST_STATUS_UNTRUSTED
        }));
        assert_eq!(host.trust_state(), Some(false), "与 App 同一份真相");

        // 切会话清空后控制面立即回未知（不串旧会话结论）。
        app.note_session_file(&serde_json::json!({
            "sessionFile": "/d/2026-01-01T00-00-00-000Z_zzzz.jsonl"
        }));
        assert_eq!(host.trust_state(), None);
    }

    #[test]
    fn status_key_slots_coexist_and_clear_independently() {
        let mut app = App::new();
        // key=a 写入
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"s1","method":"setStatus",
            "statusKey":"a","statusText":"AAA"
        }));
        assert_eq!(app.status_text_joined().as_deref(), Some("AAA"));
        // key=b 并存（不覆盖 a）
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"s2","method":"setStatus",
            "statusKey":"b","statusText":"BBB"
        }));
        assert_eq!(
            app.status_text_joined().as_deref(),
            Some("AAA BBB"),
            "多格并存，按 key 字母序拼接"
        );
        // 清 a 只清 a，b 保留
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"s3","method":"setStatus",
            "statusKey":"a","statusText":null
        }));
        assert_eq!(app.status_text_joined().as_deref(), Some("BBB"));
        // 缺省 statusKey 落默认格（""），与已知 key 并存、排序在前
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"s4","method":"setStatus",
            "statusText":"busy"
        }));
        assert_eq!(
            app.status_text_joined().as_deref(),
            Some("busy BBB"),
            "默认格空 key 排最前"
        );
        // 默认格独立清除
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"s5","method":"setStatus",
            "statusText":null
        }));
        assert_eq!(app.status_text_joined().as_deref(), Some("BBB"));
        // 全清 → None（状态段隐藏）
        app.handle_extension_request(&serde_json::json!({
            "type":"extension_ui_request","id":"s6","method":"setStatus",
            "statusKey":"b","statusText":null
        }));
        assert_eq!(app.status_text_joined(), None);
    }

    #[test]
    fn async_data_fills_selectors_and_discards_stale() {
        let mut app = App::new();
        // 打开 model 选择器（seq=1）
        app.overlay_seq += 1;
        let seq = app.overlay_seq;
        app.overlay = Some(crate::app::overlay::Overlay::ModelSelect {
            items: vec![],
            loading: true,
            cursor: 0,
            seq,
        });
        // 过期 seq → 丢弃
        app.handle_async_data(AsyncKind::Models, seq + 99, &serde_json::json!({
            "models":[{"provider":"p","id":"m","name":"Stale"}]
        }));
        match &app.overlay {
            Some(crate::app::overlay::Overlay::ModelSelect { loading, items, .. }) => {
                assert!(*loading, "过期数据不得填充");
                assert!(items.is_empty());
            }
            other => panic!("{other:?}"),
        }
        // 匹配 seq → 填充
        app.handle_async_data(AsyncKind::Models, seq, &serde_json::json!({
            "models":[{"provider":"p","id":"m","name":"Real Model"}]
        }));
        match &app.overlay {
            Some(crate::app::overlay::Overlay::ModelSelect { loading, items, .. }) => {
                assert!(!*loading);
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].name, "Real Model");
            }
            other => panic!("{other:?}"),
        }
        // CycleModel null → notice
        app.handle_async_data(AsyncKind::CycleModel, 0, &serde_json::Value::Null);
        let (text, color) = app.notice.clone().expect("notice");
        assert!(text.contains("无可用模型"), "{text}");
        assert_eq!(color, Color::Yellow);
        // ModelApplied → state.model
        app.handle_async_data(
            AsyncKind::ModelApplied,
            0,
            &serde_json::json!({"provider":"p","id":"m","name":"Applied"}),
        );
        assert_eq!(app.state.model.as_deref(), Some("Applied"));
        // ThinkingApplied → state.thinking_level
        app.handle_async_data(AsyncKind::ThinkingApplied, 0, &serde_json::json!("high"));
        assert_eq!(app.state.thinking_level.as_deref(), Some("high"));
    }

    /// 任务 4.1：会话重建（Messages 应答）重置滚动为贴底跟随（design D5 主路径）。
    #[test]
    fn messages_reload_resets_scroll_to_follow() {
        let mut app = App::new();
        // 钉住态（用户上滚到中段）
        app.scroll = ChatScroll {
            content_len: 0,
            top: 120,
            following: false,
            viewport: 20,
        };

        app.handle_async_data(
            AsyncKind::Messages,
            0,
            &serde_json::json!({"messages": [
                {"role": "user", "content": [{"type": "text", "text": "old session"}]},
                {"role": "assistant", "content": [{"type": "text", "text": "answer"}]}
            ]}),
        );

        assert_eq!(
            app.scroll,
            ChatScroll::default(),
            "重建后恢复贴底跟随（top 归零、following=true）"
        );
        assert!(app.state.entries().len() >= 2, "transcript 已被替换");
    }

    /// 任务 1.2：会话重建（Messages 应答）清空 thinking 单块覆盖——序号键
    /// 跨会话会撞，旧覆盖不得带入新会话（design D6）。
    #[test]
    fn session_reload_clears_thinking_overrides() {
        let mut app = App::new();
        app.thinking_overrides.insert(0, true);
        app.thinking_overrides.insert(2, false);

        app.handle_async_data(
            AsyncKind::Messages,
            0,
            &serde_json::json!({"messages": [
                {"role": "user", "content": [{"type": "text", "text": "new session"}]},
                {"role": "assistant", "content": [{"type": "text", "text": "answer"}]}
            ]}),
        );

        assert!(
            app.thinking_overrides.is_empty(),
            "重建后单块覆盖全部失效"
        );
        assert!(app.state.entries().len() >= 2, "transcript 已被替换");
    }

    /// 任务 2.3：会话重建（Messages 应答）清空 skill 单块覆盖，恢复跟随全局。
    #[test]
    fn session_reload_clears_skill_overrides() {
        let mut app = App::new();
        app.expand_tools = true;
        app.skill_overrides.insert(0, false);
        app.skill_overrides.insert(2, true);

        app.handle_async_data(
            AsyncKind::Messages,
            0,
            &serde_json::json!({"messages": [
                {"role": "user", "content": [{"type": "text", "text": "new session"}]}
            ]}),
        );

        assert!(app.skill_overrides.is_empty(), "重建后 skill 单块覆盖清空");
        assert!(
            app.skill_expanded_effective(0),
            "恢复跟随当前全局展开开关"
        );
    }

    /// fix-host-restore-entry 2.1：会话重建清空本地压缩排队——旧会话
    /// 运行态不带入新会话（tui-app：旧队列状态被重置）。
    #[test]
    fn session_reload_clears_compact_queue() {
        let mut app = App::new();
        app.compact_queue.push(crate::app::attachment::QueuedMessage::text_only("stale queued"));

        app.handle_async_data(
            AsyncKind::Messages,
            0,
            &serde_json::json!({"messages": [
                {"role": "user", "content": [{"type": "text", "text": "new session"}]}
            ]}),
        );

        assert!(app.compact_queue.is_empty(), "重建后本地压缩排队清空");
    }

    /// fix-compact-queue-notice-stale 2.1：会话重建同点清排队提示——
    /// 旧会话的排队提示不带入新会话。
    #[test]
    fn session_reload_clears_compact_queue_notice() {
        let mut app = App::new();
        app.state.compacting = true;
        app.compact_queue.push(crate::app::attachment::QueuedMessage::text_only("stale queued"));
        app.notice = Some((
            format!("{COMPACT_QUEUE_NOTICE_PREFIX} 1 条"),
            Color::Yellow,
        ));

        app.handle_async_data(
            AsyncKind::Messages,
            0,
            &serde_json::json!({"messages": [
                {"role": "user", "content": [{"type": "text", "text": "new session"}]}
            ]}),
        );

        assert!(app.compact_queue.is_empty(), "重建后本地压缩排队清空");
        assert!(app.notice.is_none(), "重建后排队提示应清除: {:?}", app.notice);
    }

    /// fix-compact-queue-notice-stale 2.1：重建清除也是条件式的——
    /// 非排队提示（如其它来源黄条）在重建后保留。
    #[test]
    fn session_reload_keeps_unrelated_notice() {
        let mut app = App::new();
        app.compact_queue.push(crate::app::attachment::QueuedMessage::text_only("stale queued"));
        app.notice = Some(("其它提示".into(), Color::Yellow));

        app.handle_async_data(
            AsyncKind::Messages,
            0,
            &serde_json::json!({"messages": [
                {"role": "user", "content": [{"type": "text", "text": "new session"}]}
            ]}),
        );

        assert!(app.compact_queue.is_empty(), "队列仍应清空");
        assert!(
            app.notice.as_ref().is_some_and(|(t, _)| t == "其它提示"),
            "非排队提示应保留: {:?}",
            app.notice
        );
    }

    #[test]
    fn model_select_opens_with_seq_and_loading() {
        let mut app = App::new();
        app.overlay_seq += 1;
        let seq = app.overlay_seq;
        app.overlay = Some(crate::app::overlay::Overlay::ModelSelect {
            items: vec![],
            loading: true,
            cursor: 0,
            seq,
        });
        // apply 一个空列表（不发命令路径）——idx 越界安全
        if let Some(o) = app.overlay.take() {
            // apply_overlay 需要 commander，空 items 时不会发命令；这里只验证快照语义
            if let crate::app::overlay::Overlay::ModelSelect { items, .. } = &o {
                assert!(items.is_empty());
            }
            app.overlay = Some(o);
        }
        assert!(app.overlay.is_some());
    }

    /// 用真实 extension_ui fixture 回放：请求 → 浮层 → 键驱动 → 回复载荷。
    #[test]
    fn extension_ui_fixture_replay_builds_dialogs_and_replies() {
        use crate::app::overlay::{overlay_key, Overlay, OverlayOutcome};
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/probe/extension_ui/snapshot/transcript.jsonl");
        let content = std::fs::read_to_string(&path).expect("fixture");

        let mut app = App::new();
        let mut requests = Vec::new();
        for line in content.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let wrapper: serde_json::Value = serde_json::from_str(line).unwrap();
            if wrapper.get("dir").and_then(|d| d.as_str()) != Some("in") {
                continue;
            }
            let raw = wrapper.get("raw").cloned().unwrap();
            if raw.get("type").and_then(|t| t.as_str()) == Some("extension_ui_request") {
                requests.push(raw);
            }
        }
        assert!(requests.len() >= 3, "fixture 应含 select/confirm/notify: {}", requests.len());

        // 第 1 个：select → 浮层，导航后提交
        app.handle_extension_request(&requests[0]);
        let mut overlay = app.overlay.take().expect("select 浮层");
        match &mut overlay {
            Overlay::ExtSelect { id, title, options, .. } => {
                assert_eq!(id, "a7b2a469-5f7e-4162-a635-eaefc3a28815");
                assert_eq!(title, "probe select");
                assert_eq!(options, &vec!["first".to_string(), "second".to_string()]);
            }
            other => panic!("{other:?}"),
        }
        // 选 second
        overlay_key(&mut overlay, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        let out = overlay_key(&mut overlay, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        match out {
            OverlayOutcome::Close { reply: Some(v) } => {
                assert_eq!(v["value"], "second");
                assert_eq!(
                    v["id"],
                    "a7b2a469-5f7e-4162-a635-eaefc3a28815"
                );
            }
            other => panic!("{other:?}"),
        }
        app.overlay = None;

        // 第 2 个：confirm → 浮层，直接确认
        app.handle_extension_request(&requests[1]);
        let mut overlay = app.overlay.take().expect("confirm 浮层");
        let out = overlay_key(&mut overlay, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        match out {
            OverlayOutcome::Close { reply: Some(v) } => {
                assert_eq!(v["confirmed"], true);
                assert_eq!(v["id"], "bd2e786b-5ffa-4b89-aa19-6c3c35d1d2b0");
            }
            other => panic!("{other:?}"),
        }
        app.overlay = None;

        // 第 3 个：notify → 状态行通知，无浮层
        app.handle_extension_request(&requests[2]);
        assert!(app.overlay.is_none(), "notify 不产生浮层");
        let (text, _) = app.notice.clone().expect("notify 通知");
        assert!(text.starts_with("probe notify:"), "{text}");
    }

    #[test]
    fn selector_keys_map_per_spec() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let k = |code, mods| KeyEvent::new(code, mods);
        // ctrl+l → 打开模型选择器
        assert_eq!(
            App::key_intent(k(KeyCode::Char('l'), KeyModifiers::CONTROL), false),
            KeyIntent::OpenModelSelect
        );
        // 普通 l → 编辑
        assert_eq!(
            App::key_intent(k(KeyCode::Char('l'), KeyModifiers::NONE), false),
            KeyIntent::Edit
        );
        // ctrl+p / ctrl+shift+p → 循环
        assert_eq!(
            App::key_intent(k(KeyCode::Char('p'), KeyModifiers::CONTROL), false),
            KeyIntent::CycleModelNext
        );
        assert_eq!(
            App::key_intent(
                k(KeyCode::Char('p'), KeyModifiers::CONTROL | KeyModifiers::SHIFT),
                false
            ),
            KeyIntent::CycleModelPrev
        );
        // shift+tab (BackTab) → thinking 循环
        assert_eq!(
            App::key_intent(k(KeyCode::BackTab, KeyModifiers::SHIFT), false),
            KeyIntent::CycleThinking
        );
        // alt+t → thinking 选择器（与 ctrl+t 切换显示互不干扰）
        assert_eq!(
            App::key_intent(k(KeyCode::Char('t'), KeyModifiers::ALT), false),
            KeyIntent::OpenThinkingSelect
        );
        assert_eq!(
            App::key_intent(k(KeyCode::Char('t'), KeyModifiers::CONTROL), false),
            KeyIntent::ToggleThinking
        );
        // 这些意图都需要命令通道（Some 返回）
        assert_eq!(
            routed_intent(KeyCode::Char('l'), KeyModifiers::CONTROL, false),
            Some(KeyIntent::OpenModelSelect)
        );
    }

    #[test]
    fn thinking_selector_state_and_apply() {
        let mut app = App::new();
        app.overlay_seq += 1;
        let seq = app.overlay_seq;
        app.overlay = Some(crate::app::overlay::Overlay::ThinkingSelect {
            levels: vec![],
            loading: true,
            cursor: 0,
            seq,
        });
        // 过期序号丢弃
        app.handle_async_data(
            AsyncKind::ThinkingLevels,
            seq + 1,
            &serde_json::json!({"levels":["low","high"]}),
        );
        match &app.overlay {
            Some(crate::app::overlay::Overlay::ThinkingSelect { loading, .. }) => {
                assert!(*loading);
            }
            other => panic!("{other:?}"),
        }
        // 正确序号填充
        app.handle_async_data(
            AsyncKind::ThinkingLevels,
            seq,
            &serde_json::json!({"levels":["low","high"]}),
        );
        match &app.overlay {
            Some(crate::app::overlay::Overlay::ThinkingSelect { levels, loading, .. }) => {
                assert!(!*loading);
                assert_eq!(levels, &vec!["low".to_string(), "high".to_string()]);
            }
            other => panic!("{other:?}"),
        }
        // cycle_thinking_level 结果
        app.handle_async_data(AsyncKind::CycleThinking, 0, &serde_json::json!({"level":"xhigh"}));
        assert_eq!(app.state.thinking_level.as_deref(), Some("xhigh"));
        app.handle_async_data(AsyncKind::CycleThinking, 0, &serde_json::Value::Null);
        let (text, color) = app.notice.clone().expect("notice");
        assert!(text.contains("无可用"), "{text}");
        assert_eq!(color, Color::Yellow);
    }

    #[test]
    fn ctrl_l_via_handle_key_opens_model_selector() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let (client, dir) = test_commander();
        let commander = client.command_sender();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        app.handle_key(
            KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL),
            &commander,
            &tx,
        );
        // 浮层应打开且 loading
        match &app.overlay {
            Some(crate::app::overlay::Overlay::ModelSelect { loading, seq, .. }) => {
                assert!(*loading, "打开即 loading");
                assert!(*seq >= 1);
            }
            other => panic!("overlay 未打开: {other:?}"),
        }
        // 异步请求已发出：稍候应收到 Models 数据（fake pi 对 get_available_models
        // 回 {success:true} 无 data → items 空但 loading 结束）
        let got = std::time::Instant::now();
        let mut filled = false;
        while got.elapsed() < std::time::Duration::from_secs(3) {
            if let Ok(UiEvent::AsyncData { kind, .. }) =
                rx.recv_timeout(std::time::Duration::from_millis(200))
                && kind == AsyncKind::Models
            {
                filled = true;
                break;
            }
        }
        assert!(filled, "应收到 Models 异步数据");
        app.handle_async_data(
            AsyncKind::Models,
            match &app.overlay {
                Some(crate::app::overlay::Overlay::ModelSelect { seq, .. }) => *seq,
                _ => 0,
            },
            &serde_json::json!({"models":[]}),
        );
        match &app.overlay {
            Some(crate::app::overlay::Overlay::ModelSelect { loading, .. }) => {
                assert!(!*loading, "数据到达后结束 loading");
            }
            other => panic!("{other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 假 pi：switch_session 返回 cancelled=false，随后 get_state / get_messages
    /// 返回可断言的固定数据（4.3 切换链）。
    fn chain_fake_pi(tag: &str, cancelled: bool) -> (pi_shell_rs::rpc::RpcClient, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "chain-pi-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // 切换链四类命令各回固定 data，其余回无 data 的 success（与原脚本同口径）
        let args = crate::test_util::behavior_args(
            &dir,
            serde_json::json!({
                "mode": "echo",
                "default": {"type":"response","id":"{{id}}","success":true},
                "rules": [
                    {
                        "when_types": ["switch_session", "new_session", "fork", "clone"],
                        "reply": {"type":"response","id":"{{id}}","success":true,"data":{"cancelled": cancelled}}
                    },
                    {
                        "when_types": ["get_state"],
                        "reply": {"type":"response","id":"{{id}}","success":true,"data":{"sessionFile":"/s/target.jsonl","model":{"id":"m","name":"TargetModel"},"thinkingLevel":"low","sessionId":"t"}}
                    },
                    {
                        "when_types": ["get_messages"],
                        "reply": {"type":"response","id":"{{id}}","success":true,"data":{"messages":[{"role":"system","content":""},{"role":"user","content":[{"type":"text","text":"switched question"}]},{"role":"assistant","content":[{"type":"text","text":"switched answer"}]}]}}
                    }
                ]
            }),
        );
        // 保留一份供外部检查（测试结束后目录被删，这里另存）
        let _ = std::fs::write(
            "/tmp/last-chain-pi.sh",
            std::fs::read_to_string(std::path::Path::new(&args[1])).unwrap_or_default(),
        );
        let client = pi_shell_rs::rpc::RpcClient::spawn(
            crate::test_util::fake_pi().to_str().unwrap(),
            &args,
        )
        .unwrap();
        (client, dir)
    }

    /// 从回报通道收集 AsyncData（按 kind 过滤，限时）。
    fn collect_async(
        rx: &std::sync::mpsc::Receiver<UiEvent>,
        kinds: &[AsyncKind],
        ms: u64,
    ) -> Vec<(AsyncKind, serde_json::Value)> {
        let mut got = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while std::time::Instant::now() < deadline {
            if let Ok(UiEvent::AsyncData { kind, data, .. }) =
                rx.recv_timeout(std::time::Duration::from_millis(200))
                && kinds.contains(&kind)
            {
                let done = kind == AsyncKind::Messages;
                got.push((kind, data));
                if done {
                    break;
                }
            }
        }
        got
    }

    #[test]
    fn switch_chain_rebuilds_state_and_session_file() {
        let (client, dir) = chain_fake_pi("ok", false);
        let commander = client.command_sender();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        App::spawn_session_chain(
            &commander,
            &tx,
            serde_json::json!({"type": "switch_session", "sessionPath": "/s/old.jsonl"}),
            "switch_session",
            None,
        );
        let got = collect_async(
            &rx,
            &[AsyncKind::StateApplied, AsyncKind::Messages],
            4000,
        );
        assert!(got.iter().any(|(k, _)| *k == AsyncKind::StateApplied), "应有 StateApplied");
        let messages = got
            .iter()
            .find(|(k, _)| *k == AsyncKind::Messages)
            .map(|(_, d)| d.clone())
            .expect("应有 Messages");

        // 应用到 App
        for (kind, data) in &got {
            app.handle_async_data(*kind, 0, data);
        }
        assert_eq!(app.session_file.as_deref(), Some("/s/target.jsonl"), "session_file 刷新");
        assert_eq!(app.state.model.as_deref(), Some("TargetModel"), "模型刷新");
        // transcript 重建为切换后的会话
        let users: Vec<&str> = app
            .state
            .entries()
            .iter()
            .filter_map(|e| match e {
                pi_shell_rs::session::Entry::User { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(users, vec!["switched question"], "{:?}", app.state.entries());
        assert!(app.state.entries().iter().any(|e| matches!(
            e,
            pi_shell_rs::session::Entry::Assistant { .. }
        )));
        let _ = messages;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn switch_chain_cancelled_notifies_without_touching_state() {
        let (client, dir) = chain_fake_pi("cancel", true);
        let commander = client.command_sender();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        // 先有旧状态
        app.state.load_messages(&serde_json::json!({"messages": [
            {"role":"user","content":[{"type":"text","text":"before"}]}
        ]}));

        App::spawn_session_chain(
            &commander,
            &tx,
            serde_json::json!({"type": "switch_session", "sessionPath": "/s/x.jsonl"}),
            "switch_session",
            None,
        );
        // 等 SessionSwitched（不应有 Messages）
        let mut switched = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            if let Ok(ev) = rx.recv_timeout(std::time::Duration::from_millis(200)) {
                match ev {
                    UiEvent::AsyncData { kind: AsyncKind::SessionSwitched, data, .. } => {
                        assert_eq!(
                            data.get("command").and_then(|c| c.as_str()),
                            Some("switch_session")
                        );
                        switched = true;
                        break;
                    }
                    UiEvent::AsyncData { kind: AsyncKind::Messages, .. } => {
                        panic!("cancelled 后不应重建 Messages");
                    }
                    _ => {}
                }
            }
        }
        assert!(switched, "应收到 SessionSwitched");
        // 应用通知 → 黄色取消提示
        app.handle_async_data(
            AsyncKind::SessionSwitched,
            0,
            &serde_json::json!({"command":"switch_session"}),
        );
        let (text, color) = app.notice.clone().expect("cancel notice");
        assert!(text.contains("取消"), "{text}");
        assert_eq!(color, Color::Yellow);
        // 旧状态未动
        assert!(app.state.entries().iter().any(|e| matches!(
            e,
            pi_shell_rs::session::Entry::User { text } if text == "before"
        )));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resume_selector_and_delete_scope_follow_injected_session_cwd() {
        let (anchor, project_dir, file) = crate::app::sessions::anchor_fixture::plant("resume-anchor");
        let mut app = App::new();
        app.set_session_cwd(Some(anchor.clone()));
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        app.open_session_selector(&tx);

        // 选择器异步数据必须来自注入项目目录
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let data = loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match rx.recv_timeout(left) {
                Ok(UiEvent::AsyncData {
                    kind: AsyncKind::SessionList,
                    data,
                    ..
                }) => break data,
                Ok(_) => continue,
                Err(e) => panic!("未收到会话列表: {e}"),
            }
        };
        let items = crate::app::sessions::parse_sessions_json(&data);
        assert!(
            items.iter().any(|i| i.path == file),
            "注入项目目录的会话应在 /resume 列表: {:?}",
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

        // 删除校验以**注入项目目录**为父：目录外的会话必须被拒（越界）
        let outside = std::env::temp_dir().join(format!(
            "anchor-outside-{}-{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&outside, "{\"type\":\"session\",\"id\":\"out\"}\n").unwrap();
        // 无进程命令句柄：删除臂只走本地校验（不触碰 commander）。
        let commander = crate::rpc::CommandSender::disconnected();
        app.overlay = Some(Overlay::SessionSelect {
            items: vec![crate::app::sessions::SessionItem {
                path: outside.clone(),
                id: "out".to_string(),
                name: None,
                first_message: String::new(),
                modified: None,
                cwd: String::new(),
            }],
            cursor: 0,
            loading: false,
            seq: app.overlay_seq,
            confirming: true,
        });
        app.handle_key(
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
            &commander,
            &tx,
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut rejected = false;
        while std::time::Instant::now() < deadline && !rejected {
            match rx.recv_timeout(std::time::Duration::from_millis(100)) {
                Ok(UiEvent::SendFailed { err: msg, .. }) => {
                    assert!(msg.contains("会话目录"), "应为目录越界拒绝: {msg}");
                    rejected = true;
                }
                Ok(_) => continue,
                Err(_) => continue,
            }
        }
        assert!(rejected, "目录外会话的删除应被拒（锚点=注入项目目录）");
        assert!(outside.exists(), "被拒后文件仍在");

        let _ = std::fs::remove_file(&outside);
        crate::app::sessions::anchor_fixture::cleanup(&anchor, &project_dir, &file);
    }

    #[test]
    fn resume_opens_selector_and_fills_via_async() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let (client, dir) = test_commander();
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // /resume 命中本地表 → 打开浮层（loading）
        assert!(crate::app::commands::dispatch(
            &mut app,
            &commander,
            &tx,
            "/resume"
        ));
        match &app.overlay {
            Some(Overlay::SessionSelect { loading, seq, confirming, .. }) => {
                assert!(*loading);
                assert!(*seq >= 1);
                assert!(!*confirming);
            }
            other => panic!("未打开会话选择器: {other:?}"),
        }

        // 键盘路径同样可用（Esc 关闭）
        let seq = match &app.overlay {
            Some(Overlay::SessionSelect { seq, .. }) => *seq,
            _ => 0,
        };
        app.overlay = Some(Overlay::SessionSelect {
            items: Vec::new(),
            cursor: 0,
            loading: true,
            seq,
            confirming: false,
        });
        app.handle_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &commander,
            &tx,
        );
        // loading 中 Esc 可关闭（退出等待）
        assert!(app.overlay.is_none(), "loading 中 Esc 关闭浮层");

        // 重新打开以验证填充
        crate::app::commands::dispatch(&mut app, &commander, &tx, "/resume");
        let seq = match &app.overlay {
            Some(Overlay::SessionSelect { seq, .. }) => *seq,
            other => panic!("重开失败: {other:?}"),
        };

        // SessionList 填充（正确 seq）
        let data = serde_json::json!({"sessions":[
            {"path":"/s/a.jsonl","name":"alpha","firstMessage":"","modifiedMs":1700000000},
            {"path":"/s/b.jsonl","name":null,"firstMessage":"first ask","modifiedMs":1600000000}
        ]});
        app.handle_async_data(AsyncKind::SessionList, seq, &data);
        match &app.overlay {
            Some(Overlay::SessionSelect { items, loading, .. }) => {
                assert!(!*loading, "数据到达结束 loading");
                assert_eq!(items.len(), 2);
                assert_eq!(items[0].name.as_deref(), Some("alpha"));
                assert_eq!(items[1].first_message, "first ask");
            }
            other => panic!("{other:?}"),
        }
        // 过期 seq 丢弃
        app.handle_async_data(AsyncKind::SessionList, seq + 99, &serde_json::json!({"sessions":[]}));
        match &app.overlay {
            Some(Overlay::SessionSelect { items, .. }) => assert_eq!(items.len(), 2),
            other => panic!("{other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_and_clone_dispatch_send_their_commands() {
        // 录制假 pi：断言 /new 与 /clone 发出正确命令类型（5.1）
        let (client, dir, log) = recording_commander("newclone", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        app.editor.replace("/new");
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/new"));
        assert!(app.editor.is_empty(), "命令后输入清空");
        let content = read_log_until(&log, "new_session", 2000).expect("应发出 new_session");
        assert!(content.contains(r#""type":"new_session""#), "{content}");

        app.editor.replace("/clone");
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/clone"));
        let content = read_log_until(&log, "clone", 2000).expect("应发出 clone");
        assert!(content.contains(r#""type":"clone""#), "{content}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tree_and_session_info_open_and_fill() {
        let (client, dir) = test_commander();
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // /tree → loading 浮层
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/tree"));
        let seq = match &app.overlay {
            Some(Overlay::Tree { loading, seq, .. }) => {
                assert!(*loading);
                *seq
            }
            other => panic!("未打开树: {other:?}"),
        };
        // get_tree 数据到达 → 行构建
        app.handle_async_data(
            AsyncKind::Tree,
            seq,
            &serde_json::json!({
                "leafId": "n2",
                "tree": [{
                    "entry": {"type":"message","id":"n1","message":{"role":"user","content":[{"type":"text","text":"root q"}]}},
                    "children": [{
                        "entry": {"type":"message","id":"n2","message":{"role":"assistant","content":[{"type":"text","text":"answer"}]}},
                        "children": []
                    }]
                }]
            }),
        );
        match &app.overlay {
            Some(Overlay::Tree { rows, loading, leaf_id, .. }) => {
                assert!(!*loading);
                assert_eq!(leaf_id.as_deref(), Some("n2"));
                assert_eq!(rows.len(), 2);
                assert!(rows[1].is_leaf);
            }
            other => panic!("{other:?}"),
        }
        // /session → Info 浮层 + stats 填充
        app.editor.replace("/session");
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/session"));
        let seq = match &app.overlay {
            Some(Overlay::Info { loading, seq, .. }) => {
                assert!(*loading);
                *seq
            }
            other => panic!("未打开 info: {other:?}"),
        };
        app.handle_async_data(
            AsyncKind::Stats,
            seq,
            &serde_json::json!({
                "sessionId": "abc123",
                "userMessages": 3, "assistantMessages": 4, "toolCalls": 5,
                "totalMessages": 12,
                "tokens": {"total": 9876},
                "cost": 0.042
            }),
        );
        match &app.overlay {
            Some(Overlay::Info { lines, loading, .. }) => {
                assert!(!*loading);
                let joined = lines.join("\n");
                assert!(joined.contains("abc123"), "{joined}");
                assert!(joined.contains("9876"), "{joined}");
                assert!(joined.contains("$0.042"), "{joined}");
                assert!(joined.contains("3 用户"), "{joined}");
            }
            other => panic!("{other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 带会话统计应答的假 pi：记录每条请求，`get_session_stats` 返回完整
    /// SessionStats（累计 tokens/cost + contextUsage），其余命令仅回 success。
    ///
    /// 输入: tag — 临时目录后缀；stats_ok — false 时该命令回 success:false
    ///       （验证失败静默路径）
    /// 输出: (RpcClient, 临时目录, 请求日志路径)
    fn stats_fake_pi(
        tag: &str,
        stats_ok: bool,
        null_percent: bool,
    ) -> (pi_shell_rs::rpc::RpcClient, std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "stats-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("recv.log");
        // percent=null 变体：压缩后尚无新响应（pi 同款降级来源）。
        let stats_reply = if stats_ok && null_percent {
            serde_json::json!({"type":"response","id":"{{id}}","success":true,"data":{"sessionId":"s1","tokens":{"input":1200,"output":340,"cacheRead":8000,"cacheWrite":0,"total":9540},"cost":0.012,"contextUsage":{"tokens":null,"contextWindow":1024000,"percent":null}}})
        } else if stats_ok {
            serde_json::json!({"type":"response","id":"{{id}}","success":true,"data":{"sessionId":"s1","tokens":{"input":1200,"output":340,"cacheRead":8000,"cacheWrite":0,"total":9540},"cost":0.012,"contextUsage":{"tokens":462848,"contextWindow":1024000,"percent":45.2}}})
        } else {
            serde_json::json!({"type":"response","id":"{{id}}","success":false,"error":"stats unavailable"})
        };
        let args = crate::test_util::behavior_args(
            &dir,
            serde_json::json!({
                "mode": "echo",
                "log": log,
                "default": {"type":"response","id":"{{id}}","success":true},
                "rules": [{"when": "get_session_stats", "reply": stats_reply}]
            }),
        );
        let client = pi_shell_rs::rpc::RpcClient::spawn(
            crate::test_util::fake_pi().to_str().unwrap(),
            &args,
        )
        .unwrap();
        (client, dir, log)
    }

    /// 统计请求次数（日志中命令出现次数）。
    fn stats_request_count(log: &std::path::Path) -> usize {
        std::fs::read_to_string(log)
            .map(|c| c.matches("get_session_stats").count())
            .unwrap_or(0)
    }

    #[test]
    fn stats_refresh_throttles_streaming_but_edges_force() {
        let (client, dir, log) = stats_fake_pi("throttle", true, false);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // 首次（无窗口）→ 发出
        app.request_stats_snapshot(&commander, &tx, false);
        assert!(
            read_log_until(&log, "get_session_stats", 2000).is_some_and(|c| c.contains("get_session_stats")),
            "首次应发出 get_session_stats"
        );
        // 窗口内再次（流式路径）→ 跳过
        app.request_stats_snapshot(&commander, &tx, false);
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert_eq!(stats_request_count(&log), 1, "1s 内流式重复触发只发一次");
        // 边沿路径（force）→ 不受窗口限制
        app.request_stats_snapshot(&commander, &tx, true);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline && stats_request_count(&log) < 2 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(stats_request_count(&log), 2, "force 应跳过节流");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stats_refresh_edges_map_and_failure_is_silent() {
        let (client, dir, log) = stats_fake_pi("edges", true, false);
        let commander = client.command_sender();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // agent_end → 强制刷新
        app.apply_core_event(&serde_json::json!({"type":"agent_end"}), &commander, &tx);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline && stats_request_count(&log) < 1 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(stats_request_count(&log), 1, "agent_end 应触发刷新");

        // compaction_end 不因节流窗口被吞（spec：压缩后 ? 降级需立即生效）
        app.apply_core_event(&serde_json::json!({"type":"compaction_end"}), &commander, &tx);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline && stats_request_count(&log) < 2 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(stats_request_count(&log), 2, "compaction_end 应强制刷新");

        // message_update → 节流刷新（窗口内第二条被吞）
        app.apply_core_event(&serde_json::json!({"type":"message_update"}), &commander, &tx);
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(stats_request_count(&log), 2, "刚刷过的流式事件应被节流");

        // 响应到达 → 快照落地
        let mut snapshot = None;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline && snapshot.is_none() {
            if let Ok(UiEvent::AsyncData { kind, seq, data }) =
                rx.recv_timeout(std::time::Duration::from_millis(300))
            {
                snapshot = Some((kind, seq, data));
            }
        }
        let (kind, seq, data) = snapshot.expect("应收到 stats 响应");
        assert_eq!(kind, AsyncKind::StatsSnapshot);
        app.handle_async_data_with_edges(kind, seq, &data, &commander, &tx);
        let stats = app.state.stats.as_ref().expect("快照应落地");
        assert_eq!(stats.total_tokens, 9540);
        assert_eq!(stats.context.as_ref().unwrap().window, 1024000);

        // 失败静默：success:false → 不落 SendFailed、不清旧快照
        let (client2, dir2, _log2) = stats_fake_pi("statsfail", false, false);
        let commander2 = client2.command_sender();
        let (tx2, rx2) = std::sync::mpsc::channel::<UiEvent>();
        app.last_stats_fetch = None;
        app.request_stats_snapshot(&commander2, &tx2, true);
        let err = rx2.recv_timeout(std::time::Duration::from_secs(3));
        assert!(
            !matches!(err, Ok(UiEvent::SendFailed { .. })),
            "快照刷新失败不得弹红条: {err:?}"
        );
        assert_eq!(
            app.state.stats.as_ref().map(|s| s.total_tokens),
            Some(9540),
            "失败保留旧快照"
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    /// 端到端（add-status-line-context-usage 4.1）：agent_end 边沿发出
    /// get_session_stats，响应落地后状态行出现累计 totals 与上下文档；
    /// compaction_end 后 pi 返回 percent=null → 状态行显示 `?/1.0M`。
    #[test]
    fn end_to_end_agent_end_and_compaction_update_header() {
        // 阶段 1：agent_end → 45.2%/1.0M
        let (client, dir, _log) = stats_fake_pi("e2e", true, false);
        let commander = client.command_sender();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.apply_core_event(
            &serde_json::json!({"type":"agent_end","messages":[]}),
            &commander,
            &tx,
        );
        // 模拟事件循环：收 AsyncData 直到快照落地
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline && app.state.stats.is_none() {
            if let Ok(UiEvent::AsyncData { kind, seq, data }) =
                rx.recv_timeout(std::time::Duration::from_millis(300))
            {
                app.handle_async_data(kind, seq, &data);
            }
        }
        let line = crate::app::view::header_line(&app.state, None, None, None, 160);
        let visible: String = line.spans.iter().map(|s| s.content.to_string()).collect();
        assert!(visible.contains("↑1.2k"), "{visible}");
        assert!(visible.contains("$0.012"), "{visible}");
        assert!(visible.contains("45.2%/1.0M"), "{visible}");

        // 阶段 2：compaction_end → pi 回报 percent=null → `?/1.0M`
        let (client2, dir2, _log2) = stats_fake_pi("e2e-null", true, true);
        let commander2 = client2.command_sender();
        let (tx2, rx2) = std::sync::mpsc::channel::<UiEvent>();
        let mut app2 = App::new();
        app2.apply_core_event(
            &serde_json::json!({"type":"compaction_end"}),
            &commander2,
            &tx2,
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline && app2.state.stats.is_none() {
            if let Ok(UiEvent::AsyncData { kind, seq, data }) =
                rx2.recv_timeout(std::time::Duration::from_millis(300))
            {
                app2.handle_async_data(kind, seq, &data);
            }
        }
        let line = crate::app::view::header_line(&app2.state, None, None, None, 160);
        let visible: String = line.spans.iter().map(|s| s.content.to_string()).collect();
        assert!(visible.contains("?/1.0M"), "压缩后应降级为 ?: {visible}");
        assert!(!visible.contains("45.2%"), "{visible}");

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn session_switch_window_hides_then_restores_stats() {
        let mut app = App::new();
        app.state.apply_session_stats(&serde_json::json!({
            "tokens": {"input": 1200, "output": 340, "cacheRead": 8000, "cacheWrite": 0, "total": 9540},
            "cost": 0.012,
            "contextUsage": {"tokens": 462848, "contextWindow": 1024000, "percent": 45.2}
        }));
        app.state.usage = Some(crate::session::Usage {
            input: 1200,
            output: 340,
            cache_read: 8000,
            cache_write: 0,
            total_tokens: 9540,
            ..Default::default()
        });
        assert!(app.state.stats.is_some());

        // 切会话：transcript 重建 → 累计快照与 usage 清空（CH% 同步隐藏）
        app.handle_async_data(AsyncKind::Messages, 0, &serde_json::json!({"messages":[]}));
        assert!(app.state.stats.is_none(), "重建后旧会话累计必须清空");
        assert!(app.state.usage.is_none(), "usage 清空 → CH% 隐藏");

        // 新会话 stats 到达 → 恢复
        app.handle_async_data(
            AsyncKind::StatsSnapshot,
            0,
            &serde_json::json!({
                "tokens": {"input": 5, "output": 1, "cacheRead": 0, "cacheWrite": 0, "total": 6},
                "cost": 0.0,
                "contextUsage": {"tokens": 6, "contextWindow": 1024000, "percent": 0.0}
            }),
        );
        assert_eq!(app.state.stats.as_ref().map(|s| s.total_tokens), Some(6));
    }

    #[test]
    fn tree_and_info_overlays_close_on_esc() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let (client, dir) = test_commander();
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        crate::app::commands::dispatch(&mut app, &commander, &tx, "/tree");
        assert!(app.overlay.is_some());
        app.handle_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &commander,
            &tx,
        );
        // loading 中 Esc 也应关闭（overlay_key Info/Tree 的 Esc 臂）
        assert!(app.overlay.is_none(), "Esc 关闭树浮层");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_delete_two_stage_resets_confirming() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let (client, dir) = test_commander();
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // 打开选择器并填充一项
        crate::app::commands::dispatch(&mut app, &commander, &tx, "/resume");
        let seq = match &app.overlay {
            Some(Overlay::SessionSelect { seq, .. }) => *seq,
            other => panic!("{other:?}"),
        };
        app.handle_async_data(
            AsyncKind::SessionList,
            seq,
            &serde_json::json!({"sessions":[
                {"path":"/nonexistent/deletable.jsonl","name":"victim","firstMessage":"","modifiedMs":1}
            ]}),
        );
        let ctrl_d = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);

        // 第一次 ctrl+d → 确认态（不关窗、不删除）
        app.handle_key(ctrl_d, &commander, &tx);
        match &app.overlay {
            Some(Overlay::SessionSelect { confirming, items, .. }) => {
                assert!(*confirming, "进入确认态");
                assert_eq!(items.len(), 1);
            }
            other => panic!("{other:?}"),
        }

        // 第二次 ctrl+d → Delete 臂执行：确认态复位、浮层保持（等异步刷新）
        app.handle_key(ctrl_d, &commander, &tx);
        match &app.overlay {
            Some(Overlay::SessionSelect { confirming, .. }) => {
                assert!(!*confirming, "Delete 后确认态复位");
            }
            other => panic!("浮层应保持: {other:?}"),
        }

        // 删除线程对不存在路径失败 → 稍后出现红色通知（路径校验失败）
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut saw_fail = false;
        while std::time::Instant::now() < deadline && !saw_fail {
            if let Ok(UiEvent::SendFailed { err: msg, .. }) =
                _rx.recv_timeout(std::time::Duration::from_millis(200))
            {
                saw_fail = msg.contains("删除失败");
            }
        }
        assert!(saw_fail, "不存在的路径删除应失败并通知");

        // Esc 退出浮层
        app.handle_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &commander,
            &tx,
        );
        assert!(app.overlay.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compact_command_sends_and_clears_input() {
        let (client, dir, log) = recording_commander("compact", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.editor.replace("/compact make it tiny");
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/compact make it tiny"));
        assert!(app.editor.is_empty());
        let content = read_log_until(&log, "compact", 2000).expect("compact 应发出");
        assert!(content.contains(r#""type":"compact""#), "{content}");
        assert!(content.contains("make it tiny"), "customInstructions 透传: {content}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn submit_during_compaction_queues_locally() {
        let (client, dir, log) = recording_commander("cqueue", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.state.compacting = true;

        app.editor.replace("wait for compact");
        app.submit_as(&commander, &tx, "prompt");

        // 本地排队：输入清空、队列可见、通知黄字
        assert!(app.editor.is_empty());
        assert_eq!(app.compact_queue, vec![crate::app::attachment::QueuedMessage::text_only("wait for compact")]);
        let (text, color) = app.notice.clone().expect("排队通知");
        assert!(text.contains("压缩进行中"), "{text}");
        assert_eq!(color, Color::Yellow);

        // 压缩结束边沿补发：每条 prompt 带 steeringBehavior=steer
        app.state.compacting = false;
        app.flush_compact_queue(&commander, &tx);
        assert!(app.compact_queue.is_empty(), "补发后队列清空");
        // fix-compact-queue-notice-stale 2.2：补发同点清排队提示
        assert!(app.notice.is_none(), "补发后排队提示应清: {:?}", app.notice);
        let content = read_log_until(&log, "steer", 2000).expect("补发应带 steer");
        assert!(content.contains(r#""streamingBehavior":"steer""#), "{content}");
        assert!(content.contains("wait for compact"), "{content}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compaction_end_clears_queue_notice() {
        // fix-compact-queue-notice-stale 1.2：补发同点清排队提示
        let (client, dir, _log) = recording_commander("cnotice", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.state.compacting = true;

        app.editor.replace("queued while compacting");
        app.submit_as(&commander, &tx, "prompt");
        assert!(app.notice.is_some(), "排队应有黄条");

        // compaction_end 走 apply_core_event（与事件循环 Rpc 分支同源）：
        // 队列补发清空的同时，排队提示也应消失
        app.apply_core_event(
            &serde_json::json!({"type": "compaction_end", "reason": "manual", "aborted": false}),
            &commander,
            &tx,
        );
        assert!(app.compact_queue.is_empty(), "队列应清空");
        assert!(app.notice.is_none(), "排队提示应随补发消失: {:?}", app.notice);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn flush_keeps_unrelated_notice() {
        // fix-compact-queue-notice-stale 1.3：条件清除——其它来源的提示不误清
        let (client, dir, _log) = recording_commander("ckeep", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.state.compacting = true;

        // 排队产生黄条后，被另一事件（附件上限）覆盖为不同文案
        app.editor.replace("queued msg");
        app.submit_as(&commander, &tx, "prompt");
        for i in 0..app.attachments_max() {
            assert!(app.push_attachment(clip_png(1, 1, &[i as u8])).is_ok(), "第 {i} 张应入夹");
        }
        assert!(!app.paste_from(Some(clip_png(1, 1, b"x")), None), "超限应拒绝");
        let (over_text, _) = app.notice.clone().expect("超限黄条");
        assert!(over_text.contains("附件已达上限"), "{over_text}");

        // flush 清队列，但保留非排队提示
        app.state.compacting = false;
        app.flush_compact_queue(&commander, &tx);
        assert!(app.compact_queue.is_empty(), "队列应清空");
        let (kept, color) = app.notice.clone().expect("非排队提示应保留");
        assert!(kept.contains("附件已达上限"), "不应被清: {kept}");
        assert_eq!(color, Color::Yellow);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compact_end_edge_without_queue_is_noop() {
        let (client, dir, _log) = recording_commander("cempty", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.flush_compact_queue(&commander, &tx); // 空队列不 panic、无副作用
        assert!(app.compact_queue.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stub_commands_intercept_locally_without_rpc() {
        // spec：未支持命令提示桩——拦截、黄条、不发任何 RPC
        let (client, dir, log) = recording_commander("stub", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        for (cmd, keyword) in [
            ("/login", "预登录"),
            ("/logout", "auth.json"),
            ("/share", "网络上报"),
            ("/bug", "网络上报"),
        ] {
            app.editor.replace(cmd);
            assert!(
                crate::app::commands::dispatch(&mut app, &commander, &tx, cmd),
                "{cmd} 应命中本地命令"
            );
            assert!(app.editor.is_empty(), "{cmd} 执行后输入清空");
            let (text, color) = app.notice.clone().unwrap_or_default();
            assert!(text.contains(keyword), "{cmd} 提示应含 {keyword}: {text}");
            assert_eq!(color, Color::Yellow, "{cmd} 应为黄条");
            assert!(!app.should_quit);
        }

        // 未发送任何 RPC：日志文件应始终为空
        std::thread::sleep(std::time::Duration::from_millis(600));
        let sent = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(sent.trim().is_empty(), "桩命令不应发送 RPC，实际: {sent}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── 斜杠补全菜单（spec：菜单键位与应用） ──

    /// 逐字键入文本（每键走完整 handle_key 路径）。
    fn type_text(app: &mut App, cmd: &CommandSender, tx: &Sender<UiEvent>, text: &str) {
        for ch in text.chars() {
            app.handle_key(
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
                cmd,
                tx,
            );
        }
    }

    #[test]
    fn completion_menu_opens_on_slash_and_navigates() {
        let (client, dir, _log) = recording_commander("cmenu", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        type_text(&mut app, &commander, &tx, "/");
        assert!(app.completion.open, "行首 / 应开菜单");
        assert_eq!(app.completion.items.len(), 24, "应列出全部 24 个命令");
        assert_eq!(app.completion.selected, 0);

        // ↓/↑/翻页
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &commander, &tx);
        assert_eq!(app.completion.selected, 1);
        app.handle_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE), &commander, &tx);
        assert_eq!(app.completion.selected, 6);
        app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE), &commander, &tx);
        assert_eq!(app.completion.selected, 5);
        // 边界夹取
        for _ in 0..30 {
            app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE), &commander, &tx);
        }
        assert_eq!(app.completion.selected, 0, "上边界夹取");

        // Esc 只关菜单、不清输入（spec）
        app.editor.replace("/th");
        app.handle_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE), &commander, &tx);
        assert!(app.completion.open);
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &commander, &tx);
        assert!(!app.completion.open, "Esc 关菜单");
        assert_eq!(app.editor.text(), "/thi", "Esc 不清输入");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn completion_best_match_and_typing_refresh() {
        let (client, dir, _log) = recording_commander("cbest", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        type_text(&mut app, &commander, &tx, "/thi");
        assert!(app.completion.open);
        assert_eq!(app.completion.items[0].value, "thinking", "thi 首项应为 thinking");
        assert_eq!(app.completion.selected, 0, "预选最佳匹配");
        assert!(app.completion.items[0]
            .description
            .as_deref()
            .unwrap()
            .contains("<level>"), "说明列含参数提示");

        // 继续输入不存在的字符 → 无匹配收起
        for ch in "zz".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE), &commander, &tx);
        }
        assert!(!app.completion.open, "无匹配收起");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn completion_tab_applies_without_submit() {
        let (client, dir, log) = recording_commander("ctab", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        type_text(&mut app, &commander, &tx, "/resu");
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &commander, &tx);
        assert_eq!(app.editor.text(), "/resume ", "Tab 应用并补空格");
        assert_eq!(app.editor.col(), 8, "光标在空格后");
        assert!(!app.completion.open, "应用后关菜单");
        // Tab 不提交：无 prompt 发出
        std::thread::sleep(std::time::Duration::from_millis(400));
        let sent = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(!sent.contains("prompt"), "Tab 不应发送: {sent}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn completion_enter_applies_then_submits() {
        let (client, dir, _log) = recording_commander("center", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        type_text(&mut app, &commander, &tx, "/resu");
        assert!(app.completion.open);
        // 回车 = 应用补全 + 立即提交（/resume → 打开会话选择器）
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &commander, &tx);
        assert!(
            matches!(app.overlay, Some(Overlay::SessionSelect { .. })),
            "提交 /resume 应打开会话选择器: {:?}",
            app.overlay
        );
        assert!(app.editor.is_empty(), "提交后输入清空");
        assert!(!app.completion.open);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── Tab 强制路径补全（spec：path-completion） ──

    #[test]
    fn timer_redraw_due_gates_on_running_tool() {
        use std::time::Duration;
        // 无运行中工具 → 永不重绘
        assert!(!App::timer_redraw_due(false, Duration::from_secs(10)));
        // 有运行中工具但未到 1s → 不重绘
        assert!(!App::timer_redraw_due(true, Duration::from_millis(999)));
        // 有运行中工具且 ≥1s → 重绘（Elapsed 走字）
        assert!(App::timer_redraw_due(true, Duration::from_secs(1)));
        assert!(App::timer_redraw_due(true, Duration::from_secs(5)));
    }

    #[test]
    fn key_intent_tab_triggers_force_path() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let k = |code, mods| KeyEvent::new(code, mods);
        // Tab（无修饰）= 强制路径补全；修饰 Tab 不触发（对齐 pi 仅裸 Tab）
        assert_eq!(App::key_intent(k(KeyCode::Tab, KeyModifiers::NONE), false), KeyIntent::ForcePath);
        assert_eq!(App::key_intent(k(KeyCode::Tab, KeyModifiers::NONE), true), KeyIntent::ForcePath);
        assert_eq!(App::key_intent(k(KeyCode::Tab, KeyModifiers::CONTROL), false), KeyIntent::Ignore);
        // shift+tab（BackTab）仍为 thinking 循环
        assert_eq!(App::key_intent(k(KeyCode::BackTab, KeyModifiers::NONE), false), KeyIntent::CycleThinking);
    }

    #[test]
    fn open_path_completion_single_applies_zero_none_multi_menu() {
        let (client, dir, _log) = recording_commander("pathopen", r#"{"steering":[],"followUp":[]}"#);
        let _commander = client.command_sender();
        let (_tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // 恰 1 条（repo cwd：src/mai 仅命中 main.rs）→ Applied 且值已按 Path 规则拼好
        app.editor.replace("src/mai");
        match app.open_path_completion(true, true) {
            PathOpen::Applied => {}
            other => panic!("恰 1 条应 Applied: {other:?}"),
        }
        assert_eq!(app.editor.text(), "src/main.rs", "无 @、无尾随空格");
        assert_eq!(app.editor.col(), "src/main.rs".chars().count(), "光标在插入文本后");
        assert!(!app.completion.open, "自动应用不开菜单");

        // 0 条 → None（静默）
        app.editor.replace("src/zzz");
        assert!(matches!(app.open_path_completion(true, true), PathOpen::None));
        assert!(!app.completion.open);

        // 多条 → Menu（force 态、kind Path、目录优先）
        app.editor.replace("src/");
        match app.open_path_completion(true, true) {
            PathOpen::Menu(st) => {
                assert!(st.open && st.force, "{st:?}");
                assert!(matches!(st.kind, Some(autocomplete::CompletionKind::Path)));
                assert!(st.items.len() > 1, "多候选: {:?}", st.items);
                assert!(st.items[0].label.ends_with('/'), "目录优先: {:?}", st.items[0]);
            }
            other => panic!("多条应 Menu: {other:?}"),
        }

        // 空输入 + force → Menu（cwd 多候选）；非 force 空 token → None
        app.editor.replace("");
        assert!(matches!(app.open_path_completion(true, true), PathOpen::Menu(_)));
        assert!(matches!(app.open_path_completion(false, true), PathOpen::None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 进程 cwd 对照标记文件的清理守卫（`fix-completion-cwd-scope` D4）：
    /// 锚点敏感用例在 pi-shell 进程 cwd（仓根）临时放一个 `launch-only.txt`
    /// 作负例对照——断言 panic 时也随 Drop 删掉，不给仓根留残留。
    struct LaunchMarker(std::path::PathBuf);

    impl Drop for LaunchMarker {
        /// 功能: 删掉标记文件（错误忽略）；输入: self（持有标记路径）；
        /// 输出: 无返回值，副作用为尽力删除
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// 造唯一临时锚点目录并放入一个标记文件（补全锚点敏感用例共用，D4）。
    ///
    /// 功能: 在系统临时目录建唯一目录 → 写入标记文件 → 建一个同级子目录
    ///       （保证顶层候选 ≥2 条，避开 force+显式 Tab 的单条自动应用分支）；
    /// 输入: tag — 目录名前缀（同一测试内唯一）；marker — 目录内文件名；
    /// 输出: (规范化后的锚点目录, 标记文件路径)；调用方用 `remove_dir_all`
    ///       删锚点目录即可连带清理
    fn plant_completion_anchor(tag: &str, marker: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let raw = std::env::temp_dir().join(format!(
            "completion-anchor-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&raw).unwrap();
        let file = raw.join(marker);
        std::fs::write(&file, "anchor\n").unwrap();
        std::fs::create_dir_all(raw.join("subdir")).unwrap();
        (crate::app::sessions::normalize_cwd(&raw), file)
    }

    /// 任务 1.2：`effective_cwd()` 回退链——注入取规范化锚点、未注入回退
    /// 进程 cwd、注入 `None` 复位（`fix-completion-cwd-scope` D1）。
    #[test]
    fn effective_cwd_follows_injected_session_cwd() {
        let mut app = App::new();
        let proc = std::env::current_dir().unwrap_or_default();
        assert_eq!(app.effective_cwd(), proc, "未注入应回退进程 cwd");

        // 注入临时目录 → 返回规范化值（canonicalize + 剥 verbatim，
        // set_session_cwd 已统一 normalize_cwd）
        let (anchor, _file) = plant_completion_anchor("effective", "anchor-only.txt");
        app.set_session_cwd(Some(anchor.clone()));
        assert_eq!(app.effective_cwd(), anchor, "已注入应取锚点");

        // 相对路径注入 → 归一为绝对路径
        app.set_session_cwd(Some(std::path::PathBuf::from(".")));
        assert!(app.effective_cwd().is_absolute(), "相对注入应绝对化");

        // 复位 None → 回到进程 cwd（TUI/未带 --cwd 启动行为不变）
        app.set_session_cwd(None);
        assert_eq!(app.effective_cwd(), proc, "复位后应回退进程 cwd");
        let _ = std::fs::remove_dir_all(&anchor);
    }

    /// 任务 3.1：注入锚点 ≠ 进程 cwd 时，Tab 路径补全列锚点目录
    /// （`fix-completion-cwd-scope` D4；spec path-completion：注入工作目录
    /// 与进程 cwd 不一致）。
    #[test]
    fn path_completion_anchors_on_injected_session_cwd() {
        // 对照组：进程 cwd（仓根）放 launch-only.txt，锚点目录放 anchor-only.txt
        let launch_marker = std::env::current_dir()
            .unwrap_or_default()
            .join("launch-only.txt");
        std::fs::write(&launch_marker, "launch\n").unwrap();
        let _guard = LaunchMarker(launch_marker);

        let (anchor, _file) = plant_completion_anchor("path", "anchor-only.txt");
        let mut app = App::new();
        app.set_session_cwd(Some(anchor.clone()));

        // 非空 token（非 force）：候选来自锚点目录，不含进程 cwd 条目
        app.editor.replace("anchor-");
        match app.open_path_completion(false, true) {
            PathOpen::Menu(st) => {
                assert!(
                    st.items.iter().any(|i| i.label == "anchor-only.txt"),
                    "应列锚点条目: {:?}",
                    st.items
                );
                assert!(
                    !st.items.iter().any(|i| i.label == "launch-only.txt"),
                    "不应列进程 cwd 条目: {:?}",
                    st.items
                );
            }
            other => panic!("锚点命中应开菜单: {other:?}"),
        }

        // 空 token + force（空白前缀按 Tab）：列锚点顶层而非进程 cwd 顶层
        app.editor.replace("");
        match app.open_path_completion(true, true) {
            PathOpen::Menu(st) => {
                assert!(
                    st.items.iter().any(|i| i.label == "anchor-only.txt"),
                    "空白+Tab 应列锚点顶层: {:?}",
                    st.items
                );
                assert!(
                    !st.items.iter().any(|i| i.label == "launch-only.txt"),
                    "不应列进程 cwd 顶层: {:?}",
                    st.items
                );
            }
            other => panic!("空白+Tab 应列锚点顶层: {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&anchor);
    }

    /// 任务 3.2：注入锚点 ≠ 进程 cwd 时，`@` 文件补全列锚点目录
    /// （`fix-completion-cwd-scope` D4；spec file-completion：注入工作目录
    /// 与进程 cwd 不一致）。
    #[test]
    fn at_file_completion_anchors_on_injected_session_cwd() {
        // 对照组同 3.1：进程 cwd 的 launch-only.txt 不得混进候选
        let launch_marker = std::env::current_dir()
            .unwrap_or_default()
            .join("launch-only.txt");
        std::fs::write(&launch_marker, "launch\n").unwrap();
        let _guard = LaunchMarker(launch_marker);

        let (anchor, _file) = plant_completion_anchor("atfile", "anchor-only.txt");
        let mut app = App::new();
        app.set_session_cwd(Some(anchor.clone()));

        // 编辑器输入 @anchor → refresh_completion 重算（fd 递归根同为锚点）
        app.editor.replace("@anchor");
        app.refresh_completion();
        assert!(app.completion.open, "@应开文件菜单");
        assert!(
            matches!(app.completion.kind, Some(autocomplete::CompletionKind::AtFile)),
            "kind 应为 AtFile: {:?}",
            app.completion.kind
        );
        assert!(
            app.completion.items.iter().any(|i| i.value == "@anchor-only.txt"),
            "候选应来自锚点目录: {:?}",
            app.completion.items
        );
        assert!(
            !app.completion.items.iter().any(|i| i.label.contains("launch-only")),
            "不应含进程 cwd 条目: {:?}",
            app.completion.items
        );
        let _ = std::fs::remove_dir_all(&anchor);
    }

    #[test]
    fn tab_force_path_end_to_end() {
        let (client, dir, log) = recording_commander("tabpath", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();

        // ① 空输入 + Tab → 开 cwd 列表（force、kind Path）
        let mut app = App::new();
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &commander, &tx);
        assert!(app.completion.open, "空白+Tab 开菜单");
        assert!(matches!(app.completion.kind, Some(autocomplete::CompletionKind::Path)));
        assert!(app.completion.force, "Tab 打开的菜单为 force 态");
        assert!(app.completion.items.len() > 1, "cwd 多候选");
        assert!(app.editor.is_empty(), "输入不变");

        // ② 斜杠上下文（/mo）不触发路径菜单
        let mut app = App::new();
        type_text(&mut app, &commander, &tx, "/mo");
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &commander, &tx);
        assert!(!app.completion.open, "前置：Esc 关斜杠菜单");
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &commander, &tx);
        assert!(!app.completion.open, "/mo+Tab 不开路径菜单");
        assert_eq!(app.editor.text(), "/mo", "输入不变");

        // ③ src/mai 恰 1 条 → 单条直接插入且无 prompt 发出
        let mut app = App::new();
        type_text(&mut app, &commander, &tx, "src/mai");
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &commander, &tx);
        assert_eq!(app.editor.text(), "src/main.rs", "单条直接插入");
        assert!(!app.completion.open);
        std::thread::sleep(std::time::Duration::from_millis(400));
        let sent = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(!sent.contains("prompt"), "Tab 不应发送 prompt: {sent}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn force_menu_lifecycle_refilters_and_closes() {
        let (client, dir, _log) = recording_commander("forcelife", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // 空白 + Tab → cwd 列表（force）
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &commander, &tx);
        assert!(app.completion.open && app.completion.force);

        // 继续输入 `src/` → 刷新为 src/ 内容（下钻）
        type_text(&mut app, &commander, &tx, "src/");
        assert!(app.completion.open && app.completion.force, "下钻保持打开");
        assert!(
            app.completion.items.iter().any(|i| i.value == "src/main.rs"),
            "应刷新为 src/ 内容: {:?}",
            app.completion.items
        );

        // 退格至光标前为空白 → 退回 cwd 顶层列表（不关）
        for _ in 0..4 {
            app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE), &commander, &tx);
        }
        assert!(app.editor.is_empty(), "退格至空白");
        assert!(app.completion.open, "退格回空白不关菜单");
        assert!(app.completion.force, "force 态保持");
        assert!(
            app.completion.items.iter().any(|i| i.value == "src/"),
            "退回 cwd 顶层列表: {:?}",
            app.completion.items
        );

        // 指向不存在的目录 → 静默关闭（无错误提示）
        type_text(&mut app, &commander, &tx, "src/nope/");
        assert!(!app.completion.open, "零候选关闭");
        assert!(app.notice.is_none(), "无错误提示");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn enter_semantics_split_by_kind() {
        let (client, dir, log) = recording_commander("enterkind", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();

        // ① 斜杠菜单回车：应用后 fall-through 提交（/resume → 会话选择器）
        let mut app = App::new();
        type_text(&mut app, &commander, &tx, "/resu");
        assert!(app.completion.open);
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &commander, &tx);
        assert!(app.editor.is_empty(), "斜杠回车提交（输入清空）");
        assert!(
            matches!(app.overlay, Some(Overlay::SessionSelect { .. })),
            "提交 /resume: {:?}",
            app.overlay
        );

        // ② @ 菜单回车：只应用不提交（输入保留、无 prompt）
        let mut app = App::new();
        type_text(&mut app, &commander, &tx, "@Cargo");
        assert!(app.completion.open);
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &commander, &tx);
        let text = app.editor.text();
        assert!(text.starts_with("@Cargo"), "Enter 应用补全: {text:?}");
        assert!(!app.editor.is_empty(), "Enter 不提交，输入保留");
        assert!(!app.completion.open);

        // ③ Path 菜单回车：只应用不提交
        let mut app = App::new();
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &commander, &tx);
        assert!(app.completion.open && app.completion.force);
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &commander, &tx);
        assert!(!app.editor.is_empty(), "Path 回车不提交，输入保留");
        assert!(!app.completion.open);

        std::thread::sleep(std::time::Duration::from_millis(400));
        let sent = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(!sent.contains("prompt"), "@/Path 回车不应发送 prompt: {sent}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn at_file_menu_trigger_keys_and_enter_two_stage() {
        let (client, dir, _log) = recording_commander("atfile", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let is_at = |app: &App| {
            matches!(app.completion.kind, Some(autocomplete::CompletionKind::AtFile))
        };

        // ① 触发：`@` 即开（repo cwd 至少含 Cargo.toml/Cargo.lock）
        let mut app = App::new();
        type_text(&mut app, &commander, &tx, "@Cargo");
        assert!(app.completion.open && is_at(&app), "@应触发文件菜单: {:?}", app.completion.kind);
        assert!(app.completion.items.iter().any(|i| i.value == "@Cargo.toml"), "{:?}", app.completion.items);
        assert_eq!(app.completion.selected, 0, "预选首位");

        // ② 续输重过滤；无命中 → 关闭（静默）
        type_text(&mut app, &commander, &tx, ".");
        assert!(app.completion.open && is_at(&app), "Cargo. 应仍开");
        for ch in ['z', 'z', 'q'] {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE), &commander, &tx);
        }
        assert!(!app.completion.open, "零命中收起");
        assert_eq!(app.editor.text(), "@Cargo.zzq", "输入保留");

        // ③ 斜杠优先：`/resu` 是命令菜单而非 @ 文件
        let mut app = App::new();
        type_text(&mut app, &commander, &tx, "/resu");
        assert!(app.completion.open && !is_at(&app), "斜杠命令优先");

        // ④ 键序分流：↓ 移动选中（不入编辑器）；Esc 只关菜单（输入不变）
        let mut app = App::new();
        type_text(&mut app, &commander, &tx, "@Cargo");
        assert!(app.completion.items.len() >= 2, "{:?}", app.completion.items);
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &commander, &tx);
        assert_eq!(app.completion.selected, 1, "↓ 移动选中");
        assert_eq!(app.editor.text(), "@Cargo", "选中键不入编辑器");
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &commander, &tx);
        assert!(!app.completion.open, "Esc 只关菜单");
        assert_eq!(app.editor.text(), "@Cargo", "Esc 不清输入");

        // ⑤ Tab 应用：文件补空格、不提交
        let mut app = App::new();
        type_text(&mut app, &commander, &tx, "@Cargo");
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &commander, &tx);
        let text = app.editor.text();
        assert!(text.starts_with("@Cargo.") && text.ends_with(' '), "文件尾空格: {text:?}");
        assert!(!app.editor.is_empty(), "Tab 不提交");
        assert!(!app.completion.open, "应用后关菜单");

        // ⑥ Enter 只应用不提交（spec：回车只应用不提交，对齐 pi）
        let mut app = App::new();
        type_text(&mut app, &commander, &tx, "@Cargo");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &commander, &tx);
        assert!(!app.editor.is_empty(), "Enter 不提交，输入保留应用结果");
        assert!(app.editor.text().starts_with("@Cargo."), "应用后含 @ 值: {:?}", app.editor.text());
        assert!(!app.completion.open);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn completion_closes_when_overlay_opens_and_non_slash() {
        let (client, dir, _log) = recording_commander("cclose", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        type_text(&mut app, &commander, &tx, "/");
        assert!(app.completion.open);
        // ctrl+l 打开模型选择器 → 菜单关闭
        app.handle_key(
            KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL),
            &commander,
            &tx,
        );
        assert!(app.overlay.is_some(), "ctrl+l 开浮层");
        assert!(!app.completion.open, "浮层打开时补全关闭");

        // 关浮层后输入普通文本 → 不触发
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &commander, &tx);
        type_text(&mut app, &commander, &tx, "hello");
        assert!(!app.completion.open, "普通文本不触发");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn completion_arg_lazy_fetch_filters_and_applies() {
        // 假 pi：按命令回不同数据（models / levels）
        let dir = std::env::temp_dir().join(format!(
            "argcache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("recv.log");
        let args = crate::test_util::behavior_args(
            &dir,
            serde_json::json!({
                "mode": "echo",
                "log": log,
                "default": {"type":"response","id":"{{id}}","success":true},
                "rules": [
                    {"when": "get_available_models", "reply": {"type":"response","id":"{{id}}","success":true,"data":{"models":[{"provider":"openai","id":"gpt-5.4","name":"GPT-5.4"},{"provider":"anthropic","id":"claude-opus","name":"Opus"}]}}},
                    {"when": "get_available_thinking_levels", "reply": {"type":"response","id":"{{id}}","success":true,"data":{"levels":["off","low","high"]}}}
                ]
            }),
        );
        let client = pi_shell_rs::rpc::RpcClient::spawn(
            crate::test_util::fake_pi().to_str().unwrap(),
            &args,
        )
        .unwrap();
        let commander = client.command_sender();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();

        let mut app = App::new();
        // 键入 "/model "（空格后触发参数补全；缓存空 → 先拉取、菜单暂不显示）
        for ch in "/model ".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE), &commander, &tx);
        }
        assert!(app.models_requested, "应触发一次模型拉取");
        assert!(!app.completion.open, "缓存到达前菜单未开");

        // 模拟事件循环：收到 ArgCache 数据 → 填缓存 → 重算
        let ev = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("应收到 ArgCacheModels");
        match ev {
            UiEvent::AsyncData { kind, seq, data } => {
                assert_eq!(kind, AsyncKind::ArgCacheModels);
                app.handle_async_data(kind, seq, &data);
                app.refresh_completion();
            }
            other => panic!("意外事件: {other:?}"),
        }
        assert!(app.completion.open, "缓存到达后菜单应开");
        assert_eq!(app.completion.items.len(), 2, "全部模型候选");

        // 继续输入过滤
        for ch in "gpt".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE), &commander, &tx);
        }
        assert_eq!(app.completion.items.len(), 1);
        assert_eq!(app.completion.items[0].value, "openai/gpt-5.4");

        // Tab 应用参数（不加空格）
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &commander, &tx);
        assert_eq!(app.editor.text(), "/model openai/gpt-5.4");
        assert!(!app.completion.open);

        // /thinking 同理走级别缓存
        app.editor.replace("");
        for ch in "/thinking ".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE), &commander, &tx);
        }
        assert!(app.levels_requested, "应触发级别拉取");
        let ev = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("应收到 ArgCacheLevels");
        if let UiEvent::AsyncData { kind, seq, data } = ev {
            assert_eq!(kind, AsyncKind::ArgCacheLevels);
            app.handle_async_data(kind, seq, &data);
            app.refresh_completion();
        }
        assert_eq!(app.completion.items.len(), 3, "级别候选 off/low/high");

        // 无参数补全的命令空格后不弹、不拉取
        app.editor.replace("");
        for ch in "/copy x".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE), &commander, &tx);
        }
        assert!(!app.completion.open, "/copy 空格后不弹菜单");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── /copy 剪贴板（spec：复制与信息展示命令） ──

    #[test]
    fn base64_and_osc52_sequence() {
        // 已知向量（含 padding 与多字节）
        assert_eq!(App::base64_encode(b""), "");
        assert_eq!(App::base64_encode(b"f"), "Zg==");
        assert_eq!(App::base64_encode(b"fo"), "Zm8=");
        assert_eq!(App::base64_encode(b"foo"), "Zm9v");
        assert_eq!(App::base64_encode("中".as_bytes()), "5Lit");
        let seq = App::osc52_sequence("hi");
        assert!(seq.starts_with("\x1b]52;c;"), "OSC52 头: {seq:?}");
        assert!(seq.ends_with("\x07"), "BEL 结尾: {seq:?}");
        assert!(seq.contains("aGk="), "hi 的 base64: {seq:?}");
    }

    #[test]
    fn copy_command_sends_and_empty_reply_is_red() {
        let (client, dir, log) = recording_commander("copy", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // 分发 → 异步取最后回复
        app.editor.replace("/copy");
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/copy"));
        assert!(app.editor.is_empty());
        let content = read_log_until(&log, "get_last_assistant_text", 2000).expect("应发出取文本命令");

        // 空回复 → 红条
        app.handle_async_data(
            AsyncKind::CopyText,
            0,
            &serde_json::json!({"text": ""}),
        );
        let (text, color) = app.notice.clone().expect("空回复应有通知");
        assert!(text.contains("暂无可复制"), "{text}");
        assert_eq!(color, Color::Red);
        let _ = content;
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── /hotkeys 键位表浮层（spec：复制与信息展示命令） ──

    #[test]
    fn hotkeys_command_opens_overlay_and_esc_closes() {
        let (client, dir, _log) = recording_commander("hotkeys", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        app.editor.replace("/hotkeys");
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/hotkeys"));
        assert!(matches!(app.overlay, Some(Overlay::Hotkeys { .. })), "应打开键位表");
        assert!(app.editor.is_empty());

        // ↑↓ 滚动
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &commander, &tx);
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &commander, &tx);
        match &app.overlay {
            Some(Overlay::Hotkeys { cursor }) => assert_eq!(*cursor, 2),
            other => panic!("{other:?}"),
        }
        // Esc / Enter 关闭
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &commander, &tx);
        assert!(app.overlay.is_none(), "Esc 关闭");

        // 回车也关闭
        crate::app::commands::dispatch(&mut app, &commander, &tx, "/hotkeys");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &commander, &tx);
        assert!(app.overlay.is_none(), "回车关闭");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hotkeys_rows_cover_real_bindings() {
        // 数据自检：关键绑定都在表里（防文档与实现漂移）
        let rows = crate::app::overlay::hotkeys_rows();
        let text: String = rows.iter().map(|(_, k, d)| format!("{k} {d}\n")).collect();
        for needle in ["enter", "alt+enter", "ctrl+c", "ctrl+d", "shift+enter", "ctrl+l", "alt+t", "shift+tab", "tab", "/ + 输入"] {
            assert!(text.contains(needle), "键位表缺 {needle}");
        }
        assert!(text.contains("Docs/slash-commands.md"), "应指引完整命令文档");
    }

    // ── /changelog（spec：复制与信息展示命令） ──

    #[test]
    fn newest_changelog_extracts_first_section() {
        let content = "# Changelog\n\n## 1.2.0 - newest\n\n- fix a\n- feat b\n\n## 1.1.0 - older\n\n- old item\n";
        let lines = App::newest_changelog_lines(content);
        assert_eq!(lines[0], "1.2.0 - newest", "取最新小节标题: {lines:?}");
        assert!(lines.iter().any(|l| l.contains("feat b")), "{lines:?}");
        assert!(!lines.iter().any(|l| l.contains("old item")), "不含旧版本: {lines:?}");

        // 无 ## 结构 → 退化前 60 行
        let plain = "line1\nline2";
        let out = App::newest_changelog_lines(plain);
        assert_eq!(out, vec!["line1".to_string(), "line2".to_string()]);

        // 超长截断
        let long: String = "x\n".repeat(80);
        let out = App::newest_changelog_lines(&long);
        assert!(out.len() <= 61, "截断后行数: {}", out.len());
        assert!(out.last().unwrap().contains("截断"));
    }

    #[test]
    fn changelog_command_renders_into_transcript_or_warns() {
        let (client, dir, _log) = recording_commander("changelog", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // 用 env 覆盖指向临时文件（set_var 在 Rust 2024 为 unsafe）
        let tmp = std::env::temp_dir().join(format!("changelog-test-{}.md", std::process::id()));
        std::fs::write(&tmp, "# Changelog\n\n## 9.9.9 - test\n\n- hello change\n").unwrap();
        unsafe { std::env::set_var("PI_RUST_TUI_CHANGELOG", &tmp) };

        let before = app.state.transcript.len();
        app.cmd_changelog();
        assert!(app.state.transcript.len() > before, "应追加 changelog 条目");
        let text: String = format!("{:?}", &app.state.transcript[before..]);
        assert!(text.contains("9.9.9"), "应含最新版本: {text}");
        assert!(text.contains("hello change"), "应含条目内容: {text}");
        let (notice, color) = app.notice.clone().unwrap();
        assert!(notice.contains("changelog"), "{notice}");
        assert_eq!(color, Color::Green);

        // 命令分发路径
        app.editor.replace("/changelog");
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/changelog"));
        assert!(app.editor.is_empty());

        unsafe { std::env::remove_var("PI_RUST_TUI_CHANGELOG") };
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── /trust 信任记录（对照 pi trust.json 格式） ──

    #[test]
    fn trust_roundtrip_and_overlay_flow() {
        let home = std::env::temp_dir().join(format!("trust-home-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let trust_path = home.join(".pi/agent/trust.json");
        unsafe { std::env::set_var("PI_RUST_TUI_TRUST_FILE", &trust_path) };

        let path = App::trust_file_path();
        assert_eq!(path, trust_path, "env 覆盖生效");

        // 缺失 → 空
        let map = App::read_trust_file(&path);
        assert!(map.is_empty());

        // 写入 → 读回（格式：{ "<cwd>": true } 纯对象）
        let mut map = serde_json::Map::new();
        map.insert("/some/project".into(), serde_json::Value::Bool(true));
        App::write_trust_file(&path, &map).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["/some/project"], serde_json::Value::Bool(true), "格式对齐 pi: {text}");
        let back = App::read_trust_file(&path);
        assert_eq!(back.get("/some/project"), Some(&serde_json::Value::Bool(true)));

        // 清除
        let mut map = back;
        map.remove("/some/project");
        App::write_trust_file(&path, &map).unwrap();
        assert!(App::read_trust_file(&path).is_empty(), "清除后为空");

        // 浮层流程：打开（未记录）→ Enter 信任 → 文件记录 → 重开显示已信任 → 清除
        let (client, dir, _log) = recording_commander("trust", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        app.editor.replace("/trust");
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/trust"));
        assert!(app.editor.is_empty());
        match &app.overlay {
            Some(Overlay::Trust { current: None, .. }) => {}
            other => panic!("应显示未记录: {other:?}"),
        }
        // Enter → 应用 idx0（信任）
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &commander, &tx);
        assert!(app.overlay.is_none(), "应用后关闭");
        let cwd = App::current_cwd_key();
        let map = App::read_trust_file(&path);
        assert_eq!(map.get(&cwd), Some(&serde_json::Value::Bool(true)), "cwd 应被信任");
        let (notice, color) = app.notice.clone().unwrap();
        assert!(notice.contains("已信任"), "{notice}");
        assert_eq!(color, Color::Green);

        // 重开 → Some(true)；下移到清除 → Enter
        crate::app::commands::dispatch(&mut app, &commander, &tx, "/trust");
        match &app.overlay {
            Some(Overlay::Trust { current: Some(true), .. }) => {}
            other => panic!("应显示已信任: {other:?}"),
        }
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &commander, &tx);
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &commander, &tx);
        let map = App::read_trust_file(&path);
        assert!(map.get(&cwd).is_none(), "清除后无记录: {map:?}");

        unsafe { std::env::remove_var("PI_RUST_TUI_TRUST_FILE") };
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── /reload（spec：配置重读） ──

    #[test]
    fn reload_refuses_when_streaming_or_compacting() {
        let (client, dir, _log) = recording_commander("reload1", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // 流式 → 黄条拒绝
        app.state.phase = Phase::Streaming;
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/reload"));
        let (text, color) = app.notice.clone().unwrap();
        assert!(text.contains("当前响应"), "{text}");
        assert_eq!(color, Color::Yellow);
        assert_eq!(app.state.phase, Phase::Streaming, "流式不受影响");

        // 压缩中 → 黄条拒绝
        app.state.phase = Phase::Idle;
        app.state.compacting = true;
        crate::app::commands::dispatch(&mut app, &commander, &tx, "/reload");
        let (text, color) = app.notice.clone().unwrap();
        assert!(text.contains("压缩"), "{text}");
        assert_eq!(color, Color::Yellow);

        // 空闲 → 启动执行链：缓存立即失效、分发瞬间不预设提示
        // （文案由 ReloadFinished 回报按 D4 矩阵设置，见下方执行链用例）
        app.state.compacting = false;
        app.models_requested = true;
        app.levels_requested = true;
        app.models_cache.push("x/y".into());
        crate::app::commands::dispatch(&mut app, &commander, &tx, "/reload");
        assert!(app.notice.is_none(), "分发瞬间不得预设提示文案");
        assert!(app.models_cache.is_empty() && app.levels_cache.is_empty(), "缓存失效");
        assert!(!app.models_requested && !app.levels_requested, "允许重拉");
        assert!(app.editor.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── /model /thinking 入口与精确匹配（spec） ──

    /// 造一个支持 model/thinking 全分支的假 pi。
    fn selector_fake_pi(tag: &str) -> (pi_shell_rs::rpc::RpcClient, std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "sel-{}-{}",
            tag,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("recv.log");
        let args = crate::test_util::behavior_args(
            &dir,
            serde_json::json!({
                "mode": "echo",
                "log": log,
                "default": {"type":"response","id":"{{id}}","success":true},
                "rules": [
                    {"when": "get_available_models", "reply": {"type":"response","id":"{{id}}","success":true,"data":{"models":[{"provider":"openai","id":"gpt-5.4","name":"GPT"},{"provider":"anthropic","id":"claude-opus","name":"Opus"}]}}},
                    {"when": "get_available_thinking_levels", "reply": {"type":"response","id":"{{id}}","success":true,"data":{"levels":["off","low","high"]}}}
                ]
            }),
        );
        let client = pi_shell_rs::rpc::RpcClient::spawn(
            crate::test_util::fake_pi().to_str().unwrap(),
            &args,
        )
        .unwrap();
        (client, dir, log)
    }

    #[test]
    fn model_command_opens_selector_without_args() {
        let (client, dir, _log) = selector_fake_pi("noargs");
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.editor.replace("/model");
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/model"));
        assert!(
            matches!(app.overlay, Some(Overlay::ModelSelect { loading: true, .. })),
            "无参应打开选择器: {:?}",
            app.overlay
        );
        assert!(app.editor.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_command_exact_match_sets_model() {
        let (client, dir, log) = selector_fake_pi("exact");
        let commander = client.command_sender();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // id 精确匹配（大小写不敏感）
        app.editor.replace("/model GPT-5.4");
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/model GPT-5.4"));

        // 等待 ModelApplied + Info
        let mut saw_model = false;
        let mut saw_info = false;
        for _ in 0..10 {
            match rx.recv_timeout(std::time::Duration::from_millis(500)) {
                Ok(UiEvent::AsyncData { kind: AsyncKind::ModelApplied, seq, data }) => {
                    app.handle_async_data(AsyncKind::ModelApplied, seq, &data);
                    saw_model = true;
                }
                Ok(UiEvent::Info(text)) => {
                    assert!(text.contains("Model: openai/gpt-5.4"), "{text}");
                    saw_info = true;
                }
                Ok(_) => {}
                Err(_) => {}
            }
            if saw_model && saw_info {
                break;
            }
        }
        assert!(saw_model && saw_info, "应收到模型回填与提示");
        assert_eq!(app.state.model.as_deref(), Some("openai/gpt-5.4"), "状态行更新");
        let content = read_log_until(&log, "set_model", 1000).expect("应发出 set_model");
        assert!(content.contains(r#""provider":"openai""#), "{content}");

        // provider/id 形式也精确命中
        app.editor.replace("/model anthropic/claude-opus");
        crate::app::commands::dispatch(&mut app, &commander, &tx, "/model anthropic/claude-opus");
        let content = read_log_until(&log, "anthropic", 2000).expect("第二次 set_model");
        assert!(content.contains("claude-opus"), "{content}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_command_no_match_falls_back_to_selector() {
        let (client, dir, _log) = selector_fake_pi("nomatch");
        let commander = client.command_sender();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        crate::app::commands::dispatch(&mut app, &commander, &tx, "/model no-such-model");
        let mut saw_open = false;
        for _ in 0..10 {
            match rx.recv_timeout(std::time::Duration::from_millis(500)) {
                Ok(UiEvent::Info(text)) => {
                    assert!(text.contains("未找到"), "{text}");
                }
                Ok(UiEvent::OpenModelSelect) => {
                    // 模拟事件循环：打开选择器
                    app.open_model_select(&commander, &tx);
                    saw_open = true;
                    break;
                }
                Ok(_) => {}
                Err(_) => {}
            }
        }
        assert!(saw_open, "无匹配应回退打开选择器");
        assert!(matches!(app.overlay, Some(Overlay::ModelSelect { .. })));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn thinking_command_applies_or_reports_unknown_level() {
        let (client, dir, log) = selector_fake_pi("think");
        let commander = client.command_sender();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // 精确匹配应用
        crate::app::commands::dispatch(&mut app, &commander, &tx, "/thinking HIGH");
        let mut applied = false;
        let mut info = false;
        for _ in 0..10 {
            match rx.recv_timeout(std::time::Duration::from_millis(500)) {
                Ok(UiEvent::AsyncData { kind: AsyncKind::ThinkingApplied, seq, data }) => {
                    app.handle_async_data(AsyncKind::ThinkingApplied, seq, &data);
                    applied = true;
                }
                Ok(UiEvent::Info(text)) => {
                    assert!(text.contains("thinking: high"), "{text}");
                    info = true;
                }
                Ok(_) => {}
                Err(_) => {}
            }
            if applied && info {
                break;
            }
        }
        assert!(applied && info, "应应用级别");
        assert_eq!(app.state.thinking_level.as_deref(), Some("high"), "状态行更新");
        let content = read_log_until(&log, "set_thinking_level", 1000).expect("应发出 set_thinking_level");
        assert!(content.contains(r#""level":"high""#), "{content}");

        // 未知级别 → 红条列出可用项
        crate::app::commands::dispatch(&mut app, &commander, &tx, "/thinking bogus");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut err = None;
        while std::time::Instant::now() < deadline && err.is_none() {
            if let Ok(UiEvent::SendFailed { err: msg, .. }) = rx.recv_timeout(std::time::Duration::from_millis(300)) {
                err = Some(msg);
            }
        }
        let err = err.expect("未知级别应红条");
        assert!(err.contains("Unknown thinking level"), "{err}");
        assert!(err.contains("off") && err.contains("high"), "应列出可用级别: {err}");

        // 无参 → 打开级别列表
        crate::app::commands::dispatch(&mut app, &commander, &tx, "/thinking");
        assert!(
            matches!(app.overlay, Some(Overlay::ThinkingSelect { loading: true, .. })),
            "{:?}",
            app.overlay
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── /settings 简化浮层（spec：简化设置与模型范围展示） ──

    #[test]
    fn settings_opens_toggles_and_closes() {
        let (client, dir, log) = recording_commander("settings", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // 打开 → loading + get_state 拉取
        app.editor.replace("/settings");
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/settings"));
        assert!(app.editor.is_empty());
        match &app.overlay {
            Some(Overlay::Settings { loading: true, .. }) => {}
            other => panic!("{other:?}"),
        }
        read_log_until(&log, "get_state", 2000).expect("应拉 get_state");

        // 数据回填（模拟事件循环处理）
        let seq = match &app.overlay {
            Some(Overlay::Settings { seq, .. }) => *seq,
            other => panic!("{other:?}"),
        };
        app.handle_async_data(
            AsyncKind::SettingsState,
            seq,
            &serde_json::json!({"autoCompactionEnabled": true, "model": "openai/gpt-5.4"}),
        );
        match &app.overlay {
            Some(Overlay::Settings {
                loading: false,
                auto_compaction: Some(true),
                model,
                ..
            }) => {
                assert_eq!(model.as_deref(), Some("openai/gpt-5.4"));
            }
            other => panic!("{other:?}"),
        }

        // Enter 第 0 行 → set_auto_compaction(false 翻转)
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &commander, &tx);
        let content = read_log_until(&log, "set_auto_compaction", 2000).expect("应发送开关");
        assert!(content.contains(r#""enabled":false"#), "{content}");
        // 本地同步翻转：状态行 `(auto)` 不等下一次 get_state 即隐藏
        assert_eq!(app.state.auto_compaction, Some(false));

        // 下移到 autoRetry + Enter → set_auto_retry
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &commander, &tx);
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &commander, &tx);
        let content = read_log_until(&log, "set_auto_retry", 2000).expect("应发送 retry 开关");
        assert!(content.contains(r#""enabled":true"#), "{content}");

        // Esc 关闭
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &commander, &tx);
        assert!(app.overlay.is_none(), "Esc 关闭");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scoped_models_shows_readonly_list() {
        let (client, dir, _log) = selector_fake_pi("scoped");
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        app.editor.replace("/scoped-models");
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/scoped-models"));
        // 回填可用模型
        let seq = match &app.overlay {
            Some(Overlay::ScopedModels { seq, .. }) => *seq,
            other => panic!("{other:?}"),
        };
        app.handle_async_data(
            AsyncKind::ScopedModels,
            seq,
            &serde_json::json!({"models":[{"provider":"openai","id":"gpt-5.4"},{"provider":"anthropic","id":"claude-opus"}]}),
        );
        match &app.overlay {
            Some(Overlay::ScopedModels { models, loading, .. }) => {
                assert!(!*loading);
                assert_eq!(models.len(), 2);
            }
            other => panic!("{other:?}"),
        }
        // 只读：↑↓/Esc 不发送任何命令（这里仅断言浮层仍在、Esc 关闭）
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &commander, &tx);
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &commander, &tx);
        assert!(app.overlay.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── /export /import（spec：会话导出 / 会话导入） ──

    #[test]
    fn export_jsonl_copies_and_html_uses_rpc() {
        let (client, dir, log) = recording_commander("export", r#"{"steering":[],"path":"/tmp/x.html"}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // 无会话文件 → 红条
        app.editor.replace("/export");
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/export"));
        let (text, color) = app.notice.clone().unwrap();
        assert!(text.contains("无当前会话文件"), "{text}");
        assert_eq!(color, Color::Red);

        // 默认路径纯函数
        let cwd = std::path::Path::new("/tmp");
        assert_eq!(
            App::default_export_path("/x/1712345678_abcDEF123.jsonl", cwd),
            std::path::Path::new("/tmp/session-abcDEF123.jsonl")
        );
        assert_eq!(
            App::default_export_path("/x/no-underscore.jsonl", cwd),
            std::path::Path::new("/tmp/session-export.jsonl")
        );

        // 指定 .jsonl → 本地复制
        let src = dir.join("src.jsonl");
        std::fs::write(&src, "{\"type\":\"message\"}\n").unwrap();
        let dst = dir.join("out.jsonl");
        app.session_file = Some(src.to_string_lossy().to_string());
        app.editor.replace(&format!("/export {}", dst.display()));
        assert!(crate::app::commands::dispatch(
            &mut app,
            &commander,
            &tx,
            &format!("/export {}", dst.display())
        ));
        let copied = std::fs::read_to_string(&dst).expect("应产出文件");
        assert!(copied.contains("message"), "{copied}");
        let (text, color) = app.notice.clone().unwrap();
        assert!(text.contains("已导出"), "{text}");
        assert_eq!(color, Color::Green);

        // 非 .jsonl → export_html RPC
        app.editor.replace("/export /tmp/out.html");
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/export /tmp/out.html"));
        let content = read_log_until(&log, "export_html", 2000).expect("应发 export_html");
        assert!(content.contains("/tmp/out.html"), "{content}");

        // ExportDone → 绿条路径提示
        app.handle_async_data(
            AsyncKind::ExportDone,
            0,
            &serde_json::json!({"path": "/tmp/out.html"}),
        );
        let (text, color) = app.notice.clone().unwrap();
        assert!(text.contains("/tmp/out.html"), "{text}");
        assert_eq!(color, Color::Green);

        // 不可写目标 → 红条
        app.editor.replace("/export /nonexistent-dir/x.jsonl");
        crate::app::commands::dispatch(&mut app, &commander, &tx, "/export /nonexistent-dir/x.jsonl");
        let (text, color) = app.notice.clone().unwrap();
        assert!(text.contains("Failed to export"), "{text}");
        assert_eq!(color, Color::Red);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_validates_then_confirms_then_switches() {
        let (client, dir, log) = recording_commander("import", r#"{"cancelled":false}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // 无参 → 用法提示
        app.editor.replace("/import");
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/import"));
        let (text, color) = app.notice.clone().unwrap();
        assert!(text.contains("Usage"), "{text}");
        assert_eq!(color, Color::Yellow);
        assert!(app.overlay.is_none());

        // 源不存在 → 红条不开浮层
        crate::app::commands::dispatch(&mut app, &commander, &tx, "/import /no/such.jsonl");
        let (text, color) = app.notice.clone().unwrap();
        assert!(text.contains("不存在"), "{text}");
        assert_eq!(color, Color::Red);
        assert!(app.overlay.is_none(), "失败不开确认");

        // 合法源 → 确认浮层；取消不复制不切换
        let src = dir.join("import-src.jsonl");
        std::fs::write(
            &src,
            "{\"type\":\"session\",\"cwd\":\"/tmp\"}\n{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"hi\"}]}}\n",
        )
        .unwrap();
        crate::app::commands::dispatch(
            &mut app,
            &commander,
            &tx,
            &format!("/import {}", src.display()),
        );
        assert!(
            matches!(app.overlay, Some(Overlay::ImportConfirm { cursor: 0, .. })),
            "{:?}",
            app.overlay
        );
        // 下移到"取消"回车 → 取消提示、无 RPC
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &commander, &tx);
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &commander, &tx);
        assert!(app.overlay.is_none(), "取消后关闭");
        let (text, color) = app.notice.clone().unwrap();
        assert!(text.contains("cancelled"), "{text}");
        assert_eq!(color, Color::Yellow);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let sent = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(!sent.contains("switch_session"), "取消不切换: {sent}");

        // 重新确认 → 复制进项目会话目录 + switch_session
        crate::app::commands::dispatch(
            &mut app,
            &commander,
            &tx,
            &format!("/import {}", src.display()),
        );
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &commander, &tx);
        assert!(app.overlay.is_none(), "确认后关闭");
        let content = read_log_until(&log, "switch_session", 3000).expect("应发 switch_session");
        assert!(content.contains("import-src.jsonl"), "目标为复制件: {content}");
        let (dest_dir, _) = crate::app::sessions::project_sessions_dir();
        assert!(dest_dir.join("import-src.jsonl").is_file(), "文件已复制进项目目录");
        let _ = std::fs::remove_file(dest_dir.join("import-src.jsonl"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── doubleEsc 设置（design D3/D5：文件真源 + 浮层第三行） ──

    #[test]
    fn settings_overlay_reads_double_esc_initial_value() {
        let dir = std::env::temp_dir().join(format!("de-init-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");

        let (client, cdir, _log) = recording_commander("de-init", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // 文件缺失 → tree（默认）；路径经字段注入（无全局 env 竞态）
        app.settings_path = Some(path.clone());
        app.open_settings(&commander, &tx);
        match &app.overlay {
            Some(Overlay::Settings { double_esc: Some(v), .. }) => assert_eq!(v, "tree"),
            other => panic!("{other:?}"),
        }
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &commander, &tx);

        // 文件为 none → 初值 none（临时路径注入）
        std::fs::write(&path, r#"{"doubleEscapeAction":"none"}"#).unwrap();
        app.open_settings(&commander, &tx);
        match &app.overlay {
            Some(Overlay::Settings { double_esc: Some(v), .. }) => assert_eq!(v, "none"),
            other => panic!("{other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&cdir);
    }

    #[test]
    fn settings_double_esc_row_renders_and_cursor_clamps() {
        let dir = std::env::temp_dir().join(format!("de-render-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"doubleEscapeAction":"fork"}"#).unwrap();

        let (client, cdir, _log) = recording_commander("de-render", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        // 直接构造已回填的浮层（渲染不依赖异步）
        app.settings_path = Some(path.clone());
        app.overlay = Some(Overlay::Settings {
            cursor: 0,
            loading: false,
            seq: 1,
            auto_compaction: Some(true),
            auto_retry: None,
            double_esc: Some("fork".into()),
            model: Some("openai/gpt-5.4".into()),
            theme_row: false,
        });

        // 渲染断言：浮层含 doubleEsc 行与当前值
        let mut state = pi_shell_rs::session::SessionState::new();
        let mut cache = crate::app::layout_cache::LayoutCache::default();
        let backend = ratatui::backend::TestBackend::new(90, 30);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let ui = crate::app::view::ViewUi {
                    overlay: app.overlay.as_ref(),
                    ..Default::default()
                };
                crate::app::view::render(frame, &mut state, &ui, &mut cache, None);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let mut text = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                text.push_str(buf[(x, y)].symbol());
            }
            text.push('\n');
        }
        assert!(text.contains("doubleEsc"), "浮层应含 doubleEsc 行:\n{text}");
        assert!(text.contains("fork"), "应显示当前值: {text}");

        // 光标下移夹取到 2（模型/提示行只读）
        for _ in 0..5 {
            app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &commander, &tx);
        }
        match &app.overlay {
            Some(Overlay::Settings { cursor, .. }) => assert_eq!(*cursor, 2, "夹取到 doubleEsc 行"),
            other => panic!("{other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&cdir);
    }

    #[test]
    fn settings_double_esc_cycles_and_writes_back() {
        let dir = std::env::temp_dir().join(format!("de-cycle-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        // 预置含其它键的设置文件（验证保留）
        std::fs::write(&path, r#"{"sessionDir":"/keep/me"}"#).unwrap();

        let (client, cdir, _log) = recording_commander("de-cycle", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.settings_path = Some(path.clone());
        app.open_settings(&commander, &tx);
        // 泵掉 get_state 响应 → 浮层退出 loading
        let ev = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("SettingsState");
        if let UiEvent::AsyncData { kind, seq, data } = ev {
            assert_eq!(kind, AsyncKind::SettingsState);
            app.handle_async_data(kind, seq, &data);
        }

        // 移到 doubleEsc 行（初始 tree）→ 三轮 Enter：fork → none → tree
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &commander, &tx);
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &commander, &tx);
        let expect = [("fork", "fork"), ("none", "none"), ("tree", "tree")];
        for (file_val, row_val) in expect {
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &commander, &tx);
            let text = std::fs::read_to_string(&path).unwrap();
            let v: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(v["doubleEscapeAction"], file_val, "文件值: {text}");
            assert_eq!(v["sessionDir"], "/keep/me", "其它键保留: {text}");
            match &app.overlay {
                Some(Overlay::Settings { double_esc: Some(row), .. }) => {
                    assert_eq!(row, row_val, "行值即时更新");
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(app.overlay.is_some(), "切换后浮层保持打开（Toggle 语义）");

        // 损坏文件 → 红条 + 行值回读（不假更新）
        std::fs::write(&path, "{broken").unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &commander, &tx);
        let (notice, color) = app.notice.clone().expect("应有通知");
        assert!(notice.contains("写入失败"), "{notice}");
        assert_eq!(color, Color::Red);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{broken",
            "损坏文件不被覆盖"
        );

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&cdir);
    }

    /// Theme 行（GPUI 表面）：enter 发 ThemeCycle 且不写 settings.json
    /// （task3.1；A3 不落盘）。
    ///
    /// 功能: Gpui 表面开 /settings 断言 theme_row=true → Down×3 到 Theme
    ///       行 → Enter 断言收到 `UiEvent::ThemeCycle`、文件字节不变、浮层
    ///       保持；对照默认（TUI）表面 theme_row=false 且 Down×4 夹取在 2；
    /// 输入: 临时 settings 文件 + recording commander；
    /// 输出: 断言通过。
    #[test]
    fn settings_theme_row_cycles_event_without_file_write() {
        let dir = std::env::temp_dir().join(format!("theme-row-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"theme":"system"}"#).unwrap();

        let (client, cdir, _log) =
            recording_commander("theme-row", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();

        // GPUI 表面：行集含 Theme 行。
        let mut app = App::new();
        app.set_surface(SurfaceKind::Gpui);
        app.settings_path = Some(path.clone());
        app.open_settings(&commander, &tx);
        let ev = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("SettingsState");
        if let UiEvent::AsyncData { kind, seq, data } = ev {
            app.handle_async_data(kind, seq, &data);
        }
        match &app.overlay {
            Some(Overlay::Settings { theme_row, .. }) => {
                assert!(*theme_row, "GPUI 表面开 Theme 行");
            }
            other => panic!("应为 Settings 浮层: {other:?}"),
        }

        let before = std::fs::read(&path).unwrap();
        for _ in 0..3 {
            app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &commander, &tx);
        }
        match &app.overlay {
            Some(Overlay::Settings { cursor, .. }) => assert_eq!(*cursor, 3, "可达 Theme 行"),
            other => panic!("应为 Settings 浮层: {other:?}"),
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &commander, &tx);
        let ev = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("ThemeCycle");
        assert!(matches!(ev, UiEvent::ThemeCycle), "收到 ThemeCycle: {ev:?}");
        let after = std::fs::read(&path).unwrap();
        assert_eq!(before, after, "A3 不写 settings.json（字节不变）");
        assert!(app.overlay.is_some(), "Toggle 语义浮层保持");

        // 对照：默认（TUI）表面不开 Theme 行，Down×4 夹取在 2。
        let mut tui = App::new();
        let (tx2, rx2) = std::sync::mpsc::channel::<UiEvent>();
        tui.open_settings(&commander, &tx2);
        let ev = rx2.recv_timeout(std::time::Duration::from_secs(5)).expect("SettingsState");
        if let UiEvent::AsyncData { kind, seq, data } = ev {
            tui.handle_async_data(kind, seq, &data);
        }
        match &tui.overlay {
            Some(Overlay::Settings { theme_row, .. }) => {
                assert!(!*theme_row, "TUI 表面默认关 Theme 行");
            }
            other => panic!("应为 Settings 浮层: {other:?}"),
        }
        for _ in 0..4 {
            tui.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &commander, &tx2);
        }
        match &tui.overlay {
            Some(Overlay::Settings { cursor, .. }) => {
                assert_eq!(*cursor, 2, "TUI 夹取在 doubleEsc 行（行为不变）");
            }
            other => panic!("应为 Settings 浮层: {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&cdir);
    }

    /// 上下键历史分派（task 2.1；pi 同源条件）：空输入直入、首按回行首、
    /// 次按进历史、到界 no-op、Down 回草稿、非首行普通上移。
    #[test]
    fn history_arrow_dispatch_follows_pi() {
        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        let down = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
        let mut app = App::new();
        app.editor.push_history("old msg");
        app.editor.push_history("new msg");

        // 空输入：直入最新（光标行首）
        app.edit_key(up);
        assert_eq!(app.editor.text(), "new msg");
        assert_eq!((app.editor.row(), app.editor.col()), (0, 0));
        // 次按更旧；到界再按 no-op
        app.edit_key(up);
        assert_eq!(app.editor.text(), "old msg");
        app.edit_key(up);
        assert_eq!(app.editor.text(), "old msg", "到界 no-op");
        // Down 回新（行尾）→ 再 Down 翻过最新回空草稿
        app.edit_key(down);
        assert_eq!(app.editor.text(), "new msg");
        assert_eq!(app.editor.col(), 7, "Down 载入落行尾");
        app.edit_key(down);
        assert_eq!(app.editor.text(), "", "翻过最新回空草稿");

        // 非空草稿：首按回行首（不载入），次按进历史
        app.editor.replace("draft text");
        app.editor.set_cursor(0, 4);
        app.edit_key(up);
        assert_eq!(app.editor.col(), 0, "首按回行首");
        assert_eq!(app.editor.text(), "draft text", "首按不载入历史");
        app.edit_key(up);
        assert_eq!(app.editor.text(), "new msg", "次按进历史");

        // 程序化 replace 不退出（真实流由 edit_key/paste 路径退出）——
        // 多行分派测试前显式退出，隔离「非浏览态」的首/末行分派
        app.editor.exit_history_browsing();
        // 非首行 → 普通上移（多行）
        app.editor.replace("l1\nl2");
        app.editor.set_cursor(1, 0);
        app.edit_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!((app.editor.row(), app.editor.col()), (0, 0), "非首行普通上移");
        // 非末行 Down → 普通下移（列夹取保持）
        app.edit_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!((app.editor.row(), app.editor.col()), (1, 0), "非末行普通下移");
        // 末行（非浏览）Down → 行尾（pi moveToLineEnd 同源）
        app.editor.set_cursor(1, 0);
        app.edit_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!((app.editor.row(), app.editor.col()), (1, 2), "末行 Down 落行尾");
    }

    /// 内容变更退出浏览、纯光标移动不退（task 2.2）。
    #[test]
    fn content_change_exits_browsing_but_cursor_does_not() {
        let mut app = App::new();
        app.editor.push_history("hist entry");
        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        app.edit_key(up);
        assert!(app.editor.history_browsing(), "空输入 Up 进入浏览");

        // 纯光标：Left 不退
        app.edit_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        assert!(app.editor.history_browsing(), "光标移动不退出浏览");

        // 内容变更：插字符退出 + 浏览文本就地成草稿
        app.edit_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert!(!app.editor.history_browsing(), "打字退出浏览");
        assert_eq!(app.editor.text(), "xhist entry", "浏览文本就地留驻");

        // 再进入：先回行首（col=1）→ 次按才进历史
        app.edit_key(up);
        assert_eq!(app.editor.col(), 0, "行中首按回行首");
        assert!(!app.editor.history_browsing(), "首按不进历史");
        app.edit_key(up);
        assert!(app.editor.history_browsing(), "次按进历史");
        assert_eq!(app.editor.text(), "hist entry");
    }

    /// 提交入栈、斜杠不入栈、流式事件不触碰历史（task 2.3 / 3.2）。
    #[test]
    fn submit_pushes_history_slash_and_streams_do_not() {
        let (client, cdir, _log) =
            recording_commander("hist-push", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // 正常提交：入栈 + 清空 + 退出浏览
        app.editor.push_history("old");
        let _ = app.editor.navigate_history(-1); // 构造浏览态
        assert!(app.editor.history_browsing());
        app.editor.replace("hello there");
        app.submit_as(&commander, &tx, "prompt");
        assert_eq!(app.editor.history_entry(0), Some("hello there"), "正常提交入栈");
        assert!(app.editor.is_empty(), "提交清空输入");
        assert!(!app.editor.history_browsing(), "提交退出浏览");

        // 斜杠不是 transcript user 消息 → 不入栈
        app.editor.replace("/changelog");
        app.submit_as(&commander, &tx, "prompt");
        assert_eq!(
            app.editor.history_entry(0),
            Some("hello there"),
            "斜杠不入栈"
        );

        // 流式 core 事件落 transcript 但不触碰 history（只 push 于提交）
        let before = app.editor.history_len();
        // 非扩展/非压缩事件：apply_core_event 即 session 归约（列 A 直调同源）
        app.state
            .handle(&serde_json::json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":"streamed user"}]}}));
        app.state
            .handle(&serde_json::json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"reply"}]}}));
        assert_eq!(app.editor.history_len(), before, "流式 append 不触碰 history");

        let _ = std::fs::remove_dir_all(&cdir);
    }

    /// load_messages 整体重建历史（task 3.1）：user 消息入史、幂等不翻倍、
    /// 覆盖此前 push、浏览态复位。
    #[test]
    fn messages_response_rebuilds_history_idempotently() {
        let mut app = App::new();
        app.editor.push_history("stale"); // 重建前脏数据

        let payload = serde_json::json!({"messages":[
            {"role":"user","content":[{"type":"text","text":"q1"}]},
            {"role":"assistant","content":[{"type":"text","text":"a1"}]},
            {"role":"user","content":[{"type":"text","text":"q2"}]}
        ]});
        app.handle_async_data(AsyncKind::Messages, 1, &payload);
        assert_eq!(app.editor.history_len(), 2, "只取 user、覆盖 push");
        assert_eq!(app.editor.history_entry(0), Some("q2"), "最新在前");
        assert_eq!(app.editor.history_entry(1), Some("q1"));

        // 幂等：同载荷重建两次结果逐字节相同（pi 重复入栈缺陷的对照钉子）
        app.handle_async_data(AsyncKind::Messages, 2, &payload);
        assert_eq!(app.editor.history_len(), 2, "重复重建不翻倍");
        assert_eq!(app.editor.history_entry(0), Some("q2"));

        // 浏览中重建 → 复位浏览态、文本留驻
        let _ = app.editor.navigate_history(-1);
        assert!(app.editor.history_browsing());
        app.handle_async_data(AsyncKind::Messages, 3, &payload);
        assert!(!app.editor.history_browsing(), "重建复位浏览态");
        assert_eq!(app.editor.text(), "q2", "浏览文本留驻");
    }

    /// add-host-restore-entry 1.1：宿主恢复链入口的客户端态复位——草稿/
    /// 滚动/展开/输入历史随快照重建回默认（spec: 客户端态为默认）。
    #[test]
    fn restore_messages_resets_client_state() {
        let mut app = App::new();
        // 预置非默认客户端态
        app.editor.replace("draft msg");
        app.editor.push_history("stale-only");
        app.scroll.top = 5;
        app.scroll.following = false; // 预置偏离默认（贴底跟随关）
        app.user_tool_expanded.insert("t1".to_string(), true);
        app.thinking_overrides.insert(0, true);
        app.skill_overrides.insert(0, true);
        app.compact_queue.push(crate::app::attachment::QueuedMessage::text_only("stale compact"));

        app.restore_messages(&serde_json::json!({"messages": [
            {"role":"user","content":[{"type":"text","text":"q1"}]},
            {"role":"assistant","content":[{"type":"text","text":"a1"}]}
        ]}));

        assert_eq!(app.state.entries().len(), 2, "快照全量重建");
        assert_eq!(
            app.editor.text(),
            "draft msg",
            "草稿不被快照覆盖（切换链同语义）"
        );
        assert_eq!(app.scroll.top, 0, "滚动复位");
        assert!(app.scroll.following, "贴底跟随回默认（Default = 贴底）");
        assert!(!
            app.tool_expanded_effective("t1"),
            "展开开关回默认（瞬时态不恢复——已知缺口）"
        );
        assert_eq!(
            app.editor.history_len(),
            1,
            "输入历史重建自 transcript（旧 push 覆盖）"
        );
        assert_eq!(app.editor.history_entry(0), Some("q1"));
        assert!(app.skill_overrides.is_empty(), "skill 单块覆盖清空");
        assert!(app.compact_queue.is_empty(), "本地压缩排队清空");
    }

    /// fix-host-restore-entry 3.1：恢复入口保持 pi 侧运行态——快照不携带
    /// 流式/压缩/待处理计数，注入后回写注入前值；切换链（共享臂直调）
    /// 既有重置语义不变（spec: 恢复注入的 pi 侧运行态保持 4 场景）。
    #[test]
    fn restore_messages_keeps_pi_side_runtime() {
        let mut app = App::new();
        // 构造探活：流式 + 压缩中 + 待处理计数 3
        app.state.apply_get_state(&serde_json::json!({
            "isStreaming": true,
            "isCompacting": true,
            "pendingMessageCount": 3
        }));

        app.restore_messages(&serde_json::json!({"messages": [
            {"role":"user","content":[{"type":"text","text":"q"}]},
            {"role":"assistant","content":[{"type":"text","text":"a"}]}
        ]}));

        assert_eq!(app.state.phase, Phase::Streaming, "流式中注入后仍流式");
        assert!(app.state.compacting, "压缩中注入后仍压缩");
        assert_eq!(app.state.pending_count, 3, "探活计数不被注入清掉");

        // 切换链语义不变：直调共享臂回 Idle、清压缩与计数
        app.handle_async_data(
            AsyncKind::Messages,
            0,
            &serde_json::json!({"messages": [
                {"role":"user","content":[{"type":"text","text":"q2"}]}
            ]}),
        );
        assert_eq!(app.state.phase, Phase::Idle, "切换链仍回 Idle");
        assert!(!app.state.compacting, "切换链仍清压缩标志");
        assert_eq!(app.state.pending_count, 0, "切换链仍清计数");
    }

    /// edit 预览状态机（task3.1）：迟到回填丢弃、结果到达移除、重建清空。
    #[test]
    fn edit_preview_state_machine_and_lifecycle() {
        let mut app = App::new();
        // 无 Pending 的迟到回填 → 丢弃
        app.apply_edit_preview("t1", Ok(vec![]));
        assert!(app.edit_previews.is_empty(), "无 Pending 的迟到回填丢弃");

        // Pending → Ready / Error
        app.edit_previews.insert("t1".into(), EditPreviewState::Pending);
        app.apply_edit_preview("t1", Ok(vec![tools::DiffRow::Context("x".into())]));
        assert_eq!(
            app.edit_previews.get("t1"),
            Some(&EditPreviewState::Ready(vec![tools::DiffRow::Context("x".into())])),
            "Ok 落 Ready"
        );
        app.edit_previews.insert("t2".into(), EditPreviewState::Pending);
        app.apply_edit_preview("t2", Err("missing".into()));
        assert_eq!(
            app.edit_previews.get("t2"),
            Some(&EditPreviewState::Error("missing".into())),
            "Err 落 Error"
        );

        // 结果到达（tool_execution_end 钩子）→ 仅移除该 id
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        app.after_session_event(
            &serde_json::json!({"type":"tool_execution_end","toolCallId":"t1"}),
            &tx,
        );
        assert!(!app.edit_previews.contains_key("t1"), "结果到达移除预览");
        assert!(app.edit_previews.contains_key("t2"), "其它 id 保留");

        // 会话整体重建 → 清空（spec: 会话重建清空）
        app.edit_previews.insert("t3".into(), EditPreviewState::Pending);
        app.handle_async_data(AsyncKind::Messages, 1, &serde_json::json!({"messages":[]}));
        assert!(app.edit_previews.is_empty(), "重建清空预览态");
    }

    /// 预览触发门控与 worker 计算（task3.2）：非 edit/参数不齐不触发；
    /// edit → Pending + 线程回填 Ready/Err（文件缺失、oldText 不匹配）。
    #[test]
    fn edit_preview_trigger_gating_and_compute() {
        let mut app = App::new();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();

        // 非 edit 工具不触发
        app.after_session_event(
            &serde_json::json!({"type":"tool_execution_start","toolCallId":"b1","toolName":"bash","args":{}}),
            &tx,
        );
        assert!(app.edit_previews.is_empty(), "非 edit 不触发");
        // edit 但参数不齐（无 oldText/newText）不触发（pi 门控同款）
        app.after_session_event(
            &serde_json::json!({"type":"tool_execution_start","toolCallId":"e0","toolName":"edit","args":{"path":"/x"}}),
            &tx,
        );
        assert!(app.edit_previews.is_empty(), "参数不齐不触发");

        // 参数齐全 → Pending，线程回填 Ready（真实临时文件）
        let dir = std::env::temp_dir().join(format!("edit-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "hello world\n").unwrap();
        let path = file.to_string_lossy().to_string();
        app.after_session_event(
            &serde_json::json!({"type":"tool_execution_start","toolCallId":"e1","toolName":"edit",
                "args":{"path":path,"oldText":"world","newText":"rust"}}),
            &tx,
        );
        assert_eq!(
            app.edit_previews.get("e1"),
            Some(&EditPreviewState::Pending),
            "齐全 → Pending"
        );
        let ev = rx.recv_timeout(std::time::Duration::from_secs(2)).expect("预览回填");
        let (tool_id, result) = match ev {
            UiEvent::EditPreview { tool_id, result } => (tool_id, result),
            other => panic!("应为 EditPreview: {other:?}"),
        };
        assert_eq!(tool_id, "e1");
        let rows = result.expect("应计算成功");
        assert!(
            rows.iter().any(|r| matches!(r, tools::DiffRow::Minus { .. }))
                && rows.iter().any(|r| matches!(r, tools::DiffRow::Plus { .. })),
            "行模型含 -/+ 行: {rows:?}"
        );
        app.apply_edit_preview(&tool_id, Ok(rows));
        assert!(matches!(app.edit_previews.get("e1"), Some(EditPreviewState::Ready(_))));

        // oldText 不匹配 → Err（Pending 先置、回填落 Error）
        app.after_session_event(
            &serde_json::json!({"type":"tool_execution_start","toolCallId":"e2","toolName":"edit",
                "args":{"path":path,"oldText":"nope-not-there","newText":"x"}}),
            &tx,
        );
        let ev = rx.recv_timeout(std::time::Duration::from_secs(2)).expect("Err 回填");
        match ev {
            UiEvent::EditPreview { tool_id, result } => {
                let err = result.expect_err("oldText 不匹配应 Err");
                assert!(err.contains("oldText not found"), "{err}");
                app.apply_edit_preview(&tool_id, Err(err));
            }
            other => panic!("应为 EditPreview: {other:?}"),
        }
        assert!(matches!(app.edit_previews.get("e2"), Some(EditPreviewState::Error(_))));

        // 文件缺失 → Err cannot read
        app.after_session_event(
            &serde_json::json!({"type":"tool_execution_start","toolCallId":"e3","toolName":"edit",
                "args":{"path":dir.join("missing.txt").to_string_lossy(),"oldText":"a","newText":"b"}}),
            &tx,
        );
        let ev = rx.recv_timeout(std::time::Duration::from_secs(2)).expect("缺失回填");
        match ev {
            UiEvent::EditPreview { tool_id, result } => {
                let err = result.expect_err("文件缺失应 Err");
                assert!(err.contains("cannot read"), "{err}");
                app.apply_edit_preview(&tool_id, Err(err));
            }
            other => panic!("应为 EditPreview: {other:?}"),
        }
        assert!(matches!(app.edit_previews.get("e3"), Some(EditPreviewState::Error(_))));

        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── 双击 Esc（spec：双击 Esc 动作） ──

    /// 造一个带注入设置路径的 App 与假 pi 通道。
    fn double_escape_ctx(
        action: &str,
    ) -> (App, CommandSender, Sender<UiEvent>, std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "dbl-esc-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("settings.json");
        std::fs::write(
            &settings,
            format!(r#"{{"doubleEscapeAction":"{action}"}}"#),
        )
        .unwrap();
        let (client, cdir, _log) = recording_commander("dbl", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.settings_path = Some(settings);
        let _ = cdir;
        (app, commander, tx, dir, std::path::PathBuf::new())
    }

    fn press_esc(app: &mut App, cmd: &CommandSender, tx: &Sender<UiEvent>) {
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), cmd, tx);
    }

    #[test]
    fn double_escape_opens_tree_within_window() {
        let (mut app, cmd, tx, dir, _) = double_escape_ctx("tree");
        // 首次：无动作、记录时间戳
        press_esc(&mut app, &cmd, &tx);
        assert!(app.overlay.is_none(), "单次 Esc 无动作");
        assert!(app.last_escape.is_some(), "记录时间戳");
        // 50ms 内第二次 → 开树
        std::thread::sleep(std::time::Duration::from_millis(50));
        press_esc(&mut app, &cmd, &tx);
        assert!(
            matches!(app.overlay, Some(Overlay::Tree { .. })),
            "双击开树: {:?}",
            app.overlay
        );
        assert!(app.last_escape.is_none(), "触发后时间戳复位");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn double_escape_timeout_does_not_trigger() {
        let (mut app, cmd, tx, dir, _) = double_escape_ctx("tree");
        press_esc(&mut app, &cmd, &tx);
        // 超过 500ms（取 650ms，4 倍余量内仍远超窗口）
        std::thread::sleep(std::time::Duration::from_millis(650));
        press_esc(&mut app, &cmd, &tx);
        assert!(app.overlay.is_none(), "超时不触发");
        assert!(app.last_escape.is_some(), "第二次作为新的首击");
        // 紧接着第三次（在新窗口内）→ 触发
        std::thread::sleep(std::time::Duration::from_millis(50));
        press_esc(&mut app, &cmd, &tx);
        assert!(matches!(app.overlay, Some(Overlay::Tree { .. })), "新窗口内触发");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn double_escape_fork_maps_to_tree_and_none_disables() {
        // fork → 树（design D4 简化）
        let (mut app, cmd, tx, dir, _) = double_escape_ctx("fork");
        press_esc(&mut app, &cmd, &tx);
        std::thread::sleep(std::time::Duration::from_millis(50));
        press_esc(&mut app, &cmd, &tx);
        assert!(
            matches!(app.overlay, Some(Overlay::Tree { .. })),
            "fork 动作也开树: {:?}",
            app.overlay
        );
        let _ = std::fs::remove_dir_all(&dir);

        // none → 完全不动作（也不追踪窗口）
        let (mut app, cmd, tx, dir, _) = double_escape_ctx("none");
        press_esc(&mut app, &cmd, &tx);
        assert!(app.overlay.is_none());
        assert!(app.last_escape.is_none(), "none 不追踪窗口");
        std::thread::sleep(std::time::Duration::from_millis(50));
        press_esc(&mut app, &cmd, &tx);
        assert!(app.overlay.is_none(), "none 双击也不动作");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn double_escape_requires_empty_input_and_skips_nonempty_refresh() {
        let (mut app, cmd, tx, dir, _) = double_escape_ctx("tree");
        // 非空输入：双击不触发
        app.editor.replace("draft text");
        press_esc(&mut app, &cmd, &tx);
        std::thread::sleep(std::time::Duration::from_millis(50));
        press_esc(&mut app, &cmd, &tx);
        assert!(app.overlay.is_none(), "非空输入不触发");
        assert!(app.last_escape.is_none(), "非空 Esc 不记录窗口");

        // 空输入首击 → 带文本 Esc（不刷新）→ 清空后窗口内再击 → 触发
        app.editor.replace("");
        press_esc(&mut app, &cmd, &tx);
        assert!(app.last_escape.is_some());
        app.editor.replace("typed in between");
        press_esc(&mut app, &cmd, &tx); // 非空：不刷新时间戳
        app.editor.replace("");
        std::thread::sleep(std::time::Duration::from_millis(50));
        press_esc(&mut app, &cmd, &tx);
        assert!(
            matches!(app.overlay, Some(Overlay::Tree { .. })),
            "中间非空 Esc 不应刷新窗口: {:?}",
            app.overlay
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 等待期间双击 Esc（add-session-wait 4.2）：tree/fork 动作被拦且给说明，
    /// none 保持无动作；退出路径（空输入 ctrl+d）始终可用。
    #[test]
    fn double_escape_during_wait_never_opens_tree() {
        use crate::wait::{WaitMarker, WaitState, write_wait};

        for action in ["tree", "fork", "none"] {
            let (mut app, cmd, tx, dir, _) = double_escape_ctx(action);
            let session = dir.join("s.jsonl");
            write_wait(
                &session,
                &WaitState::waiting(&WaitMarker::new("w1"), "t", "c1"),
            )
            .expect("写等待文件");
            app.note_session_file(&serde_json::json!({
                "sessionFile": session.to_string_lossy()
            }));
            assert!(app.wait.is_some(), "{action}: 前置处于等待");

            press_esc(&mut app, &cmd, &tx);
            std::thread::sleep(std::time::Duration::from_millis(50));
            press_esc(&mut app, &cmd, &tx);

            assert!(
                app.overlay.is_none(),
                "{action}: 双击 Esc 不得打开会话树/分支入口"
            );
            assert!(
                app.last_escape.is_none(),
                "{action}: Esc 被闸门拦下，未进双击计时"
            );
            let notice = app.notice.clone().expect("应给等待状态说明");
            assert!(notice.0.contains("等待反馈中"), "{action}: {}", notice.0);

            // 退出路径仍可用：空输入 ctrl+d
            app.editor.replace("");
            app.handle_key(
                KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
                &cmd,
                &tx,
            );
            assert!(app.should_quit, "{action}: 空输入 ctrl+d 照常退出");

            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn escape_priority_streaming_overlay_completion_not_counted() {
        let (mut app, cmd, tx, dir, _) = double_escape_ctx("tree");

        // 1) 流式 Esc → Abort，不记录窗口
        app.state.phase = Phase::Streaming;
        app.editor.replace("");
        press_esc(&mut app, &cmd, &tx);
        assert!(app.last_escape.is_none(), "流式 Esc 不进双击窗口");
        app.state.phase = Phase::Idle;

        // 2) 浮层 Esc → 关浮层，不记录窗口
        app.open_session_selector(&tx);
        assert!(app.overlay.is_some());
        press_esc(&mut app, &cmd, &tx);
        assert!(app.overlay.is_none(), "浮层 Esc 关闭");
        assert!(app.last_escape.is_none(), "浮层 Esc 不进双击窗口");

        // 3) 补全菜单 Esc → 关菜单，不记录窗口
        for ch in "/re".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE), &cmd, &tx);
        }
        assert!(app.completion.open, "菜单已开");
        press_esc(&mut app, &cmd, &tx);
        assert!(!app.completion.open, "菜单 Esc 关闭");
        assert!(app.last_escape.is_none(), "菜单 Esc 不进双击窗口");

        // 4) 回归：清空输入（菜单 Esc 保留输入）后，一次空闲 Esc 仍只是首击
        app.editor.replace("");
        assert!(app.last_escape.is_none(), "step3 后应无窗口");
        press_esc(&mut app, &cmd, &tx);
        assert!(app.last_escape.is_some(), "首击应记录");
        assert!(app.overlay.is_none(), "首击不开树: {:?}", app.overlay);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── !cmd bash 模式（spec：bash 模式提交与运行） ──

    #[test]
    fn slash_runs_during_compaction_instead_of_queue() {
        // 提交次序修正：压缩期斜杠立即执行（不再入队）——对齐 pi
        let (client, dir, _log) = recording_commander("cpx-slash", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.state.compacting = true;

        app.editor.replace("/tree");
        app.submit_as(&commander, &tx, "prompt");
        assert!(matches!(app.overlay, Some(Overlay::Tree { .. })), "压缩期斜杠应立即执行: {:?}", app.overlay);
        assert!(app.compact_queue.is_empty(), "斜杠不入压缩队列");
        assert!(app.editor.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bang_submit_sends_bash_and_lands_entry() {
        let (client, dir, log) = recording_commander("bang", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // !cmd → bash RPC（非 prompt）
        app.editor.replace("!echo hi");
        app.submit_as(&commander, &tx, "prompt");
        assert!(app.editor.is_empty(), "执行后清空");
        assert!(app.state.bash_running, "置运行态");
        let content = read_log_until(&log, "\"type\":\"bash\"", 2000).expect("应发 bash");
        assert!(content.contains("echo hi"), "{content}");
        assert!(content.contains(r#""excludeFromContext":false"#), "{content}");
        assert!(!content.contains("\"type\":\"prompt\""), "不发 prompt: {content}");

        // 分片累积 + 结果落条目
        app.state.handle(&serde_json::json!({"type":"bash_execution_update","delta":"hi\n"}));
        app.handle_async_data(
            AsyncKind::BashDone,
            0,
            &serde_json::json!({"output":"hi\n","exitCode":0,"cancelled":false}),
        );
        assert!(!app.state.bash_running);
        match app.state.transcript.last().unwrap() {
            pi_shell_rs::session::Entry::Bash { command, output, exit_code, .. } => {
                assert_eq!(command, "echo hi");
                assert_eq!(output, "hi\n");
                assert_eq!(*exit_code, Some(0));
            }
            other => panic!("{other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn double_bang_marks_excluded_and_bare_bang_sends_prompt() {
        let (client, dir, log) = recording_commander("dbang", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // !! → excludeFromContext=true
        app.editor.replace("!!secret cmd");
        app.submit_as(&commander, &tx, "prompt");
        let content = read_log_until(&log, "secret cmd", 2000).expect("应发 bash");
        assert!(content.contains(r#""excludeFromContext":true"#), "{content}");
        assert!(app.state.bash_excluded, "运行态标记 excluded");
        app.state.abort_bash_state();

        // `!` 空体 → 普通 prompt
        app.editor.replace("!");
        app.submit_as(&commander, &tx, "prompt");
        let content = read_log_until(&log, "\"type\":\"prompt\"", 2000).expect("空 ! 应发 prompt");
        assert!(content.contains(r#""message":"!"#), "{content}");
        assert!(!app.state.bash_running);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bash_running_gates_second_submit_and_keeps_input() {
        let (client, dir, log) = recording_commander("bgate", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        app.editor.replace("!sleep 100");
        app.submit_as(&commander, &tx, "prompt");
        let first = read_log_until(&log, "sleep 100", 2000).expect("首条 bash");

        // 运行中再提交 → 黄条 + 输入保留 + 不发第二条
        app.editor.replace("!pwd");
        app.submit_as(&commander, &tx, "prompt");
        let (text, color) = app.notice.clone().expect("应有警告");
        assert!(text.contains("already running"), "{text}");
        assert_eq!(color, Color::Yellow);
        assert_eq!(app.editor.text(), "!pwd", "输入保留不清空");
        std::thread::sleep(std::time::Duration::from_millis(400));
        let now = std::fs::read_to_string(&log).unwrap_or_default();
        assert_eq!(now.matches(r#""type":"bash""#).count(), 1, "不发第二条 bash: {now}");
        let _ = first;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `async_timeout` 只对 `BashDone` 返回 `None`（无期限），其余类别保持 60s。
    ///
    /// 功能: 守卫 design D2 的期限分流——防「顺手给其它命令也去期限」或
    ///       「bash 被重新配上固定期限」；
    /// 输入: 无
    /// 输出: 断言通过（无副作用）
    #[test]
    fn async_timeout_is_none_only_for_bash() {
        assert_eq!(
            App::async_timeout(AsyncKind::BashDone),
            None,
            "bash 必须无期限"
        );
        for kind in [
            AsyncKind::CommandDone,
            AsyncKind::StateApplied,
            AsyncKind::StatsSnapshot,
        ] {
            assert_eq!(
                App::async_timeout(kind),
                Some(Duration::from_secs(60)),
                "{kind:?} 仍保持 60s"
            );
        }
    }

    /// 失败收口：仅 bash 来源失败复位运行态，非 bash 来源失败不复位。
    ///
    /// 功能: 验证 `handle_send_failed` 的归属判定（design D3/D4）——bash 来源
    ///       清空运行态并给「bash 执行失败」红条；非 bash 来源只写红条；
    /// 输入: 无
    /// 输出: 断言通过（无副作用）
    #[test]
    fn handle_send_failed_resets_bash_only_for_bash_kind() {
        // bash 来源失败 → 复位运行态 + 专属提示
        let mut app = App::new();
        app.state.start_bash("sleep 100", false);
        app.state.handle(&serde_json::json!({"type":"bash_execution_update","delta":"oops\n"}));
        app.handle_send_failed("transport: stdout closed", Some(AsyncKind::BashDone));
        assert!(!app.state.bash_running, "bash 来源失败必须复位运行态");
        assert!(app.state.bash_command.is_empty(), "命令行清空");
        assert!(app.state.bash_output.is_empty(), "输出清空");
        let (text, color) = app.notice.clone().expect("应有红条");
        assert!(text.contains("bash 执行失败"), "{text}");
        assert_eq!(color, Color::Red);

        // 非 bash 来源失败 → 运行态保持，仅原文案红条
        let mut app = App::new();
        app.state.start_bash("sleep 100", false);
        app.handle_send_failed("command error: boom", None);
        assert!(app.state.bash_running, "非 bash 来源失败不得复位");
        assert_eq!(app.state.bash_command, "sleep 100");
        let (text, color) = app.notice.clone().expect("应有红条");
        assert_eq!(text, "command error: boom");
        assert_eq!(color, Color::Red);
    }

    /// 失败复位后门控解除：可再次提交 `!cmd`。
    ///
    /// 功能: 验证 spec「运行中传输中断复位运行态」的后半句——复位后不再命中
    ///       「A bash command is already running」门控，第二条 bash 正常发出；
    /// 输入: 无（伪 pi `recording_commander`）
    /// 输出: 断言通过（临时目录已清理）
    #[test]
    fn bash_can_be_resubmitted_after_send_failed_reset() {
        let (client, dir, log) = recording_commander("breset", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        app.editor.replace("!sleep 100");
        app.submit_as(&commander, &tx, "prompt");
        read_log_until(&log, "sleep 100", 2000).expect("首条 bash");
        assert!(app.state.bash_running);

        // 模拟传输级失败 → 复位
        app.handle_send_failed("timeout waiting for response", Some(AsyncKind::BashDone));
        assert!(!app.state.bash_running);

        // 再提交 !echo hi → 不再命中门控
        app.editor.replace("!echo hi");
        app.submit_as(&commander, &tx, "prompt");
        assert!(app.state.bash_running, "复位后应可重新进入运行态");
        assert_eq!(app.state.bash_command, "echo hi");
        let content = read_log_until(&log, "echo hi", 2000).expect("应发出第二条 bash");
        assert!(content.contains("echo hi"), "{content}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn esc_aborts_running_bash_and_skips_double_escape() {
        let (client, dir, log) = recording_commander("babort", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        app.editor.replace("!sleep 99");
        app.submit_as(&commander, &tx, "prompt");
        read_log_until(&log, "sleep 99", 2000).unwrap();

        // Esc（输入非空也生效，对齐 pi）→ abort_bash，且不进双击窗口
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &commander, &tx);
        let content = read_log_until(&log, "abort_bash", 2000).expect("应发 abort_bash");
        assert!(content.contains("abort_bash"), "{content}");
        assert!(app.last_escape.is_none(), "不计入双击窗口");
        assert!(app.overlay.is_none(), "不开树");

        // 流式时 Esc 仍是中止生成（不发 abort_bash 于本分支）
        app.state.abort_bash_state();
        app.state.phase = Phase::Streaming;
        let before = std::fs::read_to_string(&log).unwrap_or_default();
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &commander, &tx);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let after = std::fs::read_to_string(&log).unwrap_or_default();
        let abort_count = after.matches("abort_bash").count() - before.matches("abort_bash").count();
        assert_eq!(abort_count, 0, "流式 Esc 不走 bash 中止");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── 动态斜杠命令缓存（spec：动态斜杠命令补全 / design D1） ──

    #[test]
    fn commands_fetched_backfills_cache_and_skill_flag() {
        let (client, dir, _log) = recording_commander("cmds", r#"{"steering":[],"followUp":[]}"#);
        let _commander = client.command_sender();
        let (_tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        // 三类 source 解析 + 坏项跳过 + 开关携带
        app.apply_commands_fetched(&serde_json::json!({
            "skillEnabled": false,
            "commands": [
                {"name": "my-ext", "description": "Do thing", "source": "extension"},
                {"name": "deploy", "description": "Ship it", "source": "prompt"},
                {"name": "skill:review", "description": "Review code", "source": "skill"},
                {"name": null, "description": "bad"},
                {"description": "no name"}
            ]
        }));
        assert_eq!(app.dynamic_commands.len(), 3, "坏项跳过");
        assert_eq!(app.dynamic_commands[0].name, "my-ext");
        assert_eq!(app.dynamic_commands[0].source, "extension");
        assert_eq!(app.dynamic_commands[1].source, "prompt");
        assert_eq!(app.dynamic_commands[2].name, "skill:review");
        assert!(!app.skill_commands_enabled, "开关随事件携带");

        // 缺省字段 → 默认值
        app.apply_commands_fetched(&serde_json::json!({}));
        assert!(app.dynamic_commands.is_empty());
        assert!(app.skill_commands_enabled, "缺省 skillEnabled → true");

        // 静默拉取：死 pi（立即 EOF）→ 无 SendFailed、无红条
        let dead = std::env::temp_dir().join(format!("dead-cmds-{}", std::process::id()));
        std::fs::create_dir_all(&dead).unwrap();
        let dead_args =
            crate::test_util::behavior_args(&dead, serde_json::json!({"mode": "emit", "exit": 1}));
        let dead_client = pi_shell_rs::rpc::RpcClient::spawn(
            crate::test_util::fake_pi().to_str().unwrap(),
            &dead_args,
        )
        .unwrap();
        let (dtx, drx) = std::sync::mpsc::channel::<UiEvent>();
        App::fetch_commands_quiet(&dead_client.command_sender(), &dtx, std::path::PathBuf::from("/nonexistent/settings.json"));
        std::thread::sleep(std::time::Duration::from_millis(600));
        let events: Vec<UiEvent> = drx.try_iter().collect();
        assert!(
            !events.iter().any(|e| matches!(e, UiEvent::SendFailed { .. })),
            "静默拉取不产生失败通知: {events:?}"
        );
        assert!(!app.notice.is_some_and(|(t, _)| t.contains("失败")), "无红条");

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dead);
    }

    // ── 压缩期扩展例外与 /reload 联动（spec：手动 compact 流程 MODIFIED） ──

    /// 造带动态命令缓存的压缩期 App。
    fn compacting_with_dynamic(tag: &str) -> (App, CommandSender, Sender<UiEvent>, std::path::PathBuf) {
        let (client, dir, log) = recording_commander(tag, r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.state.compacting = true;
        app.apply_commands_fetched(&serde_json::json!({
            "skillEnabled": true,
            "commands": [
                {"name": "my-ext", "description": "d", "source": "extension"},
                {"name": "skill:review", "description": "d", "source": "skill"},
                {"name": "deploy", "description": "d", "source": "prompt"}
            ]
        }));
        let _ = log;
        (app, commander, tx, dir)
    }

    #[test]
    fn extension_bypasses_compaction_queue_but_others_queue() {
        // 扩展命令 → 立即发送（不入队）
        let (mut app, cmd, tx, dir) = compacting_with_dynamic("ext-bypass");
        app.editor.replace("/my-ext arg1");
        app.submit_as(&cmd, &tx, "prompt");
        assert!(app.editor.is_empty(), "清空输入");
        assert!(app.compact_queue.is_empty(), "不入队");
        // recording 日志名 recv-{tag}.log：立即发送应含命令文本
        let content =
            read_log_until(&dir.join("recv-ext-bypass.log"), "my-ext", 2000).expect("应立即发送");
        assert!(content.contains("my-ext"), "{content}");
        let _ = std::fs::remove_dir_all(&dir);

        // skill 命令 → 排队（pi 的展开在压缩检查之后）
        let (mut app, cmd, tx, dir) = compacting_with_dynamic("skill-queue");
        app.editor.replace("/skill:review code");
        app.submit_as(&cmd, &tx, "prompt");
        assert_eq!(app.compact_queue, vec![crate::app::attachment::QueuedMessage::text_only("/skill:review code")], "skill 入队");
        assert!(app.editor.is_empty());
        let (text, color) = app.notice.clone().unwrap();
        assert!(text.contains("压缩进行中"), "{text}");
        assert_eq!(color, Color::Yellow);

        // 模板命令与未知文本 → 排队
        app.editor.replace("/deploy now");
        app.submit_as(&cmd, &tx, "prompt");
        app.editor.replace("/whatever");
        app.submit_as(&cmd, &tx, "prompt");
        assert_eq!(app.compact_queue.len(), 3, "模板与未知都入队: {:?}", app.compact_queue);
        let _ = std::fs::remove_dir_all(&dir);

        // 缓存为空（拉取未到）→ 保守排队
        let (client, dir2, _log) = recording_commander("empty-cache", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx2, _rx2) = std::sync::mpsc::channel::<UiEvent>();
        let mut app2 = App::new();
        app2.state.compacting = true;
        app2.editor.replace("/my-ext arg");
        app2.submit_as(&commander, &tx2, "prompt");
        assert_eq!(app2.compact_queue.len(), 1, "缓存空时保守排队");
        let _ = std::fs::remove_dir_all(&dir2);

        // 非压缩期扩展 → 常规发送路径（无排队语义）
        let (mut app, cmd, tx, dir) = compacting_with_dynamic("ext-idle");
        app.state.compacting = false;
        app.editor.replace("/my-ext");
        app.submit_as(&cmd, &tx, "prompt");
        assert!(app.compact_queue.is_empty());
        assert!(app.editor.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// /reload 执行链（change reload-pi-resources-via-extension design D3/D4）：
    /// 预检 get_commands → 命中才 prompt "/reload" → 重拉；回报到达才出绿条
    /// （分发瞬间不预设文案），且新列表回填补全缓存，命令顺序可证。
    #[test]
    fn reload_chain_precheck_then_prompt_then_refetch() {
        let dir = std::env::temp_dir().join(format!(
            "reload-chain-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("recv.log");
        let args = crate::test_util::behavior_args(
            &dir,
            serde_json::json!({
                "mode": "echo",
                "log": log,
                "default": {"type":"response","id":"{{id}}","success":true},
                "rules": [
                    {"when": "\"type\":\"get_commands\"", "reply": {
                        "type":"response","id":"{{id}}","success":true,
                        "data": {"commands": [
                            {"name":"reload","description":"d","source":"extension"},
                            {"name":"after-reload","description":"s","source":"skill"}
                        ]}
                    }},
                    {"when": "\"type\":\"prompt\"", "reply": {
                        "type":"response","id":"{{id}}","success":true,
                        "data": {"disposition":"handled"}
                    }}
                ]
            }),
        );
        let client = pi_shell_rs::rpc::RpcClient::spawn(
            crate::test_util::fake_pi().to_str().unwrap(),
            &args,
        )
        .unwrap();
        let commander = client.command_sender();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        app.models_cache.push("x/y".into());
        app.editor.replace("/reload");
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/reload"));
        assert!(app.editor.is_empty());
        // 2.1：分发后不立即出现提示（结果未到不预设成功文案）
        assert!(app.notice.is_none(), "分发瞬间不得预设提示");
        assert!(app.models_cache.is_empty(), "本地缓存立即失效");

        // 等执行链回报（三步 RPC 此刻已在 fake-pi 侧落盘）
        let ev = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("执行链应回报 ReloadFinished");
        let UiEvent::AsyncData { kind, seq, data } = ev else {
            panic!("应为 AsyncData，实际 {ev:?}");
        };
        assert!(matches!(kind, AsyncKind::ReloadFinished), "kind={kind:?}");
        // 命令顺序：get_commands(预检) → prompt → get_commands(重拉)
        let log_text =
            read_log_until(&log, "\"type\":\"prompt\"", 2000).expect("prompt 应落盘");
        let first = log_text
            .find("\"type\":\"get_commands\"")
            .expect("预检 get_commands 应在前");
        let prompt = log_text.find("\"type\":\"prompt\"").expect("prompt 应在中");
        let second = log_text[prompt..]
            .find("\"type\":\"get_commands\"")
            .map(|i| i + prompt)
            .expect("重拉 get_commands 应在后");
        assert!(first < prompt && prompt < second, "顺序必须 预检→prompt→重拉：{log_text}");

        // 回报消费：绿条（含 pi 资源已重载）+ 动态列表回填
        app.handle_async_data_with_edges(kind, seq, &data, &commander, &tx);
        let (text, color) = app.notice.clone().unwrap();
        assert!(text.contains("已重新加载") && text.contains("pi 资源已重载"), "{text}");
        assert_eq!(color, Color::Green);
        assert!(
            app.dynamic_commands.iter().any(|c| c.name == "after-reload"),
            "重拉列表应回填 dynamic_commands"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 预检未命中（get_commands 无 reload 扩展命令）：MUST NOT 发 prompt，
    /// 黄条如实降级「pi 侧资源未重载，仅本地缓存已失效」（design D4 行 2）。
    #[test]
    fn reload_degrades_without_reload_command() {
        // 默认应答：get_commands 成功但无 commands → 预检未命中
        let (client, dir, log) = recording_commander("reload-no-cmd", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        app.models_cache.push("x/y".into());
        app.editor.replace("/reload");
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/reload"));
        let ev = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("执行链应回报");
        let UiEvent::AsyncData { kind, seq, data } = ev else {
            panic!("应为 AsyncData，实际 {ev:?}");
        };
        assert!(matches!(kind, AsyncKind::ReloadFinished));
        assert_eq!(data.get("piReloaded").and_then(|v| v.as_bool()), Some(false));
        let degraded = data.get("degraded").and_then(|v| v.as_str()).unwrap_or("");
        assert!(degraded.contains("未重载"), "降级文案：{degraded}");
        // 预检未命中不得发 prompt（否则被当普通消息发给模型）
        let log_text = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(!log_text.contains("\"type\":\"prompt\""), "不得发 prompt：{log_text}");
        // 提示如实降级 + 本地缓存已失效
        app.handle_async_data_with_edges(kind, seq, &data, &commander, &tx);
        let (text, color) = app.notice.clone().unwrap();
        assert!(text.contains("未重载") && text.contains("仅本地缓存已失效"), "{text}");
        assert_eq!(color, Color::Yellow);
        assert!(app.models_cache.is_empty(), "本地缓存已失效");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 预检命中但 prompt 非 handled（如排队/失败）：黄条「pi 侧重载未确认」，
    /// 不得声称重载完成（design D4 行 3）。
    #[test]
    fn reload_degrades_when_prompt_unconfirmed() {
        let dir = std::env::temp_dir().join(format!(
            "reload-unconf-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("recv.log");
        let args = crate::test_util::behavior_args(
            &dir,
            serde_json::json!({
                "mode": "echo",
                "log": log,
                "default": {"type":"response","id":"{{id}}","success":true},
                "rules": [
                    {"when": "\"type\":\"get_commands\"", "reply": {
                        "type":"response","id":"{{id}}","success":true,
                        "data": {"commands": [
                            {"name":"reload","description":"d","source":"extension"}
                        ]}
                    }},
                    {"when": "\"type\":\"prompt\"", "reply": {
                        "type":"response","id":"{{id}}","success":true,
                        "data": {"disposition":"queued"}
                    }}
                ]
            }),
        );
        let client = pi_shell_rs::rpc::RpcClient::spawn(
            crate::test_util::fake_pi().to_str().unwrap(),
            &args,
        )
        .unwrap();
        let commander = client.command_sender();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        app.editor.replace("/reload");
        assert!(crate::app::commands::dispatch(&mut app, &commander, &tx, "/reload"));
        let ev = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("执行链应回报");
        let UiEvent::AsyncData { kind, seq, data } = ev else {
            panic!("应为 AsyncData，实际 {ev:?}");
        };
        assert!(matches!(kind, AsyncKind::ReloadFinished));
        assert_eq!(data.get("piReloaded").and_then(|v| v.as_bool()), Some(false));
        let degraded = data.get("degraded").and_then(|v| v.as_str()).unwrap_or("");
        assert!(degraded.contains("未确认"), "降级文案：{degraded}");
        // prompt 确实发过（预检命中）
        let log_text = read_log_until(&log, "\"type\":\"prompt\"", 2000).expect("prompt 应落盘");
        assert!(log_text.contains("\"type\":\"prompt\""));
        app.handle_async_data_with_edges(kind, seq, &data, &commander, &tx);
        let (text, color) = app.notice.clone().unwrap();
        assert!(text.contains("未确认") && text.contains("仅本地缓存已失效"), "{text}");
        assert_eq!(color, Color::Yellow);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 重拉失败（pi 已重载但列表没刷上）：黄条不得声称列表已刷新，
    /// dynamic_commands 保持旧值（design D4 行 4）。
    #[test]
    fn reload_refetch_failure_keeps_old_list_and_accurate_notice() {
        let mut app = App::new();
        app.dynamic_commands.push(crate::app::autocomplete::DynamicCommand {
            name: "old-cmd".into(),
            description: "d".into(),
            source: "extension".into(),
        });
        app.handle_async_data(
            AsyncKind::ReloadFinished,
            0,
            &serde_json::json!({
                "piReloaded": true,
                "degraded": "pi 资源已重载，但动态命令列表刷新失败（timeout），补全保持旧值",
                "commands": serde_json::Value::Null,
                "sessionsDir": "/tmp/sessions"
            }),
        );
        let (text, color) = app.notice.clone().unwrap();
        assert_eq!(color, Color::Yellow);
        assert!(!text.contains("列表已刷新"), "不得声称列表已刷新：{text}");
        assert!(text.contains("刷新失败"), "{text}");
        assert_eq!(app.dynamic_commands.len(), 1, "缓存保持旧值");
        assert_eq!(app.dynamic_commands[0].name, "old-cmd");
    }

    // ── 外部编辑器（spec：外部编辑器） ──

    #[test]
    fn ctrl_g_emits_open_external_editor_event() {
        let (client, dir, _log) = recording_commander("exted", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.editor.replace("draft content");

        // ctrl+g → 事件（实际挂起/回填在事件循环，PTY 5.1 验证）
        app.handle_key(
            KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
            &commander,
            &tx,
        );
        let ev = rx.recv_timeout(std::time::Duration::from_secs(2)).expect("应发事件");
        assert!(matches!(ev, UiEvent::OpenExternalEditor), "{ev:?}");
        assert_eq!(app.editor.text(), "draft content", "事件阶段不动输入");

        // shift+ctrl+g 不触发（对齐 pi 仅裸 ctrl+g）
        app.handle_key(
            KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL | KeyModifiers::SHIFT),
            &commander,
            &tx,
        );
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(rx.try_recv().is_err(), "shift+ctrl+g 不触发");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── 复制与粘贴（spec：剪贴板复制与粘贴） ──

    #[test]
    fn ctrl_x_copies_last_assistant_via_copy_path() {
        let (client, dir, log) = recording_commander("ctrlx", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();

        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL), &commander, &tx);
        // 复用 /copy：发出 get_last_assistant_text
        read_log_until(&log, "get_last_assistant_text", 2000).expect("应发取文本命令");
        // 无回复 → 红条（CopyText 空数据）
        app.handle_async_data(AsyncKind::CopyText, 0, &serde_json::json!({"text": ""}));
        let (text, color) = app.notice.clone().unwrap();
        assert!(text.contains("暂无可复制"), "{text}");
        assert_eq!(color, Color::Red);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 造一张带 PNG 头（含 IHDR 宽高）的剪贴板图片（测试用）。
    ///
    /// 输入: width/height — IHDR 逻辑尺寸；tag — 附加在头后的区分字节；
    /// 输出: 可直接喂给 `paste_from` 的 ClipboardImage
    fn clip_png(width: u32, height: u32, tag: &[u8]) -> crate::app::clipboard::ClipboardImage {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(tag);
        crate::app::clipboard::ClipboardImage { bytes, ext: "png" }
    }

    #[test]
    fn paste_chain_image_text_and_empty() {
        use crate::app::clipboard::ClipboardImage;
        let mut app = App::new();

        // 1) 图片 → 附件条（不写临时文件、不插路径、不动输入文本）
        app.editor.replace("BEFORE ");
        assert!(app.paste_from(Some(clip_png(800, 600, b"a")), Some("should-not-use".into())));
        assert_eq!(app.editor.text(), "BEFORE ", "图片不得插入文本或路径");
        assert_eq!(app.attachments().len(), 1);
        let att = &app.attachments()[0];
        assert_eq!(att.mime, "image/png");
        assert_eq!(att.dimensions_label().as_deref(), Some("800x600"));
        assert_eq!(att.ext_label(), "png");
        assert_eq!(att.width, Some(800));
        assert_eq!(att.height, Some(600));

        // 2) 无图片 → 文本插入（光标处）
        let mut app2 = App::new();
        app2.editor.replace("ab");
        app2.editor.move_left();
        app2.paste_from(None, Some("XY".into()));
        assert_eq!(app2.editor.text(), "aXYb", "光标处插入");

        // 3) 皆空 → 无操作且无通知（静默降级）
        let mut app3 = App::new();
        app3.editor.replace("keep");
        app3.paste_from(None, None);
        assert_eq!(app3.editor.text(), "keep");
        assert!(app3.attachments().is_empty());
        assert!(app3.notice.is_none(), "空剪贴板无通知: {:?}", app3.notice);

        // 4) 坏图片字节也入附件（尺寸解析不出 → None，mime 仍由扩展名给出）
        let mut app4 = App::new();
        assert!(app4.paste_from(
            Some(ClipboardImage { bytes: b"not-a-png".to_vec(), ext: "png" }),
            None
        ));
        assert_eq!(app4.attachments().len(), 1);
        assert_eq!(app4.attachments()[0].dimensions_label(), None);
    }

    #[test]
    fn attachment_ids_unique_clamp_and_limit_notice() {
        // 1.1 id 不复用 / 删除重排 / clamp / 下调不裁剪
        let mut app = App::new();
        assert_eq!(app.attachments_max(), 4, "默认上限 4");
        for i in 0..4u32 {
            assert!(app.paste_from(Some(clip_png(10 + i, 20, &[i as u8])), None));
        }
        let ids: Vec<u64> = app.attachments().iter().map(|a| a.id).collect();
        assert!(ids.windows(2).all(|w| w[0] < w[1]), "id 递增不复用: {ids:?}");

        // 超限拒绝：不改状态 + 黄色提示
        app.editor.replace("keep text");
        assert!(!app.paste_from(Some(clip_png(800, 600, b"x")), Some("txt".into())));
        assert_eq!(app.attachments().len(), 4, "超限不得新增");
        assert_eq!(app.editor.text(), "keep text", "超限不得改输入/插文本");
        let (text, color) = app.notice.clone().expect("超限应有黄条");
        assert!(text.contains("上限") && text.contains('4'), "{text}");
        assert_eq!(color, Color::Yellow);

        // 删除任意一张后剩余序号连续（显示序号 = 当前位置）、旧 id 不复用
        let first_id = app.attachments()[0].id;
        assert!(app.remove_attachment(first_id));
        assert_eq!(app.attachments().len(), 3);
        // 继续粘贴 → 新 id 大于历史最大
        assert!(app.paste_from(Some(clip_png(1, 1, b"new")), None));
        let max_id = app.attachments().iter().map(|a| a.id).max().unwrap();
        assert!(max_id > *ids.last().unwrap(), "删除后 id 不复用");

        // clamp 边界
        app.set_attachments_max(0);
        assert_eq!(app.attachments_max(), 1);
        app.set_attachments_max(100);
        assert_eq!(app.attachments_max(), 16);

        // 下调不裁剪已有：4 张时调到 2，已有仍为 4，新增被拒
        let mut app2 = App::new();
        for i in 0..4u8 {
            app2.paste_from(Some(clip_png(5, 5, &[i])), None);
        }
        app2.set_attachments_max(2);
        assert_eq!(app2.attachments().len(), 4, "下调不裁剪已有附件");
        app2.notice = None;
        assert!(!app2.paste_from(Some(clip_png(5, 5, b"z")), None));
        assert_eq!(app2.attachments().len(), 4);
        assert!(app2.notice.as_ref().is_some_and(|(t, _)| t.contains('2')), "提示新上限值");
    }

    #[test]
    fn submit_payload_carries_images_for_all_commands() {
        use crate::app::attachment::Attachment;
        let att = Attachment {
            id: 9,
            mime: "image/png".into(),
            bytes: vec![1, 2, 3],
            width: Some(2),
            height: Some(1),
        };
        let images = vec![att];
        let expected = App::base64_encode(&[1, 2, 3]);

        for (command, streaming) in [("prompt", false), ("prompt", true), ("follow_up", true)] {
            let payload = App::build_command_payload(command, "hi", streaming, &images);
            assert_eq!(payload["type"], command);
            assert_eq!(payload["message"], "hi");
            let arr = payload["images"].as_array().expect("images 数组");
            assert_eq!(arr.len(), 1);
            assert_eq!(arr[0]["type"], "image");
            assert_eq!(arr[0]["data"], expected.as_str());
            assert_eq!(arr[0]["mimeType"], "image/png");
            if command == "prompt" && streaming {
                assert_eq!(payload["streamingBehavior"], "steer");
            } else {
                assert!(payload.get("streamingBehavior").is_none());
            }
        }
        // 无附件时不写 images 键（默认路径逐字节不变）
        let plain = App::build_command_payload("prompt", "hi", false, &[]);
        assert!(plain.get("images").is_none());
    }

    #[test]
    fn submit_sends_images_clears_attachments_and_history_is_text_only() {
        let (client, dir, log) = recording_commander("att-submit", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.editor.replace("look at this");
        assert!(app.paste_from(Some(clip_png(800, 600, b"payload")), None));
        assert!(app.can_submit());
        app.submit_as(&commander, &tx, "prompt");

        assert!(app.attachments().is_empty(), "提交后附件清空");
        assert!(app.editor.is_empty(), "提交后输入清空");
        assert_eq!(app.editor.history_entry(0), Some("look at this"), "历史只存文本");
        assert_eq!(app.editor.history_len(), 1);

        let content = read_log_until(&log, "\"images\"", 2000).expect("prompt 应携带 images");
        let line = content.lines().find(|l| l.contains("\"images\"")).unwrap();
        let v: serde_json::Value = serde_json::from_str(line).expect("日志行应为 JSON");
        assert_eq!(v["type"], "prompt");
        assert_eq!(v["message"], "look at this");
        assert_eq!(v["images"][0]["type"], "image");
        assert_eq!(v["images"][0]["mimeType"], "image/png");
        assert!(v["images"][0]["data"].as_str().is_some_and(|d| !d.is_empty()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pure_image_submit_allowed_with_empty_message() {
        let (client, dir, log) = recording_commander("att-imgonly", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        assert!(!app.can_submit(), "空输入无附件不可提交");
        assert!(app.paste_from(Some(clip_png(4, 4, b"only")), None));
        assert!(app.can_submit(), "纯图片可提交");
        app.submit_as(&commander, &tx, "prompt");
        assert!(app.attachments().is_empty());

        let content = read_log_until(&log, "\"images\"", 2000).expect("纯图片应发出 prompt");
        let line = content.lines().find(|l| l.contains("\"images\"")).unwrap();
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(v["type"], "prompt");
        assert_eq!(v["message"], "", "空文本原样发空串");
        assert_eq!(v["images"].as_array().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compact_queue_carries_images_and_local_commands_drop_attachments() {
        // 1.4 压缩期排队带附件 + 队列行 [+N img] + 补发带 images
        let (client, dir, log) = recording_commander("att-queue", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.state.compacting = true;
        app.editor.replace("queued with pic");
        assert!(app.paste_from(Some(clip_png(12, 34, b"q")), None));
        app.submit_as(&commander, &tx, "prompt");
        assert_eq!(app.compact_queue.len(), 1);
        assert_eq!(app.compact_queue[0].images.len(), 1, "排队项保留附件");
        assert!(app.attachments().is_empty(), "提交后附件表清空");

        let lines = crate::app::view::queue_lines(&app.state, &app.compact_queue);
        let text: String = lines.iter().flat_map(|l| l.spans.iter().map(|s| s.content.to_string())).collect();
        assert!(text.contains("[queued] queued with pic"), "{text}");
        assert!(text.contains("[+1 img]"), "{text}");

        app.state.compacting = false;
        app.flush_compact_queue(&commander, &tx);
        let content = read_log_until(&log, "\"images\"", 2000).expect("补发 payload 带 images");
        assert!(content.contains("\"streamingBehavior\":\"steer\""), "{content}");
        assert!(content.contains("\"mimeType\":\"image/png\""), "{content}");
        let _ = std::fs::remove_dir_all(&dir);

        // 斜杠本地命令丢弃附件（不随任何 RPC 发送）
        let (client, dir, log) = recording_commander("att-slash", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.editor.replace("/copy");
        assert!(app.paste_from(Some(clip_png(6, 6, b"s")), None));
        app.submit_as(&commander, &tx, "prompt");
        assert!(app.attachments().is_empty(), "本地命令后附件清空");
        let content = read_log_until(&log, "get_last_assistant_text", 2000).expect("命令照常执行");
        assert!(!content.contains("\"images\""), "本地命令不得发送 images: {content}");
        let _ = std::fs::remove_dir_all(&dir);

        // ! bash 丢弃附件
        let (client, dir, log) = recording_commander("att-bash", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.editor.replace("!echo hi");
        assert!(app.paste_from(Some(clip_png(7, 7, b"b")), None));
        app.submit_as(&commander, &tx, "prompt");
        assert!(app.attachments().is_empty(), "bash 后附件清空");
        let content = read_log_until(&log, "bash", 2000).expect("bash 照常执行");
        assert!(!content.contains("\"images\""), "bash 不得发送 images: {content}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_queued_restores_text_only() {
        // 1.4 alt+up / 流式 esc 取回：只回填文本，附件不回填
        let mut app = App::new();
        app.restore_queued(&serde_json::json!({"steering":["a"],"followUp":["b"]}));
        assert_eq!(app.editor.text(), "a\nb");
        assert!(app.attachments().is_empty(), "队列取回不恢复附件");
    }

    #[test]
    fn attachment_strip_click_deletes_and_body_click_is_inert() {
        let mut app = App::new();
        assert!(app.paste_from(Some(clip_png(800, 600, b"one")), None));
        assert!(app.paste_from(Some(clip_png(400, 300, b"two")), None));
        let second_id = app.attachments()[1].id;

        // 模拟上一帧渲染回写的附件条布局：1 行、两个 ✕ 命中（屏行 10）。
        let rows = crate::app::view::attachment_strip_rows(app.attachments(), 80);
        assert_eq!(rows.len(), 1);
        let y = 10u16;
        app.attachment_area = ratatui::layout::Rect::new(0, y, 80, rows.len() as u16);
        app.attachment_hits = rows[0]
            .hits
            .iter()
            .map(|&(x0, x1, id)| crate::app::attachment::AttachmentHit { x0, x1, y, id })
            .collect();
        assert_eq!(app.attachment_hits.len(), 2, "两个 ✕ 命中");
        let first_hit = app.attachment_hits[0];
        assert!(first_hit.x0 > 0, "✕ 在摘要末尾");

        // 点条目本体（x=0：摘要文字区域）→ 不删除、不选区、不重绘
        let changed = app.handle_pointer_down(0, y);
        assert!(!changed, "本体点击无操作");
        assert_eq!(app.attachments().len(), 2, "本体点击不删除");
        assert!(app.selection.is_none(), "不进入选区");

        // 点第 1 张 ✕ → 删除第 1 张，剩余张重排为 [1]
        let changed = app.handle_pointer_down(first_hit.x0, y);
        assert!(changed, "删除需重绘");
        assert_eq!(app.attachments().len(), 1);
        assert_eq!(app.attachments()[0].id, second_id, "删对应张");

        let rows_after = crate::app::view::attachment_strip_rows(app.attachments(), 80);
        assert_eq!(rows_after.len(), 1);
        assert!(rows_after[0].text.contains("[1] png 400x300"), "剩余项序号重排为 [1]: {}", rows_after[0].text);
        assert!(!rows_after[0].text.contains("[2]"), "无残留序号 2");
        assert_eq!(rows_after[0].hits.len(), 1);
        assert_eq!(rows_after[0].hits[0].2, second_id);
    }

    #[test]
    fn backspace_on_empty_removes_last_attachment_ctrl_c_clears_all() {
        let (client, dir, _log) = recording_commander("att-keys", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        assert!(app.paste_from(Some(clip_png(10, 10, b"a")), None));
        assert!(app.paste_from(Some(clip_png(20, 20, b"b")), None));
        let last_id = app.attachments()[1].id;

        // 空输入 + Backspace → 删最后一张
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE), &commander, &tx);
        assert_eq!(app.attachments().len(), 1);
        assert_ne!(app.attachments()[0].id, last_id, "删的是最后一张");
        assert!(app.editor.is_empty(), "编辑器保持为空");

        // 非空输入 + Backspace → 删字符，附件不动
        app.editor.replace("abc");
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE), &commander, &tx);
        assert_eq!(app.editor.text(), "ab");
        assert_eq!(app.attachments().len(), 1, "非空退格不动附件");

        // ctrl+c 单击 → 文本与附件一并清空
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL), &commander, &tx);
        assert!(app.editor.is_empty(), "ctrl+c 清空输入");
        assert!(app.attachments().is_empty(), "ctrl+c 连带清空附件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── #9 三键意图（spec：外部编辑器 / 剪贴板） ──

    #[test]
    fn key_intent_maps_clipboard_and_editor_keys() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let k = |code, mods| KeyEvent::new(code, mods);
        // 三键裸 ctrl → 对应意图
        assert_eq!(
            App::key_intent(k(KeyCode::Char('g'), KeyModifiers::CONTROL), false),
            KeyIntent::ExternalEditor
        );
        assert_eq!(
            App::key_intent(k(KeyCode::Char('x'), KeyModifiers::CONTROL), false),
            KeyIntent::CopyMessage
        );
        assert_eq!(
            App::key_intent(k(KeyCode::Char('v'), KeyModifiers::CONTROL), false),
            KeyIntent::PasteClipboard
        );
        // shift+ctrl 不触发（回落 Edit → edit_key 忽略未绑定组合）
        assert_eq!(
            App::key_intent(k(KeyCode::Char('g'), KeyModifiers::CONTROL | KeyModifiers::SHIFT), false),
            KeyIntent::Edit
        );
        assert_eq!(
            App::key_intent(k(KeyCode::Char('x'), KeyModifiers::CONTROL | KeyModifiers::SHIFT), false),
            KeyIntent::Edit
        );
        // 无修饰的普通字符不受影响
        assert_eq!(App::key_intent(k(KeyCode::Char('g'), KeyModifiers::NONE), false), KeyIntent::Edit);
    }

    #[test]
    fn hotkeys_rows_include_new_keys() {
        let rows = crate::app::overlay::hotkeys_rows();
        let text: String = rows.iter().map(|(_, k, d)| format!("{k} {d}\n")).collect();
        for needle in ["ctrl+g", "ctrl+x", "ctrl+v"] {
            assert!(text.contains(needle), "键位表缺 {needle}");
        }
        assert!(text.contains("外部编辑器") && text.contains("粘贴剪贴板"), "{text}");
    }

    /// 宿主配色注入（design D5；spec 运行时切换一帧内生效）：VirtualBackend
    /// （embed 同路径，Error=io::Error 满足 App::draw 约束）无头断言：默认帧
    /// 三注入面为现值；经 `UiEvent::Theme` 走真实 event loop 切换后，下一帧
    /// ANSI 中三个注入面全部按新值重发、旧 RGB 值不再出现（含双缓存清理——
    /// 切后高亮不漏旧主题色）。
    ///
    /// 输入: 无（构造长文本+代码块+运行中工具卡的会话）
    /// 输出: 断言通过；默认帧与切换后帧分别校验三注入面的 ANSI SGR 序列
    #[test]
    fn set_theme_switches_three_injected_surfaces_in_one_frame() {
        use pi_shell_rs::session::{Block, Entry, ToolExecution, ToolStatus};

        // 会话：用户消息 + 40 行文本 + rust 代码块（滚动条/高亮面）+
        // 运行中工具卡（面板面，置于末尾保证在贴底视口内）。
        let mut s = SessionState::new();
        s.handle(&serde_json::json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":"question"}]}}));
        s.handle(&serde_json::json!({"type":"message_end","message":{"role":"user","content":[{"type":"text","text":"question"}]}}));
        let mut body = String::new();
        for i in 1..=40 {
            body.push_str(&format!("line{i:02}\n"));
        }
        body.push_str("```rust\nfn main() { let x = 42; }\n```");
        let tool = ToolExecution {
            status: ToolStatus::Running,
            is_error: false,
            result: Some(serde_json::json!({"content":[{"type":"text","text":"out"}]})),
            ..Default::default()
        };
        s.transcript.push(Entry::Assistant {
            turn: 1,
            blocks: vec![
                Block::Text { text: body },
                Block::ToolCall {
                    id: "c1".into(),
                    name: "bash".into(),
                    args_json: r#"{"command":"ls"}"#.into(),
                    tool,
                },
            ],
            usage: None,
        });

        let default_theme = crate::app::theme::TuiTheme::default();
        let injected = crate::app::theme::TuiTheme {
            tool_running_bg: Color::Rgb(1, 2, 3),
            scrollbar_track: Color::Rgb(10, 20, 30),
            scrollbar_thumb: Color::Rgb(40, 50, 60),
            syntax_theme: "base16-ocean.light".to_string(),
            ..Default::default()
        };

        // RGB 色 → crossterm SGR 序列（`38;2;r;g;b` 前景 / `48;2;…` 背景）。
        let ansi_fg = |c: Color| match c {
            Color::Rgb(r, g, b) => format!("38;2;{r};{g};{b}"),
            other => panic!("期望 Rgb, 得到 {other:?}"),
        };
        let ansi_bg = |c: Color| match c {
            Color::Rgb(r, g, b) => format!("48;2;{r};{g};{b}"),
            other => panic!("期望 Rgb, 得到 {other:?}"),
        };
        // 同一代码片段在给定主题下 "fn main" 行的 Rgb 前景色集合
        //（与渲染链同源：render_markdown_themed）。
        let code_md = "```rust\nfn main() { let x = 42; }\n```";
        let code_rgbs = |theme: &crate::app::theme::TuiTheme| -> Vec<Color> {
            let lines = crate::app::markdown::render_markdown_themed(code_md, theme);
            let line = lines
                .iter()
                .find(|l| {
                    let text: String = l.spans.iter().map(|sp| sp.content.as_ref()).collect();
                    text.contains("fn main")
                })
                .expect("应有 fn main 行");
            line.spans
                .iter()
                .filter_map(|sp| sp.style.fg)
                .filter(|c| matches!(c, Color::Rgb(..)))
                .collect()
        };

        // —— 默认帧：三注入面均为现值 ——
        // 注意：MD/HL 缓存键不含主题，两主题的期望色必须各自清缓存后计算。
        crate::app::markdown::clear_render_caches();
        let default_code = code_rgbs(&default_theme);
        crate::app::markdown::clear_render_caches();
        let injected_code = code_rgbs(&injected);
        crate::app::markdown::clear_render_caches();
        // 两主题高亮色必须有差异（否则本测试对高亮面无区分度）
        let injected_only: Vec<Color> = injected_code
            .iter()
            .copied()
            .filter(|c| !default_code.contains(c))
            .collect();
        let default_only: Vec<Color> = default_code
            .iter()
            .copied()
            .filter(|c| !injected_code.contains(c))
            .collect();
        assert!(
            !injected_only.is_empty() && !default_only.is_empty(),
            "两 syntect 主题的高亮色应有差异"
        );

        let mut app = App::new();
        app.state = s;
        app.scrollbar_visible = true;
        let backend = crate::app::virtual_terminal::VirtualBackend::new(90, 30);
        let ansi = backend.buffer();
        let mut terminal = ratatui::Terminal::new(backend).unwrap();

        app.draw(&mut terminal).unwrap();
        let frame1 = String::from_utf8_lossy(&ansi.take()).into_owned();
        assert!(
            frame1.contains(&ansi_bg(default_theme.tool_running_bg)),
            "默认帧应含运行灰工具卡面板 SGR"
        );
        assert!(
            frame1.contains(&ansi_fg(default_theme.scrollbar_track))
                || frame1.contains(&ansi_fg(default_theme.scrollbar_thumb)),
            "默认帧应含默认滚动条色 SGR"
        );
        for c in &default_code {
            assert!(
                frame1.contains(&ansi_fg(*c)),
                "默认帧应含默认高亮色 {}",
                ansi_fg(*c)
            );
        }

        // —— 经真实 event loop 切换（Theme + Shutdown 同批）——
        let (client, cdir) = test_commander();
        let commander = client.command_sender();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let (rptx, _rprx) = std::sync::mpsc::channel::<UiEvent>();
        tx.send(UiEvent::Theme(injected.clone())).unwrap();
        tx.send(UiEvent::Shutdown).unwrap();
        app.event_loop(&mut terminal, &rx, &commander, &rptx).unwrap();
        assert_eq!(app.theme, injected, "event loop 已应用新配色");

        // —— 切换后帧：三注入面全部按新值重发、旧值不再出现 ——
        let frame2 = String::from_utf8_lossy(&ansi.take()).into_owned();
        assert!(
            frame2.contains(&ansi_bg(injected.tool_running_bg)),
            "面板按注入值重发"
        );
        assert!(
            !frame2.contains(&ansi_bg(default_theme.tool_running_bg)),
            "默认面板色不应再出现（diff 重发新值）"
        );
        assert!(
            frame2.contains(&ansi_fg(injected.scrollbar_track))
                && frame2.contains(&ansi_fg(injected.scrollbar_thumb)),
            "滚动条 track/thumb 按注入值重发"
        );
        assert!(
            !frame2.contains(&ansi_fg(default_theme.scrollbar_track))
                && !frame2.contains(&ansi_fg(default_theme.scrollbar_thumb)),
            "默认滚动条色不应再出现"
        );
        for c in &injected_only {
            assert!(
                frame2.contains(&ansi_fg(*c)),
                "代码高亮按注入主题重发 {}",
                ansi_fg(*c)
            );
        }
        for c in &default_only {
            assert!(
                !frame2.contains(&ansi_fg(*c)),
                "旧主题高亮色不应残留 {}",
                ansi_fg(*c)
            );
        }
        let _ = std::fs::remove_dir_all(&cdir);
    }

    /// 等待状态只在四个确定点重读（design D3）：探活①/切会话③经
    /// `note_session_file`，工具结果②经 `tool_execution_end`，清账④经
    /// `refresh_wait`；全程同步调用，不引入新线程或通道。
    #[test]
    fn wait_refreshes_at_deterministic_points() {
        use crate::wait::{WaitMarker, WaitState, clear_wait, wait_file_path, write_wait};

        let dir = std::env::temp_dir().join(format!(
            "pi-shell-app-wait-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");

        let waiting = dir.join("a.jsonl");
        let plain = dir.join("b.jsonl");
        write_wait(
            &waiting,
            &WaitState::waiting(&WaitMarker::new("w1"), "test_wait", "c1"),
        )
        .expect("写等待文件");
        assert!(wait_file_path(&waiting).exists(), "前置：伴生文件就位");

        let mut app = App::new();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();

        // ① 探活：会话带等待 → wait 就位
        app.note_session_file(&serde_json::json!({
            "sessionFile": waiting.to_string_lossy()
        }));
        assert_eq!(
            app.wait.as_ref().map(|w| w.wait_id.as_str()),
            Some("w1"),
            "探活后恢复等待"
        );

        // ③ 切会话：新会话无等待 → 当前视图非等待（原文件不动，切回即恢复）
        app.note_session_file(&serde_json::json!({
            "sessionFile": plain.to_string_lossy()
        }));
        assert_eq!(app.wait, None, "切走即当前非等待");

        // ② 工具结果落盘后，pi 发 tool_execution_end → 此刻重读才看到
        write_wait(
            &plain,
            &WaitState::waiting(&WaitMarker::new("w2"), "t", "c2"),
        )
        .expect("写等待文件");
        assert_eq!(app.wait, None, "未重读前看不到新等待");
        app.after_session_event(
            &serde_json::json!({"type": "tool_execution_end", "toolCallId": "c2"}),
            &tx,
        );
        assert_eq!(
            app.wait.as_ref().map(|w| w.wait_id.as_str()),
            Some("w2"),
            "tool_execution_end 后重读"
        );

        // ④ 清账后重读（deliver 内部走同一点）→ wait 消失
        clear_wait(&plain).expect("清等待文件");
        app.refresh_wait();
        assert_eq!(app.wait, None, "清账后重读即非等待");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 等待置位的界面副作用（design D5）：关已开浮层与排队浮层、关补全菜单，
    /// 否则等待期间按键被浮层吞掉、闸门永远够不着。
    #[test]
    fn wait_set_closes_overlay_and_completion() {
        use crate::wait::{WaitMarker, WaitState, write_wait};

        let dir = std::env::temp_dir().join(format!(
            "pi-shell-app-waitfx-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let session = dir.join("s.jsonl");

        let mut app = App::new();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        app.note_session_file(&serde_json::json!({
            "sessionFile": session.to_string_lossy()
        }));
        assert!(app.wait.is_none(), "前置：未处于等待");

        // 开浮层（含排队一条）与补全菜单
        app.overlay = Some(Overlay::Hotkeys { cursor: 0 });
        app.pending_overlays
            .push_back(Overlay::Hotkeys { cursor: 1 });
        app.completion.open = true;

        write_wait(
            &session,
            &WaitState::waiting(&WaitMarker::new("w9"), "test_wait", "c9"),
        )
        .expect("写等待文件");
        app.after_session_event(
            &serde_json::json!({"type": "tool_execution_end", "toolCallId": "c9"}),
            &tx,
        );

        assert!(app.wait.is_some(), "等待已置位");
        assert!(app.overlay.is_none(), "已开浮层被关（否则吞键卡死）");
        assert!(
            app.pending_overlays.is_empty(),
            "排队浮层一并清除（否则等待期重新弹出）"
        );
        assert!(!app.completion.open, "补全菜单关闭");

        // 未置位时不受影响：无等待的会话重读不碰浮层
        app.overlay = Some(Overlay::Hotkeys { cursor: 0 });
        app.completion.open = true;
        app.note_session_file(&serde_json::json!({"sessionFile": ""}));
        assert!(app.overlay.is_some(), "非等待重读不关浮层");
        assert!(app.completion.open, "非等待重读不关补全");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 交付：校验失败不注入、成功后清账、连续交付只生效一次、标识不符拒绝。
    #[test]
    fn deliver_validates_clears_and_runs_once() {
        use crate::wait::{DeliverOutcome, WaitMarker, WaitState, read_wait, write_wait};

        let (client, dir, log) = selector_fake_pi("deliver");
        let commander = client.command_sender();
        let session = dir.join("s.jsonl");

        let mut app = App::new();
        app.note_session_file(&serde_json::json!({
            "sessionFile": session.to_string_lossy()
        }));

        // 1) 无等待 → 校验失败且不注入
        let before = std::fs::read_to_string(&log).unwrap_or_default();
        let err = app.deliver("w1", "正文", &commander).unwrap_err();
        assert!(err.contains("未处于等待"), "{err}");
        let after = std::fs::read_to_string(&log).unwrap_or_default();
        assert_eq!(before, after, "校验失败不得发出任何命令");

        // 2) 置位后交付成功
        write_wait(
            &session,
            &WaitState::waiting(&WaitMarker::new("w1"), "test_wait", "c1"),
        )
        .expect("写等待文件");
        app.refresh_wait();
        assert!(app.wait.is_some(), "前置：已处于等待");

        let outcome = app
            .deliver("w1", "票已处理", &commander)
            .expect("交付成功");
        // 假 pi 应答不带 disposition → 保守记 Handled（注入已成功）
        assert_eq!(outcome, DeliverOutcome::Handled);
        assert!(read_wait(&session).is_none(), "成功后文件清除");
        assert_eq!(app.wait, None, "交付后等待清除、输入解禁");

        let sent = read_log_until(&log, "[反馈 w1]", 2000).expect("应发出反馈 prompt");
        assert!(sent.contains("票已处理"), "正文原样保留: {sent}");
        assert!(
            sent.contains(r#""streamingBehavior":"followUp""#),
            "必须带 followUp 排队语义: {sent}"
        );

        // 3) 连续第二次 → 校验失败（只生效一次）
        let err = app.deliver("w1", "再来一次", &commander).unwrap_err();
        assert!(err.contains("未处于等待"), "{err}");

        // 4) 标识不符 → 拒绝且状态不变
        write_wait(
            &session,
            &WaitState::waiting(&WaitMarker::new("w2"), "t", "c2"),
        )
        .expect("写等待文件");
        let err = app.deliver("w1", "错的", &commander).unwrap_err();
        assert!(err.contains("标识不符"), "{err}");
        assert_eq!(
            read_wait(&session).map(|s| s.wait_id),
            Some("w2".to_string()),
            "拒绝后状态不变"
        );

        client.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 交付幂等恢复（design D4）：已注入→只清账；未注入→用存下的原文重注；
    /// transcript 读不到→保守重注（重注比丢反馈安全）。
    #[test]
    fn recover_pending_delivery_is_idempotent() {
        use crate::wait::{
            WaitMarker, WaitStatus, WaitState, feedback_message, read_wait, write_wait,
        };

        let (client, dir, log) = selector_fake_pi("recover");
        let commander = client.command_sender();
        let session = dir.join("s.jsonl");
        let message = feedback_message("w1", "已处理");

        /// 构造一个 `delivering` 状态（含注入原文）。
        fn delivering(msg: &str) -> WaitState {
            let mut st = WaitState::waiting(&WaitMarker::new("w1"), "test_wait", "c1");
            st.status = WaitStatus::Delivering;
            st.message = Some(msg.to_string());
            st
        }

        let mut app = App::new();
        app.note_session_file(&serde_json::json!({
            "sessionFile": session.to_string_lossy()
        }));

        // 分支 A：transcript 已含该消息 → 只清账，不重复注入
        write_wait(&session, &delivering(&message)).expect("写交付意向");
        std::fs::write(&session, format!("{{\"type\":\"user\",\"message\":\"{message}\"}}\n"))
            .expect("写 transcript");
        let out = app
            .recover_pending_delivery(&commander)
            .expect("恢复成功");
        assert_eq!(out, None, "已注入过 → 不重注");
        assert!(read_wait(&session).is_none(), "清账完成");
        let log_now = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(!log_now.contains(&message), "不得重复注入");
        assert_eq!(app.wait, None, "等待随之清除");

        // 分支 B：transcript 未含 → 用存下的原文重注
        write_wait(&session, &delivering(&message)).expect("写交付意向");
        std::fs::write(&session, "{\"type\":\"session\"}\n").expect("写 transcript");
        let out = app
            .recover_pending_delivery(&commander)
            .expect("恢复成功");
        assert!(out.is_some(), "未注入 → 重注");
        assert!(read_wait(&session).is_none(), "重注后清账");
        let sent = read_log_until(&log, &message, 2000).expect("应重注原文");
        assert!(
            sent.contains(r#""streamingBehavior":"followUp""#),
            "重注同样带 followUp: {sent}"
        );

        // 分支 C：transcript 读不到（会话文件不存在）→ 保守重注
        std::fs::remove_file(&session).expect("删会话文件");
        write_wait(&session, &delivering(&message)).expect("写交付意向");
        let out = app
            .recover_pending_delivery(&commander)
            .expect("恢复成功");
        assert!(out.is_some(), "读不到 transcript → 保守重注");
        assert!(read_wait(&session).is_none());

        // waiting 状态（交付尚未开始）→ 不动
        let waiting = WaitState::waiting(&WaitMarker::new("w9"), "t", "c9");
        write_wait(&session, &waiting).expect("写等待状态");
        let out = app
            .recover_pending_delivery(&commander)
            .expect("恢复成功");
        assert_eq!(out, None, "waiting 不是待补齐的交付");
        assert!(read_wait(&session).is_some(), "等待原样保留");

        client.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 等待闸门白名单（纯函数）：只放行滚动与退出/中止。
    #[test]
    fn wait_gate_whitelist_is_scroll_and_exit_only() {
        let allowed = [
            KeyIntent::Quit,
            KeyIntent::ExitIfEmpty,
            KeyIntent::Abort,
            KeyIntent::ScrollPage(1),
            KeyIntent::ScrollPage(-1),
            KeyIntent::ScrollHalfPage(1),
            KeyIntent::JumpPrompt(-1),
            KeyIntent::ScrollTop,
            KeyIntent::ScrollBottom,
        ];
        for intent in allowed {
            assert!(App::wait_gate_allows(intent, true), "{intent:?} 应放行");
        }
        // ctrl+d 非空输入 = 删字符（属编辑）→ 拦
        assert!(
            !App::wait_gate_allows(KeyIntent::ExitIfEmpty, false),
            "非空 ctrl+d 应拦截"
        );
        let blocked = [
            KeyIntent::Edit,
            KeyIntent::Submit,
            KeyIntent::SendFollowUp,
            KeyIntent::Newline,
            KeyIntent::ForcePath,
            KeyIntent::OpenModelSelect,
            KeyIntent::OpenThinkingSelect,
            KeyIntent::CycleModelNext,
            KeyIntent::CycleThinking,
            KeyIntent::ToggleThinking,
            KeyIntent::ToggleTools,
            KeyIntent::Dequeue,
            KeyIntent::ExternalEditor,
            KeyIntent::CopyMessage,
            KeyIntent::PasteClipboard,
            KeyIntent::Ignore, // 双击 Esc 开树/分支入口的必经意图
        ];
        for intent in blocked {
            assert!(!App::wait_gate_allows(intent, true), "{intent:?} 应拦截");
        }
    }

    /// 等待闸门（Q1=c 全禁）：编辑/提交/斜杠/浮层入口被拦并给黄条说明；
    /// 滚动与 ctrl+c、ctrl+d 退出照常；Esc（双击开树）被拦。
    #[test]
    fn wait_gate_blocks_input_but_allows_scroll_and_exit() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        use crate::wait::{WaitMarker, WaitState, write_wait};

        let (client, dir, log) = selector_fake_pi("waitgate");
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        let session = dir.join("s.jsonl");
        write_wait(
            &session,
            &WaitState::waiting(&WaitMarker::new("w1"), "test_wait", "c1"),
        )
        .expect("写等待文件");
        app.note_session_file(&serde_json::json!({
            "sessionFile": session.to_string_lossy()
        }));
        assert!(app.wait.is_some(), "前置：处于等待");

        let k = |code, mods| KeyEvent::new(code, mods);
        let prompt_sent = || {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            text.contains(r#""type":"prompt""#) || text.contains("set_model")
        };

        // 1) 编辑：字符键（`inject_text` 逐字符转的正是这种事件）→ 输入不变 + 黄条
        app.editor.replace("原有文本");
        app.handle_key(
            k(KeyCode::Char('a'), KeyModifiers::NONE),
            &commander,
            &tx,
        );
        assert_eq!(app.editor.text(), "原有文本", "编辑被拦、输入不清空");
        let notice = app.notice.clone().expect("应给等待说明");
        assert!(notice.0.contains("等待反馈中"), "{}", notice.0);
        assert_eq!(notice.1, Color::Yellow, "黄条说明");

        // 2) 提交与斜杠命令：均不发命令
        app.handle_key(k(KeyCode::Enter, KeyModifiers::NONE), &commander, &tx);
        app.editor.replace("/model");
        app.handle_key(k(KeyCode::Enter, KeyModifiers::NONE), &commander, &tx);
        // 3) 浮层入口 ctrl+l（OpenModelSelect）与双击 Esc（开树）
        app.handle_key(
            k(KeyCode::Char('l'), KeyModifiers::CONTROL),
            &commander,
            &tx,
        );
        app.handle_key(k(KeyCode::Esc, KeyModifiers::NONE), &commander, &tx);
        app.handle_key(k(KeyCode::Esc, KeyModifiers::NONE), &commander, &tx);
        assert!(app.overlay.is_none(), "浮层/会话树均不打开");
        assert!(!prompt_sent(), "无任何命令发出");
        let sent = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(!sent.contains("set_model"), "斜杠命令未发出: {sent}");

        // 4) 滚动放行（不产生拦截提示）
        app.notice = None;
        app.handle_key(k(KeyCode::PageUp, KeyModifiers::NONE), &commander, &tx);
        assert!(app.notice.is_none(), "滚动不被拦");
        app.notice = None;
        app.handle_key(
            k(KeyCode::Home, KeyModifiers::CONTROL),
            &commander,
            &tx,
        );
        assert!(app.notice.is_none(), "顶/底跳转不被拦");

        // 4b) 非空 ctrl+d = 删字符（属编辑）→ 拦，仅空输入的退出放行
        app.editor.replace("keepme");
        app.handle_key(
            k(KeyCode::Char('d'), KeyModifiers::CONTROL),
            &commander,
            &tx,
        );
        assert_eq!(app.editor.text(), "keepme", "非空 ctrl+d 不得删字符");

        // 5) ctrl+c 单击清空输入（退出通路可用）
        app.editor.replace("abc");
        app.handle_key(
            k(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &commander,
            &tx,
        );
        assert_eq!(app.editor.text(), "", "ctrl+c 单击照常清空");
        assert!(!app.should_quit, "单击不退出");

        // 6) 空输入 ctrl+d 退出
        app.handle_key(
            k(KeyCode::Char('d'), KeyModifiers::CONTROL),
            &commander,
            &tx,
        );
        assert!(app.should_quit, "空输入 ctrl+d 照常退出");
        assert!(!prompt_sent(), "全程未发命令");

        client.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 输入闸门合流（`add-host-session-api` D4）：等待与接管两个触发源的
    /// 放行/拦截集合逐项相等——同一串按键在两种状态下产生完全相同的可观测
    /// 结果，且均不发出任何命令。
    #[test]
    fn input_gate_identical_for_wait_and_lock() {
        use crate::wait::{WaitMarker, WaitState, write_wait};
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        /// 跑一串覆盖各意图的按键，逐步记录可观测结果。
        fn probe(
            app: &mut App,
            commander: &crate::rpc::CommandSender,
            tx: &std::sync::mpsc::Sender<UiEvent>,
        ) -> Vec<String> {
            let k = |code, mods| KeyEvent::new(code, mods);
            let mut out = Vec::new();
            let mut rec = |app: &App, tag: &str| {
                out.push(format!(
                    "{tag}: notice={} editor={:?} overlay={} quit={}",
                    app.notice.is_some(),
                    app.editor.text(),
                    app.overlay.is_some(),
                    app.should_quit
                ));
            };
            // 编辑 → 拦
            app.editor.replace("");
            app.handle_key(k(KeyCode::Char('a'), KeyModifiers::NONE), commander, tx);
            rec(app, "edit");
            // 提交 → 拦
            app.handle_key(k(KeyCode::Enter, KeyModifiers::NONE), commander, tx);
            rec(app, "submit");
            // 斜杠命令 → 拦
            app.editor.replace("/model");
            app.handle_key(k(KeyCode::Enter, KeyModifiers::NONE), commander, tx);
            rec(app, "slash");
            // 浮层入口 ctrl+l → 拦
            app.handle_key(
                k(KeyCode::Char('l'), KeyModifiers::CONTROL),
                commander,
                tx,
            );
            rec(app, "overlay");
            // 滚动 → 放行
            app.notice = None;
            app.handle_key(k(KeyCode::PageUp, KeyModifiers::NONE), commander, tx);
            rec(app, "scroll");
            // 非空 ctrl+d（删字符）→ 拦
            app.editor.replace("keep");
            app.handle_key(
                k(KeyCode::Char('d'), KeyModifiers::CONTROL),
                commander,
                tx,
            );
            rec(app, "ctrl+d-nonempty");
            // 空输入 ctrl+d（退出）→ 放行
            app.editor.replace("");
            app.handle_key(
                k(KeyCode::Char('d'), KeyModifiers::CONTROL),
                commander,
                tx,
            );
            rec(app, "ctrl+d-empty");
            out
        }

        let (client, dir, log) = selector_fake_pi("gate-equiv");
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let sent_bytes = || std::fs::read_to_string(&log).unwrap_or_default().len();

        // 触发源 A：等待
        let mut wait_app = App::new();
        let session = dir.join("s.jsonl");
        write_wait(
            &session,
            &WaitState::waiting(&WaitMarker::new("w1"), "test_wait", "c1"),
        )
        .expect("写等待文件");
        wait_app.note_session_file(&serde_json::json!({
            "sessionFile": session.to_string_lossy()
        }));
        assert!(wait_app.wait.is_some(), "前置：处于等待");
        let before_a = sent_bytes();
        let out_a = probe(&mut wait_app, &commander, &tx);
        let sent_a = sent_bytes() - before_a;

        // 触发源 B：接管（无等待）
        let mut lock_app = App::new();
        lock_app.set_input_locked(true);
        assert!(lock_app.input_locked(), "前置：已接管");
        assert!(lock_app.wait.is_none(), "前置：不在等待");
        let before_b = sent_bytes();
        let out_b = probe(&mut lock_app, &commander, &tx);
        let sent_b = sent_bytes() - before_b;

        assert_eq!(out_a, out_b, "两触发源逐项结果应相等");
        assert_eq!(sent_a, 0, "等待态不应发命令");
        assert_eq!(sent_b, 0, "接管态不应发命令");
        // 接管态的黄条文案与等待态区分
        let notice = lock_app.notice.clone().expect("接管拦截应给说明");
        assert!(notice.0.contains("由业务接管中"), "{}", notice.0);
        assert_eq!(notice.1, Color::Yellow, "黄条说明");

        // 解除后恢复：编辑与提交照常
        lock_app.set_input_locked(false);
        lock_app.editor.replace("hello");
        lock_app.handle_key(
            KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
            &commander,
            &tx,
        );
        assert!(lock_app.editor.text().contains('x'), "解除后可编辑");

        client.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 解除接管后完全恢复（`add-host-session-api`）：接管期间提交被拦且
    /// 不清空、零命令；解除后提交照常发出并清空输入框，与未接管时一致。
    #[test]
    fn unlock_restores_submit_and_clears_input() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let (client, dir, log) =
            recording_commander("unlock", r#"{"steering":[],"followUp":[]}"#);
        let commander = client.command_sender();
        let (tx, _rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut app = App::new();
        app.set_input_locked(true);

        // 接管期间：提交被拦，输入不清空，命令零发出
        app.editor.replace("blocked msg");
        app.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &commander,
            &tx,
        );
        assert_eq!(app.editor.text(), "blocked msg", "接管期间提交被拦且不清空");
        assert!(
            std::fs::read_to_string(&log).unwrap_or_default().is_empty(),
            "接管期间零命令"
        );

        // 解除：提交照常发出并清空输入框
        app.set_input_locked(false);
        app.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &commander,
            &tx,
        );
        let content = read_log_until(&log, "blocked msg", 2000).expect("解除后应发出 prompt");
        assert!(content.contains(r#""type":"prompt""#), "{content}");
        assert_eq!(app.editor.text(), "", "提交后输入框清空");

        client.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 稳定路径槽（design D2）：桥句柄晚到只换写穿目标，槽身份不变——
    /// 控制面（`HostApi` 持槽）因此**无需重建**，`register_session_handle`
    /// 不再反向补焊。
    #[test]
    fn path_slot_identity_survives_bridge_registration() {
        use std::sync::{Arc, RwLock};

        let mut app = App::new();
        app.note_session_file(&serde_json::json!({
            "sessionFile": "/d/2026-01-01T00-00-00-000Z_aaaa.jsonl"
        }));

        // 控制面在桥注册**之前**就取走槽（= build 期 HostApi 的取法）
        let slot = app.path_slot();
        let host = crate::app::host_api::HostApi::headless(
            {
                let (bin, args) = crate::test_util::drain();
                crate::rpc::RpcClient::spawn(bin.to_str().unwrap(), &args)
                    .expect("spawn 假 pi")
                    .command_sender()
            },
            slot.clone(),
        );
        assert_eq!(host.session_id().as_deref(), Some("aaaa"), "探活即可见");

        // 桥句柄晚到：只换写穿目标，槽的 Arc 身份不变
        let bridge: Arc<RwLock<Option<std::path::PathBuf>>> =
            Arc::new(RwLock::new(None));
        app.set_session_handle(bridge.clone());
        assert!(
            Arc::ptr_eq(&slot, &app.path_slot()),
            "槽身份必须稳定（否则控制面要重建）"
        );
        // 双写：桥句柄也拿到当前路径
        assert_eq!(
            bridge.read().unwrap().as_deref(),
            Some(std::path::Path::new("/d/2026-01-01T00-00-00-000Z_aaaa.jsonl")),
            "桥句柄应被写穿"
        );

        // 控制面**未重建**也读到切换后的新路径
        app.note_session_file(&serde_json::json!({
            "sessionFile": "/d/2026-01-01T00-00-00-000Z_bbbb.jsonl"
        }));
        assert_eq!(host.session_id().as_deref(), Some("bbbb"), "未重建也跟上");
        assert_eq!(
            bridge.read().unwrap().as_deref(),
            Some(std::path::Path::new("/d/2026-01-01T00-00-00-000Z_bbbb.jsonl")),
            "桥句柄同步"
        );
        assert!(Arc::ptr_eq(&slot, &app.path_slot()), "槽身份仍稳定");
    }
}

/// 探针测试（临时，change 2026-11-20-streaming-input-echo-latency 复核）：
/// 验证 D4 batch-draw 合并 —— 一批 `[Rpc×N, Key]` 只触发**一次** draw，
/// 回显帧与流式帧合并。这是「输入回显被大流式 batch 拖慢」的机制根因。
#[cfg(test)]
mod draw_batch_probe {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    use ratatui::backend::{Backend, ClearType, WindowSize};
    use ratatui::layout::{Position, Size};

    use crate::app::virtual_terminal::VirtualBackend;
    use crate::rpc::RpcClient;

    /// 包住 `VirtualBackend`，只数 `draw` 调用次数（其余委托）。
    struct CountingBackend {
        inner: VirtualBackend,
        draws: Rc<Cell<usize>>,
    }

    impl Backend for CountingBackend {
        type Error = std::io::Error;

        fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
        where
            I: Iterator<Item = (u16, u16, &'a ratatui::buffer::Cell)>,
        {
            self.draws.set(self.draws.get() + 1);
            self.inner.draw(content)
        }
        fn append_lines(&mut self, n: u16) -> Result<(), Self::Error> {
            self.inner.append_lines(n)
        }
        fn hide_cursor(&mut self) -> Result<(), Self::Error> {
            self.inner.hide_cursor()
        }
        fn show_cursor(&mut self) -> Result<(), Self::Error> {
            self.inner.show_cursor()
        }
        fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
            self.inner.get_cursor_position()
        }
        fn set_cursor_position<P: Into<Position>>(
            &mut self,
            position: P,
        ) -> Result<(), Self::Error> {
            self.inner.set_cursor_position(position)
        }
        fn clear(&mut self) -> Result<(), Self::Error> {
            self.inner.clear()
        }
        fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
            self.inner.clear_region(clear_type)
        }
        fn size(&self) -> Result<Size, Self::Error> {
            self.inner.size()
        }
        fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
            self.inner.window_size()
        }
        fn flush(&mut self) -> Result<(), Self::Error> {
            self.inner.flush()
        }
    }

    /// 只应答不动作的假 pi（同 commands.rs 范式；此处事件不碰 commander）。
    ///
    /// 输入: dir — 行为目录
    /// 输出: (可执行路径, 启动参数 `--behavior-file <json>`)
    fn stub_pi(dir: &std::path::Path) -> (std::path::PathBuf, Vec<String>) {
        let args = crate::test_util::behavior_args(dir, serde_json::json!({"mode": "echo"}));
        (crate::test_util::fake_pi(), args)
    }

    /// H5 修复验证：一批 `[Rpc×N, Key]` 中输入类事件应**独立 draw**、流式 Rpc
    /// 组内仍合并 —— 共 3 次 draw（首帧 + 输入回显 + 流式合并），而非修复前的
    /// 2 次（整批合并）或逐事件的 N+2 次。证明输入回显不再被大流式 batch 拖慢。
    #[test]
    fn input_echo_draws_independently_of_stream_batch() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("draw-batch-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (stub, stub_args) = stub_pi(&dir);
        let client = RpcClient::spawn(stub.to_str().unwrap(), &stub_args).unwrap();
        let commander = client.command_sender();

        let mut app = App::new();
        let draws = Rc::new(Cell::new(0usize));
        let backend = CountingBackend {
            inner: VirtualBackend::new(80, 24),
            draws: draws.clone(),
        };
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
        let (report_tx, _report_rx) = std::sync::mpsc::channel::<UiEvent>();

        // 灌一批：N 个流式 Rpc + 1 个输入 Key + Shutdown（让 event_loop 退出）。
        // 事件先全部入队，event_loop 的 recv_timeout + try_recv drain 会把它们
        // 收成**同一批**，整批处理后只 draw 一次 —— 精确复现 D4 batch 合并。
        const N: usize = 30;
        for _ in 0..N {
            tx.send(UiEvent::Rpc(serde_json::json!({ "type": "turn_start" })))
                .unwrap();
        }
        tx.send(UiEvent::Key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char('汉'),
            crossterm::event::KeyModifiers::NONE,
        )))
        .unwrap();
        tx.send(UiEvent::Shutdown).unwrap();

        app.event_loop(&mut terminal, &rx, &commander, &report_tx)
            .unwrap();

        // 首帧 1 + 输入回显 1 + 流式合并 1 = 3；修复前（整批合并）= 2，
        // 逐事件 = N + 2。3 证输入独立 draw + 流式仍合并（修复生效）。
        assert_eq!(
            draws.get(),
            3,
            "输入应独立 draw（不与流式合并），实际 draw {} 次",
            draws.get()
        );

        client.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
