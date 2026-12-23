//! 三区布局渲染：状态行 / 可滚动聊天区 / 输入编辑器。

use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;

use pi_shell_rs::session::{ContextUsage, Phase, SessionState, StatsSnapshot, Usage};

use crate::app::chat::RenderFlags;
use crate::app::layout_cache::LayoutCache;
use crate::app::scroll::ChatScroll;
use crate::app::wrap::wrap_for_viewport_windowed;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// 一帧所需的全部 UI 附加输入（与会话状态解耦，便于测试构造）。
#[derive(Default)]
pub struct ViewUi<'a> {
    /// 主输入框文本（含 \n 的全文）。
    pub input: &'a str,
    /// 输入框逻辑行数（决定动态高度）。
    pub input_lines: usize,
    /// 输入框光标（行, 字符序号列；显示格列在渲染层按 unicode-width 换算）；
    /// None 表示隐藏（如浮层打开时）。
    pub input_cursor: Option<(usize, usize)>,
    /// 瞬时提示与颜色。
    pub notice: Option<(&'a str, Color)>,
    /// setStatus 的状态行附加文本。
    pub status_text: Option<&'a str>,
    /// 等待标识（`add-session-wait`）：`Some` = 会话处于等待，状态行 phase
    /// 段改显 `◐ waiting <id>`（空闲时；流式仍显 streaming）。
    pub wait_id: Option<&'a str>,
    /// setWidget 的编辑器上方行（空切片=隐藏）。
    pub widget_lines: &'a [String],
    /// thinking/工具展开偏好。
    pub flags: RenderFlags,
    /// 当前浮层（最上层绘制）。
    pub overlay: Option<&'a crate::app::overlay::Overlay>,
    /// 当前会话文件路径（选择器标记"当前"用）。
    pub current_session: Option<&'a str>,
    /// compaction 期间本地排队的提交（带附件显示）。
    pub local_queue: &'a [crate::app::attachment::QueuedMessage],
    /// 输入侧图片附件（渲染附件条：无附件不占行）。
    pub attachments: &'a [crate::app::attachment::Attachment],
    /// 斜杠补全菜单（Some=打开，渲染于输入框下方）。
    pub completion: Option<&'a crate::app::autocomplete::CompletionState>,
    /// 消息区滚动状态（design D1；按值 Copy，渲染端经返回值回写）。
    pub scroll: ChatScroll,
    /// 单卡工具展开覆盖表（None=无覆盖，全部跟随全局，design D1/D5）。
    pub tool_expanded: Option<&'a std::collections::HashMap<String, bool>>,
    /// thinking 单块展开覆盖表（None=无覆盖，全部跟随全局，design D3/D5）。
    pub thinking_overrides: Option<&'a std::collections::HashMap<usize, bool>>,
    /// skill 单块展开覆盖表（None=无覆盖，全部跟随全局 `expand_tools`）。
    pub skill_overrides: Option<&'a std::collections::HashMap<usize, bool>>,
    /// 滚动条绘制覆盖（None=本帧不画，design D2）。
    pub scrollbar: Option<crate::app::wrap::ScrollbarOverlay>,
    /// 注入配色（宿主配色注入 design D1；默认 = 深底现值）。
    pub theme: crate::app::theme::TuiTheme,
}


/// 渲染反馈（一帧结束后回写给 App 的布局与命中信息）。
#[derive(Debug, Default)]
pub struct RenderFeedback {
    /// 吸收后的滚动状态。
    pub scroll: ChatScroll,
    /// 可点击内容（工具卡/thinking/skill）绝对屏行命中区间。
    pub hits: Vec<crate::app::wrap::Hit>,
    /// 消息区上帧布局（滚动条列命中判定）。
    pub chat_area: ratatui::layout::Rect,
    /// 附件条 `✕` 删除钮命中矩形（渲染期按 unicode-width 算出）。
    pub attachment_hits: Vec<crate::app::attachment::AttachmentHit>,
    /// 附件条上帧布局（无附件时为 0 尺寸矩形）。
    pub attachment_area: ratatui::layout::Rect,
}

/// 附件条单行布局产物（纯函数产物，便于无 TTY 单测）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttachmentStripRow {
    /// 该行文本（项间两空格；溢出时末行带 `… N more`）。
    pub text: String,
    /// 该行内各个 `✕` 的相对列区间与附件标识：`(x0, x1, id)`（x1 独占）。
    pub hits: Vec<(u16, u16, u64)>,
}

/// 计算附件条布局：每张一项 `[i] <ext> <WxH|-> <size> ✕`，项间两空格，
/// 最多 2 行；超出时末行追加 `… N more`。
///
/// 输入: attachments — 当前附件（顺序即附件条顺序）；width — 可用显示列宽；
/// 输出: 行列表（空附件 → 空 vec，占 0 行）；每行含文本与该行 `✕` 列区间
pub(crate) fn attachment_strip_rows(
    attachments: &[crate::app::attachment::Attachment],
    width: u16,
) -> Vec<AttachmentStripRow> {
    if attachments.is_empty() {
        return Vec::new();
    }
    let max_width = width.max(1) as usize;
    let mut rows: Vec<AttachmentStripRow> = Vec::new();
    let mut cur = AttachmentStripRow { text: String::new(), hits: Vec::new() };
    let mut overflow = 0usize;
    for (idx, att) in attachments.iter().enumerate() {
        let dims = att.dimensions_label().unwrap_or_else(|| "-".to_string());
        let label = format!(
            "[{}] {} {} {} ✕",
            idx + 1,
            att.ext_label(),
            dims,
            att.size_label()
        );
        let sep = if cur.text.is_empty() { 0 } else { 2 };
        let cur_w = UnicodeWidthStr::width(cur.text.as_str());
        let label_w = UnicodeWidthStr::width(label.as_str());
        if !cur.text.is_empty() && cur_w + sep + label_w > max_width {
            rows.push(std::mem::replace(
                &mut cur,
                AttachmentStripRow { text: String::new(), hits: Vec::new() },
            ));
            if rows.len() >= 2 {
                overflow = attachments.len() - idx;
                break;
            }
        }
        let sep = if cur.text.is_empty() { 0 } else { 2 };
        let start = UnicodeWidthStr::width(cur.text.as_str()) + sep;
        if sep > 0 {
            cur.text.push_str("  ");
        }
        // `✕` 是 label 的末字符（显示宽 1）：命中列 = 起点 + label 宽 - 1
        let x = start + label_w.saturating_sub(1);
        cur.text.push_str(&label);
        cur.hits.push((x as u16, (x + 1) as u16, att.id));
    }
    if overflow > 0 {
        if let Some(last) = rows.last_mut() {
            last.text.push_str(&format!(" … {overflow} more"));
        }
    } else {
        rows.push(cur);
    }
    rows
}

/// 从不可变状态渲染一帧（含浮层）。
///
/// 输入: frame — ratatui 帧；state — 会话状态（消费脏标记，&mut 供
///       `take_dirty`）；ui — 一帧的 UI 附加输入；cache — 条目级布局
///       缓存（增量重排，design D1/D7）
/// 输出: [`RenderFeedback`]：滚动状态 / 聊天区命中 / 消息区矩形 / 附件条
///       命中与矩形（渲染端回写）；副作用为绘制整帧
pub fn render(
    frame: &mut Frame,
    state: &mut SessionState,
    ui: &ViewUi<'_>,
    cache: &mut LayoutCache,
    previews: Option<&crate::app::PreviewCtx<'_>>,
) -> RenderFeedback {
    let area = frame.area();
    let queue = queue_lines(state, ui.local_queue);
    let queue_h = queue.len() as u16;
    // widget 区含 TOP 边框/标题行，非空时多占 1 行。
    let widget_h = if ui.widget_lines.is_empty() {
        0
    } else {
        ui.widget_lines.len() as u16 + 1
    };
    // 附件条（无附件不占行；最多 2 行）。
    let strip_rows = attachment_strip_rows(ui.attachments, area.width);
    let attachment_h = strip_rows.len() as u16;
    let editor_h = editor_height(ui.input_lines.max(1));
    let completion_h = ui.completion.map(completion_height).unwrap_or(0);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),            // header/status
            Constraint::Min(1),               // chat
            Constraint::Length(queue_h),      // queue strip（空队列不占行）
            Constraint::Length(widget_h),     // extension widget（未设置不占行）
            Constraint::Length(attachment_h), // 附件条（无附件不占行）
            Constraint::Length(editor_h),     // input（随行数增长，上限 8）
            Constraint::Length(completion_h), // 斜杠补全菜单（关闭时 0）
        ])
        .split(area);

    render_header(frame, chunks[0], state, ui);
    let (scroll, hits) = render_chat(
        frame,
        chunks[1],
        state,
        ui.flags,
        ui.scroll,
        ui.tool_expanded,
        ui.thinking_overrides,
        ui.skill_overrides,
        ui.scrollbar,
        &ui.theme,
        cache,
        previews,
    );
    if queue_h > 0 {
        frame.render_widget(
            Paragraph::new(queue).style(Style::default().fg(Color::DarkGray)),
            chunks[2],
        );
    }
    if widget_h > 0 {
        let widget: Vec<Line> = ui
            .widget_lines
            .iter()
            .map(|l| Line::from(l.clone()))
            .collect();
        frame.render_widget(
            Paragraph::new(widget)
                .style(Style::default().fg(Color::Cyan))
                .block(Block::default().borders(Borders::TOP).title(" widget ")),
            chunks[3],
        );
    }
    // 附件条渲染 + `✕` 命中回写（绝对屏行 = 区域 y + 行号）。
    let strip_area = chunks[4];
    let mut attachment_hits = Vec::new();
    if attachment_h > 0 {
        let lines: Vec<Line> = strip_rows
            .iter()
            .map(|r| Line::from(Span::raw(r.text.clone())))
            .collect();
        frame.render_widget(
            Paragraph::new(lines).style(Style::default().fg(Color::Gray)),
            strip_area,
        );
        for (row_idx, row) in strip_rows.iter().enumerate() {
            let y = strip_area.y.saturating_add(row_idx as u16);
            for &(x0, x1, id) in &row.hits {
                attachment_hits.push(crate::app::attachment::AttachmentHit {
                    x0: strip_area.x.saturating_add(x0),
                    x1: strip_area.x.saturating_add(x1),
                    y,
                    id,
                });
            }
        }
    }
    // 浮层打开时隐藏终端光标（避免光标漂在浮层上）
    let editor_ui = ViewUi {
        wait_id: None,
        input_cursor: if ui.overlay.is_some() {
            None
        } else {
            ui.input_cursor
        },
        ..ViewUi {
            wait_id: None,
            input: ui.input,
            input_lines: ui.input_lines,
            input_cursor: ui.input_cursor,
            notice: ui.notice,
            status_text: ui.status_text,
            widget_lines: ui.widget_lines,
            flags: ui.flags,
            overlay: ui.overlay,
            current_session: ui.current_session,
            local_queue: ui.local_queue,
            attachments: ui.attachments,
            completion: ui.completion,
            scroll: ui.scroll,
            tool_expanded: ui.tool_expanded,
            thinking_overrides: ui.thinking_overrides,
            skill_overrides: ui.skill_overrides,
            scrollbar: ui.scrollbar,
            theme: ui.theme.clone(),
        }
    };
    render_editor(frame, chunks[5], &editor_ui, state.phase);
    if let (Some(comp), Some(area)) = (ui.completion, chunks.get(6)) {
        render_completion(frame, *area, comp);
    }

    if let Some(overlay) = ui.overlay {
        crate::app::overlay::render_overlay(frame, overlay, ui.current_session);
    }
    RenderFeedback {
        scroll,
        hits,
        chat_area: chunks[1],
        attachment_hits,
        attachment_area: strip_area,
    }
}

/// 反视频：对 buffer 中选区范围加 REVERSED 修饰（add-select-to-copy
/// design D3——pi paint 后 ANSI `[7m` 等价：**属性级反转**——对 default
/// 色文本同样可见（值交换对 default 无效）、其余样式保留；宽字符双格
/// 一并处理）。
///
/// 输入: buffer — 整帧缓冲；start/end — exclusive 边界（绝对屏行, 显示列）；
///       scroll_top — 上帧视口首行（绝对行 → 屏幕行换算）；area — 消息区
/// 输出: 无返回值；副作用为范围内 cell 加 REVERSED（越界裁剪）
pub fn paint_selection(
    buffer: &mut ratatui::buffer::Buffer,
    start: (usize, u16),
    end: (usize, u16),
    scroll_top: usize,
    area: ratatui::layout::Rect,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let area_bottom = area.y.saturating_add(area.height);
    for abs_row in start.0..=end.0 {
        if abs_row < scroll_top {
            continue;
        }
        let sy = area.y + (abs_row - scroll_top) as u16;
        if sy >= area_bottom {
            break;
        }
        let mut c0 = if abs_row == start.0 { start.1 } else { 0 };
        let mut c1 = if abs_row == end.0 { end.1 } else { area.width };
        c0 = c0.min(area.width);
        c1 = c1.min(area.width);
        // 宽字符边界吸附（与提取同一语义，pi getSelectionColumns 同式）：
        // 起点落在续格（宽字后半）→ 回退到字格；终点 exclusive 落在续格 →
        // 扩一格纳入整字——否则半字反色。
        while c0 > 0 && buffer[(area.x + c0, sy)].symbol().is_empty() {
            c0 -= 1;
        }
        if c1 < area.width && buffer[(area.x + c1, sy)].symbol().is_empty() {
            c1 += 1;
        }
        for cx in c0..c1 {
            let x = area.x + cx;
            let cell = &mut buffer[(x, sy)];
            // 属性级反转（= [7m）：fg/bg 值不动——default 色文本才可见
            cell.set_style(Style::default().add_modifier(Modifier::REVERSED));
        }
    }
}

/// 构建队列带行：`[steer]`/`[queue]` 前缀，最多 2 行，超出显示 `…N more`；
/// 内容队列全空而探活计数 >0 时以 `…N pending` 计数行呈现
/// （fix-host-restore-entry 5.2）。
///
/// 输入: state — 含 steering/follow_up 队列与 pending_count 的会话状态；
///       local_queue — 本地压缩排队文本
/// 输出: 无内容且无计数返回空 vec（不占布局行）；计数行只在内容全空
///       且计数 >0 时出现（内容非空时内容行为准）
pub(crate) fn queue_lines(
    state: &SessionState,
    local_queue: &[crate::app::attachment::QueuedMessage],
) -> Vec<Line<'static>> {
    let mut items: Vec<String> = Vec::new();
    for queued in local_queue {
        let mut label = format!("[queued] {}", queued.text);
        if !queued.images.is_empty() {
            label.push_str(&format!(" [+{} img]", queued.images.len()));
        }
        items.push(label);
    }
    for text in &state.steering_queue {
        items.push(format!("[steer] {text}"));
    }
    for text in &state.follow_up_queue {
        items.push(format!("[queue] {text}"));
    }
    if items.is_empty() {
        // 探活计数（spec: 队列条可见）：内容未达时以计数呈现；
        // queue_update 到达后内容为真相（非空 → 内容行；空 → 计数已归零）。
        if state.pending_count > 0 {
            return vec![Line::from(Span::styled(
                format!("… {} pending", state.pending_count),
                Style::default().fg(Color::DarkGray),
            ))];
        }
        return Vec::new();
    }
    let total = items.len();
    let max_lines = 2;
    let mut lines: Vec<Line> = items
        .into_iter()
        .take(max_lines)
        .map(|t| Line::from(Span::raw(t)))
        .collect();
    if total > max_lines {
        lines.push(Line::from(Span::styled(
            format!("… {} more", total - max_lines),
            Style::default().fg(Color::DarkGray),
        )));
    }
    lines
}

/// token 数千分位缩写：999→"999"、1234→"1.2k"、1_500_000→"1.5M"。
///
/// 输入: n — token 计数
/// 输出: 紧凑表示字符串
fn fmt_tokens(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{}.{}k", n / 1000, (n % 1000) / 100),
        _ => format!("{}.{}M", n / 1_000_000, (n % 1_000_000) / 100_000),
    }
}

/// 费用格式化：0/缺失不显示；<1 保留 3 位小数（$0.004）；≥1 保留 2 位（$1.23）。
///
/// 输入: total — 总费用（美元）
/// 输出: Some("$x…")；为 0 时 None（优雅降级，不显示误导值）
fn fmt_cost(total: f64) -> Option<String> {
    if total <= 0.0 {
        return None;
    }
    if total < 1.0 {
        Some(format!("${total:.3}"))
    } else {
        Some(format!("${total:.2}"))
    }
}

/// 最近一次 usage 的缓存命中率（百分比）：
/// `cacheRead/(input+cacheRead+cacheWrite)`。
///
/// 输入: usage — 最近一次请求的用量快照（可空）
/// 输出: Some(百分比)；usage 缺失或 prompt token 总量为 0 时 None（隐藏 CH%）
fn cache_hit_rate(usage: Option<&Usage>) -> Option<f64> {
    let usage = usage?;
    let prompt = usage.input + usage.cache_read + usage.cache_write;
    if prompt == 0 {
        return None;
    }
    Some(usage.cache_read as f64 / prompt as f64 * 100.0)
}

/// 累计用量组 span：`↑1.2k ↓340 R8k W0` + 可选累计费用。
///
/// 输入: stats — get_session_stats 快照
/// 输出: 一个可拼入状态行的 span 组（同一组内空格分隔；费用为 0 时省略）
fn cumulative_spans(stats: &StatsSnapshot) -> Vec<Span<'static>> {
    let mut spans = vec![Span::styled(
        format!(
            "↑{} ↓{} R{} W{}",
            fmt_tokens(stats.input),
            fmt_tokens(stats.output),
            fmt_tokens(stats.cache_read),
            fmt_tokens(stats.cache_write)
        ),
        Style::default().fg(Color::DarkGray),
    )];
    if let Some(cost) = fmt_cost(stats.cost_total) {
        spans.push(Span::styled(
            format!(" {cost}"),
            Style::default().fg(Color::Green),
        ));
    }
    spans
}

/// 上下文档 span：`45.2%/1.0M`（或 `?/1.0M`）+ 可选 ` (auto)`。
///
/// 输入: context — 上下文用量（窗口 + 百分比）；auto — 自动压缩开关
/// 输出: Some(带色 span)；百分比 >90 红、>70 黄（`percent=None` 不着色）；
///       未知百分比显示 `?`；`auto == Some(true)` 时追加 ` (auto)`
fn context_span(context: &ContextUsage, auto: Option<bool>) -> Span<'static> {
    let auto_suffix = if auto == Some(true) { " (auto)" } else { "" };
    let window = fmt_tokens(context.window);
    // 压缩后尚无新响应：pi 同款降级为 `?/<window>`（不带百分号）。
    let text = match context.percent {
        Some(p) => format!("{p:.1}%/{window}{auto_suffix}"),
        None => format!("?/{window}{auto_suffix}"),
    };
    let color = match context.percent {
        Some(p) if p > 90.0 => Some(Color::Red),
        Some(p) if p > 70.0 => Some(Color::Yellow),
        _ => None,
    };
    let style = match color {
        Some(c) => Style::default().fg(c),
        None => Style::default(),
    };
    Span::styled(text, style)
}

/// 状态行用量段装配（累计 totals · CH% · 上下文档）。
///
/// 输入: state — 会话状态（`stats` 快照、`usage`、`auto_compaction`）
/// 输出: 可拼入状态行的 span 序列（组间双空格、尾随双空格）：
///       累计段仅 `stats` 到达时产出，CH% 仅 usage 到达时产出（两路独立），
///       上下文档仅 `stats.context` 存在时产出；全缺时返回空（整段隐藏）
fn header_usage_spans(state: &SessionState) -> Vec<Span<'static>> {
    let mut groups: Vec<Vec<Span<'static>>> = Vec::new();
    if let Some(stats) = &state.stats {
        groups.push(cumulative_spans(stats));
    }
    if let Some(rate) = cache_hit_rate(state.usage.as_ref()) {
        groups.push(vec![Span::styled(
            format!("CH{rate:.1}%"),
            Style::default().fg(Color::DarkGray),
        )]);
    }
    if let Some(context) = state.stats.as_ref().and_then(|s| s.context.as_ref()) {
        groups.push(vec![context_span(context, state.auto_compaction)]);
    }
    let mut spans = Vec::new();
    for (i, group) in groups.into_iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("  "));
        }
        spans.extend(group);
    }
    if !spans.is_empty() {
        spans.push(Span::raw("  "));
    }
    spans
}

/// 状态行内容装配（纯函数，task 5.3——ratatui 与 GPUI 双前端共源）。
///
/// 输入: state — 会话状态；notice — 瞬时提示（可空）；status_text —
///       setStatus 状态段文本（可空，可含 ANSI 转义）；width — 区域宽度；
/// 输出: 单条 ratatui 逻辑行（phase · 会话名 · thinking · model · 用量/
///       费用 · 状态文本 · 提示）。状态段经 ANSI 解析保色且零转义残留，
///       并按剩余可见宽度截断（加省略标记）；提示按 width 截断；整体由
///       渲染端裁剪。
pub(crate) fn header_line(
    state: &SessionState,
    wait_id: Option<&str>,
    notice: Option<(&str, Color)>,
    status_text: Option<&str>,
    width: u16,
) -> Line<'static> {
    // 等待 ⊥ 相位（design D7）：流式优先显示流式，空闲才轮到等待标识。
    let (phase_label, color) = match state.phase {
        Phase::Streaming => ("● streaming".to_string(), Color::Yellow),
        Phase::Idle => match wait_id {
            Some(id) => (format!("◐ waiting {id}"), Color::Yellow),
            None => ("○ idle".to_string(), Color::Green),
        },
    };
    let mut spans = vec![
        Span::styled(phase_label, Style::default().fg(color).add_modifier(Modifier::BOLD)),
        Span::raw("  "),
    ];
    if let Some(name) = &state.session_name {
        spans.push(Span::styled(
            format!("{name}  "),
            Style::default().fg(Color::Cyan),
        ));
    }
    if let Some(level) = &state.thinking_level {
        spans.push(Span::raw(format!("thinking:{level}  ")));
    }
    if let Some(model) = &state.model {
        spans.push(Span::styled(
            format!("model:{model}  "),
            Style::default().fg(Color::Magenta),
        ));
    }
    // 用量段（累计 totals · CH% · 上下文档）——数据全缺时整段不产出。
    spans.extend(header_usage_spans(state));
    if let Some(text) = status_text {
        // 状态段：先按剩余可见宽度预算（design D4），再解析 ANSI 保色、
        // 剔除转义残留，前后各留一列空格（沿用原 " {text} " 呼吸感）。
        let used: usize = spans.iter().map(|s| s.width()).sum();
        let remaining = (width as usize).saturating_sub(used);
        if remaining > 0 {
            let mut segs = vec![Span::raw(" ")];
            segs.extend(crate::app::ansi::parse_ansi_spans(text, Style::default()));
            segs.push(Span::raw(" "));
            spans.extend(truncate_spans(segs, remaining));
        }
    }
    if let Some((text, color)) = notice {
        spans.push(Span::styled(
            truncate(text, width as usize),
            Style::default().fg(color),
        ));
    }
    Line::from(spans)
}

/// 状态行渲染：phase · 会话名 · 模型 · thinking · 用量/费用 · 瞬时提示。
///
/// 输入: frame — ratatui 帧；area — 状态行区域；state — 会话状态；
///       notice — 瞬时提示（可空）
/// 输出: 无返回值；副作用为向帧写入状态行（内容由 [`header_line`] 装配）
fn render_header(frame: &mut Frame, area: ratatui::layout::Rect, state: &SessionState, ui: &ViewUi<'_>) {
    let line = header_line(state, ui.wait_id, ui.notice, ui.status_text, area.width);
    frame.render_widget(Paragraph::new(line), area);
}

/// 渲染消息区（滚动窗口）。
///
/// 输入:
///   frame  — ratatui 帧
///   area   — 消息区矩形（三分区布局的 Min(1) 块）
///   state  — 会话状态（消费脏标记；条目排版由 cache 增量产出）
///   flags  — thinking/工具展开偏好
///   scroll — 当前滚动状态（following 贴底 / 钉住开窗）
///   tool_expanded — 单卡展开覆盖表（None=无覆盖，design D1）
///   thinking_overrides — thinking 单块覆盖（None=无覆盖，design D3）
///   skill_overrides — skill 单块覆盖（None=无覆盖，跟随全局）
///   cache — 条目级布局缓存（design D1/D2/D7；refresh + 分块借出）
///   previews — edit 预览上下文（task3.3；None=无预览，测试/oracle 路径）
/// 输出: `(吸收后的 ChatScroll, Vec<Hit>)`——前者为窗口首行/贴底判定/
///       视口高回写，后者为可点击内容绝对屏行命中区间（design D1/D2）；
///       副作用为在 area 上绘制消息区
// 参：frame/area/state/flags/scroll/tool_expanded/thinking_overrides/
// skill_overrides/scrollbar/cache —— 逐参语义直白优于打包结构（design D5 取舍）。
#[allow(clippy::too_many_arguments)]
fn render_chat(
    frame: &mut Frame,
    area: ratatui::layout::Rect,
    state: &mut SessionState,
    flags: RenderFlags,
    scroll: ChatScroll,
    tool_expanded: Option<&std::collections::HashMap<String, bool>>,
    thinking_overrides: Option<&std::collections::HashMap<usize, bool>>,
    skill_overrides: Option<&std::collections::HashMap<usize, bool>>,
    scrollbar: Option<crate::app::wrap::ScrollbarOverlay>,
    theme: &crate::app::theme::TuiTheme,
    cache: &mut LayoutCache,
    previews: Option<&crate::app::PreviewCtx<'_>>,
) -> (ChatScroll, Vec<crate::app::wrap::Hit>) {
    let empty = std::collections::HashMap::new();
    let overrides = tool_expanded.unwrap_or(&empty);
    let empty_t = std::collections::HashMap::new();
    let thinking = thinking_overrides.unwrap_or(&empty_t);
    let empty_skill = std::collections::HashMap::new();
    let skill = skill_overrides.unwrap_or(&empty_skill);
    // 分段计量（render_probe）：布局/wrap/paint 分段（高亮/工具卡/wrap 计数
    // 段由各模块内部计入，均落在布局段内）。
    let seg_t0 = std::time::Instant::now();
    // 条目级布局缓存（design D1/D2/D7）：增量重排 + 易失尾常新。
    cache.refresh_ctx_with_skill(
        state,
        flags,
        overrides,
        thinking,
        skill,
        theme,
        area.width,
        previews,
    );
    let seg_t1 = std::time::Instant::now();
    crate::app::render_probe::record_layout(seg_t1.duration_since(seg_t0).as_nanos() as u64);
    // 分块借出给 wrap（避免全文拼装克隆；与全量路径逐字节一致）。
    let chunks = cache.chunks();
    // 自行换行后按滚动状态开窗口：ratatui 的 Wrap+scroll 偏移按换行后行数
    // 计，我们无法精确预知，会导致最新内容被挤出视口（见 wrap 模块说明）。
    let (wrapped, next, hits) = wrap_for_viewport_windowed(
        &chunks,
        area.width,
        area.height,
        &scroll,
        scrollbar,
        theme,
    );
    let seg_t2 = std::time::Instant::now();
    crate::app::render_probe::record_wrap(seg_t2.duration_since(seg_t1).as_nanos() as u64);
    let paragraph = Paragraph::new(wrapped);
    frame.render_widget(paragraph.block(Block::default().borders(Borders::NONE)), area);
    crate::app::render_probe::record_paint(
        std::time::Instant::now().duration_since(seg_t2).as_nanos() as u64,
    );
    (next, hits)
}

/// 输入区标题提示（按会话相位；ratatui/GPUI 双前端共源，task 5.4）。
///
/// 输入: phase — 会话相位；输出: 边框标题中的键位提示文本。
pub(crate) fn editor_hint(phase: Phase) -> &'static str {
    match phase {
        Phase::Streaming => "esc: abort",
        Phase::Idle => "enter: send · ctrl+d: quit",
    }
}

/// 输入区占位文本（ratatui/GPUI 双前端共源，`add-host-session-api` 2.3）。
///
/// 功能: 按「等待 / 业务接管 / 空闲」三态给出输入区占位串；等待优先于
///       接管（二者同时存在时呈现等待占位，与闸门黄条的优先级一致）。
/// 输入: wait_active — 会话是否处于等待；locked — 宿主是否已接管输入
/// 输出: Some(占位串) = 需显示；None = 空闲（沿用现状：无占位）
// 产线唯一调用方在 `gpui-support` 特性内；默认构建仅测试使用，故按特性门控
// 降级告警，而不是改成 `pub` 放大可见面。
#[cfg_attr(not(feature = "gpui-support"), allow(dead_code))]
pub(crate) const fn input_placeholder(wait_active: bool, locked: bool) -> Option<&'static str> {
    if wait_active {
        Some("等待反馈中…")
    } else if locked {
        Some("由业务接管中…")
    } else {
        None
    }
}

/// 输入区总高（含上下边框；随行数增长、上限 8——ratatui/GPUI 双前端共源，
/// task 5.4）。
///
/// 输入: lines — 编辑器逻辑行数（0 视为 1）；
/// 输出: 总行数（3..=8；`(行数+2).clamp(3,8)`）。
pub(crate) fn editor_height(lines: usize) -> u16 {
    (lines as u16 + 2).clamp(3, 8)
}

/// 补全菜单同时可见上限（对齐 pi autocompleteMaxVisible 默认 5）。
pub(crate) const COMPLETION_MAX_VISIBLE: usize = 5;

/// 补全菜单占高：可见条目 + 超限时的 `(i/n)` 计数行。
///
/// 输入: comp — 补全状态（打开时有候选）
/// 输出: 菜单行数（关闭/空候选为 0）
pub(crate) fn completion_height(comp: &crate::app::autocomplete::CompletionState) -> u16 {
    if !comp.open || comp.items.is_empty() {
        return 0;
    }
    let shown = comp.items.len().min(COMPLETION_MAX_VISIBLE);
    let count = usize::from(comp.items.len() > COMPLETION_MAX_VISIBLE);
    (shown + count) as u16
}

/// 渲染补全菜单（输入框正下方）：滚动窗口保证选中可见、选中行高亮、
/// 描述列弱化、超限显示 `(当前/总数)` 计数（spec：菜单渲染与预选）。
///
/// 输入: frame — ratatui 帧；area — 菜单区域；comp — 补全状态
/// 输出: 无返回值；副作用为绘制菜单
fn render_completion(frame: &mut Frame, area: ratatui::layout::Rect, comp: &crate::app::autocomplete::CompletionState) {
    let total = comp.items.len();
    if !comp.open || total == 0 || area.height == 0 {
        return;
    }
    let max = COMPLETION_MAX_VISIBLE.min(area.height as usize);
    // 滚动窗口：选中项始终可见（靠近底部时上移窗口）
    let start = comp.selected.saturating_sub(max - 1).min(total.saturating_sub(max));
    let width = area.width as usize;
    let name_w = 15; // scoped-models(13)+2 对齐列
    let mut lines: Vec<Line> = Vec::new();
    for (offset, item) in comp.items[start..].iter().take(max).enumerate() {
        let idx = start + offset;
        let selected = idx == comp.selected;
        let base = if selected {
            Style::default().fg(Color::Black).bg(Color::Cyan)
        } else {
            Style::default()
        };
        let name_raw = if item.label.is_empty() { &item.value } else { &item.label };
        let name = format!("{:<name_w$}", truncate(name_raw, name_w), name_w = name_w);
        let mut spans = vec![Span::styled(name, base)];
        if let Some(desc) = &item.description {
            let room = width.saturating_sub(name_w + 1);
            if room > 0 {
                let desc_style = if selected {
                    base
                } else {
                    Style::default().fg(Color::DarkGray)
                };
                spans.push(Span::styled(truncate(desc, room), desc_style));
            }
        }
        lines.push(Line::from(spans));
    }
    if total > max {
        lines.push(Line::from(Span::styled(
            format!(" ({}/{})", comp.selected + 1, total),
            Style::default().fg(Color::DarkGray),
        )));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

/// 按显示列跳过并截取一行文本（宽字符不切断）。
///
/// 输入: line — 源行（不含换行）；skip_w — 起始显示列偏移（格）；
///       take_w — 最多保留的显示格数
/// 输出: (片段, 片段实际起始显示列)。跳过仅丢弃"整字结束列 ≤ skip_w"的
///       字符，跨偏移点的宽字符整字保留（起始列可能小于 skip_w）；截取按
///       累计显示宽 ≤ take_w 停止，不会留下半个宽字符；纯 ASCII 下退化为
///       原来的 skip/take 字符数语义
pub(crate) fn slice_display(line: &str, skip_w: usize, take_w: usize) -> (String, usize) {
    let mut out = String::new();
    let mut start = 0usize; // 片段实际起始显示列（跨偏移宽字符时 < skip_w）
    let mut pos = 0usize; // 当前字符起始显示列
    let mut taken = 0usize; // 已保留的显示宽
    let mut started = false;
    for ch in line.chars() {
        let w = ch.width().unwrap_or(0).max(1);
        if !started {
            if pos + w <= skip_w {
                pos += w;
                continue;
            }
            started = true;
            start = pos;
        }
        if taken + w > take_w {
            break;
        }
        taken += w;
        out.push(ch);
        pos += w;
    }
    (out, start)
}

/// 渲染输入框：多行文本 + 滚动偏移（保证光标可见）+ 终端光标定位。
///
/// 输入: frame — ratatui 帧；area — 输入框区域；ui — 视图输入（文本/行数/光标）；
///       phase — 会话状态（决定边框提示）
/// 输出: 无返回值；副作用为绘制输入框与（光标未隐藏时）设置终端光标
fn render_editor(frame: &mut Frame, area: ratatui::layout::Rect, ui: &ViewUi<'_>, phase: Phase) {
    let hint = editor_hint(phase);
    // bash 模式提示：输入以 ! 起始时边框变黄（对齐 pi getBashModeBorderColor 语义）
    let bash_mode = ui.input.trim_start().starts_with('!');
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(if bash_mode {
            Style::default().fg(Color::Yellow)
        } else {
            Style::default()
        })
        .title(format!(" input ({hint}) "));

    // 可视内部区与滚动偏移（水平+垂直，保证光标列/行可见）
    let inner_w = area.width.saturating_sub(2) as usize;
    let inner_h = area.height.saturating_sub(2) as usize;
    let (cur_row, cur_col) = ui.input_cursor.unwrap_or((0, 0));
    let row_off = (cur_row + 1).saturating_sub(inner_h);
    // 光标行前缀的显示宽（字符序号 → 格数：全角/emoji 计 2），
    // 滚动偏移与光标定位均按显示列，而非字符序号（宽字符行否则光标左偏）
    let cursor_line = ui.input.split('\n').nth(cur_row).unwrap_or("");
    let prefix_w: usize = cursor_line
        .chars()
        .take(cur_col)
        .map(|c| c.width().unwrap_or(0).max(1))
        .sum();
    let col_off = (prefix_w + 1).saturating_sub(inner_w);
    let visible: Vec<Line> = ui
        .input
        .split('\n')
        .skip(row_off)
        .take(inner_h.max(1))
        .map(|l| Line::from(slice_display(l, col_off, inner_w).0))
        .collect();
    frame.render_widget(Paragraph::new(visible).block(block), area);

    // 终端光标定位（浮层打开时 input_cursor=None → 不设置）
    if ui.input_cursor.is_some() && inner_w > 0 && area.height >= 2 {
        // 格列 = 前缀显示宽 − 实际滚动起始列（跨偏移宽字符整字保留时起始列前移）
        let start_w = slice_display(cursor_line, col_off, inner_w).1;
        let cx = area.x + 1 + (prefix_w.saturating_sub(start_w)) as u16;
        let cy = area.y + 1 + (cur_row.saturating_sub(row_off)) as u16;
        frame.set_cursor_position((cx.min(area.x + area.width - 2), cy));
    }
}

fn truncate(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let taken: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{taken}…")
    }
}

/// 瞬时提示单行化（GPUI 状态行右槽用，纯函数）。
///
/// 功能: 把含换行的提示折叠为单行再按显示宽度截断——逐行 trim 后以
///       单个空格衔接（`\r\n`、`\n`、空行一律覆盖），然后按 cell 宽度
///       （unicode-width，CJK 按 2 计）截到 `max_w`，超宽时留 1 列给 `…`；
/// 输入: text — 提示原文（可含任意换行与首尾空白）；max_w — 可用显示
///       宽度（cell 列数；0 = 不显示）；
/// 输出: 单行且不含任何换行的字符串，显示宽度 ≤ `max_w`；空输入与全
///       空白输入返回空串，恰在预算内的文本原样返回（不加省略标记）。
#[allow(dead_code)] // 默认构建无调用方（GPUI 状态行右槽，fix-gpui-notice-status-height）
pub(crate) fn notice_single_line(text: &str, max_w: usize) -> String {
    if max_w == 0 {
        return String::new();
    }
    let flat = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if flat.is_empty() {
        return String::new();
    }
    if flat.width() <= max_w {
        return flat;
    }
    // 超宽：留 1 列给省略标记，按显示宽度取前缀（宽字符不越界）。
    let budget = max_w - 1;
    let mut taken = String::new();
    let mut used = 0usize;
    for ch in flat.chars() {
        let cw = ch.width().unwrap_or(0);
        if used + cw > budget {
            break;
        }
        used += cw;
        taken.push(ch);
    }
    format!("{taken}…")
}

/// 按可见宽度截断 Span 序列（design D4——纯函数，转义残留不占预算）。
///
/// 输入: spans — 已解析的样式段序列（内容可含任意可见文本）；max — 可用
///       显示宽度（cell 列数；0 = 不显示）。
/// 输出: 截断后的段序列：总可见宽度 <= max；发生截断时在截断处追加省略
///       标记 "…"（占 1 列，含在 max 内）并保留被截段的样式；无需截断时
///       原样返回。零宽字符（U+200B 等）宽度为 0，不占预算也不被计入。
fn truncate_spans(spans: Vec<Span<'static>>, max: usize) -> Vec<Span<'static>> {
    if max == 0 {
        return Vec::new();
    }
    let total: usize = spans.iter().map(|s| s.width()).sum();
    if total <= max {
        return spans;
    }
    let budget = max - 1; // 留一列给省略标记
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    for span in spans {
        let w = span.width();
        if used + w <= budget {
            used += w;
            out.push(span);
            continue;
        }
        // 放不下：取该段可见前缀补满预算，再接省略标记（沿用被截段样式）。
        let remain = budget - used;
        let mut taken = String::new();
        let mut taken_w = 0usize;
        for ch in span.content.chars() {
            let cw = ch.width().unwrap_or(0);
            if taken_w + cw > remain {
                break;
            }
            taken_w += cw;
            taken.push(ch);
        }
        if !taken.is_empty() {
            out.push(Span::styled(taken, span.style));
        }
        out.push(Span::styled("…", span.style));
        return out;
    }
    // total > max 保证循环内必命中截断分支；此处为零宽段边界的防御性收尾。
    out.push(Span::styled("…", Style::default()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_respects_width_and_never_panics() {
        assert_eq!(truncate("", 10), "");
        assert_eq!(truncate("abc", 10), "abc");
        assert_eq!(truncate("abcdef", 3), "ab…");
        assert_eq!(truncate("abcdef", 0), "");
        // CJK-safe: no panic, respects char boundaries
        assert_eq!(truncate("中文测试", 3), "中文…");
    }

    /// 输入区占位三态（`add-host-session-api` 2.3）：等待 / 接管 / 空闲；
    /// 二者同时存在时等待优先（与闸门黄条的优先级一致）。
    #[test]
    fn input_placeholder_three_states_and_precedence() {
        // 空闲：沿用现状，无占位
        assert_eq!(input_placeholder(false, false), None);
        // 等待
        assert_eq!(input_placeholder(true, false), Some("等待反馈中…"));
        // 接管
        assert_eq!(input_placeholder(false, true), Some("由业务接管中…"));
        // 二者同时存在 → 至少呈现其一（等待优先）
        assert_eq!(input_placeholder(true, true), Some("等待反馈中…"));
        // 两种占位必须可区分
        assert_ne!(
            input_placeholder(false, true),
            input_placeholder(true, false),
            "接管与等待占位必须不同"
        );
    }

    /// 多行 MCP 警告同形输入折叠为单行（逐行 trim、空格衔接、无换行）。
    #[test]
    fn notice_single_line_folds_newlines_into_one_row() {
        let msg = "MCP servers need attention:\n  alpha: failed: boom\n  beta: needs sign-in\nRun /mcp to fix.";
        let one = notice_single_line(msg, 200);
        assert!(!one.contains('\n'), "不应残留换行: {one:?}");
        assert!(
            one.starts_with("MCP servers need attention: alpha: failed: boom"),
            "逐行 trim 后空格衔接: {one:?}"
        );
        assert!(one.ends_with("Run /mcp to fix."), "尾行须保留: {one:?}");
        // 未超预算：原样（只折叠），不加省略标记
        assert!(!one.ends_with('…'), "未超预算不截断: {one:?}");
    }

    /// 超宽按显示宽度截断：`…` 占 1 列、CJK 不越界、总宽 ≤ max_w。
    #[test]
    fn notice_single_line_truncates_by_display_width() {
        let long = "x".repeat(80);
        let cut = notice_single_line(&long, 20);
        assert!(cut.ends_with('…'), "截断处应有省略标记: {cut:?}");
        assert!(
            unicode_width::UnicodeWidthStr::width(cut.as_str()) <= 20,
            "总显示宽须 ≤ 20: {cut:?}"
        );
        let cjk = notice_single_line("中文提示信息需要截断处理", 8);
        assert!(cjk.ends_with('…'), "CJK 截断应有省略标记: {cjk:?}");
        assert!(
            unicode_width::UnicodeWidthStr::width(cjk.as_str()) <= 8,
            "CJK 总显示宽须 ≤ 8: {cjk:?}"
        );
    }

    /// 边界：\r\n 与孤立 \n、空行/全空白、恰在预算内、max_w=0。
    #[test]
    fn notice_single_line_edge_cases() {
        assert_eq!(notice_single_line("a\r\nb", 10), "a b");
        assert_eq!(notice_single_line("a\nb", 10), "a b");
        assert_eq!(notice_single_line("\n\n  \n", 10), "");
        assert_eq!(notice_single_line("", 10), "");
        // 恰在预算内（5 列）不截断
        assert_eq!(notice_single_line("abcde", 5), "abcde");
        // 超 1 列即截断，省略标记占最后 1 列
        assert_eq!(notice_single_line("abcdef", 5), "abcd…");
        assert_eq!(notice_single_line("anything", 0), "");
    }

    /// 拼接 header_line 全部片段的可见文本（断言用）。
    fn header_visible(line: &Line<'static>) -> String {
        line.spans.iter().map(|s| s.content.to_string()).collect()
    }

    #[test]
    fn header_status_parses_ansi_without_residue_and_keeps_color() {
        let state = SessionState::new();
        let line = header_line(
            &state,
            None,
            None,
            Some("\x1b[38;2;0;255;136m25.0 tok/s\x1b[0m"),
            120,
        );
        let visible = header_visible(&line);
        assert!(visible.contains("25.0 tok/s"), "{visible}");
        assert!(!visible.contains("[38;2;"), "无转义残留: {visible}");
        assert!(!visible.contains('\u{1b}'), "无 ESC 字节: {visible}");
        assert!(
            line.spans
                .iter()
                .any(|s| s.style.fg == Some(Color::Rgb(0, 255, 136))),
            "真彩前景保留"
        );
        // 状态段不再整段套洋红
        assert!(
            !line.spans
                .iter()
                .any(|s| s.style.fg == Some(Color::Magenta) && s.content.contains("25.0")),
            "数值段不应为洋红"
        );
    }

    #[test]
    fn header_status_truncates_by_visible_width() {
        let state = SessionState::new();
        // 可见文本很短但转义很长：不得因转义字符被提前截断（旧 bug）。
        let long_esc = "\x1b[38;2;100;100;100m\u{1b}[2m";
        let status = format!("{long_esc}ok\x1b[0m");
        // width 紧到状态段只剩 8 列：仍应完整显示 "ok" 且无省略标记。
        let used = header_line(&state, None, None, None, 100)
            .spans
            .iter()
            .map(|s| s.width())
            .sum::<usize>();
        let width = (used + 8) as u16;
        let line = header_line(&state, None, None, Some(&status), width);
        let visible = header_visible(&line);
        assert!(visible.contains("ok"), "{visible}");
        assert!(!visible.contains('…'), "可见文本未超宽不应截断: {visible}");

        // 超宽：截断发生在可见文本上，省略标记落在可见文本尾部。
        let long = "x".repeat(80);
        let status = format!("\x1b[38;2;0;255;136m{long}\x1b[0m");
        let line = header_line(&state, None, None, Some(&status), width);
        let visible = header_visible(&line);
        assert!(visible.contains('…'), "超宽应有省略标记: {visible}");
        let status_part = visible.split("cost").last().unwrap_or(&visible);
        assert!(
            status_part.chars().filter(|c| *c == 'x').count() < 80,
            "可见文本被截断: {visible}"
        );
        let total: usize = line.spans.iter().map(|s| s.width()).sum();
        assert!(total <= width as usize, "总宽不超额: {total} > {width}");
    }

    #[test]
    fn header_status_zwsp_not_counted() {
        let state = SessionState::new();
        let line = header_line(&state, None, None, Some("a\u{200b}b"), 120);
        let visible = header_visible(&line);
        assert!(visible.contains("ab"), "{visible}");
        assert!(!visible.contains('\u{200b}'), "ZWSP 被剔除: {visible:?}");
        // ZWSP 不占宽度：可见 "ab" 段宽度为 2
        let ab_width: usize = line
            .spans
            .iter()
            .filter(|s| s.content.contains('a'))
            .map(|s| s.width())
            .sum();
        assert!(ab_width >= 2, "{ab_width}");
    }

    /// 窄宽度降级（add-status-line-context-usage 3.5）：左段满载 + 长提示
    /// 时上下文档不被提示挤出，且整行仍为单条逻辑行（渲染端裁剪单行）。
    #[test]
    fn header_narrow_width_keeps_context_and_single_line() {
        let mut state = SessionState::new();
        state.apply_get_state(&serde_json::json!({
            "model": {"id": "m", "name": "MiMo Pro"},
            "sessionName": "a-rather-long-session-name"
        }));
        state.stats = Some(StatsSnapshot {
            input: 1200,
            output: 340,
            cache_read: 8000,
            cache_write: 12,
            total_tokens: 9552,
            cost_total: 0.012,
            context: Some(ContextUsage {
                window: 1024000,
                percent: Some(45.2),
            }),
        });
        state.usage = Some(Usage {
            input: 0,
            cache_read: 950,
            cache_write: 50,
            ..Default::default()
        });
        let long_notice = "x".repeat(120);
        let line = header_line(&state, None, Some((&long_notice, Color::Red)), None, 60);
        let visible = header_visible(&line);
        // 左段（含上下文档）不被长提示挤出
        assert!(visible.contains("45.2%/1.0M"), "{visible}");
        // 提示按 width 截断（单行、带省略标记）
        assert!(visible.ends_with('…'), "{visible}");
        // 单条逻辑行：无换行符（渲染端裁剪为一行）
        assert!(!visible.contains('\n'), "{visible}");
    }

    /// 状态行等待标识（add-session-wait 4.3）：三种相位/等待组合——
    /// 空闲无等待、空闲等待中、流式（等待不掩盖相位区分）。
    #[test]
    fn header_line_shows_wait_only_when_idle() {
        let mut state = SessionState::new();

        // 1) 空闲无等待 → 照旧 ○ idle
        state.phase = Phase::Idle;
        let line = header_line(&state, None, None, None, 120);
        let visible = header_visible(&line);
        assert!(visible.contains("○ idle"), "{visible}");
        assert!(!visible.contains("waiting"), "无等待不得出现 waiting: {visible}");

        // 2) 空闲且等待 → ◐ waiting <id>（黄、加粗），取代 idle
        let line = header_line(&state, Some("t-42"), None, None, 120);
        let visible = header_visible(&line);
        assert!(visible.contains("◐ waiting t-42"), "{visible}");
        assert!(!visible.contains("○ idle"), "等待取代 idle: {visible}");
        assert_eq!(
            line.spans[0].style.fg,
            Some(Color::Yellow),
            "等待标识为黄"
        );
        assert!(
            line.spans[0].style.add_modifier.contains(Modifier::BOLD),
            "与既有 phase 段同样加粗"
        );

        // 3) 流式优先：等待已置位仍显 streaming（spec: 不掩盖相位区分）
        state.phase = Phase::Streaming;
        let line = header_line(&state, Some("t-42"), None, None, 120);
        let visible = header_visible(&line);
        assert!(visible.contains("● streaming"), "{visible}");
        assert!(!visible.contains("waiting"), "流式时等待不显示: {visible}");
        assert_eq!(line.spans[0].style.fg, Some(Color::Yellow));
    }

    #[test]
    fn truncate_spans_respects_visible_width() {
        // 无需截断：原样返回
        let spans = vec![Span::raw("abc"), Span::raw("de")];
        assert_eq!(truncate_spans(spans.clone(), 5).len(), 2);
        // max=0：不显示
        assert!(truncate_spans(spans.clone(), 0).is_empty());
        // 截断：省略标记占 1 列，总可见宽 <= max，样式保留
        let spans = vec![
            Span::styled("abcdef", Style::default().fg(Color::Red)),
            Span::raw("gh"),
        ];
        let out = truncate_spans(spans, 4);
        let text: String = out.iter().map(|s| s.content.to_string()).collect();
        let width: usize = out.iter().map(|s| s.width()).sum();
        assert_eq!(text, "abc…", "budget = max-1 = 3，取满后接省略标记");
        assert_eq!(width, 4);
        assert_eq!(out[0].style.fg, Some(Color::Red), "被截段样式保留");
        // 段间截断：前段整取、后段前缀补满 budget
        let spans = vec![Span::raw("ab"), Span::raw("cdefgh")];
        let out = truncate_spans(spans, 4);
        let text: String = out.iter().map(|s| s.content.to_string()).collect();
        assert_eq!(text, "abc…");
        // CJK 宽字符不超额
        let spans = vec![Span::raw("中文测试")];
        let out = truncate_spans(spans, 3);
        let width: usize = out.iter().map(|s| s.width()).sum();
        assert!(width <= 3, "{width}");
    }
}

#[cfg(test)]
mod render_tests {
    use super::*;
    use pi_shell_rs::session::SessionState;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use serde_json::json;

    /// 测试渲染入口：保持旧签名（`state: &SessionState`），内部持线程局部
    /// 布局缓存并克隆 state 供 `take_dirty`——克隆态 dirty 恒为非 MAX，
    /// 每次全量重建，输出与全量路径等价；存量用例零改动（遮蔽 super::render）。
    fn render(
        frame: &mut ratatui::Frame,
        state: &SessionState,
        ui: &ViewUi<'_>,
    ) -> RenderFeedback {
        thread_local! {
            static CACHE: std::cell::RefCell<crate::app::layout_cache::LayoutCache> =
                std::cell::RefCell::new(crate::app::layout_cache::LayoutCache::default());
        }
        CACHE.with(|c| {
            let mut state = state.clone();
            super::render(frame, &mut state, ui, &mut c.borrow_mut(), None)
        })
    }

    /// Render the view into a TestBackend buffer and return its text.
    fn render_to_buffer(state: &SessionState, input: &str, w: u16, h: u16) -> String {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let ui = ViewUi {
                    wait_id: None,
                    input,
                    ..ViewUi::default()
                };
                render(frame, state, &ui);
            })
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let mut out = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                out.push_str(buffer[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    fn long_reply_state() -> SessionState {
        let mut s = SessionState::new();
        s.handle(&json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":"give me a long answer"}]}}));
        s.handle(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        let body = "word ".repeat(600) + "TAIL-MARKER-END";
        s.handle(&json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text": body}]}}));
        s
    }

    #[test]
    fn long_reply_tail_visible_in_viewport() {
        let state = long_reply_state();
        let buf = render_to_buffer(&state, "", 60, 20);
        assert!(
            buf.contains("TAIL-MARKER-END"),
            "reply tail must be visible in viewport; got:\n{buf}"
        );
    }

    /// 任务 2.2：render 返回吸收后的滚动状态（following / pinned / 越界三态）。
    #[test]
    fn render_returns_absorbed_scroll_state() {
        let state = long_reply_state();
        let fb = std::cell::Cell::new(RenderFeedback::default());
        let draw_with = |scroll: ChatScroll| {
            let backend = TestBackend::new(40, 12);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal
                .draw(|frame| {
                    let ui = ViewUi {
                        wait_id: None,
                        input: "",
                        scroll,
                        ..ViewUi::default()
                    };
                    fb.set(render(frame, &state, &ui));
                })
                .unwrap();
            fb.take().scroll
        };

        // following 态：贴底、回写视口高（40x12 → chat = 12 − 1 header − 3 editor）
        let following = draw_with(ChatScroll::default());
        assert!(following.following, "following 态渲染后仍贴底");
        assert_eq!(following.viewport, 8, "回写消息区视口高");
        assert!(following.top > 0, "内容溢出时贴底 top 应大于 0");

        // pinned 态（top=0）：视口钉在头部，不恢复跟随
        let pinned = draw_with(ChatScroll {
            content_len: 0,
            top: 0,
            following: false,
            viewport: 0,
        });
        assert!(!pinned.following, "中段维持钉住");
        assert_eq!(pinned.top, 0, "钉住首行回写");

        // stale top 越界：clamp 到底并恢复跟随，首行与贴底态一致
        let stale = draw_with(ChatScroll {
            content_len: 0,
            top: usize::MAX,
            following: false,
            viewport: 0,
        });
        assert!(stale.following, "越界 clamp 到底应恢复跟随");
        assert_eq!(stale.top, following.top, "clamp 到底与贴底首行一致");
    }

    /// 任务 2.3：render 返回的命中区间含已知卡片 kind 与其行区间
    /// （用户行占行 0，卡片从行 1 起；design D1/D2 渲染反馈）。
    #[test]
    fn render_returns_hits_with_kind_and_range() {
        use pi_shell_rs::session::{Block, Entry, ToolExecution, ToolStatus};
        let mut state = SessionState::new();
        state.transcript.push(Entry::User { text: "hi".into() });
        let text: String = (1..=15).map(|i| format!("l{i}\n")).collect();
        state.transcript.push(Entry::Assistant {
            turn: 1,
            blocks: vec![Block::ToolCall {
                id: "c1".into(),
                name: "read".into(),
                args_json: r#"{"path":"/a"}"#.into(),
                tool: ToolExecution {
                    status: ToolStatus::Ended,
                    is_error: false,
                    result: Some(serde_json::json!({"content":[{"type":"text","text": text}]})),
                    duration_ms: Some(1),
                    ..Default::default()
                },
            }],
            usage: None,
        });

        let backend = TestBackend::new(40, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        let fb = std::cell::Cell::new(RenderFeedback::default());
        terminal
            .draw(|frame| {
                let ui = ViewUi {
                    wait_id: None,
                    input: "",
                    ..ViewUi::default()
                };
                fb.set(render(frame, &state, &ui));
            })
            .unwrap();
        let hits = fb.take().hits;

        // 只看工具类命中（用户/assistant 首行的 MessageStart 也在表中，
        // design D1 多标记）
        let tool_hits: Vec<_> = hits
            .iter()
            .filter(|h| matches!(h.kind, crate::app::wrap::HitKind::Tool(_)))
            .collect();
        assert_eq!(tool_hits.len(), 1, "应恰一个工具卡命中: {hits:?}");
        let hit = tool_hits[0];
        assert_eq!(
            hit.kind,
            crate::app::wrap::HitKind::Tool("c1".into()),
            "命中含已知卡片 kind"
        );
        assert_eq!(hit.start, 1, "用户行占行 0，卡片从行 1 起");
        assert!(hit.end > hit.start, "区间跨多行: {:?}", hit);
    }

    /// 任务 4.1 补充（端到端渲染段）：`ViewUi.tool_expanded` 覆盖表进入
    /// 渲染——全局折叠 + 覆盖 true → 展开可见（design D1/D5 生产接线，
    /// 点击 → 覆盖表 → 卡片展开的后半段）。
    #[test]
    fn render_uses_tool_expanded_override() {
        use pi_shell_rs::session::{Block, Entry, ToolExecution, ToolStatus};
        let mut state = SessionState::new();
        let text: String = (1..=15).map(|i| format!("l{i}\n")).collect();
        state.transcript.push(Entry::Assistant {
            turn: 1,
            blocks: vec![Block::ToolCall {
                id: "c1".into(),
                name: "read".into(),
                args_json: r#"{"path":"/a"}"#.into(),
                tool: ToolExecution {
                    status: ToolStatus::Ended,
                    is_error: false,
                    result: Some(serde_json::json!({"content":[{"type":"text","text": text}]})),
                    duration_ms: Some(1),
                    ..Default::default()
                },
            }],
            usage: None,
        });
        let mut map = std::collections::HashMap::new();
        map.insert("c1".to_string(), true);

        // 覆盖 true + 全局默认折叠 → 展开可见 l15
        let backend = TestBackend::new(40, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let ui = ViewUi {
                    wait_id: None,
                    input: "",
                    tool_expanded: Some(&map),
                    ..ViewUi::default()
                };
                let _ = render(frame, &state, &ui);
            })
            .unwrap();
        let mut overridden = String::new();
        for y in 0..20 {
            for x in 0..40 {
                overridden.push_str(terminal.backend().buffer()[(x, y)].symbol());
            }
            overridden.push('\n');
        }
        assert!(overridden.contains("l15"), "覆盖展开应含 l15: {overridden}");

        // None（无覆盖）→ 跟随全局折叠，无 l11
        let plain_buf = render_to_buffer(&state, "", 40, 20);
        assert!(!plain_buf.contains("l11"), "无覆盖时折叠: {plain_buf}");
    }

    /// 任务 2.3：`ViewUi.thinking_overrides` 覆盖表进入渲染——全局折叠 +
    /// 覆盖 true → thinking 全文可见（design D3/D5 生产接线，点击 →
    /// 覆盖表 → 单块展开的后半段）。
    #[test]
    fn render_uses_thinking_override() {
        use pi_shell_rs::session::{Block, Entry};
        let mut state = SessionState::new();
        state.transcript.push(Entry::Assistant {
            turn: 1,
            blocks: vec![Block::Thinking {
                text: "secret thoughts here".into(),
            }],
            usage: None,
        });
        let mut map = std::collections::HashMap::new();
        map.insert(0usize, true);

        // 覆盖 true + 全局默认折叠 → 全文可见
        let backend = TestBackend::new(40, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let ui = ViewUi {
                    wait_id: None,
                    input: "",
                    thinking_overrides: Some(&map),
                    ..ViewUi::default()
                };
                let _ = render(frame, &state, &ui);
            })
            .unwrap();
        let mut overridden = String::new();
        for y in 0..12 {
            for x in 0..40 {
                overridden.push_str(terminal.backend().buffer()[(x, y)].symbol());
            }
            overridden.push('\n');
        }
        assert!(
            overridden.contains("secret thoughts"),
            "覆盖展开应含全文: {overridden}"
        );

        // None（无覆盖）→ 跟随全局折叠，仅占位
        let plain_buf = render_to_buffer(&state, "", 40, 12);
        assert!(
            plain_buf.contains("<thinking"),
            "无覆盖时占位可见: {plain_buf}"
        );
        assert!(
            !plain_buf.contains("secret thoughts"),
            "无覆盖时折叠: {plain_buf}"
        );
    }

    /// 任务 2.4：`ViewUi.skill_overrides` 覆盖表进入渲染——默认折叠仅显
    /// 折叠单行（隐藏正文），覆盖 true 展开显示 [skill] 标签与正文。
    #[test]
    fn render_uses_skill_override() {
        use pi_shell_rs::session::{Entry, SessionState};
        let mut state = SessionState::new();
        state.transcript.push(Entry::User {
            text: "<skill name=\"deploy\" location=\"/s/SKILL.md\">\nRun skill body.\n</skill>\n\nargs here"
                .into(),
        });
        let mut map = std::collections::HashMap::new();
        map.insert(0usize, true);

        let backend = TestBackend::new(60, 16);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let ui = ViewUi {
                    wait_id: None,
                    input: "",
                    skill_overrides: Some(&map),
                    ..ViewUi::default()
                };
                let _ = render(frame, &state, &ui);
            })
            .unwrap();
        let mut overridden = String::new();
        for y in 0..16 {
            for x in 0..60 {
                overridden.push_str(terminal.backend().buffer()[(x, y)].symbol());
            }
            overridden.push('\n');
        }
        assert!(overridden.contains("[skill]"), "覆盖展开标签: {overridden}");
        assert!(overridden.contains("Run skill body."), "覆盖展开正文: {overridden}");
        assert!(overridden.contains("You: args here"), "尾部用户文本独立");

        let plain = render_to_buffer(&state, "", 60, 16);
        assert!(
            plain.contains("[skill] deploy (ctrl+o to expand)"),
            "默认折叠单行: {plain}"
        );
        assert!(!plain.contains("Run skill body."), "折叠隐藏正文: {plain}");
    }

    /// 任务 2.2：ViewUi.scrollbar 透传到 wrap——Some → 末列滚动条字形，
    /// None → 无（design D2 生产接线，view 段）。
    #[test]
    fn render_paints_scrollbar_when_overlay_present() {
        use crate::app::wrap::ScrollbarOverlay;
        let state = long_reply_state();

        // Some：末列出现轨道/拖动条字形
        let backend = TestBackend::new(40, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let ui = ViewUi {
                    wait_id: None,
                    input: "",
                    scrollbar: Some(ScrollbarOverlay { hovered: false }),
                    ..ViewUi::default()
                };
                let _ = render(frame, &state, &ui);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let track = crate::app::wrap::SCROLLBAR_TRACK_COLOR;
        let thumb = crate::app::wrap::SCROLLBAR_THUMB_COLOR;
        let is_bar = |sym: &str, fg: Option<Color>| {
            (sym == "│" || sym == "┃") && (fg == Some(track) || fg == Some(thumb))
        };
        let mut bar_rows = 0;
        for y in 0..12u16 {
            let cell = &buf[(39, y)];
            if is_bar(cell.symbol(), cell.style().fg) {
                bar_rows += 1;
            }
        }
        assert!(bar_rows >= 5, "轨道应覆盖消息区多数行: {bar_rows}");

        // None：末列无滚动条字形（编辑器右边框的 │ 不计——颜色过滤）
        let backend2 = TestBackend::new(40, 12);
        let mut terminal2 = Terminal::new(backend2).unwrap();
        terminal2
            .draw(|frame| {
                let ui = ViewUi {
                    wait_id: None,
                    input: "",
                    scrollbar: None,
                    ..ViewUi::default()
                };
                let _ = render(frame, &state, &ui);
            })
            .unwrap();
        let buf2 = terminal2.backend().buffer();
        let mut none_rows = 0;
        for y in 0..12u16 {
            let cell = &buf2[(39, y)];
            if is_bar(cell.symbol(), cell.style().fg) {
                none_rows += 1;
            }
        }
        assert_eq!(none_rows, 0, "None 不画滚动条");
    }

    #[test]
    fn short_content_fully_visible() {
        let mut s = SessionState::new();
        s.handle(&json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":"hi"}]}}));
        s.handle(&json!({"type":"message_start","message":{"role":"assistant","content":[]}}));
        s.handle(&json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"hello there"}]}}));
        let buf = render_to_buffer(&s, "", 60, 20);
        assert!(buf.contains("hi"));
        assert!(buf.contains("hello there"));
    }

    #[test]
    fn fmt_tokens_abbreviates() {
        assert_eq!(fmt_tokens(0), "0");
        assert_eq!(fmt_tokens(999), "999");
        assert_eq!(fmt_tokens(1234), "1.2k");
        assert_eq!(fmt_tokens(9_999), "9.9k");
        assert_eq!(fmt_tokens(1_500_000), "1.5M");
    }

    #[test]
    fn fmt_cost_boundaries() {
        // 0/负数 → 不显示
        assert_eq!(fmt_cost(0.0), None);
        assert_eq!(fmt_cost(-1.0), None);
        // <1 → 3 位小数
        assert_eq!(fmt_cost(0.004).as_deref(), Some("$0.004"));
        assert_eq!(fmt_cost(0.012).as_deref(), Some("$0.012"));
        // ≥1 → 2 位小数
        assert_eq!(fmt_cost(1.23).as_deref(), Some("$1.23"));
        assert_eq!(fmt_cost(12.5).as_deref(), Some("$12.50"));
    }

    /// 构造累计快照（测试用）：tokens=给定值、cost 可带、context 可选。
    fn stats_fixture(
        input: u64,
        output: u64,
        cache_read: u64,
        cache_write: u64,
        cost: f64,
        context: Option<(u64, Option<f64>)>,
    ) -> StatsSnapshot {
        StatsSnapshot {
            input,
            output,
            cache_read,
            cache_write,
            total_tokens: input + output + cache_read + cache_write,
            cost_total: cost,
            context: context.map(|(window, percent)| ContextUsage { window, percent }),
        }
    }

    /// 用量段纯渲染：累计 totals + 累计费用（0 隐藏）。
    #[test]
    fn cumulative_spans_show_totals_and_hide_zero_cost() {
        let stats = stats_fixture(1200, 340, 8000, 0, 0.0, None);
        let spans = cumulative_spans(&stats);
        let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.contains("↑1.2k"), "{text}");
        assert!(text.contains("↓340"), "{text}");
        assert!(text.contains("R8.0k"), "{text}");
        assert!(text.contains("W0"), "{text}");
        assert!(!text.contains('$'), "累计 cost 为 0 不得显示: {text}");

        let stats = stats_fixture(1200, 340, 8000, 12, 0.012, None);
        let text: String = cumulative_spans(&stats)
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(text.contains("$0.012"), "{text}");
    }

    /// CH%：由最近一次 usage 计算；usage 缺失或 prompt 总量 0 时隐藏。
    #[test]
    fn cache_hit_rate_formula_and_hiding() {
        // usage 缺失 → 隐藏
        assert_eq!(cache_hit_rate(None), None);
        // prompt=0（全零）→ 隐藏
        let zero = Usage::default();
        assert_eq!(cache_hit_rate(Some(&zero)), None);
        // 950/(0+950+50) = 95.0%
        let usage = Usage {
            input: 0,
            cache_read: 950,
            cache_write: 50,
            ..Default::default()
        };
        assert_eq!(cache_hit_rate(Some(&usage)).map(|r| (r * 10.0).round() / 10.0), Some(95.0));
        // input 计入分母：25/(950+25+25)=2.5%
        let usage = Usage {
            input: 950,
            cache_read: 25,
            cache_write: 25,
            ..Default::default()
        };
        assert_eq!(cache_hit_rate(Some(&usage)).map(|r| (r * 10.0).round() / 10.0), Some(2.5));

        // 状态行装配：stats 与 usage 齐备 → 累计段 + CH% + 上下文档
        let mut state = SessionState::new();
        state.stats = Some(stats_fixture(
            0,
            0,
            950,
            50,
            0.0,
            Some((1024000, Some(45.2))),
        ));
        state.usage = Some(Usage {
            input: 0,
            cache_read: 950,
            cache_write: 50,
            ..Default::default()
        });
        let text: String = header_usage_spans(&state)
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(text.contains("CH95.0%"), "{text}");
        assert!(text.contains("45.2%/1.0M"), "{text}");
    }

    /// 上下文档：`45.2%/1.0M`、`?/1.0M` 降级、阈值着色、`(auto)` 后缀。
    #[test]
    fn context_span_format_color_and_auto_suffix() {
        // 正常 + (auto)
        let span = context_span(
            &ContextUsage {
                window: 1024000,
                percent: Some(45.2),
            },
            Some(true),
        );
        assert_eq!(span.content.as_ref(), "45.2%/1.0M (auto)");
        assert_eq!(span.style.fg, None, "未超 70% 不着色");

        // 关闭/未知 → 无后缀
        let span = context_span(
            &ContextUsage {
                window: 1024000,
                percent: Some(45.2),
            },
            Some(false),
        );
        assert_eq!(span.content.as_ref(), "45.2%/1.0M");

        // 阈值着色：>70 黄、>90 红
        let yellow = context_span(
            &ContextUsage {
                window: 1024000,
                percent: Some(75.0),
            },
            None,
        );
        assert_eq!(yellow.style.fg, Some(Color::Yellow));
        let red = context_span(
            &ContextUsage {
                window: 1024000,
                percent: Some(92.0),
            },
            None,
        );
        assert_eq!(red.style.fg, Some(Color::Red));

        // percent=null → `?/1.0M`（不着色）
        let unknown = context_span(
            &ContextUsage {
                window: 1024000,
                percent: None,
            },
            Some(true),
        );
        assert_eq!(unknown.content.as_ref(), "?/1.0M (auto)");
        assert_eq!(unknown.style.fg, None);
    }

    /// 状态行装配降级：stats 缺失（切会话空窗/未到达）→ 整段隐藏。
    #[test]
    fn header_usage_spans_hide_when_stats_absent() {
        let state = SessionState::new();
        assert!(header_usage_spans(&state).is_empty(), "全缺 → 无用量段");

        // 仅 usage（stats 未到）→ 只出 CH%（两路独立）
        let mut only_usage = SessionState::new();
        only_usage.usage = Some(Usage {
            input: 0,
            cache_read: 950,
            cache_write: 50,
            ..Default::default()
        });
        let text: String = header_usage_spans(&only_usage)
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(text.contains("CH95.0%"), "{text}");
        assert!(!text.contains("/1.0k"), "无 stats → 无上下文档: {text}");

        // 仅 stats 无 usage → 累计段 + 上下文档，无 CH%
        let mut only_stats = SessionState::new();
        only_stats.stats = Some(stats_fixture(10, 0, 0, 0, 0.0, Some((1000, Some(1.0)))));
        let text: String = header_usage_spans(&only_stats)
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(text.contains("↑10"), "{text}");
        assert!(text.contains("1.0%/1.0k"), "{text}");
        assert!(!text.contains("CH"), "{text}");
    }

    #[test]
    fn header_renders_model_and_usage_or_degrades() {
        // 有 model/usage 的状态
        let mut state = SessionState::new();
        state.apply_get_state(&serde_json::json!({
            "model": {"id":"m","name":"MiMo Pro"},
            "thinkingLevel": "high"
        }));
        // 累计快照（状态行用量段唯一来源）+ 自动压缩开
        state.stats = Some(stats_fixture(
            2000,
            500,
            100,
            0,
            1.5,
            Some((1024000, Some(45.2))),
        ));
        state.auto_compaction = Some(true);
        let buf = render_to_buffer(&state, "", 120, 10);
        assert!(buf.contains("MiMo Pro"), "{buf}");
        assert!(buf.contains("↑2.0k"), "{buf}");
        assert!(buf.contains("$1.50"), "{buf}");
        assert!(buf.contains("45.2%/1.0M (auto)"), "{buf}");

        // 字段缺失：空状态不 panic、不显示误导值
        let empty = SessionState::new();
        let buf = render_to_buffer(&empty, "", 60, 8);
        assert!(buf.contains("idle"), "{buf}");
        assert!(!buf.contains('$'), "{buf}");
    }

    #[test]
    fn queue_strip_empty_single_and_overflow() {
        // 空队列 → 无行
        let empty = SessionState::new();
        assert!(queue_lines(&empty, &[]).is_empty());

        // 单条 follow_up → 1 行，带 [queue] 前缀
        let mut one = SessionState::new();
        one.follow_up_queue.push("next question".into());
        let lines = queue_lines(&one, &[]);
        assert_eq!(lines.len(), 1);
        let text: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.contains("[queue] next question"), "{text}");

        // 超过 2 条 → 截断为 2 行 + “…N more”
        let mut many = SessionState::new();
        many.steering_queue.push("s1".into());
        many.follow_up_queue.push("f1".into());
        many.follow_up_queue.push("f2".into());
        many.follow_up_queue.push("f3".into());
        let lines = queue_lines(&many, &[]);
        assert_eq!(lines.len(), 3, "2 行内容 + 1 行 more");
        let last: String = lines[2].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(last.contains("… 2 more"), "{last}");
        let first: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(first.contains("[steer] s1"), "{first}");
    }

    /// fix-host-restore-entry 5.2：探活计数行——内容全空且计数 >0 →
    /// `…N pending`；内容非空 → 内容行为准（计数行让位）；计数 0 → 无行
    /// （spec: 探活计数呈现/内容到达取代计数）。
    #[test]
    fn queue_strip_pending_count_line() {
        // 计数 3、内容空 → 计数行
        let mut counting = SessionState::new();
        counting.pending_count = 3;
        let lines = queue_lines(&counting, &[]);
        assert_eq!(lines.len(), 1);
        let text: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.contains("… 3 pending"), "{text}");

        // 内容到达 → 内容行呈现，计数行让位
        counting.follow_up_queue.push("arrived".into());
        let lines = queue_lines(&counting, &[]);
        assert_eq!(lines.len(), 1);
        let text: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.contains("[queue] arrived"), "{text}");

        // 计数 0、内容空 → 无行
        counting.follow_up_queue.clear();
        counting.pending_count = 0;
        assert!(queue_lines(&counting, &[]).is_empty());
    }

    #[test]
    fn queue_strip_renders_above_editor() {
        let mut state = SessionState::new();
        state.follow_up_queue.push("queued message".into());
        let buf = render_to_buffer(&state, "", 60, 15);
        assert!(buf.contains("[queue] queued message"), "{buf}");
        // 输入框仍在
        assert!(buf.contains("input"), "{buf}");
    }

    #[test]
    fn overlay_open_close_restores_frame() {
        let mut state = SessionState::new();
        state.handle(&serde_json::json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":"hello"}]}}));
        let render_with = |overlay: Option<&crate::app::overlay::Overlay>| -> String {
            let backend = TestBackend::new(60, 20);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal
                .draw(|frame| {
                    let ui = ViewUi {
                        wait_id: None,
                        input: "draft",
                        overlay,
                        ..ViewUi::default()
                    };
                    render(frame, &state, &ui);
                })
                .unwrap();
            let buffer = terminal.backend().buffer().clone();
            let mut out = String::new();
            for y in 0..buffer.area.height {
                for x in 0..buffer.area.width {
                    out.push_str(buffer[(x, y)].symbol());
                }
                out.push('\n');
            }
            out
        };
        let base = render_with(None);
        let overlay = crate::app::overlay::Overlay::ExtConfirm {
            id: "x".into(),
            title: "t".into(),
            message: "sure?".into(),
            confirm_selected: true,
        };
        let with = render_with(Some(&overlay));
        assert!(with.contains("sure?"), "浮层内容应出现: {with}");
        assert!(with.contains("hello"), "底层消息仍可见: {with}");
        let after = render_with(None);
        assert_eq!(base, after, "关闭后帧应与打开前一致");
        assert_ne!(base, with, "打开时帧应不同");
    }

    #[test]
    fn widget_and_status_render_when_set() {
        let state = SessionState::new();
        let backend = TestBackend::new(70, 16);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let ui = ViewUi {
                    wait_id: None,
                    input: "",
                    status_text: Some("status-here"),
                    widget_lines: &["widget line 1".to_string(), "widget line 2".to_string()],
                    ..ViewUi::default()
                };
                render(frame, &state, &ui);
            })
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let mut out = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                out.push_str(buffer[(x, y)].symbol());
            }
            out.push('\n');
        }
        assert!(out.contains("status-here"), "{out}");
        assert!(out.contains("widget line 1"), "{out}");
        assert!(out.contains("input"), "输入框仍在: {out}");

        // widget 清除后不再占行
        terminal
            .draw(|frame| {
                let ui = ViewUi { input: "", status_text: None, widget_lines: &[], ..ViewUi::default() };
                render(frame, &state, &ui);
            })
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let mut out2 = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                out2.push_str(buffer[(x, y)].symbol());
            }
        }
        assert!(!out2.contains("widget line 1"), "{out2}");
    }

    #[test]
    fn editor_height_scales_and_caps() {
        assert_eq!(editor_height(1), 3, "最小 3（含边框）");
        assert_eq!(editor_height(6), 8, "6 行 → 6+2=8");
        assert_eq!(editor_height(20), 8, "上限 8");
        assert_eq!(editor_height(0), 3, "0 视为 1");
    }

    /// 渲染带输入元数据的一帧，返回 (缓冲文本, 终端光标)。
    fn render_with_input(
        state: &SessionState,
        input: &str,
        lines: usize,
        cursor: Option<(usize, usize)>,
        w: u16,
        h: u16,
    ) -> (String, (u16, u16)) {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let ui = ViewUi {
                    wait_id: None,
                    input,
                    input_lines: lines,
                    input_cursor: cursor,
                    ..ViewUi::default()
                };
                render(frame, state, &ui);
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        let pos = terminal.get_cursor_position().unwrap_or_default();
        (out, (pos.x, pos.y))
    }

    fn input_title_row(buf: &str) -> usize {
        buf.lines()
            .position(|l| l.contains("input ("))
            .expect("input title row")
    }

    #[test]
    fn dynamic_editor_height_keeps_message_visible() {
        let mut state = SessionState::new();
        state.handle(&serde_json::json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":"HELLO-MARKER"}]}}));

        // 1 行输入 → 输入框 3 高，标题在 y=27（30-3）
        let (short, _) = render_with_input(&state, "a", 1, Some((0, 0)), 60, 30);
        assert!(short.contains("HELLO-MARKER"), "消息区可见: {short}");
        assert_eq!(input_title_row(&short), 27);

        // 20 行输入 → 输入框 8 高（上限），标题上移到 y=22，消息区仍可见
        let long_input = (0..20).map(|i| format!("L{i}")).collect::<Vec<_>>().join("\n");
        let (long, _) = render_with_input(&state, &long_input, 20, Some((19, 2)), 60, 30);
        assert!(long.contains("HELLO-MARKER"), "消息区仍可见: {long}");
        assert_eq!(input_title_row(&long), 22, "20 行输入 → 高度 8");
        assert!(long.contains("L19"), "末行渲染: {long}");
    }

    /// 宽字符行：光标按显示列定位（字符序号会左偏 3 格）。
    #[test]
    fn wide_char_cursor_uses_display_columns() {
        let state = SessionState::new();
        let input = "你好😊hahah"; // 8 字符, 显示宽 11 (2+2+2+1+1+1+1+1)
        assert_eq!(input.chars().count(), 8);
        let (_, (cx, _)) = render_with_input(&state, input, 1, Some((0, 8)), 60, 30);
        assert_eq!(cx, 12, "光标应按显示列 1+11 定位, 而非字符序号 1+8=9");
    }

    /// 宽字符长行：水平滚动按显示列，行尾光标与行尾文本仍可见。
    #[test]
    fn wide_char_line_scrolls_by_display_columns() {
        let state = SessionState::new();
        let line = "汉".repeat(40); // 80 格 > inner_w (30-2=28)
        let input = format!("{line}END");
        let n = input.chars().count();
        let (buf, (cx, _)) = render_with_input(&state, &input, 1, Some((0, n)), 30, 10);
        assert!((1..=28).contains(&cx), "行尾光标应在输入区内: {cx}");
        assert!(buf.contains("END"), "行尾文本应因水平偏移可见: {buf}");
    }

    /// slice_display：宽字符不切断、跨偏移整字保留、ASCII 退化为原语义。
    #[test]
    fn slice_display_keeps_wide_chars_intact() {
        // 跨偏移的宽字符整字保留（实际起始列前移）
        let (s, start) = slice_display("a汉b", 2, 10);
        assert_eq!(s, "汉b");
        assert_eq!(start, 1, "跨偏移宽字符整字保留 → 实际起始列 1");
        // 截取按显示宽停止，不留半个宽字符
        let (s2, _) = slice_display("汉b", 0, 2);
        assert_eq!(s2, "汉");
        let (s3, _) = slice_display("汉b", 0, 1);
        assert_eq!(s3, "", "1 格放不下 2 格宽字符 → 空，不切半");
        // 纯 ASCII 退化为原 skip/take 字符数语义
        let (s4, start4) = slice_display("abcdef", 2, 3);
        assert_eq!(s4, "cde");
        assert_eq!(start4, 2);
    }

    #[test]
    fn cursor_visible_via_scroll_offsets() {
        let state = SessionState::new();

        // 长行：光标在行尾 → 水平偏移使尾部可见
        let long_line = "x".repeat(200);
        let input = format!("{long_line}TAIL-END");
        let (buf, (cx, cy)) = render_with_input(&state, &input, 1, Some((0, input.chars().count() - 1)), 60, 30);
        assert!(buf.contains("TAIL-END"), "行尾应因水平偏移可见");
        // 光标应落在输入框内（y ∈ [27,30)，x ∈ [1,59)）
        assert!((27..30).contains(&cy), "cursor y: {cy}");
        assert!((1..59).contains(&cx), "cursor x: {cx}");

        // 多行：光标在第 19 行 → 垂直偏移使末行可见
        let many = (0..20).map(|i| format!("row-{i}")).collect::<Vec<_>>().join("\n");
        let (buf2, (cx2, cy2)) = render_with_input(&state, &many, 20, Some((19, 4)), 60, 30);
        assert!(buf2.contains("row-19"), "末行可见");
        assert!(!buf2.contains("row-0\n"), "首行滚出可视区"); // 粗略断言
        assert!((22..30).contains(&cy2), "cursor y in editor: {cy2}");
        assert!(cx2 >= 1, "cursor x: {cx2}");

        // 光标隐藏（浮层态）→ 不设置光标（位置为默认原点或上次值，不 panic）
        let (_, _) = render_with_input(&state, "abc", 1, None, 40, 12);
    }

    #[test]
    fn extreme_input_stress_no_panic() {
        let state = SessionState::new();
        let huge = (0..60).map(|i| format!("{i}{}", "字".repeat(200))).collect::<Vec<_>>().join("\n");
        let (buf, _) = render_with_input(&state, &huge, 60, Some((59, 100)), 40, 15);
        assert!(buf.contains("input ("), "输入框仍在");
    }

    #[test]
    fn session_selector_renders_items_current_marker_and_confirm_title() {
        use crate::app::overlay::Overlay;
        use crate::app::sessions::SessionItem;
        use std::path::PathBuf;
        use std::time::SystemTime;
        let overlay = Overlay::SessionSelect {
            items: vec![
                SessionItem {
                    path: PathBuf::from("/s/cur.jsonl"),
                    id: "cur".into(),
                    name: Some("当前会话".into()),
                    first_message: String::new(),
                    modified: Some(SystemTime::now()),
                    cwd: String::new(),
                },
                SessionItem {
                    path: PathBuf::from("/s/old.jsonl"),
                    id: "old".into(),
                    name: None,
                    first_message: "第一次的提问内容预览".into(),
                    modified: Some(
                        SystemTime::now() - std::time::Duration::from_secs(7200),
                    ),
                    cwd: String::new(),
                },
            ],
            cursor: 1,
            loading: false,
            seq: 1,
            confirming: false,
        };
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| crate::app::overlay::render_overlay(frame, &overlay, Some("/s/cur.jsonl")))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let mut out = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                out.push_str(buffer[(x, y)].symbol());
            }
        }
        // 双宽 CJK 在缓冲中占两格，断言前去空白（视觉上是连续的）
        let flat: String = out.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(flat.contains("Resume"), "标题");
        assert!(flat.contains("当前会话"), "名称项");
        assert!(flat.contains("第一次的提问内容预览"), "无名回退首条消息");
        assert!(flat.contains("2小时前"), "相对时间");
        assert!(flat.contains("•"), "当前会话标记");
        assert!(flat.contains(">"), "光标行");

        // 确认态标题变化
        let confirming = Overlay::SessionSelect {
            items: vec![SessionItem {
                path: PathBuf::from("/s/x.jsonl"),
                id: "x".into(),
                name: Some("x".into()),
                first_message: String::new(),
                modified: None,
                cwd: String::new(),
            }],
            cursor: 0,
            loading: false,
            seq: 1,
            confirming: true,
        };
        // 用全新 Terminal 渲染，避免两帧缓冲混合干扰断言
        let backend2 = TestBackend::new(100, 30);
        let mut terminal2 = Terminal::new(backend2).unwrap();
        terminal2
            .draw(|frame| crate::app::overlay::render_overlay(frame, &confirming, None))
            .unwrap();
        let buffer = terminal2.backend().buffer().clone();
        let mut out2 = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                out2.push_str(buffer[(x, y)].symbol());
            }
        }
        let flat2: String = out2.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(flat2.contains("确认删除"), "确认态标题: {flat2}");
        assert!(flat2.contains("未知时间"), "modified=None 显示未知时间");
    }

    // ── 斜杠补全菜单渲染（spec：菜单渲染与最佳匹配预选） ──

    /// 造一个打开的补全菜单（前 n 个命令，选中指定项）。
    fn open_completion(selected: usize) -> crate::app::autocomplete::CompletionState {
        let items = crate::app::commands::COMMANDS
            .iter()
            .map(|c| crate::app::autocomplete::CompletionItem {
                value: c.name.to_string(),
                label: c.name.to_string(),
                description: Some(c.description.to_string()),
            })
            .collect();
        crate::app::autocomplete::CompletionState {
            open: true,
            prefix: "/".into(),
            items,
            selected,
            kind: Some(crate::app::autocomplete::CompletionKind::Command),
            force: false,
        }
    }

    /// 渲染带补全菜单的一帧，返回缓冲文本。
    fn render_with_completion(comp: &crate::app::autocomplete::CompletionState, w: u16, h: u16) -> String {
        let state = SessionState::new();
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let ui = ViewUi {
                    wait_id: None,
                    input: "/",
                    input_cursor: Some((0, 1)),
                    completion: Some(comp),
                    ..ViewUi::default()
                };
                render(frame, &state, &ui);
            })
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let mut out = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                out.push_str(buffer[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn at_file_completion_renders_dir_suffix_and_path_desc() {
        use crate::app::autocomplete::{CompletionItem, CompletionKind, CompletionState};
        let comp = CompletionState {
            open: true,
            prefix: "@".to_string(),
            items: vec![
                CompletionItem {
                    value: "@src/".to_string(),
                    label: "src/".to_string(),
                    description: Some("src".to_string()),
                },
                CompletionItem {
                    value: "@main.rs".to_string(),
                    label: "main.rs".to_string(),
                    description: Some("src/main.rs".to_string()),
                },
            ],
            selected: 0,
            kind: Some(CompletionKind::AtFile),
            force: false,
        };
        let out = render_with_completion(&comp, 160, 30);
        // 主列按 label 展示（条目名，目录带 `/`），非 `@` 完整值；描述列仍为路径
        assert!(out.contains("src/"), "目录 label: {out}");
        assert!(out.contains("main.rs"), "文件 label: {out}");
        assert!(!out.contains("@src/"), "主列不再展示 @ 值: {out}");
        assert!(out.contains("src/main.rs"), "路径描述行: {out}");
        // 菜单高度按条目数
        assert_eq!(completion_height(&comp), 2, "两条 = 2 行");
    }

    #[test]
    fn path_completion_renders_label_no_desc_with_count() {
        use crate::app::autocomplete::{CompletionItem, CompletionKind, CompletionState};
        // 6 条 Path 候选（超 5 条上限）：无描述列 + `(i/n)` 计数行
        let items = ["src/", "main.rs", "lib.rs", "Cargo.toml", "README.md", "build.rs"]
            .into_iter()
            .map(|n| CompletionItem {
                value: n.to_string(),
                label: n.to_string(),
                description: None, // spec: Path 候选无描述列
            })
            .collect();
        let comp = CompletionState {
            open: true,
            prefix: "".to_string(),
            items,
            selected: 0,
            kind: Some(CompletionKind::Path),
            force: true,
        };
        let out = render_with_completion(&comp, 80, 30);
        assert!(out.contains("src/"), "目录带 / 后缀: {out}");
        assert!(out.contains("(1/6)"), "超限应有计数行: {out}");
        assert_eq!(completion_height(&comp), 6, "5 可见 + 1 计数行");
    }

    #[test]
    fn completion_height_matches_visible_plus_count() {
        let mut comp = open_completion(0);
        assert_eq!(completion_height(&comp), 6, "24 条 = 5 可见 + 1 计数");
        comp.open = false;
        assert_eq!(completion_height(&comp), 0, "关闭不占行");
        comp.open = true;
        comp.items.truncate(3);
        assert_eq!(completion_height(&comp), 3, "3 条全显");
        comp.items.clear();
        assert_eq!(completion_height(&comp), 0, "空候选不占行");
    }

    #[test]
    fn completion_renders_items_count_and_highlight() {
        let comp = open_completion(0); // 选中 settings（首项）
        let buf = render_with_completion(&comp, 80, 30);
        let menu_row = buf
            .lines()
            .position(|l| l.contains("Open settings menu"))
            .expect("应渲染首项说明");
        assert!(buf.contains("(1/24)"), "超限应有计数行:\n{buf}");

        // 选中行高亮：取该行首列单元格背景色（Cyan）
        let backend = TestBackend::new(80, 30);
        let _ = backend;
        // 用带样式的缓冲重新取色
        let state = SessionState::new();
        let mut terminal = Terminal::new(TestBackend::new(80, 30)).unwrap();
        terminal
            .draw(|frame| {
                let ui = ViewUi {
                    wait_id: None,
                    input: "/",
                    input_cursor: Some((0, 1)),
                    completion: Some(&comp),
                    ..ViewUi::default()
                };
                render(frame, &state, &ui);
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let cell = &buffer[(0, menu_row as u16)];
        assert_eq!(
            cell.style().bg,
            Some(Color::Cyan),
            "选中行应有青色高亮背景"
        );
    }

    #[test]
    fn completion_scrolls_window_around_selection() {
        // 选中第 11 项（下标 10）→ 窗口应上移到显示下标 6..10 的尾部窗口
        let comp = open_completion(10);
        let buf = render_with_completion(&comp, 100, 30);
        assert!(buf.contains("import"), "窗口尾部应含下标 6 的 import:\n{buf}");
        assert!(!buf.contains("settings"), "首项已滚出窗口: {buf}");
        assert!(buf.contains("(11/24)"), "计数应反映选中项: {buf}");
    }

    #[test]
    fn force_path_menu_height_and_scroll_window() {
        use crate::app::autocomplete::{CompletionItem, CompletionKind, CompletionState};
        // force Path 菜单 8 条候选：高度 = 5 可见 + 1 计数；选中末项时窗口贴底上移
        let items = (0..8)
            .map(|i| CompletionItem {
                value: format!("item{i}.rs"),
                label: format!("item{i}.rs"),
                description: None,
            })
            .collect();
        let mut comp = CompletionState {
            open: true,
            prefix: "".into(),
            items,
            selected: 0,
            kind: Some(CompletionKind::Path),
            force: true,
        };
        assert_eq!(completion_height(&comp), 6, "8 条 = 5 可见 + 1 计数");
        comp.open = false;
        assert_eq!(completion_height(&comp), 0, "关闭不占行");
        comp.open = true;
        // 选中末项（下标 7）→ 窗口显示下标 3..7，首 3 项滚出
        comp.selected = 7;
        let buf = render_with_completion(&comp, 100, 30);
        assert!(buf.contains("item7.rs"), "选中末项应可见:\n{buf}");
        assert!(buf.contains("item3.rs"), "窗口应贴底起于下标 3:\n{buf}");
        assert!(!buf.contains("item0.rs"), "首项已滚出窗口: {buf}");
        assert!(buf.contains("(8/8)"), "计数反映选中项: {buf}");
    }

    #[test]
    fn editor_border_turns_yellow_in_bash_mode() {
        let state = SessionState::new();
        // 普通输入：边框非黄
        let (text, _) = render_with_input(&state, "ls", 1, Some((0, 2)), 60, 12);
        // ! 起始（含前导空格）：边框黄——通过单元格样式断言
        let backend = TestBackend::new(60, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let ui = ViewUi {
                    wait_id: None,
                    input: "!echo hi",
                    input_lines: 1,
                    input_cursor: Some((0, 9)),
                    ..ViewUi::default()
                };
                render(frame, &state, &ui);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        // 输入框左上角（底起 3 行高 → y=9）边框单元格应为黄色
        let cell = &buf[(0, 9)];
        assert_eq!(cell.style().fg, Some(Color::Yellow), "bash 模式边框应为黄色");

        // 恢复普通输入 → 非黄
        let mut terminal = Terminal::new(TestBackend::new(60, 12)).unwrap();
        terminal
            .draw(|frame| {
                let ui = ViewUi {
                    wait_id: None,
                    input: "echo hi",
                    input_lines: 1,
                    input_cursor: Some((0, 7)),
                    ..ViewUi::default()
                };
                render(frame, &state, &ui);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let cell = &buf[(0, 9)];
        assert_ne!(cell.style().fg, Some(Color::Yellow), "普通输入边框非黄");
        let _ = text;
    }

    /// 造附件（指定尺寸与字节数，便于断言摘要文本）。
    ///
    /// 输入: id — 附件标识；w/h — 逻辑尺寸；bytes — 负载字节数；
    /// 输出: 测试用 Attachment
    fn test_attachment(
        id: u64,
        w: Option<u32>,
        h: Option<u32>,
        bytes: usize,
    ) -> crate::app::attachment::Attachment {
        crate::app::attachment::Attachment {
            id,
            mime: "image/png".into(),
            bytes: vec![0u8; bytes],
            width: w,
            height: h,
        }
    }

    /// 2.1：无附件时附件条不占行（空 vec、高 0），编辑器完整可见。
    #[test]
    fn attachment_strip_absent_takes_no_rows() {
        let state = SessionState::new();
        let backend = TestBackend::new(60, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut feedback = RenderFeedback::default();
        terminal
            .draw(|frame| {
                let ui = ViewUi { wait_id: None, input: "hello", input_lines: 1, ..ViewUi::default() };
                feedback = super::render(frame, &mut state.clone(), &ui, &mut LayoutCache::default(), None);
            })
            .unwrap();
        assert_eq!(feedback.attachment_hits.len(), 0);
        assert_eq!(feedback.attachment_area.height, 0, "无附件不占行");
        let text = terminal.backend().to_string();
        assert!(text.contains("hello"), "输入区可见: {text}");
    }

    /// 2.1：一张 800x600 附件 → 输入框上方一行含 [1] png 800x600 体积 ✕。
    #[test]
    fn attachment_strip_renders_summary_line() {
        let state = SessionState::new();
        let atts = vec![test_attachment(7, Some(800), Some(600), 126_976)];
        let rows = attachment_strip_rows(&atts, 80);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].text.contains("[1] png 800x600 124KB ✕"), "{}", rows[0].text);
        assert_eq!(rows[0].hits.len(), 1);
        assert_eq!(rows[0].hits[0].2, 7);

        let backend = TestBackend::new(80, 14);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut feedback = RenderFeedback::default();
        terminal
            .draw(|frame| {
                let ui = ViewUi {
                    wait_id: None,
                    input: "captions",
                    input_lines: 1,
                    attachments: &atts,
                    ..ViewUi::default()
                };
                feedback = super::render(frame, &mut state.clone(), &ui, &mut LayoutCache::default(), None);
            })
            .unwrap();
        let text = terminal.backend().to_string();
        assert!(text.contains("[1] png 800x600 124KB ✕"), "{text}");
        assert!(text.contains("captions"), "输入框仍完整可见: {text}");
        // 命中行 = 附件条区域行，x 区间落在 ✕ 列
        assert_eq!(feedback.attachment_area.height, 1);
        assert_eq!(feedback.attachment_hits.len(), 1);
        let hit = feedback.attachment_hits[0];
        assert_eq!(hit.y, feedback.attachment_area.y);
        assert_eq!(hit.id, 7);
        assert!(hit.x1 == hit.x0 + 1, "✕ 宽 1 列");
        // 附件条在输入框上方（y 更小）
        assert!(feedback.attachment_area.y < feedback.attachment_area.y + feedback.attachment_area.height);
    }

    /// 2.1：附件项超出宽度 → 最多 2 行，末行折叠 `… N more`；尺寸缺失显示 `-`。
    #[test]
    fn attachment_strip_folds_to_two_rows() {
        let atts: Vec<_> = (0..6u64)
            .map(|i| test_attachment(i, Some(800), Some(600), 2048))
            .collect();
        // 窄宽：每行只能放下 1 个左右
        let rows = attachment_strip_rows(&atts, 40);
        assert_eq!(rows.len(), 2, "最多 2 行");
        let last = &rows[1].text;
        assert!(last.contains("… ") && last.contains(" more"), "末行折叠: {last}");
        // 总数守恒：仅渲染行内的 ✕ 命中（折叠项不可点）
        let total_hits: usize = rows.iter().map(|r| r.hits.len()).sum();
        assert!((1..6).contains(&total_hits), "折叠后少于此数量: {total_hits}");

        // 宽屏一行放下 2 个
        let rows_wide = attachment_strip_rows(&atts[..2], 80);
        assert_eq!(rows_wide.len(), 1);
        assert_eq!(rows_wide[0].hits.len(), 2);

        // 尺寸缺失显示 `-`
        let unknown = vec![test_attachment(1, None, None, 10)];
        let rows_unknown = attachment_strip_rows(&unknown, 80);
        assert!(rows_unknown[0].text.contains("[1] png - 10B ✕"), "{}", rows_unknown[0].text);
    }
}
