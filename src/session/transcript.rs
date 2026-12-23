//! Structured, terminal-independent conversation transcript and run state.

use serde_json::Value;

use crate::session::blocks::Block;

/// Agent run phase.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Streaming,
}

/// Token usage/cost snapshot carried on message_update / message_end.
#[derive(Debug, Clone, Default, PartialEq)]
/// 一次请求的 token 用量与费用快照（来自 wire 的 usage 对象）。
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub total_tokens: u64,
    /// 各项费用（美元），来自 `cost.*`；缺失时为 0。
    pub cost_input: f64,
    pub cost_output: f64,
    pub cost_cache_read: f64,
    pub cost_cache_write: f64,
    /// 总费用（美元），来自 `cost.total`；缺失时为 0。
    pub cost_total: f64,
}

impl Usage {
    /// 从 wire 的 usage JSON 解析用量与费用。
    ///
    /// 输入: v — usage 对象（可能缺 cost.*）；非对象返回 None
    /// 输出: Some(Usage)，token 计数缺失为 0，费用缺失为 0（不报错）
    pub fn from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let cost = obj.get("cost");
        let cost_f64 = |key: &str| -> f64 {
            cost.and_then(|c| c.get(key))
                .and_then(|x| x.as_f64())
                .unwrap_or(0.0)
        };
        Some(Usage {
            input: obj.get("input").and_then(|x| x.as_u64()).unwrap_or(0),
            output: obj.get("output").and_then(|x| x.as_u64()).unwrap_or(0),
            cache_read: obj.get("cacheRead").and_then(|x| x.as_u64()).unwrap_or(0),
            cache_write: obj.get("cacheWrite").and_then(|x| x.as_u64()).unwrap_or(0),
            total_tokens: obj.get("totalTokens").and_then(|x| x.as_u64()).unwrap_or(0),
            cost_input: cost_f64("input"),
            cost_output: cost_f64("output"),
            cost_cache_read: cost_f64("cacheRead"),
            cost_cache_write: cost_f64("cacheWrite"),
            cost_total: cost_f64("total"),
        })
    }
}

/// 上下文用量（对应 pi `contextUsage`）。
#[derive(Debug, Clone, PartialEq)]
pub struct ContextUsage {
    /// 上下文窗口 token 上限（pi `contextWindow`）。
    pub window: u64,
    /// 当前占用百分比（pi `percent`）；`None` = 压缩后尚无新响应（pi `null`）。
    pub percent: Option<f64>,
}

/// `get_session_stats` 的累计用量与上下文用量快照。
///
/// 数值语义全部由 pi 侧计算（全会话累计 totals + 压缩失效判定后的上下文估算），
/// 客户端只存与展示。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatsSnapshot {
    /// 全会话累计输入 token。
    pub input: u64,
    /// 全会话累计输出 token。
    pub output: u64,
    /// 全会话累计缓存读 token。
    pub cache_read: u64,
    /// 全会话累计缓存写 token。
    pub cache_write: u64,
    /// 全会话累计总 token（pi `tokens.total`）。
    pub total_tokens: u64,
    /// 全会话累计费用（美元，pi `cost`）；缺失为 0。
    pub cost_total: f64,
    /// 上下文用量；`None` = 响应无 `contextUsage`（模型无上下文窗口）。
    pub context: Option<ContextUsage>,
}

/// One ordered transcript entry.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    User { text: String },
    Assistant {
        /// Monotonic turn index (0-based).
        turn: usize,
        blocks: Vec<Block>,
        usage: Option<Usage>,
    },
    /// Non-message notices (compaction, auto-retry, queue changes, ...).
    Notice { kind: String, text: String },
    /// 用户 bash 执行（`!cmd`；含流式输出的最终结果）。
    Bash {
        command: String,
        output: String,
        exit_code: Option<i64>,
        cancelled: bool,
        truncated: bool,
        full_output_path: Option<String>,
        /// `!!` 发出：结果不进模型上下文。
        excluded: bool,
    },
}

impl Entry {
    pub fn as_assistant_mut(&mut self) -> Option<&mut Vec<Block>> {
        match self {
            Entry::Assistant { blocks, .. } => Some(blocks),
            _ => None,
        }
    }
}

/// 会话权威状态：由 RPC 事件流归约得到，与终端无关。
#[derive(Debug, Clone, Default)]
pub struct SessionState {
    pub phase: Phase,
    pub thinking_level: Option<String>,
    pub session_name: Option<String>,
    /// 当前模型标识（来自 get_state 响应的 model.name/id）。
    pub model: Option<String>,
    pub steering_queue: Vec<String>,
    pub follow_up_queue: Vec<String>,
    /// 探活得知的 pi 侧待处理消息计数（内容队列未达时供队列条计数呈现）。
    pub pending_count: u64,
    pub usage: Option<Usage>,
    /// `get_session_stats` 快照（累计 totals + 上下文用量）；
    /// `None` = 尚未到达或会话已重建清空（此时状态行整段隐藏）。
    pub stats: Option<StatsSnapshot>,
    /// 自动压缩开关（`get_state.autoCompactionEnabled`；`None` = 未知）。
    pub auto_compaction: Option<bool>,
    pub transcript: Vec<Entry>,
    /// 手动压缩进行中（供上层拦截输入提交）。
    pub compacting: bool,
    /// 用户 bash 执行中（单命令门控；UI 侧 Esc 中止与提交警告读它）。
    pub bash_running: bool,
    /// 运行中的 bash 命令文本与已累积输出（结果到达后落为条目并清空）。
    pub bash_command: String,
    pub bash_output: String,
    /// 运行中命令是否 `!!`（不进上下文；live 渲染标记用）。
    pub bash_excluded: bool,

    /// Current turn counter (incremented on turn_start; 0 before first turn).
    current_turn: usize,
    /// In-flight assistant blocks for the streaming assistant message.
    inflight: Vec<Block>,
    /// Tool executions seen before their toolCall block arrives, keyed by id.
    pending_tools: std::collections::HashMap<String, crate::session::blocks::ToolExecution>,
    /// in-flight assistant 是否已并入当前轮追加的条目。
    inflight_appended: bool,
    /// 本 epoch（load/turn_start/assistant message_start 之后）是否已有
    /// assistant 条目落盘——turn_end 归属判定用（fix-host-restore-entry
    /// D4：false 时 turn_end 不得改写末条，只能等价回填或追加补回）。
    msg_flushed: bool,

    /// 布局失效检测（design D7）：变异事件计数——`handle()` 出口统一递增，
    /// 与 `dirty_from` 构成 draw 对账安全网（只 bump 不标 = 漏标，降级
    /// 全量重建而非 stale 渲染）。
    rev: u64,
    /// 被触最小条目下标：`usize::MAX` = 无脏；尾部/易失变异记
    /// `transcript.len()`（重排范围为空，仅保证对账非空）。
    dirty_from: usize,
}

impl SessionState {
    /// 创建空闲态会话状态。
    ///
    /// 输入: 无
    /// 输出: 全字段默认值的 SessionState
    pub fn new() -> Self {
        Self::default()
    }

    /// 从 `get_messages` 响应快照整体重建 transcript（切换/fork/new 后调用）。
    ///
    /// 输入: data — get_messages 的 data 对象 {messages: [...]}；缺失按空数组处理
    /// 输出: 无返回值；transcript 被整体替换，phase=Idle、inflight/队列/
    ///       待处理计数/compact/usage 清空；system 与无法解析的消息跳过，不 panic
    /// 标记用户 bash 开始（App 发送 `bash` RPC 时调用）。
    ///
    /// 输入: command — 命令文本；excluded — 是否 `!!`（不进上下文）
    /// 输出: 无返回值；副作用为置运行态并清空输出缓冲
    pub fn start_bash(&mut self, command: &str, excluded: bool) {
        self.mark_tail(); // bash 易失尾（design D7）
        self.bash_running = true;
        self.bash_command = command.to_string();
        self.bash_excluded = excluded;
        self.bash_output.clear();
    }

    /// bash 结果到达：落为 transcript 条目并复位运行态。
    ///
    /// 输入: result — BashResult（output/exitCode/cancelled/truncated/
    ///       fullOutputPath；字段缺失按默认）
    /// 输出: 无返回值；副作用为追加 Entry::Bash、清空运行缓冲
    pub fn finish_bash(&mut self, result: &Value) {
        if !self.bash_running {
            return; // 迟到结果（传输失败已复位）：忽略，避免空命令条目
        }
        self.mark_tail(); // push 前取 len = 新条目下标 + 清易失尾（design D7）
        let output = result
            .get("output")
            .and_then(|o| o.as_str())
            .unwrap_or("")
            .to_string();
        // 结果输出兜底：分片事件缺失时用响应里的完整输出
        let output = if output.is_empty() && !self.bash_output.is_empty() {
            std::mem::take(&mut self.bash_output)
        } else {
            output
        };
        self.transcript.push(Entry::Bash {
            command: std::mem::take(&mut self.bash_command),
            output,
            exit_code: result.get("exitCode").and_then(|c| c.as_i64()),
            cancelled: result.get("cancelled").and_then(|c| c.as_bool()).unwrap_or(false),
            truncated: result.get("truncated").and_then(|t| t.as_bool()).unwrap_or(false),
            full_output_path: result
                .get("fullOutputPath")
                .and_then(|p| p.as_str())
                .map(String::from),
            excluded: self.bash_excluded,
        });
        self.bash_running = false;
        self.bash_output.clear();
        self.bash_excluded = false;
    }

    /// 传输级失败时复位运行态（bash 未拿到结果；单命令门控下由调用方
    /// 判定 SendFailed 归属）。
    ///
    /// 输入: 无
    /// 输出: 无返回值；副作用为清运行态（缓冲丢弃）
    pub fn abort_bash_state(&mut self) {
        self.mark_tail(); // bash 易失尾复位（design D7）
        self.bash_running = false;
        self.bash_output.clear();
        self.bash_command.clear();
        self.bash_excluded = false;
    }

    pub fn load_messages(&mut self, data: &Value) {
        // 整体替换 → 从 0 全量失效（design D7）。
        self.mark_dirty(0);
        let empty = Vec::new();
        let msgs = data
            .get("messages")
            .and_then(|m| m.as_array())
            .unwrap_or(&empty);

        let mut new_transcript: Vec<Entry> = Vec::new();
        let mut turn = 0usize;
        for msg in msgs {
            match msg.get("role").and_then(|r| r.as_str()) {
                Some("user") => {
                    if let Some(text) = extract_user_text(msg) {
                        new_transcript.push(Entry::User { text });
                    }
                }
                Some("assistant") => {
                    let content = msg
                        .get("content")
                        .and_then(|c| c.as_array())
                        .map(|c| c.as_slice())
                        .unwrap_or(&[]);
                    let blocks = Self::blocks_from_content(content);
                    let error = msg
                        .get("errorMessage")
                        .and_then(|e| e.as_str())
                        .filter(|e| !e.is_empty());
                    if !blocks.is_empty() {
                        turn += 1;
                        new_transcript.push(Entry::Assistant {
                            turn,
                            blocks,
                            usage: None,
                        });
                    } else if let Some(err) = error {
                        // 空 content 但带错误（与事件路径一致：只出 error 通知）
                        new_transcript.push(Entry::Notice {
                            kind: "error".to_string(),
                            text: err.to_string(),
                        });
                        continue;
                    } else {
                        continue; // 无可显示内容的空消息跳过
                    }
                    if let Some(err) = error {
                        new_transcript.push(Entry::Notice {
                            kind: "error".to_string(),
                            text: err.to_string(),
                        });
                    }
                }
                Some("toolResult") => {
                    Self::merge_tool_result_message(&mut new_transcript, msg);
                }
                Some("bashExecution") => {
                    // 用户 bash 历史（缺字段按默认，不 panic）
                    new_transcript.push(Entry::Bash {
                        command: msg
                            .get("command")
                            .and_then(|c| c.as_str())
                            .unwrap_or("")
                            .to_string(),
                        output: msg
                            .get("output")
                            .and_then(|o| o.as_str())
                            .unwrap_or("")
                            .to_string(),
                        exit_code: msg.get("exitCode").and_then(|c| c.as_i64()),
                        cancelled: msg.get("cancelled").and_then(|c| c.as_bool()).unwrap_or(false),
                        truncated: msg.get("truncated").and_then(|t| t.as_bool()).unwrap_or(false),
                        full_output_path: msg
                            .get("fullOutputPath")
                            .and_then(|p| p.as_str())
                            .map(String::from),
                        excluded: msg
                            .get("excludeFromContext")
                            .and_then(|e| e.as_bool())
                            .unwrap_or(false),
                    });
                }
                _ => {} // system 及其它类型跳过
            }
        }

        self.transcript = new_transcript;
        self.phase = Phase::Idle;
        // 运行中的 bash 随重建一并复位（快照即真源）
        self.bash_running = false;
        self.bash_output.clear();
        self.bash_command.clear();
        self.bash_excluded = false;
        self.inflight.clear();
        self.inflight_appended = false;
        self.msg_flushed = false;
        self.pending_tools.clear();
        self.steering_queue.clear();
        self.follow_up_queue.clear();
        self.pending_count = 0;
        self.compacting = false;
        self.usage = None;
        // 累计快照属旧会话：整段隐藏直至新会话 stats 到达（design D3）。
        self.stats = None;
        self.current_turn = turn;
    }

    /// 把一条 toolResult 消息并入最近的含同 id ToolCall 的 assistant 条目。
    ///
    /// 输入: transcript — 目标条目列表（就地修改）；msg — toolResult 消息
    /// 输出: 无返回值；找不到对应 ToolCall 时跳过
    fn merge_tool_result_message(transcript: &mut [Entry], msg: &Value) {
        let Some(id) = msg.get("toolCallId").and_then(|i| i.as_str()) else {
            return;
        };
        let mut result_obj = serde_json::Map::new();
        for key in ["content", "structuredContent", "details"] {
            if let Some(v) = msg.get(key) {
                result_obj.insert(key.to_string(), v.clone());
            }
        }
        let exec = crate::session::blocks::ToolExecution {
            status: crate::session::blocks::ToolStatus::Ended,
            is_error: msg.get("isError").and_then(|b| b.as_bool()).unwrap_or(false),
            result: Some(Value::Object(result_obj)),
            duration_ms: msg.get("durationMs").and_then(|d| d.as_u64()),
            partial: None,
            started_at: None,
        };
        for entry in transcript.iter_mut().rev() {
            if let Entry::Assistant { blocks, .. } = entry {
                for b in blocks.iter_mut() {
                    if let Block::ToolCall {
                        id: bid, tool, ..
                    } = b
                        && bid == id
                    {
                        *tool = merge_tool(&exec, std::mem::take(tool));
                        return;
                    }
                }
            }
        }
    }

    /// 把 `get_state` 响应（RpcSessionState）应用到状态。
    ///
    /// 输入: v — get_state 的 data 对象（model/thinkingLevel/sessionName/
    ///       isStreaming/isCompacting/pendingMessageCount 等）
    /// 输出: 无返回值；设置 model/thinking_level/session_name，并应用
    ///       流式相位、压缩标志、待处理计数与自动压缩开关；字段缺失或
    ///       类型不符时保留既有值
    pub fn apply_get_state(&mut self, v: &Value) {
        if let Some(model) = v.get("model") {
            // Model 形状: { id, name, ... }；优先 name，退回 id。
            let name = model
                .get("name")
                .or_else(|| model.get("id"))
                .and_then(|x| x.as_str())
                .map(String::from);
            if name.is_some() {
                self.model = name;
            }
        }
        if let Some(level) = v.get("thinkingLevel").and_then(|x| x.as_str()) {
            self.thinking_level = Some(level.to_string());
        }
        if let Some(name) = v.get("sessionName").and_then(|x| x.as_str()) {
            self.session_name = Some(name.to_string());
        }
        // pi 侧运行态：探活即真相（wire 有序，事件与响应不乱序）。
        if let Some(b) = v.get("isStreaming").and_then(|x| x.as_bool()) {
            self.phase = if b { Phase::Streaming } else { Phase::Idle };
        }
        if let Some(b) = v.get("isCompacting").and_then(|x| x.as_bool()) {
            self.compacting = b;
        }
        if let Some(n) = v.get("pendingMessageCount").and_then(|x| x.as_u64()) {
            self.pending_count = n;
        }
        if let Some(b) = v.get("autoCompactionEnabled").and_then(|x| x.as_bool()) {
            self.auto_compaction = Some(b);
        }
    }

    /// 把 `get_session_stats` 响应归约为累计用量与上下文用量快照。
    ///
    /// 输入: v — get_session_stats 的 data 对象（tokens/cost/contextUsage）；
    ///       非对象或四个来源字段（tokens/cost/contextUsage）全缺时视为无
    ///       有效载荷
    /// 输出: 无返回值；有效时 `stats` 被整体替换（缺 tokens/cost 字段按 0，
    ///       `contextUsage` 缺失 → `context=None`，其 `percent` 为 null →
    ///       `percent=None`）；无效载荷保留既有快照（不清空、不报错）
    pub fn apply_session_stats(&mut self, v: &Value) {
        let Some(obj) = v.as_object() else {
            return;
        };
        let tokens_obj = obj.get("tokens").and_then(|t| t.as_object());
        let cost = obj.get("cost");
        let context_usage = obj.get("contextUsage");
        if tokens_obj.is_none() && cost.is_none() && context_usage.is_none() {
            return; // 空对象/无关载荷：保留旧快照（不显示误导值）
        }
        let tok = |key: &str| -> u64 {
            tokens_obj
                .and_then(|t| t.get(key))
                .and_then(|x| x.as_u64())
                .unwrap_or(0)
        };
        let context = context_usage.and_then(|c| {
            let window = c.get("contextWindow").and_then(|w| w.as_u64())?;
            Some(ContextUsage {
                window,
                // 显式 null → None（压缩后未知）；字段缺失同样按未知。
                percent: c.get("percent").and_then(|p| p.as_f64()),
            })
        });
        self.stats = Some(StatsSnapshot {
            input: tok("input"),
            output: tok("output"),
            cache_read: tok("cacheRead"),
            cache_write: tok("cacheWrite"),
            total_tokens: tok("total"),
            cost_total: cost.and_then(|c| c.as_f64()).unwrap_or(0.0),
            context,
        });
    }

    /// 有序 transcript 条目（只读）。
    pub fn entries(&self) -> &[Entry] {
        &self.transcript
    }

    /// 读取并复位条目级脏标记（design D7 变更检测入口）。
    ///
    /// 输入: 无（&mut self 以复位 `dirty_from`）
    /// 输出: `(rev, dirty_from)`——rev 为累计变异事件计数（不清零，缓存侧
    ///       存 `last_rev` 对账）；dirty_from 为自上次读取以来被触最小条目
    ///       下标（`usize::MAX` = 无脏；派生默认 0 = 冷启动全量失效），
    ///       读取即复位为 `usize::MAX`；错误情形：无
    pub fn take_dirty(&mut self) -> (u64, usize) {
        let dirty = std::mem::replace(&mut self.dirty_from, usize::MAX);
        (self.rev, dirty)
    }

    /// 记条目级脏：idx 及其后条目需重排版（design D7 精确埋点）。
    ///
    /// 输入: idx — 被触条目下标（与现值取 min，多点变异保最小下标）
    /// 输出: 无返回值；副作用为 `dirty_from = min(dirty_from, idx)`
    fn mark_dirty(&mut self, idx: usize) {
        self.dirty_from = self.dirty_from.min(idx);
    }

    /// 记尾部脏：只涉易失尾（inflight/bash）或无条目变更的良性事件——
    /// 重排范围为空，仅保证对账非空、避免误判漏标（design D7）。
    ///
    /// 输入: 无（读 `transcript.len()`）
    /// 输出: 无返回值；副作用为 `dirty_from = min(dirty_from, len)`
    fn mark_tail(&mut self) {
        let len = self.transcript.len();
        self.mark_dirty(len);
    }

    /// 测试专用：模拟“漏标”——只 bump rev 不落任何脏标记（design D7
    /// 安全网用例：draw 对账应降级全量重建而非渲染 stale 内容）。
    ///
    /// 输入: 无
    /// 输出: 无返回值；副作用为 `rev += 1`，`dirty_from` 不变
    #[cfg(test)]
    pub(crate) fn simulate_missed_mark(&mut self) {
        self.rev += 1;
    }

    /// 测试专用：给指定条目落脏标记（模拟“该条目被触”的变异点，供
    /// 直改 transcript 的增量重排/重编号用例定向失效）。
    ///
    /// 输入: idx — 被触条目下标
    /// 输出: 无返回值；副作用为 `mark_dirty(idx)`（不 bump rev）
    #[cfg(test)]
    pub(crate) fn mark_entry_dirty(&mut self, idx: usize) {
        self.mark_dirty(idx);
    }

    /// 追加一条通知条目并落尾部脏标记（design D7；App 层展示类通知的唯一
    /// 入口——不暴露 transcript 直改，保证标记不漏）。
    ///
    /// 输入: kind — 通知类别（error/retry/compaction/changelog 等）；
    ///       text — 通知正文
    /// 输出: 无返回值；副作用为尾部 push 一条 Entry::Notice + 尾部脏标记
    ///       （push 前取 len = 新条目下标；连续调用 min 保首个下标）
    pub fn push_notice(&mut self, kind: &str, text: String) {
        self.mark_tail();
        self.transcript.push(Entry::Notice {
            kind: kind.to_string(),
            text,
        });
    }

    /// Blocks for the assistant message currently streaming but not yet
    /// finalized by `message_end`. Empty when nothing is in flight. Reading is
    /// non-mutating.
    pub fn in_flight(&self) -> &[Block] {
        &self.inflight
    }

    /// Whether an assistant message is currently accumulating.
    pub fn is_in_flight(&self) -> bool {
        !self.inflight.is_empty()
    }

    /// 是否存在运行中的工具调用（design D3：驱动计时刷新的条件重绘）。
    ///
    /// 输入: self — 会话状态
    /// 输出: true = in_flight 块或已落盘 transcript 条目中有 Running 工具
    pub fn has_running_tool(&self) -> bool {
        let is_running = |blocks: &[Block]| {
            blocks.iter().any(|b| {
                matches!(
                    b,
                    Block::ToolCall { tool, .. }
                        if matches!(tool.status, crate::session::blocks::ToolStatus::Running)
                )
            })
        };
        if is_running(&self.inflight) {
            return true;
        }
        self.transcript.iter().any(|e| match e {
            Entry::Assistant { blocks, .. } => is_running(blocks),
            _ => false,
        })
    }

    /// Apply one top-level wire event (weakly typed JSON). Unknown event types
    /// are safely ignored.
    pub fn handle(&mut self, event: &Value) {
        let Some(kind) = event.get("type").and_then(|t| t.as_str()) else {
            return;
        };
        match kind {
            "agent_start" => {
                self.phase = Phase::Streaming;
                self.mark_tail();
            }
            "agent_settled" => {
                self.flush_inflight();
                self.phase = Phase::Idle;
            }
            "turn_start" => {
                self.phase = Phase::Streaming;
                self.current_turn += 1;
                self.msg_flushed = false;
                self.mark_tail();
            }
            "turn_end" => {
                // 良性兜底（design D7 选项 A）：无 message/toolResults 也落
                // 尾部脏；精确标记由 correct_existing/apply_tool 命中时取更小值。
                self.mark_tail();
                // turn_end repeats the assistant message already finalized by its
                // message_end, so it must not append a duplicate entry. Use it
                // only to backfill authoritative content/tool results onto the
                // existing transcript entry for the same toolCall ids.
                if let Some(message) = event.get("message")
                    && message.get("role").and_then(|r| r.as_str()) == Some("assistant") {
                        self.correct_existing_from_message(message);
                    }
                if let Some(results) = event.get("toolResults").and_then(|v| v.as_array()) {
                    for tr in results {
                        self.apply_tool_result_message(tr);
                    }
                }
            }
            "message_start" => self.on_message_start(event.get("message")),
            "message_update" => self.on_message_update(event),
            "message_end" => self.on_message_end(event.get("message")),
            "tool_execution_start" => self.on_tool_start(event),
            "tool_execution_update" => self.on_tool_update(event),
            "tool_execution_end" => self.on_tool_end(event),
            "queue_update" => {
                if let Some(q) = event.get("steering").and_then(|v| v.as_array()) {
                    self.steering_queue =
                        q.iter().filter_map(|x| x.as_str().map(String::from)).collect();
                }
                if let Some(q) = event.get("followUp").and_then(|v| v.as_array()) {
                    self.follow_up_queue =
                        q.iter().filter_map(|x| x.as_str().map(String::from)).collect();
                }
                // 内容即真相（fix-host-restore-entry D3）：计数随内容走，
                // 内容空则归零——计数行只在“探活后内容未达”窗口出现。
                self.pending_count =
                    (self.steering_queue.len() + self.follow_up_queue.len()) as u64;
                self.mark_tail(); // 队列只进状态行，不入聊天区（design D7 良性）
            }
            "thinking_level_changed" => {
                if let Some(l) = event.get("level").and_then(|v| v.as_str()) {
                    self.thinking_level = Some(l.to_string());
                }
                self.mark_tail();
            }
            "session_info_changed" => {
                self.session_name = event
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                self.mark_tail();
            }
            // 自动重试：归约为对话流通知（不影响 phase/消息归约）。
            "auto_retry_start" => {
                self.mark_tail(); // push 前取 len = 新条目下标（design D7）
                let attempt = event.get("attempt").and_then(|x| x.as_u64()).unwrap_or(0);
                let max = event.get("maxAttempts").and_then(|x| x.as_u64()).unwrap_or(0);
                let err = event
                    .get("errorMessage")
                    .and_then(|x| x.as_str())
                    .unwrap_or("?");
                self.transcript.push(Entry::Notice {
                    kind: "retry".to_string(),
                    text: format!("重试 {attempt}/{max}: {}", summarize(err)),
                });
            }
            "auto_retry_end" => {
                self.mark_tail(); // push 前取 len = 新条目下标（design D7）
                let success = event.get("success").and_then(|x| x.as_bool()).unwrap_or(false);
                let text = if success {
                    "重试成功".to_string()
                } else {
                    let final_err = event
                        .get("finalError")
                        .and_then(|x| x.as_str())
                        .unwrap_or("未知错误");
                    format!("重试失败: {}", summarize(final_err))
                };
                self.transcript.push(Entry::Notice {
                    kind: "retry".to_string(),
                    text,
                });
            }
            // 手动压缩：置标志 + 通知（上层据此拦截输入提交）。
            "compaction_start" => {
                self.mark_tail(); // push 前取 len = 新条目下标（design D7）
                self.compacting = true;
                self.transcript.push(Entry::Notice {
                    kind: "compaction".to_string(),
                    text: "压缩进行中…".to_string(),
                });
            }
            "compaction_end" => {
                self.mark_tail(); // push 前取 len = 新条目下标（design D7）
                self.compacting = false;
                let aborted = event
                    .get("aborted")
                    .and_then(|x| x.as_bool())
                    .unwrap_or(false);
                let err = event.get("errorMessage").and_then(|x| x.as_str());
                let result = event.get("result");
                let (kind, text) = if let Some(e) = err.filter(|e| !e.is_empty()) {
                    ("error", format!("压缩失败: {}", summarize(e)))
                } else if aborted {
                    ("compaction", "压缩已中止".to_string())
                } else {
                    let before = result
                        .and_then(|r| r.get("tokensBefore"))
                        .and_then(|x| x.as_u64());
                    let after = result
                        .and_then(|r| r.get("estimatedTokensAfter"))
                        .and_then(|x| x.as_u64());
                    (
                        "compaction",
                        match (before, after) {
                            (Some(b), Some(a)) => format!("压缩完成: {b} → {a} tokens"),
                            (Some(b), None) => format!("压缩完成: {b} tokens 起始"),
                            _ => "压缩完成".to_string(),
                        },
                    )
                };
                self.transcript.push(Entry::Notice {
                    kind: kind.to_string(),
                    text,
                });
            }
            // 用户 bash 输出分片：追加到运行缓冲（单命令门控，忽略事件 id）
            "bash_execution_update" => {
                self.mark_tail(); // bash 易失尾输出（design D7）
                if let Some(delta) = event.get("delta").and_then(|d| d.as_str()) {
                    self.bash_output.push_str(delta);
                }
            }
            // Captured but not modeled in depth this phase: 良性/忽略事件同样
            // 落尾部脏（design D7 选项 A：对账非空、重排范围为空）。
            "summarization_retry_scheduled"
            | "summarization_retry_attempt_start" | "summarization_retry_finished"
            | "entry_appended" | "agent_end" => self.mark_tail(),
            _ => self.mark_tail(),
        }
        // 安全网（design D7）：任何入站事件必 bump rev；已知路径均落脏标记
        // （精确或尾部），只 bump 不标 = 漏标 → draw 对账降级全量重建。
        // 无 type 的畸形事件在解析处早退，不构成事件、不 bump。
        self.rev += 1;
    }

    fn on_message_start(&mut self, message: Option<&Value>) {
        // 尾部脏先落（design D7）：覆盖 user push（push 前取 len）与
        // assistant inflight 重置；无 message 早退同样有标记。
        self.mark_tail();
        let Some(message) = message else { return };
        match message.get("role").and_then(|r| r.as_str()) {
            Some("assistant") => {
                self.inflight = Vec::new();
                self.inflight_appended = false;
                self.msg_flushed = false;
            }
            Some("user") => {
                if let Some(text) = extract_user_text(message) {
                    self.transcript.push(Entry::User { text });
                }
            }
            // system and anything else are ignored for transcript purposes.
            _ => {}
        }
    }

    fn on_message_update(&mut self, event: &Value) {
        // inflight 增量 / usage-only 均只涉易失尾或状态行（design D7）。
        self.mark_tail();
        if let Some(u) = event.get("usage")
            && let Some(usage) = Usage::from_json(u) {
                self.usage = Some(usage);
            }
        let Some(ev) = event.get("assistantMessageEvent") else { return };
        let etype = ev.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let index = ev.get("contentIndex").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
        match etype {
            "text_start" => self.ensure_block(index, Block::Text { text: String::new() }),
            "text_delta" => {
                if let Some(d) = ev.get("delta").and_then(|d| d.as_str()) {
                    self.append_text(index, d, false);
                }
            }
            "text_end" => {
                if let Some(c) = ev.get("content").and_then(|c| c.as_str()) {
                    self.set_block(index, Block::Text { text: c.to_string() });
                }
            }
            "thinking_start" => {
                self.ensure_block(index, Block::Thinking { text: String::new() })
            }
            "thinking_delta" => {
                if let Some(d) = ev.get("delta").and_then(|d| d.as_str()) {
                    self.append_text(index, d, true);
                }
            }
            "thinking_end" => {
                if let Some(c) = ev.get("content").and_then(|c| c.as_str()) {
                    self.set_block(index, Block::Thinking { text: c.to_string() });
                }
            }
            "toolcall_start" => {
                // Flattened wire shape: id/toolName at the event top level.
                let id = ev
                    .get("id")
                    .and_then(|i| i.as_str())
                    .unwrap_or("")
                    .to_string();
                let name = ev
                    .get("toolName")
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .to_string();
                let tool = self.pending_tools.remove(&id).unwrap_or_default();
                self.ensure_block(
                    index,
                    Block::ToolCall {
                        id,
                        name,
                        args_json: String::new(),
                        tool,
                    },
                );
            }
            "toolcall_delta" => {
                if let Some(d) = ev.get("delta").and_then(|d| d.as_str())
                    && let Some(Block::ToolCall { args_json, .. }) =
                        self.inflight.get_mut(index)
                    {
                        args_json.push_str(d);
                    }
            }
            "toolcall_end" => {
                if let Some(tc) = ev.get("toolCall") {
                    let id = tc
                        .get("id")
                        .and_then(|i| i.as_str())
                        .unwrap_or("")
                        .to_string();
                    let name = tc
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("")
                        .to_string();
                    let args = match tc.get("arguments") {
                        Some(Value::String(s)) => s.clone(),
                        Some(other) => other.to_string(),
                        None => String::new(),
                    };
                    let tool = self
                        .inflight
                        .get(index)
                        .and_then(|b| match b {
                            Block::ToolCall { tool, .. } => Some(tool.clone()),
                            _ => None,
                        })
                        .or_else(|| self.pending_tools.remove(&id))
                        .unwrap_or_default();
                    self.set_block(
                        index,
                        Block::ToolCall {
                            id,
                            name,
                            args_json: args,
                            tool,
                        },
                    );
                }
            }
            _ => {}
        }
    }

    /// 处理 `message_end`：把 assistant 消息权威落盘；若携带错误信息，
    /// 额外追加一条 error 通知，避免运行级错误静默丢失。
    ///
    /// 输入: message — 权威完整消息（System/User/Assistant 等）；None 直接忽略
    /// 输出: 无返回值；副作用为更新 in-flight/transcript，且当 assistant
    ///       消息含非空 errorMessage 时追加 Notice{kind:"error"}；
    ///       注入后迟到的 message_end 若与本 turn 快照条目等价则原地
    ///       收束（不新增条目/通知，fix-host-restore-entry D4）
    fn on_message_end(&mut self, message: Option<&Value>) {
        // flush 落盘 + error 通知 push 均在此函数内（design D7 先落尾部脏）。
        self.mark_tail();
        let Some(message) = message else { return };
        if message.get("role").and_then(|r| r.as_str()) == Some("assistant") {
            self.replace_inflight_from_message(message);
            // 迟到收束（fix-host-restore-entry D4）：本 turn 的 assistant
            // 条目已在快照里 → 原地收束，不新增重复条目、不重复推通知。
            if self.tail_is_current_turn_dup() {
                if self.usage.is_some()
                    && let Some(pos) = self
                        .transcript
                        .iter()
                        .rposition(|e| matches!(e, Entry::Assistant { .. }))
                    && let Entry::Assistant { usage, .. } = &mut self.transcript[pos]
                {
                    *usage = self.usage.clone(); // 收束路径补 usage（快照条目无）
                }
                self.inflight.clear();
                self.mark_tail();
                return;
            }
            self.flush_inflight();
            // 运行级错误（如模型 400/订阅失效）：content 可能为空，
            // 但 errorMessage 携带原因，必须呈现给用户；尾部已有同文
            // 错误通知（快照 load_messages 推过）时不重复推。
            if let Some(err) = message.get("errorMessage").and_then(|e| e.as_str())
                && !err.is_empty()
                && !self.tail_is_error_notice(err)
            {
                self.transcript.push(Entry::Notice {
                    kind: "error".to_string(),
                    text: err.to_string(),
                });
            }
        }
    }

    /// 迟到收束判据（fix-host-restore-entry D4）：末条 assistant 是否就是
    /// 本 turn 即将 flush 的条目——turn 标签等于本次 flush 将写入的标签
    /// （归属），且 inflight 内容与之全等（等价）。保守判定：任一不满足
    /// 就走正常 flush，宁重复不误吞。
    ///
    /// 输入: 无（读 inflight/transcript/current_turn）
    /// 输出: 是重复条目 true / 否则 false
    fn tail_is_current_turn_dup(&self) -> bool {
        if self.inflight_appended {
            return false; // 本 turn 正在流式写入 → 属正常在途，非重复
        }
        let turn = self.current_turn.max(1);
        self.transcript
            .iter()
            .rposition(|e| matches!(e, Entry::Assistant { .. }))
            .is_some_and(|pos| {
                matches!(
                    &self.transcript[pos],
                    Entry::Assistant { turn: t, blocks, .. }
                        if *t == turn && Self::blocks_equivalent(blocks, &self.inflight)
                )
            })
    }

    /// 尾条是否为与给定文本相同的错误通知（快照重建已推过 → 迟到
    /// message_end 不重复推；同文才去重，信息无损）。
    ///
    /// 输入: text — 本条消息的 errorMessage 文本
    /// 输出: 是同文错误通知 true / 否则 false
    fn tail_is_error_notice(&self, text: &str) -> bool {
        matches!(
            self.transcript.last(),
            Some(Entry::Notice { kind, text: t }) if kind == "error" && t == text
        )
    }

    /// 内容等价判定（fix-host-restore-entry D4）：类型序列与逐块关键内容
    /// 全等才算等价——Text/Thinking 比文本、ToolCall 比 id+name；执行态、
    /// 结果与 usage 差异不参与（快照条目结果由 toolResult 并入，天然不同）。
    ///
    /// 输入: a/b — 两组待比对的内容块
    /// 输出: 等价 true / 否则 false
    fn blocks_equivalent(a: &[Block], b: &[Block]) -> bool {
        a.len() == b.len()
            && a.iter().zip(b.iter()).all(|(x, y)| match (x, y) {
                (Block::Text { text: t1 }, Block::Text { text: t2 }) => t1 == t2,
                (Block::Thinking { text: t1 }, Block::Thinking { text: t2 }) => t1 == t2,
                (
                    Block::ToolCall { id: i1, name: n1, .. },
                    Block::ToolCall { id: i2, name: n2, .. },
                ) => i1 == i2 && n1 == n2,
                _ => false,
            })
    }

    fn on_tool_start(&mut self, event: &Value) {
        self.mark_tail(); // tool 事件：inflight/尾部或 apply_tool 精确记（design D7）
        let Some(id) = event.get("toolCallId").and_then(|i| i.as_str()) else {
            return;
        };
        let exec = crate::session::blocks::ToolExecution {
            status: crate::session::blocks::ToolStatus::Running,
            started_at: Some(std::time::Instant::now()),
            ..Default::default()
        };
        self.apply_tool(id.to_string(), exec);
    }

    fn on_tool_update(&mut self, event: &Value) {
        self.mark_tail(); // tool 事件：同 on_tool_start（design D7）
        // partialResult 存为运行中部分结果（D1）；无该字段的 update 不清空
        // 已有 partial（merge 继承规则），首见时同时打点执行起点（D2）。
        let Some(id) = event.get("toolCallId").and_then(|i| i.as_str()) else {
            return;
        };
        let known = self.has_tool(id);
        let exec = crate::session::blocks::ToolExecution {
            status: crate::session::blocks::ToolStatus::Running,
            partial: event.get("partialResult").cloned(),
            started_at: if known {
                None
            } else {
                Some(std::time::Instant::now())
            },
            ..Default::default()
        };
        self.apply_tool(id.to_string(), exec);
    }

    fn on_tool_end(&mut self, event: &Value) {
        self.mark_tail(); // tool 事件：同 on_tool_start（design D7）
        let Some(id) = event.get("toolCallId").and_then(|i| i.as_str()) else {
            return;
        };
        let exec = crate::session::blocks::ToolExecution {
            status: crate::session::blocks::ToolStatus::Ended,
            is_error: event.get("isError").and_then(|b| b.as_bool()).unwrap_or(false),
            result: event.get("result").cloned(),
            duration_ms: event.get("durationMs").and_then(|d| d.as_u64()),
            // 终态不带部分结果与起点：merge 规则负责清空既有 partial，
            // 起点由 merge 保留 base 侧（min 合并）。
            partial: None,
            started_at: None,
        };
        self.apply_tool(id.to_string(), exec);
    }

    // ---- block helpers ----

    fn ensure_block(&mut self, index: usize, block: Block) {
        while self.inflight.len() <= index {
            self.inflight.push(Block::Text {
                text: String::new(),
            });
        }
        // Only fill an empty-text placeholder with a different variant; never
        // overwrite a block that already carries content or a matching variant.
        let slot_is_empty_text_placeholder =
            matches!(self.inflight[index], Block::Text { ref text } if text.is_empty());
        let same_variant = std::mem::discriminant(&self.inflight[index])
            == std::mem::discriminant(&block);
        if slot_is_empty_text_placeholder && !same_variant {
            self.inflight[index] = block;
        }
    }

    fn set_block(&mut self, index: usize, block: Block) {
        while self.inflight.len() <= index {
            self.inflight.push(Block::Text {
                text: String::new(),
            });
        }
        self.inflight[index] = block;
    }

    fn append_text(&mut self, index: usize, delta: &str, thinking: bool) {
        if self.inflight.len() <= index {
            self.inflight.push(if thinking {
                Block::Thinking {
                    text: String::new(),
                }
            } else {
                Block::Text {
                    text: String::new(),
                }
            });
        }
        let slot = &mut self.inflight[index];
        let is_text = matches!(slot, Block::Text { .. });
        let is_think = matches!(slot, Block::Thinking { .. });
        if (thinking && is_think) || (!thinking && is_text) {
            match slot {
                Block::Text { text } | Block::Thinking { text } => text.push_str(delta),
                _ => {}
            }
        }
    }

    /// 从消息 content 数组解析 assistant 内容块（text/thinking/toolCall）。
    ///
    /// 输入: content — 消息 content 数组（可为空切片）
    /// 输出: 解析出的块序列；toolCall 的执行状态为默认值（由调用方按 id 合并）
    fn blocks_from_content(content: &[Value]) -> Vec<Block> {
        let mut blocks: Vec<Block> = Vec::new();
        for item in content {
            match item.get("type").and_then(|t| t.as_str()) {
                Some("text") => blocks.push(Block::Text {
                    text: item
                        .get("text")
                        .and_then(|t| t.as_str())
                        .unwrap_or("")
                        .to_string(),
                }),
                Some("thinking") => blocks.push(Block::Thinking {
                    text: item
                        .get("thinking")
                        .or_else(|| item.get("text"))
                        .and_then(|t| t.as_str())
                        .unwrap_or("")
                        .to_string(),
                }),
                Some("toolCall") => {
                    let id = item
                        .get("id")
                        .and_then(|i| i.as_str())
                        .unwrap_or("")
                        .to_string();
                    let name = item
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("")
                        .to_string();
                    let args = match item.get("arguments") {
                        Some(Value::String(s)) => s.clone(),
                        Some(other) => other.to_string(),
                        None => String::new(),
                    };
                    blocks.push(Block::ToolCall {
                        id,
                        name,
                        args_json: args,
                        tool: crate::session::blocks::ToolExecution::default(),
                    });
                }
                _ => {}
            }
        }
        blocks
    }

    /// 用权威消息整体重建 in-flight 块，并把已知的工具执行状态合并回来。
    ///
    /// 输入: message — 携带完整 content 的权威消息
    /// 输出: 无返回值；替换 inflight 内容（工具执行按 id 合并 pending/既有状态）
    fn replace_inflight_from_message(&mut self, message: &Value) {
        let Some(content) = message.get("content").and_then(|c| c.as_array()) else {
            return;
        };
        let mut blocks = Self::blocks_from_content(content);
        for b in &mut blocks {
            if let Block::ToolCall { id, tool, .. } = b {
                // 执行状态按 id 找回：pending 暂存 → 旧 inflight 块（toolcall_start
                // 后工具事件直接挂在其上）→ 已落盘 transcript 条目。
                let existing = self
                    .pending_tools
                    .remove(id.as_str())
                    .or_else(|| {
                        self.inflight.iter().find_map(|old| match old {
                            Block::ToolCall { id: oid, tool: t, .. } if oid == id => {
                                Some(t.clone())
                            }
                            _ => None,
                        })
                    })
                    .or_else(|| self.find_tool_in_transcript(id));
                if let Some(exec) = existing {
                    *tool = merge_tool(&exec, std::mem::take(tool));
                }
            }
        }
        self.inflight = blocks;
    }

    /// Attach a tool execution to the in-flight block with this id, or stash it.
    fn apply_tool(&mut self, id: String, exec: crate::session::blocks::ToolExecution) {
        for b in self.inflight.iter_mut() {
            if let Block::ToolCall {
                id: bid, tool, ..
            } = b
                && bid == &id {
                    *tool = merge_tool(tool, exec);
                    return;
                }
        }
        // Also update an already-flushed assistant entry (tool_end may follow
        // message_end ordering). 先扫命中下标（不可变），再单点变更并收紧
        // 条目级脏（design D7 精确埋点；避免循环内 move exec）。
        let hit = self.transcript.iter().enumerate().rev().find(|(_, e)| {
            matches!(e, Entry::Assistant { blocks, .. }
                if blocks.iter().any(|b| matches!(b, Block::ToolCall { id: bid, .. } if bid == &id)))
        }).map(|(i, _)| i);
        if let Some(i) = hit {
            if let Some(Entry::Assistant { blocks, .. }) = self.transcript.get_mut(i)
                && let Some(b) = blocks
                    .iter_mut()
                    .find(|b| matches!(b, Block::ToolCall { id: bid, .. } if bid == &id))
                && let Block::ToolCall { tool, .. } = b
            {
                *tool = merge_tool(tool, exec);
            }
            self.mark_dirty(i);
            return;
        }
        self.pending_tools.insert(id, exec);
    }

    /// Find an already-flushed tool execution by id (authoritative rebuilds
    /// such as turn_end must preserve execution results attached earlier).
    fn find_tool_in_transcript(
        &self,
        id: &str,
    ) -> Option<crate::session::blocks::ToolExecution> {
        for entry in self.transcript.iter().rev() {
            if let Entry::Assistant { blocks, .. } = entry {
                for b in blocks {
                    if let Block::ToolCall {
                        id: bid,
                        tool,
                        ..
                    } = b
                        && bid == id {
                            return Some(tool.clone());
                        }
                }
            }
        }
        None
    }

    fn has_tool(&self, id: &str) -> bool {
        self.inflight.iter().any(|b| {
            matches!(b, Block::ToolCall { id: bid, .. } if bid == id)
        }) || self.pending_tools.contains_key(id)
    }

    /// Apply a turn_end assistant message with归属判定（fix-host-restore-
    /// entry D4）：本 epoch 已落盘（msg_flushed）或内容与末条全等（快照
    /// 已含）→ 原地权威回填（含空化改写）；否则（迟到跨 turn / 首条）
    /// 追加为新条目，绝不改写不相关末条；空内容 no-op。
    ///
    /// 输入: message — turn_end 携带的权威 assistant 消息
    /// 输出: 无返回值；副作用为改写末条或追加新条目（均精确记脏）
    fn correct_existing_from_message(&mut self, message: &Value) {
        let Some(content) = message.get("content").and_then(|c| c.as_array()) else {
            return;
        };
        if content.is_empty() {
            return; // 空内容 no-op（分支 4）
        }
        let pos = self
            .transcript
            .iter()
            .rposition(|e| matches!(e, Entry::Assistant { .. }));
        // 归属可确定：本 epoch 落过盘（本 turn 的 message_end 已处理）
        // 或内容与末条全等（该消息已在快照里）→ 原地回填。
        let owned = self.msg_flushed
            || pos.is_some_and(|p| match &self.transcript[p] {
                Entry::Assistant { blocks, .. } => {
                    Self::blocks_equivalent(blocks, &Self::blocks_from_content(content))
                }
                _ => false,
            });
        let Some(pos) = pos.filter(|_| owned) else {
            // 无归属：迟到跨 turn 或首条 → 追加补回，不改写旧条目。
            let blocks = Self::blocks_from_content(content);
            if blocks.is_empty() {
                return; // 无可显示块 → no-op
            }
            self.mark_tail(); // push 前取 len → 落在新条目下标（design D7）
            self.transcript.push(Entry::Assistant {
                turn: self.current_turn.max(1),
                blocks,
                usage: self.usage.clone(),
            });
            return;
        };
        // 命中即精确记条目级脏（design D7）。
        self.mark_dirty(pos);
        let Some(Entry::Assistant { blocks, .. }) = self.transcript.get_mut(pos) else {
            return;
        };
        for (i, item) in content.iter().enumerate() {
            let Some(existing) = blocks.get_mut(i) else {
                // Content grew (e.g. late block); append what we know.
                match item.get("type").and_then(|t| t.as_str()) {
                    Some("text") => blocks.push(Block::Text {
                        text: item.get("text").and_then(|t| t.as_str()).unwrap_or("").into(),
                    }),
                    Some("thinking") => blocks.push(Block::Thinking {
                        text: item
                            .get("thinking")
                            .or_else(|| item.get("text"))
                            .and_then(|t| t.as_str())
                            .unwrap_or("")
                            .into(),
                    }),
                    _ => {}
                }
                continue;
            };
            match (existing, item.get("type").and_then(|t| t.as_str())) {
                (Block::Text { text }, Some("text")) => {
                    if let Some(t) = item.get("text").and_then(|t| t.as_str()) {
                        *text = t.to_string();
                    }
                }
                (Block::Thinking { text }, Some("thinking")) => {
                    if let Some(t) = item
                        .get("thinking")
                        .or_else(|| item.get("text"))
                        .and_then(|t| t.as_str())
                    {
                        *text = t.to_string();
                    }
                }
                _ => {}
            }
        }
    }

    /// Backfill a tool result delivered in turn_end.toolResults (keyed by
    /// toolCallId) onto an existing ToolCall block.
    fn apply_tool_result_message(&mut self, tr: &Value) {
        let Some(id) = tr.get("toolCallId").and_then(|i| i.as_str()) else {
            return;
        };
        let exec = crate::session::blocks::ToolExecution {
            status: crate::session::blocks::ToolStatus::Ended,
            is_error: tr.get("isError").and_then(|b| b.as_bool()).unwrap_or(false),
            result: Some({
                // 透传卡片需要的字段：content（必须）+ structuredContent/details（可选）。
                let mut obj = serde_json::Map::new();
                obj.insert("content".into(), tr.get("content").cloned().unwrap_or(Value::Null));
                for key in ["structuredContent", "details"] {
                    if let Some(v) = tr.get(key) {
                        obj.insert(key.to_string(), v.clone());
                    }
                }
                Value::Object(obj)
            }),
            duration_ms: tr.get("durationMs").and_then(|d| d.as_u64()),
            partial: None,
            started_at: None,
        };
        self.apply_tool(id.to_string(), exec);
    }

    /// Ensure the in-flight assistant is represented by a live transcript
    /// entry (created on first content), returning its index.
    fn ensure_assistant_entry(&mut self) -> usize {
        // Reuse the trailing assistant entry if it belongs to the same turn and
        // is the one we are streaming into.
        if self.inflight_appended
            && let Some(pos) = self.transcript.iter().rposition(|e| {
                matches!(e, Entry::Assistant { .. })
            }) {
                return pos;
            }
        let turn = self.current_turn.max(1);
        self.transcript.push(Entry::Assistant {
            turn,
            blocks: Vec::new(),
            usage: self.usage.clone(),
        });
        self.inflight_appended = true;
        self.transcript.len() - 1
    }

    /// Promote the in-flight assistant blocks into the live transcript entry.
    fn flush_inflight(&mut self) {
        if self.inflight.is_empty() {
            self.inflight_appended = false;
            self.mark_tail(); // 仅状态复位、无条目变更（design D7）
            return;
        }
        let blocks = std::mem::take(&mut self.inflight);
        let pos = self.ensure_assistant_entry();
        self.mark_dirty(pos); // 落盘目标条目（新建或复用）→ 精确下标（design D7）
        if let Some(Entry::Assistant {
            blocks: dst,
            usage: u,
            ..
        }) = self.transcript.get_mut(pos)
        {
            *dst = blocks;
            if self.usage.is_some() {
                *u = self.usage.clone();
            }
        }
        self.msg_flushed = true; // 本 epoch 已落盘 → turn_end 归属可判（D4）
        self.inflight_appended = false;
    }
}

fn merge_tool(
    base: &crate::session::blocks::ToolExecution,
    new: crate::session::blocks::ToolExecution,
) -> crate::session::blocks::ToolExecution {
    crate::session::blocks::ToolExecution {
        // 生命周期提升：任一侧 Ended → 终态；否则新 Running 提升 Pending；
        // base Running 保持（终态后晚到的 Running 不回退，由 Ended 分支兼管）。
        status: match (&base.status, &new.status) {
            (crate::session::blocks::ToolStatus::Ended, _)
            | (_, crate::session::blocks::ToolStatus::Ended) => {
                crate::session::blocks::ToolStatus::Ended
            }
            (_, crate::session::blocks::ToolStatus::Running) => {
                crate::session::blocks::ToolStatus::Running
            }
            (crate::session::blocks::ToolStatus::Running, _) => {
                crate::session::blocks::ToolStatus::Running
            }
            _ => crate::session::blocks::ToolStatus::Pending,
        },
        is_error: new.is_error || base.is_error,
        result: merge_result(base.result.as_ref(), new.result.as_ref()),
        duration_ms: new.duration_ms.or(base.duration_ms),
        // D1：任一侧 Ended 则 partial 清空（final 替换、晚到 update 不污染）；
        // 否则新 partial 优先、缺省继承。
        partial: if matches!(new.status, crate::session::blocks::ToolStatus::Ended)
            || matches!(base.status, crate::session::blocks::ToolStatus::Ended)
        {
            None
        } else {
            new.partial.or_else(|| base.partial.clone())
        },
        // 起点取最早（start 打点后 update 不再覆盖）。
        started_at: match (base.started_at, new.started_at) {
            (Some(b), Some(n)) => Some(std::cmp::min(b, n)),
            (b, n) => b.or(n),
        },
    }
}

/// 合并两次来源的工具结果：都是对象时按键合并（new 覆盖 base 的同名键，
/// 保留 base 独有键如 structuredContent/details），否则取 new 再退回 base。
///
/// 输入: base — 较早的结果（如 tool_execution_end 的完整 result）；
///       new — 较晚的结果（如 turn_end toolResults 的 content-only 对象）
/// 输出: 合并后的结果对象；两者皆 None 则 None
fn merge_result(base: Option<&Value>, new: Option<&Value>) -> Option<Value> {
    match (base, new) {
        (Some(Value::Object(b)), Some(Value::Object(n))) => {
            let mut merged = b.clone();
            for (k, v) in n {
                merged.insert(k.clone(), v.clone());
            }
            Some(Value::Object(merged))
        }
        (_, Some(n)) => Some(n.clone()),
        (Some(b), None) => Some(b.clone()),
        (None, None) => None,
    }
}

/// 把错误文本压缩为单行摘要（取首行、限长），用于通知行。
///
/// 输入: text — 原始错误文本（可能多行/很长）
/// 输出: 单行摘要，超 80 字符截断加 …
fn summarize(text: &str) -> String {
    let first_line = text.lines().next().unwrap_or(text).trim();
    if first_line.chars().count() <= 80 {
        first_line.to_string()
    } else {
        let taken: String = first_line.chars().take(79).collect();
        format!("{taken}…")
    }
}

/// 从用户消息提取可显示文本（字符串或 text/image 内容块）。
///
/// 输入: message — 用户消息对象
/// 输出: Some(拼接文本)；image 记为 [image]；无可提取内容返回 None
fn extract_user_text(message: &Value) -> Option<String> {
    if let Some(s) = message.get("content").and_then(|c| c.as_str()) {
        return Some(s.to_string());
    }
    let arr = message.get("content").and_then(|c| c.as_array())?;
    let mut parts = Vec::new();
    for item in arr {
        match item.get("type").and_then(|t| t.as_str()) {
            Some("text") => {
                if let Some(t) = item.get("text").and_then(|t| t.as_str())
                    && !t.is_empty()
                {
                    parts.push(t.to_string());
                }
            }
            Some("image") => parts.push("[image]".to_string()),
            _ => {}
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 1.1 take_dirty 语义：读取即复位；无变异时（首取消化冷启动标记后）
    /// 返回"无脏"；rev 只读不清零。
    /// 输入: 无；输出: 断言 (rev, dirty_from) 两段序列成立
    #[test]
    fn take_dirty_resets_and_reports_clean_when_untouched() {
        let mut s = SessionState::new();
        // 冷启动：派生默认 dirty_from=0 → 首取给出全量失效标记（缓存冷建全量）。
        let (rev0, dirty0) = s.take_dirty();
        assert_eq!((rev0, dirty0), (0, 0));
        // 无变异：再次读取 = 无脏，rev 不变（take 不清零 rev）。
        let (rev1, dirty1) = s.take_dirty();
        assert_eq!(rev1, rev0);
        assert_eq!(dirty1, usize::MAX);
        // 再次读取仍为无脏（复位生效）。
        let (_, dirty2) = s.take_dirty();
        assert_eq!(dirty2, usize::MAX);
    }

    /// 1.2 逐类埋点：条目 push → 新条目下标（push 前标记）；flush 落盘 →
    /// 精确下标；流式/bash/良性事件 → 尾部脏（dirty == len，选项 A）。
    /// 输入: 无（构造事件序列）；输出: 断言各类 take_dirty 的 dirty_from
    #[test]
    fn dirty_marks_classify_mutation_kinds() {
        let mut s = SessionState::new();
        // user push：新条目下标 0（push 前取 len）。
        s.handle(&json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":"hi"}]}}));
        let (_, d) = s.take_dirty();
        assert_eq!(d, 0, "user push 应记新条目下标");

        // 流式 inflight（易失尾）→ 尾部脏 = len，不落条目下标。
        s.handle(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        s.handle(&json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"x"}}));
        let (_, d) = s.take_dirty();
        assert_eq!(d, s.entries().len(), "流式应记尾部脏");

        // flush 落盘 → 精确到新 assistant 条目下标 1。
        s.handle(&json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"x"}]}}));
        let (_, d) = s.take_dirty();
        assert_eq!(d, 1, "flush 应精确到落盘条目");

        // 良性事件（queue_update）→ 尾部脏 = len = 2。
        s.handle(&json!({"type":"queue_update","steering":["a"]}));
        let (_, d) = s.take_dirty();
        assert_eq!(d, 2, "良性事件应记尾部脏");

        // bash 尾字段（bash_execution_update）→ 尾部脏 = len。
        s.handle(&json!({"type":"bash_execution_update","delta":"out"}));
        let (_, d) = s.take_dirty();
        assert_eq!(d, 2, "bash 尾字段应记尾部脏");
    }

    /// 1.2 就地变异精确下标：apply_tool 命中已提交条目 → 命中下标（非尾部）。
    /// 输入: 无（直接构造含 ToolCall 的 transcript）；输出: 断言 dirty == 1
    #[test]
    fn apply_tool_marks_hit_entry_index() {
        let mut s = SessionState::new();
        s.transcript.push(Entry::User { text: "q".into() });
        s.transcript.push(Entry::Assistant {
            turn: 1,
            blocks: vec![Block::ToolCall {
                id: "c1".into(),
                name: "bash".into(),
                args_json: "{}".into(),
                tool: Default::default(),
            }],
            usage: None,
        });
        let _ = s.take_dirty(); // 清冷启动标记
        s.handle(&json!({"type":"tool_execution_start","toolCallId":"c1"}));
        let (_, d) = s.take_dirty();
        assert_eq!(d, 1, "apply_tool 应记命中条目下标");
    }

    /// 1.2 push_notice 入口与全量替换：新条目下标 / 0。
    /// 输入: 无；输出: 断言 dirty 分别为 1 与 0
    #[test]
    fn push_notice_marks_tail_and_load_messages_marks_zero() {
        let mut s = SessionState::new();
        s.handle(&json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":"a"}]}}));
        let _ = s.take_dirty();
        s.push_notice("changelog", "line1".into());
        let (_, d) = s.take_dirty();
        assert_eq!(d, 1, "push_notice 应记新条目下标（push 前 len）");
        s.load_messages(&json!({"messages":[{"role":"user","content":[{"type":"text","text":"b"}]}]}));
        let (_, d) = s.take_dirty();
        assert_eq!(d, 0, "全量替换应从 0 失效");
        assert_eq!(s.entries().len(), 1);
    }

    /// 1.3 handle 出口统一 rev++：已知路径必落脏标记；无 type 畸形事件不 bump；
    /// 漏标模拟（只 bump 不标）→ (rev↑, dirty=MAX)，即对账降级全量的键。
    /// 输入: 无；输出: 断言 rev 单调与漏标模拟产出的对账键
    #[test]
    fn handle_bumps_rev_and_missed_mark_yields_bare_rev() {
        let mut s = SessionState::new();
        let (r0, _) = s.take_dirty();
        s.handle(&json!({"type":"agent_start"}));
        let (r1, d1) = s.take_dirty();
        assert!(r1 > r0, "handle 出口应 bump rev");
        assert_ne!(d1, usize::MAX, "已知路径应落脏标记（非漏标）");
        s.handle(&json!({"no_type":true}));
        let (r2, d2) = s.take_dirty();
        assert_eq!(r2, r1, "无 type 畸形事件不 bump rev");
        assert_eq!(d2, usize::MAX, "畸形事件无状态变更、无标记");
        s.simulate_missed_mark();
        let (r3, d3) = s.take_dirty();
        assert!(r3 > r2, "漏标模拟应 bump rev");
        assert_eq!(d3, usize::MAX, "漏标 = rev 变且无脏（对账将降级全量）");
    }
    #[test]
    fn lifecycle_phase_and_user_assistant() {
        let mut s = SessionState::new();
        assert_eq!(s.phase, Phase::Idle);
        s.handle(&json!({"type":"agent_start"}));
        assert_eq!(s.phase, Phase::Streaming);
        s.handle(&json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":"hello"}]}}));
        s.handle(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        s.handle(&json!({"type":"message_update","assistantMessageEvent":{"type":"text_start","contentIndex":0}}));
        s.handle(&json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"hi"}}));
        s.handle(&json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"hi"}]}}));
        s.handle(&json!({"type":"agent_settled"}));
        assert_eq!(s.phase, Phase::Idle);
        assert!(matches!(s.entries()[0], Entry::User { .. }));
        assert!(matches!(s.entries()[1], Entry::Assistant { .. }));
    }

    #[test]
    fn unknown_events_are_ignored() {
        let mut s = SessionState::new();
        let before = s.entries().len();
        s.handle(&json!({"type":"some_future_event_xyz","x":[1,2,3]}));
        s.handle(&json!({"no_type":true}));
        assert_eq!(s.entries().len(), before);
    }

    #[test]
    fn delta_accumulation_matches_final() {
        let mut s = SessionState::new();
        s.handle(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        s.handle(&json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_start","contentIndex":0}}));
        s.handle(&json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","contentIndex":0,"delta":"ab"}}));
        s.handle(&json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","contentIndex":0,"delta":"cd"}}));
        s.handle(&json!({"type":"message_update","assistantMessageEvent":{"type":"text_start","contentIndex":1}}));
        s.handle(&json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":1,"delta":"xy"}}));
        s.handle(&json!({"type":"message_end","message":{"role":"assistant","content":[
            {"type":"thinking","thinking":"abcd"},
            {"type":"text","text":"xy"}
        ]}}));
        let blocks = match &s.entries()[0] {
            Entry::Assistant { blocks, .. } => blocks,
            _ => panic!("assistant"),
        };
        assert_eq!(blocks[0], Block::Thinking { text: "abcd".into() });
        assert_eq!(blocks[1], Block::Text { text: "xy".into() });
    }

    #[test]
    fn toolcall_uses_flattened_id_and_tool_execution() {
        let mut s = SessionState::new();
        s.handle(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        s.handle(&json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_start","contentIndex":0,"id":"call_1","toolName":"bash"}}));
        s.handle(&json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_delta","contentIndex":0,"delta":"{\"co"}}));
        s.handle(&json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_delta","contentIndex":0,"delta":"mmand\":\"ls\"}"}}));
        s.handle(&json!({"type":"tool_execution_start","toolCallId":"call_1","toolName":"bash","args":{}}));
        s.handle(&json!({"type":"tool_execution_end","toolCallId":"call_1","toolName":"bash","isError":false,"result":{"content":[{"type":"text","text":"out"}]},"durationMs":12}));
        s.handle(&json!({"type":"message_end","message":{"role":"assistant","content":[
            {"type":"toolCall","id":"call_1","name":"bash","arguments":{"command":"ls"}}
        ]}}));
        match &s.entries()[0] {
            Entry::Assistant { blocks, .. } => match &blocks[0] {
                Block::ToolCall { id, name, args_json, tool } => {
                    assert_eq!(id, "call_1");
                    assert_eq!(name, "bash");
                    assert!(args_json.contains("ls"));
                    assert!(!tool.is_error);
                    assert_eq!(tool.duration_ms, Some(12));
                    assert!(tool.result.is_some());
                }
                other => panic!("{other:?}"),
            },
            _ => panic!(),
        }
    }

    #[test]
    fn tool_event_before_block_is_stashed_and_merged() {
        let mut s = SessionState::new();
        s.handle(&json!({"type":"tool_execution_end","toolCallId":"call_late","toolName":"read","isError":true,"result":{"content":[]}}));
        s.handle(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        s.handle(&json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_start","contentIndex":0,"id":"call_late","toolName":"read"}}));
        s.handle(&json!({"type":"message_end","message":{"role":"assistant","content":[
            {"type":"toolCall","id":"call_late","name":"read","arguments":{}}
        ]}}));
        match &s.entries()[0] {
            Entry::Assistant { blocks, .. } => match &blocks[0] {
                Block::ToolCall { id, tool, .. } => {
                    assert_eq!(id, "call_late");
                    assert!(tool.is_error);
                }
                other => panic!("{other:?}"),
            },
            _ => panic!(),
        }
    }

    /// spec session-state：运行中记录部分结果（start → update(partial)）。
    #[test]
    fn tool_update_records_partial_while_running() {
        let mut s = SessionState::new();
        s.handle(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        s.handle(&json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_start","contentIndex":0,"id":"c1","toolName":"bash"}}));
        s.handle(&json!({"type":"tool_execution_start","toolCallId":"c1","toolName":"bash"}));
        s.handle(&json!({"type":"tool_execution_update","toolCallId":"c1","toolName":"bash",
            "partialResult":{"content":[{"type":"text","text":"half"}]}}));
        let tool = find_tool(&s, "c1");
        assert_eq!(tool.status, crate::session::blocks::ToolStatus::Running, "运行中");
        let p = tool.partial.as_ref().expect("update 应记录 partialResult");
        assert_eq!(p["content"][0]["text"], "half", "部分结果内容");
        assert!(tool.started_at.is_some(), "首见应打点起点");

        // 无 partialResult 字段的 update 不清空已有部分结果
        s.handle(&json!({"type":"tool_execution_update","toolCallId":"c1","toolName":"bash"}));
        let tool = find_tool(&s, "c1");
        assert!(tool.partial.is_some(), "无 partialResult 的 update 不得清空");

        // spec：完整结果替换部分结果，结束后不残留
        s.handle(&json!({"type":"tool_execution_end","toolCallId":"c1","toolName":"bash","isError":false,
            "result":{"content":[{"type":"text","text":"full output"}]},"durationMs":7}));
        let tool = find_tool(&s, "c1");
        assert_eq!(tool.status, crate::session::blocks::ToolStatus::Ended);
        assert!(tool.partial.is_none(), "结束后 partial 不得残留");
        assert_eq!(tool.result.as_ref().unwrap()["content"][0]["text"], "full output");
        assert_eq!(tool.duration_ms, Some(7));
    }

    /// design D3：has_running_tool 覆盖 in_flight 与已落盘 transcript 两种
    /// Running 来源；Ended 不算。
    #[test]
    fn has_running_tool_covers_both_sources() {
        let mut s = SessionState::new();
        assert!(!s.has_running_tool(), "空状态无运行中工具");

        // 来源 1：in_flight（toolcall_start 后、message_end 前）
        s.handle(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        s.handle(&json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_start","contentIndex":0,"id":"t1","toolName":"bash"}}));
        assert!(!s.has_running_tool(), "仅 toolcall_start 时为 Pending，不算运行中");

        s.handle(&json!({"type":"tool_execution_start","toolCallId":"t1","toolName":"bash"}));
        assert!(s.has_running_tool(), "in_flight 且 start 后算运行中");

        // 来源 2：已落盘 transcript（message_end 后工具仍 Running）
        s.handle(&json!({"type":"message_end","message":{"role":"assistant","content":[
            {"type":"toolCall","id":"t1","name":"bash","arguments":{"command":"x"}}
        ]}}));
        assert!(s.has_running_tool(), "已落盘但未 end 的工具仍算运行中");

        // end 后不再算
        s.handle(&json!({"type":"tool_execution_end","toolCallId":"t1","toolName":"bash","isError":false,
            "result":{"content":[]},"durationMs":3}));
        assert!(!s.has_running_tool(), "结束后不算运行中");
    }

    /// 从 inflight 与 transcript 中按 id 查工具执行（测试辅助）。
    fn find_tool(s: &SessionState, id: &str) -> crate::session::blocks::ToolExecution {
        let scan = |blocks: &[Block]| -> Option<crate::session::blocks::ToolExecution> {
            blocks.iter().find_map(|b| match b {
                Block::ToolCall { id: bid, tool, .. } if bid == id => Some(tool.clone()),
                _ => None,
            })
        };
        scan(s.in_flight())
            .or_else(|| {
                s.entries().iter().find_map(|e| match e {
                    Entry::Assistant { blocks, .. } => scan(blocks),
                    _ => None,
                })
            })
            .unwrap_or_else(|| panic!("tool {id} not found"))
    }

    #[test]
    fn queue_thinking_name_updates() {
        let mut s = SessionState::new();
        s.handle(&json!({"type":"queue_update","steering":["a"],"followUp":["b","c"]}));
        assert_eq!(s.steering_queue, vec!["a".to_string()]);
        assert_eq!(s.follow_up_queue, vec!["b".to_string(), "c".to_string()]);
        s.handle(&json!({"type":"thinking_level_changed","level":"high"}));
        assert_eq!(s.thinking_level.as_deref(), Some("high"));
        s.handle(&json!({"type":"session_info_changed","name":"my session"}));
        assert_eq!(s.session_name.as_deref(), Some("my session"));
    }

    /// fix-host-restore-entry 5.2：queue_update 内容即真相——计数随内容
    /// 走，空内容归零（计数行随队列状态收放）。
    #[test]
    fn queue_update_syncs_pending_count() {
        let mut s = SessionState::new();
        s.pending_count = 5; // 探活计数
        s.handle(&json!({"type":"queue_update","steering":["a"],"followUp":["b","c"]}));
        assert_eq!(s.pending_count, 3, "内容到达 → 计数随内容");
        s.handle(&json!({"type":"queue_update","steering":[],"followUp":[]}));
        assert_eq!(s.pending_count, 0, "空内容 → 计数归零");
    }

    #[test]
    fn multi_turn_keeps_all_assistants() {
        let mut s = SessionState::new();
        for (user, answer) in [("one", "answer1"), ("two", "answer2")] {
            s.handle(&json!({"type":"turn_start"}));
            s.handle(&json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":user}]}}));
            s.handle(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
            s.handle(&json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":answer}]}}));
            s.handle(&json!({"type":"turn_end","message":{"role":"assistant","content":[{"type":"text","text":answer}]},"toolResults":[]}));
        }
        let users = s.entries().iter().filter(|e| matches!(e, Entry::User { .. })).count();
        let assistants = s.entries().iter().filter(|e| matches!(e, Entry::Assistant { .. })).count();
        assert_eq!((users, assistants), (2, 2), "{:?}", s.entries());
        let texts: Vec<String> = s
            .entries()
            .iter()
            .filter_map(|e| match e {
                Entry::Assistant { blocks, .. } => blocks
                    .iter()
                    .find_map(|b| match b { Block::Text { text } => Some(text.clone()), _ => None }),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec!["answer1".to_string(), "answer2".to_string()]);
    }

    #[test]
    fn in_flight_accessor_tracks_streaming_lifecycle() {
        let mut s = SessionState::new();
        assert!(!s.is_in_flight());
        assert!(s.in_flight().is_empty());

        s.handle(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        s.handle(&json!({"type":"message_update","assistantMessageEvent":{"type":"text_start","contentIndex":0}}));
        s.handle(&json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"abc"}}));
        // During streaming, in-flight blocks are visible and transcript untouched.
        assert!(s.is_in_flight());
        let visible: Vec<&Block> = s.in_flight().iter().collect();
        assert!(visible.iter().any(|b| matches!(b, Block::Text { text } if text == "abc")));
        let entries_before = s.entries().len();
        let _ = s.in_flight(); // read is non-mutating
        assert_eq!(s.entries().len(), entries_before);

        s.handle(&json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"abc"}]}}));
        // After finalization, in-flight clears and the entry exists.
        assert!(!s.is_in_flight());
        assert!(s.in_flight().is_empty());
        assert!(s
            .entries()
            .iter()
            .any(|e| matches!(e, Entry::Assistant { .. })));
    }

    #[test]
    fn assistant_error_message_becomes_error_notice() {
        let mut s = SessionState::new();
        s.handle(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        s.handle(&json!({"type":"message_end","message":{
            "role":"assistant","content":[],"stopReason":"error",
            "errorMessage":"400: InvalidSubscription (test)"
        }}));
        let notices: Vec<(&str,&str)> = s.entries().iter().filter_map(|e| match e {
            Entry::Notice { kind, text } => Some((kind.as_str(), text.as_str())),
            _ => None,
        }).collect();
        assert_eq!(notices, vec![("error", "400: InvalidSubscription (test)")], "{:?}", s.entries());
        // turn_end 重复同一消息时不得重复追加通知
        s.handle(&json!({"type":"turn_end","message":{
            "role":"assistant","content":[],"stopReason":"error",
            "errorMessage":"400: InvalidSubscription (test)"
        },"toolResults":[]}));
        let count = s.entries().iter().filter(|e| matches!(e, Entry::Notice { kind, .. } if kind == "error")).count();
        assert_eq!(count, 1, "notice must not duplicate on turn_end");
    }

    /// fix-host-restore-entry 4.1：注入后迟到的 message_end 收束——与快照
    /// 同 turn 同内容不新增条目、错误通知不重复，真新消息仍正常落条目。
    #[test]
    fn late_message_end_after_restore_does_not_duplicate() {
        let mut s = SessionState::new();
        // 快照：user + 带错误的 assistant（load 推 assistant 条目 + 错误通知）
        s.load_messages(&json!({"messages": [
            {"role":"user","content":[{"type":"text","text":"q"}]},
            {"role":"assistant","content":[{"type":"text","text":"answer"}],
             "errorMessage":"boom"}
        ]}));
        assert_eq!(s.entries().len(), 3, "user + assistant + 错误通知");

        // 迟到 message_end 与快照末条等价 → 收束不新增、通知不重复
        s.handle(&json!({"type":"message_end","message":{
            "role":"assistant",
            "content":[{"type":"text","text":"answer"}],
            "errorMessage":"boom"
        }}));
        assert_eq!(s.entries().len(), 3, "迟到 message_end 不产生重复条目/通知");

        // 真新消息（turn_start 后不同内容）→ 正常落条目（不误吞）
        s.handle(&json!({"type":"turn_start"}));
        s.handle(&json!({"type":"message_end","message":{
            "role":"assistant","content":[{"type":"text","text":"next answer"}]
        }}));
        let assistants = s
            .entries()
            .iter()
            .filter(|e| matches!(e, Entry::Assistant { .. }))
            .count();
        assert_eq!(assistants, 2, "真新消息正常落条目");
        assert_eq!(s.entries().len(), 4);
    }

    /// fix-host-restore-entry 4.1：快照含空 content 错误消息（load 只推
    /// 通知）→ 迟到 message_end 不重复推同文错误通知。
    #[test]
    fn late_message_end_error_notice_not_repushed() {
        let mut s = SessionState::new();
        s.load_messages(&json!({"messages": [
            {"role":"assistant","content":[],"errorMessage":"400: InvalidSubscription"}
        ]}));
        assert_eq!(s.entries().len(), 1, "空 content 错误 → 仅通知");

        s.handle(&json!({"type":"message_end","message":{
            "role":"assistant","content":[],"errorMessage":"400: InvalidSubscription"
        }}));
        let notices = s
            .entries()
            .iter()
            .filter(|e| matches!(e, Entry::Notice { .. }))
            .count();
        assert_eq!(notices, 1, "同文错误通知不重复");
    }

    /// fix-host-restore-entry 4.1：快照含工具调用消息（toolResult 已并入）
    /// → 迟到 message_end 同 id 同名不新增（等价判定覆盖 ToolCall）。
    #[test]
    fn late_message_end_tool_message_not_duplicated() {
        let mut s = SessionState::new();
        s.load_messages(&json!({"messages": [
            {"role":"assistant","content":[
                {"type":"text","text":"checking"},
                {"type":"toolCall","id":"call_1","name":"read","arguments":{"path":"/x"}}
            ]},
            {"role":"toolResult","toolCallId":"call_1",
             "content":[{"type":"text","text":"body"}]}
        ]}));
        assert_eq!(s.entries().len(), 1, "assistant（工具结果已并入）");

        s.handle(&json!({"type":"message_end","message":{
            "role":"assistant","content":[
                {"type":"text","text":"checking"},
                {"type":"toolCall","id":"call_1","name":"read","arguments":{"path":"/x"}}
            ]
        }}));
        assert_eq!(s.entries().len(), 1, "工具消息迟到收束不新增");
    }

    /// fix-host-restore-entry 4.2：turn_end 归属四分支——本 epoch 落盘
    /// 权威回填（含空化）、快照等价回填不新增、跨 turn 迟到追加补回且
    /// 不改写快照末条、空内容 no-op。
    #[test]
    fn turn_end_attribution_branches() {
        // 分支 1：本 epoch 落盘 → 权威回填（空化改写，不新增）
        let mut s = SessionState::new();
        s.handle(&json!({"type":"turn_start"}));
        s.handle(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        s.handle(&json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"b1"}]}}));
        s.handle(&json!({"type":"turn_end","message":{"role":"assistant","content":[{"type":"text","text":""}]},"toolResults":[]}));
        assert_eq!(s.entries().len(), 1, "回填不新增");
        match &s.entries()[0] {
            Entry::Assistant { blocks, .. } => {
                assert!(matches!(&blocks[0], Block::Text { text } if text.is_empty()), "权威空化改写生效");
            }
            other => panic!("{other:?}"),
        }

        // 分支 2：快照已含（load 后无 message_end，内容全等）→ 回填不新增
        let mut s2 = SessionState::new();
        s2.load_messages(&json!({"messages": [
            {"role":"assistant","content":[{"type":"text","text":"done"}]}
        ]}));
        s2.handle(&json!({"type":"turn_end","message":{"role":"assistant","content":[{"type":"text","text":"done"}]},"toolResults":[]}));
        assert_eq!(s2.entries().len(), 1, "等价回填不新增");

        // 分支 3：跨 turn 迟到（窗口吞掉）→ 追加补回，不改写快照末条
        let mut s3 = SessionState::new();
        s3.load_messages(&json!({"messages": [
            {"role":"assistant","content":[{"type":"text","text":"old"}]}
        ]}));
        s3.handle(&json!({"type":"turn_end","message":{"role":"assistant","content":[{"type":"text","text":"lost in window"}]},"toolResults":[]}));
        assert_eq!(s3.entries().len(), 2, "被吞消息补回为新条目");
        match (&s3.entries()[0], &s3.entries()[1]) {
            (Entry::Assistant { blocks: b0, .. }, Entry::Assistant { blocks: b1, .. }) => {
                assert!(matches!(&b0[0], Block::Text { text } if text == "old"), "快照末条不被改写");
                assert!(matches!(&b1[0], Block::Text { text } if text == "lost in window"));
            }
            other => panic!("{other:?}"),
        }

        // 分支 4：空内容 → no-op（已有 assistant_error 测试钉通知面，
        // 这里钉条目面）
        let mut s4 = SessionState::new();
        s4.load_messages(&json!({"messages": [
            {"role":"assistant","content":[{"type":"text","text":"keep"}]}
        ]}));
        s4.handle(&json!({"type":"turn_end","message":{"role":"assistant","content":[]},"toolResults":[]}));
        assert_eq!(s4.entries().len(), 1, "空内容不追加不改写");
    }

    #[test]
    fn normal_assistant_message_has_no_error_notice() {
        let mut s = SessionState::new();
        s.handle(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        s.handle(&json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}));
        assert!(!s.entries().iter().any(|e| matches!(e, Entry::Notice { .. })));
    }

    #[test]
    fn usage_parses_cost_and_tokens() {
        let v = json!({"input":10,"output":5,"cacheRead":3,"cacheWrite":1,
            "totalTokens":15,
            "cost":{"input":0.001,"output":0.002,"cacheRead":0.0003,"cacheWrite":0.0001,"total":0.012}});
        let u = Usage::from_json(&v).expect("parse");
        assert_eq!((u.input, u.output, u.total_tokens), (10, 5, 15));
        assert_eq!(u.cost_total, 0.012);
        assert_eq!(u.cost_input, 0.001);
    }

    #[test]
    fn usage_missing_cost_defaults_to_zero() {
        let v = json!({"input":1,"output":2,"cacheRead":0,"cacheWrite":0,"totalTokens":3});
        let u = Usage::from_json(&v).expect("parse");
        assert_eq!(u.total_tokens, 3);
        assert_eq!(u.cost_total, 0.0);
        assert_eq!(u.cost_input, 0.0);
        // 非对象返回 None
        assert!(Usage::from_json(&json!([1,2])).is_none());
    }

    #[test]
    fn auto_retry_events_become_retry_notices() {
        let mut s = SessionState::new();
        // 先有正常消息，确保 phase/条目不受影响
        s.handle(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        s.handle(&json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"hi"}]}}));
        let msgs_before = s.entries().iter().filter(|e| matches!(e, Entry::Assistant { .. })).count();

        s.handle(&json!({"type":"auto_retry_start","attempt":1,"maxAttempts":3,"delayMs":500,"errorMessage":"500 boom\nsecond line"}));
        s.handle(&json!({"type":"auto_retry_end","success":true,"attempt":1}));

        let retries: Vec<&str> = s.entries().iter().filter_map(|e| match e {
            Entry::Notice { kind, text } if kind == "retry" => Some(text.as_str()),
            _ => None,
        }).collect();
        assert_eq!(retries.len(), 2, "{:?}", s.entries());
        assert!(retries[0].contains("重试 1/3"), "{}", retries[0]);
        assert!(retries[0].contains("500 boom"), "{}", retries[0]);
        assert!(!retries[0].contains("second line"), "摘要应只取首行: {}", retries[0]);
        assert_eq!(retries[1], "重试成功");

        // phase 与消息条目不受影响
        let msgs_after = s.entries().iter().filter(|e| matches!(e, Entry::Assistant { .. })).count();
        assert_eq!(msgs_before, msgs_after);
    }

    #[test]
    fn auto_retry_end_failure_reports_final_error() {
        let mut s = SessionState::new();
        s.handle(&json!({"type":"auto_retry_end","success":false,"attempt":3,"finalError":"still broken"}));
        let text = s.entries().iter().find_map(|e| match e {
            Entry::Notice { kind, text } if kind == "retry" => Some(text.as_str()),
            _ => None,
        }).expect("retry notice");
        assert!(text.contains("重试失败"), "{}", text);
        assert!(text.contains("still broken"), "{}", text);
    }

    #[test]
    fn apply_get_state_sets_fields() {
        let mut s = SessionState::new();
        s.apply_get_state(&json!({
            "model": {"id":"mimo-v2.6-pro","name":"MiMo v2.6 Pro"},
            "thinkingLevel": "high",
            "sessionName": "my session",
            "sessionId": "abc"
        }));
        assert_eq!(s.model.as_deref(), Some("MiMo v2.6 Pro"));
        assert_eq!(s.thinking_level.as_deref(), Some("high"));
        assert_eq!(s.session_name.as_deref(), Some("my session"));
    }

    #[test]
    fn apply_get_state_missing_fields_keep_old_values() {
        let mut s = SessionState::new();
        s.apply_get_state(&json!({"model": {"id":"x","name":"X"}, "sessionName": "keep me"}));
        // 缺 thinkingLevel → 保留 None
        assert_eq!(s.thinking_level, None);
        s.apply_get_state(&json!({"thinkingLevel": "low"}));
        // 缺 sessionName → 保留旧值
        assert_eq!(s.session_name.as_deref(), Some("keep me"));
        assert_eq!(s.thinking_level.as_deref(), Some("low"));
        // model 只有 id 无 name → 退回 id
        s.apply_get_state(&json!({"model": {"id":"only-id"}}));
        assert_eq!(s.model.as_deref(), Some("only-id"));
    }

    #[test]
    fn apply_get_state_runtime_flags() {
        let mut s = SessionState::new();
        // 三字段齐备：流式相位、压缩标志、待处理计数一并应用
        s.apply_get_state(&json!({
            "isStreaming": true,
            "isCompacting": true,
            "pendingMessageCount": 3
        }));
        assert_eq!(s.phase, Phase::Streaming);
        assert!(s.compacting);
        assert_eq!(s.pending_count, 3);
        // 全字段缺失 → 保留既有值
        s.apply_get_state(&json!({}));
        assert_eq!(s.phase, Phase::Streaming);
        assert!(s.compacting);
        assert_eq!(s.pending_count, 3);
        // 显式 false → 置空闲；其余字段仍缺、保持既有值
        s.apply_get_state(&json!({"isStreaming": false}));
        assert_eq!(s.phase, Phase::Idle);
        assert!(s.compacting);
        assert_eq!(s.pending_count, 3);
        // 数值字段类型不符 → 视同缺失，保留既有值
        s.apply_get_state(&json!({"pendingMessageCount": "many"}));
        assert_eq!(s.pending_count, 3);
    }

    #[test]
    fn apply_get_state_applies_auto_compaction_and_keeps_on_missing() {
        let mut s = SessionState::new();
        // 未知 → None（状态行不显示 (auto)）
        assert_eq!(s.auto_compaction, None);
        s.apply_get_state(&json!({"autoCompactionEnabled": true}));
        assert_eq!(s.auto_compaction, Some(true));
        // 缺失 → 保留旧值（与 isStreaming 同语义）
        s.apply_get_state(&json!({"sessionId": "x"}));
        assert_eq!(s.auto_compaction, Some(true));
        // 显式 false → 翻转
        s.apply_get_state(&json!({"autoCompactionEnabled": false}));
        assert_eq!(s.auto_compaction, Some(false));
        // 类型不符 → 视同缺失，保留既有值
        s.apply_get_state(&json!({"autoCompactionEnabled": "yes"}));
        assert_eq!(s.auto_compaction, Some(false));
    }

    #[test]
    fn apply_session_stats_full_response() {
        let mut s = SessionState::new();
        s.apply_session_stats(&json!({
            "sessionId": "s1",
            "tokens": {"input": 1234, "output": 340, "cacheRead": 8000,
                       "cacheWrite": 12, "total": 9586},
            "cost": 0.0123,
            "contextUsage": {"tokens": 462848, "contextWindow": 1024000, "percent": 45.2}
        }));
        let stats = s.stats.as_ref().expect("完整响应应落快照");
        assert_eq!(stats.input, 1234);
        assert_eq!(stats.output, 340);
        assert_eq!(stats.cache_read, 8000);
        assert_eq!(stats.cache_write, 12);
        assert_eq!(stats.total_tokens, 9586);
        assert!((stats.cost_total - 0.0123).abs() < 1e-9);
        let ctx = stats.context.as_ref().expect("contextUsage 应落地");
        assert_eq!(ctx.window, 1024000);
        assert_eq!(ctx.percent, Some(45.2));
    }

    #[test]
    fn apply_session_stats_without_context_usage_keeps_totals() {
        let mut s = SessionState::new();
        s.apply_session_stats(&json!({
            "tokens": {"input": 10, "output": 20, "cacheRead": 0, "cacheWrite": 0, "total": 30},
            "cost": 0.5
        }));
        let stats = s.stats.as_ref().expect("有 tokens 即落快照");
        assert_eq!(stats.total_tokens, 30);
        assert!(stats.context.is_none(), "无 contextUsage → 上下文档隐藏");
    }

    #[test]
    fn apply_session_stats_null_percent_means_unknown() {
        let mut s = SessionState::new();
        // 压缩后 pi 返回 {tokens: null, percent: null}：窗口已知、百分比未知
        s.apply_session_stats(&json!({
            "tokens": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0},
            "cost": 0.0,
            "contextUsage": {"tokens": null, "contextWindow": 1024000, "percent": null}
        }));
        let ctx = s
            .stats
            .as_ref()
            .and_then(|st| st.context.as_ref())
            .expect("窗口已知应落地");
        assert_eq!(ctx.window, 1024000);
        assert_eq!(ctx.percent, None, "percent=null → 未知（显示 ?）");
    }

    #[test]
    fn apply_session_stats_empty_or_foreign_payload_keeps_old() {
        let mut s = SessionState::new();
        // 空对象 → 不落快照（整段隐藏，不显示误导的 0）
        s.apply_session_stats(&json!({}));
        assert!(s.stats.is_none());
        // 先有有效快照
        s.apply_session_stats(&json!({"tokens": {"input": 5, "total": 5}, "cost": 0.1}));
        assert_eq!(s.stats.as_ref().unwrap().total_tokens, 5);
        // 之后来空/非对象载荷 → 保留旧快照（刷新失败不得清空）
        s.apply_session_stats(&json!({}));
        assert_eq!(s.stats.as_ref().unwrap().total_tokens, 5);
        s.apply_session_stats(&json!("oops"));
        assert_eq!(s.stats.as_ref().unwrap().total_tokens, 5);
        // 缺 tokens 字段时按 0 落地（部分响应不报错）
        s.apply_session_stats(&json!({"cost": 0.2}));
        assert_eq!(s.stats.as_ref().unwrap().total_tokens, 0);
        assert!(s.stats.as_ref().unwrap().context.is_none());
    }

    #[test]
    fn load_messages_clears_stats_but_keeps_other_fields() {
        let mut s = SessionState::new();
        s.apply_session_stats(&json!({"tokens": {"input": 9, "total": 9}, "cost": 0.3}));
        s.apply_get_state(&json!({"autoCompactionEnabled": true, "thinkingLevel": "low"}));
        assert!(s.stats.is_some());

        s.load_messages(&json!({"messages": []}));

        // 累计快照属旧会话 → 清空（切会话空窗）；开关归 get_state，不受影响
        assert!(s.stats.is_none(), "重建后旧会话累计必须清空");
        assert_eq!(s.auto_compaction, Some(true));
        assert_eq!(s.thinking_level.as_deref(), Some("low"));
    }

    #[test]
    fn load_messages_rebuilds_full_conversation() {
        let mut s = SessionState::new();
        // 先有旧状态，验证被替换
        s.handle(&json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":"OLD"}]}}));
        s.steering_queue.push("stale".into());
        s.pending_count = 3;

        s.load_messages(&json!({"messages": [
            {"role":"system","content":"sys"},
            {"role":"user","content":[{"type":"text","text":"question"}]},
            {"role":"assistant","content":[
                {"type":"text","text":"let me check"},
                {"type":"toolCall","id":"call_1","name":"read","arguments":{"path":"/x"}}
            ]},
            {"role":"toolResult","toolCallId":"call_1","isError":false,
             "content":[{"type":"text","text":"file body"}],
             "details":{"d":1},"durationMs":7},
            {"role":"assistant","content":[{"type":"text","text":"the answer"}]}
        ]}));

        // 顺序：user → assistant(toolCall+结果) → assistant(text)
        assert_eq!(s.entries().len(), 3, "{:?}", s.entries());
        match &s.entries()[0] {
            Entry::User { text } => assert_eq!(text, "question"),
            other => panic!("{other:?}"),
        }
        match &s.entries()[1] {
            Entry::Assistant { blocks, turn, .. } => {
                assert_eq!(*turn, 1);
                match &blocks[1] {
                    Block::ToolCall { id, name, tool, .. } => {
                        assert_eq!(id, "call_1");
                        assert_eq!(name, "read");
                        assert_eq!(tool.status, crate::session::blocks::ToolStatus::Ended);
                        assert!(!tool.is_error);
                        let r = tool.result.as_ref().expect("result");
                        assert!(r.get("details").is_some(), "details 透传");
                        assert_eq!(r.pointer("/content/0/text").and_then(|x| x.as_str()), Some("file body"));
                    }
                    other => panic!("{other:?}"),
                }
                assert!(blocks.iter().any(|b| matches!(b, Block::Text{text} if text=="let me check")));
            }
            other => panic!("{other:?}"),
        }
        match &s.entries()[2] {
            Entry::Assistant { turn, blocks, .. } => {
                assert_eq!(*turn, 2);
                assert!(blocks.iter().any(|b| matches!(b, Block::Text{text} if text=="the answer")));
            }
            other => panic!("{other:?}"),
        }
        // 重建后状态复位
        assert_eq!(s.phase, Phase::Idle);
        assert!(s.steering_queue.is_empty(), "旧队列被清");
        assert_eq!(s.pending_count, 0, "待处理计数随队列清零");
        assert!(s.in_flight().is_empty());
        assert!(!s.compacting);
    }

    #[test]
    fn load_messages_tolerates_bad_and_empty_input() {
        let mut s = SessionState::new();
        s.handle(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        s.handle(&json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"x"}]}}));
        assert!(!s.entries().is_empty());

        // 空数组 → 清空
        s.load_messages(&json!({"messages": []}));
        assert!(s.entries().is_empty());

        // 缺 messages 字段 → 按空处理，不 panic
        s.load_messages(&json!({}));
        assert!(s.entries().is_empty());

        // 坏消息类型/缺 content → 跳过不 panic；空 content 带 error → 仅 error 通知
        s.load_messages(&json!({"messages": [
            {"role":"weird"},
            {"role":"assistant"},
            {"role":"assistant","content":"not-an-array"},
            {"role":"assistant","content":[],"stopReason":"error","errorMessage":"400 bad"}
        ]}));
        let kinds: Vec<&str> = s.entries().iter().filter_map(|e| match e {
            Entry::Notice { kind, .. } => Some(kind.as_str()),
            _ => None,
        }).collect();
        assert_eq!(kinds, vec!["error"], "{:?}", s.entries());
        // 无 error 的空 assistant 不产生条目
        assert_eq!(
            s.entries().iter().filter(|e| matches!(e, Entry::Assistant { .. })).count(),
            0
        );
    }

    #[test]
    fn compaction_lifecycle_sets_flag_and_notices() {
        let mut s = SessionState::new();
        s.handle(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        s.handle(&json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"hi"}]}}));
        let msgs_before = s.entries().iter().filter(|e| matches!(e, Entry::Assistant { .. })).count();

        s.handle(&json!({"type":"compaction_start","reason":"manual"}));
        assert!(s.compacting, "start 置标志");
        s.handle(&json!({"type":"compaction_end","reason":"manual","aborted":false,
            "result":{"tokensBefore":5000,"estimatedTokensAfter":1200}}));
        assert!(!s.compacting, "end 清标志");

        let notices: Vec<(&str,&str)> = s.entries().iter().filter_map(|e| match e {
            Entry::Notice { kind, text } => Some((kind.as_str(), text.as_str())),
            _ => None,
        }).collect();
        assert_eq!(notices.len(), 2, "{:?}", s.entries());
        assert_eq!(notices[0].0, "compaction");
        assert!(notices[0].1.contains("进行中"), "{}", notices[0].1);
        assert!(notices[1].1.contains("5000"), "{}", notices[1].1);
        assert!(notices[1].1.contains("1200"), "{}", notices[1].1);
        // phase 与消息不受影响
        assert_eq!(s.phase, Phase::Idle);
        let msgs_after = s.entries().iter().filter(|e| matches!(e, Entry::Assistant { .. })).count();
        assert_eq!(msgs_before, msgs_after);
    }

    #[test]
    fn compaction_failure_and_abort_notices() {
        let mut s = SessionState::new();
        s.handle(&json!({"type":"compaction_start","reason":"manual"}));
        s.handle(&json!({"type":"compaction_end","reason":"manual","aborted":false,
            "errorMessage":"Nothing to compact"}));
        assert!(!s.compacting);
        let last = s.entries().iter().rev().find_map(|e| match e {
            Entry::Notice { kind, text } => Some((kind.as_str(), text.as_str())),
            _ => None,
        }).expect("failure notice");
        assert_eq!(last.0, "error", "失败为 error 通知");
        assert!(last.1.contains("Nothing to compact"), "{}", last.1);

        // 中止（无 errorMessage）→ 中止通知，标志清除
        let mut s2 = SessionState::new();
        s2.handle(&json!({"type":"compaction_start","reason":"manual"}));
        s2.handle(&json!({"type":"compaction_end","reason":"manual","aborted":true}));
        assert!(!s2.compacting);
        let last = s2.entries().iter().rev().find_map(|e| match e {
            Entry::Notice { kind, text } => Some((kind.as_str(), text.as_str())),
            _ => None,
        }).expect("abort notice");
        assert!(last.1.contains("中止"), "{}", last.1);
    }

    // ── 用户 bash 归约与重建（spec：bash 执行归约与重建） ──

    #[test]
    fn bash_update_accumulates_and_result_lands_entry() {
        let mut st = SessionState::new();
        st.start_bash("ls -la", false);
        assert!(st.bash_running);

        // 分片累积
        st.handle(&serde_json::json!({"type":"bash_execution_update","id":"client-9","delta":"line1\n"}));
        st.handle(&serde_json::json!({"type":"bash_execution_update","id":"client-9","delta":"line2\n"}));
        assert_eq!(st.bash_output, "line1\nline2\n", "输出缓冲累积");

        // 结果落条目、缓冲与运行态复位
        let before = st.transcript.len();
        st.finish_bash(&serde_json::json!({
            "output": "line1\nline2\n", "exitCode": 0,
            "cancelled": false, "truncated": false
        }));
        assert!(!st.bash_running && st.bash_output.is_empty());
        assert_eq!(st.transcript.len(), before + 1);
        match &st.transcript[before] {
            Entry::Bash { command, output, exit_code, cancelled, excluded, .. } => {
                assert_eq!(command, "ls -la");
                assert_eq!(output, "line1\nline2\n");
                assert_eq!(*exit_code, Some(0));
                assert!(!*cancelled && !*excluded);
            }
            other => panic!("应为 Bash 条目: {other:?}"),
        }
        assert_eq!(st.phase, Phase::Idle, "不影响 phase");
    }

    #[test]
    fn bash_cancelled_excluded_and_output_fallback() {
        let mut st = SessionState::new();
        // !! 命令 + 分片有量但响应 output 为空 → 用分片兜底
        st.start_bash("!!secret", true);
        st.handle(&serde_json::json!({"type":"bash_execution_update","delta":"live output"}));
        st.finish_bash(&serde_json::json!({"output":"","exitCode":130,"cancelled":true}));
        match st.transcript.last().unwrap() {
            Entry::Bash { command, output, exit_code, cancelled, excluded, .. } => {
                assert_eq!(command, "!!secret");
                assert_eq!(output, "live output", "分片兜底");
                assert_eq!(*exit_code, Some(130));
                assert!(*cancelled, "取消态");
                assert!(*excluded, "不进上下文标记");
            }
            other => panic!("{other:?}"),
        }
        assert!(!st.bash_running);

        // abort_bash_state 复位（传输失败路径）
        st.start_bash("sleep 100", false);
        st.bash_output.push_str("partial");
        st.abort_bash_state();
        assert!(!st.bash_running && st.bash_output.is_empty() && st.bash_command.is_empty());

        // 迟到结果（已复位后到达）→ 忽略，不产生空命令条目
        let before = st.transcript.len();
        st.finish_bash(&serde_json::json!({"output":"late","exitCode":0}));
        assert_eq!(st.transcript.len(), before, "迟到结果被忽略");
    }

    #[test]
    fn load_messages_rebuilds_bash_history() {
        let mut st = SessionState::new();
        st.start_bash("mid-run", false); // 运行态应被重建复位
        st.load_messages(&serde_json::json!({"messages": [
            {"role":"system","content":"sys"},
            {"role":"user","content":[{"type":"text","text":"run it"}]},
            {"role":"bashExecution","command":"ls","output":"a\nb","exitCode":0,
             "cancelled":false,"truncated":false,"excludeFromContext":true},
            {"role":"bashExecution","command":"broken"},  // 缺字段不 panic
            {"role":"assistant","content":[{"type":"text","text":"done"}]}
        ]}));
        assert!(!st.bash_running, "重建复位运行态");
        let kinds: Vec<&str> = st.transcript.iter().map(|e| match e {
            Entry::User { .. } => "user",
            Entry::Bash { .. } => "bash",
            Entry::Assistant { .. } => "assistant",
            _ => "other",
        }).collect();
        assert_eq!(kinds, vec!["user", "bash", "bash", "assistant"], "顺序: {kinds:?}");
        match &st.transcript[1] {
            Entry::Bash { command, output, exit_code, excluded, .. } => {
                assert_eq!(command, "ls");
                assert_eq!(output, "a\nb");
                assert_eq!(*exit_code, Some(0));
                assert!(*excluded, "excludeFromContext 映射");
            }
            other => panic!("{other:?}"),
        }
        match &st.transcript[2] {
            Entry::Bash { command, exit_code, output, .. } => {
                assert_eq!(command, "broken");
                assert_eq!(*exit_code, None, "缺 exitCode → None");
                assert!(output.is_empty());
            }
            other => panic!("{other:?}"),
        }
    }

    /// helper：造一个指定状态/部分结果/起点的 ToolExecution。
    fn tool(
        status: crate::session::blocks::ToolStatus,
        partial: Option<Value>,
        started: Option<std::time::Instant>,
    ) -> crate::session::blocks::ToolExecution {
        crate::session::blocks::ToolExecution {
            status,
            partial,
            started_at: started,
            ..Default::default()
        }
    }

    #[test]
    fn merge_tool_update_inherits_partial() {
        use crate::session::blocks::ToolStatus;
        // update→update：新 partial 优先，无新 partial 时继承旧的
        let base = tool(ToolStatus::Running, Some(json!({"content":[{"text":"a"}]})), None);
        let new = tool(ToolStatus::Running, Some(json!({"content":[{"text":"ab"}]})), None);
        let m = merge_tool(&base, new);
        assert_eq!(m.partial.unwrap()["content"][0]["text"], "ab", "新 partial 优先");

        let new2 = tool(ToolStatus::Running, None, None);
        let m2 = merge_tool(&base, new2);
        assert_eq!(m2.partial.unwrap()["content"][0]["text"], "a", "无新 partial 继承旧的");
    }

    #[test]
    fn merge_tool_end_clears_partial() {
        use crate::session::blocks::ToolStatus;
        // update→end：终态替换，partial 清空、result 为完整结果
        let base = tool(ToolStatus::Running, Some(json!({"content":[{"text":"part"}]})), None);
        let end = crate::session::blocks::ToolExecution {
            status: ToolStatus::Ended,
            result: Some(json!({"content":[{"text":"full"}]})),
            duration_ms: Some(42),
            ..Default::default()
        };
        let m = merge_tool(&base, end);
        assert!(m.partial.is_none(), "end 后 partial 必须清空");
        assert_eq!(m.result.unwrap()["content"][0]["text"], "full");
        assert_eq!(m.duration_ms, Some(42));
        assert_eq!(m.status, ToolStatus::Ended);
    }

    #[test]
    fn merge_tool_late_update_after_end_does_not_pollute() {
        use crate::session::blocks::ToolStatus;
        // end→晚到 update：任一侧 Ended 则 partial 保持 None，状态保持 Ended
        let ended = crate::session::blocks::ToolExecution {
            status: ToolStatus::Ended,
            result: Some(json!({"content":[{"text":"final"}]})),
            ..Default::default()
        };
        let late = tool(ToolStatus::Running, Some(json!({"content":[{"text":"late"}]})), None);
        let m = merge_tool(&ended, late);
        assert!(m.partial.is_none(), "晚到 update 不得污染终态");
        assert_eq!(m.status, ToolStatus::Ended, "状态保持终态");
        assert_eq!(m.result.unwrap()["content"][0]["text"], "final", "result 不被覆盖");
    }

    /// 1.4：空 text 块不产生前导换行（纯图片消息只显 `[image]`）；
    /// 多图与图文混排按原顺序以换行拼接。
    #[test]
    fn extract_user_text_skips_empty_text_block() {
        let img_only = json!({
            "role": "user",
            "content": [
                {"type": "text", "text": ""},
                {"type": "image", "data": "AAAA", "mimeType": "image/png"}
            ]
        });
        assert_eq!(extract_user_text(&img_only).as_deref(), Some("[image]"));

        let mixed = json!({
            "role": "user",
            "content": [
                {"type": "text", "text": "看这两张"},
                {"type": "image", "data": "AAAA", "mimeType": "image/png"},
                {"type": "image", "data": "BBBB", "mimeType": "image/png"}
            ]
        });
        assert_eq!(
            extract_user_text(&mixed).as_deref(),
            Some("看这两张\n[image]\n[image]")
        );
    }
}
