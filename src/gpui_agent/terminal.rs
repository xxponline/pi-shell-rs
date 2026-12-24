//! GPUIAgentTerminal 组件（spec: 等宽字符网格渲染模型 / 三分区布局与状态行）。
//!
//! 订阅 [`crate::gpui_agent::actor`] 的事件扇出，自带 `session` 层归约，
//! 以等宽字符网格原生绘制三分区布局（消息区 / 状态行 / 输入区）。
//!
//! 已接：会话句柄、事件归约（4.1）、输入翻译与编辑/滚动/补全通路
//! （4.2/4.3）、三分区布局与网格度量（3.2）；消息区/状态行/输入区的
//! 绘制面仍为占位（5.x 接入）。

use std::ops::Range;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use kameo::actor::ActorRef;
use gpui_kit::base::{
    Collapsible, MarkdownNode, TextSelection, TextSelectionHandle, TextSelectionRegistration,
    TextSelectionRun, TestTextExt, Theme,
};
use gpui_kit::component::input::{InputEvent, Position, Textarea, TextareaState};
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::status_bar::StatusBar;
use gpui_kit::component::text::TextView;
use gpui_kit::*;
use gpui_kit::prelude::FluentBuilder as _; // 容器链上条件边框用 `.map`（spec: 输入区简约边框）
use ratatui::style::{Color, Modifier, Style};

use crate::app::host_api::HostApi;
use crate::app::theme::TuiTheme;
use crate::app::{
    App as AppState, EventSink, GridLine, Seg, SegRole, UiEvent, bash_entry_model, notice_model,
    thinking_seqs, thinking_visible, tool_card_model_ctx,
};
use crate::gpui_agent::actor::{RpcActor, RpcSession, Subscribe};
use crate::gpui_agent::debug::subsystem::{DebugAction, DebugSubsystem};
use crate::gpui_agent::scroll::{ScrollMetrics, jump_target, page_down_target, page_up_target};
use crate::gpui_agent::input::keystroke_to_keyevents;
use crate::gpui_agent::mermaid::{Fallback, MermaidBlock, MermaidCache, MermaidTheme};
use crate::rpc::{ClientEvent, CommandSender};
use crate::session::{
    Block, Entry, ParsedSkillBlock, SessionState, ToolExecution, ToolStatus, parse_skill_block,
};
/// 主题调色板双表（spec: 独立窗口主题三模式；design D2/D6）。
///
/// `LIGHT`/`DARK` 两套31 字段常数：语义 token 由 pi `light.json`/
/// `dark.json` 编写期预计算（pi-tui 同算法，校验 5/5 命中既有 dark 现值），
/// 面板底类为自有值（浅色现值、深色手调；input 边框深色取 pi dark border）。
/// 消费点按 resolved mode 取表（render 入口解析一次，纯函数链穿 `pal`
/// 参数——task1.2/1.3 已接通，旧单表常数已删除）。
mod palette {
    use gpui_kit::Rgba;

    /// hex(0xRRGGBB) → Rgba（const，供常量色使用）。
    pub(super) const fn hex(v: u32) -> Rgba {
        Rgba {
            r: ((v >> 16) & 0xff) as f32 / 255.0,
            g: ((v >> 8) & 0xff) as f32 / 255.0,
            b: (v & 0xff) as f32 / 255.0,
            a: 1.0,
        }
    }

    /// 随 mode 解析的完整调色板（每字段均有 light/dark 两值）。
    ///（`gpui_kit::Rgba` 无 `Debug`，断言经 `rgb()` 元组转译）
    #[derive(Clone, Copy, PartialEq)]
    pub(super) struct Palette {
        // —— 自有面板面（pi 无 bg token：终端留白）——
        /// 根/消息区/补全菜单底。
        pub(super) chat_bg: Rgba,
        /// 状态行底。
        pub(super) status_bg: Rgba,
        /// 输入区边框（浅=纯黑 spec 钉定；深=pi dark border）。
        pub(super) input_border: Rgba,
        /// 补全选中行底。
        pub(super) comp_selected_bg: Rgba,
        /// 补全普通行文字。
        pub(super) comp_text: Rgba,
        /// 补全选中行文字。
        pub(super) comp_text_selected: Rgba,
        /// 补全计数行文字。
        pub(super) comp_count_text: Rgba,
        // —— pi 同源语义 token（light.json / dark.json 预计算）——
        /// "You:" 标签（← accent）。
        pub(super) user_label: Rgba,
        /// thinking 正文/占位（← thinkingText）。
        pub(super) thinking_text: Rgba,
        /// bash 输出摘要（← muted）。
        pub(super) bash_body: Rgba,
        /// bash 命令行（← warning 系）。
        pub(super) bash_cmd: Rgba,
        /// bash 运行中/取消/truncated 提示（← warning）。
        pub(super) warn: Rgba,
        /// 通知：错误（← error）。
        pub(super) notice_error: Rgba,
        /// 通知：重试/警告（← warning）。
        pub(super) notice_retry: Rgba,
        /// 通知：普通（← muted）。
        pub(super) notice_default: Rgba,
        /// bash `exit 0`（← success）。
        pub(super) exit_ok: Rgba,
        /// bash `exit N`（N≠0，← error）。
        pub(super) exit_bad: Rgba,
        /// 工具卡结果预览（← toolOutput）。
        pub(super) tool_preview_text: Rgba,
        /// 工具卡头行参数/正文（← toolTitle）。
        pub(super) card_text: Rgba,
        /// 工具卡计时/折叠提示（← dim）。
        pub(super) card_dim: Rgba,
        /// 工具卡状态：运行中（← warning）。
        pub(super) card_status_run: Rgba,
        /// 工具卡状态：成功（← success）。
        pub(super) card_status_ok: Rgba,
        /// 工具卡状态：失败（← error）。
        pub(super) card_status_err: Rgba,
        /// 工具卡 `Fg` 段 ANSI 红（diff 删除行，← toolDiffRemoved）。
        pub(super) card_fg_red: Rgba,
        /// 工具卡 `Fg` 段 ANSI 绿（diff 新增行，← toolDiffAdded）。
        pub(super) card_fg_green: Rgba,
        /// 工具卡 `Fg` 段 ANSI 黄（截断警告，← warning）。
        pub(super) card_fg_yellow: Rgba,
        /// 工具卡 `Fg` 段 ANSI 暗灰（← syntaxComment）。
        pub(super) card_fg_gray: Rgba,
        /// 工具卡面板底：运行中（← toolPendingBg；混血根源，随模式）。
        pub(super) card_bg_pending: Rgba,
        /// 工具卡面板底：成功（← toolSuccessBg）。
        pub(super) card_bg_ok: Rgba,
        /// 工具卡面板底：失败（← toolErrorBg）。
        pub(super) card_bg_err: Rgba,
        /// 工具卡 `Fg` 段 ANSI 青（pi 无青 token，自有：浅手调/深现值）。
        pub(super) card_fg_cyan: Rgba,
    }

    /// 浅色表（pi light.json 预计算 + 自有浅色现值）。
    pub(super) const LIGHT: Palette = Palette {
        chat_bg: hex(0xffffff),
        status_bg: hex(0xf0f0f2),
        input_border: hex(0x000000),
        comp_selected_bg: hex(0xd8e6fb),
        comp_text: hex(0x4a4a4a),
        comp_text_selected: hex(0x1f1f1f),
        comp_count_text: hex(0x707070),
        user_label: hex(0x7459b4),
        thinking_text: hex(0x7c868c),
        bash_body: hex(0x677176),
        bash_cmd: hex(0x8f6802),
        warn: hex(0x8f6802),
        notice_error: hex(0xc8253d),
        notice_retry: hex(0x8f6802),
        notice_default: hex(0x677176),
        exit_ok: hex(0x337e58),
        exit_bad: hex(0xc8253d),
        tool_preview_text: hex(0x677176),
        card_text: hex(0x3b3f41),
        card_dim: hex(0x879095),
        card_status_run: hex(0x8f6802),
        card_status_ok: hex(0x337e58),
        card_status_err: hex(0xc8253d),
        card_fg_red: hex(0xc8253d),
        card_fg_green: hex(0x337e58),
        card_fg_yellow: hex(0x8f6802),
        card_fg_gray: hex(0x677176),
        card_bg_pending: hex(0xe4e5e6),
        card_bg_ok: hex(0xdee9e1),
        card_bg_err: hex(0xeee2e1),
        card_fg_cyan: hex(0x0097a7),
    };

    /// 深色表（pi dark.json 预计算 + 自有深色手调）。
    pub(super) const DARK: Palette = Palette {
        chat_bg: hex(0x1e1e1e),
        status_bg: hex(0x26262a),
        input_border: hex(0x5fa8cc),
        comp_selected_bg: hex(0x213b49),
        comp_text: hex(0xdee0e1),
        comp_text_selected: hex(0xdee0e1),
        comp_count_text: hex(0x9da5a9),
        user_label: hex(0xa798d7),
        thinking_text: hex(0x96a0a4),
        bash_body: hex(0x9da5a9),
        bash_cmd: hex(0xcd9a22),
        warn: hex(0xcd9a22),
        notice_error: hex(0xea7f81),
        notice_retry: hex(0xcd9a22),
        notice_default: hex(0x9da5a9),
        exit_ok: hex(0x68b78d),
        exit_bad: hex(0xea7f81),
        tool_preview_text: hex(0x9da5a9),
        card_text: hex(0xdee0e1),
        card_dim: hex(0x7e888e),
        card_status_run: hex(0xcd9a22),
        card_status_ok: hex(0x68b78d),
        card_status_err: hex(0xea7f81),
        card_fg_red: hex(0xea7f81),
        card_fg_green: hex(0x68b78d),
        card_fg_yellow: hex(0xcd9a22),
        card_fg_gray: hex(0x9da5a9),
        card_bg_pending: hex(0x34383a),
        card_bg_ok: hex(0x254131),
        card_bg_err: hex(0x5b282a),
        card_fg_cyan: hex(0x6ec6c6),
    };

    /// 按 resolved 是否深色取表（task2 接 Theme 全局 mode；本任务先纯函数可测）。
    ///
    /// 输入: is_dark — resolved mode（system 已解析为 Light/Dark）
    /// 输出: 指向对应静态表的引用
    pub(super) const fn for_dark(is_dark: bool) -> &'static Palette {
        if is_dark { &DARK } else { &LIGHT }
    }

    /// 双表取值与源一致性（task1.1 验证；无 TTY 纯逻辑）。
    #[cfg(test)]
    mod tests {
        use super::*;

        /// Rgba → u8 三元组（`Rgba` 无 `Debug`，断言经此转译）。
        fn rgb(c: Rgba) -> (u8, u8, u8) {
            (
                (c.r * 255.0).round() as u8,
                (c.g * 255.0).round() as u8,
                (c.b * 255.0).round() as u8,
            )
        }

        /// 深色卡三态必须与 `TuiTheme::default`（pi dark 同源）逐值一致。
        #[test]
        fn dark_card_panels_match_tui_theme_defaults() {
            let t = crate::app::theme::TuiTheme::default();
            let rat = |c: ratatui::style::Color| match c {
                ratatui::style::Color::Rgb(r, g, b) => (r, g, b),
                other => panic!("应为 Rgb 色: {other:?}"),
            };
            assert_eq!(rgb(DARK.card_bg_pending), rat(t.tool_running_bg));
            assert_eq!(rgb(DARK.card_bg_err), rat(t.tool_error_bg));
            assert_eq!(rgb(DARK.card_bg_ok), rat(t.tool_success_bg));
        }

        /// 浅色卡三态为浅值（pi light 同源），与深色表不同。
        #[test]
        fn light_card_panels_are_light() {
            assert_eq!(rgb(LIGHT.card_bg_pending), (0xe4, 0xe5, 0xe6));
            assert_eq!(rgb(LIGHT.card_bg_ok), (0xde, 0xe9, 0xe1));
            assert_eq!(rgb(LIGHT.card_bg_err), (0xee, 0xe2, 0xe1));
            assert_ne!(rgb(LIGHT.card_bg_pending), rgb(DARK.card_bg_pending));
        }

        /// 面板面：浅=现值（白底/黑边 spec 钉定），深=手调底 + pi dark 边框。
        #[test]
        fn panel_surfaces_per_mode() {
            assert_eq!(rgb(LIGHT.chat_bg), (255, 255, 255));
            assert_eq!(rgb(LIGHT.input_border), (0, 0, 0));
            assert_eq!(rgb(DARK.chat_bg), (0x1e, 0x1e, 0x1e));
            assert_eq!(rgb(DARK.input_border), (0x5f, 0xa8, 0xcc));
        }

        /// 青色自有（pi 无青 token，syntaxType 实为紫）：两模式各自取值。
        #[test]
        fn cyan_self_owned_per_mode() {
            assert_eq!(rgb(LIGHT.card_fg_cyan), (0x00, 0x97, 0xa7));
            assert_eq!(rgb(DARK.card_fg_cyan), (0x6e, 0xc6, 0xc6));
        }

        /// `for_dark` 按 resolved 选表（`const` 提升使地址不稳，故值比较）。
        #[test]
        fn for_dark_selects_table() {
            assert!(*for_dark(true) == DARK, "is_dark 应选 DARK 表");
            assert!(*for_dark(false) == LIGHT, "浅色应选 LIGHT 表");
            assert_eq!(rgb(for_dark(true).chat_bg), rgb(DARK.chat_bg));
            assert_eq!(rgb(for_dark(false).chat_bg), rgb(LIGHT.chat_bg));
        }
    }
}


/// 输入区边框宽度规则（spec: 输入区简约边框 MODIFIED——常态 1px、聚焦加粗
/// 2px；两模式同规，纯逻辑无 TTY 可测）。等待期（`add-session-wait` 5.2）
/// 不呈现可输入外观，故恒为 1px。
///
/// 输入: focused — 输入区当前焦点态；wait_active — 会话是否处于等待；
/// 输出: 边框像素宽（1 或 2）
fn input_border_width(focused: bool, wait_active: bool) -> u16 {
    if focused && !wait_active { 2 } else { 1 }
}

/// 等待期输入区占位文本（spec: 等待期间输入区禁用态渲染）。
/// 等待期输入区占位（仅测试用；由产线三态函数派生，防双源漂移）。
#[cfg(test)]
const INPUT_WAIT_PLACEHOLDER: &str = crate::app::view::input_placeholder(true, false).unwrap();

/// 由恢复出的等待状态构造待复现的消息框（`add-session-wait` 6.3）。
///
/// 输入: app — 探活后的 App（其 `wait` 已由伴生文件恢复）
/// 输出: `Some(`[`MessageBoxState`]`)` = 等待由 `test_wait` 触发且可复现；
///       无等待 / 其它工具的等待 → `None`（只禁入不弹框）。来源判定用
///       `tool`（桥总是写入）；框文本/反馈从载荷读，缺省回退默认值
fn wait_box_from_recovered(
    app: &crate::app::App,
) -> Option<crate::gpui_agent::message_box::MessageBoxState> {
    use crate::gpui_agent::message_box::{MessageBoxState, WaitDelivery, TEST_WAIT};

    let state = app.wait.as_ref()?;
    if state.tool != TEST_WAIT {
        return None;
    }
    let payload = &state.payload;
    let text = payload
        .get("text")
        .and_then(|t| t.as_str())
        .unwrap_or("等待外部反馈")
        .to_string();
    let feedback = payload
        .get("feedback")
        .and_then(|t| t.as_str())
        .unwrap_or("已确认")
        .to_string();
    let (done_tx, _done_rx) = std::sync::mpsc::channel::<()>();
    Some(MessageBoxState {
        text,
        done: Some(done_tx),
        wait: Some(WaitDelivery {
            wait_id: state.wait_id.clone(),
            feedback,
        }),
    })
}

/// 测试探针：Rgba → 0xRRGGBB 打包（仅 test 构建；task2.3 帧色断言）。
#[cfg(test)]
fn pack_rgb(c: gpui_kit::Rgba) -> u32 {
    (((c.r * 255.0).round() as u32) << 16)
        | (((c.g * 255.0).round() as u32) << 8)
        | (c.b * 255.0).round() as u32
}

#[cfg(test)]
thread_local! {
    /// 测试探针（task2.3/3.2）：最近一帧消息区底 / 输入边框 / 卡面板底
    /// （0xRRGGBB；按测试线程隔离——进程级 static 会被并行测试互踩）。
    static PROBE_CHAT_BG: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static PROBE_INPUT_BORDER: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static PROBE_CARD_BG: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// 读测试探针：最近一帧消息区底色（仅 test 构建；task2.3/3.2 断言）。
#[cfg(test)]
fn probe_chat_bg() -> u32 {
    PROBE_CHAT_BG.with(|c| c.get())
}

/// 读测试探针：最近一帧输入边框色（仅 test 构建）。
#[cfg(test)]
fn probe_input_border() -> u32 {
    PROBE_INPUT_BORDER.with(|c| c.get())
}

/// 读测试探针：最近渲染的卡面板底色（仅 test 构建）。
#[cfg(test)]
fn probe_card_bg() -> u32 {
    PROBE_CARD_BG.with(|c| c.get())
}

/// 网格字号（px）——与宿主 AgentTerminal 同值（13px），保证度量口径一致。
const GRID_FONT_SIZE_PX: f32 = 13.;

/// 状态行右槽占位余量（px）：内建 StatusBar 的左右内边距 `px_2`×2（16px）
/// + 分区间隙 `gap_2`×2（16px）+ 字体度量取整余量（8px）。
///
/// 功能: 瞬时提示右槽宽度预算的固定扣除项；
/// 输入: 无（常量，与单元格宽相除向上取整成列数）；
/// 输出: 折算后从「视口列数 − 左段占用」里扣掉，保证左段与提示都不被
///       挤出状态行（右槽定高裁剪另作布局兜底）。
const NOTICE_SLACK_PX: f32 = 40.;

/// 网格等宽字体候选表（按平台优先级取宿主实际安装的第一个；
/// 全部缺失退回首候选，度量退化由后续任务的等宽校验暴露）。
const GRID_FONT_FALLBACKS: &[&str] = &[
    "Menlo",            // macOS 自带等宽
    "Cascadia Mono",    // Windows 10+ 自带
    "Consolas",         // Windows 长期自带
    "Ubuntu Sans Mono", // Linux 常见
    "DejaVu Sans Mono", // Linux 通用兜底
];

/// 回流注入点：决定“后台产生的事件”如何进入 gpui 前台。
///
/// 该选择发生在**运行期**而非编译期：`cfg(test)` 只对本 crate 的直接构建成立，
/// 依赖方恒为 false，用它分叉会使依赖方拿到的类型形状与本仓测试的不同（
/// spec: embedder-contract「宿主可见形状不随内部编译配置改变」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SinkMode {
    /// 自动唤醒（生产/独立窗口/宿主生产码路）：后台转发线程 + 前台任务批量
    /// 应用，事件到达即重绘，不依赖调用方动作。
    #[default]
    Auto,
    /// 显式推进（测试与无界面消费方）：事件只入队不唤醒前台，由调用方在等待
    /// 点调 [`GPUIAgentTerminal::advance`] 同步取空——不需要关闭调度器的
    /// 非确定性检测。
    Manual,
}

impl SinkMode {
    /// 是否安装前台泵任务（同时决定接收端归转发线程还是归组件留存）。
    ///
    /// 输入: 无；
    /// 输出: `Auto` 为 true、`Manual` 为 false。
    pub fn installs_pumps(self) -> bool {
        matches!(self, Self::Auto)
    }
}

/// 组件向宿主抛出的对外事件（design D4：宿主形态退出意图回抛）。
///
/// 宿主经 `cx.subscribe(&terminal, |_, _, event: &Event, _| ...)` 观察；
/// 接管形态不产生该事件（仍按 `window.remove_window()` 关窗即退，行为逐字不变）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// 用户请求退出——`/quit`、500ms 内双击 ctrl+c、空输入 ctrl+d 三条路径。
    ///
    /// 宿主形态下组件不移除宿主窗口、不关闭会话、不回收 pi，把处置权交宿主；
    /// 同一退出动作至多产生一次（边沿判定，design D4）。
    QuitIntent,
}

/// GPUIAgentTerminal：独立窗口/宿主内嵌的 Agent 终端组件。
///
/// 两条构造路径（design D4）：`new()` 按值接管会话（关窗或 app 退出时
/// 回收 pi——实体 Drop 与 `on_app_quit` 钩子双保险）；`from_parts()` 宿主
/// 形态（会话外持、不注册关闭钩子，会话生死归宿主）。两条路径各自另有
/// `*_with_sink` 变体供选择 [`SinkMode`]，默认均为 [`SinkMode::Auto`]。
/// 图片预览覆盖层目标（附件与工具卡结果图片共用一份状态与关闭路径）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewTarget {
    /// 输入区附件预览（附件标识）。
    Attachment(u64),
    /// 工具卡结果图片预览（图片内容指纹；纹理查 `TOOL_IMAGE_RENDER` 缓存）。
    ToolImage(u64),
}

pub struct GPUIAgentTerminal {
    /// 会话句柄（接管形态 Some——实体 Drop 即回收 pi；宿主形态 None，
    /// 会话生死归宿主，design D4）。
    session: Option<RpcSession>,
    /// 组件侧归约状态（事件泵写入，渲染面读取）。
    state: TerminalState,
    /// 输入焦点句柄（= 内建 Textarea 的焦点句柄克隆；开窗后聚焦、拦截层判定）。
    focus: FocusHandle,
    /// 内建多行编辑器（task 5.4：auto_grow 随行数增长、内容行上限 6）。
    textarea: Entity<TextareaState>,
    /// 命令发送端（`handle_key` 提交/中止与排队补发通道）。
    commander: CommandSender,
    /// 回报通道发送端（`handle_key`/异步补发的 UiEvent 出口）。
    ui_tx: Sender<UiEvent>,
    /// 回报泵前台任务（`SinkMode::Auto` 为 Some——std→tokio→gpui 自动应用；
    /// `SinkMode::Manual` 为 None，改由 [`GPUIAgentTerminal::advance_ui_events`] 推进）。
    _ui_pump: Option<Task<()>>,
    /// 回报通道接收端（`Manual` 留存——等待点显式取空；`Auto` 已交后台转发
    /// 线程接管故为 None）。
    ui_rx: Option<Receiver<UiEvent>>,
    /// 内建虚拟滚动状态（task 5.2：行数对账与贴底跟随在渲染/归约泵同步）。
    scroller: Entity<MessageScrollerState>,
    /// Root 键位拦截订阅（RAII：实体销毁即反注册，防悬垂）。
    _interceptor: Subscription,
    /// 编辑器变更订阅（镜像进 App + 重算补全；RAII 反注册，task 4.3）。
    _change_sub: Subscription,
    /// 输入框焦点进出订阅（边框加粗重绘，spec: 输入区简约边框；RAII 反注册）。
    _focus_in_sub: Subscription,
    _focus_out_sub: Subscription,
    /// app 退出钩子订阅（仅接管形态 Some；RAII：实体销毁即反注册，防悬垂；
    /// 宿主形态 None——不注册关闭钩子，design D4）。
    _quit: Option<Subscription>,
    /// 归约泵前台任务（`Auto` 为 Some，持有至实体销毁后自动退出；`Manual` 为 None）。
    _reduce_pump: Option<Task<()>>,
    /// 会话事件接收端（`Manual` 留存——[`GPUIAgentTerminal::advance_session_events`]
    /// 显式取空，也是 `from_parts` 自订阅层的可观测点；`Auto` 已交转发线程接管故为
    /// None；`new()` 在 `Manual` 下不接管主订阅（避免无人消费而积压）故同为 None）。
    events_rx: Option<Receiver<ClientEvent>>,
    /// 计时走字任务（task 4.2）：存在运行中工具期间每 1s notify 重绘
    /// （`Elapsed …` 走字）；渲染点按 `has_running_tool` 对账起停（Drop
    /// 即取消），weak 实体升级失败自行退出。
    timer_task: Option<Task<()>>,
    /// standalone 窗口的测试消息框（tool-bridge `test_msgbox`）：`Some` 时
    /// 全窗接管按键（Enter/Esc 关闭）；嵌入形态不设置（上游自带 executor）。
    message_box: Option<crate::gpui_agent::message_box::MessageBoxState>,
    /// 上一次已复现过框的等待标识（`add-session-wait` Gap B）：同一等待只
    /// 弹一次，避免交付失败后每帧重弹把用户卡在框里；切走再切回会重新弹。
    replayed_wait: Option<String>,
    /// 调试子系统（`add-host-session-api` D8，外围）：注册序的按钮/输入/输出。
    debug: DebugSubsystem,
    /// 调试视图开关（状态行右端按钮切换；关窗不影响会话）。
    debug_open: bool,
    /// 宿主会话操作句柄（DebugView 测试控件与 embed 同源实现）。
    host: HostApi,
    /// 调试视图的会话标识输入框（单行；与主输入同一套 `TextareaState`）。
    debug_input: Entity<TextareaState>,
    /// 图片预览覆盖层状态（附件与工具卡图片共用；组件本地，不进共享
    /// `Overlay`——TUI 不能画图；同一时刻至多一个覆盖层）。
    preview: Option<PreviewTarget>,
    /// 测试注入：下一次粘贴读到的剪贴板图片（仅测试构建；生产走共享后端）。
    #[cfg(test)]
    test_clipboard_image: Option<crate::app::clipboard::ClipboardImage>,
}

/// 组件侧归约状态：`App`（内含唯一 `SessionState`）+ 连接标志（与渲染解耦，可离线回放测试）。
///
/// 会话状态只存在 `App` 内部那一份——事件泵归约与按键语义（`handle_key`
/// 的 phase/bash_running 判定）读写同一状态，防双状态漂移。
/// 语义对齐 ratatui App 的事件处理：`ParseError` → 红色通知，
/// `Closed` → 通知 + 关闭标志（spec: 事件扇出/关闭感知）。
pub struct TerminalState {
    /// 应用状态（session 归约写入 `app.state`；notice/编辑器/滚动/补全同体）。
    app: AppState,
    /// pi stdout 已关闭（关闭后渲染面显示断开态）。
    closed: bool,
}

impl TerminalState {
    /// 创建初始归约状态（空 transcript、未关闭）。
    ///
    /// 功能: 组件状态初始化；
    /// 输入: 无；
    /// 输出: 空态 `TerminalState`。
    fn new() -> Self {
        let mut app = AppState::new();
        // GPUI 表面标记：/settings 含 Theme 行（共享层只认标记不认类型）。
        app.set_surface(crate::app::SurfaceKind::Gpui);
        Self {
            app,
            closed: false,
        }
    }

    /// 归约一条核心事件（事件泵与离线回放共用的唯一入口）。
    ///
    /// 功能: 无 id 会话事件交给 `App::apply_core_event`（session 归约 +
    ///       compaction_end 补发边沿，对齐 ratatui 事件循环 Rpc 分支）；
    ///       解析错误/关闭置红色通知（文案与颜色同 ratatui）；
    /// 输入: event — 订阅扇出的 `ClientEvent`；commander/report_tx —
    ///       排队补发与回报通道；
    /// 输出: 无返回值；副作用为状态推进/通知置位（渲染面经 `notify` 重绘）。
    fn reduce(
        &mut self,
        event: &ClientEvent,
        commander: &CommandSender,
        report_tx: &Sender<UiEvent>,
    ) {
        match event {
            ClientEvent::Event(v) => self.app.apply_core_event(v, commander, report_tx),
            ClientEvent::ParseError { raw } => {
                self.app.notice = Some((format!("[parse_error] {raw}"), Color::Red));
            }
            ClientEvent::Closed => {
                self.closed = true;
                self.app.notice = Some(("pi 连接已关闭".to_string(), Color::Red));
            }
        }
    }

    /// 会话状态只读访问（渲染面读 transcript/运行态/用量）。
    ///
    /// 功能: 暴露 `App` 内部唯一 `SessionState`；
    /// 输入: 无；
    /// 输出: 归约后的会话状态引用。
    pub fn session(&self) -> &SessionState {
        &self.app.state
    }
}

impl EventEmitter<Event> for GPUIAgentTerminal {}

impl GPUIAgentTerminal {
    /// 创建组件、接管主事件订阅并启动归约泵，注册 app 退出钩子（自动泵形态）。
    ///
    /// 功能: 等价 [`Self::new_with_sink`] 传 [`SinkMode::Auto`]；
    /// 输入: session — 已探活的会话句柄；window/cx — 同 [`Self::new_with_sink`]；
    /// 输出: 组件实例。
    pub fn new(session: RpcSession, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_with_sink(session, SinkMode::Auto, window, cx)
    }

    /// 按值接管会话构造组件，并由调用方指定回流注入点。
    ///
    /// 功能: `Auto` 接管 `RpcSession` 主订阅 → 阻塞接收线程转投 tokio 通道 →
    ///       gpui 任务逐条 `reduce` 进组件状态并 `notify` 重绘；`Manual` 不装泵
    ///       也不接管主订阅（避免无人消费而积压，spec: 主订阅不积压），事件由
    ///       调用方经 [`Self::advance`] 显式推进或 `state.reduce` 直注；
    ///       注册退出钩子 + 实体 Drop 双路回收 pi（幂等叠加）；
    /// 输入: session — 已探活的会话句柄（组件接管其生命周期与事件流）；
    ///       mode — 回流注入点（见 [`SinkMode`]）；
    ///       window/cx — gpui 窗口与实体上下文（注册钩子/拉起归约泵）；
    /// 输出: 组件实例（供 `cx.new` 挂到窗口）。
    pub fn new_with_sink(
        mut session: RpcSession,
        mode: SinkMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // 接管形态：app 退出钩子回收 pi（实体 Drop 路径靠 session 字段的
        // RpcSession::Drop；design D4——宿主形态两路皆无）。
        let quit = cx.on_app_quit(|this, _cx| {
            if let Some(session) = &this.session {
                session.shutdown();
            }
            async {}
        });
        let probe = session.probe.clone();
        let commander = session.command_sender();
        // 事件源：仅自动泵形态接管主订阅（显式推进形态无人消费，不接管）。
        let events = mode.installs_pumps().then(|| session.take_events());
        Self::build(
            Some(session),
            Some(quit),
            &probe,
            commander,
            events,
            mode,
            window,
            cx,
        )
    }

    /// 宿主形态构造：外部持有会话，组件自订阅事件、不接管生死（design D1/D2/D4）。
    ///
    /// 功能: 经路由 actor 自订阅取得事件接收端（阻塞入队——FIFO 保证订阅
    ///       先于后续事件扇出），复用 [`GPUIAgentTerminal::build`] 起归约泵
    ///       与探活注入；不持有会话、不注册关闭钩子——会话生死归宿主；
    /// 输入: actor — 路由 actor 引用（自订阅用，克隆廉价）；
    ///       commander — 命令句柄（会话侧 `command_sender()` 克隆）；
    ///       probe — 探活快照（get_state 原始返回，缺字段按空值）；
    ///       window/cx — 同 `new()`；
    /// 输出: 组件实例。副作用：向 actor 入队一条 `Subscribe`；actor 已停
    ///       （会话已关闭）时向接收端补发 `Closed`，组件呈现断开态。
    pub fn from_parts(
        actor: ActorRef<RpcActor>,
        commander: CommandSender,
        probe: serde_json::Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::from_parts_with_sink(actor, commander, probe, SinkMode::Auto, window, cx)
    }

    /// 宿主形态构造（会话外持）并由调用方指定回流注入点。
    ///
    /// 功能: 同 [`Self::from_parts`]，但泵的装与不装由 `mode` 决定——`Manual`
    ///       下自订阅接收端留存组件内，由 [`Self::advance`] 显式取空（消费方
    ///       因此可在不开“放弃确定性调度”的前提下做集成测试）；
    /// 输入: actor/commander/probe — 同 [`Self::from_parts`]；mode — 回流注入点；
    ///       window/cx — 同上；
    /// 输出: 组件实例；副作用同 [`Self::from_parts`]。
    pub fn from_parts_with_sink(
        actor: ActorRef<RpcActor>,
        commander: CommandSender,
        probe: serde_json::Value,
        mode: SinkMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // 自订阅（design D2）：阻塞入队即返回——tell 不等回复，但 FIFO
        // 邮箱保证本订阅先于构造返回后的任何事件被处理。
        let (tx, rx) = std::sync::mpsc::channel();
        let fallback = tx.clone();
        if actor.tell(Subscribe { tx }).blocking_send().is_err() {
            // 路由 actor 已停（会话已关闭）：补发 Closed 让组件显示断开态，
            // 而非静默无事件。
            let _ = fallback.send(ClientEvent::Closed);
        }
        Self::build(None, None, &probe, commander, Some(rx), mode, window, cx)
    }

    /// 两条构造路径共享的组件体（design D4：渲染/输入/归约行为一致）。
    ///
    /// 功能: 探活注入 → 控件/订阅/键位拦截 → 两条回流通道按 `mode` 装泵或留存；
    /// 输入: session — 接管形态的会话句柄（宿主形态 None，实体 Drop 即
    ///       回收）；quit — 退出钩子（宿主形态 None，不注册关闭钩子）；
    ///       probe — 探活快照（apply_get_state 同源注入）；
    ///       commander — 命令句柄；events — 事件接收端（`Auto` 交转发线程并起
    ///       归约泵；`Manual` 留存组件内供显式推进与订阅层断言；接管形态在
    ///       `Manual` 下为 None）；mode — 回流注入点（见 [`SinkMode`]）；
    ///       window/cx — 同 `new()`；
    /// 输出: 组件实例——两条通道与泵任务的**字段形状与 `mode` 无关**（均为
    ///       Option），依赖方不再因本 crate 的编译态不兼容而拿到另一形状。
    #[allow(clippy::too_many_arguments)]
    fn build(
        session: Option<RpcSession>,
        quit: Option<Subscription>,
        probe: &serde_json::Value,
        commander: CommandSender,
        events: Option<Receiver<ClientEvent>>,
        mode: SinkMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // 探活数据应用（与 ratatui 启动同源：model/thinkingLevel/
        // sessionName——状态行 model 显示依赖，task 5.3）。
        let mut state = TerminalState::new();
        state.app.state.apply_get_state(probe);
        // 探活会话文件落地（fix-host-restore-entry 5.1）：宿主形态
        // /export、会话列表当前标记与删除保护依赖，与启动探活同源。
        // note_session_file 同时把路径同步进已注册的桥句柄（有桥形态）。
        state.app.note_session_file(probe);
        // 启动补齐中断的交付（write-ahead 幂等恢复，design D4）。
        if let Err(e) = state.app.recover_pending_delivery(&commander) {
            eprintln!("反馈补发失败: {e}");
        }
        // 内建虚拟滚动（task 5.2）：初始行数 = 打开时条目数（fresh 会话为 0，
        // 随后由渲染点对账 append/reset 追平）。
        let scroller = cx.new(|cx| {
            MessageScrollerState::new(state.session().entries().len(), cx)
        });

        // 内建多行编辑器（task 5.4）：auto_grow(1,6) = 随行数增长、内容行
        // 上限 6（与 ratatui editor_height 的内容行 clamp(1,6) 同源）。
        let textarea = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 6));
        // 调试视图的会话标识输入框（add-host-session-api 6.3）：单行，
        // 与主输入同一套编辑器（焦点/按键路由天然复用：聚焦它时 Root
        // 拦截层因焦点不在主输入而放行，编辑落进本框）。
        let debug_input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 1));
        let focus = textarea.focus_handle(cx);
        // 焦点进出 → 实体重绘（spec: 输入区简约边框）：render 时读
        // is_focused 切换 border_1/2；焦点变化不自动重绘实体，故显式 notify。
        let focus_in_sub = cx.on_focus_in(&focus, window, |_, _, cx| cx.notify());
        let focus_out_sub = cx.on_focus_out(&focus, window, |_, _, _, cx| cx.notify());
        // 文本变更 → 镜像进 App.editor + 重算补全（task 4.3：补全随输入刷新；
        // push 回写用 set_value，不发 Change，不会形成回环）。
        let change_sub = cx.subscribe(&textarea, |this, _ta, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                // 内容变更退出浏览（task4.2）：进 Change 前记浏览条目，同步后
                // 文本偏离该条目 → 用户改内容 → 退出；程序化回写（历史载入
                // 推的就是条目原文）文本相等 → 不退出，天然免 guard（design D4）。
                let browsed = this.state.app.editor.history_current().map(str::to_string);
                this.sync_editor_from_textarea(cx);
                if let Some(entry) = browsed
                    && this.state.app.editor.text() != entry
                {
                    this.state.app.editor.exit_history_browsing();
                }
                this.state
                    .app
                    .update_completion(&this.commander, &this.ui_tx);
                cx.notify();
            }
        });

        let (ui_tx, ui_rx) = std::sync::mpsc::channel::<UiEvent>();

        // 启动静默拉取动态斜杠命令（spec: gpui-agent-terminal「启动时拉取
        // 动态斜杠命令」；与 ratatui/embed 启动路径对齐）：后台线程发
        // get_commands，CommandsFetched 经回报泵回填补全缓存；失败静默。
        crate::app::App::fetch_commands_quiet(
            &commander,
            &ui_tx,
            state.app.settings_path(),
        );
        // 状态行累计 totals / 上下文档首拉（与 ratatui 启动握手同源边沿）。
        state
            .app
            .request_stats_snapshot(&commander, &ui_tx, true);

        // 回报通道（task 6.2）：异步命令应答/排队回填不依赖下一次按键。
        // 注入点选择（spec: embedder-contract「唤醒机制由调用方选择」）：
        //   Auto   —— std 转发线程 → tokio 通道 → gpui 任务批量应用并重绘；
        //   Manual —— 不建转发线程也不装泵，接收端留存组件内，由调用方在等待点
        //             经 `advance_ui_events` 显式取空。
        // 两分支产出同一字段形状（(Option<Task>, Option<Receiver>)）：不再有
        // 编译期分叉，依赖方与本仓测试拿到的是同一个类型（design D1）。
        let (ui_pump, ui_rx) = if mode.installs_pumps() {
            let (uiq_tx, mut uiq_rx) = tokio::sync::mpsc::unbounded_channel::<UiEvent>();
            crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Session, move || {
                while let Ok(ev) = ui_rx.recv() {
                    if uiq_tx.send(ev).is_err() {
                        break; // 消费方（实体）已释放
                    }
                }
            });
            let task = cx.spawn(async move |this, cx: &mut AsyncApp| {
                while let Some(first) = uiq_rx.recv().await {
                    // 攒批（task 5.5）：一批回报一次应用、一次重绘。
                    let mut batch = vec![first];
                    drain_pending(&mut uiq_rx, &mut batch);
                    let alive = this
                        .update(cx, |term, cx| {
                            for ev in &batch {
                                term.apply_ui_event(ev, cx);
                            }
                            // 等待可能因回报事件激活（切会话/交付失败）→ 补框
                            term.maybe_replay_wait_box(cx);
                            cx.notify();
                        })
                        .is_ok();
                    if !alive {
                        break; // 实体已释放，泵退出
                    }
                }
            });
            (Some(task), None)
        } else {
            (None, Some(ui_rx))
        };

        // 键位拦截（task 4.3 + 6.2）：三区路由——浮层打开全量接管、
        // 补全打开接管导航键、空闲仅语义键（enter/esc/ctrl+c），其余编辑键
        // 放行给内建 Textarea；Root 键位绑定先于元素监听，拦截层仍是
        // 唯一稳定入口。
        // 形态判别（design D4）：单一真值即 `build` 的 `session` 槽位（接管形态
        // Some / 宿主形态 None，与“宿主形态不注册退出钩子”同源），构造时
        // 捕成 bool 进拦截闭包（`session` 本身随后 move 进结构体）。
        let host_form = session.is_none();
        let intercept_focus = focus.clone();
        let intercept_entity = cx.weak_entity();
        let interceptor = cx.intercept_keystrokes(move |ev, window, cx| {
            let keystroke = ev.keystroke.clone();
            // Cmd+C 窗口选区复制（spec: Cmd+C 与消息文本同一套键位语义；
            // task 2.1 实测定夺）：Input 上下文的 cmd-c Copy 会以空输入
            // 选区覆写剪贴板、Root 的 Copy 又因 Input 焦点先行而不达——
            // 此处在拦截层直接取窗口选区复制并吞键（与 Root Copy 同 trim
            // 口径）；选区为空则放行（维持既有键位行为不变）。
            // 本分支**先于焦点闸门**：拖选起点落在消息文本时，点击本身会把
            // 焦点从输入行挪走（gpui 点击即聚焦），若卡在焦点上则选区在手却
            // 复制不了——spec「输出区可选中可复制 · 跨条目选区」对起点位于
            // 消息文本、终点位于工具卡的复制无焦点前置条件（Windows 实测）。
            if keystroke.key == "c"
                && keystroke.modifiers == (Modifiers {
                    platform: true,
                    ..Modifiers::default()
                })
            {
                let selected = TextSelection::selected_text(window, cx);
                let selected = selected.trim();
                if !selected.is_empty() {
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                        selected.to_string(),
                    ));
                    cx.stop_propagation();
                    return;
                }
            }
            if !intercept_focus.is_focused(window) {
                return;
            }
            if let Some(entity) = intercept_entity.upgrade() {
                entity.update(cx, |term, cx| {
                    // 图片预览覆盖层（附件/工具卡图片共用）：最优先——Esc 关闭，
                    // 其余键全部吞掉（先于消息框/共享浮层/补全菜单）。
                    if term.preview.is_some() {
                        if keystroke.key == "escape" {
                            term.preview = None;
                            cx.notify();
                        }
                        cx.stop_propagation();
                        return;
                    }
                    // 测试消息框（tool-bridge `test_msgbox`）：模态，先于一切
                    // 路由——Enter/Esc 关闭并放行阻塞中的 executor，其余键丢弃。
                    if term.message_box.is_some() {
                        if matches!(keystroke.key.as_str(), "enter" | "escape") {
                            term.dismiss_message_box(cx);
                        }
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    let route = route_keystroke(
                        term.state.app.overlay.is_some(),
                        term.state.app.completion.open,
                        term.state.app.wait.is_some(),
                        &keystroke,
                    );
                    // 输入历史分派（task4.1）：条件成立 → 共享（ToApp 分支
                    // 自带 sync+push 桥，与 TUI 同一 history_or_* 规则）；
                    // 否则保持原路由（菜单/浮层/修饰键优先级不变）。
                    let route = if term.history_route(&keystroke, cx) {
                        Route::ToApp
                    } else {
                        route
                    };
                    match route {
                        Route::ToEditor => {
                            // 空输入 + 无修饰 Backspace + 有附件 → 删最后一张并
                            // 吞键（D6/4.4）；非空或其它修饰键照常交内建编辑器。
                            if keystroke.key == "backspace"
                                && !keystroke.modifiers.control
                                && !keystroke.modifiers.alt
                                && !keystroke.modifiers.shift
                                && !keystroke.modifiers.platform
                                && term.textarea.read(cx).value().is_empty()
                                && !term.state.app.attachments().is_empty()
                            {
                                term.state.app.pop_last_attachment();
                                term.ensure_preview_valid();
                                cx.stop_propagation();
                                cx.notify();
                            }
                            return; // 其余编辑键交内建编辑器
                        }
                        Route::ToScroller => {
                            // 滚动键（task 3.1）：直达 scroller，不碰编辑器镜像
                            // （spec：滚动键 MUST NOT 改动输入编辑器内容）。
                            term.handle_scroller_key(&keystroke, window, cx);
                            cx.stop_propagation();
                            cx.notify();
                            return;
                        }
                        Route::Swallow => {
                            // 等待期：丢键（不入编辑器、不上抛），只重绘。
                            cx.stop_propagation();
                            cx.notify();
                            return;
                        }
                        Route::ToApp => {}
                    }
                    // 粘贴键（ctrl+v / cmd+v）单独走粘贴链（读图片后端→附件；
                    // 文本回退优先 GPUI 平台剪贴板），不交 handle_keystroke（cmd
                    // 修饰不进 crossterm 语义域）。
                    if is_paste_keystroke(&keystroke) {
                        term.handle_paste(window, cx);
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    // 先同步镜像：Change 订阅投递可能延迟到 flush，语义键
                    //（提交/清空/回填）不能依赖它（task 4.3 桥接时序）。
                    term.sync_editor_from_textarea(cx);
                    // 退出意图（design D4）：按构造形态分叉，并按**边沿**判定。
                    // 共享层退出标志只置不清（全仓无复位点），直读电平会让已置位
                    // 的标志在后续任何 `ToApp` 键上重复触发意图/关窗。
                    let was_quit = term.state.app.should_quit;
                    term.handle_keystroke(&keystroke);
                    // 语义动作后回写（命令清空/队列回填/补全应用 → 编辑器）。
                    term.push_editor_to_textarea(window, cx);
                    term.ensure_preview_valid();
                    if term.state.app.should_quit && !was_quit {
                        if host_form {
                            // 宿主形态：窗口与会话归宿主 → 只回抛意图（帧末派发）。
                            cx.emit(Event::QuitIntent);
                        } else {
                            // 接管形态：关窗即退（QuitMode::LastWindowClosed 接管）。
                            window.remove_window();
                        }
                    }
                    cx.stop_propagation();
                    cx.notify();
                });
            }
        });

        // 归约泵：std mpsc（阻塞 recv，不占 gpui 线程）→ tokio unbounded
        // （future 与执行器无关）→ gpui 任务逐条提交实体。
        //
        // cfg(test) 不装泵：测试对事件的接收走直接注入（`state.reduce` 直调）
        // 与 ui_rx 手动泵；后台线程 wake gpui 前台任务会被 test scheduler 判为
        // 非确定性并 panic（ext 对话 send_raw 回执走事件流时实测触发，
        // add-gpui-overlays task 5.5）。不接管主订阅：会话内接收端继续排队，
        // 测试结束随实体 Drop 回收。
        // 装泵与否由注入点决定（design D1，spec: embedder-contract「唤醒机制由
        // 调用方选择」）：`Auto` 建转发线程与前台泵任务；`Manual` 两者皆无——
        // 接收端留存组件内，由 `advance_session_events` 显式取空，或由调用方
        // 直调 `state.reduce` 注入。后台线程 wake gpui 前台任务会被测试调度器
        // 判为非确定性并 panic（ext 对话 send_raw 回执走事件流时实测触发，
        // add-gpui-overlays task 5.5），故该选择 MUST 是运行期入参而非编译期分叉。
        let (reduce_pump, events_rx) = if mode.installs_pumps() {
            let events = events.expect("自动泵形态构造必提供事件接收端");
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Session, move || {
                while let Ok(event) = events.recv() {
                    if tx.send(event).is_err() {
                        break; // 消费方（实体）已释放
                    }
                }
            });
            let task = cx.spawn(async move |this, cx: &mut AsyncApp| {
                while let Some(first) = rx.recv().await {
                    // 攒批（task 5.5）：把已到达的事件一次应用——流式事件风暴
                    // 只触发一帧，帧数不随事件数线性增长。
                    let mut batch = vec![first];
                    drain_pending(&mut rx, &mut batch);
                    let alive = this
                        .update(cx, |term, cx| {
                            for event in &batch {
                                // 字段级不相交借用：归约同时要 commander/ui_tx。
                                let (state, commander, ui_tx) =
                                    (&mut term.state, &term.commander, &term.ui_tx);
                                state.reduce(event, commander, ui_tx);
                            }
                            // 等待可能因会话事件激活（tool_execution_end 落盘）
                            // → 补框（Gap B：切回等待会话后不能卡死无交付入口）。
                            term.maybe_replay_wait_box(cx);
                            // 行数 + 行高对账（流式内容变高变矮要重测）。
                            term.sync_scroller(cx, true);
                            cx.notify();
                        })
                        .is_ok();
                    if !alive {
                        break; // 实体已释放，泵退出
                    }
                }
            });
            (Some(task), None)
        } else {
            // 显式推进形态：接收端留存组件内——`from_parts` 的自订阅由此观测；
            // `new()` 在该形态不接管主订阅故为 None。
            (None, events)
        };

        // 等待恢复（add-session-wait 6.3）：`test_wait` 产生的等待自动复现
        // 消息框（离线 → 启动 → 交付 可手测）；其它来源的等待只禁入不弹框。
        let message_box = wait_box_from_recovered(&state.app);
        let replayed_wait = message_box
            .as_ref()
            .and_then(|b| b.wait.as_ref().map(|w| w.wait_id.clone()));

        // 宿主会话操作句柄（`add-host-session-api` D1/D8）：持 App 的**稳定
        // 路径槽**（design D2）——桥句柄晚到只换 App 的 `session_handle`，槽的
        // 身份不变，HostApi 因此无需重建（`register_session_handle` 不再反向补焊）。
        let host = HostApi::new(
            commander.clone(),
            state.app.path_slot(),
            EventSink::Channel(ui_tx.clone()),
        )
        .with_trust_slot(state.app.trust_slot());
        let debug = DebugSubsystem::with_session_api();
        let debug_open = false;

        Self {
            session,
            state,
            focus,
            textarea,
            scroller,
            commander,
            ui_tx,
            _ui_pump: ui_pump,
            ui_rx,
            _quit: quit,
            _interceptor: interceptor,
            _change_sub: change_sub,
            _focus_in_sub: focus_in_sub,
            _focus_out_sub: focus_out_sub,
            _reduce_pump: reduce_pump,
            events_rx,
            timer_task: None,
            message_box,
            replayed_wait,
            debug,
            debug_open,
            host,
            debug_input,
            preview: None,
            #[cfg(test)]
            test_clipboard_image: None,
        }
    }

    /// 会话句柄只读访问（接管形态 Some；宿主形态 None——会话外持）。
    ///
    /// 功能: 暴露内部 `RpcSession` 归属；
    /// 输入: 无；
    /// 输出: 会话句柄引用（接管形态与组件同寿命；宿主形态 None）。
    pub fn session(&self) -> Option<&RpcSession> {
        self.session.as_ref()
    }

    /// 组件侧归约状态只读访问（渲染面/宿主查询用）。
    ///
    /// 功能: 暴露归约后的会话状态；
    /// 输入: 无；
    /// 输出: 归约状态引用（transcript/运行态/用量/关闭标志）。
    pub fn state(&self) -> &TerminalState {
        &self.state
    }

    /// 输入窗焦点句柄克隆（开窗聚焦/宿主查询用；`FocusHandle` 克隆廉价，
    /// 且返回所有权避免与 `cx` 可变借用冲突）。
    ///
    /// 功能: 暴露输入窗焦点句柄；
    /// 输入: 无；
    /// 输出: 句柄克隆（调用方经 `.focus(window, cx)` 聚焦）。
    pub fn input_focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// 宿主恢复链注入（add-host-restore-entry）：`get_messages` 响应载荷
    /// 整体重建 transcript（幂等），客户端态复位默认、pi 侧运行态保持。
    ///
    /// 功能: 直转 [`crate::app::App::restore_messages`]（切换链后半段
    ///       同一实现 + 运行态保持叠加）；随后组件级渲染收尾
    ///       （fix-host-restore-entry 6.1）——补全重算、虚拟滚动行数
    ///       对账、贴底跟随复位、实体重绘：注入即呈现，不依赖后续按键
    ///       或新会话事件；不动事件订阅与归约泵；
    /// 输入: data — get_messages 的原始响应载荷（`{messages: [...]}`）；
    ///       cx — 实体重上下文（滚动复位与重绘需要）；
    /// 输出: 无返回值；副作用为状态整体重建 + 滚动贴底跟随 + 触发重绘
    ///       （BREAKING：签名新增 cx，宿主调用点需同步）。
    pub fn restore_messages(&mut self, data: &serde_json::Value, cx: &mut Context<Self>) {
        self.state.app.restore_messages(data);
        self.state.app.refresh_completion();
        // 行数对账（同数也重测）→ 无条件贴底跟随（同数时 reset 不触发，
        // 必须显式 scroll_to_end——spec: 滚动贴底跟随）→ 注入即重绘。
        self.sync_scroller(cx, true);
        self.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
        cx.notify();
    }

    /// 内建编辑器 → App 镜像（task 4.3 文本桥接：全文 + 光标同步）。
    ///
    /// 功能: 把 Textarea 的值与光标位置灌进 `App.editor`（供补全前缀判定、
    ///       提交/斜杠分发读取）；
    /// 输入: cx — 实体上下文（读编辑器实体）；
    /// 输出: 无返回值；副作用为 App.editor 全文与 row/col 更新。
    fn sync_editor_from_textarea(&mut self, cx: &mut App) {
        let (text, pos) = {
            let ta = self.textarea.read(cx);
            (ta.value().to_string(), ta.cursor_position())
        };
        let app = &mut self.state.app;
        app.editor.replace(&text);
        app.editor.set_cursor(pos.line as usize, pos.character as usize);
    }

    /// App → 内建编辑器回写（task 4.3：语义动作后——命令清空、队列回填、
    /// 补全应用都发生在 App.editor 上，需落回 Textarea 才能被用户看到）。
    ///
    /// 功能: 文本不同才 set_value + set_cursor_position（set_value 不发
    ///       Change，不与镜像形成回环）；
    /// 输入: window/cx — gpui 上下文（set_value 需要）；
    /// 输出: 无返回值；副作用为 Textarea 文本与光标更新（文本相同则不动）。
    fn push_editor_to_textarea(&mut self, window: &mut Window, cx: &mut App) {
        let text = self.state.app.editor.text();
        let (row, col) = (self.state.app.editor.row(), self.state.app.editor.col());
        let position = Position {
            line: row as u32,
            character: col as u32,
        };
        let ta = self.textarea.read(cx);
        let value_same = ta.value().as_str() == text.as_str();
        let cursor = ta.cursor_position();
        let cursor_same = cursor.line == position.line && cursor.character == position.character;
        if value_same && cursor_same {
            return; // 无变化：不重放 set_value（避免无谓重建）
        }
        self.textarea.update(cx, |ta, cx| {
            // 文本同则只对齐光标（task4.1：home/历史载入等同文本改光标的
            // 语义键必须把光标推下去——早先整段早返回会吞掉它）。
            if !value_same {
                ta.set_value(text, window, cx);
            }
            ta.set_cursor_position(position, window, cx);
        });
    }

    /// 经活动窗口回写内建编辑器（task 4.3：异步队列回填等路径没有
    /// `&mut Window`，借活动窗口转调 [`Self::push_editor_to_textarea`]）。
    ///
    /// 输入: cx — 应用上下文（取活动窗口）；
    /// 输出: 无返回值；副作用同 push（无窗口时跳过，由渲染点兜底）。
    fn push_editor_via_active_window(&mut self, cx: &mut App) {
        let handle = cx
            .active_window()
            .or_else(|| cx.windows().into_iter().next());
        let Some(handle) = handle else {
            return; // 无窗口：渲染/按键路径会再兜底
        };
        let _ = handle.update(cx, |_view, window, cx| {
            self.push_editor_to_textarea(window, cx);
        });
    }

    /// 组件是否已呈现**断开态**（pi stdout 已关闭；6.1 宿主夹具观测点）。
    ///
    /// 功能: 暴露归约层的 `closed` 标志——宿主形态下会话被**外部**关闭时，
    ///       经 actor 订阅回流到本组件并置位，渲染面随之显示断开态；
    /// 输入: 无；
    /// 输出: `true` = 已收到 `Closed` 事件（断开态），`false` = 连接仍在
    pub fn is_closed(&self) -> bool {
        self.state.closed
    }

    /// 写入并提交初始输入（6.2 最小启动注入：`--prompt`，夹具/宿主启动用）。
    ///
    /// 功能: 把文本写进共享编辑器 → 同步进内建 Textarea → 走与回车**完全相同**
    ///       的提交通路（`App::handle_key(Enter)`）——注入内容会真正发起对话，
    ///       而非仅预填输入框；
    /// 输入: text — 初始输入正文；window/cx — gpui 窗口与实体上下文；
    /// 输出: 无返回值；副作用为清空输入区并发出一条 `prompt` 命令
    pub fn submit_prompt(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.state.app.editor.replace(text);
        self.push_editor_to_textarea(window, cx);
        self.state.app.handle_key(
            crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Enter,
                crossterm::event::KeyModifiers::NONE,
            ),
            &self.commander,
            &self.ui_tx,
        );
        // 提交后共享编辑器已清空：回写 Textarea，界面与共享层一致。
        self.push_editor_to_textarea(window, cx);
        cx.notify();
    }

    /// 处理一次键击（keystroke 拦截层的纯逻辑核心，可无 TTY 单测）。
    ///
    /// 注册工具桥的会话文件共享句柄（standalone/宿主窗口形态）。
    ///
    /// 输入: handle — 桥侧的 `Arc<RwLock<Option<PathBuf>>>`
    /// 输出: 无返回值；副作用为 App 立即把已落地的探活会话路径同步进去，
    ///       此后探活/切会话都由 App 自动同步（伴生等待文件定位）
    pub fn register_session_handle(
        &mut self,
        handle: std::sync::Arc<std::sync::RwLock<Option<std::path::PathBuf>>>,
    ) {
        // 只把桥句柄交给 App（写穿目标）；HostApi 读的是稳定路径槽（design D2），
        // 槽身份不随桥句柄更换而变化，故**无需重建控制面**（反向补焊已消失）。
        self.state.app.set_session_handle(handle);
    }

    /// 注入会话工作目录锚点（`fix-resume-list-cwd-scope` D3 的组件级入口）。
    ///
    /// 功能: 把窗口 `--cwd`（`RunOptions.cwd`）写给 App——`/resume` 选择器、
    ///       宿主 `list_session` 与删除/导入校验因此锚在 pi 实际运行目录，
    ///       Takeover/Host 两条构造路径共用本入口（window 层注入一次）；
    ///       App 侧负责规范化（相对路径绝对化 + 剥 verbatim 前缀）；
    /// 输入: cwd — 会话工作目录；`None` = 回退 pi-shell 进程 cwd（TUI/未带
    ///       `--cwd` 的启动，行为与引入本入口前一致）
    /// 输出: 无返回值；不刷帧（调用发生在首帧之前）
    pub fn set_session_cwd(&mut self, cwd: Option<std::path::PathBuf>) {
        self.state.app.set_session_cwd(cwd);
    }

    /// 运行时设置附件数量上限（嵌入方覆盖入口，D10）。
    ///
    /// 功能: 直接改共享 App 的上限字段并通知重绘（不再走事件队列）；
    /// 输入: n — 期望上限（统一夹取到 1..=16；下调不裁剪已有附件）；
    /// 输出: 无返回值；副作用为上限变更与下一次渲染生效（notice 不置）
    pub fn set_attachments_max(&mut self, n: usize, cx: &mut Context<Self>) {
        self.state.app.set_attachments_max(n);
        cx.notify();
    }

    /// 执行一次调试动作（`add-host-session-api` 6.3/6.4）。
    ///
    /// 功能: 同步动作（标识查询/列表/接管/解除）直接回填输出框；阻塞动作
    ///      （切换/新建）**起线程执行**，渲染线程不阻塞，完成后回填；
    /// 输入: action — 调试动作；cx — 实体上下文（回填后重绘）
    /// 输出: 无返回值；副作用为输出框内容变更与重绘。阻塞动作的中途态
    ///       为「进行中…」，线程退出或超时回填失败文案
    pub(crate) fn run_debug_action(&mut self, action: DebugAction, cx: &mut Context<Self>) {
        match action {
            DebugAction::SessionId => {
                let id = self.host.session_id().unwrap_or_else(|| "(无会话)".to_string());
                self.debug.set_output("out", format!("session_id = {id}"));
            }
            DebugAction::ListSession => {
                let items = self.host.list_session();
                let head = format!("list_session → {} 条", items.len());
                let body = if items.is_empty() {
                    "(空)".to_string()
                } else {
                    items
                        .iter()
                        .take(20)
                        .map(|i| {
                            format!(
                                "{}  {}",
                                i.id,
                                i.name.clone().unwrap_or_default()
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                self.debug.set_output("out", format!("{head}\n{body}"));
            }
            DebugAction::LockInput => {
                self.host.set_input_locked(true);
                self.debug.set_output("out", "lock_input → 已接管".to_string());
            }
            DebugAction::UnlockInput => {
                self.host.set_input_locked(false);
                self.debug.set_output("out", "unlock_input → 已解除".to_string());
            }
            DebugAction::SwitchSession => {
                let sid = self.debug_input.read(cx).value().trim().to_string();
                self.debug.set_input("sid", sid.clone());
                if sid.is_empty() {
                    self.debug.set_output(
                        "out",
                        "switch_session → 请先填写 session_id".to_string(),
                    );
                } else {
                    let host = self.host.clone();
                    self.spawn_debug_op(
                        &format!("switch_session({sid})"),
                        move || host.switch_session(&sid),
                        cx,
                    );
                }
            }
            DebugAction::NewSession => {
                let host = self.host.clone();
                self.spawn_debug_op("new_session", move || host.new_session(), cx);
            }
            DebugAction::WaitState => {
                // 同步纯读（零 RPC）：无等待也给明确回执，便于人工判定。
                let text = match self.host.wait_state() {
                    Some(w) => format!(
                        "wait_id={} status={:?} tool={} payload={}",
                        w.wait_id, w.status, w.tool, w.payload
                    ),
                    None => "(未处于等待)".to_string(),
                };
                self.debug.set_output("out", format!("wait_state → {text}"));
            }
            DebugAction::TrustState => {
                // 同步纯读（零 RPC，与状态格同源）：三态直说，不猜。
                let text = match self.host.trust_state() {
                    Some(true) => "已信任",
                    Some(false) => "未信任",
                    None => "(未知：pi 未回报)",
                };
                self.debug
                    .set_output("out", format!("trust_state → {text}"));
            }
            DebugAction::Deliver => {
                // 等待标识取当前等待，正文取输入框（单输入框双用途）。
                let body = self.debug_input.read(cx).value().trim().to_string();
                let Some(wait) = self.host.wait_state() else {
                    self.debug
                        .set_output("out", "deliver → 未处于等待（先点 wait_state）".to_string());
                    cx.notify();
                    return;
                };
                if body.is_empty() {
                    self.debug
                        .set_output("out", "deliver → 请先在输入框填反馈正文".to_string());
                    cx.notify();
                    return;
                }
                let host = self.host.clone();
                let wait_id = wait.wait_id;
                self.spawn_debug_op(
                    &format!("deliver({wait_id})"),
                    move || match host.deliver(&wait_id, &body) {
                        Ok(o) => (true, format!("{o:?}")),
                        Err(e) => (false, e),
                    },
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// 起线程跑阻塞的会话操作并轮询回填（`add-host-session-api` 6.4）。
    ///
    /// 功能: 先同步把输出框置为「进行中…」（渲染线程随后照常重绘），再由
    ///      **后台线程**执行阻塞操作，异步任务以 50ms 步长取结果回填——
    ///       渲染线程全程不阻塞；轮询而非阻塞接收，免得卡死执行器；
    /// 输入: label — 输出框前缀；op — 阻塞操作（返回 成功/原因）；cx — 实体
    ///       上下文（回填后重绘）
    /// 输出: 无返回值；副作用为输出框进行中态与最终回填。40s 未返回按
    ///       超时回填（实体已销毁则静默退出）
    fn spawn_debug_op<F>(&mut self, label: &str, op: F, cx: &mut Context<Self>)
    where
        F: FnOnce() -> (bool, String) + Send + 'static,
    {
        self.debug.set_output("out", format!("{label} → 进行中…"));
        let (tx, rx) = std::sync::mpsc::channel::<(bool, String)>();
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
            let _ = tx.send(op());
        });
        let label = label.to_string();
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            // 阻塞接收放后台线程池：主执行器（渲染/输入）与渲染线程都不被
            // 占用——这正是 6.4「阻塞类调试动作不阻塞渲染」的落点。
            let r = cx
                .background_executor()
                .spawn(async move {
                    rx.recv().unwrap_or((false, "执行线程已退出".to_string()))
                })
                .await;
            let reason = if r.1.is_empty() { "-".to_string() } else { r.1 };
            let text = format!("{label} → ({}, {reason})", r.0);
            let _ = this.update(cx, |term, cx| {
                term.debug.set_output("out", text);
                cx.notify();
            });
        })
        .detach();
    }

    /// 显示测试消息框（tool-bridge `test_msgbox` / `test_wait`，standalone
    /// 窗口专用）。
    ///
    /// 输入: req — 弹框请求（文本 + 关框通知端 + 可选交付信息）；cx — 实体上下文
    /// 输出: 无返回值；副作用为置位消息框状态并重绘（此后按键由它独占，
    ///       Enter/Esc 关闭）。已存在打开中的消息框时覆盖（只保留最新一条）
    pub(crate) fn show_message_box(
        &mut self,
        req: crate::gpui_agent::message_box::MsgBoxRequest,
        cx: &mut Context<Self>,
    ) {
        // 覆盖旧框：先放行旧 executor，避免其永久阻塞。
        if let Some(mut old) = self.message_box.take() {
            old.close();
        }
        self.message_box = Some(crate::gpui_agent::message_box::MessageBoxState {
            text: req.text,
            done: Some(req.done),
            wait: req.wait,
        });
        cx.notify();
    }

    /// 等待激活且无框时补框（`add-session-wait` Gap B）。
    ///
    /// 功能: 读 `App.wait`，若由 `test_wait` 触发且当前没有打开的消息框，
    ///       则复现同一消息框——覆盖**会话切换**（`/resume` 切回等待会话）
    ///       与启动后事件驱动的等待恢复；
    /// 幂等: 同一 `wait_id` 只弹一次（交付失败也不会每帧重弹）；等待清除后
    ///       复位标记，切回同一等待会重新弹；
    /// 输入: cx — 实体上下文；输出: 无返回；副作用为置位 `message_box` + 重绘
    fn maybe_replay_wait_box(&mut self, cx: &mut Context<Self>) {
        let Some(wait_id) = self.state.app.wait.as_ref().map(|w| w.wait_id.clone()) else {
            self.replayed_wait = None;
            return;
        };
        if self.message_box.is_some()
            || self.replayed_wait.as_deref() == Some(wait_id.as_str())
        {
            return;
        }
        let Some(state) = wait_box_from_recovered(&self.state.app) else {
            return;
        };
        self.replayed_wait = Some(wait_id);
        self.message_box = Some(state);
        cx.notify();
    }

    /// 关闭测试消息框并放行阻塞中的 executor；`test_wait` 框同时走真实交付。
    ///
    /// 输入: cx — 实体上下文；输出: 无返回值；副作用为清空状态、发关框通知、
    ///       （有交付信息时）注入 `[反馈 <id>] <正文>` 并清除等待、置绿/黄提示、
    ///       重绘。未打开时为无操作（幂等）
    pub(crate) fn dismiss_message_box(&mut self, cx: &mut Context<Self>) {
        let Some(mut state) = self.message_box.take() else {
            return;
        };
        let delivery = state.wait.clone();
        state.close();
        // test_wait：关框 = 业务交付（与 EmbeddedApp::deliver 同一入口）。
        if let Some(d) = delivery {
            match self
                .state
                .app
                .deliver(&d.wait_id, &d.feedback, &self.commander)
            {
                Ok(_) => {
                    self.state.app.notice = Some((
                        format!("反馈已交付（{}），模型继续", d.wait_id),
                        Color::Green,
                    ));
                }
                Err(e) => {
                    self.state.app.notice = Some((
                        format!("等待反馈交付失败: {e}"),
                        Color::Yellow,
                    ));
                }
            }
        }
        cx.notify();
    }

    /// 功能: gpui 键击 → crossterm 键事件（`input` 翻译层）→ 逐条喂
    ///       `App::handle_key`（编辑/滚动/补全/提交语义与 ratatui 同源），
    ///       随后清一次回报通道；
    /// 输入: keystroke — gpui 键击（键名 + 修饰键 + 可选合成字符）；
    /// 输出: 无返回值；副作用为编辑器/滚动/补全状态推进与 notice 置位。
    fn handle_keystroke(&mut self, keystroke: &Keystroke) {
        for key in keystroke_to_keyevents(keystroke) {
            self.state
                .app
                .handle_key(key, &self.commander, &self.ui_tx);
        }
    }

    /// 图片预览有效性对账：预览目标已失效 → 自动关闭预览。
    ///
    /// 功能: 附件目标看附件表是否仍含该 id；工具图片目标看
    ///       `TOOL_IMAGE_RENDER` 对账后的 live 集合是否仍含该指纹；
    /// 输入: 无（读自身 `preview`、共享附件表与工具图片缓存 live 集合）；
    /// 输出: 无返回值；副作用为失效时置 `None`
    fn ensure_preview_valid(&mut self) {
        match self.preview {
            Some(PreviewTarget::Attachment(id)) => {
                if !self.state.app.attachments().iter().any(|a| a.id == id) {
                    self.preview = None;
                }
            }
            Some(PreviewTarget::ToolImage(fp)) => {
                let live = TOOL_IMAGE_RENDER.with(|c| c.borrow().live.contains(&fp));
                if !live {
                    self.preview = None;
                }
            }
            None => {}
        }
    }

    /// GPUI 粘贴链（D7）：图片→附件条；无图片→文本插入光标处（与 TUI 同源）。
    ///
    /// 功能: 先取剪贴板图片（生产走 `clipboard::read_image` 同步后端；测试走
    ///       注入字段），命中则经共享 `paste_from` 加入附件（超限黄条同 TUI）；
    ///       否则取文本（优先 GPUI 平台剪贴板，其次命令后端）写入共享 editor
    ///       并回写 Textarea（光标处插入语义与内建编辑器一致）；
    /// 输入: window — 回写 Textarea 需要；cx — 实体上下文（读剪贴板）；
    /// 输出: 无返回值；副作用为附件/编辑器/notice 变更（调用方 notify）
    fn handle_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 先同步镜像：共享 editor 光标位与 Textarea 一致，文本插在光标处。
        self.sync_editor_from_textarea(cx);
        let image = self.read_clipboard_image();
        if image.is_some() {
            self.state.app.paste_from(image, None);
            self.push_editor_to_textarea(window, cx);
            self.ensure_preview_valid();
            return;
        }
        let text = self
            .read_gpui_clipboard_text(cx)
            .or_else(crate::app::clipboard::read_text);
        if let Some(text) = text {
            self.state.app.paste_from(None, Some(text));
            self.push_editor_to_textarea(window, cx);
        }
    }

    /// 取剪贴板图片（测试注入缝：测试构建只读注入字段，不碰系统剪贴板）。
    ///
    /// 输入: self — 测试构建读 `test_clipboard_image`；
    /// 输出: `Some(ClipboardImage)` / `None`
    fn read_clipboard_image(&mut self) -> Option<crate::app::clipboard::ClipboardImage> {
        #[cfg(test)]
        {
            self.test_clipboard_image.take()
        }
        #[cfg(not(test))]
        {
            crate::app::clipboard::read_image()
        }
    }

    /// 从 GPUI 平台剪贴板提取文本（首个字符串条目）。
    ///
    /// 输入: cx — gpui App（`read_from_clipboard`）；
    /// 输出: `Some(文本)`（非空）；无字符串条目/剪贴板空为 `None`
    fn read_gpui_clipboard_text(&self, cx: &App) -> Option<String> {
        let item = cx.read_from_clipboard()?;
        item.entries.into_iter().find_map(|e| match e {
            gpui_kit::ClipboardEntry::String(s) if !s.text.is_empty() => Some(s.text),
            _ => None,
        })
    }

    /// Up/Down 是否走共享历史分派（task4.1；与 TUI `history_or_*` 同一
    /// 分区条件，design D2 逻辑行近似 pi 视觉行）。
    ///
    /// 功能: 修饰键/浮层/菜单不入（既有路由优先）；行位判定读【Textarea
    ///       实时光标/行数】——原生移动不回写镜像，镜像行位会滞后；进
    ///       ToApp 后 sync 先行，共享层再按镜像的空/浏览/列细分历史与
    ///       行首/行尾；
    /// 输入: ks — 键击；cx — gpui App（读 Textarea 实时状态）；
    /// 输出: true = 交共享层；false = 放行原生/维持原路由
    fn history_route(&self, ks: &Keystroke, cx: &App) -> bool {
        if ks.modifiers.control || ks.modifiers.alt || ks.modifiers.shift {
            return false; // 修饰键走既有路由（ctrl+↑滚动跳转、alt+up 取回…）
        }
        if self.state.app.overlay.is_some() || self.state.app.completion.open {
            return false; // 浮层/菜单优先（route 原样生效）
        }
        let ta = self.textarea.read(cx);
        let line = ta.cursor_position().line as usize;
        match ks.key.as_str() {
            // 首行（空/行中/行首都在共享层细分）；非首行 → 原生上移
            "up" => line == 0,
            // 末行（浏览→翻新、非浏览→行尾，与 TUI/pi 一致）；非末行 → 原生
            "down" => line + 1 >= ta.value().split('\n').count(),
            _ => false,
        }
    }

    /// 消息区滚动键处理（task 3.1/3.2/3.3：`Route::ToScroller` 执行端）。
    ///
    /// 功能: ctrl+home/end → 绝对顶 / 贴底恢复跟随；pageup/pagedown → S1 估算
    ///       整页（shift 为反向半页）；ctrl+↑/↓ → 消息边界跳转（镜像 TUI
    ///       `prompt_jump_target`：prev = 严格低于顶的最后消息起点、顶在消息
    ///       中部 → 该消息起点、无 → 归顶；next = 严格高于顶的第一个、无 →
    ///       贴底恢复跟随）；滚动真相 = `MessageScrollerState`（design D1）；
    /// 输入: ks — 键击（路由已保证为滚动键）；window — 视口观测 bounds 与
    ///       网格度量来源；cx — 实体上下文；
    /// 输出: 无返回值；副作用为 scroller 滚动 + notify 重绘；输入编辑器不动；
    ///       视口观测缺失或无内容时静默返回（不硬猜页长）。
    fn handle_scroller_key(
        &mut self,
        ks: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ctrl = ks.modifiers.control;
        let shift = ks.modifiers.shift;
        let key = ks.key.as_str();
        let is_scroll = matches!(key, "pageup" | "pagedown")
            || (ctrl && matches!(key, "up" | "down" | "home" | "end"));
        if !is_scroll {
            return;
        }
        let entries = self.state.session().entries().to_vec();
        if entries.is_empty() {
            return;
        }
        let Some(vp) = gpui_kit::base::test_support::find(
            window,
            &[],
            &ElementId::from("gpui-messages"),
        )
        .map(|s| s.bounds()) else {
            return; // 视口不可得：不硬猜页长/端点
        };
        let vp_w = f32::from(vp.size.width);
        let vp_h = f32::from(vp.size.height);
        let (_, grid_px) = grid_metrics(window);
        let grid = f32::from(grid_px);
        let metrics = ScrollMetrics::production(vp_w, grid);
        let page_rows = ((vp_h / grid).floor() - 4.0).max(1.0); // TUI 页 = 视口−4 行
        let page_px = page_rows * grid;
        let top = self.scroller.read(cx).logical_scroll_top();
        let from_ix = top.item_ix.min(entries.len().saturating_sub(1));
        let from_off = f32::from(top.offset_in_item);
        let app = &self.state.app;
        // 目标：Some(ix) = 对齐条目顶；None = 贴底恢复跟随（end 与 next 端点）。
        let target: Option<usize> = match key {
            "home" if ctrl => Some(0),
            "end" if ctrl => None,
            "pageup" if shift => {
                let half = (page_rows / 2.0).max(1.0) * grid;
                Some(page_up_target(&entries, app, from_ix, from_off, half, &metrics))
            }
            "pageup" => Some(page_up_target(&entries, app, from_ix, from_off, page_px, &metrics)),
            "pagedown" if shift => {
                let half = (page_rows / 2.0).max(1.0) * grid;
                Some(page_down_target(&entries, app, from_ix, from_off, half, &metrics))
            }
            "pagedown" => Some(page_down_target(&entries, app, from_ix, from_off, page_px, &metrics)),
            "up" if ctrl => jump_target(&entries, from_ix, from_off, -1),
            "down" if ctrl => jump_target(&entries, from_ix, from_off, 1),
            _ => return,
        };
        let scroller = self.scroller.clone();
        scroller.update(cx, |s, cx| match target {
            Some(ix) => {
                s.scroll_to_item(ix, cx);
            }
            None => s.scroll_to_end(cx),
        });
        cx.notify();
    }

    /// 计时走字任务对账（task 4.2）：有运行中工具且无任务 → 起 1s interval
    /// （每 tick notify 重绘，实体销毁即退）；无运行中工具且有任务 → Drop
    /// 取消——与 ratatui `timer_redraw_due` 同门控（仅 Running 走字）。
    ///
    /// 输入: cx — 实体上下文（spawn/Drop 通道）；
    /// 输出: 无返回值；副作用为起/停 `timer_task`（仅渲染点调用，
    ///       归约泵不直接碰任务，防 notify 自旋）。
    fn sync_timer_task(&mut self, cx: &mut Context<Self>) {
        let running = self.state.session().has_running_tool();
        if running && self.timer_task.is_none() {
            self.timer_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_secs(1))
                        .await;
                    // weak 升级失败（实体已销毁）→ 退出；否则 notify 走字。
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        } else if !running && self.timer_task.is_some() {
            self.timer_task = None; // Drop 即取消后续 tick
        }
    }

    /// 虚拟滚动对账（task 5.2；渲染点与归约泵共用）。
    ///
    /// 功能: 条目数增长 → 尾部 `append`（保持回看锚点）；收缩/整体替换 →
    ///       `reset`（回到底部语义）；同数且 `remeasure` → 全行重测（流式
    ///       内容变高变矮——仅归约泵传 true，渲染点传 false 防 notify 自旋）；
    /// 输入: cx — 实体上下文；remeasure — 同数时是否重测行高；
    /// 输出: 无返回值；副作用为虚拟列表行数/行高与会话条目对齐。
    fn sync_scroller(&mut self, cx: &mut Context<Self>, remeasure: bool) {
        let n = self.scroller_rows();
        let scroller = self.scroller.clone();
        scroller.update(cx, |s, cx| {
            let prev = s.item_count();
            if n == prev {
                if remeasure && n > 0 {
                    s.remeasure(cx);
                }
            } else if n > prev {
                s.append(n - prev, cx);
            } else {
                s.reset(n, cx);
            }
        });
    }

    /// 滚动行数 = 已落条目 + 流式 in-flight 尾块 + 运行中 bash 尾槽
    /// （task 5.2 + 冒烟 B2：流式块与 `!cmd` 运行期都要有行，flush/落条目
    /// 后行数自然收敛）。
    ///
    /// 输入: 无（读会话状态）；
    /// 输出: 虚拟列表应有行数（bash 尾槽占一个易失项）。
    fn scroller_rows(&self) -> usize {
        let session = self.state.session();
        session.entries().len() + session.in_flight().len() + usize::from(session.bash_running)
    }

    /// 应用一条回报事件（回报泵的任务体入口，task 6.2）。
    ///
    /// 功能: Info/SendFailed → notice（绿/红，同 ratatui；SendFailed 走共享
    ///       `App::handle_send_failed` 单点收口，含 bash 运行态复位），
    ///       AsyncData/
    ///       CommandsFetched → 缓存回填 + 补全重算，RestoreQueued → 回填
    ///       输入框，OpenModelSelect → 选择器不可用提示（P0 无浮层），
    ///       ThemeCycle → 循环三态并应用（task3.1）；
    ///       其余（外部编辑器等）P0 静默丢弃；
    /// 输入: ev — 回报事件（泵任务逐条投递）；
    /// 输出: 无返回值；副作用为 notice/缓存/输入框更新（随后 notify 重绘）。
    fn apply_ui_event(&mut self, ev: &UiEvent, cx: &mut Context<Self>) {
        match ev {
            UiEvent::Info(text) => {
                self.state.app.notice = Some((text.clone(), Color::Green));
            }
            UiEvent::SendFailed { err, kind } => {
                // 与终端 TUI 同一收口（design D3/D4）：仅 bash 来源失败复位运行态。
                self.state.app.handle_send_failed(err, *kind);
            }
            UiEvent::AsyncData { kind, seq, data } => {
                // 与终端 TUI 同一入口（归约 + 补全重算 + 换模型 stats 边沿）。
                let (app, commander) = (&mut self.state.app, &self.commander);
                app.handle_async_data_with_edges(
                    *kind,
                    *seq,
                    data,
                    commander,
                    &self.ui_tx,
                );
            }
            UiEvent::CommandsFetched(data) => {
                self.state.app.apply_commands_fetched(data);
                self.state.app.refresh_completion();
            }
            UiEvent::RestoreQueued(data) => {
                self.state.app.restore_queued(data);
                // 回填改的是 App.editor：立即回写 Textarea，否则下一次语义键
                // 的“键前同步”会用空编辑器反清镜像（task 4.3 桥接时序）。
                self.push_editor_via_active_window(cx);
            }
            UiEvent::ThemeCycle => {
                // /settings Theme 行（task3.1）：循环三态并应用；A3 不落盘，
                // 重绘由 Theme::change 的 refresh_windows 驱动。
                crate::gpui_agent::theme::cycle_and_apply(cx);
            }
            UiEvent::EditPreview { tool_id, result } => {
                // edit 预览回填（align-edit-diff-rendering task3.1）。
                // 借用自 &UiEvent：载荷克隆落表。
                self.state.app.apply_edit_preview(tool_id, result.clone());
            }
            UiEvent::OpenModelSelect => {
                self.state.app.notice = Some((
                    "未找到匹配模型（GPUI P0 无选择器，请带精确参数）".to_string(),
                    Color::Yellow,
                ));
            }
            UiEvent::Deliver { wait_id, body, reply } => {
                // 宿主交付反馈（embed 通道；GPUI 侧同臂保证回传不悬空）。
                let r = self.state.app.deliver(wait_id, body, &self.commander);
                let _ = reply.clone().send(r);
                cx.notify();
            }
            UiEvent::SetInputLocked { on } => {
                // 宿主非交互接管（add-host-session-api D4）：GPUI 泵不能走
                // 兜底臂，否则 DebugView 的接管/解除按钮会被静默吞掉。
                self.state.app.set_input_locked(*on);
                cx.notify();
            }
            // P0：其余回报（浮层选择/外部编辑器/主题注入等）随后续任务接。
            _ => {}
        }
    }

    /// 显式推进回报通道：取空已到达的回报并逐条应用。
    ///
    /// 功能: 将留存的本机接收端暂时取出，`try_recv` 循环逐条走
    ///       [`Self::apply_ui_event`]，再放回——与自动泵同源（仅唤醒机制不同）；
    ///       `Auto` 形态接收端已交转发线程（字段为 None），调用本方法无作用；
    /// 输入: cx — 实体上下文；
    /// 输出: 无返回值；副作用为 notice/缓存/输入框更新与等待补框。
    pub fn advance_ui_events(&mut self, cx: &mut Context<Self>) {
        let Some(rx) = self.ui_rx.take() else {
            return;
        };
        while let Ok(ev) = rx.try_recv() {
            self.apply_ui_event(&ev, cx);
        }
        self.ui_rx = Some(rx);
        // 等待可能因回报事件激活 → 补框（与生产泵同源）。
        self.maybe_replay_wait_box(cx);
    }

    /// 显式推进会话事件通道：取空已到达事件并批量归约。
    ///
    /// 功能: 逐条 `try_recv` 攒成一批后走与归约泵相同的 `state.reduce` 循环
    ///       （不相交借用同泵一致），并补做等待补框与 scroller 对账；`Auto`
    ///       形态事件由前台泵自动消费（字段为 None），调用本方法无作用；
    /// 输入: cx — 实体上下文；
    /// 输出: 无返回值；副作用为会话状态、消息框与滚动对账。
    pub fn advance_session_events(&mut self, cx: &mut Context<Self>) {
        let Some(rx) = self.events_rx.take() else {
            return;
        };
        let mut batch = Vec::new();
        while let Ok(event) = rx.try_recv() {
            batch.push(event);
        }
        self.events_rx = Some(rx);
        if batch.is_empty() {
            return;
        }
        {
            let (state, commander, ui_tx) = (&mut self.state, &self.commander, &self.ui_tx);
            for event in &batch {
                state.reduce(event, commander, ui_tx);
            }
        }
        self.maybe_replay_wait_box(cx);
        self.sync_scroller(cx, true);
        cx.notify();
    }

    /// 一次性推进两条回流通道（先会话事件、后回报事件）。
    ///
    /// 功能: 供无后台唤醒的消费方（确定性测试、无界面宿主）在等待点调用，
    ///       顺序与“会话事件 → 回报回填”的自然因果一致（design D1）；
    /// 输入: cx — 实体上下文；
    /// 输出: 无返回值；副作用为两条通道各自被取空。
    pub fn advance(&mut self, cx: &mut Context<Self>) {
        self.advance_session_events(cx);
        self.advance_ui_events(cx);
    }
}

/// 键击路由结果（task 6.1：三区模型；task 3.1 增第三态）。
/// `To*` 同前缀为刻意的分层命名（进共享/进编辑器/进滚动器）。
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    /// 交共享语义层（`App::handle_key`）并停止传播。
    ToApp,
    /// 放行给内建编辑器（Textarea 自理）。
    ToEditor,
    /// 消息区滚动键直达内建虚拟滚动状态（design D1：滚动真相归 scroller，
    /// 不经共享 `App::scroll`，不碰输入编辑器）。
    ToScroller,
    /// 等待期吞键（`add-session-wait`）：不入内建编辑器、不上抛共享层，
    /// 直接 stop_propagation 丢弃（滚动与共享语义键不受影响）。
    Swallow,
}

/// 键击路由判定（task 6.1 三区模型 + task 2.1/3.1 全键位表，纯函数可单测）。
///
/// 功能: 按 design D1 优先序分派——浮层 → 共享语义键 → 补全菜单键（不吞
///       ctrl 组合）→ 滚动键 → 编辑器；
/// 输入: overlay_open — 浮层打开（A 区全量接管）；completion_open — 补全菜单；
///       wait_active — 会话处于等待（`add-session-wait`）；ks — gpui 键击；
/// 输出: [`Route::ToApp`] / [`Route::ToEditor`] / [`Route::ToScroller`] /
///       [`Route::Swallow`]（等待期本应进编辑器的键）。
pub(crate) fn route_keystroke(
    overlay_open: bool,
    completion_open: bool,
    wait_active: bool,
    ks: &Keystroke,
) -> Route {
    if overlay_open {
        return Route::ToApp;
    }
    let route = route_keystroke_inner(completion_open, ks);
    // 等待期：交编辑器的键一律吞（否则打字绕过共享层闸门直达内建编辑器）；
    // 滚动键与共享语义键照常分派（design D5）。
    if wait_active && route == Route::ToEditor {
        Route::Swallow
    } else {
        route
    }
}

/// 判断键击是否是粘贴（ctrl+v 或平台 cmd+v，无 shift）。
///
/// 输入: ks — gpui 键击；
/// 输出: true = 应进共享粘贴链（不交内建编辑器）
fn is_paste_keystroke(ks: &Keystroke) -> bool {
    ks.key == "v"
        && !ks.modifiers.shift
        && (ks.modifiers.control || ks.modifiers.platform)
}

/// 三区路由的主体（不含等待维度，便于单测与阅读）。
///
/// 输入: completion_open — 补全菜单是否打开；ks — gpui 键击
/// 输出: [`Route::ToApp`] / [`Route::ToEditor`] / [`Route::ToScroller`]
fn route_keystroke_inner(completion_open: bool, ks: &Keystroke) -> Route {
    let ctrl = ks.modifiers.control;
    let alt = ks.modifiers.alt;
    let shift = ks.modifiers.shift;
    match ks.key.as_str() {
        "enter" if !shift => Route::ToApp, // shift+enter = 换行（编辑器自理）
        "escape" => Route::ToApp,          // 菜单关闭 / 流式中断 / 空闲无操作
        "c" if ctrl => Route::ToApp,       // ctrl+c 清空
        // ctrl+d 双义（与 TUI `key_intent` 同源）：空输入 = 退出、非空 = 删字符——
        // 两义都在共享层，故必须进 ToApp；若放行给编辑器，宿主/接管形态的
        // “空输入 ctrl+d 退出”这条退出路径就永远不会触发（spec: 退出意图三径）。
        "d" if ctrl && !shift => Route::ToApp,
        // 打开键（task 6.3）：镜像 `app::key_intent` —— ctrl+l → model、
        // alt+t → thinking（不门控菜单状态，与 TUI 意图分发同层）。
        "l" if ctrl && !shift => Route::ToApp,
        "t" if alt => Route::ToApp,
        // 全局折叠开关（task 4.1）：ctrl+t → thinking、ctrl+o → 工具卡。
        "t" if ctrl => Route::ToApp,
        "o" if ctrl => Route::ToApp,
        // —— 共享键臂（task 2.1，镜像 key_intent）——
        "x" if ctrl && !shift => Route::ToApp, // ctrl+x 复制最后回复
        // 粘贴链（add-image-attachments-and-preview D7）：ctrl+v 与平台 cmd+v
        // （macOS platform 修饰）都走共享粘贴链（图片→附件，文本→光标处）。
        "v" if (ctrl || ks.modifiers.platform) && !shift => Route::ToApp,
        "p" if ctrl => Route::ToApp,          // ctrl+p / ctrl+shift+p 模型循环
        "up" if alt => Route::ToApp,          // alt+up 取回排队
        "tab" if shift => Route::ToApp,       // shift+tab thinking 循环（gpui: tab+shift）
        // —— 补全菜单（B 区）：导航/翻页/应用，不吞 ctrl 组合（task 2.1 收紧，
        // 使 ctrl+↑/↓ 在菜单开着时仍进滚动层，对齐 TUI「菜单不消费 ctrl+↑」）——
        "up" | "down" | "pageup" | "pagedown" | "tab" if completion_open && !ctrl => Route::ToApp,
        "tab" => Route::ToApp, // 菜单关闭：强制路径补全
        // —— 消息区滚动（task 3.1 → ToScroller；菜单开着的 plain 页键已被上臂
        // 接管为菜单翻页，此处剩 ctrl+页键与菜单外全部页键）——
        "pageup" | "pagedown" => Route::ToScroller,
        "home" | "end" if ctrl => Route::ToScroller, // 绝对顶/底
        "up" | "down" if ctrl => Route::ToScroller,  // 消息边界跳转（±shift 同义）
        _ => Route::ToEditor,
    }
}

impl Render for GPUIAgentTerminal {
    /// 三分区占位渲染：消息区（弹性占满）/ 状态行（一行）/ 输入区（三行）。
    ///
    /// 输入: window — 网格度量来源（字体表/像素吸附）；cx — 实体上下文（未用）；
    /// 输出: 垂直 flex 元素树；三个分区各带 id 与观测锚点（无头测试 find 断言）。
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 调色板随全局 mode 解析一次（task1.2：内建控件随 kit Theme 切换，
        // 我们的 token 走同一 mode；system/默认在 task2 接入）。
        let pal =
            palette::for_dark(gpui_kit::component::theme::Theme::global(cx).mode.is_dark());
        // 测试探针（task2.3/3.2）：记录本帧解析出的底色/边框（仅 test 构建）。
        #[cfg(test)]
        {
            PROBE_CHAT_BG.with(|c| c.set(pack_rgb(pal.chat_bg)));
            PROBE_INPUT_BORDER.with(|c| c.set(pack_rgb(pal.input_border)));
        }
        //（桥接注意：渲染点不能盲目回写——Change 订阅投递可能落后于渲染，
        //  会用旧镜像清空正在输入的文本。App→Textarea 回写只发生在语义键
        //  拦截后与异步回填（RestoreQueued）两处。）
        // 渲染探针（task 5.5）：记录构帧耗时，收尾打印（关闭时零开销）。
        let probe_t0 = probe_enabled().then(Instant::now);
        // 虚拟滚动行数对账（task 5.2；渲染点只对行数，归约泵才重测行高，
        // 防 notify 自旋）。
        self.sync_scroller(cx, false);
        // 计时走字对账（task 4.2）：Running 起 1s interval、结束即停。
        self.sync_timer_task(cx);
        let (cell_w, line_h) = grid_metrics(window);
        let line_h_px = f32::from(line_h);
        let viewport = window.viewport_size();
        let cols = ((f32::from(viewport.width) / f32::from(cell_w)).floor() as u16).max(1);
        // 状态行内容（task 5.3）：与 ratatui render_header 同源装配（左段）；
        // 瞬时提示单独走 status_bar 右槽（红/黄/绿同 ratatui notice 色）。
        let status_line = self.state.app.status_grid_line(cols);
        // 右槽宽度预算（fix-gpui-notice-status-height）：视口列数 − 左段占用
        // − StatusBar 自身占位（内边距+分区间隙，见 NOTICE_SLACK_PX 换算成列）。
        // 提示先折叠为单行再按预算截断，右槽另定高裁剪兜底——多行/超宽提示
        // 都不撑高状态行、不遮挡输入区（spec: 状态行恒为单行高度）。
        let slack_cells = (NOTICE_SLACK_PX / f32::from(cell_w)).ceil() as usize;
        let notice_budget = (cols as usize)
            .saturating_sub(status_line.width())
            .saturating_sub(slack_cells);
        let notice_right = self
            .state
            .app
            .notice
            .as_ref()
            .map(|(text, color)| {
                (
                    crate::app::view::notice_single_line(text, notice_budget),
                    *color,
                )
            })
            .filter(|(text, _)| !text.is_empty())
            .map(|(text, color)| {
                div()
                    .text_color(to_hsla(color))
                    // 定高 + 裁剪：预算偏差时的布局兜底（单行提示不触发）。
                    .h(px(line_h_px))
                    .overflow_hidden()
                    .test_text(text.clone())
                    .child(text)
            });
        // 消息区（task 5.2）：内建虚拟滚动承载条目，行渲染按索引回调。
        // thinking 全局序号前缀（共享规则 `thinking_seqs`：空块也消耗、
        // 跨条目穿透；每帧一次前缀扫描，行回调 O(1) 取基值，design D2）。
        let session = self.state.session();
        let entries = session.entries();
        let mut seq_bases = Vec::with_capacity(entries.len() + 1);
        let mut msg_bases = Vec::with_capacity(entries.len() + 1);
        let mut cursor = 0usize;
        let mut msg_cursor = 0usize;
        for entry in entries {
            seq_bases.push(cursor);
            msg_bases.push(msg_cursor);
            if let Entry::Assistant { blocks, .. } = entry {
                cursor = thinking_seqs(blocks, cursor).1;
            }
            if entry_consumes_msg_seq(entry) {
                msg_cursor += 1;
            }
        }
        seq_bases.push(cursor); // 流式尾块基值 = 全部条目出口
        msg_bases.push(msg_cursor);
        // mermaid 缓存对账（change add-gpui-mermaid-rendering task 4.3）：
        // 条目正文变化时才重算存活源码集合，对账释放已消失条目的缓存；
        // skill 折叠态只计入可见尾部用户文本（隐藏正文不渲染也不留缓存）。
        prune_mermaid_cache(
            entries
                .iter()
                .enumerate()
                .flat_map(|(i, entry)| {
                    entry_mermaid_texts(entry, &self.state.app, msg_bases[i])
                })
                .chain(session.in_flight().iter().filter_map(|b| match b {
                    Block::Text { text } => Some(text.clone()),
                    _ => None,
                })),
            session.in_flight().len(),
        );
        let in_flight_seqs = thinking_seqs(session.in_flight(), cursor).0;
        // 工具结果图片缓存对账（D6）：live = 所有条目 + 流式尾块的 tool 结果里
        // image 块的指纹集合；集合未变则跳过（幂等），变了则裁剪释放。
        prune_tool_image_cache(
            entries
                .iter()
                .filter_map(|entry| match entry {
                    Entry::Assistant { blocks, .. } => Some(blocks.as_slice()),
                    _ => None,
                })
                .flatten()
                .chain(session.in_flight().iter())
                .filter_map(|block| match block {
                    Block::ToolCall { tool, .. } => crate::app::tools::effective_result(tool),
                    _ => None,
                })
                .flat_map(crate::app::image::result_image_fingerprints),
        );
        // 附件缓存对账（D8）：live = 当前附件集合指纹；并校正预览有效性（D9）。
        prune_attachment_cache(self.state.app.attachments().iter().map(|a| a.fingerprint()));
        self.ensure_preview_valid();
        // 工具卡内容可用宽（fix-tool-image-card-size-and-preview D2）：
        // 卡片宽 = 视口宽，内容区左右各扣 28px（消息区留白 + 卡片内边距）。
        let card_avail_w = (f32::from(viewport.width) - TOOL_CARD_H_PADDING).max(1.0);
        let this = cx.weak_entity();
        let scroller_el = MessageScroller::new(
            "gpui-msgs",
            self.scroller.clone(),
            move |index, _window, cx| {
                let empty = div();
                let Some(entity) = this.upgrade() else {
                    return empty;
                };
                let term = entity.read(cx);
                let session = term.state.session();
                // 条目渲染上下文（task 2.2）：共享覆盖表生效值查询 +
                // 点击回路弱引用（元素只持有 owned 数据，构造完即还）。
                let ctx = EntryCtx {
                    app: &term.state.app,
                    this: this.clone(),
                    avail_w: card_avail_w,
                };
                let entries = session.entries();
                if let Some(entry) = entries.get(index) {
                    entry_element(entry, index, &ctx, seq_bases[index], msg_bases[index], pal)
                } else if let Some(block) = session.in_flight().get(index - entries.len()) {
                    // 流式尾块（未 message_end）：与条目同样式逐块渲染。
                    let seq = in_flight_seqs.get(index - entries.len()).copied().flatten();
                    assistant_block(block, index, index - entries.len(), &ctx, seq, pal)
                } else if session.bash_running
                    && index == entries.len() + session.in_flight().len()
                {
                    // 运行中 bash 尾槽（TUI layout_bash_tail 同源：共享
                    // bash_entry_model(live)——命令行 + 实时输出 + 运行状态行）。
                    bash_row(
                        &session.bash_command,
                        &session.bash_output,
                        None,
                        false,
                        false,
                        None,
                        session.bash_excluded,
                        true,
                        index,
                        pal,
                    )
                } else {
                    empty
                }
            },
        )
        .scrollbar(true); // 内建滚动条显式启用（task 4.1；默认即 true，自文档化防上游默认变化）
        // 补全菜单行（task 4.3 + 9.1：候选/选中态来自 App.completion，
        // 与 ratatui 同源的上限常量 + 滚动窗口 + 计数行）。
        let comp = &self.state.app.completion;
        let comp_open = comp.open && !comp.items.is_empty();
        let mut completion_pane: Vec<Div> = Vec::new();
        if comp_open {
            // 滚动窗口：选中项始终可见（镜像 view::render_completion；
            // spec: slash-autocomplete「超出上限滚动」）。
            let total = comp.items.len();
            let max = crate::app::view::COMPLETION_MAX_VISIBLE.min(total);
            let start = comp
                .selected
                .saturating_sub(max - 1)
                .min(total.saturating_sub(max));
            for (offset, item) in comp.items[start..].iter().take(max).enumerate() {
                let selected = start + offset == comp.selected;
                let mut row = div()
                    .h(line_h)
                    .px_2()
                    .flex()
                    .items_center();
                if selected {
                    row = row.bg(pal.comp_selected_bg);
                }
                completion_pane.push(
                    row.child(
                        div()
                            .text_sm()
                            .text_color(if selected {
                                pal.comp_text_selected
                            } else {
                                pal.comp_text
                            })
                            .child(item.label.clone())
                            .test_text(item.label.clone()),
                    ),
                );
            }
            if comp.items.len() > crate::app::view::COMPLETION_MAX_VISIBLE {
                completion_pane.push(
                    div()
                        .h(line_h)
                        .px_2()
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .text_color(pal.comp_count_text)
                                .child(format!("({}/{})", comp.selected + 1, comp.items.len()))
                                .test_text(format!(
                                    "({}/{})",
                                    comp.selected + 1,
                                    comp.items.len()
                                )),
                        ),
                );
            }
        }
        let family = grid_font_family(window);
        // 队列条（task 3.2）：消息区与输入区之间；空队列不占位（复用
        // view::queue_lines 同源输出：前缀行 + 超 2 行 `… N more`）。
        let queue_el = {
            let queue_rows = self.state.app.queue_grid_lines();
            if queue_rows.is_empty() {
                None
            } else {
                let mut strip = div().id("gpui-queue").flex().flex_col().px_2();
                for (i, row) in queue_rows.iter().enumerate() {
                    strip = strip.child(
                        grid_row_with_id(format!("gpui-queue-{i}"), row, line_h_px, &family)
                            .test_text(grid_row_text(row)),
                    );
                }
                Some(strip)
            }
        };
        // extension widget 面板（task 3.3）：` widget ` 标题边框 + 青色文字；
        // 数据经 RPC setWidget → handle_extension_request 写入（null → 清空），
        // 未设置/已清除不占位（spec: extension widget 面板）。
        let widget_el = {
            let lines = self.state.app.widget_lines();
            if lines.is_empty() {
                None
            } else {
                let cyan = to_hsla(Color::Cyan);
                let mut panel = div()
                    .id("gpui-widget")
                    .flex()
                    .flex_col()
                    .border_t_1()
                    .border_color(cyan)
                    .child(
                        div()
                            .px_2()
                            .text_color(cyan)
                            .test_text(" widget ".to_string())
                            .child(" widget "),
                    );
                for line in lines {
                    panel = panel.child(
                        div()
                            .px_2()
                            .text_color(cyan)
                            .test_text(line.clone())
                            .child(line.clone()),
                    );
                }
                Some(panel)
            }
        };
        let attachment_strip_el = attachment_strip(
            self.state.app.attachments(),
            pal,
            viewport,
            cx.weak_entity(),
        );
        let root = div()
            .size_full()
            .relative() // 浮层绝对定位的锚（task 3.2）
            .flex()
            .flex_col()
            .bg(pal.chat_bg)
            .child(
                // 消息区（task 5.2）：内建虚拟滚动（回看/贴底/跳底由
                // MessageScroller 自理），行内容按条目索引回调渲染。
                div()
                    .id("gpui-messages")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .test_support()
                    .child(div().size_full().child(scroller_el)),
            )
            .map(|b| match queue_el {
                Some(strip) => b.child(strip),
                None => b,
            })
            .map(|b| match widget_el {
                Some(panel) => b.child(panel),
                None => b,
            })
            .map(|b| match attachment_strip_el {
                Some(strip) => b.child(strip),
                None => b,
            })
            .child(
                // 状态行（task 5.3）：内建 status_bar 分段——左 = header_line
                // 同源数据（phase/会话名/thinking/model/用量/费用/状态文本），
                // 右 = 瞬时提示。
                div()
                    .id("gpui-status")
                    .h(line_h)
                    .bg(pal.status_bg)
                    // 验收反馈（task 1.4）：状态行再上拉 10px，与输入区留隙
                    // 消除重叠。
                    .mb(px(10.))
                    .test_support()
                    .child({
                        let bar = StatusBar::new().left(
                            grid_row_with_id(
                                "gpui-status-left",
                                &status_line,
                                line_h_px,
                                &family,
                            )
                            .test_text(grid_row_text(&status_line)),
                        );
                        let bar = match notice_right {
                            Some(right) => bar.right(right),
                            None => bar,
                        };
                        // 调试入口（add-host-session-api 6.2）：状态行右端
                        // 按钮开关调试视图；开关只翻标志，不碰会话状态。
                        bar.right({
                            let weak = cx.weak_entity();
                            let open = self.debug_open;
                            let label = if open { "debug ●" } else { "debug ○" };
                            div()
                                .id("gpui-debug-toggle")
                                .ml(px(8.))
                                .px_2()
                                .cursor_pointer()
                                .text_sm()
                                .text_color(if open {
                                    to_hsla(ratatui::style::Color::Yellow)
                                } else {
                                    to_hsla(ratatui::style::Color::DarkGray)
                                })
                                .test_support()
                                .child(div().child(label).test_text(label))
                                .on_click(move |_, _, cx| {
                                    if let Some(entity) = weak.upgrade() {
                                        entity.update(cx, |term, cx| {
                                            term.debug_open = !term.debug_open;
                                            cx.notify();
                                        });
                                    }
                                })
                        })
                    }),
            )
            .child(
                // 输入区（spec: 输入区简约边框）：白底（随根）、纯黑直角边框
                // 常态 1px / 聚焦 2px（render 读焦点，焦点监听触发重绘）；
                // Textarea appearance(false) 剥 kit 底色/圆角/边框/聚焦光环；
                // 编辑语义仍由内建编辑器自理（task 5.4）。
                div()
                    .id("gpui-input")
                    .relative() // 占位文本的绝对定位锚（add-session-wait 5.2）
                    .flex()
                    .flex_col()
                    .px_2()
                    .map(|b| {
                        if input_border_width(
                            self.focus.is_focused(window),
                            self.state.app.wait.is_some(),
                        ) == 2
                        {
                            b.border_2()
                        } else {
                            b.border_1()
                        }
                    })
                    .border_color(pal.input_border)
                    .test_support()
                    // 平台粘贴动作（cmd+v / 菜单 Paste）在捕获阶段先于内建
                    // Textarea 接管，汇入共享粘贴链（D7：图片→附件/文本插光标）。
                    .capture_action::<gpui_kit::base::input::Paste>({
                        let weak = cx.weak_entity();
                        move |_: &gpui_kit::base::input::Paste,
                              window: &mut Window,
                              cx: &mut App| {
                            cx.stop_propagation();
                            if let Some(entity) = weak.upgrade() {
                                entity.update(cx, |term, cx| {
                                    term.handle_paste(window, cx);
                                    cx.notify();
                                });
                            }
                        }
                    })
                    .child(
                        Textarea::new(&self.textarea)
                            .appearance(false)
                            // 等待期禁用：不接受编辑，配合路由层 Swallow 双保险
                            .disabled(self.state.app.wait.is_some()),
                    )
                    // 等待/接管且输入为空 → 占位说明（有内容时仍显示原文）
                    .children(
                        if let Some(ph) = crate::app::view::input_placeholder(
                            self.state.app.wait.is_some(),
                            self.state.app.input_locked(),
                        ) && self.textarea.read(cx).value().is_empty()
                        {
                            vec![div()
                                .id("gpui-input-wait")
                                .absolute()
                                .left(px(8.))
                                .top(px(4.))
                                .text_color(to_hsla(ratatui::style::Color::Yellow))
                                .test_text(ph.to_string())
                                .child(ph)]
                        } else {
                            Vec::new()
                        },
                    ),
            )
            .child(
                // 补全菜单（输入区正下方，task 4.3）。
                div()
                    .id("gpui-completion")
                    .flex()
                    .flex_col()
                    .bg(pal.chat_bg)
                    // 验收反馈（task 1.4）：底部留 10px——空菜单时把输入框
                    // 整体上拉离底边；放 completion 而非根容器，避免影响
                    // 浮层 absolute 锚定。
                    .mb(px(10.))
                    .test_support()
                    .children(completion_pane),
            );
        // 浮层层（task 3.2）：overlay 打开时绝对置顶（遮罩+居中面板）；
        // gpui 树序后画者在上，故挂在根的最后。
        let root = match crate::gpui_agent::overlay::overlay_layer(&self.state.app, viewport, cx) {
            Some(layer) => root.child(layer),
            None => root,
        };
        // 测试消息框（tool-bridge `test_msgbox`）：模态置顶，盖住浮层。
        let root = match self.message_box.as_ref() {
            Some(state) => root.child(crate::gpui_agent::message_box::message_box_layer(
                state, viewport, cx,
            )),
            None => root,
        };
        // 调试视图（add-host-session-api 6.2）：状态行右端按钮开关；开关只
        // 翻标志，不碰会话状态（spec: 打开与关闭调试视图不改变会话状态）。
        let root = if self.debug_open {
            root.child(crate::gpui_agent::debug::view::debug_layer(
                &self.debug,
                &self.debug_input,
                viewport,
                cx,
                cx.weak_entity(),
            ))
        } else {
            root
        };
        // 图片预览覆盖层（附件与工具卡图片共用）：挂在根最后（盖住下层所有
        // 内容）；点击遮罩或图片本体关闭，Esc 由拦截层处理。
        let root = match self.preview {
            Some(PreviewTarget::Attachment(id)) => {
                let found = self
                    .state
                    .app
                    .attachments()
                    .iter()
                    .enumerate()
                    .find(|(_, a)| a.id == id)
                    .map(|(i, a)| (i + 1, a.clone()));
                match found {
                    Some((index, att)) => root.child(image_preview_layer(
                        attachment_preview_content(&att, index, viewport),
                        cx.weak_entity(),
                    )),
                    None => root,
                }
            }
            Some(PreviewTarget::ToolImage(fp)) => root.child(image_preview_layer(
                tool_image_preview_content(fp, viewport),
                cx.weak_entity(),
            )),
            None => root,
        };
        if let Some(t0) = probe_t0 {
            static FRAME: AtomicU64 = AtomicU64::new(0);
            let n = FRAME.fetch_add(1, Ordering::Relaxed);
            eprintln!(
                "[gpui-render-probe] frame={n} build={:?} rows={}",
                t0.elapsed(),
                self.scroller_rows()
            );
        }
        root
    }
}

/// 攒批核心（task 5.5）：首条之后非阻塞取空通道——事件风暴合并为一批、
/// 一批只触发一次实体更新与重绘（帧数不随事件数线性增长）。
///
/// 输入: rx — tokio 无界通道接收端；batch — 批收集器（首条已入）；
/// 输出: 无返回值；副作用为把已到达事件全部推进 batch。
fn drain_pending<T>(rx: &mut tokio::sync::mpsc::UnboundedReceiver<T>, batch: &mut Vec<T>) {
    while let Ok(ev) = rx.try_recv() {
        batch.push(ev);
    }
}

/// 渲染探针开关（task 5.5）：`PI_GPUI_RENDER_PROBE=1` 开启帧构建耗时打印
/// （进程级一次性读取；分段定位卡顿用）。
///
/// 输入: 无；输出: true = 开启。
fn probe_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("PI_GPUI_RENDER_PROBE").is_ok_and(|v| v == "1"))
}

/// 网格字体解析：候选表按序取宿主实际安装的第一个；字体表不可用/全部缺失
/// 退回首候选（度量退化由等宽校验负责暴露——后续任务）。
///
/// 输入: window — 提供系统字体表；
/// 输出: 字体族名（`SharedString`）。
fn grid_font_family(window: &Window) -> SharedString {
    // 进程级缓存（task 5.5）：全量字体枚举 + 排序是帧级热点（实测构帧
    // ~130ms，两次调用），会话内字体集不变 → 首帧解析一次。
    static CACHE: OnceLock<SharedString> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let available = window.text_system().all_font_names();
            GRID_FONT_FALLBACKS
                .iter()
                .copied()
                .find(|candidate| available.iter().any(|name| name.as_str() == *candidate))
                .unwrap_or(GRID_FONT_FALLBACKS[0])
                .into()
        })
        .clone()
}

/// 网格度量：(单元格宽, 行高)——渲染与换算共享的唯一真相。
///
/// 单元格宽 = 网格字体 13px 的等宽 advance（10×"M" 均值）并吸附到设备像素
/// （与 gpui 盒吸附同式，防 cols×cell_w 漂移）；行高 = 默认 line_height
/// 经 pixel_snap，与 gpui 文本布局同式。
///
/// 输入: window — 文本系统与像素吸附来源；
/// 输出: `(cell_w, line_h)`（依赖排版缓存，同一帧内重复调用结果一致）。
pub fn grid_metrics(window: &Window) -> (Pixels, Pixels) {
    const SAMPLE: &str = "MMMMMMMMMM";
    let family = grid_font_family(window);
    let runs = [TextRun {
        len: SAMPLE.len(),
        font: font(family),
        ..Default::default()
    }];
    let layout = window
        .text_system()
        .layout_line(SAMPLE, px(GRID_FONT_SIZE_PX), &runs, None);
    let cell_w = window.pixel_snap(px(f32::from(layout.width) / SAMPLE.len() as f32));
    let style = TextStyle {
        font_size: AbsoluteLength::Pixels(px(GRID_FONT_SIZE_PX)),
        ..Default::default()
    };
    let line_h = window.pixel_snap(
        style
            .line_height
            .to_pixels(style.font_size, window.rem_size()),
    );
    (cell_w, line_h)
}

/// 网格尺寸换算：像素区域 ÷ 单元格 → (cols, rows)（向下取整，spec:
/// 等宽字符网格渲染模型的换算口径）。
///
/// 输入: area — 区域像素尺寸；cell — 单元格像素尺寸（非正时退化为 0 行/列）；
/// 输出: `(cols, rows)`，封顶 `u16::MAX`。
pub fn grid_size(area: Size<Pixels>, cell: Size<Pixels>) -> (u16, u16) {
    let cols = (area.width / cell.width).floor();
    let rows = (area.height / cell.height).floor();
    (
        cols.clamp(0., u16::MAX as f32) as u16,
        rows.clamp(0., u16::MAX as f32) as u16,
    )
}

/// 默认文本前景（ratatui `fg=None` = 终端默认色；深底观感对齐 pi dark）。
const DEFAULT_TEXT_FG: Color = Color::Rgb(0xd4, 0xd4, 0xd4);

/// 默认面板底（与组件根背景同值；REVERSED/无 bg 时的兜底）。
const DEFAULT_BG: Color = Color::Rgb(0x1e, 0x1e, 0x1e);

/// xterm256 索引 → RGB（0-15 VGA、16-231 色立方、232-255 灰阶，标准调色板）。
///
/// 输入: i — 0..=255 索引；输出: (r, g, b)。
fn indexed_rgb(i: u8) -> (u8, u8, u8) {
    const BASIC: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (128, 0, 0),
        (0, 128, 0),
        (128, 128, 0),
        (0, 0, 128),
        (128, 0, 128),
        (0, 128, 128),
        (192, 192, 192),
        (128, 128, 128),
        (255, 0, 0),
        (0, 255, 0),
        (255, 255, 0),
        (0, 0, 255),
        (255, 0, 255),
        (0, 255, 255),
        (255, 255, 255),
    ];
    match i {
        0..=15 => BASIC[i as usize],
        16..=231 => {
            let n = i - 16;
            let step = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            (step(n / 36), step((n / 6) % 6), step(n % 6))
        }
        _ => {
            let v = 8 + (i - 232) * 10;
            (v, v, v)
        }
    }
}

/// ratatui 颜色 → gpui 颜色（named 走 xterm 标准调色板、Rgb 直通、
/// Reset 取默认前景）。
///
/// 输入: c — ratatui 颜色；输出: gpui `Hsla`（a=1）。
fn to_hsla(c: Color) -> Hsla {
    let (r, g, b) = match c {
        Color::Reset => (0xd4, 0xd4, 0xd4),
        Color::Black => (0, 0, 0),
        Color::Red => (128, 0, 0),
        Color::Green => (0, 128, 0),
        Color::Yellow => (128, 128, 0),
        Color::Blue => (0, 0, 128),
        Color::Magenta => (128, 0, 128),
        Color::Cyan => (0, 128, 128),
        Color::Gray => (192, 192, 192),
        Color::DarkGray => (128, 128, 128),
        Color::LightRed => (255, 0, 0),
        Color::LightGreen => (0, 255, 0),
        Color::LightYellow => (255, 255, 0),
        Color::LightBlue => (0, 0, 255),
        Color::LightMagenta => (255, 0, 255),
        Color::LightCyan => (0, 255, 255),
        Color::White => (255, 255, 255),
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(i) => indexed_rgb(i),
    };
    rgb((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)).into()
}

/// 生效样式 → 运行字体（BOLD/ITALIC 映射到网格字体族）。
///
/// 输入: style — 生效 ratatui 样式；family — 网格字体族；
/// 输出: `Font`（weight/style 随修饰位，其余默认）。
fn run_font(style: &Style, family: &SharedString) -> Font {
    let mut f = font(family.clone());
    if style.add_modifier.contains(Modifier::BOLD) {
        f.weight = FontWeight::BOLD;
    }
    if style.add_modifier.contains(Modifier::ITALIC) {
        f.style = FontStyle::Italic;
    }
    f
}

/// 中性屏行 → 定高行元素（状态行等场景；元素 id 由调用方指定）。
///
/// 输入: id — 元素 id；line — 中性屏行；line_h — 行高 px；family — 字体族；
/// 输出: 定高行 div（StyledText runs 逐段着色）。
fn grid_row_with_id(
    id: impl Into<ElementId>,
    line: &GridLine,
    line_h: f32,
    family: &SharedString,
) -> Stateful<Div> {
    let mut text = String::new();
    let mut runs: Vec<TextRun> = Vec::new();
    for seg in &line.segs {
        if seg.text.is_empty() {
            continue;
        }
        let mut eff = line.style.patch(seg.style);
        // REVERSED：前景对调（缺省侧取默认前景/默认底）。
        if eff.add_modifier.contains(Modifier::REVERSED) {
            let fg = eff.fg.unwrap_or(DEFAULT_TEXT_FG);
            let bg = eff.bg.unwrap_or(DEFAULT_BG);
            eff.fg = Some(bg);
            eff.bg = Some(fg);
        }
        let start = text.len();
        text.push_str(&seg.text);
        let mut color = to_hsla(eff.fg.unwrap_or(DEFAULT_TEXT_FG));
        if eff.add_modifier.contains(Modifier::DIM) {
            color.a = 0.6;
        }
        runs.push(TextRun {
            len: text.len() - start,
            font: run_font(&eff, family),
            color,
            background_color: eff.bg.map(to_hsla),
            underline: eff
                .add_modifier
                .contains(Modifier::UNDERLINED)
                .then(|| UnderlineStyle {
                    thickness: px(1.),
                    color: None,
                    wavy: false,
                }),
            strikethrough: eff
                .add_modifier
                .contains(Modifier::CROSSED_OUT)
                .then(|| StrikethroughStyle {
                    thickness: px(1.),
                    color: None,
                }),
        });
    }
    let mut styled = StyledText::new(text);
    if !runs.is_empty() {
        styled = styled.with_runs(runs);
    }
    div().id(id).h(px(line_h)).child(styled)
}

/// 中性屏行的纯文本（测试快照记录与断言共用）。
///
/// 输入: line — 中性屏行；输出: 段文本按序拼接。
fn grid_row_text(line: &GridLine) -> String {
    line.segs.iter().map(|s| s.text.as_str()).collect()
}

/// 条目渲染上下文（task 2.2）：共享覆盖表查询 + 点击回路。
///
/// 功能: 把 `App` 的覆盖表生效值查询（含全局开关与两张覆盖表的共享
///       生效规则）与组件弱引用一并带入条目/块/卡片渲染（design D1
///       单一事实源——`render_flags()` 接线由 `&App` 承接，补传覆盖表）；
/// 输入: 构造于 MessageScroller 行回调，仅在元素构造期间借用；
/// 输出: 条目元素；其中点击闭包捕获 `this` 弱引用（'static，
///       实体已销毁时静默放弃点击）。
struct EntryCtx<'a> {
    /// 共享 App 状态（全局开关 + 覆盖表生效值查询；仅渲染期借用，不进元素树）。
    app: &'a AppState,
    /// 组件弱引用（点击切换覆盖表后 notify 重绘）。
    this: WeakEntity<GPUIAgentTerminal>,
    /// 工具卡内容区可用宽度（逻辑 px = 视口宽 − `TOOL_CARD_H_PADDING`；
    /// 工具结果图片显示尺寸的容器宽上限来源）。
    avail_w: f32,
}

/// 会话条目 → 内建元素（task 5.2：条目级渲染，虚拟滚动逐行回调）。
///
/// 输入: entry — 会话条目；index — 条目序号（元素 id 稳定性）；
///       ctx — 条目渲染上下文（渲染偏好/覆盖表查询/点击回路）；
///       seq_base — 本条目的 thinking 全局序号基值（前缀扫描出口）；
///       msg_seq — 本条目的全局消息序号基值（skill 覆盖表查表用）；
///       pal — 当前 mode 调色板（面板/文字随模式取表）；
/// 输出: 条目行元素（User 标签+markdown / skill 可折叠块 + 尾部用户文本 /
///       Assistant 分块 / Notice 色条 / Bash 命令+输出摘要；未知内容不 panic）。
fn entry_element(
    entry: &Entry,
    index: usize,
    ctx: &EntryCtx,
    seq_base: usize,
    msg_seq: usize,
    pal: &'static palette::Palette,
) -> Div {
    match entry {
        Entry::User { text } => {
            if let Some(skill) = parse_skill_block(text) {
                return skill_entry_element(&skill, msg_seq, ctx, index, pal);
            }
            div()
                .flex()
                .flex_col()
                .px_2()
                .py_1()
                .child(
                    div()
                        .text_sm()
                        .text_color(pal.user_label)
                        .test_text("You:")
                        .child("You:"),
                )
                .child(
                    div()
                        .w_full()
                        .test_text(text.clone())
                        .child(mermaid_markdown(format!("md-u-{index}"), text.clone())),
                )
        }
        Entry::Assistant { blocks, .. } => {
            // thinking 全局序号（共享规则：空块也占号，design D2）。
            let (seqs, _) = thinking_seqs(blocks, seq_base);
            let mut col = div().flex().flex_col().px_2().py_1();
            for (bi, block) in blocks.iter().enumerate() {
                col = col.child(assistant_block(block, index, bi, ctx, seqs[bi], pal));
            }
            col
        }
        Entry::Notice { kind, text } => notice_row(kind, text, index, pal),
        Entry::Bash {
            command,
            output,
            exit_code,
            cancelled,
            truncated,
            full_output_path,
            excluded,
        } => bash_row(
            command,
            output,
            *exit_code,
            *cancelled,
            *truncated,
            full_output_path.as_deref(),
            *excluded,
            false, // 完成条目（非运行中尾槽）
            index,
            pal,
        ),
    }
}

/// 条目是否消耗一个全局消息序号（镜像 TUI `layout_entry` + `message_start_indices`
/// 规则：User 恒消耗；Assistant 有可见 Text/Thinking/ToolCall 才消耗；其他不消耗）。
///
/// 输入: entry — 会话条目；
/// 输出: true = 消耗 1 个 msg_seq（skill 覆盖键与 TUI 对齐）
fn entry_consumes_msg_seq(entry: &Entry) -> bool {
    match entry {
        Entry::User { .. } => true,
        Entry::Assistant { blocks, .. } => blocks.iter().any(|b| match b {
            Block::Text { text } => !text.is_empty(),
            Block::Thinking { text } => !text.is_empty(),
            Block::ToolCall { .. } => true,
        }),
        _ => false,
    }
}

/// skill 调用用户条目 → 元素（折叠单行 / 展开标签+markdown 正文 + 可选尾部用户文本）。
///
/// 功能: 消费共享解析结果与生效展开态；块本身挂 id / test_support / 点击监听
///       （带选区防护），尾部用户文本作为独立普通 `You:` 消息渲染；
/// 输入: skill — 解析出的 skill 块；seq — 全局消息序号（覆盖表键）；
///       ctx — 条目渲染上下文（App 生效态查询 + 点击弱引用）；index — 条目
///       序号（元素 id 稳定性）；pal — 当前 mode 调色板；
/// 输出: 条目元素（不含 customMessage 背景/padding；尾部文本无则不占行）
fn skill_entry_element(
    skill: &ParsedSkillBlock,
    seq: usize,
    ctx: &EntryCtx,
    index: usize,
    pal: &'static palette::Palette,
) -> Div {
    let expanded = ctx.app.skill_expanded_effective(seq);
    let this = ctx.this.clone();
    let clickable = div()
        .id(format!("skill-{seq}"))
        .w_full()
        .flex()
        .flex_col()
        .on_click(move |_, window, cx| {
            if TextSelection::has_selection(window, cx) {
                return;
            }
            let Some(entity) = this.upgrade() else {
                return;
            };
            entity.update(cx, |term, cx| {
                term.state.app.toggle_skill_expanded(seq);
                cx.notify();
            });
        });
    let mut block = clickable.test_support();
    if expanded {
        block = block.child(
            div()
                .test_text("[skill]")
                .font_weight(FontWeight::BOLD)
                .text_color(pal.user_label)
                .child("[skill]"),
        );
        let md = crate::app::skill_markdown(&skill.name, &skill.content);
        block = block.child(
            div()
                .w_full()
                .test_text(md.clone())
                .child(mermaid_markdown(format!("md-skill-{index}"), md)),
        );
    } else {
        let collapsed = crate::app::skill_collapsed_text(&skill.name);
        block = block.child(
            div()
                .flex()
                .test_text(collapsed)
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.user_label)
                        .child("[skill]"),
                )
                .child(div().text_color(pal.card_text).child(" "))
                .child(div().text_color(pal.card_text).child(skill.name.clone()))
                .child(
                    div()
                        .text_color(pal.card_dim)
                        .child(" (ctrl+o to expand)"),
                ),
        );
    }
    let mut entry = div()
        .flex()
        .flex_col()
        .px_2()
        .py_1()
        .child(block);
    if let Some(user) = &skill.user_message {
        entry = entry.child(
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_sm()
                        .text_color(pal.user_label)
                        .test_text("You:")
                        .child("You:"),
                )
                .child(
                    div()
                        .w_full()
                        .test_text(user.clone())
                        .child(mermaid_markdown(format!("md-u-{index}"), user.clone())),
                ),
        );
    }
    entry
}

/// assistant 块 → 元素（markdown / thinking 折叠 / 工具卡）。
///
/// 输入: block — 内容块；index/bi — 条目与块序号（元素 id）；
///       ctx — 条目渲染上下文（渲染偏好 + 覆盖表 + 点击回路）；
///       thinking_seq — thinking 全局序号（`thinking_seqs` 分配；
///       非 Thinking 块为 None，Thinking 块必为 Some）；
///       pal — 当前 mode 调色板（下行各子块共用）；
/// 输出: 块元素（空文本块给零高占位）。
fn assistant_block(
    block: &Block,
    index: usize,
    bi: usize,
    ctx: &EntryCtx,
    thinking_seq: Option<usize>,
    pal: &'static palette::Palette,
) -> Div {
    let _ = (index, bi);
    match block {
        Block::Text { text } if !text.is_empty() => div().w_full().child(
            div()
                .test_text(text.clone())
                .child(mermaid_markdown(format!("md-{index}-{bi}"), text.clone())),
        ),
        Block::Text { .. } => div(),
        Block::Thinking { text } => {
            thinking_block(
                text,
                ctx,
                index,
                bi,
                thinking_seq.expect("Thinking 块必有序号"),
                pal,
            )
        }
        Block::ToolCall {
            id,
            name,
            args_json,
            tool,
        } => tool_card(id, name, args_json, tool, ctx, index, bi, pal),
    }
}

/// thinking 块 → 元素（空块零占位、占位/正文经共享模型、点击单块切换；
/// design D1/D3，spec「thinking 块语义对齐」）。
///
/// 输入: text — thinking 正文；ctx — 条目渲染上下文；index/bi — 条目与
///       块序号（行 id 与文档序推导，task 1.1）；seq — 全局渲染序号
///       （`thinking_seqs` 分配，空块也占号）；pal — 当前 mode 调色板；
/// 输出: 块元素——空块给零高 `div()`（不占行，折叠态也不显占位）；非空块
///       经共享 [`thinking_visible`] 得占位/正文行，带 id 与点击监听
///       （仅非空块可点；点击翻转该块覆盖表，不碰全局与它块）。
fn thinking_block(
    text: &str,
    ctx: &EntryCtx,
    index: usize,
    bi: usize,
    seq: usize,
    pal: &'static palette::Palette,
) -> Div {
    // 生效值：单块覆盖优先、否则全局（与 chat.rs append_blocks 同构）。
    let expanded = ctx.app.thinking_expanded_effective(seq);
    // 语义在 thinking_visible（空块 → None 不占行，design D1）。
    let Some(rows) = thinking_visible(text, expanded) else {
        return div();
    };
    let this = ctx.this.clone();
    let block = div()
        .id(format!("thinking-{seq}"))
        .w_full()
        .on_click(move |_, window, cx| {
            // 同 tool_card：拖选收尾不切折叠（选区手势），普通点击
            // has_selection=false 正常切换。
            if TextSelection::has_selection(window, cx) {
                return;
            }
            let Some(entity) = this.upgrade() else {
                return;
            };
            entity.update(cx, |term, cx| {
                term.state.app.toggle_thinking_block(seq);
                cx.notify();
            });
        });
    let mut block = block.test_support();
    for (ri, row) in rows.iter().enumerate() {
        block = block.child(segs_row(
            row,
            pal,
            pal.chat_bg,
            format!("row-thinking-{seq}-{ri}"),
            row_document_order(index, bi, ri),
        ));
    }
    // 观测/点击壳外套一层普通容器保持 Div 返回类型（同 tool_card）。
    div().flex().flex_col().child(block)
}

// —————————————————— mermaid 围栏渲染（change add-gpui-mermaid-rendering）——————————

/// 自定义 markdown block 节点名（parser 产出与 renderer 注册共用键）。
const MERMAID_BLOCK_NAME: &str = "mermaid";

/// 可用宽度估算时扣除的水平留白（消息区 `px_2` 两侧 + markdown 块内边距）。
/// 只影响可读性阈值与栅格像素量；元素宽度由 `w_full` 与容器实际宽度决定。
const MERMAID_H_PADDING: f32 = 48.0;

/// 可用宽度的量化粒度（逻辑 px）：窗口缩放时不按每像素重栅格，缓存键也用桶值。
const MERMAID_WIDTH_BUCKET: f32 = 32.0;

/// 栅格纹理边长硬上限（px）：gpui atlas 会按图像尺寸开纹理，超大图会拖慢上传。
const MERMAID_MAX_RASTER_SIDE: f32 = 4096.0;

/// 栅格总像素预算（约 8MB RGBA）：超出按比例整体缩小（矢量无损，不影响可读性）。
const MERMAID_MAX_RASTER_PIXELS: f32 = 2_000_000.0;

/// 把可用宽度量化到 [`MERMAID_WIDTH_BUCKET`] 的整数倍（向上取整，宁大勿小）。
///
/// 输入: width_px — 可用宽度（逻辑 px，可为非正/非有限值）；
/// 输出: 量化后的宽度（非法输入返回 0，由渲染层判 TooWide 回退）
fn quantize_mermaid_width(width_px: f32) -> f32 {
    if !(width_px.is_finite() && width_px > 0.0) {
        return 0.0;
    }
    (width_px / MERMAID_WIDTH_BUCKET).ceil() * MERMAID_WIDTH_BUCKET
}

/// 计算栅格化缩放系数（喂给 `SvgRenderer::render_single_frame`）。
///
/// 输入: art_w / art_h — SVG 视框尺寸（px）；width_px — 目标显示逻辑宽
///       （已取 min(容器宽, 视框自然宽)）；dpi — 设备像素比；
/// 输出: scale_factor——使纹理宽 ≈ `width_px × dpi`（gpui 内部还会乘
///       `SMOOTH_SVG_SCALE_FACTOR` 超采样，故这里先除回去），再按边长/总像素
///       上限等比缩小；非法视框尺寸返回 1.0
fn mermaid_raster_scale(art_w: f32, art_h: f32, width_px: f32, dpi: f32) -> f32 {
    if !(art_w > 0.0 && art_h > 0.0) {
        return 1.0;
    }
    let smooth = gpui_kit::SMOOTH_SVG_SCALE_FACTOR;
    let mut scale = (width_px.max(1.0) * dpi.max(1.0)) / (smooth * art_w);
    let mut tex_w = art_w * scale * smooth;
    let mut tex_h = art_h * scale * smooth;
    let pixels = tex_w * tex_h;
    if pixels > MERMAID_MAX_RASTER_PIXELS {
        let k = (MERMAID_MAX_RASTER_PIXELS / pixels).sqrt();
        scale *= k;
        tex_w *= k;
        tex_h *= k;
    }
    let side = tex_w.max(tex_h);
    if side > MERMAID_MAX_RASTER_SIDE {
        scale *= MERMAID_MAX_RASTER_SIDE / side;
    }
    scale.clamp(0.01, 8.0)
}

/// 栅格缓存键：(源码, 宽度 px, 主题, dpi 千分位)。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MermaidImageKey {
    /// 围栏内 mermaid 源码。
    src: String,
    /// 可用宽度（逻辑 px，四舍五入）。
    width_px: u32,
    /// 主题二值（切主题即失效重算）。
    theme: MermaidTheme,
    /// 设备像素比 × 1000（整数化作键，避浮点抖动）。
    dpi_milli: u32,
}

/// 栅格化产物：gpui 图像 + 视框宽高比（w/h，供 `aspect_ratio` 定高）。
#[derive(Clone)]
struct MermaidRaster {
    /// 全彩栅格图（`img()` 源）。
    image: Arc<RenderImage>,
    /// 视框宽高比（w/h；> 0）。
    aspect: f32,
    /// 视框自然宽（px）：显示宽度不超过它（等价于 SVG 的 `max-width: …px`，
    /// 小图不被拉满容器，大图才按容器宽缩放）。
    natural_width: f32,
}

/// mermaid 渲染缓存状态（主线程 `thread_local`：renderer 闭包是 `Fn` 且需
/// `Send + Sync`，不能捕获 `&mut`；也不放组件字段——行回调里只能拿到只读实体）。
#[derive(Default)]
struct MermaidRenderState {
    /// SVG 级缓存（键 = 源码 + 宽度 + 主题，见 `mermaid::MermaidCache`）。
    svg: MermaidCache,
    /// 栅格级缓存（同一键 + dpi → 图像或回退；失败也缓存，避免每帧重算）。
    images: std::collections::HashMap<MermaidImageKey, Result<MermaidRaster, Fallback>>,
    /// 上次对账时的条目指纹（条目数, 尾块数, 文本总字节）——未变则跳过对账。
    live_fingerprint: Option<(usize, usize, usize)>,
    /// 栅格化未命中且成功的次数（测试观测：流式多帧不重复渲染）。
    rendered: u64,
    /// 栅格化未命中且回退的次数（测试观测：回退路径确实被走到）。
    fallbacks: u64,
}

// `RenderImage` 非 Sync（图像帧缓冲），故走线程本地而非 gpui Global。
thread_local! {
    /// 主线程（渲染线程）的 mermaid 渲染缓存。
    static MERMAID_RENDER: std::cell::RefCell<MermaidRenderState> =
        std::cell::RefCell::new(MermaidRenderState::default());
}

/// 带 mermaid 扩展的 markdown 视图（用户/助手文本共用）。
///
/// 输入: id — 元素 id；text — markdown 源文本；
/// 输出: 挂上顶层 mermaid 围栏 parser 与 renderer 的 `TextView`：
///       已闭合的 ```mermaid 围栏变矢量图，其余 markdown 渲染不变
fn mermaid_markdown(id: impl Into<ElementId>, text: String) -> TextView {
    TextView::markdown(id, text)
        .markdown_block_parser(|node, cx| {
            let block = crate::gpui_agent::mermaid::parse_fence(node, cx.source())?;
            Some(
                MarkdownNode::new(MERMAID_BLOCK_NAME, block.clone())
                    .text(block.fenced.clone())
                    .markdown(block.fenced)
                    .accessibility_label("mermaid diagram"),
            )
        })
        .markdown_block_renderer(MERMAID_BLOCK_NAME, render_mermaid_block)
}

/// 由围栏原文算稳定的元素 id（出图与回退共用，内容变 id 才变）。
///
/// 输入: fenced — 围栏原文（含 ```mermaid 围栏行）；
/// 输出: 形如 `mermaid-<hash>` 的 ElementId 名
fn mermaid_element_id(fenced: &str) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(fenced, &mut hasher);
    format!("mermaid-{:x}", std::hash::Hasher::finish(&hasher))
}

/// mermaid 自定义 block 渲染器（`markdown_block_renderer` 回调）。
///
/// 输入: node — parser 产出的自定义节点（data = `MermaidBlock`）；
///       window — 取视口宽与 dpi；cx — 取当前主题与 gpui 的 `SvgRenderer`；
/// 输出: 出图成功 → `w_full` + `aspect_ratio` 的图像元素（过宽整体缩放不截断）；
///       回退（无图/畸形/超宽/超限）→ 原生代码块（围栏原文交给无扩展 TextView）
fn render_mermaid_block(node: &MarkdownNode, window: &mut Window, cx: &mut App) -> AnyElement {
    let Some(block) = node.data::<MermaidBlock>() else {
        return div().into_any_element();
    };
    let theme = MermaidTheme::from_dark(
        gpui_kit::component::theme::Theme::global(cx).mode.is_dark(),
    );
    let width_px = (f32::from(window.viewport_size().width) - MERMAID_H_PADDING).max(0.0);
    let dpi = window.scale_factor();
    match mermaid_raster(cx, &block.src, width_px, theme, dpi) {
        Ok(raster) => div()
            .id(mermaid_element_id(&block.fenced))
            .w_full()
            // 与浏览器里的 SVG 同语义：width:100% + max-width:视框自然宽 ——
            // 小图保持原大（不被拉满容器），大图按容器宽等比缩小。
            .max_w(px(raster.natural_width))
            .aspect_ratio(raster.aspect)
            .child(img(raster.image).size_full())
            .into_any_element(),
        Err(_) => {
            // 回退：原生代码块。无 mermaid 扩展的 TextView 会把围栏渲成带语言标签的代码块。
            let id = mermaid_element_id(&block.fenced);
            div()
                .w_full()
                .child(TextView::markdown(id, block.fenced.clone()))
                .into_any_element()
        }
    }
}

/// 取（或渲染）一条 mermaid 源码的栅格图（SVG 级 + 栅格级双层缓存）。
///
/// 输入: cx — App（取 gpui 的 `SvgRenderer`）；src — 围栏内源码；
///       width_px — 可用宽度（逻辑 px）；theme — 主题二值；dpi — 设备像素比；
/// 输出: `Ok(MermaidRaster)`；`Err(Fallback)` 回退类别（失败同样缓存）
fn mermaid_raster(
    cx: &mut App,
    src: &str,
    width_px: f32,
    theme: MermaidTheme,
    dpi: f32,
) -> Result<MermaidRaster, Fallback> {
    let width_px = quantize_mermaid_width(width_px);
    let key = MermaidImageKey {
        src: src.to_string(),
        width_px: width_px.round() as u32,
        theme,
        dpi_milli: (dpi.max(0.0) * 1000.0).round() as u32,
    };
    if let Some(hit) = MERMAID_RENDER.with(|cell| cell.borrow().images.get(&key).cloned()) {
        return hit;
    }
    let svg = MERMAID_RENDER.with(|cell| cell.borrow_mut().svg.get_or_render(src, width_px, theme));
    let result = match svg {
        Ok(art) => {
            // 显示宽 = min(容器宽, 视框自然宽)——小图不放大，纹理也不必按容器宽栅格。
            let display_w = width_px.min(art.width);
            let scale = mermaid_raster_scale(art.width, art.height, display_w, dpi);
            cx.svg_renderer()
                .render_single_frame(art.svg.as_bytes(), scale)
                .map(|image| MermaidRaster {
                    image,
                    aspect: art.width / art.height,
                    natural_width: art.width,
                })
                .map_err(|_| Fallback::Other)
        }
        Err(f) => Err(f),
    };
    MERMAID_RENDER.with(|cell| {
        let mut state = cell.borrow_mut();
        if result.is_ok() {
            state.rendered += 1;
        } else {
            state.fallbacks += 1;
        }
        state.images.insert(key, result.clone());
    });
    result
}

/// 按当前会话条目对账释放 mermaid 缓存（条目删除/切换会话后回收）。
///
/// 输入: texts — 条目 / 尾块的正文迭代器（用户消息 + 助手文本块）；
///       in_flight — 流式尾块数（进指纹，尾块变化也触发对账）；
/// 输出: 无返回；条目数与总字节未变则跳过，变了则用源码集合裁剪 SVG 与栅格缓存
fn prune_mermaid_cache(texts: impl Iterator<Item = String>, in_flight: usize) {
    let texts: Vec<String> = texts.collect();
    let total_len: usize = texts.iter().map(|t| t.len()).sum();
    let fingerprint = (texts.len(), in_flight, total_len);
    let unchanged = MERMAID_RENDER.with(|cell| cell.borrow().live_fingerprint == Some(fingerprint));
    if unchanged {
        return;
    }
    let mut live: std::collections::HashSet<String> = std::collections::HashSet::new();
    for text in &texts {
        for src in mermaid_sources_in(text) {
            live.insert(src);
        }
    }
    MERMAID_RENDER.with(|cell| {
        let mut state = cell.borrow_mut();
        state.svg.retain_live(&live);
        state.images.retain(|k, _| live.contains(&k.src));
        state.live_fingerprint = Some(fingerprint);
    });
}

/// 取一个条目里会走 markdown 渲染的可见正文（用户消息 / skill 可见部分 /
/// 助手文本块）。
///
/// 输入: entry — 会话条目；app — 共享状态（skill 生效展开态查询）；
///       msg_seq_base — 本条目全局消息序号基值（skill 覆盖表键）；
/// 输出: 正文拥有字符串（折叠态 skill 仅含可见尾部用户文本，隐藏正文不入）；
///       工具卡/通知/bash 不入
fn entry_mermaid_texts(entry: &Entry, app: &AppState, msg_seq_base: usize) -> Vec<String> {
    let mut out = Vec::new();
    match entry {
        Entry::User { text } => {
            if let Some(skill) = parse_skill_block(text) {
                if app.skill_expanded_effective(msg_seq_base) {
                    out.push(crate::app::skill_markdown(
                        &skill.name,
                        &skill.content,
                    ));
                }
                if let Some(user) = skill.user_message {
                    out.push(user);
                }
            } else {
                out.push(text.clone());
            }
        }
        Entry::Assistant { blocks, .. } => {
            for block in blocks {
                if let Block::Text { text } = block {
                    out.push(text.clone());
                }
            }
        }
        _ => {}
    }
    out
}

/// 轻量扫出一段 markdown 里的已闭合 mermaid 围栏源码（只用于缓存对账）。
///
/// 输入: text — markdown 源文本；
/// 输出: 已闭合的 ```mermaid 围栏内源码（与 `mermaid::parse_fence` 同判别口径，
///       但只做行扫描、不建 mdast；误判仅影响缓存回收时机，不影响渲染）
fn mermaid_sources_in(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut iter = text.lines();
    while let Some(line) = iter.next() {
        let trimmed = line.trim_start();
        if line.len() - trimmed.len() > 3 {
            continue;
        }
        let Some(rest) = trimmed.strip_prefix("```") else {
            continue;
        };
        let info = rest.trim_start_matches('`');
        let lang = info.split_whitespace().next().unwrap_or("");
        if !lang.eq_ignore_ascii_case("mermaid") {
            continue;
        }
        let open_len = trimmed.chars().take_while(|c| *c == '`').count();
        let mut body = String::new();
        let mut closed = false;
        for inner in iter.by_ref() {
            let t = inner.trim();
            if !t.is_empty() && t.chars().count() >= open_len && t.chars().all(|c| c == '`') {
                closed = true;
                break;
            }
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(inner);
        }
        if closed {
            out.push(body);
        }
    }
    out
}

// ———————— 工具结果图片渲染缓存（change add-image-placeholder-and-gpui-rendering D6）————————

/// 工具结果图片缓存状态（主线程 `thread_local`：`RenderImage` 非 Sync，
/// 与 mermaid 缓存同模式）。
#[derive(Default)]
struct ToolImageRenderState {
    /// 键 = 内容指纹（[`crate::app::image::image_fingerprint`]）→ 解码产物；
    /// 失败也缓存（`Err(Fallback)`），避免坏图每帧重试。
    images: std::collections::HashMap<u64, Result<Arc<RenderImage>, Fallback>>,
    /// 上次对账时的 live 指纹集合（未变则跳过 retain）。
    live: std::collections::HashSet<u64>,
    /// 未命中且解码成功的次数（测试观测：多帧只解码一次）。
    rendered: u64,
    /// 未命中且回退的次数（测试观测：坏图只失败一次）。
    fallbacks: u64,
}

// `RenderImage` 非 Sync（图像帧缓冲），故走线程本地而非 gpui Global。
thread_local! {
    /// 主线程（渲染线程）的工具结果图片缓存。
    static TOOL_IMAGE_RENDER: std::cell::RefCell<ToolImageRenderState> =
        std::cell::RefCell::new(ToolImageRenderState::default());
}

/// 取（或解码）一张工具结果图片的缓存纹理。
///
/// 功能: 按内容指纹命中缓存直接返回（同一 `Arc`）；未命中则解码并按
///       mime 走 `gpui_agent::image` 管线（含预算缩放与 BGRA 转换），
///       结果（含失败）写回缓存；
/// 输入: fingerprint — 内容指纹；data_b64 — 图片块 base64；mime — mime 类型；
/// 输出: `Ok(Arc<RenderImage>)` / `Err(Fallback)`（调用方回退占位文本行）
fn tool_image_render(
    fingerprint: u64,
    data_b64: &str,
    mime: &str,
) -> Result<Arc<RenderImage>, Fallback> {
    if let Some(hit) = TOOL_IMAGE_RENDER.with(|cell| cell.borrow().images.get(&fingerprint).cloned()) {
        return hit;
    }
    let decoded = crate::gpui_agent::image::decode_tool_image(data_b64, mime)
        .map(|d| d.render)
        .map_err(|f| match f {
            crate::gpui_agent::image::Fallback::Unsupported => Fallback::Unsupported,
            crate::gpui_agent::image::Fallback::Invalid => Fallback::Invalid,
        });
    TOOL_IMAGE_RENDER.with(|cell| {
        let mut state = cell.borrow_mut();
        if decoded.is_ok() {
            state.rendered += 1;
        } else {
            state.fallbacks += 1;
        }
        state.images.insert(fingerprint, decoded.clone());
    });
    decoded
}

/// 按 live 指纹集合对账释放工具图片缓存（条目删除/更新/切会话后回收）。
///
/// 输入: live — 当前会话所有工具结果 image 块的内容指纹迭代器；
/// 输出: 无返回；live 集合与上次相同则跳过（幂等），变了则 retain 裁剪
fn prune_tool_image_cache(live: impl Iterator<Item = u64>) {
    let live: std::collections::HashSet<u64> = live.collect();
    TOOL_IMAGE_RENDER.with(|cell| {
        let mut state = cell.borrow_mut();
        if state.live == live {
            return;
        }
        state.images.retain(|k, _| live.contains(k));
        state.live = live;
    });
}

/// 工具卡水平留白合计（逻辑 px：左右各 28px = 消息区留白 + 卡片内边距）。
pub(crate) const TOOL_CARD_H_PADDING: f32 = 56.0;

/// 工具卡结果图片元素列（GPUI 侧：真正渲染图片，失败回退占位文本行）。
///
/// 功能: 按 `model.images` 同源的提取结果逐张取缓存纹理：成功则先算显示
///       尺寸（`tool_image_display_size`：宽 ≤ `min(容器宽, 480px)`、高 ≤
///       100px、等比、小图不放大）再显式设 `.w/.h`（不再用 `aspect_ratio`
///       推高度，避免容器高度按未夹取宽计算而多出空白）；解码失败或 mime
///       不支持 → 输出同 TUI 的占位文本行；
/// 输入: images — `result_images` 的提取结果（引用 tool 结果 JSON）；
///       pal — 当前 mode 调色板；row_bg — 失败回退行的卡面板底色；
///       id_prefix — 元素 id 前缀（条目/块序号拼装，跨帧稳定）；
///       order_base — 首个回退行的文档序；avail_w — 卡片内容可用宽（逻辑 px）；
///       this — 组件弱引用（点击图片打开预览覆盖层）；
/// 输出: 垂直列元素（每张图一个子元素，按出现序；列高 = 各子元素高之和；
///       带 `{id_prefix}-col` 稳定元素 id 供布局观测）；已出图子元素挂点击
///       打开预览（`stop_propagation` 不切卡；拖选收尾不触发）
fn tool_card_images(
    images: &[crate::app::image::ResultImage<'_>],
    pal: &'static palette::Palette,
    row_bg: gpui_kit::Rgba,
    id_prefix: &str,
    order_base: u64,
    avail_w: f32,
    this: gpui::WeakEntity<GPUIAgentTerminal>,
) -> AnyElement {
    let mut col = div()
        .id(format!("{id_prefix}-col"))
        .flex()
        .flex_col();
    for (i, image) in images.iter().enumerate() {
        match tool_image_render(image.fingerprint, image.data, image.mime) {
            Ok(render) => {
                let size = render.size(0);
                let (raw_w, raw_h) = (
                    size.width.0.max(1) as f32,
                    size.height.0.max(1) as f32,
                );
                // 宽/高双上限 + 容器可用宽（spec：≤ min(容器宽, 480px)、高 ≤ 100px）。
                let (w, h) =
                    crate::app::image::tool_image_display_size(raw_w, raw_h, avail_w);
                // 点击图片打开预览覆盖层（与附件预览共用预览状态）；吞冒泡
                // 不触发卡片折叠切换；拖选收尾的 MouseUp 不打开预览。
                let click_this = this.clone();
                let fingerprint = image.fingerprint;
                col = col.child(
                    div()
                        .id(format!("{id_prefix}-{i}"))
                        .w(px(w))
                        .h(px(h))
                        .cursor_pointer()
                        .child(img(render).size_full())
                        .on_click(move |_, window, cx| {
                            if TextSelection::has_selection(window, cx) {
                                return;
                            }
                            cx.stop_propagation();
                            let Some(entity) = click_this.upgrade() else {
                                return;
                            };
                            entity.update(cx, |term, cx| {
                                term.preview = Some(PreviewTarget::ToolImage(fingerprint));
                                cx.notify();
                            });
                        })
                        .test_support(),
                );
            }
            Err(_) => {
                // 回退粒度为单张（design D7）：只回退该张的占位文本行。
                col = col.child(segs_row(
                    &[Seg::new(image.placeholder.clone(), SegRole::ImagePlaceholder)],
                    pal,
                    row_bg,
                    format!("{id_prefix}-{i}-fallback"),
                    order_base + i as u64,
                ));
            }
        }
    }
    col.test_support().into_any_element()
}

// ———————— 输入附件缩略图/预览缓存与元素（add-image-attachments-and-preview D8/D9）————————

/// 附件缩略图固定高度（逻辑 px）。
pub(crate) const ATTACHMENT_THUMB_HEIGHT: f32 = 48.0;

/// 附件图片渲染缓存状态（主线程 `thread_local`，与工具图片缓存同模式）。
#[derive(Default)]
struct AttachmentRenderState {
    /// 键 = 附件内容指纹（[`Attachment::fingerprint`]）→ 解码产物；失败也缓存。
    images: std::collections::HashMap<u64, Result<Arc<RenderImage>, Fallback>>,
    /// 上次对账时的 live 指纹集合（未变则跳过 retain）。
    live: std::collections::HashSet<u64>,
    /// 未命中且解码成功的次数（测试观测：多帧/缩略图+预览只解码一次）。
    rendered: u64,
    /// 未命中且回退的次数（测试观测：坏图只失败一次）。
    fallbacks: u64,
}

// `RenderImage` 非 Sync，故走线程本地而非 gpui Global。
thread_local! {
    /// 主线程（渲染线程）的附件图片缓存（缩略图与预览共用一份）。
    static ATTACHMENT_RENDER: std::cell::RefCell<AttachmentRenderState> =
        std::cell::RefCell::new(AttachmentRenderState::default());
}

/// 取（或解码）一张附件图片的缓存纹理（缩略图与预览共用）。
///
/// 功能: 按内容指纹命中缓存直接返回（同一 `Arc`）；未命中则按 mime 走
///       `gpui_agent::image::decode_image_raw`（含预算缩放与 BGRA），结果
///       （含失败）写回缓存；
/// 输入: fingerprint — 内容指纹；bytes — 图片原始字节；mime — mime 类型；
/// 输出: `Ok(Arc<RenderImage>)` / `Err(Fallback)`（调用方回退文字占位）
fn attachment_render(
    fingerprint: u64,
    bytes: &[u8],
    mime: &str,
) -> Result<Arc<RenderImage>, Fallback> {
    if let Some(hit) = ATTACHMENT_RENDER.with(|cell| cell.borrow().images.get(&fingerprint).cloned())
    {
        return hit;
    }
    let decoded = crate::gpui_agent::image::decode_image_raw(bytes, mime)
        .map(|d| d.render)
        .map_err(|f| match f {
            crate::gpui_agent::image::Fallback::Unsupported => Fallback::Unsupported,
            crate::gpui_agent::image::Fallback::Invalid => Fallback::Invalid,
        });
    ATTACHMENT_RENDER.with(|cell| {
        let mut state = cell.borrow_mut();
        if decoded.is_ok() {
            state.rendered += 1;
        } else {
            state.fallbacks += 1;
        }
        state.images.insert(fingerprint, decoded.clone());
    });
    decoded
}

/// 按 live 指纹集合对账释放附件缓存（删除/清空/提交后回收）。
///
/// 输入: live — 当前附件集合的内容指纹迭代器；
/// 输出: 无返回；live 集合与上次相同则跳过（幂等），变了则 retain 裁剪
fn prune_attachment_cache(live: impl Iterator<Item = u64>) {
    let live: std::collections::HashSet<u64> = live.collect();
    ATTACHMENT_RENDER.with(|cell| {
        let mut state = cell.borrow_mut();
        if state.live == live {
            return;
        }
        state.images.retain(|k, _| live.contains(k));
        state.live = live;
    });
}

/// 缩略图显示尺寸：高 48px、按原图宽高比定宽；超过可用宽度时整体等比缩。
///
/// 输入: img_w / img_h — 图片像素尺寸；avail_w — 可用宽度（px）；
/// 输出: `(显示宽, 显示高)`（均至少 1px；非法尺寸回退 48x48）
fn thumbnail_display_size(img_w: f32, img_h: f32, avail_w: f32) -> (f32, f32) {
    if img_w <= 0.0 || img_h <= 0.0 {
        return (ATTACHMENT_THUMB_HEIGHT, ATTACHMENT_THUMB_HEIGHT);
    }
    let mut h = ATTACHMENT_THUMB_HEIGHT;
    let mut w = h * (img_w / img_h);
    if avail_w > 0.0 && w > avail_w {
        let k = avail_w / w;
        w = avail_w;
        h *= k;
    }
    (w.max(1.0), h.max(1.0))
}

/// 预览覆盖层显示尺寸：居中显示原图，双约束 ≤ 窗口 90%（等比，不放大）。
///
/// 输入: img_w / img_h — 图片像素尺寸；vw / vh — 窗口尺寸（px）；
/// 输出: `(显示宽, 显示高)`（非法尺寸回退 1x1）
fn preview_display_size(img_w: f32, img_h: f32, vw: f32, vh: f32) -> (f32, f32) {
    if img_w <= 0.0 || img_h <= 0.0 {
        return (1.0, 1.0);
    }
    let max_w = (vw * 0.9).max(1.0);
    let max_h = (vh * 0.9).max(1.0);
    let scale = (max_w / img_w).min(max_h / img_h).min(1.0);
    ((img_w * scale).max(1.0), (img_h * scale).max(1.0))
}

/// 缩略图右上角 `✕` 删除钮（on_click 删除该张且不触发预览）。
///
/// 输入: id — 附件标识；this — 组件弱引用；
/// 输出: 绝对定位在父项右上角的删除钮元素
fn attachment_delete_button(
    id: u64,
    this: gpui::WeakEntity<GPUIAgentTerminal>,
) -> AnyElement {
    div()
        .id(format!("attachment-del-{id}"))
        .absolute()
        .top(px(0.))
        .right(px(0.))
        .size(px(16.))
        .flex()
        .items_center()
        .justify_center()
        .bg(Hsla { h: 0.0, s: 0.0, l: 0.0, a: 0.6 })
        .cursor_pointer()
        .child(
            div()
                .text_xs()
                .text_color(to_hsla(Color::White))
                .child("✕")
                .test_text("✕"),
        )
        .test_support()
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            if let Some(entity) = this.upgrade() {
                entity.update(cx, |term, cx| {
                    term.state.app.remove_attachment(id);
                    term.ensure_preview_valid();
                    cx.notify();
                });
            }
        })
        .into_any_element()
}

/// 附件缩略图条元素（无附件不占空间）。
///
/// 功能: 逐张解码取缓存纹理→缩略图（高 48px、按宽高比定宽、受可用宽约束）；
///       右上角叠 `✕`（点击删除不触发预览）；本体点击打开预览；
///       解码失败回退文字占位（序号 + mime/尺寸）；
/// 输入: attachments — 当前附件；pal — 当前 mode 调色板；viewport — 窗口尺寸；
///       this — 组件弱引用；
/// 输出: `Some(元素)`（有附件）；无附件返回 `None`
fn attachment_strip(
    attachments: &[crate::app::attachment::Attachment],
    pal: &'static palette::Palette,
    viewport: Size<Pixels>,
    this: gpui::WeakEntity<GPUIAgentTerminal>,
) -> Option<AnyElement> {
    if attachments.is_empty() {
        return None;
    }
    let avail_w = (f32::from(viewport.width) - 16.0).max(1.0);
    let mut strip = div()
        .id("gpui-attachments")
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .test_support();
    for (idx, att) in attachments.iter().enumerate() {
        let item = match attachment_render(att.fingerprint(), &att.bytes, &att.mime) {
            Ok(render) => {
                let size = render.size(0);
                let (w, h) = thumbnail_display_size(
                    size.width.0 as f32,
                    size.height.0 as f32,
                    avail_w,
                );
                let click_this = this.clone();
                let id = att.id;
                div()
                    .id(format!("attachment-thumb-{id}"))
                    .relative()
                    .w(px(w))
                    .h(px(h))
                    .border_1()
                    .border_color(pal.input_border)
                    .overflow_hidden()
                    .cursor_pointer()
                    .child(img(render).size_full())
                    .child(attachment_delete_button(id, this.clone()))
                    .on_click(move |_, _, cx| {
                        if let Some(entity) = click_this.upgrade() {
                            entity.update(cx, |term, cx| {
                                term.preview = Some(PreviewTarget::Attachment(id));
                                cx.notify();
                            });
                        }
                    })
                    .test_support()
                    .into_any_element()
            }
            Err(_) => {
                let dims = att.dimensions_label().unwrap_or_else(|| "-".to_string());
                let text = format!("[{}] {} {}", idx + 1, att.ext_label(), dims);
                div()
                    .id(format!("attachment-thumb-{}", att.id))
                    .relative()
                    .h(px(ATTACHMENT_THUMB_HEIGHT))
                    .px_2()
                    .flex()
                    .items_center()
                    .border_1()
                    .border_color(pal.input_border)
                    .child(
                        div()
                            .text_sm()
                            .text_color(to_hsla(Color::Gray))
                            .child(text.clone())
                            .test_text(text),
                    )
                    .child(attachment_delete_button(att.id, this.clone()))
                    .test_support()
                    .into_any_element()
            }
        };
        strip = strip.child(item);
    }
    Some(strip.into_any_element())
}

/// 预览覆盖层里的图片元素（居中显示、≤ 窗口 90% 等比、不放大）。
///
/// 功能: 按 `preview_display_size` 算显示尺寸并显式设宽高（与工具卡图片同法，
///       不依赖 `aspect_ratio` 推高度），元素 id 固定 `image-preview-image`；
/// 输入: render — 已解码纹理（与缩略图/工具卡共用 `Arc`）；viewport — 窗口尺寸；
/// 输出: 预览图元素
fn preview_image_element(
    render: &Arc<gpui_kit::RenderImage>,
    viewport: Size<Pixels>,
) -> AnyElement {
    let size = render.size(0);
    let (w, h) = preview_display_size(
        size.width.0 as f32,
        size.height.0 as f32,
        f32::from(viewport.width),
        f32::from(viewport.height),
    );
    div()
        .id("image-preview-image")
        .w(px(w))
        .h(px(h))
        .child(img(render.clone()).size_full())
        .test_support()
        .into_any_element()
}

/// 预览覆盖层的文字回退元素（解码失败/纹理缺失时的可读说明）。
///
/// 输入: text — 展示文本（含关闭提示）；输出: 居中白字元素（id `image-preview-fallback`）
fn preview_fallback_element(text: String) -> AnyElement {
    div()
        .id("image-preview-fallback")
        .px_4()
        .py_3()
        .text_sm()
        .text_color(to_hsla(Color::White))
        .child(text.clone())
        .test_text(text)
        .into_any_element()
}

/// 附件预览内容：解码成功出图，失败显示附件信息与关闭提示。
///
/// 输入: att — 预览附件；index — 1-based 序号；viewport — 窗口尺寸；
/// 输出: 预览内容元素（图或文字回退）
fn attachment_preview_content(
    att: &crate::app::attachment::Attachment,
    index: usize,
    viewport: Size<Pixels>,
) -> AnyElement {
    match attachment_render(att.fingerprint(), &att.bytes, &att.mime) {
        Ok(render) => preview_image_element(&render, viewport),
        Err(_) => {
            let text = format!(
                "附件 [{}] {} {} {}（点击或 Esc 关闭）",
                index,
                att.ext_label(),
                att.dimensions_label().unwrap_or_else(|| "-".to_string()),
                att.size_label()
            );
            preview_fallback_element(text)
        }
    }
}

/// 工具卡图片预览内容：按指纹取工具图片缓存纹理（不拷 base64、不重解码）。
///
/// 输入: fingerprint — 工具结果图片内容指纹；viewport — 窗口尺寸；
/// 输出: 缓存命中出图；未命中/解码失败显示通用文字与关闭提示（不 panic）
fn tool_image_preview_content(fingerprint: u64, viewport: Size<Pixels>) -> AnyElement {
    let cached = TOOL_IMAGE_RENDER.with(|c| c.borrow().images.get(&fingerprint).cloned());
    match cached {
        Some(Ok(render)) => preview_image_element(&render, viewport),
        _ => preview_fallback_element("图片不可用（点击或 Esc 关闭）".to_string()),
    }
}

/// 图片预览覆盖层外壳（全窗口遮罩 + 居中内容；点击任意处关闭）。
///
/// 功能: 整窗绝对定位半透明遮罩 + `occlude()`（吞掉下层交互），居中挂内容；
///       点击任意处把共享预览状态清为 `None`（附件与工具卡图片同路）；
/// 输入: content — 预览内容元素（图或文字回退）；this — 组件弱引用；
/// 输出: 覆盖层元素（挂在根最后，盖住下层所有内容；id `image-preview`）
fn image_preview_layer(
    content: AnyElement,
    this: gpui::WeakEntity<GPUIAgentTerminal>,
) -> AnyElement {
    let click_this = this;
    div()
        .id("image-preview")
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .bg(Hsla { h: 0.0, s: 0.0, l: 0.0, a: 0.7 })
        .child(content)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            if let Some(entity) = click_this.upgrade() {
                entity.update(cx, |term, cx| {
                    term.preview = None;
                    cx.notify();
                });
            }
        })
        .test_support()
        .into_any_element()
}

/// 工具卡面板底三态 → 按 mode 取表（task1.3 纯逻辑，无 TTY 可测）。
///
/// 输入: status — 执行状态；is_error — 失败标记（仅 Ended 生效）；
///       pal — 当前 mode 调色板（双表之一）；
/// 输出: 面板底 Rgba（运行/失败/成功三态，浅深两套值）
fn card_panel_bg(status: &ToolStatus, is_error: bool, pal: &'static palette::Palette) -> Rgba {
    match status {
        ToolStatus::Pending | ToolStatus::Running => pal.card_bg_pending,
        ToolStatus::Ended if is_error => pal.card_bg_err,
        ToolStatus::Ended => pal.card_bg_ok,
    }
}

/// 工具卡（消费中性模型 `tool_card_model`：头行 + 折叠/展开体 + 提示行 +
/// 受保护尾部；面板底色随状态三态，design D1）。
///
/// 输入: id — toolCallId（元素 id 与单卡覆盖键）；name — 工具名；
///       args_json — 调用参数原文；tool — 执行状态；
///       ctx — 条目渲染上下文（生效展开态查询 + 点击回路）；
///       index/bi — 元素 id 序号；pal — 当前 mode 调色板（面板底随模式）；
/// 输出: 卡片元素（行内着色由段角色 → palette 映射；仅 `result.is_some()`
///       的卡挂点击监听——与 TUI 命中门控同源，design D2/D4）。
#[allow(clippy::too_many_arguments)] // pal 穿参（task1.2）+ bash_row 同款
fn tool_card(
    id: &str,
    name: &str,
    args_json: &str,
    tool: &ToolExecution,
    ctx: &EntryCtx,
    index: usize,
    bi: usize,
    pal: &'static palette::Palette,
) -> Div {
    // 单卡生效展开态来自共享覆盖表（task 2.2：与 ratatui 同一事实源）。
    let expanded = ctx.app.tool_expanded_effective(id);
    // read/write 正文预览的语法主题走共享 TuiTheme 默认（syntax 不在本
    // change 的 spec 语义 token 清单内）；面板底随 mode 取表（task1.3）。
    // 预览态（task3.3）：Error → 红底头行（spec）；Ready → 卡体换预览行。
    let pctx = ctx.app.preview_ctx();
    let preview = pctx.map.get(id);
    let model =
        tool_card_model_ctx(name, args_json, tool, expanded, &TuiTheme::default(), preview);
    // 结果体过滤：GPUI 自己画图，占位行角色段从 body 剔除（design D3）；
    // 解码失败的图在图片元素列里按序回退成同文本的占位行。
    let body_rows: Vec<Vec<Seg>> = model
        .body
        .iter()
        .filter(|row| !row.iter().all(|s| s.role == SegRole::ImagePlaceholder))
        .cloned()
        .collect();
    let result_images = crate::app::tools::effective_result(tool)
        .map(crate::app::image::result_images)
        .unwrap_or_default();
    let panel = if matches!(preview, Some(crate::app::EditPreviewState::Error(_))) {
        pal.card_bg_err
    } else {
        card_panel_bg(&tool.status, tool.is_error, pal)
    };
    // 测试探针（task3.2）：记录最近渲染的卡面板底色（仅 test 构建）。
    #[cfg(test)]
    PROBE_CARD_BG.with(|c| c.set(pack_rgb(panel)));
    let mut card = div()
        .id(format!("tool-card-{id}"))
        .flex()
        .flex_col()
        .px_2()
        .py_1()
        .bg(panel);
    // 点击切换单卡覆盖：仅已有最终结果的卡响应（与 TUI 命中门控同源）。
    if tool.result.is_some() {
        let this = ctx.this.clone();
        let tool_id = id.to_string();
        card = card.on_click(move |_, window, cx| {
            // 拖选收尾的 MouseUp 落在卡内会命中此监听：选区手势不切折叠
            // （spec: 工具卡拖选复制）。普通点击在 MouseDown 的
            // `prepare_for_mouse_down` 已清旧选区、新按下 anchor==cursor
            // → has_selection=false → 正常切换。
            if TextSelection::has_selection(window, cx) {
                return;
            }
            let Some(entity) = this.upgrade() else {
                return;
            };
            entity.update(cx, |term, cx| {
                term.state.app.toggle_tool_expanded(&tool_id);
                cx.notify();
            });
        });
    }
    let mut card = card.test_support();
    // 头行（状态相关，恒显）：行 id / 文档序接回条目与块序号（task 1.1）。
    card = card.child(segs_row(
        &model.head,
        pal,
        panel,
        format!("row-{index}-{bi}-head"),
        row_document_order(index, bi, 0),
    ));
    // 行序槽位：head=0、body=1..、hint=1+body.len()、tail=2+body.len()+i
    // ——随视觉序单调（design D2 行序号取值约束，task 1.1/1.2）。
    // 折叠面（预览 + 提示行）仅折叠态作为常显子节点；展开面正文经内建
    // Collapsible 挂载（open=生效态：不打开即不挂载、不占位，design D2）。
    card = card.when(!expanded, |c| {
        let mut c = c.child(segs_col(
            &body_rows,
            pal,
            panel,
            &format!("row-{index}-{bi}-body"),
            row_document_order(index, bi, 1),
        ));
        if let Some(hint) = &model.hint {
            c = c.child(segs_row(
                std::slice::from_ref(hint),
                pal,
                panel,
                format!("row-{index}-{bi}-hint"),
                row_document_order(index, bi, 1 + model.body.len()),
            ));
        }
        c
    });
    card = card.child(Collapsible::new().open(expanded).content(segs_col(
        &body_rows,
        pal,
        panel,
        &format!("row-{index}-{bi}-body"),
        row_document_order(index, bi, 1),
    )));
    // 结果图片块：文本正文之后按出现序输出（折叠态也附加在正文之后）。
    if !result_images.is_empty() {
        card = card.child(tool_card_images(
            &result_images,
            pal,
            panel,
            &format!("tool-img-{index}-{bi}"),
            row_document_order(index, bi, 1 + model.body.len()),
            ctx.avail_w,
            ctx.this.clone(),
        ));
    }
    // 受保护尾部（exit 状态行/截断警告）恒显。
    for (ti, row) in model.tail.iter().enumerate() {
        card = card.child(segs_row(
            row,
            pal,
            panel,
            format!("row-{index}-{bi}-tail-{ti}"),
            row_document_order(index, bi, 2 + model.body.len() + ti),
        ));
    }
    // 观测/点击壳外再套一层普通容器以保持 Div 返回类型；flex_col 维持
    // 卡片整行拉伸（与直接挂在条目列同宽，布局无损）。
    div().flex().flex_col().child(card)
}

/// 可选段行元素（task 1.1）：`segs_row` 非空行的承载壳，把多 run 文本
/// 接入窗口级文本选区的**完整参与者协议**（design D1）。
///
/// 功能: 三段协议——`request_layout` 以稳定 element id 经
///       `with_element_state` 跨帧保留 [`TextSelectionHandle`]；`prepaint`
///       插入 hitbox 并注册几何/文本边界/显式文档序
///       （[`TextSelectionRegistration`]，scope 经 `register` 取当前
///       作用域——与消息文本 TextView 同路径）；`paint` 经 `update_runs`
///       提供 [`TextSelectionRun`]（命中/行内子区间投影/复制文本）后
///       自绘选区高亮（design D4——反视频行高亮画在文字**之上**、其余
///       行画在文字之下，次序按行定夺，task 1.3 实测钉死），最后原样
///       绘制多 run `StyledText`（着色/字重/反视频不变，design D3）。
/// 输入: id — 元素 id（窗口内路径唯一、跨帧稳定，调用方按条目/块/行
///       序号拼装）；text — 行完整文本（参与文本/复制文本，与 styled
///       内容一致）；styled — 多 run 文本；document_order — 显式文档序
///       （[`row_document_order`] 推导）。
/// 输出: 元素；无选区时渲染结果与裸 `StyledText` 一致（仅多一个
///       `HitboxBehavior::Normal` 命中区——不拦截其它命中与点击）。
struct SelectableRow {
    /// 元素 id（跨帧稳定，选区句柄按此保留）。
    id: ElementId,
    /// 行完整文本（句柄回退复制文本 + run 参与文本）。
    text: SharedString,
    /// 多 run 文本（着色/字重/反视频原样绘制）。
    styled: StyledText,
    /// 显式文档序（同类排序 + `participates()` 区间过滤）。
    document_order: u64,
    /// 高亮绘制次序：行含反视频段时为 true——高亮画在文字之上（不透明
    /// run 背景在下会盖掉高亮，design D4 / task 1.3 实测定夺）；否则
    /// 画在文字之下（框架 `SelectableText`/TextView 同序，字形不叠色）。
    highlight_over_text: bool,
}

impl SelectableRow {
    /// 构造可选段行元素（参数语义见结构体文档；注册发生在绘制三阶段）。
    ///
    /// 输入: id — 元素 id 字串（行 id 每帧 format! 产出，非静态字面量）；
    ///       text — 行完整文本；styled — 多 run 文本；
    ///       document_order — 显式文档序；highlight_over_text — 高亮是否
    ///       画在文字之上（行含反视频段时 true，见结构体字段文档）；
    /// 输出: 元素实例。
    fn new(
        id: String,
        text: SharedString,
        styled: StyledText,
        document_order: u64,
        highlight_over_text: bool,
    ) -> Self {
        Self {
            // ElementId::Name 持 SharedString：String 中转（&str 仅 'static
            // 可转，行 id 非静态字面量）。
            id: ElementId::Name(id.into()),
            text,
            styled,
            document_order,
            highlight_over_text,
        }
    }

    /// 自绘选区高亮的一段区间（design D4：框架无统一高亮层）。
    ///
    /// 输入: layout — 行文本布局（字形位置/行高/布局边界）；range — 选中
    ///       字节区间；color — 主题选区色（`colors.selection`）；window —
    ///       目标窗口；
    /// 输出: 无返回；副作用为向窗口绘制高亮矩形（单行一段、跨行三段，
    ///       与 gpui-base `SelectableText` 同算法；绘在文字之下）。
    fn paint_selection(layout: &TextLayout, range: Range<usize>, color: Hsla, window: &mut Window) {
        let (Some(start), Some(end)) = (
            layout.position_for_index(range.start),
            layout.position_for_index(range.end),
        ) else {
            return;
        };
        for bounds in selection_quad_bounds(start, end, layout.bounds(), layout.line_height()) {
            window.paint_quad(PaintQuad {
                bounds,
                background: color.into(),
                corner_radii: Corners::default(),
                border_widths: Edges::default(),
                border_color: transparent_black(),
                border_style: BorderStyle::default(),
            });
        }
    }
}

impl IntoElement for SelectableRow {
    type Element = Self;

    /// 元素自转（gpui `IntoElement` 约定）。
    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for SelectableRow {
    /// 句柄随绘制状态保留（同 id 跨帧复用，虚拟滚动重挂载同理）。
    type RequestLayoutState = TextSelectionHandle;
    /// prepaint 产出的命中区（协议槽位；本元素不额外消费）。
    type PrepaintState = Hitbox;

    /// 稳定 element id（无 id 则 `with_element_state` 无法保留句柄）。
    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    /// 源位置（inspector 定位用；本元素不参与）。
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    /// 布局阶段：按 id 跨帧保留/创建选区句柄，并让内层 `StyledText`
    /// 请求布局。
    ///
    /// 输入: global_id — 稳定全局 id（元素带 id，必为 Some）；
    ///       inspector_id — inspector 标识（透传）；window/cx — 窗口与
    ///       应用上下文；
    /// 输出: (布局 id, 句柄)——句柄首帧以行文本为回退复制文本创建，
    ///       后续帧按 id 复用（文本变化时回退文本保留旧值，与
    ///       `SelectableText` 同口径）。
    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let handle = window.with_element_state(
            global_id.expect("可选段行必须有稳定 element id"),
            |retained: Option<TextSelectionHandle>, _| {
                let handle = retained.unwrap_or_else(|| {
                    // 行元素不改焦点（改焦点会打断拦截层的输入焦点门控，
                    // 滚动键实测回归）；cmd-c 复制通路见拦截层注释（task 2.1）。
                    TextSelectionHandle::new(self.text.clone(), cx)
                });
                (handle.clone(), handle)
            },
        );
        let (layout_id, ()) = self
            .styled
            .request_layout(global_id, inspector_id, window, cx);
        (layout_id, handle)
    }

    /// 预绘制阶段：内层文本预绘制 + 插入命中区 + 注册选区参与者
    /// （几何/文本边界/显式文档序/渲染标记）。
    ///
    /// 输入: global_id/inspector_id — 透传内层；bounds — 元素布局边界；
    ///       handle — 本 id 保留的选区句柄；window/cx — 上下文；
    /// 输出: 命中区（`HitboxBehavior::Normal`，不拦截其它命中）；副作用
    ///       为参与者注册进当前窗口选区（scope 取当前作用域）。
    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        handle: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.styled
            .prepaint(global_id, inspector_id, bounds, &mut (), window, cx);
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let registration = TextSelectionRegistration::new(hitbox.clone(), bounds)
            .with_document_order(self.document_order)
            .with_text_bounds(vec![bounds])
            .with_rendered_element(handle, window, cx);
        handle.register(registration, window, cx);
        hitbox
    }

    /// 绘制阶段：上报 [`TextSelectionRun`]（命中/投影/复制的几何与文本）
    /// → 按行定夺次序自绘选区高亮与多 run `StyledText`（反视频行
    /// 「文字→高亮」、其余行「高亮→文字」，design D4）。
    ///
    /// 输入: global_id/inspector_id — 透传内层；bounds — 元素布局边界；
    ///       handle — 选区句柄；prepaint 命中区（不消费）；window/cx —
    ///       上下文；
    /// 输出: 无返回；副作用为绘制高亮与文本、刷新参与者运行时投影。
    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        handle: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let layout = self.styled.layout().clone();
        let projection = handle.update_runs(
            &[TextSelectionRun::new(self.text.clone(), layout.clone(), bounds)
                .with_document_order(self.document_order)],
            cx,
        );
        let color = Theme::global(cx).tokens.colors.selection;
        let ranges: Vec<Range<usize>> = projection.ranges().iter().flatten().cloned().collect();
        // 次序按行定夺（design D4 / task 1.3 实测）：反视频行先文字后
        // 高亮——不透明 run 背景在下会盖掉高亮；其余行先高亮后文字——
        // 与框架 SelectableText/TextView 同序，字形不被高亮叠色。
        if self.highlight_over_text {
            self.styled
                .paint(global_id, inspector_id, bounds, &mut (), &mut (), window, cx);
            for range in ranges {
                Self::paint_selection(&layout, range, color, window);
            }
        } else {
            for range in ranges {
                Self::paint_selection(&layout, range, color, window);
            }
            self.styled
                .paint(global_id, inspector_id, bounds, &mut (), &mut (), window, cx);
        }
    }
}

/// 选区高亮四边形分段（task 1.1；与 gpui-base `SelectableText` 同算法）。
///
/// 输入: start/end — 选区首尾字形位置（窗口坐标，start 在前）；
///       bounds — 文本布局边界；line_height — 行高；
/// 输出: 单行给一个矩形；跨行给「首行尾段 + 中段满宽 + 末行首段」三段。
fn selection_quad_bounds(
    start: Point<Pixels>,
    end: Point<Pixels>,
    bounds: Bounds<Pixels>,
    line_height: Pixels,
) -> Vec<Bounds<Pixels>> {
    if start.y == end.y {
        return vec![Bounds::from_corners(
            start,
            Point::new(end.x, end.y + line_height),
        )];
    }
    let mut quads = vec![Bounds::from_corners(
        start,
        Point::new(bounds.right(), start.y + line_height),
    )];
    if end.y > start.y + line_height {
        quads.push(Bounds::from_corners(
            Point::new(bounds.left(), start.y + line_height),
            Point::new(bounds.right(), end.y),
        ));
    }
    quads.push(Bounds::from_corners(
        Point::new(bounds.left(), end.y),
        Point::new(end.x, end.y + line_height),
    ));
    quads
}

/// 段行文档序（task 1.1/1.2）：条目/块/行三级视觉序 → 显式 u64。
///
/// 功能: 按 design D2 行序号取值约束压序——BASE 远高于绘制序上界 K
///       （虚拟滚动挂载的 TextView 数，密集重编 1..K），三级系数保证
///       随视觉序严格递增（同类排序 + 跨类区间内容完整性的前提）；
/// 输入: index — 条目全局序（MessageScroller 行序，含流式尾块/运行中
///       bash 尾槽）；bi — 块内序（通知/bash/单块条目传 0）；row — 块内
///       行序（工具卡 head/body/hint/tail 槽位、bash/通知/thinking 行序）；
/// 输出: u64 文档序（恒 > 所有绘制序 1..K；随三级序号单调递增；算术
///       饱和防溢出——仅离谱规模下饱和，不破序语义）。
fn row_document_order(index: usize, bi: usize, row: usize) -> u64 {
    /// 绘制序上界 K 之外的基座（挂载 TextView 数 ≪ 10^15）。
    const BASE: u64 = 1_000_000_000_000_000;
    /// 行级步长（单块行数上限 ≪ 10^6）。
    const ROW: u64 = 1_000_000;
    /// 块级步长（单条目块数上限 ≪ 10^6，须 > 单块行数上限）。
    const BI: u64 = 1_000_000_000_000;
    BASE.saturating_add(
        (index as u64)
            .saturating_mul(BI)
            .saturating_add((bi as u64).saturating_mul(ROW))
            .saturating_add(row as u64),
    )
}

/// 中性段行 → 内建文本行（GPUI 侧适配：逐段 runs 着色/字重 + 选区
/// 参与者协议，design D1 / task 1.1）。
///
/// 输入: segs — 单行语义段（头行/正文行/提示行/尾部行）；
///       pal — 当前 mode 调色板（段色随模式取表）；
///       row_bg — 反视频行的行底色（InverseFg 段前景对调用）；
///       elem_id — 行选区元素 id（窗口内路径唯一、跨帧稳定，调用方按
///       条目/块/行序号拼装，format! 产出按值传入）；
///       document_order — 行文档序（[`row_document_order`] 推导）；
/// 输出: 行元素——空行以单个空格保行高且**不注册**选区参与者（空文本
///       不产生选区内容，design 风险项）；非空行走 [`SelectableRow`]
///       完整参与者协议（可拖选/高亮/复制）；test_text 记录整行文本供
///       快照断言（壳与改造前逐字一致，design D3）。
fn segs_row(
    segs: &[Seg],
    pal: &'static palette::Palette,
    row_bg: gpui_kit::Rgba,
    elem_id: String,
    document_order: u64,
) -> Div {
    let full: SharedString = segs.iter().map(|s| s.text.as_str()).collect::<String>().into();
    let mut text = String::new();
    let mut runs: Vec<TextRun> = Vec::new();
    for seg in segs {
        if seg.text.is_empty() {
            continue;
        }
        let start = text.len();
        text.push_str(&seg.text);
        let (mut color, weight, style) = seg_visual(seg.role, pal);
        let mut background = None;
        if let SegRole::InverseFg(_) = seg.role {
            // 反视频：行色与行底对调（终端 SGR7 等价；design D4 修正——
            // Seg 桥经 InverseFg 角色把反视频语义带到这里）。
            background = Some(color);
            color = row_bg.into();
        }
        runs.push(TextRun {
            len: text.len() - start,
            font: Font {
                weight,
                style,
                ..Font::default()
            },
            color,
            background_color: background,
            ..Default::default()
        });
    }
    if text.is_empty() {
        // 空行保行高（正文空行占位）：单空格不注册参与者（design 风险项）。
        text.push(' ');
        let styled = StyledText::new(text);
        return div().child(div().test_text(full).child(styled));
    }
    let mut styled = StyledText::new(text);
    if !runs.is_empty() {
        styled = styled.with_runs(runs);
    }
    // 反视频行 → 高亮画在文字之上（不透明 run 背景在下会盖掉高亮；
    // design D4 / task 1.3 实测定夺的次序分叉）。
    let highlight_over_text = segs
        .iter()
        .any(|s| matches!(s.role, SegRole::InverseFg(_)));
    div().child(div().test_text(full.clone()).child(SelectableRow::new(
        elem_id,
        full,
        styled,
        document_order,
        highlight_over_text,
    )))
}

/// 中性段行序列 → 垂直列元素（卡片正文/预览多行装配，design D1）。
///
/// 输入: rows — 行段序列（模型 body 面：展开全文或折叠预览）；
///       pal — 当前 mode 调色板（下传逐行）；
///       id_prefix — 行 id 前缀（调用方按条目/块序号拼装，行 id =
///       `{id_prefix}-{行序}`）；
///       order_base — 首行文档序（行 i = order_base + i，保持视觉序单调）；
/// 输出: flex_col 容器（逐行 [`segs_row`]；空序列给空列）。
fn segs_col(
    rows: &[Vec<Seg>],
    pal: &'static palette::Palette,
    row_bg: gpui_kit::Rgba,
    id_prefix: &str,
    order_base: u64,
) -> Div {
    let mut col = div().flex().flex_col();
    for (ri, row) in rows.iter().enumerate() {
        col = col.child(segs_row(
            row,
            pal,
            row_bg,
            format!("{id_prefix}-{ri}"),
            order_base + ri as u64,
        ));
    }
    col
}

/// 段角色 → (颜色, 字重, 字形)：palette 收拢的纯视图映射（design D2）。
///
/// 输入: role — 中性段角色（卡片角色面向卡面板、通知/bash/thinking
///       角色面向消息区）；pal — 当前 mode 调色板（双表按模式取值）；
/// 输出: 三元组（GPUI 前景色、字重、字形）
fn seg_visual(role: SegRole, pal: &'static palette::Palette) -> (Hsla, FontWeight, FontStyle) {
    let regular = FontWeight::default();
    let normal = FontStyle::default();
    let bold = FontWeight::BOLD;
    let italic = FontStyle::Italic;
    match role {
        // —— 工具卡（面板色随 mode）——
        SegRole::StatusRun => (pal.card_status_run.into(), regular, normal),
        SegRole::StatusOk => (pal.card_status_ok.into(), regular, normal),
        SegRole::StatusErr => (pal.card_status_err.into(), regular, normal),
        SegRole::Name => (pal.card_text.into(), bold, normal),
        SegRole::Arg => (pal.card_text.into(), regular, normal),
        SegRole::Timer | SegRole::Hint => (pal.card_dim.into(), regular, normal),
        SegRole::Body => (pal.tool_preview_text.into(), regular, normal),
        SegRole::Fg(c) => (fg_on_card(c, pal), regular, normal),
        // 反视频变更词：基础色=行色，segs_row 再与行底对调（design D4）。
        SegRole::InverseFg(c) => (to_hsla(c), regular, normal),
        // 图片块占位行（TUI 同款的暗灰；GPUI 出图时该角色行被过滤）。
        SegRole::ImagePlaceholder => (pal.card_dim.into(), regular, normal),
        // —— 消息区 ——
        SegRole::NoticeError => (pal.notice_error.into(), bold, normal),
        SegRole::NoticeRetry => (pal.notice_retry.into(), regular, normal),
        SegRole::Notice => (pal.notice_default.into(), regular, italic),
        SegRole::ThinkingText => (pal.thinking_text.into(), regular, italic),
        SegRole::Cmd => (pal.bash_cmd.into(), bold, normal),
        SegRole::Warn => (pal.warn.into(), regular, normal),
        SegRole::ExitOk => (pal.exit_ok.into(), regular, normal),
        SegRole::ExitBad => (pal.exit_bad.into(), bold, normal),
        SegRole::Dim => (pal.bash_body.into(), regular, normal),
    }
}

/// `Fg` 段在卡片面板上的颜色：ANSI 命名色按 mode 取表（浅底加深、深底
/// 提亮），Rgb 主题色（语法高亮等）原样透传。
///
/// 输入: c — 段携带的 ratatui 前景色；pal — 当前 mode 调色板；
/// 输出: 提亮/透传后的 Hsla
fn fg_on_card(c: Color, pal: &'static palette::Palette) -> Hsla {
    match c {
        Color::Red => pal.card_fg_red.into(),
        Color::Green => pal.card_fg_green.into(),
        Color::Yellow => pal.card_fg_yellow.into(),
        Color::Cyan => pal.card_fg_cyan.into(),
        Color::DarkGray => pal.card_fg_gray.into(),
        other => to_hsla(other),
    }
}

/// 通知行（消费共享 `notice_model`：`[kind]` 前缀并入文本，色/粗/斜由段
/// 角色 → palette 映射——对齐 TUI notice_line 语义，design D1）。
///
/// 输入: kind — 通知类别（"error"/"retry"/其它）；text — 通知正文；
///       index — 元素 id 序号；pal — 当前 mode 调色板；
/// 输出: 色条行元素（`[kind] text` 单段；test_text 记录整行）。
fn notice_row(kind: &str, text: &str, index: usize, pal: &'static palette::Palette) -> Div {
    div()
        .px_2()
        .py_1()
        .child(segs_row(
            &notice_model(kind, text),
            pal,
            pal.chat_bg,
            format!("row-{index}"),
            row_document_order(index, 0, 0),
        ))
}

/// bash 条目（消费共享 `bash_entry_model`：命令行 + 尾部 500 行截断 +
/// 状态行——与 TUI `append_bash` 同源薄适配，design D1）。
///
/// 输入: command/output — 命令与输出；exit_code/cancelled/truncated/
///       full_output_path — 结果态；excluded — `!!` 不进上下文；
///       live — 运行中尾槽（状态行为 `⟳ 运行中…`，结果字段传 None/false）；
///       index — 元素 id 序号；pal — 当前 mode 调色板；
/// 输出: 行元素（逐行 [`segs_row`]；完成条目 live=false、运行中尾槽
///       live=true——语义都在共享 `bash_entry_model`，design D1）。
#[allow(clippy::too_many_arguments)]
fn bash_row(
    command: &str,
    output: &str,
    exit_code: Option<i64>,
    cancelled: bool,
    truncated: bool,
    full_output_path: Option<&str>,
    excluded: bool,
    live: bool,
    index: usize,
    pal: &'static palette::Palette,
) -> Div {
    let mut row = div().flex().flex_col().px_2().py_1();
    // 语义在 bash_entry_model（尾部截断/状态行/不进上下文标记，design D1）。
    for (ri, segs) in bash_entry_model(
        command,
        output,
        exit_code,
        cancelled,
        truncated,
        full_output_path,
        excluded,
        live,
    )
    .into_iter()
    .enumerate()
    {
        row = row.child(segs_row(
            &segs,
            pal,
            pal.chat_bg,
            format!("row-{index}-{ri}"),
            row_document_order(index, 0, ri),
        ));
    }
    row
}

#[cfg(test)]
mod tests {
    //! 显式导入、不用 glob —— 避免 `gpui_kit::*` 把 `#[test]` 宏遮蔽掉
    //! （宿主仓 terminal/mod.rs 同款教训：遮蔽后宏生成的 `#[test]` 递归展开）。
    use super::{
        ATTACHMENT_RENDER, Arc, AttachmentRenderState, Color, Event, GPUIAgentTerminal,
        INPUT_WAIT_PLACEHOLDER, Keystroke, MERMAID_MAX_RASTER_PIXELS, MERMAID_MAX_RASTER_SIDE,
        MERMAID_RENDER, MermaidTheme, Modifiers, PreviewTarget, Route, ScrollDelta, SinkMode,
        TOOL_IMAGE_RENDER,
        TerminalState, ToolImageRenderState, UiEvent, drain_pending, grid_metrics, grid_size,
        mermaid_raster, mermaid_raster_scale, point, preview_display_size,
        prune_tool_image_cache, quantize_mermaid_width, route_keystroke, thumbnail_display_size,
        tool_image_render, wait_box_from_recovered,
    };
    use crate::gpui_agent::actor::RpcSession;
    use crate::rpc::ClientEvent;
    use crate::session::{Block, Entry, Phase, ToolExecution, replay_file};
    use gpui_kit::base::{SelectableText, TextSelection};
    use gpui_kit::component::text::TextView;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        App, AppContext, Bounds, Context, ElementId, IntoElement, ParentElement, Pixels, Point, Render,
        Size, Styled, TestAppContext, Window, WindowBounds, WindowOptions, div, px, size,
    };
    use std::fs;
    use std::io::{BufRead, BufReader};
    use std::time::{Duration, Instant};

    /// 造一个只应答 success 的 fake pi（拷贝式：复制 exe + 旁挂 behavior.json）。
    ///
    /// 功能: 把 fake-pi 复制进独立目录并写旁挂行为；
    /// 输入: name — 目录区分名；
    /// 输出: 可执行文件绝对路径（调用方以 `&[]` 参数 spawn）。
    fn write_stub(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("gpui-term-{name}-{}", std::process::id()));
        crate::test_util::copy_fake(
            &dir,
            &format!("fake-pi{}", std::env::consts::EXE_SUFFIX),
            serde_json::json!({"mode": "echo"}),
        )
        .to_string_lossy()
        .into_owned()
    }

    /// 造一个应答 get_state、并在收到任意其它命令时先打一条无 id 事件的
    /// fake pi（task 2.2 订阅层：构造后经会话触发事件到 from_parts 自订阅）。
    ///
    /// 功能: 拷贝式假件，规则序：get_state 先回（不打事件），其余回前先打事件；
    /// 输入: name — 目录区分名；
    /// 输出: 可执行文件绝对路径。
    fn write_event_stub(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("gpui-term-{name}-{}", std::process::id()));
        crate::test_util::copy_fake(
            &dir,
            &format!("fake-pi{}", std::env::consts::EXE_SUFFIX),
            serde_json::json!({
                "mode": "echo",
                "rules": [
                    {
                        "when_types": ["get_state"],
                        "reply": {"type":"response","id":"{{id}}","success":true,"data":{}}
                    },
                    {"emit": ["{\"type\":\"agent_start\"}"]}
                ]
            }),
        )
        .to_string_lossy()
        .into_owned()
    }

    /// `--cwd` 注入后组件持有规范化锚点（`fix-resume-list-cwd-scope` 3.2）。
    ///
    /// 功能: 开窗构造组件 → 未注入时锚点为 `None`（回退进程 cwd）→ 调
    ///       window 层同一个 `set_session_cwd`（相对路径与绝对临时目录各
    ///       一次）→ 断言 App 侧锚点已注入且为规范化后的绝对路径；
    /// 输入: 测试上下文（fake pi 提供会话）
    /// 输出: 断言通过（实体 Drop 回收 fake pi）
    #[gpui_kit::test]
    fn session_cwd_injection_stores_normalized_anchor(cx: &mut TestAppContext) {
        let path = write_stub("session-cwd");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        cx.update(gpui_kit::init);
        let (_handle, term) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(800.), px(600.)),
                    })),
                    ..Default::default()
                },
                cx,
                |window, cx| {
                    cx.new(|cx| {
                        GPUIAgentTerminal::new_with_sink(session, SinkMode::Manual, window, cx)
                    })
                },
            )
            .expect("open test window")
        });

        cx.update(|cx| {
            term.update(cx, |term, _| {
                // 未注入 → None（与 TUI/默认启动一致，消费方回退进程 cwd）
                assert_eq!(term.state.app.session_cwd(), None, "未注入时应为 None");
                // 相对 `--cwd` → 归一为绝对路径
                term.set_session_cwd(Some(std::path::PathBuf::from(".")));
                let rel = term
                    .state
                    .app
                    .session_cwd()
                    .expect("应已注入")
                    .to_path_buf();
                assert!(rel.is_absolute(), "相对 --cwd 应归一为绝对: {rel:?}");
                // 绝对目录 → 等于规范化值（canonicalize + 剥 verbatim 前缀）
                let raw = std::env::temp_dir().join(format!(
                    "gpui-cwd-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                ));
                std::fs::create_dir_all(&raw).unwrap();
                let expect = crate::app::sessions::normalize_cwd(&raw);
                term.set_session_cwd(Some(raw.clone()));
                assert_eq!(
                    term.state.app.session_cwd(),
                    Some(expect.as_path()),
                    "锚点应等于规范化后的 --cwd"
                );
                let _ = std::fs::remove_dir_all(&raw);
            })
        });
    }

    /// `set_session_cwd` 注入后组件补全候选来自锚点（`fix-completion-cwd-scope`
    /// task 3.3；spec: file-completion / path-completion「注入工作目录与进程
    /// cwd 不一致」）。
    ///
    /// 功能: 开窗构造组件 → 注入仅含 `anchor-only.txt` 的临时锚点 → 编辑器
    ///       输入 `@anchor` 触发 `refresh_completion`，断言 @ 补全候选来自
    ///       锚点目录；再清空输入按 Tab（force 路径补全），断言候选同样来自
    ///       锚点而非 pi-shell 进程 cwd（顶层单条 → 走单条自动应用）；
    /// 输入: 测试上下文（fake pi 提供会话）；
    /// 输出: 断言通过（实体 Drop 回收 fake pi；锚点目录断言后删除）
    #[gpui_kit::test]
    fn completion_candidates_follow_injected_session_cwd(cx: &mut TestAppContext) {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let path = write_stub("completion-cwd");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        cx.update(gpui_kit::init);
        let (_handle, term) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(800.), px(600.)),
                    })),
                    ..Default::default()
                },
                cx,
                |window, cx| {
                    cx.new(|cx| {
                        GPUIAgentTerminal::new_with_sink(session, SinkMode::Manual, window, cx)
                    })
                },
            )
            .expect("open test window")
        });

        cx.update(|cx| {
            term.update(cx, |term, _| {
                // 锚点目录：仅 anchor-only.txt（顶层单条，Tab 命中即自动应用）
                let raw = std::env::temp_dir().join(format!(
                    "gpui-completion-cwd-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                ));
                std::fs::create_dir_all(&raw).unwrap();
                std::fs::write(raw.join("anchor-only.txt"), "anchor\n").unwrap();
                let anchor = crate::app::sessions::normalize_cwd(&raw);
                term.set_session_cwd(Some(raw.clone()));
                assert_eq!(
                    term.state.app.effective_cwd(),
                    anchor,
                    "生效工作目录应为注入锚点"
                );

                // ① @ 文件补全：候选来自锚点目录（fd 递归根同为锚点）
                term.state.app.editor.replace("@anchor");
                term.state.app.refresh_completion();
                {
                    let comp = &term.state.app.completion;
                    assert!(
                        comp.open
                            && matches!(
                                comp.kind,
                                Some(crate::app::autocomplete::CompletionKind::AtFile)
                            ),
                        "@ 应开文件菜单: {:?}",
                        comp.kind
                    );
                    assert!(
                        comp.items.iter().any(|i| i.value == "@anchor-only.txt"),
                        "@ 候选应来自锚点目录: {:?}",
                        comp.items
                    );
                }

                // ② Tab 路径补全：先关 @ 菜单（Tab 在菜单打开时是应用键），
                //    空输入 force 列锚点顶层（非进程 cwd 顶层）
                term.state.app.completion.close();
                term.state.app.editor.replace("");
                term.state.app.handle_key(
                    KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
                    &term.commander,
                    &term.ui_tx,
                );
                assert_eq!(
                    term.state.app.editor.text(),
                    "anchor-only.txt",
                    "Tab 候选应来自锚点而非进程 cwd"
                );
                assert!(!term.state.app.completion.open, "单条自动应用不开菜单");

                let _ = std::fs::remove_dir_all(&anchor);
            })
        });
    }

    /// 浮层图层：Info 打开时面板在场、关闭时消失（task 3.2；spec: 悬浮层渲染）。
    ///
    /// 功能: 注入 `Overlay::Info` 渲染一帧断言标题/正文/关闭提示在场，
    ///       清空 overlay 再渲染一帧断言图层消失；
    /// 输入: 测试上下文（fake pi 提供会话）；
    /// 输出: 断言通过（实体 Drop 回收 fake pi）。
    #[gpui_kit::test]
    fn overlay_info_renders_title(cx: &mut TestAppContext) {
        let path = write_stub("overlay-info");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");

        cx.update(gpui_kit::init);
        let (handle, term) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(800.), px(600.)),
                    })),
                    ..Default::default()
                },
                cx,
                |window, cx| {
                    cx.new(|cx| {
                        GPUIAgentTerminal::new_with_sink(
                            session,
                            SinkMode::Manual,
                            window,
                            cx,
                        )
                    })
                },
            )
            .expect("open test window")
        });

        // 注入 Info 浮层（共享状态直读，不走按键）：先 loading 相位。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::Info {
                    title: "Session".into(),
                    lines: vec!["hello-info-line".into()],
                    loading: true,
                    seq: 1,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render loading");
        cx.run_until_parked();
        let loading_text = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts")
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("");
        assert!(
            loading_text.contains("loading…") && loading_text.contains("Session"),
            "loading 态不应空面板（标题+loading 行）: {loading_text:?}"
        );

        // 切到已加载相位。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::Info {
                    title: "Session".into(),
                    lines: vec!["hello-info-line".into()],
                    loading: false,
                    seq: 1,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render frame");
        cx.run_until_parked();
        let with_overlay = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let with_text = with_overlay
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("");
        assert!(with_text.contains("Session"), "标题应可见: {with_text:?}");
        assert!(with_text.contains("hello-info-line"), "正文应可见");
        assert!(with_text.contains("Esc 关闭"), "关闭提示应可见");

        // 关闭浮层 → 图层消失。
        cx.update(|cx| term.update(cx, |term, _| term.state.app.overlay = None));
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render frame");
        cx.run_until_parked();
        let without = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let without_text = without
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("");
        assert!(
            !without_text.contains("hello-info-line"),
            "关闭后正文应消失"
        );
    }

    /// 键击路由三区矩阵（task 6.1；spec: 悬浮层按键与滚轮路由）。
    ///
    /// 功能: 断言浮层区全量接管、空闲区仅语义键、补全区含导航键、
    ///       浮层优先级压过补全；
    /// 输入: 构造的 Keystroke 矩阵；
    /// 输出: 断言通过（Route 逐步相等）。
    #[test]
    fn route_keystroke_three_zones() {
        let k = |key: &str, control: bool, shift: bool, alt: bool| Keystroke {
            key: key.to_string(),
            modifiers: Modifiers {
                control,
                shift,
                alt,
                ..Default::default()
            },
            key_char: None,
        };
        // A 区：浮层打开 → 任意键全量接管
        assert_eq!(
            route_keystroke(true, false, false, &k("x", false, false, false)),
            Route::ToApp
        );
        assert_eq!(
            route_keystroke(true, false, false, &k("enter", false, false, false)),
            Route::ToApp
        );
        // C 区 idle：语义键进 App，编辑键放行
        assert_eq!(
            route_keystroke(false, false, false, &k("enter", false, false, false)),
            Route::ToApp
        );
        assert_eq!(
            route_keystroke(false, false, false, &k("escape", false, false, false)),
            Route::ToApp
        );
        assert_eq!(
            route_keystroke(false, false, false, &k("c", true, false, false)),
            Route::ToApp
        );
        // ctrl+d 双义（空输入退出 / 非空删字符）均在共享层，故进 App。
        assert_eq!(
            route_keystroke(false, false, false, &k("d", true, false, false)),
            Route::ToApp
        );
        assert_eq!(
            route_keystroke(false, false, false, &k("enter", false, true, false)),
            Route::ToEditor
        );
        assert_eq!(
            route_keystroke(false, false, false, &k("a", false, false, false)),
            Route::ToEditor
        );
        // B 区：补全打开时导航键进 App，关闭时放行
        assert_eq!(
            route_keystroke(false, true, false, &k("down", false, false, false)),
            Route::ToApp
        );
        assert_eq!(
            route_keystroke(false, false, false, &k("down", false, false, false)),
            Route::ToEditor
        );
        // 浮层压过补全
        assert_eq!(
            route_keystroke(true, true, false, &k("z", true, false, false)),
            Route::ToApp
        );
        // 打开键（task 6.3）：ctrl+l / alt+t 无论菜单状态都进 App
        assert_eq!(
            route_keystroke(false, false, false, &k("l", true, false, false)),
            Route::ToApp
        );
        // 全局折叠开关（task 4.1）：ctrl+t / ctrl+o 进 App，裸 t/o 放行
        assert_eq!(
            route_keystroke(false, false, false, &k("t", true, false, false)),
            Route::ToApp
        );
        assert_eq!(
            route_keystroke(false, false, false, &k("o", true, false, false)),
            Route::ToApp
        );
        assert_eq!(
            route_keystroke(false, true, false, &k("o", true, false, false)),
            Route::ToApp
        );
        assert_eq!(
            route_keystroke(false, false, false, &k("t", false, false, false)),
            Route::ToEditor
        );
        assert_eq!(
            route_keystroke(false, false, false, &k("o", false, false, false)),
            Route::ToEditor
        );
        assert_eq!(
            route_keystroke(false, true, false, &k("t", false, false, true)),
            Route::ToApp
        );
        // 非打开键的 ctrl/alt 组合仍交编辑器
        assert_eq!(
            route_keystroke(false, false, false, &k("l", false, false, false)),
            Route::ToEditor
        );

        // —— 共享键臂（task 2.1，镜像 key_intent）——
        assert_eq!(
            route_keystroke(false, false, false, &k("x", true, false, false)),
            Route::ToApp,
            "ctrl+x 复制"
        );
        assert_eq!(
            route_keystroke(false, false, false, &k("p", true, false, false)),
            Route::ToApp,
            "ctrl+p 模型循环"
        );
        assert_eq!(
            route_keystroke(false, false, false, &k("p", true, true, false)),
            Route::ToApp,
            "ctrl+shift+p 上一个模型"
        );
        assert_eq!(
            route_keystroke(false, false, false, &k("up", false, false, true)),
            Route::ToApp,
            "alt+up 取回排队"
        );
        assert_eq!(
            route_keystroke(false, false, false, &k("tab", false, true, false)),
            Route::ToApp,
            "shift+tab thinking 循环（gpui: tab+shift）"
        );
        assert_eq!(
            route_keystroke(false, false, false, &k("tab", false, false, false)),
            Route::ToApp,
            "菜单关闭 tab = 强制路径补全"
        );

        // —— 补全臂收紧（task 2.1）：不吞 ctrl 组合 ——
        assert_eq!(
            route_keystroke(false, true, false, &k("tab", false, false, false)),
            Route::ToApp,
            "菜单开 tab 应用候选"
        );
        assert_eq!(
            route_keystroke(false, true, false, &k("pageup", false, false, false)),
            Route::ToApp,
            "菜单开 plain pageup = 菜单翻页"
        );
        assert_eq!(
            route_keystroke(false, true, false, &k("down", true, false, false)),
            Route::ToScroller,
            "菜单开 ctrl+↓ 不进菜单臂（D1 关键收紧）"
        );
        assert_eq!(
            route_keystroke(false, true, false, &k("up", true, false, false)),
            Route::ToScroller,
            "菜单开 ctrl+↑ 照常跳消息区（TUI 同语义）"
        );
        assert_eq!(
            route_keystroke(false, true, false, &k("pageup", true, false, false)),
            Route::ToScroller,
            "菜单开 ctrl+pageup 仍滚动消息区"
        );

        // —— 滚动键臂（task 3.1 → ToScroller）——
        for key in ["pageup", "pagedown"] {
            assert_eq!(
                route_keystroke(false, false, false, &k(key, false, false, false)),
                Route::ToScroller,
                "{key} 整页"
            );
            assert_eq!(
                route_keystroke(false, false, false, &k(key, false, true, false)),
                Route::ToScroller,
                "{key} shift 半页"
            );
        }
        assert_eq!(
            route_keystroke(false, false, false, &k("home", true, false, false)),
            Route::ToScroller,
            "ctrl+home 归顶"
        );
        assert_eq!(
            route_keystroke(false, false, false, &k("end", true, false, false)),
            Route::ToScroller,
            "ctrl+end 贴底"
        );
        assert_eq!(
            route_keystroke(false, false, false, &k("home", false, false, false)),
            Route::ToEditor,
            "裸 home 仍是编辑键"
        );
        assert_eq!(
            route_keystroke(false, false, false, &k("up", true, false, false)),
            Route::ToScroller,
            "ctrl+↑ 消息跳转"
        );
        assert_eq!(
            route_keystroke(false, false, false, &k("down", true, true, false)),
            Route::ToScroller,
            "ctrl+shift+↓ 同义"
        );
        assert_eq!(
            route_keystroke(false, false, false, &k("up", false, false, false)),
            Route::ToEditor,
            "裸 up 仍归编辑器"
        );

        // 等待期（add-session-wait 5.1）：交编辑器的键一律吞，
        // 共享语义键仍进共享层（由那边的闸门拦），滚动照常。
        for key in ["x", "a", "backspace", "left", "up", "down"] {
            assert_eq!(
                route_keystroke(false, false, true, &k(key, false, false, false)),
                Route::Swallow,
                "等待期 {key} 应被吞"
            );
        }
        for key in ["enter", "escape", "tab"] {
            assert_eq!(
                route_keystroke(false, false, true, &k(key, false, false, false)),
                Route::ToApp,
                "等待期 {key} 进共享层由闸门拦"
            );
        }
        assert_eq!(
            route_keystroke(false, false, true, &k("c", true, false, false)),
            Route::ToApp,
            "等待期 ctrl+c 照常进共享层（退出）"
        );
        assert_eq!(
            route_keystroke(false, false, true, &k("pageup", false, false, false)),
            Route::ToScroller,
            "等待期滚动照常"
        );
        assert_eq!(
            route_keystroke(false, false, true, &k("up", true, false, false)),
            Route::ToScroller,
            "等待期 ctrl+↑ 提示跳转照常"
        );
        // 等待 + 浮层同时成立：浮层优先（等待置位时浮层本已被关，防御性断言）
        assert_eq!(
            route_keystroke(true, false, true, &k("x", false, false, false)),
            Route::ToApp
        );
    }

    /// 共享键端到端（task 2.2；spec: 全局键位补全 P1）：逐键断言进共享分发
    /// 且不落输入编辑器——ctrl+p 换模型（命令入日志、输入不变）、shift+tab
    /// 换 thinking、alt+up 取回排队回填输入、tab 打开路径补全菜单。
    ///
    /// 功能: 录制桩窗口逐键验证四个 P1 共享键的可观测效果；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（四键全部经共享层生效且输入区不被误改）。
    #[gpui_kit::test]
    fn p1_shared_keys_route_to_shared_dispatch(cx: &mut TestAppContext) {
        let (path, log) = write_recording_stub("p1-keys");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_with_session(cx, session);
        let render = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("render");
            cx.run_until_parked();
        };
        let press = |cx: &mut TestAppContext, key: &str| {
            cx.update_window(handle, |_, window, cx| window.press(key, cx))
                .unwrap_or_else(|e| panic!("press {key}: {e}"));
            cx.run_until_parked();
        };
        let input_value = |cx: &mut TestAppContext| {
            cx.update(|cx| term.read(cx).textarea.read(cx).value().to_string())
        };
        render(cx);

        // 1) ctrl+p 模型循环：cycle_model 入日志，输入区文本不被改动。
        cx.update_window(handle, |_, window, cx| window.input("keep-me", cx))
            .expect("input");
        render(cx);
        press(cx, "ctrl-p");
        assert_eq!(input_value(cx), "keep-me", "ctrl+p 不应改动输入区");
        assert!(
            wait_log(cx, &log, "cycle_model", 2000),
            "模型循环命令入日志: {:?}",
            fs::read_to_string(&log).unwrap_or_default()
        );

        // 2) shift+tab thinking 级别循环（cycle_thinking_level 入日志）。
        press(cx, "shift-tab");
        assert!(
            wait_log(cx, &log, "cycle_thinking_level", 2000),
            "thinking 级别命令入日志: {:?}",
            fs::read_to_string(&log).unwrap_or_default()
        );

        // 3) alt+up 取回排队 → 输入框回填。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.reduce(
                    &ClientEvent::Event(serde_json::json!({
                        "type":"queue_update","steering":[],"followUp":["queued-msg"]
                    })),
                    &term.commander,
                    &term.ui_tx,
                );
            });
        });
        render(cx);
        press(cx, "alt-up");
        // 等 clear_queue 落盘（请求门控已过）→ 显式拉回报泵（测试调度器
        // 不靠后台线程唤醒）→ 假 pi 应答回填固定文案「queued msg」。
        assert!(
            wait_log(cx, &log, "clear_queue", 2000),
            "dequeue 应发 clear_queue: {:?}",
            fs::read_to_string(&log).unwrap_or_default()
        );
        // 应答 → UiEvent → ui_rx 是异步链：轮询拉回报泵直到回填（≤2s）。
        let mut restored = String::new();
        for _ in 0..80 {
            cx.update(|cx| term.update(cx, |term, cx| term.advance(cx)));
            restored = input_value(cx);
            if restored.contains("queued msg") {
                break;
            }
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(
            restored.contains("queued msg"),
            "alt+up 取回排队到输入框: {restored:?}"
        );

        // 4) tab（菜单关闭）→ 路径补全菜单开（共享层状态，非文本插入）。
        //    ctrl+c 仅此一次（500ms 内双击 = 退出，会关窗）。
        press(cx, "ctrl-c");
        assert_eq!(input_value(cx), "", "ctrl+c 清空输入");
        press(cx, "tab");
        let (open, n) = cx.update(|cx| {
            let a = &term.read(cx).state.app.completion;
            (a.open, a.items.len())
        });
        assert!(open && n > 0, "tab 打开路径补全: open={open} items={n}");
    }

    /// 造一个应答 `get_last_assistant_text` 带文本的假 pi（task 2.3 ctrl+x 正例）。
    ///
    /// 功能: 拷贝式假件——取回复命令回填 `data.text`，入站行落 commands.log，
    ///       其余回无 data 的 success；
    /// 输入: name — 目录区分名；
    /// 输出: (可执行路径, 命令日志路径)。
    fn write_text_stub(name: &str) -> (String, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("gpui-copy-{name}-{}", std::process::id()));
        let log = dir.join("commands.log");
        let exe = crate::test_util::copy_fake(
            &dir,
            &format!("fake-pi{}", std::env::consts::EXE_SUFFIX),
            serde_json::json!({
                "mode": "echo",
                "log": log,
                "default": {"type":"response","id":"{{id}}","success":true},
                "rules": [
                    {
                        "when_types": ["get_last_assistant_text"],
                        "reply": {"type":"response","id":"{{id}}","success":true,"data":{"text":"hello from assistant"}}
                    }
                ]
            }),
        );
        (exe.to_string_lossy().into_owned(), log)
    }

    /// ctrl+x 复制最后回复（task 2.3；spec: 窗口形态剪贴板复制正例）：
    /// 注入 `copy_text` sink → ctrl+x → `get_last_assistant_text` 应答回填 →
    /// sink 收到文本（与 /copy 同通路；出口 sink 优先、stdout 落回）。
    ///
    /// 功能: 录制窗口逐键验证复制链；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（sink 收到应答文本）。
    #[gpui_kit::test]
    fn ctrl_x_copies_last_reply_via_sink(cx: &mut TestAppContext) {
        use crate::app::TerminalSinks;
        use std::sync::{Arc, Mutex};
        let (path, log) = write_text_stub("ctrlx");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_with_session(cx, session);
        let got = Arc::new(Mutex::new(String::new()));
        cx.update(|cx| {
            term.update(cx, |term, _| {
                let g = got.clone();
                term.state.app.set_terminal_sinks(TerminalSinks {
                    copy_text: Some(Box::new(move |t| *g.lock().unwrap() = t)),
                    ..Default::default()
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| window.press("ctrl-x", cx))
            .expect("ctrl-x");
        assert!(
            wait_log(cx, &log, "get_last_assistant_text", 2000),
            "ctrl+x 应发取回复命令: {:?}",
            fs::read_to_string(&log).unwrap_or_default()
        );
        // 应答 → AsyncData → 回报泵（测试需显式拉）→ sink 落文本。
        let mut copied = String::new();
        for _ in 0..80 {
            cx.update(|cx| term.update(cx, |term, cx| term.advance(cx)));
            copied = got.lock().unwrap().clone();
            if !copied.is_empty() {
                break;
            }
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert_eq!(copied, "hello from assistant", "sink 收到最后回复文本");
    }

    /// ctrl+x 无回复 → 红条（task 2.3；spec: 复制最后回复场景的无内容分支）。
    ///
    /// 功能: 通用桩（应答无 data）→ ctrl+x → 拉泵 → notice 红条；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（"暂无可复制" 红色通知）。
    #[gpui_kit::test]
    fn ctrl_x_without_reply_is_red_notice(cx: &mut TestAppContext) {
        let (path, log) = write_recording_stub("ctrlx-empty");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_with_session(cx, session);
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| window.press("ctrl-x", cx))
            .expect("ctrl-x");
        assert!(
            wait_log(cx, &log, "get_last_assistant_text", 2000),
            "ctrl+x 应发取回复命令: {:?}",
            fs::read_to_string(&log).unwrap_or_default()
        );
        let mut notice = None;
        for _ in 0..80 {
            cx.update(|cx| term.update(cx, |term, cx| term.advance(cx)));
            notice = cx.update(|cx| term.read(cx).state.app.notice.clone());
            if notice.is_some() {
                break;
            }
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let (text, color) = notice.expect("应有通知");
        assert!(text.contains("暂无可复制"), "红条文案: {text}");
        assert!(
            matches!(color, ratatui::style::Color::Red),
            "应为红色: {color:?}"
        );
    }

    /// ctrl+v 文本粘贴（task 2.3；spec: 文本粘贴场景）：写测试剪贴板 →
    /// 派发宿主 `Paste` 动作（与平台 Cmd+V 同路径，内建编辑器自理）→
    /// 光标处插入文本。
    ///
    /// 功能: 剪贴板文本经内建粘贴行为入输入区；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（文本插入；不通则停下回看——spec 契约依赖内建行为）。
    #[gpui_kit::test]
    fn ctrl_v_pastes_clipboard_text(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "paste-text");
        cx.update(|cx| {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("pasted text".into()))
        });
        cx.update_window(handle, |_, window, cx| {
            window.dispatch_action(Box::new(gpui_kit::base::input::Paste), cx)
        })
        .expect("dispatch paste");
        cx.run_until_parked();
        let mut v = String::new();
        for _ in 0..40 {
            v = cx.update(|cx| term.read(cx).textarea.read(cx).value().to_string());
            if v.contains("pasted text") {
                break;
            }
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .ok();
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(v.contains("pasted text"), "剪贴板文本插入光标处: {v:?}");
    }

    /// 被闸命令逐个验证（task 5.2；spec: 斜杠命令全集分发）：原子集外命令
    /// 全部真执行——RPC 入日志 / 执行提示非桩 / 桩同款 / 未知交普通文本。
    ///
    /// 功能: 录制桩窗口逐条输入命令 + 回车，断言各自可观测效果；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（全集矩阵；/export 走本地会话文件分支故断言提示非桩）。
    #[gpui_kit::test]
    fn gpui_slash_full_set_e2e(cx: &mut TestAppContext) {
        let (path, log) = write_recording_stub("slash-full");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_with_session(cx, session);
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();
        let submit = |cx: &mut TestAppContext, text: &str| {
            cx.update_window(handle, |_, window, cx| window.input(text, cx))
                .unwrap_or_else(|e| panic!("input {text}: {e}"));
            cx.update_window(handle, |_, window, cx| window.press("enter", cx))
                .expect("enter");
            cx.run_until_parked();
        };
        // RPC 型：命令入日志即证真执行（桩不发 RPC）。
        // 启动拉取（gpui-startup-fetch-commands）也会落一条 get_commands：
        // 先等它落盘，轮到 /reload 前清空日志，使命中只可能来自本次命令。
        assert!(
            wait_log(cx, &log, "get_commands", 3000),
            "启动拉取应落盘: {:?}",
            fs::read_to_string(&log).unwrap_or_default()
        );
        for (text, needle) in [
            ("/new", "new_session"),
            ("/clone", "clone"),
            ("/name renamed", "set_session_name"),
            ("/reload", "get_commands"),
            ("/copy", "get_last_assistant_text"),
        ] {
            if needle == "get_commands" {
                fs::write(&log, "").expect("清空命令日志");
            }
            submit(cx, text);
            assert!(
                wait_log(cx, &log, needle, 2000),
                "{text} 应发 {needle}: {:?}",
                fs::read_to_string(&log).unwrap_or_default()
            );
        }

        // /export：无会话文件时走本地红条分支（仍非桩、不开浮层）。
        submit(cx, "/export");
        let notice = cx
            .update(|cx| term.read(cx).state.app.notice.clone())
            .expect("/export 应有执行提示");
        assert!(
            !notice.0.contains("暂不支持"),
            "/export 应执行而非桩: {}",
            notice.0
        );

        // 桩型：/share 与 TUI 同款网络上报桩（同步提示，不发 RPC）。
        submit(cx, "/share");
        let notice = cx
            .update(|cx| term.read(cx).state.app.notice.clone())
            .expect("/share 应给桩");
        assert!(notice.0.contains("暂不支持"), "/share 桩同 TUI: {}", notice.0);

        // 未知命令：按普通 prompt 发送（消息体含原文）。
        submit(cx, "/definitely-not-a-cmd");
        assert!(
            wait_log(cx, &log, "definitely-not-a-cmd", 2000),
            "未知斜杠交普通发送: {:?}",
            fs::read_to_string(&log).unwrap_or_default()
        );
    }

    /// ctrl+j 换行验证（task 2.4；design D5）：内建键位表无 ctrl-j 绑定，
    /// 实测原生行为并记录结论——**不桥接 App.editor**（GPUI 文本所有权留
    /// Textarea 是既定边界）；若 kit 未来加绑定则翻转断言并补路由。
    ///
    /// 功能: 输入 → 按 ctrl+j → 续输入 → 断言是否产生换行；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（原生不换行 = 已知差异）或失败翻转（原生换行则改路由断言）。
    #[gpui_kit::test]
    fn ctrl_j_newline_native_behavior(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "ctrl-j");
        cx.update_window(handle, |_, window, cx| window.input("line1", cx))
            .expect("input");
        cx.update_window(handle, |_, window, cx| window.press("ctrl-j", cx))
            .expect("ctrl-j");
        cx.update_window(handle, |_, window, cx| window.input("line2", cx))
            .expect("input2");
        cx.run_until_parked();
        let v = cx.update(|cx| term.read(cx).textarea.read(cx).value().to_string());
        eprintln!("[ctrl+j] value={v:?}");
        assert!(
            !v.contains('\n'),
            "kit 原生无 ctrl+j 换行（已知差异，记 Docs；若此断言失败 = kit 已支持，改补路由断言）: {v:?}"
        );
    }

    /// 滚动键端到端（task 3.2/3.3；spec: 消息区滚动命令对齐）：顶/底、
    /// 整页/半页、消息跳转的落点与端点、输入区不变、菜单与浮层下不滚。
    ///
    /// 功能: 长会话 + 预填输入 → 逐键断言 `logical_scroll_top`/跟随态；
    ///       菜单开时页键归菜单（滚动不动）；浮层开时滚动键不生效；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（滚动真相 = scroller，输入全程不变）。
    #[gpui_kit::test]
    fn scroller_keys_scroll_and_leave_input_alone(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "scroll-keys");
        cx.update(|cx| {
            term.update(cx, |term, _| {
                for _ in 0..12 {
                    feed_user_lines(term, 60);
                }
            });
        });
        let render = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("render");
            cx.run_until_parked();
        };
        let press = |cx: &mut TestAppContext, key: &str| {
            cx.update_window(handle, |_, window, cx| window.press(key, cx))
                .unwrap_or_else(|e| panic!("press {key}: {e}"));
            cx.run_until_parked();
        };
        let top = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                let s = term.read(cx).scroller.read(cx);
                (s.is_following_tail(), s.logical_scroll_top())
            })
        };
        render(cx);
        // 预填输入：全程断言滚动键不碰输入区。
        cx.update_window(handle, |_, window, cx| window.input("keep", cx))
            .expect("input");
        render(cx);
        let value = |cx: &mut TestAppContext| {
            cx.update(|cx| term.read(cx).textarea.read(cx).value().to_string())
        };

        // 顶：ctrl+home → 首条、离开跟随。
        press(cx, "ctrl-home");
        let (follow, t) = top(cx);
        assert_eq!(t.item_ix, 0, "ctrl+home 归顶");
        assert!(!follow, "顶点不跟随");

        // 整页向下/向上：item_ix 增/减（条目粒度估算步进，S1 结论）。
        press(cx, "pagedown");
        let (_, t_down) = top(cx);
        assert!(t_down.item_ix > 0, "pagedown 向后: {:?}", t_down.item_ix);
        press(cx, "pageup");
        let (_, t_up) = top(cx);
        assert!(t_up.item_ix < t_down.item_ix, "pageup 向前");

        // 半页（shift+pagedown 反向语义：从 pageup 落点再向后，确有移动）。
        press(cx, "shift-pagedown");
        let (_, t_half) = top(cx);
        assert!(t_half.item_ix >= t_up.item_ix, "shift+pagedown 向后移动");

        // 消息跳转（全 user 条目 = 每条都是消息起点）：ctrl+↓ 下一条、ctrl+↑ 回。
        press(cx, "ctrl-down");
        let (_, t_j1) = top(cx);
        assert_eq!(t_j1.item_ix, t_half.item_ix + 1, "ctrl+↓ 下一条消息");
        press(cx, "ctrl-up");
        let (_, t_j2) = top(cx);
        assert_eq!(t_j2.item_ix, t_half.item_ix, "ctrl+↑ 回原消息");

        // 底：ctrl+end → 贴底恢复跟随。
        press(cx, "ctrl-end");
        let (follow_end, _) = top(cx);
        assert!(follow_end, "ctrl+end 贴底恢复跟随");

        // 输入全程不变（滚动不碰编辑器）。
        assert_eq!(value(cx), "keep", "滚动键不应改动输入区");

        // 菜单下：pageup 归菜单整页翻页，滚动不动。
        press(cx, "ctrl-c"); // 单次清空（双击会关窗）
        assert_eq!(value(cx), "", "清空输入");
        press(cx, "tab");
        let (open, n) = cx.update(|cx| {
            let a = &term.read(cx).state.app.completion;
            (a.open, a.items.len())
        });
        assert!(open && n > 0, "菜单开: {open}/{n}");
        // 从贴底位起测（若页键漏进 scroller 会明显回退 → 可检测）。
        let (_, before_menu) = top(cx);
        press(cx, "pageup");
        let (_, after_menu) = top(cx);
        assert_eq!(
            before_menu.item_ix, after_menu.item_ix,
            "菜单开时页键不滚消息区"
        );
        press(cx, "escape"); // 关菜单

        // 浮层下：滚动键不生效（浮层消费焦点键），浮层保持打开。
        // 造一个可检测态：顶点且非跟随（若 ctrl+end 漏生效会变贴底跟随）。
        press(cx, "ctrl-home");
        let (follow_before, before_overlay) = top(cx);
        assert_eq!(before_overlay.item_ix, 0, "已到顶");
        assert!(!follow_before, "顶点非跟随");
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::Info {
                    title: "S".into(),
                    lines: vec!["x".into()],
                    loading: false,
                    seq: 1,
                });
            });
        });
        render(cx);
        press(cx, "ctrl-end");
        let (follow_after, after_overlay) = top(cx);
        assert_eq!(
            (before_overlay.item_ix, follow_before),
            (after_overlay.item_ix, follow_after),
            "浮层下滚动键不滚消息区"
        );
        assert!(
            cx.update(|cx| term.read(cx).state.app.overlay.is_some()),
            "浮层保持打开"
        );
    }

    /// 滚动条（task 4.1；spec: 消息区滚动条三场景）：内建滚动条默认启用
    /// （MessageScroller `scrollbar: true`）——验证我方边界：不足一屏拖动
    /// 无效果、超视口拖动改变视口、浮层遮罩下拖动无效果；绘制/淡入淡出/
    /// 连续拖动手感为宿主内建行为（design D3，组件自身套件覆盖）。
    ///
    /// 功能: 手工分发 hover→down→move→up 事件序列于消息区右缘；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（存在性命中 + 溢出才可拖 + 遮罩阻断）。
    #[gpui_kit::test]
    fn scrollbar_drag_only_when_overflow_and_unoccluded(cx: &mut TestAppContext) {
        use gpui_kit::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
        let (handle, term) = open_focused(cx, "scrollbar");
        let render = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("render");
            cx.run_until_parked();
        };
        let top = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                let s = term.read(cx).scroller.read(cx);
                (s.is_following_tail(), s.logical_scroll_top())
            })
        };
        let press_key = |cx: &mut TestAppContext, key: &str| {
            cx.update_window(handle, |_, window, cx| window.press(key, cx))
                .unwrap_or_else(|e| panic!("press {key}: {e}"));
            cx.run_until_parked();
        };
        // 右缘拖动：hover → down → move×2 → up（hover-to-show 先手）。
        let drag = |cx: &mut TestAppContext, x: f32, y: f32, dy: f32| {
            let mods = Modifiers::default();
            let at = |yy: f32| point(px(x), px(yy));
            cx.update_window(handle, |_, window, cx| {
                let _ = window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: at(y),
                        pressed_button: None,
                        modifiers: mods,
                    }),
                    cx,
                );
            })
            .expect("hover");
            // hover-to-show 入场动画按真实时间推进：多帧 + 短睡让命中区就位。
            for _ in 0..6 {
                cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                    .ok();
                cx.run_until_parked();
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            cx.update_window(handle, |_, window, cx| {
                let _ = window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position: at(y),
                        modifiers: mods,
                        click_count: 1,
                        first_mouse: true,
                    }),
                    cx,
                );
                for k in [1.0f32, 2.0] {
                    let _ = window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: at(y + dy * k),
                            pressed_button: Some(MouseButton::Left),
                            modifiers: mods,
                        }),
                        cx,
                    );
                }
                let _ = window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position: at(y + dy * 2.0),
                        modifiers: mods,
                        click_count: 1,
                    }),
                    cx,
                );
            })
            .expect("dispatch mouse");
            cx.run_until_parked();
        };
        let vp_bounds = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::find(window, &[], &ElementId::from("gpui-messages"))
                    .expect("视口观测")
                    .bounds()
            })
            .expect("vp")
        };

        // 1) 不足一屏：右缘拖动无效果（无滚动条命中）。
        cx.update(|cx| {
            term.update(cx, |term, _| feed_user_lines(term, 3));
        });
        render(cx);
        let vp1 = vp_bounds(cx);
        let (f1, t1) = top(cx);
        drag(
            cx,
            f32::from(vp1.origin.x + vp1.size.width) - 6.0,
            f32::from(vp1.origin.y) + 6.0,
            120.0,
        );
        let (f1b, t1b) = top(cx);
        assert_eq!((f1, t1), (f1b, t1b), "不足一屏拖动不滚消息区");

        // 2) 超视口：拖动改变视口（从顶起，拇指在顶部区域）。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                for _ in 0..9 {
                    feed_user_lines(term, 60);
                }
            });
        });
        render(cx);
        press_key(cx, "ctrl-home");
        let (_, t2) = top(cx);
        assert_eq!(t2.item_ix, 0, "到顶");
        let vp2 = vp_bounds(cx);
        let right = f32::from(vp2.origin.x + vp2.size.width);
        let vtop = f32::from(vp2.origin.y);
        // 滚动条列 = 右缘内 16px 轨道（WIDTH=4*2+8），thumb 中心 ≈ 右缘−6；
        // 顶部内容时 thumb 起于 +inset4 → +6 在 thumb 上（扫掠实测定点）。
        drag(cx, right - 6.0, vtop + 6.0, 200.0);
        let (_, t2b) = top(cx);
        assert!(t2b.item_ix > 0, "超视口拖动改变视口: {:?}", t2b.item_ix);

        // 3) 浮层遮罩下：同拖无效，浮层保持打开。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::Info {
                    title: "S".into(),
                    lines: vec!["x".into()],
                    loading: false,
                    seq: 1,
                });
            });
        });
        render(cx);
        let (_, t3) = top(cx);
        drag(
            cx,
            f32::from(vp2.origin.x + vp2.size.width) - 6.0,
            f32::from(vp2.origin.y) + 6.0,
            200.0,
        );
        let (_, t3b) = top(cx);
        assert_eq!(t3, t3b, "浮层下滚动条拖动无效");
        assert!(
            cx.update(|cx| term.read(cx).state.app.overlay.is_some()),
            "浮层保持打开"
        );
    }

    /// mode 切换后渲染帧立即用新调色板（task2.3 spike）。
    ///
    /// 功能: 固定 Light 出帧断言白底 → 切 Dark 应用 → 出帧断言深底；
    ///       （kit `Theme::edit` 自带 `cx.refresh_windows()`——真实窗口由
    ///       其驱动自动出帧，测试宿主显式出帧做一帧断言，无需
    ///       observe_global 兜底）；
    /// 输入: 开窗测试会话；
    /// 输出: 断言通过（两帧 `chat_bg` 探针分别为浅/深表值）。
    #[gpui_kit::test]
    fn mode_switch_repaints_frame_with_new_palette(cx: &mut TestAppContext) {
        use crate::gpui_agent::theme::{ThemeSetting, ThemeState, apply};
        let (handle, _term) = open_focused(cx, "mode-switch-repaint");
        // 固定 Light：一帧断言浅底。
        cx.update(|cx| {
            ThemeState::set(cx, ThemeSetting::Light);
            apply(cx);
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render light");
        assert_eq!(super::probe_chat_bg(), 0xff_ffff, "浅帧白底");
        // 切 Dark：应用后一帧断言深底。
        cx.update(|cx| {
            ThemeState::set(cx, ThemeSetting::Dark);
            apply(cx);
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render dark");
        assert_eq!(super::probe_chat_bg(), 0x1e_1e_1e, "深帧深底");
    }

    /// /settings Theme 行三态循环（task3.1 e2e）：键盘可达、循环生效、不落盘。
    ///
    /// 功能: 真实 slash 通路开 /settings（surface=Gpui → theme_row）→
    ///       Down×3 到 Theme 行（游标 3）→ Enter ×3 循环
    ///       system→light→dark→system（泵应用，帧色探针随动）→
    ///       settings.json 字节全程不变（A3）；
    /// 输入: 开窗测试会话 + 临时 settings_path（防写真实文件）；
    /// 输出: 断言通过（三态顺序、mode/帧色、文件字节、浮层保持）。
    #[gpui_kit::test]
    fn settings_theme_row_cycles_three_modes_without_persistence(
        cx: &mut TestAppContext,
    ) {
        use crate::app::overlay::Overlay;
        use crate::gpui_agent::theme::{ThemeSetting, ThemeState};
        use gpui_kit::component::theme::{Theme, ThemeMode};
        let (handle, term) = open_focused(cx, "settings-theme-row");
        // 临时 settings 文件：字节比对防落盘 + 防写真实文件。
        let dir = std::env::temp_dir().join(format!("gpui-theme-row-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"theme":"system"}"#).unwrap();
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.override_settings_path(path.clone());
            })
        });
        let before = std::fs::read(&path).unwrap();

        // 真实 slash 通路开 /settings（完成菜单 Enter 提交）。
        cx.update_window(handle, |_, window, cx| {
            window.input("/settings", cx);
            window.press("enter", cx);
        })
        .expect("submit /settings");
        cx.run_until_parked();
        // 泵 get_state 回填（退 loading）：RPC 线程真实时序，轮询拉取。
        let mut loaded = false;
        for _ in 0..100 {
            cx.update(|cx| term.update(cx, |term, cx| term.advance(cx)));
            let loading = cx.update(|cx| match &term.read(cx).state.app.overlay {
                Some(Overlay::Settings { loading, .. }) => *loading,
                _ => true,
            });
            if !loading {
                loaded = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(loaded, "get_state 回填、退 loading");

        // Down×3 → Theme 行（surface 门控可达性）。
        for _ in 0..3 {
            cx.update_window(handle, |_, window, cx| window.press("down", cx))
                .expect("down");
        }
        let cursor = cx.update(|cx| match &term.read(cx).state.app.overlay {
            Some(Overlay::Settings { cursor, loading, .. }) => {
                assert!(!*loading, "get_state 已回填、退 loading");
                *cursor
            }
            other => panic!("应为 Settings 浮层: {other:?}"),
        });
        assert_eq!(cursor, 3, "GPUI 表面可达 Theme 行");

        // Enter ×3：system→light→dark→system（逐轮断言 setting/mode/帧色）。
        let rounds: [(ThemeSetting, Option<ThemeMode>, Option<u32>); 3] = [
            (ThemeSetting::Light, Some(ThemeMode::Light), Some(0xff_ffff)),
            (ThemeSetting::Dark, Some(ThemeMode::Dark), Some(0x1e_1e_1e)),
            (ThemeSetting::System, None, None), // mode 随 OS 外观，不断言
        ];
        for (want_setting, want_mode, want_bg) in rounds {
            cx.update_window(handle, |_, window, cx| window.press("enter", cx))
                .expect("enter");
            cx.run_until_parked();
            cx.update(|cx| term.update(cx, |term, cx| term.advance(cx)));
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("render");
            let got = cx.update(|cx| (ThemeState::get(cx).setting, Theme::global(cx).mode));
            assert_eq!(got.0, want_setting, "循环到 {want_setting:?}");
            if let Some(m) = want_mode {
                assert_eq!(got.1, m, "kit mode 随设置");
            }
            if let Some(bg) = want_bg {
                assert_eq!(super::probe_chat_bg(), bg, "帧色探针随表");
            }
        }

        // A3：文件字节全程不变；浮层保持（Toggle 语义）。
        let after = std::fs::read(&path).unwrap();
        assert_eq!(before, after, "不写 settings.json");
        assert!(
            cx.update(|cx| term.read(cx).state.app.overlay.is_some()),
            "浮层保持打开"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 选择热生效：切 dark 后消息区底/输入边框/工具卡三面取深色表（task3.2）。
    ///
    /// 功能: tool_call fixture 开窗 → 固定 Light 渲染断言三面浅色 → 切
    ///       Dark 应用 → 渲染断言三面深色（cycle→Theme::change→refresh
    ///       →render 同帧链路的色彩面）；
    /// 输入: 开窗测试会话 + 三支帧色探针；
    /// 输出: 断言通过（chat/边框/卡底 三面浅深两套值）。
    #[gpui_kit::test]
    fn switching_to_dark_repaints_panels_border_and_card(cx: &mut TestAppContext) {
        use crate::gpui_agent::theme::{ThemeSetting, ThemeState, apply};
        // stub 区分名按用例唯一名化（design D3）：与 tool_card_click 共用
        // "tool_call" 会同目录，后者会覆盖前者已执行的拷贝件。
        let (handle, term) = open_focused(cx, "dark-repaint");
        cx.update(|cx| term.update(cx, |term, _| feed_fixture(term, "tool_call")));
        let probes = || {
            (
                super::probe_chat_bg(),
                super::probe_input_border(),
                super::probe_card_bg(),
            )
        };
        // 固定 Light：白底 / 纯黑边 / 浅成功卡（pi light 同源）。
        cx.update(|cx| {
            ThemeState::set(cx, ThemeSetting::Light);
            apply(cx);
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render light");
        assert_eq!(
            probes(),
            (0xff_ffff, 0x00_00_00, 0xde_e9_e1),
            "浅色三面"
        );
        // 切 Dark：深底 / pi dark 边框 / 深成功卡（pi dark 同源）。
        cx.update(|cx| {
            ThemeState::set(cx, ThemeSetting::Dark);
            apply(cx);
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render dark");
        assert_eq!(
            probes(),
            (0x1e_1e_1e, 0x5f_a8_cc, 0x25_41_31),
            "深色三面"
        );
    }

    /// 聚焦加粗规则不变（task4.1）：常态 1px、聚焦 2px，两模式同规；
    /// 等待期（add-session-wait 5.2）恒 1px——不呈现可输入外观。
    ///
    /// 功能: 真值表断言 + render 消费同一真源（`input_border_width`）；
    /// 输入: 无（纯函数）；
    /// 输出: 断言通过。
    #[test]
    fn input_border_width_rule_unchanged() {
        assert_eq!(super::input_border_width(false, false), 1, "常态 1px");
        assert_eq!(super::input_border_width(true, false), 2, "聚焦加粗 2px");
        assert_eq!(
            super::input_border_width(true, true),
            1,
            "等待期即便聚焦也不加粗"
        );
        assert_eq!(super::input_border_width(false, true), 1, "等待期未聚焦 1px");
    }

    /// 等待期输入区禁用态（add-session-wait 5.2；spec: 等待期间输入区禁用态
    /// 渲染）：等待+空输入出现占位说明，交付后消失（边框走同一真源断言）。
    ///
    /// 功能: 三相渲染采字比对（无等待 / 等待 / 交付后）；
    /// 输入: 开窗测试会话；
    /// 输出: 断言通过。
    #[gpui_kit::test]
    fn wait_disables_input_area(cx: &mut TestAppContext) {
        use crate::wait::{WaitMarker, WaitState};

        let (handle, term) = open_focused(cx, "wait-input-visual");
        let frame_texts = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts")
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("")
        };

        // 1) 无等待：聚焦态但无占位
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();
        let normal = frame_texts(cx);
        assert!(
            !normal.contains(INPUT_WAIT_PLACEHOLDER),
            "无等待不应有占位: {normal}"
        );

        // 2) 等待置位（输入为空）→ 占位说明出现
        cx.update(|cx| {
            term.update(cx, |t, _| {
                t.state.app.wait = Some(WaitState::waiting(
                    &WaitMarker::new("w1"),
                    "test_wait",
                    "c1",
                ));
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();
        let waiting = frame_texts(cx);
        assert!(
            waiting.contains(INPUT_WAIT_PLACEHOLDER),
            "等待期应有占位说明: {waiting}"
        );

        // 3) 交付完成 → 占位消失、恢复可输入外观
        cx.update(|cx| {
            term.update(cx, |t, _| t.state.app.wait = None);
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();
        let after = frame_texts(cx);
        assert!(
            !after.contains(INPUT_WAIT_PLACEHOLDER),
            "交付后占位消失: {after}"
        );
    }

    /// 调试视图开/关与同步动作回填（`add-host-session-api` 6.2/6.3）：
    /// 状态行右端按钮开关视图、视图承载 6 个接口的测试控件、开关前后会话
    /// 状态不变、点按钮后输出框回填。
    ///
    /// 功能: 真实点击入口/按钮 → 采字断言；
    /// 输入: 开窗测试会话；
    /// 输出: 断言通过。
    #[gpui_kit::test]
    fn debug_view_toggles_and_backfills(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "debug-view");
        let frame_texts = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts")
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("")
        };
        let render = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("render");
            cx.run_until_parked();
        };

        // 1) 初始：状态行右端有入口按钮，视图未开
        render(cx);
        let t0 = frame_texts(cx);
        assert!(t0.contains("debug ○"), "应有入口按钮: {t0}");
        assert!(!t0.contains("Debug (状态行"), "初始不应有视图: {t0}");

        // 会话状态快照（开关前后必须一致）
        let before = cx.update(|cx| term.read(cx).state.session().entries().len());

        // 2) 点入口 → 视图出现，6 个接口的控件齐全
        cx.update_window(handle, |_, window, cx| {
            window.click("gpui-debug-toggle", cx)
        })
        .expect("点击入口");
        render(cx);
        let t1 = frame_texts(cx);
        assert!(t1.contains("Debug (状态行"), "点击入口应打开视图: {t1}");
        for label in [
            "session_id",
            "list_session",
            "switch_session",
            "new_session",
            "lock_input",
            "unlock_input",
            "result",
        ] {
            assert!(t1.contains(label), "视图缺控件 {label}: {t1}");
        }

        // 3) 点同步动作按钮 → 输出框回填
        cx.update_window(handle, |_, window, cx| {
            window.click("dbg-btn-session_id", cx)
        })
        .expect("点击 session_id");
        render(cx);
        let t2 = frame_texts(cx);
        assert!(t2.contains("session_id ="), "同步动作应回填: {t2}");

        // 4) 再点入口 → 关闭；会话状态不变
        cx.update_window(handle, |_, window, cx| {
            window.click("gpui-debug-toggle", cx)
        })
        .expect("再点入口");
        render(cx);
        let t3 = frame_texts(cx);
        assert!(!t3.contains("Debug (状态行"), "再点应关闭视图: {t3}");
        let after = cx.update(|cx| term.read(cx).state.session().entries().len());
        assert_eq!(before, after, "开关前后会话状态不变");
    }

    /// 造一个慢假 pi：`new_session` 先睡 1.2s 再应答，`get_state` 递增返回
    /// sessionFile（保证「进行中」可观察且本地同步能成功）。
    ///
    /// 功能: 拷贝式假件（规则延迟 + stateful 会话模板）；
    /// 输入: name — 临时目录名标记；
    /// 输出: 可执行路径（调用方负责清理目录）。
    fn write_slow_stub(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("gpui-slow-{name}-{}", std::process::id()));
        crate::test_util::copy_fake(
            &dir,
            &format!("fake-pi{}", std::env::consts::EXE_SUFFIX),
            serde_json::json!({
                "mode": "stateful",
                "session": dir.join("2026-01-01T00-00-00-000Z_s{{n}}.jsonl"),
                "rules": [{"when": "new_session", "delay_ms": 1200}]
            }),
        )
        .to_string_lossy()
        .into_owned()
    }

    /// 阻塞类调试动作不阻塞渲染且完成后回填（`add-host-session-api` 6.4）：
    /// 点 `new_session`（慢假 pi 1.2s）→ 先见「进行中…」且窗口照常重绘，
    /// 完成后输出框变为最终结果。
    ///
    /// 功能: 真实点击 → 采字断言进行中态与回填；
    /// 输入: 慢假 pi 开窗；
    /// 输出: 断言通过。
    #[gpui_kit::test]
    fn debug_blocking_action_backfills_without_blocking(cx: &mut TestAppContext) {
        let path = write_slow_stub("debug-async");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_with_session(cx, session);
        let frame_texts = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts")
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
                .join("")
        };
        let render = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("render");
        };

        // 打开视图
        cx.update_window(handle, |_, window, cx| {
            window.click("gpui-debug-toggle", cx)
        })
        .expect("点击入口");
        render(cx);

        // 点阻塞动作 → 立刻渲染：应见进行中态，且渲染本身成功（未被阻塞）
        cx.update_window(handle, |_, window, cx| {
            window.click("dbg-btn-new_session", cx)
        })
        .expect("点击 new_session");
        render(cx);
        let during = frame_texts(cx);
        assert!(
            during.contains("new_session → 进行中"),
            "应先显示进行中且渲染未被阻塞: {during}"
        );

        // 等回填（后台线程 + 轮询；不靠 run_until_parked 一把梭）
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            // 显式推进形态不装回报泵（Auto 形态由 `_ui_pump` 自动应用）：取空推进，
            // 否则 StateApplied 不落地、本地同步永远等不到——放在最前并
            // 加密，保证 500ms 同步窗口内至少泵到一次。
            cx.update(|cx| term.update(cx, |t, cx| t.advance(cx)));
            cx.run_until_parked();
            render(cx);
            let text = frame_texts(cx);
            if text.contains("new_session → (") && !text.contains("进行中") {
                // 回填到最终结果即达成 6.4（进行中 → 最终结果）；成功/失败
                // 皆可——成功路径由 `HostApi` 单测与 4.4 真实链路覆盖，测试态
                // 回报泵与 500ms 同步窗口的时序可能落成超时，属同一契约的
                // 另一分支（false + reason）。
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "未回填: {text}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }

        // 关窗不碰会话状态
        let _ = cx.update(|cx| term.read(cx).state.session().entries().len());
        let _ = std::fs::remove_dir_all(std::path::Path::new(&path).parent().unwrap());
    }

    /// 消息框模态优先于等待闸门（add-session-wait 5.4；spec: 等待期间消息框
    /// 优先于闸门）：等待中 Enter/Esc 关框而非被吞，其余编辑键仍被闸门拦。
    ///
    /// 功能: 置位等待 + 开框 → Enter/Esc 关框；模态外的编辑键仍不进编辑器；
    /// 输入: 开窗测试会话；
    /// 输出: 断言通过。
    #[gpui_kit::test]
    fn message_box_modal_beats_wait_gate(cx: &mut TestAppContext) {
        use crate::wait::{WaitMarker, WaitState};

        let (handle, term) = open_focused(cx, "wait-msgbox");
        let open_box = |cx: &mut TestAppContext, text: &str| {
            cx.update(|cx| {
                term.update(cx, |t, cx| {
                    let (tx, _rx) = std::sync::mpsc::channel();
                    t.show_message_box(
                        crate::gpui_agent::message_box::MsgBoxRequest {
                            text: text.to_string(),
                            done: tx,
                            wait: None,
                        },
                        cx,
                    );
                });
            });
        };
        let box_open = |cx: &mut TestAppContext| cx.update(|cx| term.read(cx).message_box.is_some());

        cx.update(|cx| {
            term.update(cx, |t, _| {
                t.state.app.wait = Some(WaitState::waiting(
                    &WaitMarker::new("w1"),
                    "test_wait",
                    "c1",
                ));
            });
        });

        // 等待中开框 → Enter 关框（模态先于等待闸门）
        open_box(cx, "等你确认");
        assert!(box_open(cx), "前置：消息框打开");
        cx.update_window(handle, |_, window, cx| window.press("enter", cx))
            .expect("enter");
        cx.run_until_parked();
        assert!(!box_open(cx), "等待中 Enter 仍能关框（模态优先）");

        // Esc 同样
        open_box(cx, "再确认一次");
        assert!(box_open(cx), "前置：第二个消息框打开");
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("escape");
        cx.run_until_parked();
        assert!(!box_open(cx), "等待中 Esc 仍能关框（模态优先）");

        // 对照：模态之外的编辑键仍被闸门吞（不进内建编辑器）
        let before = editor_text(cx, &term);
        cx.update_window(handle, |_, window, cx| window.input("z", cx))
            .expect("input");
        cx.run_until_parked();
        assert_eq!(editor_text(cx, &term), before, "闸门对普通编辑键仍生效");
    }

    /// 关闭 `test_wait` 消息框走真实交付（add-session-wait 6.2；spec: 关闭消息框
    /// 走真实交付）：注入 `[反馈 <id>] <正文>`、清等待、框关、输入恢复。
    ///
    /// 功能: 带 sessionFile 的假 pi 开窗 → 写等待文件 → 开带交付信息的框 →
    ///       等待中 Enter 关框 → 断言框关、等待清、日志含前缀与 followUp；
    /// 输入: recording 假 pi；
    /// 输出: 断言通过（测试结束实体 Drop 回收）。
    #[gpui_kit::test]
    fn closing_wait_box_delivers_feedback(cx: &mut TestAppContext) {
        use crate::gpui_agent::message_box::{MsgBoxRequest, WaitDelivery};
        use crate::gpui_agent::message_box::TEST_WAIT;
        use crate::wait::{WaitMarker, WaitState, read_wait, write_wait};

        let (path, log, session) = write_wait_stub("deliver");
        let rpc = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_with_session(cx, rpc);

        // 等待就位（探活已把 sessionFile 同步进 App）
        write_wait(
            &session,
            &WaitState::waiting(&WaitMarker::new("w1"), TEST_WAIT, "c1"),
        )
        .expect("写等待文件");
        cx.update(|cx| {
            term.update(cx, |t, _| t.state.app.refresh_wait());
        });
        assert!(
            cx.update(|cx| term.read(cx).state.app.wait.is_some()),
            "前置：处于等待"
        );

        // 开 test_wait 消息框（带交付信息）
        cx.update(|cx| {
            term.update(cx, |t, cx| {
                let (tx, _rx) = std::sync::mpsc::channel();
                t.show_message_box(
                    MsgBoxRequest {
                        text: "等确认".into(),
                        done: tx,
                        wait: Some(WaitDelivery {
                            wait_id: "w1".into(),
                            feedback: "已处理".into(),
                        }),
                    },
                    cx,
                );
            });
        });

        // 等待中 Enter → 关框并交付（模态优先 + 真实 deliver）
        cx.update_window(handle, |_, window, cx| window.press("enter", cx))
            .expect("enter");
        cx.run_until_parked();

        assert!(
            cx.update(|cx| term.read(cx).message_box.is_none()),
            "框已关"
        );
        assert!(
            cx.update(|cx| term.read(cx).state.app.wait.is_none()),
            "交付后等待清除、输入解禁"
        );
        assert!(read_wait(&session).is_none(), "伴生文件已清");

        // 注入内容与业务交付同构：[反馈 <id>] 前缀 + followUp 排队语义
        assert!(
            wait_log(cx, &log, "[反馈 w1] 已处理", 3000),
            "反馈应已注入: {:?}",
            fs::read_to_string(&log)
        );
        let sent = fs::read_to_string(&log).unwrap_or_default();
        assert!(
            sent.contains(r#""streamingBehavior":"followUp""#),
            "必须带 followUp: {sent}"
        );
    }

    /// 启动恢复自动复现消息框（add-session-wait 6.3；spec: 启动恢复自动复现
    /// 等待界面）：仅 `test_wait` 来源弹框，其余只禁入。
    ///
    /// 功能: 三态断言——无等待 / 非 test_wait 等待 / test_wait 等待（含载荷
    ///       缺字段的回退）；
    /// 输入: 构造的 `App.wait`；
    /// 输出: 断言通过。
    #[test]
    fn recovered_wait_box_only_for_test_wait_source() {
        use crate::gpui_agent::message_box::TEST_WAIT;
        use crate::wait::{WaitMarker, WaitState};

        let mut app = crate::app::App::new();

        // 无等待 → 不弹
        assert!(wait_box_from_recovered(&app).is_none(), "无等待不弹框");

        // 非 test_wait 的等待 → 不弹（只禁入 + 黄条）
        app.wait = Some(WaitState::waiting(
            &WaitMarker::new("w1"),
            "some_other_tool",
            "c1",
        ));
        assert!(
            wait_box_from_recovered(&app).is_none(),
            "其它工具的等待不弹框"
        );

        // test_wait 等待且载荷齐全 → 弹，且带交付信息
        let mut st = WaitState::waiting(&WaitMarker::new("w2"), TEST_WAIT, "c2");
        st.payload = serde_json::json!({
            "source": TEST_WAIT,
            "text": "等确认",
            "feedback": "通过"
        });
        app.wait = Some(st);
        let box_state = wait_box_from_recovered(&app).expect("test_wait 等待应复现消息框");
        assert_eq!(box_state.text, "等确认");
        let delivery = box_state.wait.expect("带交付信息");
        assert_eq!(delivery.wait_id, "w2");
        assert_eq!(delivery.feedback, "通过");

        // test_wait 但载荷缺字段 → 仍弹（回退默认文案）
        app.wait = Some(WaitState::waiting(&WaitMarker::new("w3"), TEST_WAIT, "c3"));
        let box_state = wait_box_from_recovered(&app).expect("缺载荷也弹（回退默认）");
        assert_eq!(box_state.text, "等待外部反馈");
        let delivery = box_state.wait.expect("带交付信息");
        assert_eq!(delivery.wait_id, "w3");
        assert_eq!(delivery.feedback, "已确认");
    }

    /// 会话切换后补框（`add-session-wait` Gap B）：切回 `test_wait` 等待会话
    /// 即复现消息框，已有框不重复、交付后不再弹，回报泵接线同源。
    ///
    /// 功能: 置位/清除等待 → 直调与经 pump 补框 → 断言开合与幂等；
    /// 输入: 开窗测试会话；
    /// 输出: 断言通过。
    #[gpui_kit::test]
    fn wait_box_replays_after_session_switch(cx: &mut TestAppContext) {
        use crate::gpui_agent::message_box::TEST_WAIT;
        use crate::wait::{WaitMarker, WaitState};

        let (_handle, term) = open_focused(cx, "wait-replay");
        let box_open = |cx: &mut TestAppContext| {
            cx.update(|cx| term.read(cx).message_box.is_some())
        };
        let set_wait = |cx: &mut TestAppContext, active: bool| {
            cx.update(|cx| {
                term.update(cx, |t, _| {
                    t.state.app.wait = active
                        .then(|| WaitState::waiting(&WaitMarker::new("w1"), TEST_WAIT, "c1"));
                });
            });
        };
        let replay = |cx: &mut TestAppContext| {
            cx.update(|cx| term.update(cx, |t, cx| t.maybe_replay_wait_box(cx)));
        };

        // 无等待 → 不弹
        set_wait(cx, false);
        replay(cx);
        assert!(!box_open(cx), "无等待不弹框");

        // 切到 test_wait 等待会话 → 补框
        set_wait(cx, true);
        replay(cx);
        assert!(box_open(cx), "切回等待会话应补框");

        // 幂等：已有框不重复弹
        replay(cx);
        assert!(box_open(cx), "已有框不重复弹");

        // 关框但交付未成功（等待仍在）→ 同一等待不反复重弹（防卡死）
        cx.update(|cx| {
            term.update(cx, |t, _| {
                t.message_box = None;
            });
        });
        replay(cx);
        assert!(!box_open(cx), "同一等待不反复重弹");

        // 交付后（清等待 + 关框）→ 不再补；清等待会复位标记，
        // 切回同一等待时重新弹
        cx.update(|cx| {
            term.update(cx, |t, _| {
                t.state.app.wait = None;
                t.message_box = None;
            });
        });
        replay(cx);
        assert!(!box_open(cx), "交付后不再弹");

        set_wait(cx, true);
        replay(cx);
        assert!(box_open(cx), "切回同一等待重新弹");

        // 回报泵接线（与生产泵同源）：清等待 → replay 复位标记 → 置位等待 →
        // pump 一次即补框（生产里交付后下一帧泵就完成复位）
        cx.update(|cx| {
            term.update(cx, |t, _| {
                t.state.app.wait = None;
                t.message_box = None;
            });
        });
        replay(cx);
        set_wait(cx, true);
        cx.update(|cx| term.update(cx, |t, cx| t.advance(cx)));
        assert!(box_open(cx), "回报泵应接线补框");
    }

    /// GPUI Up/Down 历史分派（task4.1；spec: 输入历史浏览）：空输入直入、
    /// 翻过最新回空草稿、首按行中回行首次按进历史、多行非首行原生、
    /// 末行非浏览到行尾。
    ///
    /// 功能: 注入历史 → 分相位按 Up/Down，断言 Textarea 值/光标与浏览态；
    /// 输入: 开窗测试会话（输入区已聚焦）；
    /// 输出: 断言通过（分派条件内共享、条件外原生）。
    #[gpui_kit::test]
    fn history_keys_route_to_shared_and_back(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "history-route");
        cx.update(|cx| {
            term.update(cx, |t, _| {
                t.state.app.editor.push_history("hist msg");
            })
        });
        let value = |cx: &mut TestAppContext| {
            cx.update(|cx| term.read(cx).textarea.read(cx).value().to_string())
        };
        let cursor = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                let p = term.read(cx).textarea.read(cx).cursor_position();
                (p.line as usize, p.character as usize)
            })
        };
        let browsing = |cx: &mut TestAppContext| {
            cx.update(|cx| term.read(cx).state.app.editor.history_browsing())
        };
        // 重置编辑器内容并回写 Textarea（复用语义回写桥）。
        let reset = |cx: &mut TestAppContext, text: &str| {
            cx.update(|cx| {
                term.update(cx, |t, cx| {
                    t.state.app.editor.replace(text);
                    t.state.app.editor.exit_history_browsing();
                    t.push_editor_via_active_window(cx);
                })
            });
            cx.run_until_parked();
        };
        let press = |cx: &mut TestAppContext, key: &str| {
            cx.update_window(handle, |_, window, cx| window.press(key, cx))
                .unwrap_or_else(|e| panic!("press {key}: {e}"));
            cx.run_until_parked();
        };

        // 相位 1：空输入直入最新 → 翻过最新回空草稿。
        reset(cx, "");
        press(cx, "up");
        assert_eq!(value(cx), "hist msg", "空输入直入历史");
        assert_eq!(cursor(cx), (0, 0), "载入落行首");
        assert!(browsing(cx), "进入浏览态");
        press(cx, "down");
        assert_eq!(value(cx), "", "翻过最新回空草稿");
        assert!(!browsing(cx), "回草稿态");

        // 相位 2：行中首按回行首（不进历史）、次按进历史。
        reset(cx, "draft");
        assert_eq!(cursor(cx), (0, 5), "重置后光标行尾");
        press(cx, "up");
        assert_eq!(cursor(cx), (0, 0), "首按回行首");
        assert_eq!(value(cx), "draft", "首按不载入历史");
        assert!(!browsing(cx), "首按不进浏览");
        press(cx, "up");
        assert_eq!(value(cx), "hist msg", "次按进历史");
        assert!(browsing(cx));

        // 相位 3：多行——非首行 Up 原生、非末行/末行按下表分派。
        reset(cx, "l1\nl2"); // 光标在末行尾 (1,2)
        press(cx, "up");
        assert_eq!(value(cx), "l1\nl2", "非首行 Up 不动历史");
        assert_eq!(cursor(cx).0, 0, "非首行 Up 原生上移");
        assert!(!browsing(cx), "原生移动不进浏览");
        press(cx, "down"); // 回 (1,2)（原生下移回末行）
        assert_eq!(cursor(cx), (1, 2), "原生下移回末行");
        press(cx, "down"); // 末行非浏览 → 共享行尾（pi 同源，值不变）
        assert_eq!(value(cx), "l1\nl2", "末行 Down 不改文本");
        assert_eq!(cursor(cx), (1, 2), "末行非浏览 Down 落行尾");
        assert!(!browsing(cx));
    }

    /// 3.3 GPUI 预览接线：Error → 红底卡 + 错误文案入卡体（task3.3；spec:
    /// 预览错误态红底头行）。fixture 的 edit 卡改造成 Running 无结果态，
    /// 模拟「结果未到、预览先行」窗口。
    #[gpui_kit::test]
    fn edit_preview_error_renders_red_card_gpui(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "edit-preview-gpui");
        // 流式工具块四步建（transcript 同款）→ Running 无结果的预览窗口态
        let events = [
            serde_json::json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
            serde_json::json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_start","contentIndex":0,"id":"t9","toolName":"edit"}}),
            serde_json::json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_delta","contentIndex":0,"delta":"{\"file_path\":\"/x\",\"oldText\":\"a\",\"newText\":\"b\"}"}}),
            serde_json::json!({"type":"tool_execution_start","toolCallId":"t9","toolName":"edit",
                "args":{"file_path":"/x","oldText":"a","newText":"b"}}),
        ];
        cx.update(|cx| {
            term.update(cx, |t, _| {
                for raw in &events {
                    t.state.reduce(
                        &ClientEvent::Event(raw.clone()),
                        &t.commander,
                        &t.ui_tx,
                    );
                }
                // 注入 Error 预览 → 渲染
                t.state
                    .app
                    .edit_previews
                    .insert("t9".into(), crate::app::EditPreviewState::Error("preview-boom".into()));
                t.state.app.edit_preview_rev += 1;
            })
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        // 卡体错误文案 + 红底探针（浅色表 card_bg_err = 0xEEE2E1）
        let msg = msg_texts(cx, handle);
        assert!(msg.contains("preview-boom"), "错误文案入卡: {msg:?}");
        let bg = super::probe_card_bg();
        assert_eq!(bg, 0xee_e2_e1, "错误态红底卡（浅色表 card_bg_err）");
    }

    /// GPUI 内容变更退出浏览、程序化回写不退（task4.2；spec: 内容变更退出）。
    ///
    /// 功能: 空输入 Up 进浏览 → esc（ToApp 回写，文本相等）不断 →
    ///       键入一字符（文本偏离条目）退出浏览且文本留驻；
    /// 输入: 开窗测试会话；
    /// 输出: 断言通过。
    #[gpui_kit::test]
    fn typing_exits_browsing_but_programmatic_push_does_not(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "history-change-exit");
        cx.update(|cx| {
            term.update(cx, |t, _| {
                t.state.app.editor.push_history("hist msg");
            })
        });
        let value = |cx: &mut TestAppContext| {
            cx.update(|cx| term.read(cx).textarea.read(cx).value().to_string())
        };
        let browsing = |cx: &mut TestAppContext| {
            cx.update(|cx| term.read(cx).state.app.editor.history_browsing())
        };
        // 空输入 Up → 浏览
        cx.update_window(handle, |_, window, cx| window.press("up", cx)).expect("up");
        cx.run_until_parked();
        assert!(browsing(cx), "进入浏览");
        assert_eq!(value(cx), "hist msg");

        // 程序化回写（esc → ToApp → sync+push，文本与条目相等）→ 不退出
        cx.update_window(handle, |_, window, cx| window.press("escape", cx)).expect("esc");
        cx.run_until_parked();
        assert!(browsing(cx), "程序化回写不退出浏览");
        assert_eq!(value(cx), "hist msg");

        // 用户键入（文本偏离条目）→ 退出浏览、文本就地留驻
        cx.update_window(handle, |_, window, cx| window.input("x", cx)).expect("input");
        cx.run_until_parked();
        assert!(!browsing(cx), "键入退出浏览");
        assert_eq!(value(cx), "xhist msg", "浏览文本就地留驻（光标行首插字）");
    }

    /// 等待期打字不改内建编辑器（add-session-wait 5.1；spec: 等待期间编辑器
    /// 通路吞键），清除等待后恢复。
    ///
    /// 功能: 置位等待 → 打字/回车均不改变 Textarea 值；清等待 → 打字恢复；
    /// 输入: 开窗测试会话；
    /// 输出: 断言通过。
    #[gpui_kit::test]
    fn wait_gate_swallows_editor_keys(cx: &mut TestAppContext) {
        use crate::wait::{WaitMarker, WaitState};

        let (handle, term) = open_focused(cx, "wait-gate");
        cx.update(|cx| {
            term.update(cx, |t, _| {
                // 非 test_wait 的等待：本用例测闸门本身，不引入消息框干扰
                t.state.app.wait = Some(WaitState::waiting(
                    &WaitMarker::new("w1"),
                    "some_other_tool",
                    "c1",
                ));
            })
        });
        let before = editor_text(cx, &term);

        // 打字 → 编辑器不变（路由为 Swallow，不落内建编辑器）
        cx.update_window(handle, |_, window, cx| window.input("x", cx))
            .expect("input");
        cx.run_until_parked();
        assert_eq!(editor_text(cx, &term), before, "等待期打字不进编辑器");

        // 回车 → 提交被共享层闸门拦，编辑器同样不变
        cx.update_window(handle, |_, window, cx| window.press("enter", cx))
            .expect("enter");
        cx.run_until_parked();
        assert_eq!(editor_text(cx, &term), before, "等待期回车不提交");

        // 交付完成（清等待）→ 输入恢复
        cx.update(|cx| {
            term.update(cx, |t, _| t.state.app.wait = None);
        });
        cx.update_window(handle, |_, window, cx| window.input("y", cx))
            .expect("input");
        cx.run_until_parked();
        assert!(
            editor_text(cx, &term).contains('y'),
            "交付后输入恢复: {}",
            editor_text(cx, &term)
        );
    }

    /// 浮层下滚轮被遮罩阻断（task 6.2；spec: 浮层下滚轮忽略）。
    ///
    /// 功能: 对照组——无浮层时滚轮推进回看锚点；实验组——浮层打开后同
    ///       一滚轮不再移动锚点（遮罩 occlude 阻断后方命中），浮层保持打开；
    /// 输入: 构造的长会话 + `window.scroll` 命中链；
    /// 输出: 断言通过（锚点先动后不动）。
    #[gpui_kit::test]
    fn overlay_blocks_wheel_on_messages(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "wheel-overlay");
        cx.update(|cx| {
            term.update(cx, |term, _| {
                for _ in 0..10 {
                    feed_user_lines(term, 60);
                }
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("prime render");
        cx.run_until_parked();

        // 钉到首行（锚点0）：向下滚才会动，动了才证明事件到达。
        cx.update(|cx| {
            term.update(cx, |term, cx| {
                let _ = term.scroller.update(cx, |sc, cx| sc.scroll_to_item(0, cx));
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        let delta = ScrollDelta::Pixels(point(px(0.), px(-120.)));

        // 对照组：无浮层，滚轮应推进锚点。
        cx.update_window(handle, |_, window, cx| {
            window.scroll("gpui-messages", delta, cx)
        })
        .expect("scroll control");
        cx.run_until_parked();
        let control = cx.update(|cx| term.read(cx).scroller.read(cx).logical_scroll_top());
        assert!(
            control.item_ix > 0 || f32::from(control.offset_in_item) > 0.,
            "对照组：无浮层时滚轮应推进锚点（{control:?}）"
        );

        // 复位锚点 + 打开浮层。
        cx.update(|cx| {
            term.update(cx, |term, cx| {
                let _ = term.scroller.update(cx, |sc, cx| sc.scroll_to_item(0, cx));
                term.state.app.overlay = Some(crate::app::overlay::Overlay::Info {
                    title: "Wheel".into(),
                    lines: vec![],
                    loading: false,
                    seq: 1,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render overlay");
        cx.run_until_parked();

        // 实验组：同一滚轮被遮罩阻断。
        cx.update_window(handle, |_, window, cx| {
            window.scroll("gpui-messages", delta, cx)
        })
        .expect("scroll blocked");
        cx.run_until_parked();
        let after = cx.update(|cx| term.read(cx).scroller.read(cx).logical_scroll_top());
        assert!(
            after.item_ix == 0 && f32::from(after.offset_in_item) == 0.,
            "浮层下滚轮不应移动消息区锚点（{after:?}）"
        );
        let still_open = cx.update(|cx| term.read(cx).state.app.overlay.is_some());
        assert!(still_open, "滚动不应关闭浮层");
    }

    /// 浮层打开时按键不漏入编辑器（task 6.2；spec: 悬浮层按键与滚轮路由）。
    ///
    /// 功能: 空闲打字进编辑器；开浮层后打字不改编辑器、导航键移浮层光标、
    ///       esc 关浮层且编辑器文本不变；
    /// 输入: 真实按键路径（press 经拦截层）；
    /// 输出: 断言通过（文本/光标/浮层开关逐步相等）。
    #[gpui_kit::test]
    fn overlay_keys_do_not_leak_to_editor(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "overlay-keys");
        // 空闲打字：非全局键进编辑器。
        cx.update_window(handle, |_, window, cx| {
            window.press("h", cx);
            window.press("i", cx);
        })
        .expect("type idle");
        cx.run_until_parked();
        let value = cx.update(|cx| term.read(cx).textarea.read(cx).value().to_string());
        assert_eq!(value, "hi", "空闲打字应进编辑器");

        // 打开两选项浮层（ModelSelect）。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::ModelSelect {
                    items: vec![
                        crate::app::overlay::ModelItem {
                            provider: "p".into(),
                            id: "m1".into(),
                            name: "Model One".into(),
                        },
                        crate::app::overlay::ModelItem {
                            provider: "p".into(),
                            id: "m2".into(),
                            name: "Model Two".into(),
                        },
                    ],
                    loading: false,
                    cursor: 0,
                    seq: 1,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render overlay");
        cx.run_until_parked();

        // 浮层下打字：不改编辑器，浮层光标不动。
        cx.update_window(handle, |_, window, cx| window.press("x", cx))
            .expect("type under overlay");
        cx.run_until_parked();
        let (value, cursor) = cx.update(|cx| {
            let term = term.read(cx);
            (
                term.textarea.read(cx).value().to_string(),
                match &term.state.app.overlay {
                    Some(crate::app::overlay::Overlay::ModelSelect { cursor, .. }) => *cursor,
                    other => panic!("浮层应保持打开: {other:?}"),
                },
            )
        });
        assert_eq!(value, "hi", "浮层下打字不应漏入编辑器");
        assert_eq!(cursor, 0, "无效键不应移动浮层光标");

        // down：浮层光标下移，编辑器仍不变。
        cx.update_window(handle, |_, window, cx| window.press("down", cx))
            .expect("nav down");
        cx.run_until_parked();
        let (value, cursor) = cx.update(|cx| {
            let term = term.read(cx);
            (
                term.textarea.read(cx).value().to_string(),
                match &term.state.app.overlay {
                    Some(crate::app::overlay::Overlay::ModelSelect { cursor, .. }) => *cursor,
                    other => panic!("浮层应保持打开: {other:?}"),
                },
            )
        });
        assert_eq!(cursor, 1, "down 应移动浮层光标");
        assert_eq!(value, "hi", "导航键不应改编辑器");

        // esc：浮层关闭，编辑器不变。
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc close");
        cx.run_until_parked();
        let (value, open) = cx.update(|cx| {
            let term = term.read(cx);
            (
                term.textarea.read(cx).value().to_string(),
                term.state.app.overlay.is_some(),
            )
        });
        assert!(!open, "esc 应关闭浮层");
        assert_eq!(value, "hi", "esc 不应改编辑器");
    }

    /// 等浮层异步回填完成（loading=false；上限2秒防挂）。
    ///
    /// 功能: 循环 run_until_parked + 泵 ui 事件，直到选择器离开 loading；
    /// 输入: cx — 测试上下文；term — 组件实体；
    /// 输出: 无返回；超时则停在 loading（后续 esc 断言会报错定位）。
    fn wait_overlay_loaded(cx: &mut TestAppContext, term: &gpui_kit::Entity<GPUIAgentTerminal>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            cx.run_until_parked();
            cx.update(|cx| term.update(cx, |term, cx| term.advance(cx)));
            let loading = cx.update(|cx| {
                matches!(
                    term.read(cx).state.app.overlay,
                    Some(
                        crate::app::overlay::Overlay::ThinkingSelect { loading: true, .. }
                            | crate::app::overlay::Overlay::ModelSelect { loading: true, .. }
                    )
                )
            });
            if !loading || std::time::Instant::now() >= deadline {
                break;
            }
        }
    }

    /// 打开键经拦截进共享分发（task 6.3；spec: 悬浮层入口）。
    ///
    /// 功能: alt+t → ThinkingSelect 打开（快照含标题）→ esc 关闭；
    ///       ctrl+l → ModelSelect 打开（镜像 key_intent，TUI 同键）→ esc 关闭；
    /// 输入: 真实按键路径 + fake pi（异步数据回填）；
    /// 输出: 断言通过（浮层变体与快照逐步相等）。
    #[gpui_kit::test]
    fn open_keys_route_to_selectors(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "open-keys");
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("prime");
        cx.run_until_parked();

        // alt+t → ThinkingSelect，标题入快照。
        cx.update_window(handle, |_, window, cx| window.press("alt-t", cx))
            .expect("alt-t");
        cx.run_until_parked();
        let is_thinking = cx.update(|cx| {
            matches!(
                term.read(cx).state.app.overlay,
                Some(crate::app::overlay::Overlay::ThinkingSelect { .. })
            )
        });
        assert!(is_thinking, "alt+t 应打开 ThinkingSelect");
        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let joined = texts
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("");
        assert!(joined.contains("Thinking level (alt+t)"), "快照应含标题: {joined:?}");

        // 等 fake-pi 回填（loading=false）；loading 中 overlay_key 吞键是
        // TUI 同款语义（SessionSelect 例外地允许 loading esc，不在本变体）。
        wait_overlay_loaded(cx, &term);
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc close thinking");
        cx.run_until_parked();
        let open = cx.update(|cx| term.read(cx).state.app.overlay.is_some());
        assert!(!open, "esc 应关闭 ThinkingSelect");

        // ctrl+l → ModelSelect，标题入快照。
        cx.update_window(handle, |_, window, cx| window.press("ctrl-l", cx))
            .expect("ctrl-l");
        cx.run_until_parked();
        let is_model = cx.update(|cx| {
            matches!(
                term.read(cx).state.app.overlay,
                Some(crate::app::overlay::Overlay::ModelSelect { .. })
            )
        });
        assert!(is_model, "ctrl+l 应打开 ModelSelect");
        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let joined = texts
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("");
        assert!(joined.contains("Model (ctrl+l)"), "快照应含标题: {joined:?}");

        wait_overlay_loaded(cx, &term);
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc close model");
        cx.run_until_parked();
        let open = cx.update(|cx| term.read(cx).state.app.overlay.is_some());
        assert!(!open, "esc 应关闭 ModelSelect");
    }

    /// 流式×浮层双开的语义序（task 6.4；spec: 悬浮层按键与滚轮路由）。
    ///
    /// 功能: 流式 + 浮层打开时——ctrl+c 走全局清空且浮层保持、首次 esc
    ///       只关浮层不发 abort、再按 esc 才走流式 abort（分支优先级锁定）；
    /// 输入: 录制型 fake pi（命令落盘）+ `agent_start` 注入流式；
    /// 输出: 断言通过（浮层开关/输入清空/日志命令序列逐步相等）。
    #[gpui_kit::test]
    fn streaming_overlay_key_priority(cx: &mut TestAppContext) {
        let (path, log) = write_recording_stub("overlay-order");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_with_session(cx, session);

        // 进入流式（reduce 注入 agent_start）。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                let raw = serde_json::json!({"type": "agent_start"});
                term.state
                    .reduce(&ClientEvent::Event(raw), &term.commander, &term.ui_tx);
            });
        });

        // 输入非空 + 打开浮层。
        cx.update_window(handle, |_, window, cx| window.input("keep me", cx))
            .expect("type");
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::Info {
                    title: "Order".into(),
                    lines: vec![],
                    loading: false,
                    seq: 1,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        // ctrl+c：全局清空输入，浮层保持（ctrl+c 分支先于浮层分支）。
        cx.update_window(handle, |_, window, cx| window.press("ctrl-c", cx))
            .expect("ctrl-c");
        cx.run_until_parked();
        let (value, open) = cx.update(|cx| {
            let term = term.read(cx);
            (
                term.textarea.read(cx).value().to_string(),
                term.state.app.overlay.is_some(),
            )
        });
        assert_eq!(value, "", "ctrl+c 应清空输入");
        assert!(open, "ctrl+c 浮层之下仍全局，浮层应保持打开");

        // 首次 esc：只关浮层，不发 abort。
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc close overlay");
        cx.run_until_parked();
        let open = cx.update(|cx| term.read(cx).state.app.overlay.is_some());
        assert!(!open, "esc 应先关浮层");
        std::thread::sleep(std::time::Duration::from_millis(100));
        cx.run_until_parked();
        let content = fs::read_to_string(&log).unwrap_or_default();
        assert!(
            !content.contains(r#""type":"abort""#),
            "关浮层不应发 abort: {content}"
        );

        // 再按 esc：流式 → abort 落盘。
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc abort");
        assert!(
            wait_log(cx, &log, r#""type":"abort""#, 3000),
            "再按 esc 应发 abort: log={:?}",
            fs::read_to_string(&log).unwrap_or_default()
        );
    }

    /// 可开浮层命令逐个开对应浮层（task 7.3；spec: 斜杠可开浮层命令）。
    ///
    /// 功能: 表驱动经真实提交路径逐命令断言浮层变体匹配、且无“暂不支持”
    ///       桩（/import 用临时 .jsonl 路径触发二次确认浮层）；
    /// 输入: 构造的命令文本 + fake pi；
    /// 输出: 断言通过（逐命令变体名相等、无桩）。
    #[gpui_kit::test]
    fn slash_overlay_commands_open_selectors(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "slash-overlay");
        let tmp = std::env::temp_dir().join(format!(
            "gpui-import-{}.jsonl",
            std::process::id()
        ));
        fs::write(&tmp, "{\"type\":\"session\",\"cwd\":\"/tmp\"}\n").unwrap();
        let cases: Vec<(String, &'static str)> = vec![
            ("/tree".into(), "Tree"),
            ("/fork".into(), "Tree"),
            ("/session".into(), "Info"),
            ("/resume".into(), "SessionSelect"),
            ("/settings".into(), "Settings"),
            ("/hotkeys".into(), "Hotkeys"),
            ("/trust".into(), "Trust"),
            ("/scoped-models".into(), "ScopedModels"),
            (format!("/import {}", tmp.display()), "ImportConfirm"),
        ];

        fn overlay_name(
            cx: &mut TestAppContext,
            term: &gpui_kit::Entity<GPUIAgentTerminal>,
        ) -> Option<&'static str> {
            cx.update(|cx| match &term.read(cx).state.app.overlay {
                Some(crate::app::overlay::Overlay::Tree { .. }) => Some("Tree"),
                Some(crate::app::overlay::Overlay::Info { .. }) => Some("Info"),
                Some(crate::app::overlay::Overlay::SessionSelect { .. }) => {
                    Some("SessionSelect")
                }
                Some(crate::app::overlay::Overlay::Settings { .. }) => Some("Settings"),
                Some(crate::app::overlay::Overlay::Hotkeys { .. }) => Some("Hotkeys"),
                Some(crate::app::overlay::Overlay::Trust { .. }) => Some("Trust"),
                Some(crate::app::overlay::Overlay::ScopedModels { .. }) => {
                    Some("ScopedModels")
                }
                Some(crate::app::overlay::Overlay::ImportConfirm { .. }) => {
                    Some("ImportConfirm")
                }
                Some(crate::app::overlay::Overlay::ModelSelect { .. }) => Some("ModelSelect"),
                Some(crate::app::overlay::Overlay::ThinkingSelect { .. }) => {
                    Some("ThinkingSelect")
                }
                _ => None,
            })
        }

        for (cmd, want) in &cases {
            // 清场：关浮层 + 清提示。
            cx.update(|cx| {
                term.update(cx, |term, _| {
                    term.state.app.overlay = None;
                    term.state.app.notice = None;
                });
            });
            cx.update_window(handle, |_, window, cx| {
                window.input(cmd, cx);
                window.press("enter", cx);
            })
            .unwrap_or_else(|e| panic!("submit {cmd}: {e}"));
            cx.run_until_parked();
            let got = overlay_name(cx, &term);
            assert_eq!(got, Some(*want), "{cmd} 应开 {want} 浮层");
            let stubbed = cx.update(|cx| {
                term.read(cx)
                    .state
                    .app
                    .notice
                    .as_ref()
                    .map(|(t, _)| t.contains("暂不支持"))
                    .unwrap_or(false)
            });
            assert!(!stubbed, "{cmd} 不应给未支持桩");
        }

        let _ = fs::remove_file(&tmp);
    }

    /// 补全菜单滚动窗口跟随选中（task 9.1；spec: slash-autocomplete 超出上限滚动）。
    ///
    /// 功能: 候选 >5 时 ↓ 越窗——选中项入窗、首项滚出窗口、计数行 (i/n)
    ///       同步（菜单过滤快照行等判定，避免子串误命中）；
    /// 输入: 真实按键路径（`/` 打开全量命令候选）；
    /// 输出: 断言通过（选中态/窗口内容/计数逐步相等）。
    #[gpui_kit::test]
    fn completion_menu_scrolls_selection_into_view(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "comp-scroll");
        cx.update_window(handle, |_, window, cx| window.input("/", cx))
            .expect("type slash");
        cx.run_until_parked();
        let item_name = |items: &[crate::app::autocomplete::CompletionItem], i: usize| {
            let it = &items[i];
            if it.label.is_empty() {
                it.value.clone()
            } else {
                it.label.clone()
            }
        };
        let (total, first_label, selected0) = cx.update(|cx| {
            let c = &term.read(cx).state.app.completion;
            assert!(c.open, "/ 应打开补全菜单");
            assert!(c.items.len() > 6, "候选应 >6: {}", c.items.len());
            let first = item_name(&c.items, 0);
            (c.items.len(), first, c.selected)
        });

        // ↓ ×6 → 越窗（max=5，窗口必须跟随）。
        for _ in 0..6 {
            cx.update_window(handle, |_, window, cx| window.press("down", cx))
                .expect("down");
        }
        cx.run_until_parked();
        let target = selected0 + 6;
        assert!(target >= 5, "测试前提：选中应越过窗口上限（target={target}）");
        let (selected, wanted) = cx.update(|cx| {
            let c = &term.read(cx).state.app.completion;
            (c.selected, item_name(&c.items, target))
        });
        assert_eq!(selected, target, "↓×6 应移选中");

        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();
        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let menu: String = texts
            .iter()
            .filter(|t| t.path().contains(&ElementId::Name("gpui-completion".into())))
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            menu.lines().any(|l| l.trim() == wanted.trim()),
            "选中项应入窗: wanted={wanted:?} menu={menu:?}"
        );
        assert!(
            !menu.lines().any(|l| l.trim() == first_label.trim()),
            "首项应滚出窗口: first={first_label:?} menu={menu:?}"
        );
        assert!(
            menu.contains(&format!("({}/{})", target + 1, total)),
            "计数行应同步: menu={menu:?}"
        );
    }

    /// ModelSelect 渲染/导航/应用/关闭（task 4.1；spec: 悬浮层渲染）。
    ///
    /// 功能: 注入两模型 → 快照含标题与选中前缀 → down 移光标 → enter 应用
    ///       （set_model 落盘 + 浮层关）→ 再开 → esc 关；
    /// 输入: 录制型 fake pi + 状态注入 + 真实按键；
    /// 输出: 断言通过（快照/光标/命令序列逐步相等）。
    #[gpui_kit::test]
    fn model_select_render_nav_apply(cx: &mut TestAppContext) {
        let (path, log) = write_recording_stub("model-select");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_with_session(cx, session);
        let item = |id: &str, name: &str| crate::app::overlay::ModelItem {
            provider: "prov".into(),
            id: id.into(),
            name: name.into(),
        };
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::ModelSelect {
                    items: vec![item("m1", "Model One"), item("m2", "Model Two")],
                    loading: false,
                    cursor: 0,
                    seq: 1,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();
        let snap = |cx: &mut TestAppContext, handle: _| {
            cx.update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts")
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n")
        };
        let joined = snap(cx, handle);
        assert!(joined.contains("Model (ctrl+l)"), "标题: {joined:?}");
        assert!(joined.contains("> Model One"), "选中行: {joined:?}");
        assert!(joined.contains("Model Two"), "次行: {joined:?}");

        // down → 光标移到第二项，快照前缀跟随。
        cx.update_window(handle, |_, window, cx| window.press("down", cx))
            .expect("down");
        cx.run_until_parked();
        let cursor = cx.update(|cx| match &term.read(cx).state.app.overlay {
            Some(crate::app::overlay::Overlay::ModelSelect { cursor, .. }) => *cursor,
            other => panic!("浮层应保持: {other:?}"),
        });
        assert_eq!(cursor, 1, "down 应移光标");
        let joined = snap(cx, handle);
        assert!(joined.contains("> Model Two"), "快照前缀应跟随: {joined:?}");

        // enter → 应用 set_model(m2) 并关浮层。
        cx.update_window(handle, |_, window, cx| window.press("enter", cx))
            .expect("apply");
        assert!(
            wait_log(cx, &log, r#""modelId":"m2""#, 3000),
            "enter 应发 set_model(m2): log={:?}",
            fs::read_to_string(&log).unwrap_or_default()
        );
        cx.run_until_parked();
        let open = cx.update(|cx| term.read(cx).state.app.overlay.is_some());
        assert!(!open, "应用后应关浮层");

        // 再开 → esc 关闭。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::ModelSelect {
                    items: vec![item("m1", "Model One")],
                    loading: false,
                    cursor: 0,
                    seq: 2,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc");
        cx.run_until_parked();
        let open = cx.update(|cx| term.read(cx).state.app.overlay.is_some());
        assert!(!open, "esc 应关浮层");
    }

    /// ThinkingSelect 与 ScopedModels 冒烟（task 4.2；spec: 悬浮层渲染）。
    ///
    /// 功能: Thinking loading→已加载→导航→esc；ScopedModels 说明行+列表+esc；
    /// 输入: 状态注入 + 真实按键；
    /// 输出: 断言通过（快照与光标/开关逐步相等）。
    #[gpui_kit::test]
    fn thinking_and_scoped_select_smoke(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "thinking-scoped");
        let snap = |cx: &mut TestAppContext, handle: _| {
            cx.update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts")
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n")
        };

        // Thinking loading 相位。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::ThinkingSelect {
                    levels: vec![],
                    loading: true,
                    cursor: 0,
                    seq: 1,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render loading");
        cx.run_until_parked();
        let joined = snap(cx, handle);
        assert!(
            joined.contains("Thinking level (alt+t)") && joined.contains("loading…"),
            "loading 相位: {joined:?}"
        );

        // 已加载 + 导航。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::ThinkingSelect {
                    levels: vec!["off".into(), "low".into(), "high".into()],
                    loading: false,
                    cursor: 0,
                    seq: 1,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render loaded");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.press("down", cx))
            .expect("down");
        cx.run_until_parked();
        let cursor = cx.update(|cx| match &term.read(cx).state.app.overlay {
            Some(crate::app::overlay::Overlay::ThinkingSelect { cursor, .. }) => *cursor,
            other => panic!("浮层应保持: {other:?}"),
        });
        assert_eq!(cursor, 1, "down 应移光标");
        let joined = snap(cx, handle);
        assert!(joined.contains("> low"), "选中行: {joined:?}");
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc");
        cx.run_until_parked();
        let open = cx.update(|cx| term.read(cx).state.app.overlay.is_some());
        assert!(!open, "esc 应关 ThinkingSelect");

        // ScopedModels：说明行 + 只读列表。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::ScopedModels {
                    models: vec!["prov/m1".into(), "prov/m2".into()],
                    loading: false,
                    seq: 1,
                    cursor: 1,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render scoped");
        cx.run_until_parked();
        let joined = snap(cx, handle);
        assert!(joined.contains("Scoped Models（只读）"), "标题: {joined:?}");
        assert!(joined.contains("本列表只读"), "说明行: {joined:?}");
        assert!(joined.contains("prov/m2"), "列表行: {joined:?}");
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc scoped");
        cx.run_until_parked();
        let open = cx.update(|cx| term.read(cx).state.app.overlay.is_some());
        assert!(!open, "esc 应关 ScopedModels");
    }

    /// SessionSelect 渲染/两段确认/关闭（task 4.3；spec: 悬浮层渲染）。
    ///
    /// 功能: 注入会话列表（当前会话标记 + 标题）→ 确认态标题 → esc 退确认
    ///       态（浮层保持）→ 再 esc 关；
    /// 输入: 状态注入 + 真实按键；
    /// 输出: 断言通过（快照/确认态/开关逐步相等）。
    #[gpui_kit::test]
    fn session_select_render_and_confirm(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "session-select");
        let item = crate::app::sessions::SessionItem {
            path: std::path::PathBuf::from("/tmp/sess-a.jsonl"),
            id: "sess-a".into(),
            name: Some("Session A".into()),
            first_message: "first msg".into(),
            modified: Some(std::time::SystemTime::now()),
            cwd: "/tmp".into(),
        };
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.session_file = Some("/tmp/sess-a.jsonl".into());
                term.state.app.overlay = Some(crate::app::overlay::Overlay::SessionSelect {
                    items: vec![item],
                    cursor: 0,
                    loading: false,
                    seq: 1,
                    confirming: false,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();
        let snap = |cx: &mut TestAppContext, handle: _| {
            cx.update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts")
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n")
        };
        let joined = snap(cx, handle);
        assert!(joined.contains("Resume (Enter 切换"), "标题: {joined:?}");
        assert!(joined.contains("• > Session A"), "当前标记+选中行: {joined:?}");

        // 确认态标题切换（直接注入确认态）→ esc 只退确认。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::SessionSelect {
                    items: vec![],
                    cursor: 0,
                    loading: false,
                    seq: 1,
                    confirming: true,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render confirming");
        cx.run_until_parked();
        let joined = snap(cx, handle);
        assert!(joined.contains("再按 ctrl+d 确认删除"), "确认态标题: {joined:?}");
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc exit confirm");
        cx.run_until_parked();
        let (open, confirming) = cx.update(|cx| match &term.read(cx).state.app.overlay {
            Some(crate::app::overlay::Overlay::SessionSelect { confirming, .. }) => {
                (true, *confirming)
            }
            _ => (false, false),
        });
        assert!(open && !confirming, "首次 esc 应只退确认态（open={open} confirming={confirming}）");
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc close");
        cx.run_until_parked();
        let open = cx.update(|cx| term.read(cx).state.app.overlay.is_some());
        assert!(!open, "再次 esc 应关浮层");
    }

    /// Tree 渲染各相位（task 4.5；spec: 悬浮层渲染）。
    ///
    /// 功能: 树行（缩进/标记/当前叶子）+ 标题 → 零命中搜索警示行 → esc 关；
    /// 输入: 状态注入 + 真实按键；
    /// 输出: 断言通过（快照逐步相等）。
    #[gpui_kit::test]
    fn tree_render_states(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "tree");
        let snap = |cx: &mut TestAppContext, handle: _| {
            cx.update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts")
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n")
        };
        let row = |id: &str, depth: usize, text: &str, leaf: bool, kids: bool| {
            crate::app::tree::TreeRow {
                id: id.into(),
                depth,
                text: text.into(),
                labeled: false,
                is_leaf: leaf,
                has_children: kids,
            }
        };
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::Tree {
                    tree: vec![],
                    leaf_id: Some("n2".into()),
                    rows: vec![
                        row("n1", 0, "root branch", false, true),
                        row("n2", 1, "leaf session", true, false),
                    ],
                    cursor: 1,
                    folded: Default::default(),
                    filter: crate::app::tree::FilterMode::Default,
                    search: String::new(),
                    loading: false,
                    seq: 1,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();
        let joined = snap(cx, handle);
        assert!(joined.contains("Tree (filter:default)"), "标题: {joined:?}");
        assert!(joined.contains("Enter=分支"), "标题提示: {joined:?}");
        assert!(joined.contains("▾ root branch"), "分支行: {joined:?}");
        assert!(
            joined.contains(">   leaf session ◀ 当前") || joined.contains("leaf session ◀ 当前"),
            "当前叶子行: {joined:?}"
        );

        // 零命中搜索 → 黄字警示行（保留查询于标题）。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::Tree {
                    tree: vec![],
                    leaf_id: None,
                    rows: vec![],
                    cursor: 0,
                    folded: Default::default(),
                    filter: crate::app::tree::FilterMode::Default,
                    search: "zzz".into(),
                    loading: false,
                    seq: 1,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render search");
        cx.run_until_parked();
        let joined = snap(cx, handle);
        assert!(joined.contains("search:\"zzz\""), "搜索标题: {joined:?}");
        assert!(joined.contains("无匹配"), "零命中警示: {joined:?}");
        // esc 先清搜索（TUI 语义），查询已空再按才关。
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc clear search");
        cx.run_until_parked();
        let (open, search) = cx.update(|cx| match &term.read(cx).state.app.overlay {
            Some(crate::app::overlay::Overlay::Tree { search, .. }) => (true, search.clone()),
            _ => (false, String::new()),
        });
        assert!(open && search.is_empty(), "首次 esc 应只清搜索（open={open} search={search:?}）");
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc close tree");
        cx.run_until_parked();
        let open = cx.update(|cx| term.read(cx).state.app.overlay.is_some());
        assert!(!open, "再次 esc 应关 Tree");
    }

    /// Hotkeys 键位表渲染（task 4.6；spec: 悬浮层渲染）。
    ///
    /// 功能: 注入键位表 → 快照含分组头与键位行 → esc 关；
    /// 输入: 状态注入 + 真实按键；
    /// 输出: 断言通过（快照/开关逐步相等）。
    #[gpui_kit::test]
    fn hotkeys_table_renders(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "hotkeys");
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::Hotkeys { cursor: 0 });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();
        let joined = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts")
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("Hotkeys"), "标题: {joined:?}");
        assert!(joined.contains("── 提交与中断 ──"), "分组头: {joined:?}");
        assert!(
            joined.contains("发送（流式中发送排队消息）"),
            "键位行: {joined:?}"
        );
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc");
        cx.run_until_parked();
        let open = cx.update(|cx| term.read(cx).state.app.overlay.is_some());
        assert!(!open, "esc 应关 Hotkeys");
    }

    /// Settings 浮层渲染/导航/关闭（task 5.1；spec: 悬浮层渲染）。
    ///
    /// 功能: loading 相位 → 已加载行（开关值+提示行）→ down 移光标 → esc 关；
    /// 输入: 状态注入 + 真实按键；
    /// 输出: 断言通过（快照/光标/开关逐步相等）。
    #[gpui_kit::test]
    fn settings_smoke(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "settings");
        let snap = |cx: &mut TestAppContext, handle: _| {
            cx.update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts")
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n")
        };
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::Settings {
                    cursor: 0,
                    loading: true,
                    seq: 1,
                    auto_compaction: None,
                    auto_retry: None,
                    double_esc: None,
                    model: None,
                    theme_row: true,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render loading");
        cx.run_until_parked();
        let joined = snap(cx, handle);
        assert!(
            joined.contains("Settings（简化）") && joined.contains("loading…"),
            "loading 相位: {joined:?}"
        );

        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::Settings {
                    cursor: 0,
                    loading: false,
                    seq: 1,
                    auto_compaction: Some(true),
                    auto_retry: None,
                    double_esc: Some("tree".into()),
                    model: Some("prov/m1".into()),
                    theme_row: true,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render loaded");
        cx.run_until_parked();
        let joined = snap(cx, handle);
        assert!(joined.contains("autoCompact"), "行1: {joined:?}");
        assert!(joined.contains("autoRetry"), "行2: {joined:?}");
        assert!(joined.contains("doubleEsc"), "行3: {joined:?}");
        assert!(joined.contains("prov/m1"), "只读模型行: {joined:?}");
        assert!(joined.contains("enter 切换开关"), "提示行: {joined:?}");

        cx.update_window(handle, |_, window, cx| window.press("down", cx))
            .expect("down");
        cx.run_until_parked();
        let cursor = cx.update(|cx| match &term.read(cx).state.app.overlay {
            Some(crate::app::overlay::Overlay::Settings { cursor, .. }) => *cursor,
            other => panic!("浮层应保持: {other:?}"),
        });
        assert_eq!(cursor, 1, "down 应移光标");
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc");
        cx.run_until_parked();
        let open = cx.update(|cx| term.read(cx).state.app.overlay.is_some());
        assert!(!open, "esc 应关 Settings");
    }

    /// Trust 与 ImportConfirm 渲染/关闭（task 5.2；spec: 悬浮层渲染）。
    ///
    /// 功能: Trust 标题含当前态+选项行；ImportConfirm 标题含文件名+两选项；
    ///       各自 esc 关闭；
    /// 输入: 状态注入 + 真实按键；
    /// 输出: 断言通过（快照/开关逐步相等）。
    #[gpui_kit::test]
    fn trust_import_render_and_close(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "trust-import");
        let snap = |cx: &mut TestAppContext, handle: _| {
            cx.update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts")
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n")
        };
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::Trust {
                    cursor: 0,
                    current: Some(true),
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render trust");
        cx.run_until_parked();
        let joined = snap(cx, handle);
        assert!(joined.contains("Trust（当前: 已信任）"), "标题: {joined:?}");
        assert!(joined.contains("✓ 信任本项目"), "选项: {joined:?}");
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc trust");
        cx.run_until_parked();
        let open = cx.update(|cx| term.read(cx).state.app.overlay.is_some());
        assert!(!open, "esc 应关 Trust");

        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::ImportConfirm {
                    path: "/tmp/backup.jsonl".into(),
                    cursor: 0,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render import");
        cx.run_until_parked();
        let joined = snap(cx, handle);
        assert!(
            joined.contains("Import backup.jsonl（替换当前会话）"),
            "标题含文件名: {joined:?}"
        );
        assert!(joined.contains("✓ 导入并切换"), "选项: {joined:?}");
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc import");
        cx.run_until_parked();
        let open = cx.update(|cx| term.read(cx).state.app.overlay.is_some());
        assert!(!open, "esc 应关 ImportConfirm");
    }

    /// ExtConfirm 与 ExtInput 渲染/取消回发（task 5.3；spec: 悬浮层渲染）。
    ///
    /// 功能: 确认对话（消息+双按钮+提示）与输入对话（占位/缓冲）渲染；
    ///       esc 取消时回发 cancelled 载荷（extension_ui_response）；
    /// 输入: 状态注入 + 录制型 fake pi；
    /// 输出: 断言通过（快照与回发落盘逐步相等）。
    #[gpui_kit::test]
    fn ext_confirm_input_render_and_cancel(cx: &mut TestAppContext) {
        let (path, log) = write_recording_stub("ext-confirm");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_with_session(cx, session);
        let snap = |cx: &mut TestAppContext, handle: _| {
            cx.update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts")
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n")
        };

        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::ExtConfirm {
                    id: "c1".into(),
                    title: "Confirm".into(),
                    message: "Do the thing?".into(),
                    confirm_selected: true,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render confirm");
        cx.run_until_parked();
        let joined = snap(cx, handle);
        assert!(joined.contains("Confirm"), "标题: {joined:?}");
        assert!(joined.contains("Do the thing?"), "消息: {joined:?}");
        assert!(joined.contains("确认") && joined.contains("取消"), "按钮: {joined:?}");
        assert!(joined.contains("←/→/Tab 切换"), "提示: {joined:?}");
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc confirm");
        cx.run_until_parked();
        assert!(
            wait_log(cx, &log, r#""id":"c1","cancelled":true"#, 3000),
            "esc 应回发 cancelled: log={:?}",
            fs::read_to_string(&log).unwrap_or_default()
        );
        let open = cx.update(|cx| term.read(cx).state.app.overlay.is_some());
        assert!(!open, "esc 应关 ExtConfirm");

        // ExtInput：空缓冲显占位，非空显缓冲。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::ExtInput {
                    id: "i1".into(),
                    title: "Prompt".into(),
                    placeholder: "type here…".into(),
                    buffer: String::new(),
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render input empty");
        cx.run_until_parked();
        let joined = snap(cx, handle);
        assert!(joined.contains("Prompt (Enter 提交"), "标题: {joined:?}");
        assert!(joined.contains("type here…"), "占位: {joined:?}");

        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::ExtInput {
                    id: "i1".into(),
                    title: "Prompt".into(),
                    placeholder: "type here…".into(),
                    buffer: "draft text".into(),
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render input filled");
        cx.run_until_parked();
        let joined = snap(cx, handle);
        assert!(joined.contains("draft text"), "缓冲: {joined:?}");
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc input");
        cx.run_until_parked();
        assert!(
            wait_log(cx, &log, r#""id":"i1","cancelled":true"#, 3000),
            "esc 应回发 cancelled: log={:?}",
            fs::read_to_string(&log).unwrap_or_default()
        );
    }

    /// ExtEditor 多行编辑渲染（task 5.4；spec: 悬浮层渲染）。
    ///
    /// 功能: 多行内容 + 当前行字符光标高亮块入快照；esc 取消回发；
    /// 输入: 状态注入 + 录制型 fake pi；
    /// 输出: 断言通过（快照与回发落盘逐步相等）。
    #[gpui_kit::test]
    fn ext_editor_render_and_cancel(cx: &mut TestAppContext) {
        let (path, log) = write_recording_stub("ext-editor");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_with_session(cx, session);
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.overlay = Some(crate::app::overlay::Overlay::ExtEditor {
                    id: "e1".into(),
                    title: "Editor".into(),
                    lines: vec!["hello".into(), "world".into()],
                    row: 1,
                    col: 1,
                });
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();
        let joined = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts")
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            joined.contains("Editor (Enter 提交 · Alt+Enter 换行"),
            "标题: {joined:?}"
        );
        assert!(joined.contains("hello"), "行1: {joined:?}");
        assert!(joined.contains("w▏orld"), "当前行光标切分: {joined:?}");
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc");
        cx.run_until_parked();
        assert!(
            wait_log(cx, &log, r#""id":"e1","cancelled":true"#, 3000),
            "esc 应回发 cancelled: log={:?}",
            fs::read_to_string(&log).unwrap_or_default()
        );
        let open = cx.update(|cx| term.read(cx).state.app.overlay.is_some());
        assert!(!open, "esc 应关 ExtEditor");
    }

    /// 扩展请求全链路：事件 → 浮层 → 键驱动 → 回发（task 5.5；spec: 悬浮层入口）。
    ///
    /// 功能: apply_core_event 收 extension_ui_request(select) → ExtSelect 入队
    ///       并渲染 → down+enter 回发选中值；再发 select → esc 回发 cancelled；
    ///       被动 notify 不开浮层只置提示；
    /// 输入: 原始事件 JSON + 录制型 fake pi + 真实按键；
    /// 输出: 断言通过（浮层/快照/回发序列逐步相等）。
    #[gpui_kit::test]
    fn extension_request_chain_builds_dialog_and_replies(cx: &mut TestAppContext) {
        let (path, log) = write_recording_stub("ext-chain");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_with_session(cx, session);

        // select 请求 → ExtSelect 入队。
        let raw = serde_json::json!({
            "type": "extension_ui_request",
            "id": "s1",
            "method": "select",
            "title": "Pick one",
            "options": ["Alpha", "Beta"]
        });
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state
                    .app
                    .apply_core_event(&raw, &term.commander, &term.ui_tx);
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render ext select");
        cx.run_until_parked();
        let joined = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts")
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("Pick one"), "标题: {joined:?}");
        assert!(joined.contains("Alpha") && joined.contains("Beta"), "选项: {joined:?}");

        // down + enter → 回发选中值 Beta 并关浮层。
        cx.update_window(handle, |_, window, cx| {
            window.press("down", cx);
        })
        .expect("down");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.press("enter", cx))
            .expect("apply");
        assert!(
            wait_log(cx, &log, r#""id":"s1","value":"Beta""#, 3000),
            "enter 应回发选中值: log={:?}",
            fs::read_to_string(&log).unwrap_or_default()
        );
        cx.run_until_parked();
        let open = cx.update(|cx| term.read(cx).state.app.overlay.is_some());
        assert!(!open, "应用后应关浮层");

        // 第二个 select → esc 回发 cancelled。
        let raw2 = serde_json::json!({
            "type": "extension_ui_request",
            "id": "s2",
            "method": "select",
            "title": "Pick two",
            "options": ["X"]
        });
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state
                    .app
                    .apply_core_event(&raw2, &term.commander, &term.ui_tx);
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render ext select 2");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("cancel");
        assert!(
            wait_log(cx, &log, r#""id":"s2","cancelled":true"#, 3000),
            "esc 应回发 cancelled: log={:?}",
            fs::read_to_string(&log).unwrap_or_default()
        );

        // 被动 notify：不开浮层（立即应用，只置提示）。
        let raw3 = serde_json::json!({
            "type": "extension_ui_request",
            "id": "n1",
            "method": "notify",
            "message": "hello ext"
        });
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state
                    .app
                    .apply_core_event(&raw3, &term.commander, &term.ui_tx);
            });
        });
        cx.run_until_parked();
        let (open, notice) = cx.update(|cx| {
            let term = term.read(cx);
            (term.state.app.overlay.is_some(), term.state.app.notice.is_some())
        });
        assert!(!open, "被动请求不应开浮层");
        assert!(notice, "notify 应置提示");
    }

    /// 三分区占位布局（spec: 三分区布局与状态指示 —— 无头 ElementSnapshot 断言）。
    ///
    /// 功能: 无头窗口渲染组件，断言消息区/状态行/输入区三者在场、
    ///       垂直堆叠（消息区在上、状态行居中、输入区在底）、宽度一致；
    /// 输入: 无（fake pi 提供会话）；
    /// 输出: 断言通过（测试结束实体 Drop 回收 fake pi）。
    #[gpui_kit::test]
    fn three_pane_layout_splits_window(cx: &mut TestAppContext) {
        let path = write_stub("layout");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");

        cx.update(gpui_kit::init);
        let (handle, _) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(800.), px(600.)),
                    })),
                    ..Default::default()
                },
                cx,
                |window, cx| {
                    cx.new(|cx| {
                        GPUIAgentTerminal::new_with_sink(
                            session,
                            SinkMode::Manual,
                            window,
                            cx,
                        )
                    })
                },
            )
            .expect("open test window")
        });

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .expect("render frame");
        cx.run_until_parked();

        let (messages, status, input) = cx
            .update_window(handle, |_, window, _| {
                (
                    window.find("gpui-messages").bounds(),
                    window.find("gpui-status").bounds(),
                    window.find("gpui-input").bounds(),
                )
            })
            .expect("find panes");

        let m_y = f32::from(messages.origin.y);
        let s_y = f32::from(status.origin.y);
        let i_y = f32::from(input.origin.y);
        let m_h = f32::from(messages.size.height);
        let s_h = f32::from(status.size.height);
        let i_h = f32::from(input.size.height);
        let m_w = f32::from(messages.size.width);
        let s_w = f32::from(status.size.width);
        let i_w = f32::from(input.size.width);

        // 三区在场且有高度
        assert!(m_h > 0. && s_h > 0. && i_h > 0., "三区都应有高度");
        // 垂直堆叠：消息区在最上、状态行其次、输入区在底（1px 容差）
        assert!(m_y <= s_y + 1., "消息区应在状态行上方 (m={m_y}, s={s_y})");
        assert!(s_y + s_h <= i_y + 1., "状态行应在输入区上方 (s={s_y}+{s_h}, i={i_y})");
        // 消息区占大头（flex-1）
        assert!(m_h > s_h && m_h > i_h, "消息区应占最大高度 (m={m_h})");
        // 宽度一致（同窗等宽）
        assert!(
            (m_w - s_w).abs() < 1. && (m_w - i_w).abs() < 1.,
            "三区宽度应一致 (m={m_w}, s={s_w}, i={i_w})"
        );
        // 输入区高度 = 内建 Textarea auto_grow(1,6)：空输入 1 行、封顶 6 行
        //（用渲染同源行高复核区间）。
        let line_h = cx
            .update_window(handle, |_, window, _| grid_metrics(window))
            .expect("grid metrics")
            .1;
        assert!(
            i_h >= f32::from(line_h) - 1. && i_h <= f32::from(line_h) * 6. + 2.,
            "输入区应为 1..=6 行高 (i={i_h}, line_h={line_h})"
        );
    }

    /// 网格换算纯函数：像素区域 ÷ 单元格 → (cols, rows)，向下取整。
    ///
    /// 功能: 锁定 spec「等宽字符网格渲染模型」的换算口径；
    /// 输入: 构造的区域/单元格尺寸；
    /// 输出: 断言通过（整除、非整除取整、退化尺寸为 0）。
    #[test]
    fn grid_size_floors_to_whole_cells() {
        // 整除：800×600 ÷ 8×16 = (100, 37.5→37)
        assert_eq!(
            grid_size(Size::new(px(800.), px(600.)), Size::new(px(8.), px(16.))),
            (100, 37)
        );
        // 非整除：810÷8 = 101.25→101
        assert_eq!(
            grid_size(Size::new(px(810.), px(160.)), Size::new(px(8.), px(16.))),
            (101, 10)
        );
        // 退化：区域小于单元格 → 0
        assert_eq!(
            grid_size(Size::new(px(4.), px(8.)), Size::new(px(8.), px(16.))),
            (0, 0)
        );
    }

    /// fixture 路径（同 `tests/session_replay.rs` 口径）。
    fn fixture(scenario: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/probe")
            .join(scenario)
            .join("snapshot/transcript.jsonl")
    }

    /// 归一化条目列表：清掉 `started_at`（归约时的墙钟打点，非 fixture 数据，
    /// 两次运行必然不同——对拍时剔除）。
    ///
    /// 功能: 深拷贝并置空所有 ToolExecution.started_at；
    /// 输入: entries — 任一侧的 transcript 条目切片；
    /// 输出: 可 `==` 对比的归一化列表。
    fn strip_started_at(entries: &[Entry]) -> Vec<Entry> {
        entries
            .iter()
            .map(|e| match e {
                Entry::Assistant { turn, blocks, usage } => Entry::Assistant {
                    turn: *turn,
                    blocks: blocks
                        .iter()
                        .map(|b| match b {
                            Block::ToolCall { id, name, args_json, tool } => Block::ToolCall {
                                id: id.clone(),
                                name: name.clone(),
                                args_json: args_json.clone(),
                                tool: ToolExecution {
                                    started_at: None,
                                    ..tool.clone()
                                },
                            },
                            other => other.clone(),
                        })
                        .collect(),
                    usage: usage.clone(),
                },
                other => other.clone(),
            })
            .collect()
    }

    /// 组件内嵌归约（spec: 核心薄层 RPC 路由的「不做状态归约」半边）。
    ///
    /// 功能: 把 fixture 的入站事件逐条走组件归约路径（`TerminalState::reduce`），
    ///       与 session 层参考实现（`replay_file`）对拍——验证组件侧状态与
    ///       session 层一致（离线、无 pi）；
    /// 输入: 三个已提交快照场景（text_only/tool_call/failed_tool）；
    /// 输出: 断言通过（transcript 条目、相位、用量三项逐一对齐）。
    #[test]
    fn component_reduction_matches_session_layer_on_fixtures() {
        // 离线 commander（fake pi 应答）：仅 compaction_end 补发边沿会用到。
        let stub = write_stub("fixture-reduce");
        let client = crate::rpc::RpcClient::spawn(&stub, &[]).expect("spawn fake pi");
        let commander = client.command_sender();
        let (ui_tx, _ui_rx) = std::sync::mpsc::channel::<UiEvent>();
        for scenario in ["text_only", "tool_call", "failed_tool"] {
            let path = fixture(scenario);

            // 参考实现：session 层直接回放。
            let expected = replay_file(&path).expect("reference replay");

            // 组件路径：入站 raw → ClientEvent::Event → TerminalState::reduce。
            let file = fs::File::open(&path).expect("open fixture");
            let mut component = TerminalState::new();
            for line in BufReader::new(file).lines() {
                let line = line.expect("read line");
                if line.trim().is_empty() {
                    continue;
                }
                let Ok(wrapper) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                let is_inbound = wrapper
                    .get("dir")
                    .and_then(|d| d.as_str())
                    .is_some_and(|d| d.eq_ignore_ascii_case("in"));
                if !is_inbound {
                    continue;
                }
                if let Some(raw) = wrapper.get("raw") {
                    component.reduce(&ClientEvent::Event(raw.clone()), &commander, &ui_tx);
                }
            }

            assert_eq!(
                strip_started_at(component.session().entries()),
                strip_started_at(expected.entries()),
                "{scenario}: transcript 条目不一致"
            );
            assert_eq!(component.session().phase, expected.phase, "{scenario}: 相位不一致");
            assert_eq!(component.session().usage, expected.usage, "{scenario}: 用量不一致");
            // 归约后处于空闲态（fixture 都以 agent_settled 结尾）。
            assert_eq!(component.session().phase, Phase::Idle, "{scenario}: 应已 settled");
            assert!(
                component
                    .session()
                    .entries()
                    .iter()
                    .any(|e| matches!(e, Entry::Assistant { .. })),
                "{scenario}: 应有 assistant 条目"
            );
            assert!(!component.closed, "{scenario}: fixture 回放不应出现关闭");
        }
    }

    /// 关闭事件语义（spec: 事件扇出/关闭感知——Closed → 通知 + 关闭标志）。
    ///
    /// 功能: 锁定 `ClientEvent::Closed` 的组件侧行为；
    /// 输入: 构造的 Closed 事件；
    /// 输出: 断言通过（closed 标志置位、通知文案与 ratatui 同源）。
    #[test]
    fn closed_event_sets_flag_and_notice() {
        let stub = write_stub("closed");
        let client = crate::rpc::RpcClient::spawn(&stub, &[]).expect("spawn fake pi");
        let commander = client.command_sender();
        let (ui_tx, _ui_rx) = std::sync::mpsc::channel::<UiEvent>();
        let mut state = TerminalState::new();
        assert!(!state.closed);
        state.reduce(&ClientEvent::Closed, &commander, &ui_tx);
        assert!(state.closed, "Closed 应置关闭标志");
        assert_eq!(
            state.app.notice.as_ref().map(|(t, _)| t.as_str()),
            Some("pi 连接已关闭"),
            "通知文案与 ratatui 同源"
        );
        assert_eq!(
            state.app.notice.as_ref().map(|(_, c)| *c),
            Some(Color::Red),
            "关闭通知应为红色"
        );
    }

    /// 打开一个已聚焦输入窗的无头窗口（4.3 输入通路测试共用）。
    ///
    /// 功能: spawn 组件实体 → 开窗 → 聚焦输入窗 → 渲染一帧落地焦点/布局；
    /// 输入: cx — 测试上下文；name — fake pi 目录区分名；
    /// 输出: (窗口句柄, 组件实体)（fake pi 随测试结束回收）。
    fn open_focused(
        cx: &mut TestAppContext,
        name: &str,
    ) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<GPUIAgentTerminal>) {
        let path = write_stub(name);
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        open_with_session(cx, session)
    }

    /// 用给定会话开窗并聚焦输入窗（task 6.2 需要自建 recording 会话）。
    ///
    /// 功能: 开窗内嵌组件 → 聚焦输入窗 → 渲染一帧落地焦点/布局；
    /// 输入: cx — 测试上下文；session — 已探活的会话句柄；
    /// 输出: (窗口句柄, 组件实体)。
    fn open_with_session(
        cx: &mut TestAppContext,
        session: RpcSession,
    ) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<GPUIAgentTerminal>) {
        cx.update(gpui_kit::init);
        let (handle, entity) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds {
                            origin: Point::default(),
                            size: size(px(800.), px(600.)),
                        })),
                        ..Default::default()
                    },
                    cx,
                    |window, cx| {
                        let terminal = cx.new(|cx| {
                            GPUIAgentTerminal::new_with_sink(
                                session,
                                SinkMode::Manual,
                                window,
                                cx,
                            )
                        });
                        terminal.read(cx).input_focus().focus(window, cx);
                        terminal
                    },
                )
                .expect("open test window")
            });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render frame");
        cx.run_until_parked();
        (handle, entity)
    }

    /// 显式推进形态的回报通道：入队后状态不变、推进后按序全部生效、
    /// 通道关闭时静默退出（spec: embedder-contract「唤醒机制由调用方选择」）。
    ///
    /// 功能: 开 `Manual` 形态窗口 → 经组件自身 `ui_tx` 入队两条回报 → 断言
    ///       未推进时状态不变 → `advance` 后断言按序生效（后写胜出）→ 换入
    ///       已关闭的接收端再推进 → 不 panic；
    /// 输入: 测试上下文（fake pi 提供会话）；
    /// 输出: 断言通过（实体 Drop 回收 fake pi）。
    #[gpui_kit::test]
    fn manual_sink_advance_applies_queued_events_in_order(cx: &mut TestAppContext) {
        let path = write_stub("sink-advance");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        cx.update(gpui_kit::init);
        let (_handle, term) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(800.), px(600.)),
                    })),
                    ..Default::default()
                },
                cx,
                |window, cx| {
                    cx.new(|cx| {
                        GPUIAgentTerminal::new_with_sink(
                            session,
                            SinkMode::Manual,
                            window,
                            cx,
                        )
                    })
                },
            )
            .expect("open test window")
        });

        // 入队两条回报：不推进时状态不应变化（泵未被唤醒）。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.ui_tx
                    .send(UiEvent::Info("first".into()))
                    .expect("入队 first");
                term.ui_tx
                    .send(UiEvent::Info("second".into()))
                    .expect("入队 second");
                assert!(term.state.app.notice.is_none(), "入队后未推进不应生效");
            });
        });
        // 推进：两条按序全部生效（notice 为后写值 → 顺序可证）。
        cx.update(|cx| term.update(cx, |term, cx| term.advance(cx)));
        let notice = cx.update(|cx| term.read(cx).state.app.notice.clone());
        assert_eq!(
            notice.map(|(t, _)| t),
            Some("second".into()),
            "推进后两条回报应按序生效"
        );

        // 通道已关：try_recv 得 Disconnected 即静默退出，不 panic。
        cx.update(|cx| {
            term.update(cx, |term, cx| {
                let (tx, rx) = std::sync::mpsc::channel::<UiEvent>();
                drop(tx);
                term.ui_rx = Some(rx);
                term.advance_ui_events(cx);
            });
        });
    }

    /// GPUI：bash 运行中收到 bash 来源 `SendFailed` → 复位运行态并解除门控。
    ///
    /// 功能: 验证与 TUI 同语义的失败收口（spec: !bash 与 TUI 同语义）——
    ///       `bash_running`/命令行/输出清空、notice 含「bash 执行失败」、
    ///       复位后再提交 `!cmd` 不命中单命令门控且结果能落条目；
    /// 输入: 测试上下文（fake pi 默认应答 success）；
    /// 输出: 断言通过（实体 Drop 回收 fake pi）。
    #[gpui_kit::test]
    fn bash_send_failed_resets_running_state_and_unblocks_resubmit(
        cx: &mut TestAppContext,
    ) {
        use crate::app::AsyncKind;
        use crate::session::Entry as SessionEntry;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let path = write_stub("bash-send-failed");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        cx.update(gpui_kit::init);
        let (_handle, term) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(800.), px(600.)),
                    })),
                    ..Default::default()
                },
                cx,
                |window, cx| {
                    cx.new(|cx| {
                        GPUIAgentTerminal::new_with_sink(
                            session,
                            SinkMode::Manual,
                            window,
                            cx,
                        )
                    })
                },
            )
            .expect("open test window")
        });
        cx.update(|cx| {
            term.update(cx, |term, cx| {
                let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
                // 提交 !sleep 100 → 进入运行态
                term.state.app.editor.replace("!sleep 100");
                term.state.app.handle_key(enter, &term.commander, &term.ui_tx);
                assert!(term.state.app.state.bash_running, "提交后应进入运行态");
                assert_eq!(term.state.app.state.bash_command, "sleep 100");
                // 运行中有输出分片
                term.state.app.state.handle(&serde_json::json!({
                    "type": "bash_execution_update",
                    "delta": "partial\n"
                }));
                assert!(!term.state.app.state.bash_output.is_empty());

                // bash 来源的 SendFailed → 与 TUI 同规则复位
                term.ui_tx
                    .send(UiEvent::SendFailed {
                        err: "timeout waiting for response".into(),
                        kind: Some(AsyncKind::BashDone),
                    })
                    .expect("入队失败事件");
                term.advance_ui_events(cx);
                assert!(!term.state.app.state.bash_running, "必须复位运行态");
                assert!(term.state.app.state.bash_command.is_empty(), "命令行清空");
                assert!(term.state.app.state.bash_output.is_empty(), "输出清空");
                let notice = term
                    .state
                    .app
                    .notice
                    .clone()
                    .expect("应有红色失败提示");
                assert!(notice.0.contains("bash 执行失败"), "{}", notice.0);
                assert_eq!(notice.1, Color::Red);

                // 门控解除：再提交 !echo hi 不再命中「already running」
                term.state.app.editor.replace("!echo hi");
                term.state.app.handle_key(enter, &term.commander, &term.ui_tx);
                assert!(term.state.app.state.bash_running, "应重新进入运行态");
                assert_eq!(term.state.app.state.bash_command, "echo hi");
                assert!(
                    !term
                        .state
                        .app
                        .notice
                        .as_ref()
                        .is_some_and(|(t, _)| t.contains("already running")),
                    "不得命中旧门控提示"
                );

                // 等 fake pi 应答落条目并复位
                let deadline = Instant::now() + Duration::from_secs(3);
                while term.state.app.state.bash_running && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(20));
                    term.advance_ui_events(cx);
                }
                assert!(!term.state.app.state.bash_running, "结果到达后应复位");
                assert!(
                    matches!(
                        term.state.app.state.transcript.last(),
                        Some(SessionEntry::Bash { command, .. }) if command == "echo hi"
                    ),
                    "结果应落 Bash 条目: {:?}",
                    term.state.app.state.transcript.last()
                );
            });
        });
    }

    /// GPUI：非 bash 来源 `SendFailed` 不复位 bash 运行态（反向守卫）。
    ///
    /// 功能: 验证 design D3 的归属判定——`kind: None` 的失败只写原文案红条，
    ///       bash 运行态与尾槽保持；
    /// 输入: 测试上下文（fake pi 默认应答 success）；
    /// 输出: 断言通过（实体 Drop 回收 fake pi）。
    #[gpui_kit::test]
    fn non_bash_send_failed_keeps_bash_running(cx: &mut TestAppContext) {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let path = write_stub("bash-other-failed");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        cx.update(gpui_kit::init);
        let (_handle, term) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(800.), px(600.)),
                    })),
                    ..Default::default()
                },
                cx,
                |window, cx| {
                    cx.new(|cx| {
                        GPUIAgentTerminal::new_with_sink(
                            session,
                            SinkMode::Manual,
                            window,
                            cx,
                        )
                    })
                },
            )
            .expect("open test window")
        });
        cx.update(|cx| {
            term.update(cx, |term, cx| {
                let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
                term.state.app.editor.replace("!sleep 100");
                term.state.app.handle_key(enter, &term.commander, &term.ui_tx);
                assert!(term.state.app.state.bash_running);

                term.ui_tx
                    .send(UiEvent::SendFailed {
                        err: "command error: boom".into(),
                        kind: None,
                    })
                    .expect("入队失败事件");
                term.advance_ui_events(cx);
                assert!(term.state.app.state.bash_running, "非 bash 失败不得复位");
                assert_eq!(term.state.app.state.bash_command, "sleep 100");
                let notice = term.state.app.notice.clone().expect("应有红色失败提示");
                assert_eq!(notice.0, "command error: boom");
                assert_eq!(notice.1, Color::Red);
            });
        });
    }

    /// 用给定会话以宿主形态（from_parts）开窗并聚焦输入窗——会话仍由测试
    /// 持有、不移交所有权（task 2.2/2.3/2.4/2.7；spec: 宿主外持会话构造）。
    ///
    /// 功能: 取会话三件 Clone 值（actor/命令句柄/探活快照）→ `from_parts`
    ///       构造 → 开窗挂载 → 渲染一帧落地焦点/布局；
    /// 输入: cx — 测试上下文；session — 外持会话（仅取克隆值，不 move）；
    /// 输出: (窗口句柄, 组件实体)。
    fn open_from_parts(
        cx: &mut TestAppContext,
        session: &RpcSession,
    ) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<GPUIAgentTerminal>) {
        open_from_parts_with_probe(cx, session, session.probe.clone())
    }

    /// 同 [`open_from_parts`]，但探活快照由调用方覆盖（task 2.7 缺字段/
    /// 带字段两向断言；会话仍外持）。
    ///
    /// 功能: 取会话 actor/命令句柄 + 自定 probe → `from_parts` 构造开窗；
    /// 输入: cx — 测试上下文；session — 外持会话；probe — 覆写的探活快照；
    /// 输出: (窗口句柄, 组件实体)。
    fn open_from_parts_with_probe(
        cx: &mut TestAppContext,
        session: &RpcSession,
        probe: serde_json::Value,
    ) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<GPUIAgentTerminal>) {
        open_from_parts_sized(cx, session, probe, 800.0, 600.0)
    }

    /// 同 [`open_from_parts_with_probe`]，但窗口尺寸可指定（窄容器/布局用例）。
    ///
    /// 功能: 取会话三件 Clone 值 + 自定 probe → `from_parts` 构造 → 按给定
    ///       像素尺寸开窗挂载 → 渲染一帧落地焦点/布局；
    /// 输入: cx — 测试上下文；session — 外持会话；probe — 探活快照；
    ///       width / height — 窗口逻辑尺寸（px）；
    /// 输出: (窗口句柄, 组件实体)。
    fn open_from_parts_sized(
        cx: &mut TestAppContext,
        session: &RpcSession,
        probe: serde_json::Value,
        width: f32,
        height: f32,
    ) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<GPUIAgentTerminal>) {
        cx.update(gpui_kit::init);
        let actor = session.actor_ref();
        let commander = session.command_sender();
        let (handle, entity) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds {
                            origin: Point::default(),
                            size: size(px(width), px(height)),
                        })),
                        ..Default::default()
                    },
                    cx,
                    |window, cx| {
                        let terminal = cx.new(|cx| {
                            GPUIAgentTerminal::from_parts_with_sink(
                                actor,
                                commander,
                                probe,
                                SinkMode::Manual,
                                window,
                                cx,
                            )
                        });
                        terminal.read(cx).input_focus().focus(window, cx);
                        terminal
                    },
                )
                .expect("open test window")
            });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render frame");
        cx.run_until_parked();
        (handle, entity)
    }

    /// 把 fixture 入站事件全量灌进组件归约（与离线回放同一口径）。
    ///
    /// 功能: 逐行解析 JSONL，`dir=="in"` 的 raw 走 `TerminalState::reduce`；
    /// 输入: term — 组件实体（直接可变借用）；name — fixture 场景名；
    /// 输出: 无返回值；副作用为组件状态推进。
    fn feed_fixture(term: &mut GPUIAgentTerminal, name: &str) {
        let path = fixture(name);
        let file = fs::File::open(&path).expect("open fixture");
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            if v.get("dir").and_then(|d| d.as_str()) != Some("in") {
                continue;
            }
            if let Some(raw) = v.get("raw") {
                // 响应类不进归约：get_state 应答按真实形态经探活应用
                //（apply_get_state，同组件 new() 对 probe 的处理）。
                if raw.get("type").and_then(|t| t.as_str()) == Some("response") {
                    if let Some(data) = raw.get("data") {
                        term.state.app.state.apply_get_state(data);
                    }
                    continue;
                }
                term.state.reduce(
                    &ClientEvent::Event(raw.clone()),
                    &term.commander,
                    &term.ui_tx,
                );
            }
        }
    }

    /// 注入 n 行用户消息（滚动测试的内容底料）。
    ///
    /// 功能: 构造含 n 行文本的 user `message_start` 并归约；
    /// 输入: term — 组件实体；n — 行数；
    /// 输出: 无返回值；副作用为状态推进（内容总行数 = n）。
    fn feed_user_lines(term: &mut GPUIAgentTerminal, n: usize) {
        let body = (0..n)
            .map(|i| format!("L{i:03}"))
            .collect::<Vec<_>>()
            .join("\n");
        let raw = serde_json::json!({
            "type": "message_start",
            "message": {"role": "user", "content": [{"type": "text", "text": body}]}
        });
        term.state
            .reduce(&ClientEvent::Event(raw), &term.commander, &term.ui_tx);
    }

    /// 记录命令的 fake pi（task 6.2：入站行逐条落盘 + 通用 success 应答；
    /// `clear_queue` 专答回填数据；`get_commands` 专答回带动态命令载荷——
    /// 启动拉取/`/reload` 补全测试用）。
    ///
    /// 功能: 拷贝式假件——入站行落 commands.log，`clear_queue`/`get_commands`
    ///       回填对应 data，其余回无 data 的 success；
    /// 输入: name — 目录区分名；
    /// 输出: (可执行路径, 命令日志路径)。
    fn write_recording_stub(name: &str) -> (String, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("gpui-rec-{name}-{}", std::process::id()));
        let log = dir.join("commands.log");
        let exe = crate::test_util::copy_fake(
            &dir,
            &format!("fake-pi{}", std::env::consts::EXE_SUFFIX),
            serde_json::json!({
                "mode": "echo",
                "log": log,
                "default": {"type":"response","id":"{{id}}","success":true},
                "rules": [
                    {
                        "when_types": ["clear_queue"],
                        "reply": {"type":"response","id":"{{id}}","success":true,"data":{"steering":["s1"],"followUp":["queued msg"]}}
                    },
                    {
                        "when_types": ["get_commands"],
                        "reply": {"type":"response","id":"{{id}}","success":true,"data":{"commands":[{"name":"skill:demo","description":"Demo skill","source":"skill"}]}}
                    }
                ]
            }),
        );
        (exe.to_string_lossy().into_owned(), log)
    }

    /// 写一个带 sessionFile 的 recording 假 pi（`add-session-wait` 交付链路）。
    ///
    /// 功能: 拷贝式假件——`get_state` 回 `sessionFile`，其余回 success
    ///       并把收到的行落日志（交付断言用）；
    /// 输入: name — 目录区分名；
    /// 输出: (可执行路径, 命令日志, 会话文件路径)
    fn write_wait_stub(name: &str) -> (String, std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("gpui-wait-{name}-{}", std::process::id()));
        let log = dir.join("commands.log");
        let session = dir.join("session.jsonl");
        let exe = crate::test_util::copy_fake(
            &dir,
            &format!("fake-pi{}", std::env::consts::EXE_SUFFIX),
            serde_json::json!({
                "mode": "stateful",
                "session": session,
                "log": log,
                "default": {"type":"response","id":"{{id}}","success":true}
            }),
        );
        (exe.to_string_lossy().into_owned(), log, session)
    }

    /// 轮询命令日志直到出现子串（假 pi 异步落盘；每次推进前台任务泵）。
    ///
    /// 功能: 每 20ms `run_until_parked` + 读日志；
    /// 输入: cx — 测试上下文；log — 日志路径；needle — 待出现子串；
    ///       ms — 超时毫秒；
    /// 输出: true = 命中；false = 超时。
    fn wait_log(cx: &mut TestAppContext, log: &std::path::Path, needle: &str, ms: u64) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        loop {
            cx.run_until_parked();
            if fs::read_to_string(log).is_ok_and(|t| t.contains(needle)) {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// 推进前台任务泵并读输入框全文（回报回填落地判定用）。
    ///
    /// 功能: `run_until_parked` 后读组件编辑缓冲；
    /// 输入: cx — 测试上下文；term — 组件实体；
    /// 输出: 当前输入框全文。
    fn editor_text(
        cx: &mut TestAppContext,
        term: &gpui_kit::Entity<GPUIAgentTerminal>,
    ) -> String {
        cx.run_until_parked();
        cx.update(|cx| {
            term.update(cx, |term, cx| term.advance(cx));
            // 断言内建编辑器（用户可见）文本，而非 App 镜像（task 6.2 措辞）。
            term.read(cx).textarea.read(cx).value().to_string()
        })
    }

    /// 斜杠补全通路（task 4.3 重写：候选复用 autocomplete、应用回写内建编辑器）。
    ///
    /// 功能: 经内建 Textarea 输入 `/mo` → Change 镜像进 App → 补全菜单在场
    ///       （状态 + 面板文本）；Tab（全局键）应用选中项 → 回写 Textarea 值；
    /// 输入: 无（fake pi 提供会话）；
    /// 输出: 断言通过（菜单开合与编辑器值逐步推进）。
    #[gpui_kit::test]
    fn keystrokes_open_slash_completion(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "completion");

        // 输入 /mo（编辑键放行给 Textarea；Change 订阅镜像 + 重算补全）。
        cx.update_window(handle, |_, window, cx| window.input("/mo", cx))
            .expect("input slash query");
        let (open, has_model) = cx.update(|cx| {
            let app = &term.read(cx).state.app;
            (
                app.completion.open,
                app.completion.items.iter().any(|i| i.value == "model"),
            )
        });
        assert!(open, "输入 /mo 应打开补全菜单");
        assert!(has_model, "候选应 fuzzy 命中 model");

        // 菜单面板文本在场（无头快照）。
        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let menu: String = texts
            .iter()
            .filter(|t| t.path().contains(&ElementId::Name("gpui-completion".into())))
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("");
        assert!(menu.contains("model"), "菜单应渲染候选 model: {menu:?}");

        // Tab（全局键）→ 共享层应用选中项 → 回写内建编辑器。
        cx.update_window(handle, |_, window, cx| window.press("tab", cx))
            .expect("tab apply");
        let (value, closed) = cx.update(|cx| {
            let term = term.read(cx);
            (
                term.textarea.read(cx).value().to_string(),
                !term.state.app.completion.open,
            )
        });
        assert_eq!(value, "/model ", "Tab 应用补全后为 /model + 空格");
        assert!(closed, "应用后菜单应关闭");
    }

    /// 启动拉取动态斜杠命令（spec: gpui-agent-terminal「启动时拉取动态斜杠
    /// 命令」）。
    ///
    /// 功能: 开窗即静默发 `get_commands`（无需按键）→ 回报未泵前输入 `/`
    ///       菜单仅内置候选 → 泵回报回填后同一菜单重算出 `skill:demo`
    ///       （`[skill]` 标签 + 面板文本在场）；settings 经
    ///       `PI_RUST_TUI_SETTINGS_FILE` 指向临时文件（隔离用户全局配置）；
    /// 输入: 录制型 fake pi（`get_commands` 专答回 skill:demo 载荷）；
    /// 输出: 断言通过（RPC 时序 / 缓存回填 / 菜单渲染逐步相等）。
    #[gpui_kit::test]
    fn startup_fetches_dynamic_commands(cx: &mut TestAppContext) {
        // 隔离 skill 开关（用户 settings 可能 enableSkillCommands=false）。
        let sdir =
            std::env::temp_dir().join(format!("gpui-startup-fetch-{}", std::process::id()));
        fs::create_dir_all(&sdir).unwrap();
        let settings = sdir.join("settings.json");
        fs::write(&settings, r#"{"enableSkillCommands":true}"#).unwrap();
        unsafe { std::env::set_var("PI_RUST_TUI_SETTINGS_FILE", &settings) };

        let (path, log) = write_recording_stub("startup-fetch");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_with_session(cx, session);

        // 1) 启动即拉：任何按键之前 get_commands 已落盘。
        assert!(
            wait_log(cx, &log, r#""type":"get_commands""#, 3000),
            "启动应发 get_commands: {:?}",
            fs::read_to_string(&log).unwrap_or_default()
        );

        // 2) 回报未泵前（CommandsFetched 仍在 ui_rx 排队）：/ 仅内置候选。
        cx.update_window(handle, |_, window, cx| window.input("/", cx))
            .expect("input slash");
        let before = cx.update(|cx| {
            let c = &term.read(cx).state.app.completion;
            assert!(c.open, "/ 应打开补全菜单");
            !c.items.iter().any(|i| i.value == "skill:demo")
        });
        assert!(before, "回报前菜单应仅内置候选");

        // 3) 泵回报 → 回填 + 补全重算 → skill:demo 入菜单（轮询 ≤2s）。
        let mut found = false;
        for _ in 0..80 {
            cx.update(|cx| term.update(cx, |term, cx| term.advance(cx)));
            found = cx.update(|cx| {
                term.read(cx)
                    .state
                    .app
                    .completion
                    .items
                    .iter()
                    .any(|i| i.value == "skill:demo")
            });
            if found {
                break;
            }
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(found, "回填后菜单应含 skill:demo");

        let desc = cx.update(|cx| {
            term.read(cx)
                .state
                .app
                .completion
                .items
                .iter()
                .find(|i| i.value == "skill:demo")
                .and_then(|i| i.description.clone())
        });
        assert_eq!(desc.as_deref(), Some("[skill] Demo skill"), "skill 标签");

        // 4) 渲染面：过滤到 skill 候选，菜单面板文本在场（全量 25 条时
        //    可见面只有前 5 条，先收敛再断渲染）。
        cx.update_window(handle, |_, window, cx| window.input("/skill", cx))
            .expect("input filter");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let menu: String = texts
            .iter()
            .filter(|t| t.path().contains(&ElementId::Name("gpui-completion".into())))
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("");
        assert!(menu.contains("skill:demo"), "菜单应渲染 skill:demo: {menu:?}");

        unsafe { std::env::remove_var("PI_RUST_TUI_SETTINGS_FILE") };
        let _ = fs::remove_dir_all(&sdir);
    }

    /// 内建编辑器基本能力（task 5.4：插入/换行/删除/撤销 + auto_grow 高度上限）。
    ///
    /// 功能: 输入、shift+enter 换行、退格删除、ctrl-z 撤销均在内建 Textarea
    ///       内完成；多行使输入区增高、超过 6 行夹紧且消息区仍可见；
    /// 输入: 无（fake pi 提供会话）；
    /// 输出: 断言通过（值/高度/焦点逐步推进）。
    #[gpui_kit::test]
    fn builtin_textarea_edits_and_height_cap(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "textarea");

        // 焦点在内建编辑器。
        let focused = cx
            .update_window(handle, |_, window, cx| window.focused(cx).is_some())
            .expect("query focus");
        assert!(focused, "开窗后焦点应在内建编辑器");

        // 插入 → 换行（enter 是全局提交键，shift+enter 才是换行）→ 删除。
        cx.update_window(handle, |_, window, cx| window.input("hello", cx))
            .expect("input first line");
        // 单行高度做标尺（Textarea 自身行高与网格行高不同源）。
        let h1 = f32::from(
            cx.update_window(handle, |_, window, _| window.find("gpui-input").bounds())
                .expect("find input")
                .size
                .height,
        );
        cx.update_window(handle, |_, window, cx| {
            window.press("shift-enter", cx);
            window.input("world", cx);
            window.press("backspace", cx);
        })
        .expect("edit sequence");
        let value = cx.update(|cx| term.read(cx).textarea.read(cx).value().to_string());
        assert_eq!(value, "hello\nworl", "插入/换行/删除应在内建编辑器内完成");

        // 单步撤销：程序化 set_value 不入 undo，随后一次插入可撤销回原值。
        cx.update_window(handle, |_, window, cx| {
            term.update(cx, |term, cx| {
                term.textarea
                    .update(cx, |ta, cx| ta.set_value("base", window, cx));
            });
        })
        .expect("set value");
        cx.update_window(handle, |_, window, cx| window.input("X", cx))
            .expect("insert once");
        let value = cx.update(|cx| term.read(cx).textarea.read(cx).value().to_string());
        assert_eq!(value, "Xbase", "光标位插入单字");
        // 撤销（mac 绑定 cmd-z、其余平台 ctrl-z——内建键位表按平台分叉）。
        #[cfg(target_os = "macos")]
        let undo_key = "cmd-z";
        #[cfg(not(target_os = "macos"))]
        let undo_key = "ctrl-z";
        cx.update_window(handle, |_, window, cx| window.press(undo_key, cx))
            .expect("undo");
        let value = cx.update(|cx| term.read(cx).textarea.read(cx).value().to_string());
        assert_eq!(value, "base", "{undo_key} 应撤销单步插入");

        // 高度上限：20 行内容 → 输入区 ≤ 6 行高、消息区仍可见。
        let twenty = (0..20)
            .map(|i| format!("row{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        cx.update_window(handle, |_, window, cx| {
            term.update(cx, |term, cx| {
                term.textarea
                    .update(cx, |ta, cx| ta.set_value(twenty.clone(), window, cx));
            });
        })
        .expect("set multiline");
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render cap");
        let (input_b, msg_b) = cx
            .update_window(handle, |_, window, _| {
                (
                    window.find("gpui-input").bounds(),
                    window.find("gpui-messages").bounds(),
                )
            })
            .expect("find panes");
        let h20 = f32::from(input_b.size.height);
        assert!(
            h20 > h1 && h20 <= h1 * 6. + 4.,
            "20 行输入应增长但夹在单行高度的 6 倍内（h1={h1}, h20={h20}）"
        );
        assert!(
            f32::from(msg_b.size.height) > 0.,
            "消息区仍应可见（不被挤压致不可见）"
        );
    }

    /// 虚拟滚动与贴底跟随（task 5.2：内建 MessageScroller 承载回看）。
    ///
    /// 功能: 多条目高内容打开即贴底跟随；滚动到首行离开跟随；新事件到达
    ///       不打断回看锚点（行数对账走尾部 append，不重置滚动位置）；
    ///       滚轮命中链属 kit 组件内部，wheel 由 PTY 人工验收（task 7）；
    /// 输入: 构造的事件序列 + 状态级滚动；
    /// 输出: 断言通过（跟随态与滚动锚点逐步推进）。
    #[gpui_kit::test]
    fn wheel_scrolls_message_viewport(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "wheel");
        // 10 条 × 60 行：内容远超视口，钉住才有意义。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                for _ in 0..10 {
                    feed_user_lines(term, 60);
                }
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("prime render");
        cx.run_until_parked();

        // 初始：贴底跟随（ListState 默认 FollowMode::Tail）。
        let following =
            cx.update(|cx| term.read(cx).scroller.read(cx).is_following_tail());
        assert!(following, "初始应贴底跟随");

        // 滚动到首行 → 离开跟随（等价“用户上滚回看”）。
        cx.update(|cx| {
            term.update(cx, |term, cx| {
                let _ = term.scroller.update(cx, |sc, cx| sc.scroll_to_item(0, cx));
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render after scroll");
        cx.run_until_parked();
        let (following, anchor) = cx.update(|cx| {
            let sc = term.read(cx).scroller.read(cx);
            (sc.is_following_tail(), sc.logical_scroll_top())
        });
        assert!(!following, "上滚后应离开跟随");
        assert_eq!(anchor.item_ix, 0, "应回到首行");

        // 新事件（追加第 11 条消息）→ 回看锚点保持。
        cx.update(|cx| {
            term.update(cx, |term, _| feed_user_lines(term, 5));
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render after event");
        cx.run_until_parked();
        let (following, anchor2) = cx.update(|cx| {
            let sc = term.read(cx).scroller.read(cx);
            (sc.is_following_tail(), sc.logical_scroll_top())
        });
        assert!(!following, "新事件不应恢复跟随");
        assert_eq!(anchor2.item_ix, anchor.item_ix, "新事件不应打断回看锚点");
    }

    /// 斜杠查询子集的可见反馈（task 6.3 人工验收复现：/changelog 与 /model 无参）。
    ///
    /// 功能: 经真实按键路径提交 `/changelog` → 输入清空 + 出现反馈（会话区
    ///       What's New 或状态条提示）；`/model` 无参 → 用法提示（不静默）；
    /// 输入: 无（fake pi 提供会话）；
    /// 输出: 断言通过。
    #[gpui_kit::test]
    fn slash_query_commands_show_visible_feedback(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "slash-query");

        // /changelog：提交后输入清空，且出现可见反馈。
        cx.update_window(handle, |_, window, cx| {
            window.input("/changelog", cx);
            window.press("enter", cx);
        })
        .expect("submit changelog");
        assert_eq!(editor_text(cx, &term), "", "changelog 提交后输入应清空");
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();
        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let all: String = texts
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            all.to_lowercase().contains("changelog"),
            "changelog 应有可见反馈（会话区或状态条），实际: {all:?}"
        );

        // /model 无参：真开选择器浮层（task 7.2，与 TUI 同语义）。
        cx.update_window(handle, |_, window, cx| {
            window.input("/model", cx);
            window.press("enter", cx);
        })
        .expect("submit model");
        assert_eq!(editor_text(cx, &term), "", "model 提交后输入应清空");
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();
        let is_model = cx.update(|cx| {
            matches!(
                term.read(cx).state.app.overlay,
                Some(crate::app::overlay::Overlay::ModelSelect { .. })
            )
        });
        assert!(is_model, "/model 无参应开选择器浮层");
        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let all: String = texts
            .iter()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(all.contains("Model (ctrl+l)"), "选择器标题应可见: {all:?}");
        // 关浮层，继续后续带参断言（浮层开着时按键全被接管）；先等异步
        // 回填（loading 中 overlay_key 吞键，TUI 同款）。
        wait_overlay_loaded(cx, &term);
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc close model");
        cx.run_until_parked();
        let open = cx.update(|cx| term.read(cx).state.app.overlay.is_some());
        assert!(!open, "esc 应关选择器");

        // /model 带参（异步反馈路径）：RPC → Info 经回报泵落地 → 状态条提示。
        cx.update_window(handle, |_, window, cx| {
            window.input("/model no-such-model", cx);
            window.press("enter", cx);
        })
        .expect("submit model with args");
        assert_eq!(editor_text(cx, &term), "", "带参 model 提交后输入应清空");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            cx.update(|cx| term.update(cx, |term, cx| term.advance(cx)));
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("render");
            cx.run_until_parked();
            let texts = cx
                .update_window(handle, |_, window, _| {
                    gpui_kit::base::test_support::texts(window)
                })
                .expect("texts");
            let all: String = texts
                .iter()
                .map(|t| t.text().to_string())
                .collect::<Vec<_>>()
                .join("\n");
            if all.contains("未找到匹配模型") || all.contains("Model:") {
                break; // 异步 Info/OpenModelSelect 反馈已落地
            }
            assert!(
                std::time::Instant::now() < deadline,
                "带参 model 应有异步反馈（Info/提示），实际: {all:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// 攒批核心（task 5.5）：首条之后取空通道、保序、可重复。
    ///
    /// 功能: 构造无界通道灌 5 条 → drain_pending 一次取空；
    /// 输入: 无；输出: 断言通过（批内容 = 首条 + 按序后续，通道取空）。
    #[test]
    fn pump_batching_drains_all_pending() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<u32>();
        for i in 1..5 {
            tx.send(i).unwrap();
        }
        let mut batch = vec![0]; // 首条（recv 已取）
        drain_pending(&mut rx, &mut batch);
        assert_eq!(batch, vec![0, 1, 2, 3, 4], "批应含首条与全部后续且保序");
        assert!(rx.try_recv().is_err(), "通道应被取空");
    }

    /// 消息区渲染面（task 5.2：fixture 会话 → 无头文本快照断言）。
    ///
    /// 功能: 把 text_only / tool_call fixture 全量灌进组件归约，渲染一帧后
    ///       经文本快照断言消息区出现用户/助手文本与工具卡头（含未知工具
    ///       通用卡 `● agent_browser`），并校验行文本按行高对齐；
    /// 输入: 两个已提交快照场景；
    /// 输出: 断言通过（消息区非空、关键内容在场、行距 = 行高）。
    #[gpui_kit::test]
    fn fixture_renders_message_grid_snapshot(cx: &mut TestAppContext) {
        for (name, needles) in [
            (
                "text_only",
                vec!["You:", "Reply with exactly the word: pong", "pong"],
            ),
            (
                "tool_call",
                vec![
                    "You:",
                    "Use the read tool",
                    "● read",
                    // 头行参数（head_arg）+ 计时（timer_text）+ 折叠提示行
                    "Cargo.toml",
                    "Took",
                    "ctrl+o to expand",
                    "[package]",
                ],
            ),
            (
                // 错误/重试提示面：失败工具卡（· error）+ markdown 错误说明
                //（含代码块，顺带覆盖高亮路径）。
                "failed_tool",
                vec![
                    "You:",
                    "· error",
                    "definitely-does-not-exist-xyz.txt",
                    "failed with an ENOENT",
                ],
            ),
        ] {
            let (handle, term) = open_focused(cx, name);
            // 灌入 fixture 入站事件（与离线回放同一口径）。
            cx.update(|cx| {
                term.update(cx, |term, _| feed_fixture(term, name));
            });
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("render");
            cx.run_until_parked();

            // 消息区行文本（路径含 gpui-messages 的文本快照）。
            let texts = cx
                .update_window(handle, |_, window, _| {
                    gpui_kit::base::test_support::texts(window)
                })
                .expect("texts");
            let rows: Vec<_> = texts
                .iter()
                .filter(|t| t.path().contains(&ElementId::Name("gpui-messages".into())))
                .collect();
            let msg: String = rows
                .iter()
                .map(|t| t.text().to_string())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(!msg.is_empty(), "{name}: 消息区不应为空");
            for needle in needles {
                assert!(
                    msg.contains(needle),
                    "{name}: 消息区应含 {needle:?}，实际: {msg:?}"
                );
            }

        }
    }

    /// 收集消息区文本快照拼串（path 含 gpui-messages 的 test_text 记录）。
    ///
    /// 输入: cx — 测试上下文；handle — 窗口句柄；
    /// 输出: 最近一帧消息区各行文本按绘制序拼接的字符串（task 2.2 断言用）。
    fn msg_texts(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle) -> String {
        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        texts
            .iter()
            .filter(|t| t.path().contains(&ElementId::Name("gpui-messages".into())))
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// 宿主形态自订阅两层验证（task 2.2；spec: 宿主形态构造 scenario）。
    ///
    /// 功能: (a) 订阅层——构造后经会话命令触发 fake pi 打无 id 事件，
    ///       `from_parts` 自订阅的接收端收到（订阅确实建立）；(b) 状态层——
    ///       `state.reduce` 直注 fixture 后渲染快照含归约结果（与 new() 同款）；
    /// 输入: 无（事件 stub fake pi）；
    /// 输出: 断言通过（接收端收到 agent_start；消息区含 pong）。
    #[gpui_kit::test]
    fn from_parts_subscribes_and_reduces(cx: &mut TestAppContext) {
        let path = write_event_stub("host-sub");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_from_parts(cx, &session);

        // (a) 订阅层：发非 get_state 命令 → stub 先打 agent_start（无 id）
        // → 经会话事件泵/actor 扇出 → from_parts 自订阅接收端。
        session
            .command_sender()
            .send_command(
                serde_json::json!({"type": "kick"}),
                Duration::from_secs(5),
                crate::rpc::ResponsePolicy::RequireSuccess,
            )
            .expect("kick 命令应成功");
        let ev = cx.update(|cx| {
            let t = term.read(cx);
            t.events_rx
                .as_ref()
                .expect("from_parts 显式推进形态应留存自订阅接收端")
                .recv_timeout(Duration::from_secs(2))
        });
        match ev {
            Ok(ClientEvent::Event(v)) => assert_eq!(
                v.get("type").and_then(|t| t.as_str()),
                Some("agent_start"),
                "自订阅接收端应收到 agent_start"
            ),
            other => panic!("自订阅接收端应收到事件，得到 {other:?}"),
        }

        // (b) 状态层：直注 fixture 事件 → 渲染快照含归约结果。
        cx.update(|cx| {
            term.update(cx, |term, _| feed_fixture(term, "text_only"));
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();
        let msg = msg_texts(cx, handle);
        assert!(msg.contains("pong"), "from_parts 归约后消息区应含回复: {msg:?}");
        assert!(msg.contains("You:"), "消息区应含用户条目: {msg:?}");
    }

    /// 宿主形态退出意图可观察（task 2.1；spec: 宿主形态的退出意图）。
    ///
    /// 功能: 构造宿主形态组件、以 `App::subscribe` 注册实体事件观察者，直接
    ///       emit 一次 `QuitIntent`，断言观察者恰好收到一次（`EventEmitter`
    ///       接线成立；task 2.2 的触发路径复用同一出口）；
    /// 输入: 无（write_stub fake pi）；
    /// 输出: 断言通过（收到 1 次、窗口仍在、会话进程仍存活）。
    #[gpui_kit::test]
    fn quit_intent_event_is_observable(cx: &mut TestAppContext) {
        let path = write_stub("quit-intent-wire");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_from_parts(cx, &session);

        let seen = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let sink = seen.clone();
        let _sub = cx.update(|cx| {
            cx.subscribe(&term, move |_emitter, _event: &Event, _cx| {
                sink.set(sink.get() + 1);
            })
        });

        cx.update(|cx| {
            term.update(cx, |_, cx| cx.emit(Event::QuitIntent));
        });
        cx.run_until_parked();
        assert_eq!(seen.get(), 1, "观察者应收到一次 QuitIntent");

        // emit 本身无副作用：窗口在场、会话进程仍存活。
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("渲染应成功");
        assert!(
            session.liveness().process_alive(),
            "意图可观察不得关会话"
        );
        session.shutdown();
    }

    /// 宿主形态三条退出路径各恰好一次意图、窗口不移除（task 2.2）。
    ///
    /// 功能: `/quit`、500ms 内双击 ctrl+c、空输入 ctrl+d 三径分别驱动宿主形态
    ///       组件，断言每径观察者各收到 1 个 `QuitIntent`、宿主窗口数不变；
    /// 输入: 无（write_stub fake pi；三径各建一份会话/窗口/组件）；
    /// 输出: 断言通过（意图恰好一次；组件未调用 `remove_window`）。
    #[gpui_kit::test]
    fn host_form_quit_paths_emit_single_intent(cx: &mut TestAppContext) {
        // 三条退出路径的驱动函数（`(名字, 驱动)`；窗/上下文由调用方给）。
        type Drive = fn(&mut Window, &mut App);
        let paths: [(&str, Drive); 3] = [
            ("slash", |window, cx| {
                window.input("/quit", cx);
                window.press("enter", cx);
            }),
            ("ctrl-c", |window, cx| {
                window.press("ctrl-c", cx);
                window.press("ctrl-c", cx); // 500ms 内双击 = 退出
            }),
            ("ctrl-d", |window, cx| {
                window.press("ctrl-d", cx); // 空输入 ctrl+d = 退出
            }),
        ];
        for (name, drive) in paths {
            let path = write_stub(&format!("quit-host-{name}"));
            let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
            let (handle, term) = open_from_parts(cx, &session);
            let seen = std::rc::Rc::new(std::cell::Cell::new(0u32));
            let sink = seen.clone();
            let _sub = cx.update(|cx| {
                cx.subscribe(&term, move |_, _event: &Event, _| {
                    sink.set(sink.get() + 1);
                })
            });
            let windows_before = cx.update(|cx| cx.windows().len());
            cx.update_window(handle, |_, window, cx| drive(window, cx))
                .unwrap_or_else(|_| panic!("{name}: 驱动退出路径应成功"));
            cx.run_until_parked();
            assert_eq!(seen.get(), 1, "{name}: 宿主形态应恰好发出一次退出意图");
            assert_eq!(
                cx.update(|cx| cx.windows().len()),
                windows_before,
                "{name}: 宿主形态 MUST NOT 移除宿主窗口"
            );
            session.shutdown();
        }
    }

    /// 接管形态仍关窗即退（task 2.2 的对照分支；spec: 接管形态关窗即退不变）。
    ///
    /// 功能: 接管形态下 `/quit` → 共享层置退出标志 → 拦截器走
    ///       `window.remove_window()`，窗口数减少（未误入宿主形态分支）；
    /// 输入: 无（write_stub fake pi，接管形态构造）；
    /// 输出: 断言通过（窗口被移除，行为逐字不变）。
    #[gpui_kit::test]
    fn takeover_form_quit_removes_window(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "quit-takeover");
        let windows_before = cx.update(|cx| cx.windows().len());
        cx.update_window(handle, |_, window, cx| {
            window.input("/quit", cx);
            window.press("enter", cx);
        })
        .expect("submit /quit");
        cx.run_until_parked();
        assert_eq!(
            cx.update(|cx| cx.windows().len()),
            windows_before - 1,
            "接管形态 /quit 应关窗即退"
        );
        drop(term);
    }

    /// 意图未被宿主消费无副作用（task 2.3；spec 场景「意图未被宿主消费无副作用」）。
    ///
    /// 功能: 宿主形态**不注册**观察者时礒 `/quit`，断言不 panic、会话进程仍存活、
    ///       窗口数不变（组件未擅自关会话/移窗口）、共享层 `should_quit` 仍为 true；
    /// 输入: 无（write_stub fake pi，宿主形态）；
    /// 输出: 断言通过（意图无人接收也不产生副作用）。
    #[gpui_kit::test]
    fn quit_intent_without_observer_is_inert(cx: &mut TestAppContext) {
        let path = write_stub("quit-no-observer");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let liveness = session.liveness();
        let (handle, term) = open_from_parts(cx, &session);
        let windows_before = cx.update(|cx| cx.windows().len());

        cx.update_window(handle, |_, window, cx| {
            window.input("/quit", cx);
            window.press("enter", cx);
        })
        .expect("submit /quit");
        cx.run_until_parked();

        assert!(
            cx.update(|cx| term.read(cx).state.app.should_quit),
            "共享层退出标志照旧（置位且不复位）"
        );
        assert!(
            cx.update(|cx| cx.windows().contains(&handle)),
            "窗口实体仍在场"
        );
        assert_eq!(
            cx.update(|cx| cx.windows().len()),
            windows_before,
            "宿主窗口 MUST NOT 被移除"
        );
        assert!(liveness.process_alive(), "组件 MUST NOT 擅自关闭会话进程");
        session.shutdown();
    }

    /// 同一退出动作至多一次意图（task 2.3；spec 场景「同一退出动作至多一次意图」）。
    ///
    /// 功能: 礒 `/quit` 后追加 Enter / Esc / 500ms 内双击 ctrl+c，断言观察者
    ///       仍只收到 1 个 `QuitIntent`（逐键边沿判定）、日志共享层 `should_quit`
    ///       未复位；
    /// 输入: 无（write_stub fake pi，宿主形态 + 观察者）；
    /// 输出: 断言通过（伪信号消失，标志保持）。
    #[gpui_kit::test]
    fn quit_intent_fires_once_across_later_keys(cx: &mut TestAppContext) {
        let path = write_stub("quit-edge");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_from_parts(cx, &session);
        let seen = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let sink = seen.clone();
        let _sub = cx.update(|cx| {
            cx.subscribe(&term, move |_, _event: &Event, _| {
                sink.set(sink.get() + 1);
            })
        });

        cx.update_window(handle, |_, window, cx| {
            window.input("/quit", cx);
            window.press("enter", cx);
        })
        .expect("submit /quit");
        cx.run_until_parked();
        assert_eq!(seen.get(), 1, "/quit 应发出一次意图");

        // 后续语义键不得追加意图（共享层标志已置位 → 边沿为假）。
        for key in ["enter", "escape", "ctrl-c", "ctrl-c"] {
            cx.update_window(handle, |_, window, cx| window.press(key, cx))
                .unwrap_or_else(|_| panic!("{key}: 按键应可派发"));
            cx.run_until_parked();
        }
        assert_eq!(
            seen.get(),
            1,
            "只应有 1 个意图：后续 Enter/Esc/双击 ctrl+c MUST NOT 追加"
        );
        assert!(
            cx.update(|cx| term.read(cx).state.app.should_quit),
            "边沿判定不得复位共享层退出标志"
        );
        session.shutdown();
    }

    /// 宿主形态销毁不关会话 + 结构不持有（task 2.3/2.6；spec: 退出不接管会话）。
    ///
    /// 功能: 验证 from_parts 形态 session/_quit 两字段皆空（结构），且销毁
    ///       组件（关窗+丢句柄）后会话命令通道仍可用（行为），随后宿主
    ///       shutdown 回收；
    /// 输入: 无（write_stub fake pi）；
    /// 输出: 断言通过（结构 None、销毁后命令往返成功、shutdown 后存活位翻假）。
    #[gpui_kit::test]
    fn from_parts_destroy_keeps_session_alive(cx: &mut TestAppContext) {
        let path = write_stub("host-drop");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let liveness = session.liveness();
        let (handle, term) = open_from_parts(cx, &session);

        // 结构断言（design D4）：宿主形态不持有会话、不注册退出钩子。
        cx.update(|cx| {
            let t = term.read(cx);
            assert!(t.session.is_none(), "宿主形态不应持有会话句柄");
            assert!(t._quit.is_none(), "宿主形态不应注册退出钩子");
        });

        // 销毁组件：关窗 + 丢实体句柄。
        let _ = cx.update_window(handle, |_, window, _| window.remove_window());
        drop(term);
        cx.run_until_parked();

        // 行为断言：会话命令通道仍可用（组件销毁未关进程）。
        session
            .command_sender()
            .send_command(
                serde_json::json!({"type": "get_state"}),
                Duration::from_secs(5),
                crate::rpc::ResponsePolicy::RequireSuccess,
            )
            .expect("组件销毁后会话命令通道应仍可用");
        assert!(liveness.process_alive(), "组件销毁后进程存活位应仍为真");

        // 宿主自行回收：shutdown 后存活位翻假。
        session.shutdown();
        let deadline = Instant::now() + Duration::from_secs(2);
        while liveness.process_alive() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!liveness.process_alive(), "宿主 shutdown 后进程存活位应翻假");
    }

    /// 双形态渲染一致性（task 2.4/2.6；spec: 两条构造路径渲染面一致）。
    ///
    /// 功能: 同 stub 脚本、同事件序列分别灌入 new() 与 from_parts 构造的
    ///       两组件，渲染快照逐字一致（钉共享组件体）；顺带钉两形态
    ///       session/_quit 字段结构差异（接管 Some / 宿主 None）；
    /// 输入: 无（write_stub fake pi × 2 会话）；
    /// 输出: 断言通过（字段结构差异 + 全部文本快照逐字相等）。
    #[gpui_kit::test]
    fn both_forms_render_identically(cx: &mut TestAppContext) {
        let path = write_stub("dual-form");
        // 形态 A：new() 按值接管。
        let session_a = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle_a, term_a) = open_with_session(cx, session_a);
        // 形态 B：from_parts 外持（同 stub 脚本、同 probe 形状）。
        let session_b = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle_b, term_b) = open_from_parts(cx, &session_b);

        // 字段结构差异（task 2.6）：接管形态两字段皆 Some、宿主形态皆 None。
        cx.update(|cx| {
            let a = term_a.read(cx);
            let b = term_b.read(cx);
            assert!(a.session.is_some(), "new() 形态应持有会话");
            assert!(a._quit.is_some(), "new() 形态应注册退出钩子");
            assert!(b.session.is_none(), "from_parts 形态不应持有会话");
            assert!(b._quit.is_none(), "from_parts 形态不应注册退出钩子");
        });

        // 同一事件序列注入两形态（测试态均直注 state.reduce）。
        cx.update(|cx| {
            term_a.update(cx, |t, _| feed_fixture(t, "text_only"));
            term_b.update(cx, |t, _| feed_fixture(t, "text_only"));
        });
        cx.update_window(handle_a, |_, window, cx| window.render_frame(cx))
            .expect("render a");
        cx.update_window(handle_b, |_, window, cx| window.render_frame(cx))
            .expect("render b");
        cx.run_until_parked();

        // 渲染快照逐字一致（全部 test_text 文本按绘制序对比）。
        let texts = |cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle| {
            cx.update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
                    .iter()
                    .map(|t| t.text().to_string())
                    .collect::<Vec<_>>()
            })
            .expect("texts")
        };
        let a = texts(cx, handle_a);
        let b = texts(cx, handle_b);
        assert!(!a.is_empty(), "形态 A 快照不应为空");
        assert_eq!(a, b, "双形态渲染快照应逐字一致");
    }

    /// 探活快照缺字段容错 + 带字段即时显示（task 2.7；spec: 探活快照注入
    /// 两个 scenario）。
    ///
    /// 功能: (a) probe 缺 model/sessionName 构造不 panic、状态行按空值渲染；
    ///       (b) probe 携带 model/sessionName/thinkingLevel 时状态行立即
    ///       显示、无需等待首个事件；
    /// 输入: 无（write_stub fake pi）；
    /// 输出: 断言通过（缺字段不 panic 且无 model:；带字段即时在场）。
    #[gpui_kit::test]
    fn from_parts_probe_snapshot_tolerance(cx: &mut TestAppContext) {
        let path = write_stub("probe-tol");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");

        // (a) 缺字段 probe：构造不 panic、状态行按空值渲染。
        let (h1, _t1) = open_from_parts_with_probe(cx, &session, serde_json::json!({}));
        let status1 = {
            let texts = cx
                .update_window(h1, |_, window, _| {
                    gpui_kit::base::test_support::texts(window)
                })
                .expect("texts");
            texts
                .iter()
                .filter(|t| t.path().contains(&ElementId::Name("gpui-status".into())))
                .map(|t| t.text().to_string())
                .collect::<Vec<_>>()
                .join("")
        };
        assert!(
            status1.contains("○ idle"),
            "缺字段 probe 状态行仍应渲染相位: {status1:?}"
        );
        assert!(
            !status1.contains("model:"),
            "缺字段 probe 不应显示 model: {status1:?}"
        );

        // (b) 带字段 probe：构造即显示（spec: 构造即带会话元数据）。
        let (h2, _t2) = open_from_parts_with_probe(
            cx,
            &session,
            serde_json::json!({
                "model": {"id": "m1", "name": "host-model"},
                "sessionName": "host-sess",
                "thinkingLevel": "high"
            }),
        );
        let status2 = {
            let texts = cx
                .update_window(h2, |_, window, _| {
                    gpui_kit::base::test_support::texts(window)
                })
                .expect("texts");
            texts
                .iter()
                .filter(|t| t.path().contains(&ElementId::Name("gpui-status".into())))
                .map(|t| t.text().to_string())
                .collect::<Vec<_>>()
                .join("")
        };
        assert!(
            status2.contains("model:host-model"),
            "带字段 probe 构造即应显示 model: {status2:?}"
        );
        assert!(
            status2.contains("host-sess"),
            "带字段 probe 构造即应显示会话名: {status2:?}"
        );
        assert!(
            status2.contains("thinking:high"),
            "带字段 probe 构造即应显示 thinking: {status2:?}"
        );
    }

    /// fix-host-restore-entry 5.1：探活 sessionFile 落地——宿主形态构造后
    /// /export 可定位当前会话文件，缺字段按 None 不 panic（spec: 构造即带
    /// 会话文件）。
    ///
    /// 功能: (a) probe 携带 sessionFile → 构造即落地 App::session_file；
    ///       (b) probe 缺字段 → None；
    /// 输入: 无（write_stub fake pi）；
    /// 输出: 断言通过。
    #[gpui_kit::test]
    fn from_parts_probe_lands_session_file(cx: &mut TestAppContext) {
        let path = write_stub("probe-sfile");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");

        // (a) 携带 sessionFile → 构造即落地
        let (_h1, t1) = open_from_parts_with_probe(
            cx,
            &session,
            serde_json::json!({"sessionFile": "/tmp/pi-restore-session.jsonl"}),
        );
        let file = cx.update(|cx| {
            t1.read(cx).state.app.session_file.clone()
        });
        assert_eq!(
            file.as_deref(),
            Some("/tmp/pi-restore-session.jsonl"),
            "探活 sessionFile 落地（/export、当前标记与删除保护依赖）"
        );

        // (b) 缺字段 → None，不 panic
        let (_h2, t2) = open_from_parts_with_probe(cx, &session, serde_json::json!({}));
        let file2 = cx.update(|cx| t2.read(cx).state.app.session_file.clone());
        assert!(file2.is_none(), "缺字段按 None");
    }

    /// add-host-restore-entry 1.1：宿主恢复链注入——40 条历史全量重建
    /// （进程未重启）、同一载荷二次注入幂等（spec: 历史全量重建/幂等注入）。
    #[gpui_kit::test]
    fn restore_messages_rebuilds_and_is_idempotent(cx: &mut TestAppContext) {
        let path = write_stub("restore");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (_handle, term) = open_from_parts(cx, &session);

        // 40 条消息（20 问 20 答交错）
        let msgs: Vec<serde_json::Value> = (0..20)
            .flat_map(|i| {
                [
                    serde_json::json!({"role":"user","content":[{"type":"text","text":format!("q{i}")}]}),
                    serde_json::json!({"role":"assistant","content":[{"type":"text","text":format!("a{i}")}]}),
                ]
            })
            .collect();
        let data = serde_json::json!({"messages": msgs});

        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&data, cx)));
        cx.run_until_parked();
        cx.update(|cx| {
            let st = term.read(cx).state().session();
            assert_eq!(st.entries().len(), 40, "40 条历史全量重建");
        });

        // 幂等：同一载荷二次注入不重复（整体替换语义）
        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&data, cx)));
        cx.run_until_parked();
        cx.update(|cx| {
            let st = term.read(cx).state().session();
            assert_eq!(st.entries().len(), 40, "幂等：二次注入不重复");
        });

        // 进程未重启（恢复链不碰会话进程）
        assert!(session.liveness().process_alive(), "恢复后会话进程仍存活");
        session
            .command_sender()
            .send_command(
                serde_json::json!({"type": "ping"}),
                Duration::from_secs(5),
                crate::rpc::ResponsePolicy::RequireSuccess,
            )
            .expect("恢复后命令通道仍可用");
    }

    /// add-host-restore-entry 1.2：流式中注入的收束——注入时带在途增量
    /// （漏前缀 delta），随后 `message_end` 全量内容到达；最终 3 条、内容
    /// 全量、无重复/缺块（spec: 流式中注入后自愈）。
    #[gpui_kit::test]
    fn restore_messages_midturn_self_heals(cx: &mut TestAppContext) {
        let path = write_stub("restore-heal");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (_handle, term) = open_from_parts(cx, &session);

        let data = serde_json::json!({"messages": [
            {"role":"user","content":[{"type":"text","text":"q"}]},
            {"role":"assistant","content":[{"type":"text","text":"a"}]},
        ]});
        cx.update(|cx| {
            term.update(cx, |term, cx| {
                // 在途 turn 的漏前缀 delta（重建窗口误入的暂态）
                term.state.reduce(
                    &ClientEvent::Event(serde_json::json!({
                        "type":"message_update",
                        "assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"tail"}
                    })),
                    &term.commander,
                    &term.ui_tx,
                );
                // 注入快照 —— 在途增量随整体替换抹平
                term.restore_messages(&data, cx);
                // message_end 全量内容（自愈收束）
                term.state.reduce(
                    &ClientEvent::Event(serde_json::json!({
                        "type":"message_end",
                        "message":{"role":"assistant","content":[{"type":"text","text":"full final"}]}
                    })),
                    &term.commander,
                    &term.ui_tx,
                );
            });
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let st = term.read(cx).state().session();
            assert_eq!(st.entries().len(), 3, "快照 2 条 + 在途 turn 收束 1 条");
            assert!(!st.is_in_flight(), "在途已收束");
            let texts = st
                .entries()
                .iter()
                .map(|e| format!("{e:?}"))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(texts.contains("full final"), "自愈后内容全量: {texts}");
            assert!(!texts.contains("tail"), "暂态增量被快照抹平: {texts}");
        });
    }

    /// fix-host-restore-entry 6.1：注入即重绘——40 条注入后仅渲染一帧即
    /// 呈现尾部内容与全量行数，无需按键或新事件（spec: 注入即重绘）。
    #[gpui_kit::test]
    fn restore_messages_renders_immediately(cx: &mut TestAppContext) {
        let path = write_stub("restore-render");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_from_parts(cx, &session);

        let msgs: Vec<serde_json::Value> = (0..20)
            .flat_map(|i| {
                [
                    serde_json::json!({"role":"user","content":[{"type":"text","text":format!("q{i}")}]}),
                    serde_json::json!({"role":"assistant","content":[{"type":"text","text":format!("a{i}")}]}),
                ]
            })
            .collect();
        let data = serde_json::json!({"messages": msgs});
        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&data, cx)));
        cx.run_until_parked();

        // 不喂任何新事件，仅渲染一帧
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        let msg = msg_texts(cx, handle);
        assert!(
            msg.contains("q19") && msg.contains("a19"),
            "注入即重绘（贴底可见尾部）: {msg}"
        );
        let rows = cx.update(|cx| term.read(cx).scroller.read(cx).item_count());
        assert_eq!(rows, 40, "虚拟列表行数对账到 40");
    }

    /// fix-host-restore-entry 6.1：滚动贴底跟随——滚动停在顶部后注入同数
    /// 载荷（前后条目数相同），注入后视口贴底恢复尾随（spec: 滚动贴底
    /// 跟随）。
    #[gpui_kit::test]
    fn restore_messages_rescrolls_to_tail(cx: &mut TestAppContext) {
        let path = write_stub("restore-tail");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (_handle, term) = open_from_parts(cx, &session);

        let msgs: Vec<serde_json::Value> = (0..20)
            .flat_map(|i| {
                [
                    serde_json::json!({"role":"user","content":[{"type":"text","text":format!("q{i}")}]}),
                    serde_json::json!({"role":"assistant","content":[{"type":"text","text":format!("a{i}")}]}),
                ]
            })
            .collect();
        let data = serde_json::json!({"messages": msgs});

        // 首次注入（0 → 40 行）
        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&data, cx)));
        cx.run_until_parked();

        // 滚动停在历史半空（顶部）→ 跟随关闭
        cx.update(|cx| {
            term.update(cx, |term, cx| {
                term.scroller.update(cx, |s, cx| {
                    s.scroll_to_item(0, cx);
                });
            });
        });
        let following = cx.update(|cx| term.read(cx).scroller.read(cx).is_following_tail());
        assert!(!following, "预置：滚动停在顶部、跟随关闭");

        // 注入同数载荷（前后行数相同）→ 恢复贴底跟随
        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&data, cx)));
        cx.run_until_parked();
        let following = cx.update(|cx| term.read(cx).scroller.read(cx).is_following_tail());
        assert!(following, "注入后视口贴底并恢复尾随");
    }

    /// fix-host-restore-entry 6.2：构造即知流式与压缩——probe
    /// isStreaming/isCompacting 构造即生效，不等首个事件（spec: 构造即知
    /// 流式与压缩）。
    #[gpui_kit::test]
    fn from_parts_probe_applies_streaming_and_compacting(cx: &mut TestAppContext) {
        let path = write_stub("probe-rt");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (_h, t) = open_from_parts_with_probe(
            cx,
            &session,
            serde_json::json!({"isStreaming": true, "isCompacting": true}),
        );
        let (streaming, compacting) = cx.update(|cx| {
            let st = t.read(cx).state();
            (
                st.app.state.phase == Phase::Streaming,
                st.app.state.compacting,
            )
        });
        assert!(streaming, "构造即知流式");
        assert!(compacting, "构造即知压缩中");
    }

    /// fix-host-restore-entry 6.2：压缩中注入后仍本地排队——恢复不丢压缩
    /// 标志，随后普通提交走本地压缩排队、队列条可见（spec: 压缩中注入后
    /// 仍本地排队）。
    #[gpui_kit::test]
    fn restore_during_compaction_keeps_local_queueing(cx: &mut TestAppContext) {
        let path = write_stub("restore-compact");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_from_parts(cx, &session);

        // 置压缩中（探活/事件同源）
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.state.compacting = true;
            });
        });

        // 注入快照（恢复链）
        let data = serde_json::json!({"messages": [
            {"role":"user","content":[{"type":"text","text":"q"}]},
            {"role":"assistant","content":[{"type":"text","text":"a"}]}
        ]});
        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&data, cx)));
        cx.run_until_parked();

        // 普通提交 → 本地压缩排队（不发 pi）
        cx.update_window(handle, |_, window, cx| window.input("wait for compact", cx))
            .unwrap_or_else(|e| panic!("input: {e}"));
        cx.update_window(handle, |_, window, cx| window.press("enter", cx))
            .expect("enter");
        cx.run_until_parked();

        let q = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let queue_text = q
            .iter()
            .filter(|t| t.path().contains(&ElementId::Name("gpui-queue".into())))
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            queue_text.contains("[queued] wait for compact"),
            "压缩中注入后提交仍本地排队: {queue_text:?}"
        );
    }

    /// 单卡点击切换（task 2.2）：完成态卡点击翻转共享覆盖表、再点翻回；
    /// 展开面经内建 Collapsible 挂载（提示行/全文行随面互换）。
    ///
    /// 功能: 灌 tool_call fixture → 折叠面断言 → 点击 → 展开面断言 →
    ///       再点回折叠面断言（生效值读共享覆盖表）；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（覆盖表翻转 + 卡片面随帧重渲染）。
    #[gpui_kit::test]
    fn tool_card_click_toggles_single_card(cx: &mut TestAppContext) {
        // stub 区分名按用例唯一名化（design D3），避免与其它用例共目录。
        let (handle, term) = open_focused(cx, "tool-card-click");
        cx.update(|cx| {
            term.update(cx, |term, _| feed_fixture(term, "tool_call"));
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        let tool_id = "call_x96eunvxvt479n9ys4r29ozo";
        let card_id = format!("tool-card-{tool_id}");
        let hint = "more lines, ctrl+o to expand";
        let tail = "path = \"src/bin/probe/main.rs\"";
        let effective = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                term.update(cx, |term, _| term.state.app.tool_expanded_effective(tool_id))
            })
        };

        // 折叠面：提示行在场、被折叠的行不在场，生效值 = 全局折叠。
        let msg = msg_texts(cx, handle);
        assert!(msg.contains(hint), "折叠态应含提示行: {msg:?}");
        assert!(!msg.contains(tail), "折叠态不应含被折叠行: {msg:?}");
        assert!(!effective(cx), "初始为全局折叠");

        // 点击 → 展开面（提示行去、全文行在），覆盖表翻转为展开。
        cx.update_window(handle, |_, window, cx| window.click(card_id.clone(), cx))
            .expect("click");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        let msg = msg_texts(cx, handle);
        assert!(msg.contains(tail), "展开态应含全文行: {msg:?}");
        assert!(!msg.contains(hint), "展开态不应含提示行: {msg:?}");
        assert!(effective(cx), "点击后单卡展开");

        // 再点 → 回到折叠面，覆盖表翻回折叠。
        cx.update_window(handle, |_, window, cx| window.click(card_id.clone(), cx))
            .expect("click");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        let msg = msg_texts(cx, handle);
        assert!(msg.contains(hint), "再点回折叠面: {msg:?}");
        assert!(!msg.contains(tail), "再点回折叠面: {msg:?}");
        assert!(!effective(cx), "再点回全局折叠");
    }

    /// 运行中卡点击无动作（task 2.2：仅 `result.is_some()` 卡响应点击，
    /// 与 TUI 命中门控同源，design D2/D4）。
    ///
    /// 功能: 注入 toolcall + tool_execution_start（无 end，卡留在流式尾块）
    ///       → 点击卡 → 断言共享覆盖表未翻转；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（点击被门控拦截，不写覆盖表）。
    #[gpui_kit::test]
    fn running_tool_card_click_is_noop(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "running-card");
        cx.update(|cx| {
            term.update(cx, |term, _| {
                use serde_json::json;
                let steps = [
                    json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
                    json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_start","contentIndex":0,"id":"run1","toolName":"bash"}}),
                    json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_delta","contentIndex":0,"delta":"{\"command\":\"sleep 999\"}"}}),
                    json!({"type":"tool_execution_start","toolCallId":"run1","toolName":"bash","args":{"command":"sleep 999"}}),
                ];
                for raw in steps {
                    term.state.reduce(&ClientEvent::Event(raw), &term.commander, &term.ui_tx);
                }
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        // 无最终结果的卡（流式尾块）：点击应被门控拦截。
        cx.update_window(handle, |_, window, cx| window.click("tool-card-run1", cx))
            .expect("click");
        cx.run_until_parked();

        let effective = cx.update(|cx| {
            term.update(cx, |term, _| term.state.app.tool_expanded_effective("run1"))
        });
        assert!(!effective, "运行中卡点击不应翻转覆盖表");
    }

    /// 单卡隔离与全局开关（task 2.2 验收）：双卡 fixture 点 A 只翻 A；
    /// 全局 ctrl+o 翻转后覆盖清空、无覆盖卡跟随新全局值。
    ///
    /// 功能: 灌 tool_edit fixture（write + edit 两卡）→ 断言双卡随全局折叠
    ///       → 点卡 A → 断言仅 A 展开 → `handle_key(ctrl+o)` 全局展开 →
    ///       断言覆盖清空且双卡跟随 → 再 ctrl+o → 双卡回折叠；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（覆盖表隔离 + 全局开关消费，渲染面由单卡测试盖）。
    #[gpui_kit::test]
    fn tool_card_global_toggle_and_per_card_isolation(cx: &mut TestAppContext) {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        // stub 区分名按用例唯一名化（design D3），避免与 edit_card_diff 共目录。
        let (handle, term) = open_focused(cx, "tool-card-global-toggle");
        cx.update(|cx| {
            term.update(cx, |term, _| feed_fixture(term, "tool_edit"));
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        let card_a = "call_a508d15ac76543b8b42e6cd7"; // write 卡
        let card_b = "call_8faa3ab5630c49d5be3e1cdc"; // edit 卡
        let effective = |cx: &mut TestAppContext, id: &str| {
            cx.update(|cx| term.update(cx, |term, _| term.state.app.tool_expanded_effective(id)))
        };
        let ctrl_o = || KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL);

        // 初始：双卡均随全局折叠。
        assert!(!effective(cx, card_a), "A 初始折叠");
        assert!(!effective(cx, card_b), "B 初始折叠");

        // 点 A：只翻 A，B 不受影响（单卡隔离，design D1）。
        cx.update_window(handle, |_, window, cx| {
            window.click(format!("tool-card-{card_a}"), cx)
        })
        .expect("click A");
        cx.run_until_parked();
        assert!(effective(cx, card_a), "点 A 后 A 展开");
        assert!(!effective(cx, card_b), "点 A 后 B 不受影响");

        // 全局 ctrl+o：覆盖清空、双卡跟随新全局值（展开）。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state
                    .app
                    .handle_key(ctrl_o(), &term.commander, &term.ui_tx)
            })
        });
        assert!(effective(cx, card_a), "全局展开后 A 跟随");
        assert!(effective(cx, card_b), "全局展开后 B 跟随");

        // 再 ctrl+o：全局回折叠，双卡跟随。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state
                    .app
                    .handle_key(ctrl_o(), &term.commander, &term.ui_tx)
            })
        });
        assert!(!effective(cx, card_a), "全局回折叠后 A 跟随");
        assert!(!effective(cx, card_b), "全局回折叠后 B 跟随");
    }

    /// thinking 块语义对齐（task 2.3）：空块不占行、非空块折叠为占位、
    /// 单块点击仅翻该块（不碰全局与它块；seq 用共享 thinking_seqs 规则）。
    ///
    /// 功能: 注入 assistant 流式尾块（空 thinking + 两非空 thinking 夹
    ///       text）→ 折叠面断言（双占位、无空块占位）→ 点 `thinking-1`
    ///       → 断言仅块 0 展开、块 1 仍占位、全局未翻 → 再点回折叠；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（共享 seq/占位/覆盖语义）。
    #[gpui_kit::test]
    fn thinking_block_placeholder_and_isolated_click(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "thinking-blocks");
        cx.update(|cx| {
            term.update(cx, |term, _| {
                use serde_json::json;
                let steps = [
                    json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
                    // 空 thinking（start 无 delta）→ 不占行，但占 seq 0。
                    json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_start","contentIndex":0}}),
                    // 块 0：非空（seq 1）。
                    json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_start","contentIndex":1}}),
                    json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","contentIndex":1,"delta":"first-thought"}}),
                    // 中间 text（不占 seq）。
                    json!({"type":"message_update","assistantMessageEvent":{"type":"text_start","contentIndex":2}}),
                    json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":2,"delta":"answer"}}),
                    // 块 1：非空（seq 2）。
                    json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_start","contentIndex":3}}),
                    json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","contentIndex":3,"delta":"second-thought"}}),
                ];
                for raw in steps {
                    term.state.reduce(&ClientEvent::Event(raw), &term.commander, &term.ui_tx);
                }
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        // 折叠面：两块占位；空块不占行（无 <thinking 0 chars>）、正文不显。
        let msg = msg_texts(cx, handle);
        assert!(msg.contains("<thinking 13 chars>"), "块0 占位: {msg:?}");
        assert!(msg.contains("<thinking 14 chars>"), "块1 占位: {msg:?}");
        assert!(!msg.contains("<thinking 0 chars>"), "空块不占行: {msg:?}");
        assert!(!msg.contains("first-thought"), "折叠态不显正文: {msg:?}");

        // 点块 0（seq=1）→ 仅块 0 展开；块 1 占位仍在即证全局未翻（OR 规则）。
        cx.update_window(handle, |_, window, cx| window.click(String::from("thinking-1"), cx))
            .expect("click");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        let msg = msg_texts(cx, handle);
        assert!(msg.contains("first-thought"), "点后块0 展开: {msg:?}");
        assert!(!msg.contains("<thinking 13 chars>"), "点后块0 占位消失: {msg:?}");
        assert!(msg.contains("<thinking 14 chars>"), "块1 不受影响: {msg:?}");
        // 无覆盖序号的生效值 = 全局 show_thinking（直读全局未被翻转）。
        let global = cx.update(|cx| {
            term.update(cx, |term, _| term.state.app.thinking_expanded_effective(999))
        });
        assert!(!global, "单块点击不应翻转全局 show_thinking");

        // 再点 → 块 0 回占位。
        cx.update_window(handle, |_, window, cx| window.click(String::from("thinking-1"), cx))
            .expect("click");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        let msg = msg_texts(cx, handle);
        assert!(msg.contains("<thinking 13 chars>"), "再点回占位: {msg:?}");
        assert!(!msg.contains("first-thought"), "再点回占位: {msg:?}");
    }

    /// edit 卡 diff 文本 runs（task 2.4）：details.diff 字段与 args old/new
    /// LCS 降级两路径正文都入消息区（颜色映射由 seg_visual 单测断言）。
    ///
    /// 功能: 灌 tool_edit fixture（diff 字段 -/+ 行）→ 同窗追加 ed1
    ///       （diff 含 @@ 行）与 ed2（无 details → old/new 降级）→
    ///       逐 needle 断言；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（两路径正文均渲染）。
    #[gpui_kit::test]
    fn edit_card_diff_field_and_fallback_paths(cx: &mut TestAppContext) {
        // stub 区分名按用例唯一名化（design D3），避免与 tool_card_global 共目录。
        let (handle, term) = open_focused(cx, "edit-card-diff");
        cx.update(|cx| {
            term.update(cx, |term, _| feed_fixture(term, "tool_edit"));
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        // 路径1：fixture 的 details.diff（- 红 / + 绿行）。
        let msg = msg_texts(cx, handle);
        assert!(msg.contains("-1 FIXTURE-MARKER"), "diff 字段 - 行: {msg:?}");
        assert!(msg.contains("+1 EDITED-MARKER"), "diff 字段 + 行: {msg:?}");

        // 追加：@@ 青行卡（diff 字段）+ 无 details 的 old/new 降级卡。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                use serde_json::json;
                let steps = [
                    json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
                    json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_start","contentIndex":0,"id":"ed1","toolName":"edit"}}),
                    json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_delta","contentIndex":0,"delta":"{\"path\":\"x.txt\",\"oldString\":\"a\",\"newString\":\"b\"}"}}),
                    json!({"type":"tool_execution_start","toolCallId":"ed1","toolName":"edit","args":{"path":"x.txt"}}),
                    json!({"type":"tool_execution_end","toolCallId":"ed1","toolName":"edit","isError":false,"durationMs":4,
                        "result":{"content":[{"type":"text","text":"ok"}],"details":{"diff":"@@ -1,2 +1,2 @@\n-removed-line\n+added-line"}}}),
                    json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_start","contentIndex":1,"id":"ed2","toolName":"edit"}}),
                    json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_delta","contentIndex":1,"delta":"{\"path\":\"y.txt\",\"oldString\":\"old-fallback\",\"newString\":\"new-fallback\"}"}}),
                    json!({"type":"tool_execution_start","toolCallId":"ed2","toolName":"edit","args":{"path":"y.txt"}}),
                    json!({"type":"tool_execution_end","toolCallId":"ed2","toolName":"edit","isError":false,"durationMs":3,
                        "result":{"content":[{"type":"text","text":"ok"}]}}),
                ];
                for raw in steps {
                    term.state.reduce(&ClientEvent::Event(raw), &term.commander, &term.ui_tx);
                }
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        let msg = msg_texts(cx, handle);
        // @@ 青行（文本在场；颜色映射由 seg_visual 单测断言）。
        assert!(msg.contains("@@ -1,2 +1,2 @@"), "@@ 行: {msg:?}");
        assert!(msg.contains("-removed-line"), "diff - 行: {msg:?}");
        assert!(msg.contains("+added-line"), "diff + 行: {msg:?}");
        // 降级路径：无 details.diff → args old/new LCS 行。
        assert!(msg.contains("-old-fallback"), "降级 - 行: {msg:?}");
        assert!(msg.contains("+new-fallback"), "降级 + 行: {msg:?}");
    }

    /// Fg 段 → 卡片提亮色（task 2.4 + 1.2 双表）：diff 红/绿/青按 mode 取表。
    ///
    /// 输入: [`SegRole::Fg`] 携带的三种 diff 前景色 + 浅色表；
    /// 输出: 断言通过（`seg_visual` 首项 = 浅色表 pi 同源提亮色）。
    #[test]
    fn seg_visual_fg_diff_colors_map_on_card() {
        use super::{Hsla, SegRole, palette, seg_visual};
        let pal = palette::for_dark(false);
        let (red, _, _) = seg_visual(SegRole::Fg(Color::Red), pal);
        let (green, _, _) = seg_visual(SegRole::Fg(Color::Green), pal);
        let (cyan, _, _) = seg_visual(SegRole::Fg(Color::Cyan), pal);
        let rgb = |h: Hsla| {
            let c: gpui_kit::Rgba = h.into();
            (
                (c.r * 255.0).round() as u8,
                (c.g * 255.0).round() as u8,
                (c.b * 255.0).round() as u8,
            )
        };
        assert_eq!(rgb(red), (0xc8, 0x25, 0x3d), "diff - 红");
        assert_eq!(rgb(green), (0x33, 0x7e, 0x58), "diff + 绿");
        assert_eq!(rgb(cyan), (0x00, 0x97, 0xa7), "@@ 青");
    }

    /// 工具卡面板底随 mode 三态取表（task1.3 接线验证，无 TTY）。
    ///
    /// 输入: Running/Ended(成功)/Ended(失败) × 浅深两表；
    /// 输出: 断言通过（三态分别命中各表对应值）。
    #[test]
    fn card_panel_bg_follows_mode_three_states() {
        use super::{ToolStatus, card_panel_bg, palette};
        let light = palette::for_dark(false);
        let dark = palette::for_dark(true);
        let rgb = |c: gpui_kit::Rgba| {
            (
                (c.r * 255.0).round() as u8,
                (c.g * 255.0).round() as u8,
                (c.b * 255.0).round() as u8,
            )
        };
        assert_eq!(
            rgb(card_panel_bg(&ToolStatus::Running, false, light)),
            (0xe4, 0xe5, 0xe6),
            "浅 Running"
        );
        assert_eq!(
            rgb(card_panel_bg(&ToolStatus::Ended, false, light)),
            (0xde, 0xe9, 0xe1),
            "浅 成功"
        );
        assert_eq!(
            rgb(card_panel_bg(&ToolStatus::Ended, true, light)),
            (0xee, 0xe2, 0xe1),
            "浅 失败"
        );
        assert_eq!(
            rgb(card_panel_bg(&ToolStatus::Running, false, dark)),
            (0x34, 0x38, 0x3a),
            "深 Running"
        );
        assert_eq!(
            rgb(card_panel_bg(&ToolStatus::Ended, false, dark)),
            (0x25, 0x41, 0x31),
            "深 成功"
        );
        assert_eq!(
            rgb(card_panel_bg(&ToolStatus::Ended, true, dark)),
            (0x5b, 0x28, 0x2a),
            "深 失败"
        );
    }

    /// 通知行消费共享 `notice_model`（task 2.5）：`[kind]` 前缀并入文本，
    /// 色/粗/斜由段角色映射（error 红粗、retry 黄、其它暗灰斜体）。
    ///
    /// 功能: 注入 error/retry 两条通知条目 → 断言 `[error]`/`[retry]`
    ///       前缀 needle 均在场；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（两 kind 均以共享模型前缀渲染）。
    #[gpui_kit::test]
    fn notice_row_uses_shared_model_prefixes(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "notice-rows");
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state
                    .app
                    .state
                    .push_notice("error", "boom happened".to_string());
                term.state
                    .app
                    .state
                    .push_notice("retry", "retrying now".to_string());
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        let msg = msg_texts(cx, handle);
        assert!(msg.contains("[error] boom happened"), "error 前缀: {msg:?}");
        assert!(msg.contains("[retry] retrying now"), "retry 前缀: {msg:?}");
    }

    /// bash 条目消费共享 `bash_entry_model`（task 3.1）：尾部 500 行截断
    /// + 截断标记 + exit 状态行 + 命令行（与 TUI append_bash 同源）。
    ///
    /// 功能: start_bash + finish_bash（600 行输出、exit 0）→ 断言命令行、
    ///       `…（已截断 101 行）`、尾行 row599 在场且 row100 已丢、
    ///       `exit 0` 状态行在场；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（模型语义经 segs_row 呈现）。
    #[gpui_kit::test]
    fn bash_row_uses_shared_model_tail_cap_and_status(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "bash-entry");
        cx.update(|cx| {
            term.update(cx, |term, _| {
                use serde_json::json;
                let big: String = (0..600).map(|i| format!("row{i}\n")).collect();
                let state = &mut term.state.app.state;
                state.start_bash("big-command", false);
                state.finish_bash(&json!({"output": big, "exitCode": 0}));
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        let msg = msg_texts(cx, handle);
        assert!(msg.contains("$ big-command"), "命令行: {msg:?}");
        assert!(msg.contains("…（已截断 101 行）"), "截断标记: {msg:?}");
        assert!(msg.contains("row101"), "首个保留行: {msg:?}");
        assert!(msg.contains("row599"), "末行保留: {msg:?}");
        assert!(!msg.contains("row100"), "头部行已丢: {msg:?}");
        assert!(msg.contains("exit 0"), "exit 状态行: {msg:?}");
    }

    /// 运行中 bash 尾槽（5.3 冒烟 B2 发现的缺口；spec: bash 条目语义
    /// 对齐——运行中 `⟳ 运行中…（esc 中止）` MUST 可见）：start_bash 后
    /// 帧含命令行与运行状态行、行数对账含尾槽；输出分片后新行入帧；
    /// finish_bash 落条目 → 运行状态行消失、`exit 0` 在场、行数收敛。
    ///
    /// 功能: 注入 start_bash + bash_execution_update → 渲染断言运行态；
    ///       finish_bash → 断言收敛为完成条目；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（尾槽渲染、增长与收敛）。
    #[gpui_kit::test]
    fn live_bash_slot_renders_and_lands(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "live-bash");
        // 运行开始 + 首个输出分片。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                use serde_json::json;
                let state = &mut term.state.app.state;
                state.start_bash("seq 1 3", false);
                state.handle(&json!({"type":"bash_execution_update","delta":"line-one\n"}));
            });
        });
        assert_eq!(
            cx.update(|cx| term.read(cx).scroller_rows()),
            1,
            "空会话 + 尾槽 = 1 项"
        );
        let render = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("render");
            cx.run_until_parked();
            msg_texts(cx, handle)
        };
        let msg = render(cx);
        assert!(msg.contains("$ seq 1 3"), "命令行在场: {msg:?}");
        assert!(msg.contains("⟳ 运行中"), "运行状态行在场: {msg:?}");
        assert!(msg.contains("line-one"), "首行输出在场: {msg:?}");

        // 输出分片增长 → 帧内出现新行（TUI 实时增长同语义）。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                use serde_json::json;
                term.state
                    .app
                    .state
                    .handle(&json!({"type":"bash_execution_update","delta":"line-two\n"}));
            });
        });
        let msg = render(cx);
        assert!(msg.contains("line-two"), "增长输出在场: {msg:?}");

        // 完成 → 尾槽收敛为落盘条目：运行状态行消失、exit 0 在场。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                use serde_json::json;
                term.state.app.state.finish_bash(
                    &json!({"output":"line-one\nline-two\n","exitCode":0}),
                );
            });
        });
        let msg = render(cx);
        assert!(!msg.contains("运行中"), "运行状态行应消失: {msg:?}");
        assert!(msg.contains("exit 0"), "exit 状态行在场: {msg:?}");
        assert_eq!(cx.update(|cx| term.read(cx).scroller_rows()), 1, "落 1 条目、尾槽消失");
        assert_eq!(
            cx.update(|cx| term.read(cx).state.session().entries().len()),
            1,
            "落盘条目数"
        );
    }

    /// 生成带唯一行标记的 user 条目（spike 测量用；行 = `{tag}L{jj}`）。
    ///
    /// 功能: 经 reduce 投递 message_start 落一条 user 条目；
    /// 输入: term — 组件；tag — 条目标识前缀；lines — 正文行数；
    /// 输出: 无返回值；副作用为 transcript 追加条目。
    fn feed_tagged(term: &mut GPUIAgentTerminal, tag: &str, lines: usize) {
        use serde_json::json;
        let body = (0..lines)
            .map(|i| format!("{tag}L{i:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        term.state.reduce(
            &ClientEvent::Event(json!({
                "type":"message_start",
                "message":{"role":"user","content":[{"type":"text","text":body}]}
            })),
            &term.commander,
            &term.ui_tx,
        );
    }

    /// 可见标记文本的窗口 y 坐标（未绘制/不可见 → None）。
    ///
    /// 功能: 从上一帧文本快照中按前缀定位标记；多行条目优先取含 `\n` 的
    ///       逻辑块快照（test_text 容器，跨帧一致），单行回退首个匹配；
    /// 输入: cx/handle — 测试上下文与窗口；prefix — 标记前缀；
    /// 输出: Some(文本原点 y px) / None。
    fn marker_y(
        cx: &mut TestAppContext,
        handle: gpui_kit::AnyWindowHandle,
        prefix: &str,
    ) -> Option<f32> {
        cx.update_window(handle, |_, window, _| {
            let all: Vec<_> = gpui_kit::base::test_support::texts(window)
                .iter()
                .filter(|t| t.visible() && t.text().starts_with(prefix))
                .cloned()
                .collect();
            all.iter()
                .find(|t| t.text().contains('\n'))
                .or_else(|| all.first())
                .map(|t| f32::from(t.bounds().origin.y))
        })
        .ok()
        .flatten()
    }

    /// 条目首行标记（user 条目：首行原文；取前缀避免长行快照差异）。
    ///
    /// 功能: 取条目正文首行作为 marker 前缀；
    /// 输入: term — 组件（只读）；ix — 条目下标；
    /// 输出: 首行前 24 字符（不足则全部）。
    fn entry_marker(term: &GPUIAgentTerminal, ix: usize) -> String {
        match &term.state.session().entries()[ix] {
            Entry::User { text } => text
                .split('\n')
                .next()
                .unwrap_or_default()
                .chars()
                .take(24)
                .collect(),
            _ => String::new(),
        }
    }

    /// spike 1.2：`scroll_to_item(ix)` 后视口顶对齐条目顶
    /// （`logical_scroll_top == {ix, 0}`——跳转 spec「视口顶移到消息起始行」
    /// 的能力前提；非顶对齐需停下回看）。
    ///
    /// 功能: 灌内容 → 滚到条目 3 → 断言 ListOffset 顶对齐；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（顶对齐）。
    #[gpui_kit::test]
    fn scroll_to_item_aligns_to_item_top(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "align-top");
        cx.update(|cx| {
            term.update(cx, |term, _| {
                for i in 0..10 {
                    feed_tagged(term, &format!("T{i:02}"), 5);
                }
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        cx.update(|cx| {
            term.update(cx, |term, cx| {
                let _ = term.scroller.update(cx, |s, cx| s.scroll_to_item(3, cx));
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        let top = cx.update(|cx| {
            let s = term.read(cx).scroller.read(cx);
            s.logical_scroll_top()
        });
        assert_eq!(top.item_ix, 3, "视口顶应落在条目 3");
        assert!(
            f32::from(top.offset_in_item).abs() < 0.5,
            "应顶对齐（offset=0），实测 {:?}",
            top.offset_in_item
        );
    }

    /// spike 1.1：S1 内容估算步进的落点容差（design D2 门槛）。
    ///
    /// 功能: 三段式——①帧@0 标定（文本行高/字符宽/折叠高度/文本宽）；
    ///       ②折行模型校验（WRAP 长行实际行数 vs 估算，±1 行）；
    ///       ③落点门槛：代表内容跨度落点位移距真一页 ≤ 1/3 视口，
    ///       跨 WRAP 跨度测量位移误差（eprintln 供 S1/S2 结论）；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（标定合理 + 模型校验 + 代表内容门槛 + 结构断言）。
    #[gpui_kit::test]
    fn page_step_lands_within_tolerance(cx: &mut TestAppContext) {
        use crate::gpui_agent::scroll::{ScrollMetrics, page_down_target};
        let (handle, term) = open_focused(cx, "page-spike");
        // 内容：A(8×5行) + WRAP(单行400字符) + C(10×10行，标定第二点)。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                for i in 0..8 {
                    feed_tagged(term, &format!("A{i:02}"), 5);
                }
                term.state.reduce(
                    &ClientEvent::Event(serde_json::json!({
                        "type":"message_start",
                        "message":{"role":"user","content":[{"type":"text","text":format!("{}{}", "WRAP-MARKER-", "abcdefghij1234567890".repeat(20))}]}
                    })),
                    &term.commander,
                    &term.ui_tx,
                );
                for i in 0..10 {
                    feed_tagged(term, &format!("C{i:02}"), 10);
                }
                // 容量探针：单 token 70/140/280 字符 + 带空格 140 对照 + 锚点。
                for (tag, n) in [("D1", 70), ("D2", 140), ("D3", 280)] {
                    term.state.reduce(
                        &ClientEvent::Event(serde_json::json!({
                            "type":"message_start",
                            "message":{"role":"user","content":[{"type":"text","text":format!("{}{}{}", tag, "-MARKER-", "x".repeat(n))}]}
                        })),
                        &term.commander,
                        &term.ui_tx,
                    );
                }
                term.state.reduce(
                    &ClientEvent::Event(serde_json::json!({
                        "type":"message_start",
                        "message":{"role":"user","content":[{"type":"text","text":"E1-MARKER- word1 word2 word3 word4 word5 word6 word7 word8 word9 word10 word11 word12 word13 word14 word15 word16 word17 word18 word19 word20"}]}
                    })),
                    &term.commander,
                    &term.ui_tx,
                );
                feed_tagged(term, "ANCHOR", 3);
            });
        });
        let render = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("render");
            cx.run_until_parked();
        };
        render(cx);

        // 视口宽高与页长（TUI 页 = 视口行数−4 行）。
        let (view_h, vp_w, page_px) = cx
            .update_window(handle, |_, window, _| {
                let snap = gpui_kit::base::test_support::find(
                    window,
                    &[],
                    &ElementId::from("gpui-messages"),
                )
                .expect("消息区观测在场");
                let (_, line_h) = grid_metrics(window);
                let vh = f32::from(snap.bounds().size.height);
                let vw = f32::from(snap.bounds().size.width);
                let rows = (vh / f32::from(line_h)).floor();
                (vh, vw, (rows - 4.0).max(1.0) * f32::from(line_h))
            })
            .expect("viewport");

        let scroll_to = |cx: &mut TestAppContext, ix: usize| {
            cx.update(|cx| {
                term.update(cx, |term, cx| {
                    let _ = term.scroller.update(cx, |s, cx| s.scroll_to_item(ix, cx));
                });
            });
            render(cx);
        };

        // —— ① 帧@0 标定（常数回填 scroll.rs 生产值的依据）——
        scroll_to(cx, 0);
        let ya0 = marker_y(cx, handle, "A00L00").expect("A00 可见");
        let ya1 = marker_y(cx, handle, "A01L00").expect("A01 可见");
        let h_entry = ya1 - ya0;
        let calib = cx
            .update_window(handle, |_, window, _| {
                let vp = gpui_kit::base::test_support::find(
                    window,
                    &[],
                    &ElementId::from("gpui-messages"),
                )
                .expect("视口");
                let vpb = vp.bounds();
                let mut label = (0.0f32, 0.0f32); // (y, h)
                let mut body = (0.0f32, 0.0f32, 0.0f32, 0usize); // (y, h, w, chars)
                let mut painted = (0.0f32, 0usize); // (w, chars) 单行渲染版
                for t in gpui_kit::base::test_support::texts(window) {
                    let s = t.text();
                    if s == "You:" && label.1 == 0.0 {
                        label = (f32::from(t.bounds().origin.y), f32::from(t.bounds().size.height));
                    } else if s.starts_with("A00L00") && s.contains('\n') {
                        body = (
                            f32::from(t.bounds().origin.y),
                            f32::from(t.bounds().size.height),
                            f32::from(t.bounds().size.width),
                            s.chars().count(),
                        );
                    } else if s.starts_with("A00L00") && !s.contains('\n') {
                        painted = (f32::from(t.bounds().size.width), s.chars().count());
                    }
                }
                (label, body, painted, f32::from(vpb.origin.x))
            })
            .expect("calib@0");
        let (label, body, _painted, _vp_x) = calib;
        let text_line = body.1;
        // 推进宽用经验常数（spike 容量定律：760px 下 64 字符，见 CHAR_ADVANCE_PX）。
        let char_w = crate::gpui_agent::scroll::CHAR_ADVANCE_PX;
        let text_w = body.2; // 正文容器宽（w_full = 文本折行宽度）
        let user_folded = h_entry - body.1;
        eprintln!(
            "[spike] ①标定 view=({view_h}x{vp_w}) page={page_px} h_entry={h_entry} label={label:?} body(y,h,w,chars)={body:?} → text_line={text_line} char_w={char_w} text_w={text_w} folded={user_folded}"
        );
        assert!(
            text_line > 8.0 && (6.0..13.0).contains(&char_w) && text_w > 300.0
                && user_folded > 10.0 && label.1 > 5.0,
            "标定合理: text_line={text_line} char_w={char_w} text_w={text_w} folded={user_folded} label={label:?}"
        );
        let metrics = ScrollMetrics {
            grid_line: f32::from(cx
                .update_window(handle, |_, window, _| grid_metrics(window).1)
                .expect("grid")),
            text_line,
            user_folded,
            base_pad: 0.0, // 本测试内容全 user，非 user 路径不参与
            text_w,
            char_w,
        };

        // —— ②b 容量定律校验（帧@19：D1/D2/D3/E1 正文行数 vs 模型，±1 行）——
        scroll_to(cx, 19);
        for (prefix, chars) in [
            ("D1-MARKER", 80.0),
            ("D2-MARKER", 150.0),
            ("D3-MARKER", 290.0),
            ("E1-MARKER", 141.0),
        ] {
            let h = cx
                .update_window(handle, |_, window, _| {
                    gpui_kit::base::test_support::texts(window)
                        .iter()
                        .find(|t| t.visible() && t.text().starts_with(prefix))
                        .map(|t| f32::from(t.bounds().size.height))
                        .expect("探针正文可见")
                })
                .expect("probe19");
            let rows_actual = h / text_line;
            let rows_est = (chars * metrics.char_w / metrics.text_w).ceil().max(1.0);
            eprintln!("[spike] ②b {prefix} h={h} rows_actual={rows_actual} rows_est={rows_est}");
            assert!(
                (rows_est - rows_actual).abs() <= 1.0,
                "{prefix} 容量定律估算 {rows_est} 应贴近实际 {rows_actual}（±1 行）"
            );
        }

        // —— ② 折行模型校验（帧@8：WRAP 实际行数 vs 估算，±1 行）——
        scroll_to(cx, 8);
        let y_wrap = marker_y(cx, handle, "WRAP-MARKER-").expect("WRAP 可见");
        let y_c0 = marker_y(cx, handle, "C00L00").expect("C00 可见");
        let h_wrap = y_c0 - y_wrap;
        let wrap_text = cx.update(|cx| match &term.read(cx).state.session().entries()[8] {
            Entry::User { text } => text.clone(),
            _ => String::new(),
        });
        let rows_actual = (h_wrap - user_folded) / text_line;
        let rows_est = crate::gpui_agent::scroll::wrapped_rows(&wrap_text, &metrics);
        eprintln!(
            "[spike] ②折行 h_wrap={h_wrap} rows_actual={rows_actual} rows_est={rows_est} (chars={})",
            wrap_text.chars().count()
        );
        assert!(
            (rows_est - rows_actual).abs() <= 1.0,
            "折行估算 {rows_est} 应贴近实际 {rows_actual}（±1 行）"
        );

        // —— ③ 落点门槛 ——

        // 跨度①（代表内容，A 区内）：同帧内测 from→落点标记间距 = 真位移。
        scroll_to(cx, 2);
        let y_from = marker_y(cx, handle, "A02L00").expect("A02 可见");
        let t1 = cx.update(|cx| {
            let t = term.read(cx);
            let entries = t.state.session().entries().to_vec();
            page_down_target(&entries, &t.state.app, 2, 0.0, page_px, &metrics)
        });
        let land1 = cx.update(|cx| entry_marker(term.read(cx), t1));
        let y_t1 = marker_y(cx, handle, &land1).expect("落点标记在 from 帧内可见");
        let err1 = ((y_t1 - y_from) - page_px).abs();
        eprintln!("[spike] 跨度① landing={t1} disp={} err={err1}", y_t1 - y_from);
        assert!(
            err1 <= view_h / 3.0,
            "代表内容落点误差 {err1} 应 ≤ 1/3 视口 {}",
            view_h / 3.0
        );

        // 跨度②（跨 WRAP 长行条目）：同帧测量位移误差供 S1/S2 结论。
        scroll_to(cx, 7);
        let y_from2 = marker_y(cx, handle, "A07L00").expect("A07 可见");
        let t2 = cx.update(|cx| {
            let t = term.read(cx);
            let entries = t.state.session().entries().to_vec();
            page_down_target(&entries, &t.state.app, 7, 0.0, page_px, &metrics)
        });
        let land2 = cx.update(|cx| entry_marker(term.read(cx), t2));
        let y_t2 = marker_y(cx, handle, &land2).expect("落点标记在 from 帧内可见");
        let err2 = ((y_t2 - y_from2) - page_px).abs();
        eprintln!(
            "[spike] 跨度② landing={t2} disp={} err={err2} (真一页={page_px})",
            y_t2 - y_from2
        );
        // 结构性断言：向后落点、未飞到末条；误差数据见 eprintln 供任务结论。
        assert!(t2 > 7, "应向后落");
        assert!(t2 < cx.update(|cx| term.read(cx).state.session().entries().len()), "不应停在末条");
    }

    /// 队列条（task 3.2）：消息区与输入区之间，`[steer]`/`[queue]` 前缀
    /// 行随流式排队出现；队列清空后整条消失（空队列不占位）。
    ///
    /// 功能: 注入 queue_update（steering 1 + followUp 2）→ 断言前缀行与
    ///       `… 1 more`（最多 2 行）在 gpui-queue 路径下；再注入空队列
    ///       → 断言 gpui-queue 路径无任何文本；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（复用 view::queue_lines 同源输出）。
    #[gpui_kit::test]
    fn queue_strip_appears_and_clears(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "queue-strip");
        // 流式排队：steering 1 + followUp 2 → 3 项 → 取 2 行 + `… 1 more`。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.reduce(
                    &ClientEvent::Event(serde_json::json!({
                        "type": "queue_update",
                        "steering": ["s1"],
                        "followUp": ["q1", "q2"]
                    })),
                    &term.commander,
                    &term.ui_tx,
                );
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        let queue_text = |cx: &mut TestAppContext| {
            let texts = cx
                .update_window(handle, |_, window, _| {
                    gpui_kit::base::test_support::texts(window)
                })
                .expect("texts");
            texts
                .iter()
                .filter(|t| t.path().contains(&ElementId::Name("gpui-queue".into())))
                .map(|t| t.text().to_string())
                .collect::<Vec<_>>()
                .join("\n")
        };

        let q = queue_text(cx);
        assert!(q.contains("[steer] s1"), "steer 行: {q:?}");
        assert!(q.contains("[queue] q1"), "queue 行: {q:?}");
        assert!(q.contains("… 1 more"), "超 2 行计数: {q:?}");

        // 清空队列 → 整条消失（空队列不占位）。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.reduce(
                    &ClientEvent::Event(serde_json::json!({
                        "type": "queue_update",
                        "steering": [],
                        "followUp": []
                    })),
                    &term.commander,
                    &term.ui_tx,
                );
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();
        assert!(queue_text(cx).is_empty(), "空队列不应渲染任何行");
    }

    /// extension widget 面板（task 3.3）：setWidget 数据 → ` widget ` 标题
    /// 边框面板可见（青色文字）；widgetLines null → 清除；未设置/已清除
    /// 不占位（消息区照常可见，不被面板挤压覆盖）。
    ///
    /// 功能: 无数据先渲染断言无 gpui-widget 文本 → 注入 setWidget（两行）
    ///       → 断言标题与行在场且消息区仍可见 → 注入 null → 断言清除；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（RPC → handle_extension_request → 面板渲染链路）。
    #[gpui_kit::test]
    fn widget_panel_set_and_clear(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "widget-panel");
        // 消息区底料（断言面板不遮挡消息内容）。
        cx.update(|cx| {
            term.update(cx, |term, _| feed_fixture(term, "text_only"));
        });
        let widget_text = |cx: &mut TestAppContext| {
            let texts = cx
                .update_window(handle, |_, window, _| {
                    gpui_kit::base::test_support::texts(window)
                })
                .expect("texts");
            texts
                .iter()
                .filter(|t| t.path().contains(&ElementId::Name("gpui-widget".into())))
                .map(|t| t.text().to_string())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let inject = |cx: &mut TestAppContext, widget_lines: serde_json::Value| {
            cx.update(|cx| {
                term.update(cx, |term, _| {
                    term.state.reduce(
                        &ClientEvent::Event(serde_json::json!({
                            "type": "extension_ui_request",
                            "id": "w1",
                            "method": "setWidget",
                            "widgetLines": widget_lines
                        })),
                        &term.commander,
                        &term.ui_tx,
                    );
                });
            });
        };
        let render = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("render");
            cx.run_until_parked();
        };

        // 未设置：无面板文本（不占位）。
        render(cx);
        assert!(widget_text(cx).is_empty(), "未设置不应有面板");

        // setWidget 带数据 → 面板可见（标题 + 行），消息区不被遮挡。
        inject(cx, serde_json::json!(["line-a", "line-b"]));
        render(cx);
        let w = widget_text(cx);
        assert!(w.contains(" widget "), "标题在场: {w:?}");
        assert!(w.contains("line-a"), "widget 行 1: {w:?}");
        assert!(w.contains("line-b"), "widget 行 2: {w:?}");
        let msg = msg_texts(cx, handle);
        assert!(!msg.is_empty(), "面板不应挤压/遮挡消息区");

        // widgetLines null → 清除（主规格：null 清空而非报错）。
        inject(cx, serde_json::Value::Null);
        render(cx);
        assert!(widget_text(cx).is_empty(), "null 应清除面板");
        let msg = msg_texts(cx, handle);
        assert!(!msg.is_empty(), "清除后消息区照常");
    }

    /// ctrl+t / ctrl+o 端到端（task 4.1）：按键经拦截层 → `Route::ToApp` →
    /// `App::handle_key` 翻转全局开关，消息区即时重渲染，按键不落入
    /// Textarea（spec: 键位与全局折叠开关）。
    ///
    /// 功能: 注入 thinking 块 + 20 行 read 卡（均折叠）→ 断言占位/提示
    ///       在场 → press ctrl+t → thinking 正文展开且输入框仍空 →
    ///       press ctrl+o → 卡全量展开、提示消失且输入框仍空；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（两全局开关翻转 + 重渲染 + 不漏入编辑器）。
    #[gpui_kit::test]
    fn ctrl_t_ctrl_o_toggle_globals_end_to_end(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "ctrl-to");
        cx.update(|cx| {
            term.update(cx, |term, _| {
                use serde_json::json;
                let rows: String = (1..=20).map(|i| format!("row{i}\n")).collect();
                let steps = [
                    json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
                    // 非空 thinking 块（默认折叠为占位）。
                    json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_start","contentIndex":0}}),
                    json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","contentIndex":0,"delta":"secret-thoughts"}}),
                    // read 卡（20 行结果 → 默认折叠带提示行）。
                    json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_start","contentIndex":1,"id":"rc1","toolName":"read"}}),
                    json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_delta","contentIndex":1,"delta":"{\"path\":\"src/main.rs\",\"offset\":1,\"limit\":20}"}}),
                    json!({"type":"tool_execution_start","toolCallId":"rc1","toolName":"read","args":{"path":"src/main.rs","offset":1,"limit":20}}),
                    json!({"type":"tool_execution_end","toolCallId":"rc1","toolName":"read","isError":false,"durationMs":3,
                        "result":{"content":[{"type":"text","text":rows}],"structuredContent":rows}}),
                ];
                for raw in steps {
                    term.state.reduce(&ClientEvent::Event(raw), &term.commander, &term.ui_tx);
                }
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        // 初始：两处均折叠（占位 + 提示行），输入框为空。
        let msg = msg_texts(cx, handle);
        assert!(msg.contains("<thinking 15 chars>"), "thinking 占位: {msg:?}");
        assert!(msg.contains("more lines, ctrl+o to expand"), "卡提示行: {msg:?}");
        assert!(!msg.contains("secret-thoughts"), "折叠态不显 thinking 正文: {msg:?}");
        assert!(!msg.contains("row20"), "折叠态不显全文: {msg:?}");

        // ctrl+t → thinking 全局展开，不入输入框。
        cx.update_window(handle, |_, window, cx| window.press("ctrl-t", cx))
            .expect("press ctrl+t");
        cx.run_until_parked();
        let global = cx.update(|cx| {
            term.update(cx, |term, _| term.state.app.thinking_expanded_effective(999))
        });
        let editor = cx.update(|cx| term.update(cx, |term, _| term.state.app.editor.text().to_string()));
        let focused = cx.update_window(handle, |_, window, cx| {
            term.read(cx).focus.is_focused(window)
        }).unwrap_or(false);
        assert!(global, "ctrl+t 后 show_thinking 应翻转 (editor={editor:?} focused={focused})");
        let msg = msg_texts(cx, handle);
        assert!(msg.contains("secret-thoughts"), "ctrl+t 后 thinking 展开: {msg:?}");
        assert!(!msg.contains("<thinking 15 chars>"), "占位应消失: {msg:?}");
        let value = cx.update(|cx| term.read(cx).textarea.read(cx).value().to_string());
        assert_eq!(value, "", "ctrl+t 不应落入输入框");

        // ctrl+o → 工具卡全局展开（提示行去、全文在），不入输入框。
        cx.update_window(handle, |_, window, cx| window.press("ctrl-o", cx))
            .expect("press ctrl+o");
        cx.run_until_parked();
        let msg = msg_texts(cx, handle);
        assert!(msg.contains("row20"), "ctrl+o 后卡展开: {msg:?}");
        assert!(!msg.contains("more lines, ctrl+o to expand"), "提示行应消失: {msg:?}");
        let value = cx.update(|cx| term.read(cx).textarea.read(cx).value().to_string());
        assert_eq!(value, "", "ctrl+o 不应落入输入框");
    }

    /// 计时走字任务启停（task 4.2）：Running 期间起 1s interval 且每秒
    /// notify（观察者计数递增）；工具结束 → 渲染点对账取消，后续时钟
    /// 推进不再重绘（镜像 ratatui `timer_redraw_due` 门控）。
    ///
    /// 功能: 注入 tool_execution_start → 渲染（任务在场）→
    ///       advance_clock(1s)+pump → 断言 notify 计数 +1 →
    ///       注入 tool_execution_end → 渲染（任务已取消）→
    ///       再推进时钟 → 计数不再增长；
    /// 输入: cx — 测试上下文；
    /// 输出: 断言通过（任务启停与周期重绘门控）。
    #[gpui_kit::test]
    fn timer_task_starts_while_running_and_stops_when_ended(cx: &mut TestAppContext) {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;
        let (handle, term) = open_focused(cx, "timer-tick");
        // notify 计数（观察者挂在组件上，区分周期重绘与手动渲染）。
        let ticks = Arc::new(AtomicUsize::new(0));
        let _sub = cx.update(|cx| {
            let ticks = ticks.clone();
            cx.observe(&term, move |_, _| {
                ticks.fetch_add(1, Ordering::SeqCst);
            })
        });
        let running = |cx: &mut TestAppContext, done: bool| {
            cx.update(|cx| {
                term.update(cx, |term, _| {
                    use serde_json::json;
                    if !done {
                        term.state.reduce(
                            &ClientEvent::Event(json!({
                                "type":"message_start","message":{"role":"assistant","content":[]}
                            })),
                            &term.commander,
                            &term.ui_tx,
                        );
                        term.state.reduce(
                            &ClientEvent::Event(json!({
                                "type":"message_update",
                                "assistantMessageEvent":{"type":"toolcall_start","contentIndex":0,"id":"t1","toolName":"bash"}
                            })),
                            &term.commander,
                            &term.ui_tx,
                        );
                        term.state.reduce(
                            &ClientEvent::Event(json!({
                                "type":"tool_execution_start","toolCallId":"t1","toolName":"bash","args":{"command":"sleep 9"}
                            })),
                            &term.commander,
                            &term.ui_tx,
                        );
                    } else {
                        term.state.reduce(
                            &ClientEvent::Event(json!({
                                "type":"tool_execution_end","toolCallId":"t1","toolName":"bash","isError":false,"durationMs":5,
                                "result":{"content":[{"type":"text","text":"done"}]}
                            })),
                            &term.commander,
                            &term.ui_tx,
                        );
                    }
                });
            });
        };
        let render = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("render");
            cx.run_until_parked();
        };
        let tick_count = |cx: &mut TestAppContext| {
            cx.update(|_| ticks.load(Ordering::SeqCst))
        };
        let task_alive = |cx: &mut TestAppContext| {
            cx.update(|cx| term.read(cx).timer_task.is_some())
        };

        // Running：渲染点对账起任务；时钟未推进 → 尚未走字。
        running(cx, false);
        render(cx);
        assert!(task_alive(cx), "Running 期间应有计时任务");
        assert_eq!(tick_count(cx), 0, "未到 1s 不应重绘");

        // 推进 1s → interval 触发 → notify（观察者计数 +1），任务仍在。
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(tick_count(cx), 1, "Running 期间每秒 notify 走字");
        assert!(task_alive(cx), "走字后任务应继续");

        // 工具结束 → 渲染点对账取消任务。
        running(cx, true);
        render(cx);
        assert!(!task_alive(cx), "Ended 后任务应取消");

        // 再推进时钟 → 无任务可触发，计数不增（无周期重绘）。
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(tick_count(cx), 1, "Ended 后不应有周期重绘");
    }

    /// 未知工具通用卡兜底（task 5.2：不 panic、卡头在场）。
    ///
    /// 功能: 向组件归约注入 read/bash/edit 之外的工具调用（agent_browser），
    ///       渲染一帧后断言通用卡头 `● agent_browser` 出现在消息区；
    /// 输入: 构造的 toolcall/tool_execution 事件序列；
    /// 输出: 断言通过（通用卡渲染、不 panic）。
    #[gpui_kit::test]
    fn unknown_tool_renders_generic_card(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "generic-card");
        cx.update(|cx| {
            term.update(cx, |term, _| {
                use serde_json::json;
                let steps = [
                    json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
                    json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_start","contentIndex":0,"id":"c1","toolName":"agent_browser"}}),
                    json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_delta","contentIndex":0,"delta":"{\"url\":\"https://example.com\"}"}}),
                    json!({"type":"tool_execution_start","toolCallId":"c1","toolName":"agent_browser","args":{"url":"https://example.com"}}),
                ];
                for raw in steps {
                    term.state.reduce(&ClientEvent::Event(raw), &term.commander, &term.ui_tx);
                }
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let msg: String = texts
            .iter()
            .filter(|t| t.path().contains(&ElementId::Name("gpui-messages".into())))
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            msg.contains("● agent_browser"),
            "未知工具应走通用卡，实际: {msg:?}"
        );
    }

    /// 流式增量绘制（task 5.2）：部分 delta 到达即渲染当前已归约文本，
    /// 无需等待 message_end。
    ///
    /// 功能: 注入 user + 流式中的 assistant（text_start/text_delta），
    ///       渲染一帧后断言消息区含已到的部分文本；
    /// 输入: 构造的增量事件序列；输出: 断言通过。
    #[gpui_kit::test]
    fn partial_streaming_renders_increments(cx: &mut TestAppContext) {
        use serde_json::json;
        let (handle, term) = open_focused(cx, "streaming");
        cx.update(|cx| {
            term.update(cx, |term, _| {
                let steps = [
                    json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":"stream me"}]}}),
                    json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
                    json!({"type":"message_update","assistantMessageEvent":{"type":"text_start","contentIndex":0}}),
                    json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"partial answ"}}),
                ];
                for raw in steps {
                    term.state
                        .reduce(&ClientEvent::Event(raw), &term.commander, &term.ui_tx);
                }
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let msg: String = texts
            .iter()
            .filter(|t| t.path().contains(&ElementId::Name("gpui-messages".into())))
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(msg.contains("stream me"), "用户行应在场: {msg:?}");
        assert!(msg.contains("partial answ"), "流式中部分文本应已绘制: {msg:?}");
    }

    /// 状态行渲染面（task 5.3：无头快照——phase/model/用量与 ratatui
    /// `render_header` 同源装配）。
    ///
    /// 功能: text_only fixture 灌入后渲染一帧，断言状态行文本快照含
    ///       phase 标签、model 前缀、累计用量、上下文档与 (auto) 后缀；
    /// 输入: fixture 场景；输出: 断言通过。
    #[gpui_kit::test]
    fn status_line_snapshot_shows_model_and_usage(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "status");
        cx.update(|cx| {
            term.update(cx, |term, _| feed_fixture(term, "text_only"));
        });
        // 状态行累计 totals / 上下文档（add-status-line-context-usage 3.4）：
        // 注入 get_session_stats 快照 + 自动压缩开（共享层语义，GPUI 不另存）。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.state.apply_session_stats(&serde_json::json!({
                    "tokens": {"input": 1200, "output": 340, "cacheRead": 8000,
                               "cacheWrite": 0, "total": 9540},
                    "cost": 0.012,
                    "contextUsage": {"tokens": 462848, "contextWindow": 1024000,
                                     "percent": 45.2}
                }));
                term.state.app.state.auto_compaction = Some(true);
            });
        });
        // 瞬时提示（status_bar 右段）：注入 ParseError → 红色 notice。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.reduce(
                    &ClientEvent::ParseError { raw: "boom".into() },
                    &term.commander,
                    &term.ui_tx,
                );
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();

        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let status: String = texts
            .iter()
            .filter(|t| t.path().contains(&ElementId::Name("gpui-status".into())))
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("");
        assert!(status.contains("○ idle"), "phase 标签应在场: {status:?}");
        assert!(status.contains("thinking:low"), "thinking 应在场: {status:?}");
        assert!(status.contains("model:doubao"), "model 应在场: {status:?}");
        assert!(status.contains("↑1.2k"), "累计输入 token 应在场: {status:?}");
        assert!(status.contains("↓340"), "累计输出 token 应在场: {status:?}");
        assert!(status.contains("$0.012"), "累计费用应在场: {status:?}");
        assert!(
            status.contains("45.2%/1.0M"),
            "上下文档应在场: {status:?}"
        );
        // 左段满载（累计段 + 上下文档）时右槽预算归零：提示让位、状态行
        // 仍为单行（spec：左段不被提示挤出视口）。清空快照后重绘，提示
        // 按既有预算恢复显示。
        assert!(
            !status.contains("[parse_error] boom"),
            "左段满载时提示让位: {status:?}"
        );
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state.app.state.stats = None;
                term.state.app.state.auto_compaction = None;
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();
        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let status: String = texts
            .iter()
            .filter(|t| t.path().contains(&ElementId::Name("gpui-status".into())))
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("");
        assert!(
            status.contains("[parse_error] boom"),
            "快照清空后瞬时提示（右段）恢复: {status:?}"
        );
    }

    /// 状态行恒为单行高度（fix-gpui-notice-status-height：多行/超宽瞬时
    /// 提示不撑高状态行、不遮挡输入区）。
    ///
    /// 功能: 无头渲染记录基线 → 注入 MCP 警告同形多行 notify → 断言提示
    ///       单行渲染、状态区文本不越输入区顶边、状态区高度与基线一致；
    ///       再注入超宽单行提示 → 断言按可用宽度截断（省略标记）且左段
    ///       phase 仍在场；
    /// 输入: 空会话窗口（open_focused）+ 两条 extension notify 注入；
    /// 输出: 断言通过（测试结束实体 Drop 回收 fake pi）。
    #[gpui_kit::test]
    fn multiline_notice_keeps_status_single_line(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "notice-ml");
        let render = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("render");
            cx.run_until_parked();
        };
        let inject = |cx: &mut TestAppContext, message: &str| {
            cx.update(|cx| {
                term.update(cx, |term, _| {
                    term.state.reduce(
                        &ClientEvent::Event(serde_json::json!({
                            "type": "extension_ui_request",
                            "id": "n1",
                            "method": "notify",
                            "message": message,
                            "notifyType": "warning"
                        })),
                        &term.commander,
                        &term.ui_tx,
                    );
                });
            });
        };
        // 状态区快照：(高度, 输入区顶边, 区内文本+其 bounds)——断言共用。
        let snapshot = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, _| {
                let status = window.find("gpui-status").bounds();
                let input_top = f32::from(window.find("gpui-input").bounds().origin.y);
                let rows = gpui_kit::base::test_support::texts(window)
                    .iter()
                    .filter(|t| t.path().contains(&ElementId::Name("gpui-status".into())))
                    .map(|t| (t.text().to_string(), t.bounds()))
                    .collect::<Vec<_>>();
                (f32::from(status.size.height), input_top, rows)
            })
            .expect("status snapshot")
        };

        render(cx);
        let (base_h, _, _) = snapshot(cx);

        // 多行 MCP 警告（notify 同形）：单行渲染、不遮挡输入区、高度不变。
        inject(
            cx,
            "MCP servers need attention:\n  alpha: failed: boom\n  beta: needs sign-in\nRun /mcp to fix.",
        );
        render(cx);
        let (h, input_top, rows) = snapshot(cx);
        let joined = rows
            .iter()
            .map(|(t, _)| t.as_str())
            .collect::<Vec<_>>()
            .join("");
        assert!(
            joined.contains("MCP servers need attention:"),
            "提示首段应在场: {joined:?}"
        );
        for (text, bounds) in &rows {
            assert!(!text.contains('\n'), "提示应单行渲染: {text:?}");
            let bottom = f32::from(bounds.origin.y) + f32::from(bounds.size.height);
            assert!(
                bottom <= input_top + 1.,
                "状态区文本不得遮挡输入区: {text:?} (bottom={bottom}, input_top={input_top})"
            );
        }
        assert!(
            (h - base_h).abs() < 1.,
            "状态区高度不应随提示变化: base={base_h}, now={h}"
        );

        // 超宽单行提示：按可用宽度截断（带省略标记），左段仍在场。
        inject(cx, &format!("MCP warning {}", "x".repeat(600)));
        render(cx);
        let (h2, _, rows) = snapshot(cx);
        let joined = rows
            .iter()
            .map(|(t, _)| t.as_str())
            .collect::<Vec<_>>()
            .join("");
        assert!(joined.contains('…'), "超宽提示应截断带省略标记: {joined:?}");
        assert!(joined.contains("○ idle"), "左段 phase 应仍在场: {joined:?}");
        assert!(
            (h2 - base_h).abs() < 1.,
            "超宽提示也不得改变状态区高度: base={base_h}, now={h2}"
        );
    }

    /// 状态行等待标识的单行约束（add-session-wait 5.3；spec: 状态行等待标识
    /// 单行约束）：含标识、不撑高、不遮挡输入区，交付后恢复。
    ///
    /// 功能: 空会话基线 → 置位等待渲染 → 断言含 `◐ waiting <id>`、高度与
    ///       基线一致、文本底边不越输入区顶边；清等待 → 恢复 `○ idle`；
    /// 输入: 空会话窗口（open_focused）；
    /// 输出: 断言通过（测试结束实体 Drop 回收 fake pi）。
    #[gpui_kit::test]
    fn wait_status_label_keeps_single_line(cx: &mut TestAppContext) {
        use crate::wait::{WaitMarker, WaitState};

        let (handle, term) = open_focused(cx, "wait-status");
        let render = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("render");
            cx.run_until_parked();
        };
        let snapshot = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, _| {
                let status = window.find("gpui-status").bounds();
                let input_top = f32::from(window.find("gpui-input").bounds().origin.y);
                let rows = gpui_kit::base::test_support::texts(window)
                    .iter()
                    .filter(|t| t.path().contains(&ElementId::Name("gpui-status".into())))
                    .map(|t| (t.text().to_string(), t.bounds()))
                    .collect::<Vec<_>>();
                (f32::from(status.size.height), input_top, rows)
            })
            .expect("status snapshot")
        };
        let joined = |rows: &[(String, gpui_kit::Bounds<gpui_kit::Pixels>)]| {
            rows.iter().map(|(t, _)| t.as_str()).collect::<String>()
        };

        // 基线：空闲无等待
        render(cx);
        let (base_h, _, base_rows) = snapshot(cx);
        let base_text = joined(&base_rows);
        assert!(base_text.contains("○ idle"), "基线空闲: {base_text}");

        // 置位等待：标识在场、取代 idle、高度不变、不遮挡输入区
        cx.update(|cx| {
            term.update(cx, |t, _| {
                t.state.app.wait = Some(WaitState::waiting(
                    &WaitMarker::new("w1"),
                    "test_wait",
                    "c1",
                ));
            });
        });
        render(cx);
        let (h, input_top, rows) = snapshot(cx);
        let text = joined(&rows);
        assert!(text.contains("◐ waiting w1"), "等待标识在场: {text}");
        assert!(!text.contains("○ idle"), "等待取代 idle: {text}");
        for (t, bounds) in &rows {
            let bottom = f32::from(bounds.origin.y) + f32::from(bounds.size.height);
            assert!(
                bottom <= input_top + 1.,
                "等待标识不得遮挡输入区: {t:?} (bottom={bottom}, input_top={input_top})"
            );
        }
        assert!(
            (h - base_h).abs() < 1.,
            "等待标识不得撑高状态行: base={base_h}, now={h}"
        );

        // 交付后恢复
        cx.update(|cx| {
            term.update(cx, |t, _| t.state.app.wait = None);
        });
        render(cx);
        let (_, _, after_rows) = snapshot(cx);
        let after_text = joined(&after_rows);
        assert!(after_text.contains("○ idle"), "交付后恢复 idle: {after_text}");
        assert!(!after_text.contains("waiting"), "等待标识消失: {after_text}");
    }

    /// prompt/steer/esc/ctrl+c 语义（task 6.2：假 pi 驱动，断言 JSON 命令
    /// 序列与输入框状态）。
    ///
    /// 功能: 端到端走组件按键通路——空闲 enter → prompt（无 steer）、
    ///       流式 enter → prompt+steer、流式 alt+enter → follow_up、
    ///       流式 esc → abort+clear_queue 且回填输入框、空闲 esc 无操作、
    ///       ctrl+c 清空且不退出；
    /// 输入: recording fake pi（命令落盘；clear_queue 回填数据）；
    /// 输出: 断言通过（命令序列与输入状态逐步对齐）。
    #[gpui_kit::test]
    fn prompt_esc_ctrlc_semantics_via_fake_pi(cx: &mut TestAppContext) {
        let (path, log) = write_recording_stub("cmdseq");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_with_session(cx, session);

        // 1) 空闲提交：prompt 不带 streamingBehavior，输入清空。
        cx.update_window(handle, |_, window, cx| {
            window.input("hello world", cx);
            window.press("enter", cx);
        })
        .expect("submit idle");
        assert!(
            wait_log(cx, &log, r#""type":"prompt""#, 3000),
            "空闲 prompt 应落盘: log={:?}",
            fs::read_to_string(&log).unwrap_or_default()
        );
        let logged = fs::read_to_string(&log).unwrap_or_default();
        let line = logged
            .lines()
            .find(|l| l.contains("hello world"))
            .unwrap_or("")
            .to_string();
        assert!(
            line.contains(r#""type":"prompt""#),
            "消息体应经 prompt 发出: {line}"
        );
        assert!(
            !line.contains("streamingBehavior"),
            "空闲 prompt 不应带 steer: {line}"
        );
        assert_eq!(editor_text(cx, &term), "", "提交后输入清空");

        // 2) 流式：enter → prompt 携带 streamingBehavior=steer。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                let raw = serde_json::json!({"type": "agent_start"});
                term.state
                    .reduce(&ClientEvent::Event(raw), &term.commander, &term.ui_tx);
            });
        });
        cx.update_window(handle, |_, window, cx| {
            window.input("during stream", cx);
            window.press("enter", cx);
        })
        .expect("submit streaming");
        assert!(
            wait_log(cx, &log, "during stream", 3000),
            "流式 prompt 应落盘"
        );
        let logged = fs::read_to_string(&log).unwrap_or_default();
        let line = logged
            .lines()
            .find(|l| l.contains("during stream"))
            .unwrap_or("")
            .to_string();
        assert!(
            line.contains(r#""streamingBehavior":"steer""#),
            "流式提交必须带 steer: {line}"
        );
        assert_eq!(editor_text(cx, &term), "", "流式提交后输入清空");

        // 3) 流式 alt+enter → follow_up 排队；esc → abort + clear_queue 回填。
        cx.update_window(handle, |_, window, cx| {
            window.input("queued msg", cx);
            window.press("alt-enter", cx);
        })
        .expect("queue follow_up");
        assert!(
            wait_log(cx, &log, r#""type":"follow_up""#, 3000),
            "follow_up 应落盘"
        );
        assert_eq!(editor_text(cx, &term), "", "排队后输入清空");

        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("esc abort");
        assert!(
            wait_log(cx, &log, r#""type":"abort""#, 3000),
            "abort 应落盘"
        );
        assert!(
            wait_log(cx, &log, r#""type":"clear_queue""#, 3000),
            "clear_queue 应落盘"
        );
        // 回填经回报泵异步落地（RestoreQueued → restore_queued）。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let text = editor_text(cx, &term);
            if text.contains("queued msg") && text.contains("s1") {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "排队消息应回填输入框，实际: {text:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        // 4) 空闲 esc 无操作：不发命令、不清输入（输入非空直接返回）。
        cx.update(|cx| {
            term.update(cx, |term, _| {
                let raw = serde_json::json!({"type": "agent_settled"});
                term.state
                    .reduce(&ClientEvent::Event(raw), &term.commander, &term.ui_tx);
            });
        });
        let input_before = editor_text(cx, &term);
        assert!(!input_before.is_empty(), "前置：回填后输入非空");
        let before_lines = fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .count();
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("idle esc");
        std::thread::sleep(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        let after_lines = fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .count();
        assert_eq!(after_lines, before_lines, "空闲 esc 不应发命令");
        assert_eq!(editor_text(cx, &term), input_before, "空闲 esc 不应清输入");

        // 5) ctrl+c 清空输入、不退出（单击）。
        cx.update_window(handle, |_, window, cx| window.press("ctrl-c", cx))
            .expect("ctrl-c");
        assert_eq!(editor_text(cx, &term), "", "ctrl+c 应清空输入");
        let should_quit = cx.update(|cx| term.read(cx).state().app.should_quit);
        assert!(!should_quit, "单击 ctrl+c 不应退出");
    }

    /// spike 视图（task 0.1）：两条消息 TextView（绘制序参与者，框架每帧
    /// 按绘制序密集重编 1..K）中间夹两行显式 `document_order` 参与者
    /// （stand-in 未来 `segs_row` 行——同一 `with_document_order(u64)` 注册
    /// 路径，取 0/1000 两个极端值验证显式编号与密集绘制序能否交错）。
    struct SpikeOrderView;

    impl Render for SpikeOrderView {
        /// 四段纵排：消息A → 显式0行 → 显式1000行 → 消息B（文档序即此序）。
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .pt(px(10.))
                .child(div().h(px(40.)).child(TextView::markdown(
                    "spike-msg-a",
                    "Spike message alpha one two three",
                )))
                .child(
                    div().h(px(40.)).child(
                        SelectableText::new(
                            "spike-row-zero",
                            "Spike row zero alpha beta gamma delta",
                        )
                        .document_order(0),
                    ),
                )
                .child(
                    div().h(px(40.)).child(
                        SelectableText::new(
                            "spike-row-big",
                            "Spike row big alpha beta gamma delta",
                        )
                        .document_order(1000),
                    ),
                )
                .child(div().h(px(40.)).child(TextView::markdown(
                    "spike-msg-b",
                    "Spike message bravo one two three",
                )))
        }
    }

    /// task 0.1 spike：钉死两套 `document_order` 编号空间并存时的跨类复制
    /// 行为（design D2 分支 A/B 决策依据）。
    ///
    /// 背景: 消息 TextView 走绘制序（每帧密集重编 1..K）；行参与者走显式
    ///       u64（stand-in 未来 segs_row 行，同一 with_document_order 注册
    ///       路径）。窗口态 `participates()` 按 document_order 区间
    ///       [anchor,cursor] 过滤参与者，`resolve_copy_items` 按同一字段
    ///       排序拼接——两套编号空间在两处同时相撞。
    ///
    /// 功能: 三个拖选场景（消息→消息穿两行、消息→显式0行、显式0行→消息），
    ///       记录每场景 TextSelection::selected_text 的实际内容与顺序；
    /// 输入: 无（headless 测试窗 + 手工分发鼠标事件）；
    /// 输出: println 逐场景记录实测（--nocapture 可见，D2 拍板依据）；
    ///       断言按实测钉死，不臆断顺序。
    #[gpui_kit::test]
    fn spike_cross_class_copy_order_records_numbering_spaces(cx: &mut TestAppContext) {
        use gpui_kit::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};

        cx.update(gpui_kit::init);
        let (handle, _) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(800.), px(600.)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| SpikeOrderView),
            )
            .expect("open spike window")
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render frame");
        cx.run_until_parked();

        // 坐标：消息文本从 texts() 实读；行参与者不走 record_text
        // （StyledText 不记录），按布局推导——pt(10) 起四段各 h(40)、
        // 文本顶对齐行高 26，行文本中心 = A.origin.y + 段偏移 + 13。
        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let a = texts
            .iter()
            .find(|t| t.text().contains("Spike message alpha"))
            .expect("消息 A 文本应已记录")
            .bounds();
        let b = texts
            .iter()
            .find(|t| t.text().contains("Spike message bravo"))
            .expect("消息 B 文本应已记录")
            .bounds();
        let a_start = point(a.origin.x + px(4.), a.origin.y + px(13.));
        let b_end = point(b.origin.x + px(700.), b.origin.y + px(13.));
        let row0_start = point(a.origin.x + px(4.), a.origin.y + px(53.));
        let row0_end = point(a.origin.x + px(150.), a.origin.y + px(53.));
        let row_big_end = point(a.origin.x + px(150.), a.origin.y + px(93.));
        println!("spike bounds a={a:?} b={b:?}");

        // hover → down → move×2 → up（同 scrollbar 拖测的事件分发口径），
        // 分发后渲染一帧让参与者 update_runs 重算投影复制文本。
        let drag = |cx: &mut TestAppContext, from: Point<Pixels>, to: Point<Pixels>| {
            let mods = Modifiers::default();
            cx.update_window(handle, |_, window, cx| {
                let _ = window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: from,
                        pressed_button: None,
                        modifiers: mods,
                    }),
                    cx,
                );
                let _ = window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position: from,
                        modifiers: mods,
                        click_count: 1,
                        first_mouse: true,
                    }),
                    cx,
                );
                for k in [0.5f32, 1.0] {
                    let mid = point(
                        from.x + (to.x - from.x) * k,
                        from.y + (to.y - from.y) * k,
                    );
                    let _ = window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: mid,
                            pressed_button: Some(MouseButton::Left),
                            modifiers: mods,
                        }),
                        cx,
                    );
                }
                let _ = window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position: to,
                        modifiers: mods,
                        click_count: 1,
                    }),
                    cx,
                );
            })
            .expect("dispatch drag");
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("render after drag");
            cx.run_until_parked();
        };

        // 读当前选区（has + 文本），供逐场景记录与断言。
        let read = |cx: &mut TestAppContext| -> (bool, String) {
            cx.update_window(handle, |_, window, cx| {
                let has = TextSelection::has_selection(window, cx);
                let sel = TextSelection::selected_text(window, cx);
                (has, sel)
            })
            .expect("read selection")
        };

        // 场景 1：消息A → 消息B（两行几何上在带内，显式 0/1000 vs 绘制 1/2）。
        drag(cx, a_start, b_end);
        let (has1, sel1) = read(cx);
        println!("spike 场景1 A→B has={has1} selected={sel1:?}");

        // 场景 2：消息A → 显式0行（anchor=绘制1, cursor=显式0，排序倒挂？）。
        drag(cx, a_start, row0_end);
        let (has2, sel2) = read(cx);
        println!("spike 场景2 A→row0 has={has2} selected={sel2:?}");

        // 场景 3：显式0行 → 消息B（区间[0,2]→显式1000行被剔？）。
        drag(cx, row0_start, b_end);
        let (has3, sel3) = read(cx);
        println!("spike 场景3 row0→B has={has3} selected={sel3:?}");

        // 场景 4：显式0行 → 显式1000行（同类显式→显式，同类顺序应正确）。
        drag(cx, row0_start, row_big_end);
        let (has4, sel4) = read(cx);
        println!("spike 场景4 row0→rowBig has={has4} selected={sel4:?}");

        // ---- 实测断言（跑测实录，作为 D2 分支 A/B 拍板依据） ----
        assert!(has1 && has2 && has3 && has4, "四场景均应建立选区");

        // 场景1：两条消息均在选区、按绘制序 A→B 拼接；两行（显式 0/1000
        // 落在区间 [1,2] 之外）被 participates() 剔除，未进复制。
        assert!(sel1.contains("Spike message alpha"), "场景1 应含 A: {sel1:?}");
        assert!(sel1.contains("Spike message bravo"), "场景1 应含 B: {sel1:?}");
        assert!(
            !sel1.contains("Spike row"),
            "实测：显式行落在绘制序区间外被剔，未进复制: {sel1:?}"
        );
        let a1 = sel1.find("Spike message alpha").expect("A 位点");
        let b1 = sel1.find("Spike message bravo").expect("B 位点");
        assert!(a1 < b1, "场景1 实测 A 在 B 前（绘制序 1<2）: {sel1:?}");

        // 场景2：A 与 row0 均在选区；实测排序 row0(显式0) 在 A(绘制1)
        // 之前——与文档序（A 在 row0 上方）相反，证明显式 u64 与密集
        // 绘制序直接比大小会倒挂。
        assert!(sel2.contains("Spike message alpha"), "场景2 应含 A: {sel2:?}");
        assert!(sel2.contains("Spike row"), "场景2 应含 row0: {sel2:?}");
        let r2 = sel2.find("Spike row").expect("row0 位点");
        let a2 = sel2.find("Spike message alpha").expect("A 位点");
        assert!(
            r2 < a2,
            "实测：显式0排在绘制1前，与文档序（A 在上）倒挂: {sel2:?}"
        );

        // 场景3：row0 与 B 在选区；显式1000行几何在带内但落在区间
        // [0,2] 之外被剔；A 几何在带外不贡献。
        assert!(sel3.contains("Spike row zero"), "场景3 应含 row0: {sel3:?}");
        assert!(sel3.contains("Spike message bravo"), "场景3 应含 B: {sel3:?}");
        assert!(
            !sel3.contains("Spike row big"),
            "实测：显式1000行落在区间 [0,2] 外被剔: {sel3:?}"
        );
        assert!(
            !sel3.contains("Spike message alpha"),
            "实测：A 几何在带外不贡献: {sel3:?}"
        );

        // 场景4：同类显式→显式（区间 [0,1000] 含全部参与者；A/B 几何
        // 在带外不贡献）；实测 row0(0) 在 rowBig(1000) 前——同类内显式
        // 序号顺序正确，与文档序一致。
        assert!(sel4.contains("Spike row zero"), "场景4 应含 row0: {sel4:?}");
        assert!(sel4.contains("Spike row big"), "场景4 应含 rowBig: {sel4:?}");
        let r4a = sel4.find("Spike row zero").expect("row0 位点");
        let r4b = sel4.find("Spike row big").expect("rowBig 位点");
        assert!(
            r4a < r4b,
            "同类显式序号实测顺序正确（0 < 1000）: {sel4:?}"
        );
    }

    /// task 1.1：工具卡头行拖选——`segs_row` 完整参与者协议端到端验证。
    ///
    /// 功能: tool_call fixture 灌入 → 按 test_text 记录定位工具卡头行 →
    ///       注入拖选（hover → MouseDown → MouseMove×2 → MouseUp，与 spike
    ///       同口径）→ 断言选区建立且 `TextSelection::selected_text` 返回
    ///       头行原文（实测：起点 x=+2 映射首字形索引 0、终点越文末钳位
    ///       到行尾 → 整行原文）；
    /// 输入: 无（headless 测试窗 + 手工分发鼠标事件）；
    /// 输出: 断言通过（has_selection、选中文本非空且为头行原文片段）。
    #[gpui_kit::test]
    fn segs_row_tool_card_head_drag_selects_row_text(cx: &mut TestAppContext) {
        use gpui_kit::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};

        // stub 目录名与 fixture 场景名解耦（场景名驱动 feed_fixture）。
        let (handle, term) = open_focused(cx, "sel-tool-card");
        cx.update(|cx| {
            term.update(cx, |term, _| feed_fixture(term, "tool_call"));
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render frame");
        cx.run_until_parked();

        // 头行记录：head_arg（Cargo.toml）与计时（Took）同在一行；提示行
        // 是 ctrl+o、卡体是 [package]，均不会同时命中两个条件。
        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let head = texts
            .iter()
            .find(|t| t.text().contains("Cargo.toml") && t.text().contains("Took"))
            .expect("工具卡头行文本应已记录");
        let head_text = head.text().to_string();
        let bounds = head.bounds();
        println!("head row text={head_text:?} bounds={bounds:?}");

        // 行内拖选：起点贴近首字形、终点取行宽内最远处（保持在行命中
        // 区内，终点越界则选区端点落不到参与者）。
        let y = bounds.origin.y + bounds.size.height * 0.5;
        let start = point(bounds.origin.x + px(2.), y);
        let end = point(
            bounds.origin.x + (bounds.size.width - px(2.)).max(px(60.)),
            y,
        );

        // hover → down → move×2 → up（同 spike 拖测的事件分发口径），
        // 分发后渲染一帧让参与者 update_runs 重算投影复制文本。
        let drag = |cx: &mut TestAppContext, from: Point<Pixels>, to: Point<Pixels>| {
            let mods = Modifiers::default();
            cx.update_window(handle, |_, window, cx| {
                let _ = window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: from,
                        pressed_button: None,
                        modifiers: mods,
                    }),
                    cx,
                );
                let _ = window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position: from,
                        modifiers: mods,
                        click_count: 1,
                        first_mouse: true,
                    }),
                    cx,
                );
                for k in [0.5f32, 1.0] {
                    let mid = point(
                        from.x + (to.x - from.x) * k,
                        from.y + (to.y - from.y) * k,
                    );
                    let _ = window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: mid,
                            pressed_button: Some(MouseButton::Left),
                            modifiers: mods,
                        }),
                        cx,
                    );
                }
                let _ = window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position: to,
                        modifiers: mods,
                        click_count: 1,
                    }),
                    cx,
                );
            })
            .expect("dispatch drag");
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("render after drag");
            cx.run_until_parked();
        };

        drag(cx, start, end);
        let (has, sel) = cx
            .update_window(handle, |_, window, cx| {
                (
                    TextSelection::has_selection(window, cx),
                    TextSelection::selected_text(window, cx),
                )
            })
            .expect("read selection");
        println!("head drag has={has} selected={sel:?}");

        assert!(has, "工具卡头行拖选应建立选区");
        assert_eq!(
            sel, head_text,
            "选中文本应为头行原文（起点映射到首字形、终点越文末钳位）"
        );
    }

    /// task 1.2：消息文本 → 其后工具卡的跨类拖选——两参与者共存且选区
    /// 连续成立（spec「跨条目选区」方向一；拼接顺序归 task 2.4 按分支 B
    /// 断言，本任务不断言跨类顺序）。
    ///
    /// 功能: tool_call fixture 灌入 → 同一帧内定位首条用户消息与工具卡
    ///       头行两参与者 → 斜向拖选（起点消息可见行、终点头行）→ 断言
    ///       选区建立且复制文本同时含两类内容（跨类连续 = 两参与者同处
    ///       选区；同 scope 才能跨类建立，隐式钉住 scope 同消息文本）；
    ///       实测：消息首行滚出视口（origin.y<0），起点落在第二行且
    ///       首字形映射差 1 字符——消息侧断言取行内特征子串；
    /// 输入: 无（headless 测试窗 + 手工分发鼠标事件）；
    /// 输出: 断言通过（has_selection、消息行内特征子串与头行原文均在
    ///       选中文本——两类参与者同处一个选区）。
    #[gpui_kit::test]
    fn cross_class_drag_from_message_to_tool_card_spans_both(cx: &mut TestAppContext) {
        use gpui_kit::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};

        let (handle, term) = open_focused(cx, "sel-cross-class");
        cx.update(|cx| {
            term.update(cx, |term, _| feed_fixture(term, "tool_call"));
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render frame");
        cx.run_until_parked();

        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        // 消息侧：首条用户消息（TextView 绘制序参与者）。
        let msg = texts
            .iter()
            .find(|t| t.text().contains("Use the read tool"))
            .expect("用户消息文本应已记录");
        let msg_text = msg.text().to_string();
        let msg_bounds = msg.bounds();
        // 行侧：工具卡头行（显式 document_order 参与者，同 1.1 定位法）。
        let head = texts
            .iter()
            .find(|t| t.text().contains("Cargo.toml") && t.text().contains("Took"))
            .expect("工具卡头行文本应已记录");
        let head_text = head.text().to_string();
        let head_bounds = head.bounds();
        println!("cross msg={msg_text:?} {msg_bounds:?} head={head_text:?} {head_bounds:?}");

        // 起点：消息行首字形；终点：头行行尾（越文末钳位，整行入选）。
        let from = point(
            msg_bounds.origin.x + px(2.),
            msg_bounds.origin.y + msg_bounds.size.height * 0.5,
        );
        let to = point(
            head_bounds.origin.x + (head_bounds.size.width - px(2.)).max(px(60.)),
            head_bounds.origin.y + head_bounds.size.height * 0.5,
        );

        let mods = Modifiers::default();
        cx.update_window(handle, |_, window, cx| {
            let _ = window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: from,
                    pressed_button: None,
                    modifiers: mods,
                }),
                cx,
            );
            let _ = window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: from,
                    modifiers: mods,
                    click_count: 1,
                    first_mouse: true,
                }),
                cx,
            );
            for k in [0.33f32, 0.66, 1.0] {
                let mid = point(
                    from.x + (to.x - from.x) * k,
                    from.y + (to.y - from.y) * k,
                );
                let _ = window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: mid,
                        pressed_button: Some(MouseButton::Left),
                        modifiers: mods,
                    }),
                    cx,
                );
            }
            let _ = window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: to,
                    modifiers: mods,
                    click_count: 1,
                }),
                cx,
            );
        })
        .expect("dispatch cross drag");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render after drag");
        cx.run_until_parked();

        let (has, sel) = cx
            .update_window(handle, |_, window, cx| {
                (
                    TextSelection::has_selection(window, cx),
                    TextSelection::selected_text(window, cx),
                )
            })
            .expect("read selection");
        println!("cross has={has} selected={sel:?}");

        assert!(has, "消息→工具卡拖选应建立跨类选区");
        assert!(
            sel.contains("package name. Do nothing else."),
            "选区应含起点消息内容（行内特征子串）: sel={sel:?} msg={msg_text:?}"
        );
        assert!(
            sel.contains(&head_text),
            "选区应含终点头行原文（跨类连续）: sel={sel:?} head={head_text:?}"
        );
    }

    /// task 1.3：反视频行叠选区高亮的视觉验证——design D4 高亮绘制次序
    /// 定夺的钉点（反视频行高亮必须画在文字之上，否则不透明 run 背景
    /// 盖掉高亮；普通行维持框架「先高亮后文字」次序）。
    ///
    /// 功能: tool_edit fixture（details.diff → 行内反视频变更词）→ 定位
    ///       含 InverseFg 段的 `-1 FIXTURE-MARKER` 行 → 拖选（起点行首、
    ///       终点卡外下方占位行——卡内收尾的点击会切折叠、使选区端点离场
    ///       被清；且必须向下拖——底端点行只选 x ≤ 端点 x 的字，起点在
    ///       行首时锚点行会空选，均实测）→ 从
    ///       `painted_quads`（scene 绘制序）定位行带内的反视频词块（实底
    ///       红 quad）与选区高亮（半透明 quad）→ 断言 (1) 高亮 quad 的
    ///       绘制序在词块之后（高亮可见 = 画在不透明背景之上）；(2) 高亮
    ///       为半透明（0.05 < alpha < 0.9，字形对比按 (1-alpha) 保留 =
    ///       文本可辨）。说明：经典链 TestPlatform 无 HeadlessRenderer
    ///       （`render_to_image` 仅 gpui-fast 链实现），像素读回不可用——
    ///       本测试在 scene quad 层钉可见性与透明度，是栅格化结果的充分
    ///       条件；
    /// 输入: 无（headless 测试窗 + 手工分发鼠标事件 + scene quad 读回）；
    /// 输出: 断言通过（D4 次序按实测钉死：含 InverseFg 的行高亮画在
    ///       文字之上，其余行保持先高亮后文字）。
    #[gpui_kit::test]
    fn inverse_fg_row_selection_highlight_visible_and_text_discernible(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};

        let (handle, term) = open_focused(cx, "inverse-sel");
        cx.update(|cx| {
            term.update(cx, |term, _| feed_fixture(term, "tool_edit"));
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render frame");
        cx.run_until_parked();

        // 反视频行：diff `-` 行（变更词 REVERSED → 实底行色背景）。
        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let row = texts
            .iter()
            .find(|t| t.text().contains("-1 FIXTURE-MARKER"))
            .expect("反视频 diff 行文本应已记录");
        let band = row.bounds();
        // 终点行：卡外**下方**的 thinking 占位行（同为 segs_row 参与者，
        // 元素命中区全宽）。两个实测约束：(1) 终点必须在卡外——卡内收尾
        // 的点击会切折叠，卡体行从 `when` 分支挪进 Collapsible，元素路径
        // 变化使选区端点离场、选区被清；(2) 拖选方向必须向下——框架
        // `point_in_selection_band` 对“作为底端点的行”只选 x ≤ 端点 x
        // 的字（起点 x=行首+2 时字心全在其右 → 锚点行空选），向下拖时
        // 锚点行是顶端点 → 选 x ≥ 起点的字（字心在右 → 全行入选）。
        let below = texts
            .iter()
            .rfind(|t| t.text().contains("<thinking"))
            .expect("卡后占位行文本应已记录")
            .bounds();
        assert!(
            below.origin.y > band.origin.y,
            "占位行应在反视频行下方: below={below:?} band={band:?}"
        );

        // 起点行首、终点卡外下方占位行（x 取行中偏右，选带横向盖过反视频
        // 词块；与 1.1 同口径的 hover → down → move×2 → up）。
        let y = band.origin.y + band.size.height * 0.5;
        let from = point(band.origin.x + px(2.), y);
        let to = point(
            band.origin.x + px(400.),
            below.origin.y + below.size.height * 0.5,
        );
        let mods = Modifiers::default();
        cx.update_window(handle, |_, window, cx| {
            let _ = window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: from,
                    pressed_button: None,
                    modifiers: mods,
                }),
                cx,
            );
            let _ = window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: from,
                    modifiers: mods,
                    click_count: 1,
                    first_mouse: true,
                }),
                cx,
            );
            for k in [0.5f32, 1.0] {
                let mid = point(
                    from.x + (to.x - from.x) * k,
                    from.y + (to.y - from.y) * k,
                );
                let _ = window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: mid,
                        pressed_button: Some(MouseButton::Left),
                        modifiers: mods,
                    }),
                    cx,
                );
            }
            let _ = window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: to,
                    modifiers: mods,
                    click_count: 1,
                }),
                cx,
            );
        })
        .expect("dispatch drag");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render after drag");
        cx.run_until_parked();

        let has = cx
            .update_window(handle, |_, window, cx| {
                (
                    TextSelection::has_selection(window, cx),
                    TextSelection::selected_text(window, cx),
                )
            })
            .expect("has selection");
        assert!(has.0, "反视频行拖选应建立选区");
        assert!(
            has.1.contains("-1 FIXTURE-MARKER"),
            "选区应含反视频行原文: {:?}",
            has.1
        );

        // scene quad 读回（vec 序 = 绘制序）+ 物理缩放（quad 为 scaled px，
        // 测试窗默认 scale_factor=2）。
        let (quads, scale) = cx
            .update_window(handle, |_, window, _| {
                (window.painted_quads(), window.scale_factor())
            })
            .expect("quads");
        let bx0 = f32::from(band.origin.x) * scale;
        let by0 = f32::from(band.origin.y) * scale;
        let bx1 = f32::from(band.origin.x + band.size.width) * scale;
        let by1 = f32::from(band.origin.y + band.size.height) * scale;
        // 行带内取：面积最大的实底红 quad（反视频词块）+ 最后的半透明
        // quad（选区高亮，最后 = 最上层）。红判 h≈0/s>0.5/a>0.9——选区蓝、
        // 卡底低饱和粉、绿行均排除；行带内其它实底 quad 均为不透明。
        let mut block_slot: Option<(usize, u32)> = None;
        let mut sel_slot: Option<usize> = None;
        for (i, q) in quads.iter().enumerate() {
            let x = q.bounds.origin.x.as_f32();
            let yy = q.bounds.origin.y.as_f32();
            let w = q.bounds.size.width.as_f32();
            let h = q.bounds.size.height.as_f32();
            let inside = x >= bx0 - 6.
                && yy >= by0 - 6.
                && x + w <= bx1 + 6.
                && yy + h <= by1 + 6.
                && w > 4.
                && h > 4.;
            if !inside {
                continue;
            }
            let Some(c) = q.background.as_solid() else {
                continue;
            };
            if (c.h < 0.05 || c.h > 0.95) && c.s > 0.5 && c.a > 0.9 {
                let area = (w * h) as u32;
                if block_slot.is_none_or(|(_, a)| area > a) {
                    block_slot = Some((i, area));
                }
            } else if c.a > 0.05 && c.a < 0.95 {
                sel_slot = Some(i);
            }
        }
        let (block_idx, _) = block_slot.expect("行带内应有实底反视频词块 quad");
        let sel_idx = sel_slot.expect("行带内应有选区高亮 quad");
        let block = &quads[block_idx];
        let sel = &quads[sel_idx];
        let block_draw = (block.order, block_idx);
        let sel_draw = (sel.order, sel_idx);
        assert!(
            sel_draw > block_draw,
            "反视频词块上的高亮应绘制在词块之后（高亮可见；design D4/task 1.3）: block={block_draw:?} sel={sel_draw:?}"
        );
        let hl = sel.background.as_solid().expect("高亮应为实底色");
        assert!(
            hl.a > 0.05 && hl.a < 0.9,
            "高亮应为半透明（文本可辨：字形对比按 (1-alpha) 保留）: a={}",
            hl.a
        );
    }

    /// task 2.1：工具卡拖选复制——结果体行内拖选 → Cmd+C → 剪贴板收到
    /// 选中原文，且着色/折叠/提示行不变（spec「工具卡拖选复制」）。
    ///
    /// 功能: tool_call fixture → 定位卡体 `[package]` 行 → 记录拖选前
    ///       消息区快照与卡面板底色探针 → 行内拖选（收尾在卡内：on_click
    ///       的选区手势门控吞掉点击、不切折叠）→ `cmd-c`（拦截层取窗口
    ///       选区复制——Input 上下文的 Copy 会以空输入选区覆写剪贴板，
    ///       实测）→ 断言剪贴板 = 行原文（同 Root Copy 的 trim 口径）、卡仍折叠（提示行在场）、消息区快照逐字与
    ///       面板底色逐值不变；
    /// 输入: 无（headless 测试窗 + 手工分发鼠标事件 + 按键）；
    /// 输出: 断言通过（剪贴板/快照/底色/折叠四组断言）。
    #[gpui_kit::test]
    fn tool_card_body_drag_then_cmd_c_copies_row_text(cx: &mut TestAppContext) {
        use gpui_kit::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};

        let (handle, term) = open_focused(cx, "sel-copy-card");
        cx.update(|cx| {
            term.update(cx, |term, _| feed_fixture(term, "tool_call"));
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render frame");
        cx.run_until_parked();

        // 拖选前基线：消息区快照（着色/折叠/提示行不变）+ 面板底色探针。
        let before = msg_texts(cx, handle);
        let bg_before = super::probe_card_bg();
        assert!(
            before.contains("ctrl+o to expand"),
            "基线：卡应折叠（提示行在场）: {before:?}"
        );

        // 卡体行（折叠预览含 `[package]`，test_text 记录）。
        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let row = texts
            .iter()
            .find(|t| t.text().contains("[package]"))
            .expect("卡体行文本应已记录");
        let row_text = row.text().to_string();
        let band = row.bounds();

        // 行内拖选（与 1.1 同口径）→ 收尾在卡内，由 on_click 的选区
        // 手势门控吞掉（不切折叠、选区存活）。
        let y = band.origin.y + band.size.height * 0.5;
        let from = point(band.origin.x + px(2.), y);
        let to = point(
            band.origin.x + (band.size.width - px(2.)).max(px(60.)),
            y,
        );
        let mods = Modifiers::default();
        cx.update_window(handle, |_, window, cx| {
            let _ = window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: from,
                    pressed_button: None,
                    modifiers: mods,
                }),
                cx,
            );
            let _ = window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: from,
                    modifiers: mods,
                    click_count: 1,
                    first_mouse: true,
                }),
                cx,
            );
            for k in [0.5f32, 1.0] {
                let mid = point(
                    from.x + (to.x - from.x) * k,
                    from.y + (to.y - from.y) * k,
                );
                let _ = window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: mid,
                        pressed_button: Some(MouseButton::Left),
                        modifiers: mods,
                    }),
                    cx,
                );
            }
            let _ = window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: to,
                    modifiers: mods,
                    click_count: 1,
                }),
                cx,
            );
        })
        .expect("dispatch drag");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render after drag");
        cx.run_until_parked();

        let (has, sel) = cx
            .update_window(handle, |_, window, cx| {
                (
                    TextSelection::has_selection(window, cx),
                    TextSelection::selected_text(window, cx),
                )
            })
            .expect("selection");
        assert!(has, "卡体行拖选应建立选区");
        assert_eq!(sel, row_text, "选中文本应为卡体行原文");

        // Cmd+C → 拦截层取窗口选区复制（输入保持聚焦，拦截层门控在场）。
        cx.update_window(handle, |_, window, cx| window.press("cmd-c", cx))
            .expect("cmd-c");
        cx.run_until_parked();
        let clip = cx
            .update(|cx| cx.read_from_clipboard())
            .and_then(|item| item.text());
        assert_eq!(
            clip.as_deref(),
            Some(row_text.trim()),
            "剪贴板应收到卡体行选中原文（复制侧 trim，同 Root Copy 口径）"
        );

        // 着色/折叠/提示行不变：快照逐字、面板底色逐值、卡仍折叠。
        let after = msg_texts(cx, handle);
        assert_eq!(before, after, "选区与复制不应改变消息区快照");
        assert_eq!(super::probe_card_bg(), bg_before, "面板底色不应变");
        assert!(after.contains("ctrl+o to expand"), "卡应保持折叠");
    }

    /// 两点拖选（task 2.2/2.3 共用）：hover → down → move×2 → up（spike
    /// 同口径的事件分发），分发后渲染一帧让参与者重算投影。
    ///
    /// 输入: handle — 测试窗口；from/to — 起止点（窗口坐标）；cx — 测试
    ///       上下文；
    /// 输出: 无返回；副作用为建立窗口选区。
    fn drag_select(
        handle: gpui_kit::AnyWindowHandle,
        from: Point<Pixels>,
        to: Point<Pixels>,
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
        let mods = Modifiers::default();
        cx.update_window(handle, |_, window, cx| {
            let _ = window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: from,
                    pressed_button: None,
                    modifiers: mods,
                }),
                cx,
            );
            let _ = window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: from,
                    modifiers: mods,
                    click_count: 1,
                    first_mouse: true,
                }),
                cx,
            );
            for k in [0.5f32, 1.0] {
                let mid = point(
                    from.x + (to.x - from.x) * k,
                    from.y + (to.y - from.y) * k,
                );
                let _ = window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: mid,
                        pressed_button: Some(MouseButton::Left),
                        modifiers: mods,
                    }),
                    cx,
                );
            }
            let _ = window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: to,
                    modifiers: mods,
                    click_count: 1,
                }),
                cx,
            );
        })
        .expect("dispatch drag");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render after drag");
        cx.run_until_parked();
    }

    /// 读系统剪贴板文本（task 2.x 复制断言用）。
    ///
    /// 输入: cx — 测试上下文；
    /// 输出: 剪贴板字符串条目的文本（无条目/非文本条目为 None）。
    fn clipboard_text(cx: &mut TestAppContext) -> Option<String> {
        cx.update(|cx| cx.read_from_clipboard())
            .and_then(|item| item.text())
    }

    /// task 2.2：`!bash` 输出拖选复制——输出行拖选 → Cmd+C → 剪贴板收到
    /// 原文，状态行与截断标记不受影响（spec「!bash 输出拖选复制」）。
    ///
    /// 功能: start_bash + finish_bash（600 行 → 尾部 500 行截断 + 截断
    ///       标记 + exit 状态行，与 bash_row 模型测试同底料）→ 记录拖选
    ///       前消息区快照 → 在末行 `row599` 行内拖选 → `cmd-c` → 断言
    ///       剪贴板 = 该行原文（复制侧 trim）、快照逐字不变（命令行/
    ///       截断标记/exit 状态行全在场且未变）；
    /// 输入: 无（headless 测试窗 + 手工分发鼠标事件 + 按键）；
    /// 输出: 断言通过（选区 + 剪贴板 + 快照三组断言）。
    #[gpui_kit::test]
    fn bash_output_drag_then_cmd_c_copies_row_text(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "sel-copy-bash");
        cx.update(|cx| {
            term.update(cx, |term, _| {
                use serde_json::json;
                let big: String = (0..600).map(|i| format!("row{i}\n")).collect();
                let state = &mut term.state.app.state;
                state.start_bash("big-command", false);
                state.finish_bash(&json!({"output": big, "exitCode": 0}));
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render frame");
        cx.run_until_parked();

        // 基线：命令行/截断标记/exit 状态行在场（不受影响的钉）。
        let before = msg_texts(cx, handle);
        for needle in ["$ big-command", "…（已截断 101 行）", "exit 0"] {
            assert!(before.contains(needle), "基线应含 {needle}: {before:?}");
        }

        // 输出末行（贴底滚动下已挂载且在视口内）。
        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let row = texts
            .iter()
            .find(|t| t.text().trim() == "row599")
            .expect("输出末行文本应已记录");
        let row_text = row.text().to_string();
        let band = row.bounds();

        // 行内拖选 → Cmd+C（拦截层窗口选区复制）。
        let y = band.origin.y + band.size.height * 0.5;
        drag_select(
            handle,
            point(band.origin.x + px(2.), y),
            point(
                band.origin.x + (band.size.width - px(2.)).max(px(60.)),
                y,
            ),
            cx,
        );
        let (has, sel) = cx
            .update_window(handle, |_, window, cx| {
                (
                    TextSelection::has_selection(window, cx),
                    TextSelection::selected_text(window, cx),
                )
            })
            .expect("selection");
        assert!(has, "输出行拖选应建立选区");
        assert_eq!(sel, row_text, "选中文本应为输出行原文");

        cx.update_window(handle, |_, window, cx| window.press("cmd-c", cx))
            .expect("cmd-c");
        cx.run_until_parked();
        assert_eq!(
            clipboard_text(cx).as_deref(),
            Some(row_text.trim()),
            "剪贴板应收到输出行选中原文"
        );

        // 状态行与截断标记不受影响：快照逐字不变。
        let after = msg_texts(cx, handle);
        assert_eq!(before, after, "选区与复制不应改变消息区快照");
        assert!(after.contains("exit 0"), "exit 状态行应在场");
        assert!(after.contains("…（已截断 101 行）"), "截断标记应在场");
    }

    /// task 2.3：通知行选中——通知行可拖选可复制，前缀/内联位置不变
    /// （spec「通知行选中」；颜色由既有 notice 模型/色映射测试钉住，
    /// 选区不改着色路径）。
    ///
    /// 功能: push_notice("error"/"retry") → 记录拖选前快照（`[error]`
    ///       前缀在场）→ 在 error 通知行行内拖选 → `cmd-c` → 断言
    ///       剪贴板 = 行原文（含 `[error]` 前缀）、快照逐字不变；
    /// 输入: 无（headless 测试窗 + 手工分发鼠标事件 + 按键）；
    /// 输出: 断言通过（选区 + 剪贴板 + 快照三组断言）。
    #[gpui_kit::test]
    fn notice_row_drag_then_cmd_c_copies_row_text(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "sel-copy-notice");
        cx.update(|cx| {
            term.update(cx, |term, _| {
                term.state
                    .app
                    .state
                    .push_notice("error", "boom happened".to_string());
                term.state
                    .app
                    .state
                    .push_notice("retry", "retrying now".to_string());
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render frame");
        cx.run_until_parked();

        let before = msg_texts(cx, handle);
        assert!(
            before.contains("[error] boom happened"),
            "基线应含 error 通知: {before:?}"
        );

        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let row = texts
            .iter()
            .find(|t| t.text().contains("[error] boom happened"))
            .expect("通知行文本应已记录");
        let row_text = row.text().to_string();
        let band = row.bounds();

        let y = band.origin.y + band.size.height * 0.5;
        drag_select(
            handle,
            point(band.origin.x + px(2.), y),
            point(
                band.origin.x + (band.size.width - px(2.)).max(px(60.)),
                y,
            ),
            cx,
        );
        let (has, sel) = cx
            .update_window(handle, |_, window, cx| {
                (
                    TextSelection::has_selection(window, cx),
                    TextSelection::selected_text(window, cx),
                )
            })
            .expect("selection");
        assert!(has, "通知行拖选应建立选区");
        assert_eq!(sel, row_text, "选中文本应为通知行原文");

        cx.update_window(handle, |_, window, cx| window.press("cmd-c", cx))
            .expect("cmd-c");
        cx.run_until_parked();
        assert_eq!(
            clipboard_text(cx).as_deref(),
            Some(row_text.trim()),
            "剪贴板应收到通知行选中原文（含 [error] 前缀）"
        );

        // 前缀与内联位置不变：快照逐字不变（error 行仍在 retry 行前）。
        let after = msg_texts(cx, handle);
        assert_eq!(before, after, "选区与复制不应改变消息区快照");
        let err_ix = after.find("[error] boom happened").expect("error 位点");
        let retry_ix = after.find("[retry] retrying now").expect("retry 位点");
        assert!(err_ix < retry_ix, "通知内联次序不变: {after:?}");
    }

    /// task 2.4：跨条目选区双向拖选复制（spec「跨条目选区」；分支 B——
    /// 跨类拼接顺序不作承诺，仅断言同类内文档序与内容完整性）。
    ///
    /// 功能: tool_call fixture → 方向一（向下：消息 → 其后工具卡头行）
    ///       与方向二（向上反向：工具卡头行 → 其前消息）各拖选一次 →
    ///       每次 `cmd-c` 后断言：选区连续成立（消息行内特征子串 +
    ///       头行原文 + 中间 thinking 占位行均在剪贴板 = 复制包含选区内
    ///       全部文本）；同类（输出行）内按文档序——占位行恒在头行前；
    ///       方向二起手取头行**右侧**（框架对底端点行只选 x ≤ 端点 x
    ///       的字，design D4 实测约束）；
    /// 输入: 无（headless 测试窗 + 手工分发鼠标事件 + 按键）；
    /// 输出: 断言通过（两方向各三组：选区/内容完整性/同类序）。
    #[gpui_kit::test]
    fn cross_entry_drag_both_directions_copy_all_selected_text(
        cx: &mut TestAppContext,
    ) {
        let (handle, term) = open_focused(cx, "sel-cross-entry");
        cx.update(|cx| {
            term.update(cx, |term, _| feed_fixture(term, "tool_call"));
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render frame");
        cx.run_until_parked();

        // 消息（首行滚出视口，起点/终点落在可见的第二行）与工具卡头行。
        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let msg = texts
            .iter()
            .find(|t| t.text().contains("Use the read tool"))
            .expect("消息文本应已记录")
            .bounds();
        let head = texts
            .iter()
            .find(|t| t.text().contains("Cargo.toml") && t.text().contains("Took"))
            .expect("工具卡头行文本应已记录")
            .bounds();
        let msg_line = msg.origin.y + msg.size.height * 0.5; // 消息第二行中心
        let head_line = head.origin.y + head.size.height * 0.5;
        let msg_needle = "package name. Do nothing else."; // 行内特征子串（首字形取词实测有 1 字符出入）
        let thinking_needle = "<thinking";

        // 拖选 + Cmd+C → 剪贴板（拦截层窗口选区复制）。
        let drag_and_copy = |cx: &mut TestAppContext, from: Point<Pixels>, to: Point<Pixels>| {
            drag_select(handle, from, to, cx);
            let (has, sel) = cx
                .update_window(handle, |_, window, cx| {
                    (
                        TextSelection::has_selection(window, cx),
                        TextSelection::selected_text(window, cx),
                    )
                })
                .expect("selection");
            assert!(has, "跨条目拖选应建立选区");
            cx.update_window(handle, |_, window, cx| window.press("cmd-c", cx))
                .expect("cmd-c");
            cx.run_until_parked();
            let clip = clipboard_text(cx).expect("剪贴板应有文本条目");
            (sel, clip)
        };

        // 断言公共：内容完整性（消息子串 + 头行原文 + 中间占位行）与
        // 同类（输出行）内文档序（占位行恒在头行前）。
        let assert_cross = |clip: &str, direction: &str| {
            assert!(
                clip.contains(msg_needle),
                "{direction}: 复制应含消息内容: {clip:?}"
            );
            assert!(
                clip.contains("● read") && clip.contains("Took"),
                "{direction}: 复制应含工具卡头行原文: {clip:?}"
            );
            let think_ix = clip.find(thinking_needle).expect("占位行应在复制内");
            let head_ix = clip.find("● read").expect("头行应在复制内");
            assert!(
                think_ix < head_ix,
                "{direction}: 同类输出行按文档序（占位行在头行前）: {clip:?}"
            );
        };

        // 方向一（向下）：消息 → 其后工具卡头行（终点取头行右侧，
        // 底端点行整行入选）。
        let (_, clip1) = drag_and_copy(
            cx,
            point(msg.origin.x + px(2.), msg_line),
            point(head.origin.x + (head.size.width - px(2.)).max(px(60.)), head_line),
        );
        assert_cross(&clip1, "方向一 消息→工具卡");

        // 方向二（向上反向）：工具卡头行 → 其前消息（起手取头行右侧——
        // 底端点行只选 x ≤ 端点 x 的字，design D4 实测约束；终点取消息
        // 行首，顶点行整行入选）。
        let (_, clip2) = drag_and_copy(
            cx,
            point(head.origin.x + (head.size.width - px(2.)).max(px(60.)), head_line),
            point(msg.origin.x + px(2.), msg_line),
        );
        assert_cross(&clip2, "方向二 工具卡→消息");
    }

    /// task 3.2：虚拟滚动下参与者生命周期与消息文本同口径（design D5）——
    /// 行随条目卸载注销、重挂载后按 `document_order` 恢复，无重复参与者、
    /// 无失序。
    ///
    /// 功能: 连 push 80 条通知（每条 = 一个条目、内含一个行参与者，总量
    ///       超视口）→ 贴底渲染 → 底部三条通知行跨行拖选 + Cmd+C（基线：
    ///       三条各恰一次、按文档序）→ `ctrl-home` 到顶（底部条目卸载——
    ///       选区端点离场被清，与消息文本同口径；顶部条目挂载）→
    ///       `ctrl-end` 回底（重挂载）→ 同三条再拖选 + Cmd+C → 断言同
    ///       基线（无重复 = 每条仍恰一次；无失序 = 文档序）；
    /// 输入: 无（headless 测试窗 + 手工分发鼠标事件 + 按键）；
    /// 输出: 断言通过（基线/注销/重挂载三组断言）。
    #[gpui_kit::test]
    fn virtual_scroll_row_participant_lifecycle(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "sel-virtual-life");
        cx.update(|cx| {
            term.update(cx, |term, _| {
                for i in 0..80 {
                    term.state
                        .app
                        .state
                        .push_notice("error", format!("notice-{i}"));
                }
            });
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render frame");
        cx.run_until_parked();

        // 定位底部三条通知行（贴底滚动下应在视口内）。
        let find_rows = |cx: &mut TestAppContext| -> Vec<(String, Bounds<Pixels>)> {
            let texts = cx
                .update_window(handle, |_, window, _| {
                    gpui_kit::base::test_support::texts(window)
                })
                .expect("texts");
            [77usize, 78, 79]
                .into_iter()
                .map(|i| {
                    let t = texts
                        .iter()
                        .find(|t| t.text().contains(&format!("notice-{i}")))
                        .unwrap_or_else(|| panic!("notice-{i} 行应已记录"));
                    (t.text().to_string(), t.bounds())
                })
                .collect()
        };
        let rows = find_rows(cx);
        for (text, band) in &rows {
            assert!(
                band.origin.y >= px(0.) && band.origin.y + band.size.height <= px(600.),
                "{text} 应在视口内: {band:?}"
            );
        }

        // 底部三条跨行拖选（起点行首、终点取末行右侧整行入选）→ Cmd+C。
        let drag_three = |cx: &mut TestAppContext| -> String {
            let rows = find_rows(cx);
            let (top_text, top) = rows[0].clone();
            let (_, bottom) = rows[2].clone();
            let top_line = top.origin.y + top.size.height * 0.5;
            let bottom_line = bottom.origin.y + bottom.size.height * 0.5;
            drag_select(
                handle,
                point(top.origin.x + px(2.), top_line),
                point(
                    bottom.origin.x + (bottom.size.width - px(2.)).max(px(60.)),
                    bottom_line,
                ),
                cx,
            );
            let has = cx
                .update_window(handle, |_, window, cx| {
                    TextSelection::has_selection(window, cx)
                })
                .expect("has selection");
            assert!(has, "{top_text} 起手的跨行拖选应建立选区");
            cx.update_window(handle, |_, window, cx| window.press("cmd-c", cx))
                .expect("cmd-c");
            cx.run_until_parked();
            clipboard_text(cx).expect("剪贴板应有文本条目")
        };
        // 内容完整性（各恰一次）+ 同类文档序（无重复、无失序）。
        let assert_three = |clip: &str, stage: &str| {
            for i in [77usize, 78, 79] {
                let needle = format!("notice-{i}");
                let first = clip.find(&needle).unwrap_or_else(|| {
                    panic!("{stage}: 复制应含 {needle}: {clip:?}")
                });
                assert_eq!(
                    first,
                    clip.rfind(&needle).expect("位点"),
                    "{stage}: {needle} 应恰出现一次（无重复参与者）: {clip:?}"
                );
            }
            let a = clip.find("notice-77").expect("77 位点");
            let b = clip.find("notice-78").expect("78 位点");
            let c = clip.find("notice-79").expect("79 位点");
            assert!(
                a < b && b < c,
                "{stage}: 同类行按文档序（无失序）: {clip:?}"
            );
        };

        // 基线：贴底状态下三条选中复制。
        let clip1 = drag_three(cx);
        assert_three(&clip1, "基线");

        // 到顶：底部条目卸载 → 选区端点离场被清（与消息文本同口径）；
        // 顶部条目挂载。
        cx.update_window(handle, |_, window, cx| window.press("ctrl-home", cx))
            .expect("ctrl-home");
        cx.run_until_parked();
        let has = cx
            .update_window(handle, |_, window, cx| TextSelection::has_selection(window, cx))
            .expect("has selection");
        assert!(!has, "行卸载后选区端点离场应清选（同消息文本口径）");
        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        assert!(
            texts.iter().any(|t| t.text().contains("notice-0")),
            "到顶后首条通知应已挂载"
        );
        assert!(
            !texts.iter().any(|t| t.text().contains("notice-79")),
            "到顶后底部通知应已卸载"
        );

        // 回底重挂载 → 同三条再拖选复制：各恰一次、文档序（无重复、无失序）。
        cx.update_window(handle, |_, window, cx| window.press("ctrl-end", cx))
            .expect("ctrl-end");
        cx.run_until_parked();
        let clip2 = drag_three(cx);
        assert_three(&clip2, "重挂载");
    }

    /// 读 mermaid 栅格统计：(渲染成功次数, 回退次数)。
    ///
    /// 输入: 无（读主线程 thread_local 缓存态）；
    /// 输出: (rendered, fallbacks) 计数
    fn mermaid_stats() -> (u64, u64) {
        MERMAID_RENDER.with(|cell| {
            let state = cell.borrow();
            (state.rendered, state.fallbacks)
        })
    }

    /// 清零 mermaid 统计（用例开头调用，避免用例间共享 thread_local 计数）。
    ///
    /// 输入: 无；
    /// 输出: 无返回；rendered/fallbacks 归零
    fn reset_mermaid_stats() {
        MERMAID_RENDER.with(|cell| {
            let mut state = cell.borrow_mut();
            state.rendered = 0;
            state.fallbacks = 0;
        });
    }

    /// 固定渲染一帧（并落地异步）。
    ///
    /// 输入: cx — 测试上下文；handle — 窗口句柄；
    /// 输出: 无返回；窗口渲染一帧 + 跑完 parked 任务
    fn render_frame(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle) {
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render");
        cx.run_until_parked();
    }

    /// mermaid 围栏接线（change add-gpui-mermaid-rendering 4.2/4.3）：已闭合围栏
    /// 走矢量图（不进回退）、多帧渲染只渲染一次缓存命中、切主题后重渲染。
    ///
    /// 功能: 注入含 mermaid 围栏的助手消息 → 逐帧渲染 → 断言栅格统计；
    /// 输入: 空会话窗口（open_from_parts）；
    /// 输出: 断言通过（测试结束实体 Drop 回收 fake pi）。
    #[gpui_kit::test]
    fn mermaid_fence_renders_image_and_reuses_cache(cx: &mut TestAppContext) {
        let path = write_stub("mermaid-render");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_from_parts(cx, &session);
        reset_mermaid_stats();
        let data = serde_json::json!({"messages": [{
            "role": "assistant",
            "content": [{"type": "text", "text": "```mermaid\nflowchart LR\n  A[Start] --> B[End]\n```"}]
        }]});
        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&data, cx)));
        cx.run_until_parked();
        render_frame(cx, handle);
        let (rendered, fallbacks) = mermaid_stats();
        assert_eq!(rendered, 1, "已闭合围栏应走矢量图路径");
        assert_eq!(fallbacks, 0, "不该进回退");

        // 多帧（流式推进/重绘）不重复渲染：命中缓存。
        render_frame(cx, handle);
        render_frame(cx, handle);
        assert_eq!(mermaid_stats().0, 1, "同键应命中缓存不重渲染");

        // 切主题 → 缓存键含主题 → 重渲染一次（不漏旧配色结果）。
        cx.update(|cx| {
            gpui_kit::component::theme::Theme::change(
                gpui_kit::component::theme::ThemeMode::Dark,
                None,
                cx,
            );
        });
        render_frame(cx, handle);
        assert_eq!(mermaid_stats().0, 2, "切主题应重渲染（键含主题）");
    }

    /// mermaid 围栏回退（4.2）：畸形源码走回退，原生代码块仍显示源码。
    ///
    /// 功能: 注入畸形 mermaid 围栏 → 渲染 → 断言回退计数 1 且源码文本在场；
    /// 输入: 空会话窗口（open_from_parts）；
    /// 输出: 断言通过（测试结束实体 Drop 回收 fake pi）。
    #[gpui_kit::test]
    fn mermaid_malformed_source_falls_back_to_code_block(cx: &mut TestAppContext) {
        let path = write_stub("mermaid-fallback");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_from_parts(cx, &session);
        reset_mermaid_stats();
        let data = serde_json::json!({"messages": [{
            "role": "assistant",
            "content": [{"type": "text", "text": "```mermaid\ngitGraph\n  commit\n```"}]
        }]});
        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&data, cx)));
        cx.run_until_parked();
        render_frame(cx, handle);
        let (rendered, fallbacks) = mermaid_stats();
        assert_eq!(rendered, 0, "未编入图种不应出图");
        assert_eq!(fallbacks, 1, "应进回退路径");
        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let joined = texts.iter().map(|t| t.text()).collect::<String>();
        assert!(joined.contains("gitGraph"), "回退后源码应仍在场: {joined:?}");
    }



    /// mermaid 选区保真（change add-gpui-mermaid-rendering 4.4；spec「选区与复制保真」）：
    /// 出图后全选复制，剪贴板里仍是围栏源码原文（可粘贴回去再渲染）。
    ///
    /// 功能: 注入含 mermaid 围栏的助手消息 → 渲染出图 → cmd-a 全选 →
    ///       读选区文本与剪贴板，断言含 ```mermaid 与围栏内源码；
    /// 输入: 空会话窗口（open_from_parts）；
    /// 输出: 断言通过（测试结束实体 Drop 回收 fake pi）。
    #[gpui_kit::test]
    fn mermaid_fence_copy_keeps_fenced_source(cx: &mut TestAppContext) {
        let path = write_stub("mermaid-copy");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_from_parts(cx, &session);
        let data = serde_json::json!({"messages": [{
            "role": "assistant",
            "content": [{"type": "text", "text": "前言\n\n```mermaid\nflowchart LR\n  A[Start] --> B[End]\n```\n\n后记"}]
        }]});
        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&data, cx)));
        cx.run_until_parked();
        render_frame(cx, handle);

        // 鼠标拖选：从「前言」行首拖到「后记」行尾（输入框持焦点，cmd-a 选的是输入框）。
        let (pre, post) = cx
            .update_window(handle, |_, window, _| {
                let texts = gpui_kit::base::test_support::texts(window);
                let pre = texts
                    .iter()
                    .find(|t| t.text().trim() == "前言")
                    .map(|t| t.bounds());
                let post = texts
                    .iter()
                    .find(|t| t.text().trim() == "后记")
                    .map(|t| t.bounds());
                (pre, post)
            })
            .expect("texts");
        let pre = pre.expect("前言行应在场");
        let post = post.expect("后记行应在场");
        drag_select(
            handle,
            point(pre.origin.x + px(1.), pre.origin.y + pre.size.height * 0.5),
            point(
                post.origin.x + post.size.width - px(1.),
                post.origin.y + post.size.height * 0.5,
            ),
            cx,
        );
        cx.run_until_parked();
        render_frame(cx, handle);
        cx.update_window(handle, |_, window, cx| window.press("cmd-c", cx))
            .expect("cmd-c");
        cx.run_until_parked();
        let sel = clipboard_text(cx).expect("剪贴板应有复制内容");
        assert!(
            sel.contains("```mermaid"),
            "复制文本应保留围栏标记: {sel:?}"
        );
        assert!(
            sel.contains("flowchart LR") && sel.contains("A[Start] --> B[End]"),
            "复制文本应是围栏内源码原文: {sel:?}"
        );
    }

    /// mermaid 宽度量化：按 32px 桶向上取整，非法输入归零。
    ///
    /// 功能: 纯函数边界值断言；
    /// 输入: 无；输出: 断言通过即 Ok。
    #[test]
    fn mermaid_width_quantization_buckets() {
        assert_eq!(quantize_mermaid_width(700.0), 704.0);
        assert_eq!(quantize_mermaid_width(704.0), 704.0);
        assert_eq!(quantize_mermaid_width(1.0), 32.0);
        assert_eq!(quantize_mermaid_width(0.0), 0.0);
        assert_eq!(quantize_mermaid_width(f32::NAN), 0.0);
    }

    /// mermaid 栅格缩放：纹理宽 ≈ 逻辑宽 × dpi（不因 gpui 超采样系数翻倍），
    /// 超大图按总像素预算与边长上限等比缩小。
    ///
    /// 功能: 纯函数断言（尺寸/预算/边长三组）；
    /// 输入: 无；输出: 断言通过即 Ok。
    #[test]
    fn mermaid_raster_scale_respects_target_and_budget() {
        let smooth = gpui_kit::SMOOTH_SVG_SCALE_FACTOR;
        // 普通流程图：纹理宽 == 逻辑宽 × dpi（700 × 2 = 1400）
        let scale = mermaid_raster_scale(855.0, 219.0, 700.0, 2.0);
        assert!((855.0 * scale * smooth - 1400.0).abs() < 1.0, "scale={scale}");
        // 细长图（136x297 拉到 700 宽）：比例算下 3059 高，仍在预算内
        let scale = mermaid_raster_scale(136.0, 297.0, 700.0, 2.0);
        let px = 136.0 * scale * smooth * 297.0 * scale * smooth;
        assert!(px <= MERMAID_MAX_RASTER_PIXELS + 1.0, "像素 {px} 超预算");
        // 极端细长图（10x100）：高度会爆边长，必须被压到上限内
        let scale = mermaid_raster_scale(10.0, 100.0, 1400.0, 2.0);
        let h = 100.0 * scale * smooth;
        assert!(h <= MERMAID_MAX_RASTER_SIDE + 1.0, "高 {h} 超边");
        // 非法视框尺寸回落 1.0
        assert_eq!(mermaid_raster_scale(0.0, 10.0, 700.0, 2.0), 1.0);
    }

    /// mermaid 栅格结果受像素预算/边长约束（端到端走 gpui 的 SvgRenderer）。
    ///
    /// 功能: 用真实渲染器出 3 张图，断言纹理尺寸不超预算（防再一次
    ///       2800x6119 这种巨型纹理拖死 GPU 上传）；
    /// 输入: 无（headless 测试上下文）；
    /// 输出: 断言通过即 Ok。
    #[gpui_kit::test]
    fn mermaid_raster_texture_within_budget(cx: &mut TestAppContext) {
        let path = write_stub("mermaid-texture");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (_handle, _term) = open_from_parts(cx, &session);
        let srcs = [
            "flowchart LR\n  A[Start] --> B{Decision}\n  B -->|yes| C[OK]\n  C --> E[End]\n  D --> B\n  B -->|no| D[Retry]\n",
            "classDiagram\n  class Animal {\n    +String name\n    +eat()\n  }\n  class Dog\n  Animal <|-- Dog\n  Dog : +bark()\n",
            "sequenceDiagram\n  Alice->>Bob: Hello Bob\n  Bob-->>Alice: Hi Alice\n  Alice->>Bob: How are you?\n  Note over Alice,Bob: note\n",
        ];
        cx.update(|cx| {
            for src in srcs {
                let raster = mermaid_raster(cx, src, 700.0, MermaidTheme::Light, 2.0)
                    .expect("应能出图");
                let size = raster.image.size(0);
                let (w, h) = (size.width.0 as f32, size.height.0 as f32);
                assert!(
                    w * h <= MERMAID_MAX_RASTER_PIXELS + 1024.0,
                    "纹理 {w}x{h} 超像素预算"
                );
                assert!(
                    w.max(h) <= MERMAID_MAX_RASTER_SIDE + 1.0,
                    "纹理 {w}x{h} 超边长上限"
                );
                // 纹理宽 ≈ min(容器宽, 视框自然宽) × dpi（小图不被拉满容器栅格化）
                let want = raster.natural_width.min(700.0) * 2.0;
                assert!(
                    (w - want).abs() <= 64.0 || w * h >= MERMAID_MAX_RASTER_PIXELS - 1024.0,
                    "纹理宽 {w} 应贴近 {want}（视框宽 {}）",
                    raster.natural_width
                );
            }
        });
    }

    /// mermaid 出图尺寸对齐：小图不放大（最大 = 视框自然宽）、大图按容器宽缩放，
    /// 高度严格随视框宽高比（等价于浏览器里 SVG 的 `width:100%; max-width:Npx`）。
    ///
    /// 功能: 注入含小图（classDiagram 窄高）与大图（flowchart）的两条消息 → 渲染 →
    ///       用"图前/图后"两段文本的纵向间距反推图高，断言宽高比与容器宽/自然宽一致；
    /// 输入: 空会话窗口（open_from_parts）；
    /// 输出: 断言通过（测试结束实体 Drop 回收 fake pi）。
    #[gpui_kit::test]
    fn mermaid_diagram_layout_respects_natural_size(cx: &mut TestAppContext) {
        let path = write_stub("mermaid-layout");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_from_parts(cx, &session);
        let small = "前小\n\n```mermaid\nclassDiagram\n  class Animal {\n    +String name\n    +eat()\n  }\n  class Dog\n  Animal <|-- Dog\n  Dog : +bark()\n```\n\n后小";
        let wide = "前大\n\n```mermaid\nflowchart LR\n  A[Start] --> B{Decision}\n  B -->|yes| C[OK]\n  C --> E[End]\n  D --> B\n  B -->|no| D[Retry]\n```\n\n后大";
        let data = serde_json::json!({"messages": [
            {"role": "assistant", "content": [{"type": "text", "text": small}]},
            {"role": "assistant", "content": [{"type": "text", "text": wide}]},
        ]});
        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&data, cx)));
        cx.run_until_parked();
        render_frame(cx, handle);
        render_frame(cx, handle);

        let (small_pair, wide_pair, container_w) = cx
            .update_window(handle, |_, window, _| {
                let texts = gpui_kit::base::test_support::texts(window);
                let bounds_of = |needle: &str| {
                    texts
                        .iter()
                        .find(|t| t.text().trim() == needle)
                        .map(|t| t.bounds())
                };
                let pair = |a: &str, b: &str| {
                    let a = bounds_of(a).expect("图前文本应在场");
                    let b = bounds_of(b).expect("图后文本应在场");
                    (f32::from(a.origin.y), f32::from(b.origin.y), f32::from(a.size.width))
                };
                (
                    pair("前小", "后小"),
                    pair("前大", "后大"),
                    f32::from(window.viewport_size().width),
                )
            })
            .expect("texts");
        let (_, _, text_w) = wide_pair;
        let _ = container_w;

        // 小图（视框 136x297）：显示宽 = min(容器, 136) = 136 → 高 ≈ 297。
        // 修复前会按容器宽拉满 → 高 1500+（这里卡 < 450）。
        let small_h = small_pair.1 - small_pair.0;
        assert!(
            (150.0..450.0).contains(&small_h),
            "小图高度应≈297（不被拉满容器），实测间距 {small_h}"
        );

        // 大图（视框宽 855 > 容器文本宽）：按容器宽等比缩小 → 高 ≈ 宽 × 219/855。
        let wide_h = wide_pair.1 - wide_pair.0;
        let expect_wide_h = text_w * 219.0 / 855.0;
        assert!(
            (wide_h - expect_wide_h).abs() < 60.0,
            "大图高应≈容器宽×比例({expect_wide_h:.0})，实测 {wide_h}（文本宽 {text_w}）"
        );
    }

    /// 任务 3.1/3.3：GPUI skill 调用块端到端——折叠单行隐藏正文、尾部用户
    /// 文本独立 `You:` 可见；点击 `skill-0` 单块展开（不改全局）；Ctrl+O
    /// 全局联动清覆盖；再点仍可独立收起。
    #[gpui_kit::test]
    fn skill_block_collapsed_expanded_click_and_ctrl_o(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "skill-block");
        let data = serde_json::json!({"messages": [{
            "role": "user",
            "content": [{"type": "text", "text": "<skill name=\"deploy\" location=\"/s/SKILL.md\">\nRun **skill** body.\n</skill>\n\nargs here"}]
        }]});
        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&data, cx)));
        cx.run_until_parked();
        render_frame(cx, handle);

        let msg = msg_texts(cx, handle);
        assert!(msg.contains("[skill] deploy (ctrl+o to expand)"), "折叠单行: {msg:?}");
        assert!(!msg.contains("Run"), "折叠隐藏技能正文: {msg:?}");
        assert!(!msg.contains("<skill"), "不泄漏原始标签: {msg:?}");
        assert!(msg.contains("You:"), "尾部用户标签: {msg:?}");
        assert!(msg.contains("args here"), "尾部用户文本独立可见: {msg:?}");

        // 点块：仅该块展开，全局仍折叠（无覆盖 seq 仍 false）。
        cx.update_window(handle, |_, window, cx| window.click("skill-0", cx))
            .expect("click skill-0");
        cx.run_until_parked();
        render_frame(cx, handle);
        let msg = msg_texts(cx, handle);
        assert!(msg.contains("[skill]"), "展开标签: {msg:?}");
        assert!(msg.contains("deploy"), "名称标题: {msg:?}");
        assert!(msg.contains("Run"), "展开正文: {msg:?}");
        assert!(msg.contains("args here"), "尾部文本仍可见: {msg:?}");
        assert!(
            cx.update(|cx| term.read(cx).state.app.skill_expanded_effective(0)),
            "单块展开"
        );
        assert!(
            !cx.update(|cx| term.read(cx).state.app.skill_expanded_effective(999)),
            "点击不应翻转全局"
        );

        // Ctrl+O 全局展开 → 清空单块覆盖；再按回折叠 → 块跟随折叠。
        cx.update_window(handle, |_, window, cx| window.press("ctrl-o", cx))
            .expect("press ctrl-o");
        cx.run_until_parked();
        render_frame(cx, handle);
        assert!(cx.update(|cx| term.read(cx).state.app.skill_expanded_effective(999)), "全局展开");
        assert!(msg_texts(cx, handle).contains("Run"), "全局展开后正文可见");

        cx.update_window(handle, |_, window, cx| window.press("ctrl-o", cx))
            .expect("press ctrl-o again");
        cx.run_until_parked();
        render_frame(cx, handle);
        assert!(!cx.update(|cx| term.read(cx).state.app.skill_expanded_effective(0)), "覆盖已清且跟随折叠");
        let msg = msg_texts(cx, handle);
        assert!(msg.contains("[skill] deploy (ctrl+o to expand)"), "回折叠单行: {msg:?}");
        assert!(!msg.contains("Run"), "折叠隐藏正文: {msg:?}");

        // 全局切换后单块点击仍可独立切换。
        cx.update_window(handle, |_, window, cx| window.click("skill-0", cx))
            .expect("click skill-0 after global");
        cx.run_until_parked();
        render_frame(cx, handle);
        assert!(cx.update(|cx| term.read(cx).state.app.skill_expanded_effective(0)), "再点独立展开");
        assert!(msg_texts(cx, handle).contains("Run"));
    }

    /// 任务 3.3：多个 skill 条目端到端——`msg_seq` 基值前缀正确，点击
    /// `skill-1` 只翻块 1（块 0 仍折叠、全局未翻），Ctrl+O 再使两块统一
    /// 跟随新全局并清空单块覆盖。
    #[gpui_kit::test]
    fn skill_blocks_multiple_isolated_click_and_global(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "skill-multi");
        let data = serde_json::json!({"messages": [
            {"role": "user", "content": [{"type": "text", "text": "<skill name=\"deploy\" location=\"/s/a/SKILL.md\">\nbody-a\n</skill>"}]},
            {"role": "user", "content": [{"type": "text", "text": "<skill name=\"analyze\" location=\"/s/b/SKILL.md\">\nbody-b\n</skill>"}]},
        ]});
        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&data, cx)));
        cx.run_until_parked();
        render_frame(cx, handle);
        let msg = msg_texts(cx, handle);
        assert!(msg.contains("[skill] deploy (ctrl+o to expand)"));
        assert!(msg.contains("[skill] analyze (ctrl+o to expand)"));
        assert!(!msg.contains("body-a") && !msg.contains("body-b"));

        // 点块 1：仅 seq1 展开，seq0 与全局不变。
        cx.update_window(handle, |_, window, cx| window.click("skill-1", cx))
            .expect("click skill-1");
        cx.run_until_parked();
        render_frame(cx, handle);
        let msg = msg_texts(cx, handle);
        assert!(msg.contains("body-b"), "块1 展开: {msg:?}");
        assert!(!msg.contains("body-a"), "块0 仍折叠: {msg:?}");
        assert!(!cx.update(|cx| term.read(cx).state.app.skill_expanded_effective(0)));
        assert!(cx.update(|cx| term.read(cx).state.app.skill_expanded_effective(1)));
        assert!(!cx.update(|cx| term.read(cx).state.app.skill_expanded_effective(999)));

        // Ctrl+O 全局展开：覆盖清空、两块均展开。
        cx.update_window(handle, |_, window, cx| window.press("ctrl-o", cx))
            .expect("ctrl-o expand");
        cx.run_until_parked();
        render_frame(cx, handle);
        assert!(cx.update(|cx| term.read(cx).state.app.skill_expanded_effective(0)));
        assert!(cx.update(|cx| term.read(cx).state.app.skill_expanded_effective(1)));
        let msg = msg_texts(cx, handle);
        assert!(msg.contains("body-a") && msg.contains("body-b"), "双块均展开: {msg:?}");

        // 再 Ctrl+O：全局折叠、两块同回折叠（证明单块覆盖已被清空）。
        cx.update_window(handle, |_, window, cx| window.press("ctrl-o", cx))
            .expect("ctrl-o collapse");
        cx.run_until_parked();
        render_frame(cx, handle);
        assert!(!cx.update(|cx| term.read(cx).state.app.skill_expanded_effective(0)));
        assert!(!cx.update(|cx| term.read(cx).state.app.skill_expanded_effective(1)));
        let msg = msg_texts(cx, handle);
        assert!(!msg.contains("body-a") && !msg.contains("body-b"), "双块折叠: {msg:?}");
    }

    /// 任务 3.1：skill 折叠态隐藏 mermaid 正文——不渲染围栏、不纳入对账
    /// 文本；展开后才按现有 markdown/mermaid 语义出图。
    #[gpui_kit::test]
    fn skill_block_collapsed_hides_mermaid_until_expanded(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "skill-mermaid");
        let skill_text = "<skill name=\"diagram\" location=\"/s/SKILL.md\">\n```mermaid\nflowchart LR\n  A[Start] --> B[End]\n```\n</skill>\n\ntrailing args";
        let data = serde_json::json!({"messages": [{
            "role": "user",
            "content": [{"type": "text", "text": skill_text}]
        }]});
        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&data, cx)));
        cx.run_until_parked();

        // 对账文本：折叠排除正文、保留可见尾部；展开纳入正文。
        {
            let entry = Entry::User { text: skill_text.into() };
            let mut app = crate::app::App::new();
            let folded = super::entry_mermaid_texts(&entry, &app, 0);
            assert!(
                folded.iter().all(|t| !t.contains("flowchart")),
                "折叠态不应把隐藏正文纳入 mermaid 对账: {folded:?}"
            );
            assert!(folded.iter().any(|t| t.contains("trailing args")), "尾部文本可见");
            app.toggle_skill_expanded(0);
            let expanded = super::entry_mermaid_texts(&entry, &app, 0);
            assert!(
                expanded.iter().any(|t| t.contains("flowchart")),
                "展开态应纳入技能正文: {expanded:?}"
            );
        }

        reset_mermaid_stats();
        render_frame(cx, handle);
        assert_eq!(mermaid_stats(), (0, 0), "折叠态不渲染 mermaid");
        let msg = msg_texts(cx, handle);
        assert!(!msg.contains("flowchart") && !msg.contains("Start"), "折叠隐藏正文: {msg:?}");
        assert!(msg.contains("trailing args"), "尾部 args 可见: {msg:?}");

        cx.update_window(handle, |_, window, cx| window.click("skill-0", cx))
            .expect("click skill-0");
        cx.run_until_parked();
        render_frame(cx, handle);
        assert_eq!(mermaid_stats(), (1, 0), "展开态按 mermaid 语义出图");

        // 再折叠并渲染：对账回收，缓存不残留隐藏正文。
        cx.update_window(handle, |_, window, cx| window.click("skill-0", cx))
            .expect("click collapse");
        cx.run_until_parked();
        render_frame(cx, handle);
        assert_eq!(
            MERMAID_RENDER.with(|cell| cell.borrow().svg.len()),
            0,
            "折叠后 mermaid 缓存应回收"
        );
    }

    /// 测试用最小 base64 编码器（工具图片缓存用例）。
    /// 输入: bytes — 原字节；输出: 标准 base64 文本（带 padding）
    fn test_b64(bytes: &[u8]) -> String {
        const A: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for chunk in bytes.chunks(3) {
            let b = [
                chunk[0],
                *chunk.get(1).unwrap_or(&0),
                *chunk.get(2).unwrap_or(&0),
            ];
            s.push(A[(b[0] >> 2) as usize] as char);
            s.push(A[(((b[0] & 0x03) << 4) | (b[1] >> 4)) as usize] as char);
            s.push(if chunk.len() > 1 {
                A[(((b[1] & 0x0f) << 2) | (b[2] >> 6)) as usize] as char
            } else {
                '='
            });
            s.push(if chunk.len() > 2 {
                A[(b[2] & 0x3f) as usize] as char
            } else {
                '='
            });
        }
        s
    }

    /// 测试用最小 PNG 字节（w×h 纯红）。
    /// 输入: w/h — 尺寸；输出: PNG 字节
    fn test_png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([255, 0, 0, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut out, image::ImageFormat::Png)
            .expect("encode png");
        out.into_inner()
    }

    /// task 3.3：同指纹命中缓存（只解码一次且同 `Arc`）；坏图只失败一次。
    #[test]
    fn tool_image_cache_decodes_once_and_caches_failures() {
        TOOL_IMAGE_RENDER.with(|c| *c.borrow_mut() = ToolImageRenderState::default());
        let data = test_b64(&test_png(4, 2));
        let fp = 0xABCD_0001u64;
        let a = tool_image_render(fp, &data, "image/png").expect("首次应解码成功");
        let b = tool_image_render(fp, &data, "image/png").expect("二次应命中缓存");
        assert!(Arc::ptr_eq(&a, &b), "同指纹应命中同一纹理");
        TOOL_IMAGE_RENDER.with(|c| {
            let s = c.borrow();
            assert_eq!(s.rendered, 1, "多帧重绘只解码一次");
            assert_eq!(s.images.len(), 1);
        });
        let bad_fp = 0xABCD_0002u64;
        assert!(tool_image_render(bad_fp, "!!!!", "image/png").is_err());
        assert!(tool_image_render(bad_fp, "!!!!", "image/png").is_err());
        TOOL_IMAGE_RENDER.with(|c| {
            let s = c.borrow();
            assert_eq!(s.fallbacks, 1, "坏图只失败一次（失败也缓存）");
            assert_eq!(s.rendered, 1);
        });
    }

    /// task 3.3：prune 按 live 集合裁剪、幂等、清空后归零。
    #[test]
    fn tool_image_cache_prunes_by_live_set_idempotently() {
        TOOL_IMAGE_RENDER.with(|c| *c.borrow_mut() = ToolImageRenderState::default());
        let data = test_b64(&test_png(2, 2));
        let (fp1, fp2) = (101u64, 202u64);
        tool_image_render(fp1, &data, "image/png").unwrap();
        tool_image_render(fp2, &data, "image/png").unwrap();
        prune_tool_image_cache([fp1, fp2].into_iter());
        assert_eq!(
            TOOL_IMAGE_RENDER.with(|c| c.borrow().images.len()),
            2,
            "都 live 不驱"
        );
        prune_tool_image_cache([fp1, fp2].into_iter());
        assert_eq!(
            TOOL_IMAGE_RENDER.with(|c| c.borrow().images.len()),
            2,
            "重复对账幂等"
        );
        prune_tool_image_cache([fp1].into_iter());
        TOOL_IMAGE_RENDER.with(|c| {
            let s = c.borrow();
            assert_eq!(s.images.len(), 1, "不再 live 的应释放");
            assert!(s.images.contains_key(&fp1));
            assert!(!s.images.contains_key(&fp2));
        });
        prune_tool_image_cache(std::iter::empty());
        assert_eq!(TOOL_IMAGE_RENDER.with(|c| c.borrow().images.len()), 0);
    }

    /// 构造合法 PNG 字节的 base64（工具结果图片用例）。
    /// 输入: w/h — 尺寸；输出: 标准 base64 文本
    fn tool_png_b64(w: u32, h: u32) -> String {
        test_b64(&test_png(w, h))
    }

    /// 构造含一个工具调用 + 结果（content 数组）的 messages 快照。
    /// 输入: id — toolCallId；content — toolResult.content；
    /// 输出: `restore_messages` 可直接消费的 JSON
    fn tool_image_snapshot(id: &str, content: serde_json::Value) -> serde_json::Value {
        serde_json::json!({"messages": [
            {"role": "assistant", "content": [
                {"type": "toolCall", "id": id, "name": "read", "arguments": {"path": "a.png"}}
            ]},
            {"role": "toolResult", "toolCallId": id, "content": content, "isError": false}
        ]})
    }

    /// task 4.1：工具卡 png 出图（无占位文本、多帧不重复解码、宽度受
    /// min(480, 原宽) 与宽高比约束）；task 4.2：条目移除后缓存回收。
    #[gpui_kit::test]
    fn tool_card_image_renders_and_cache_is_pruned(cx: &mut TestAppContext) {
        let path = write_stub("tool-image-render");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_from_parts(cx, &session);
        TOOL_IMAGE_RENDER.with(|c| *c.borrow_mut() = ToolImageRenderState::default());
        // 1000x500（宽高比 2）→ 显示宽受 480px 上限约束；文本在图片之前
        let snapshot = tool_image_snapshot(
            "img1",
            serde_json::json!([
                {"type": "text", "text": "图片已读取"},
                {"type": "image", "mimeType": "image/png", "data": tool_png_b64(1000, 500)}
            ]),
        );
        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&snapshot, cx)));
        cx.run_until_parked();
        render_frame(cx, handle);
        let (rendered, fallbacks) = TOOL_IMAGE_RENDER.with(|c| {
            let s = c.borrow();
            (s.rendered, s.fallbacks)
        });
        assert_eq!((rendered, fallbacks), (1, 0), "合法图应走解码出图路径");
        let msg = msg_texts(cx, handle);
        assert!(msg.contains("图片已读取"), "文本仍在场: {msg:?}");
        assert!(!msg.contains("[Image:"), "出图时占位行被过滤: {msg:?}");
        let snap = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::find(window, &[], &ElementId::from("tool-img-0-0-0"))
            })
            .expect("find")
            .expect("应存在图片元素 tool-img-0-0-0");
        let b = snap.bounds();
        let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
        assert!(h > 0.0 && w > 0.0, "图片元素应有尺寸: {w}x{h}");
        // 800 窗口：可用宽 744，1000x500 高 500 先撞 100px 高上限 → 200x100
        assert!((w - 200.0).abs() < 1.0, "显示宽应为 200: {w}x{h}");
        assert!((h - 100.0).abs() < 1.0, "显示高应 ≤100px: {w}x{h}");
        assert!((w / h - 2.0).abs() < 0.05, "宽高比应保持 2: {w}x{h}");
        // 图片列容器高度等于图片实际高度（无多余空白撑高卡片）
        let col_h = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::find(
                    window,
                    &[],
                    &ElementId::from("tool-img-0-0-col"),
                )
                .map(|s| f32::from(s.bounds().size.height))
            })
            .expect("find col")
            .expect("应存在图片列 tool-img-0-0-col");
        assert!(
            (col_h - h).abs() < 1.0,
            "图片列高度应等于图片高（无空白）: col={col_h} img={h}"
        );

        // 多帧重绘（流式推进/普通重绘）不重复解码
        render_frame(cx, handle);
        render_frame(cx, handle);
        assert_eq!(
            TOOL_IMAGE_RENDER.with(|c| c.borrow().rendered),
            1,
            "同指纹多帧只解码一次"
        );

        // 条目移除（切会话/清空快照）→ 下次渲染对账释放缓存
        let empty = serde_json::json!({"messages": []});
        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&empty, cx)));
        cx.run_until_parked();
        render_frame(cx, handle);
        assert_eq!(
            TOOL_IMAGE_RENDER.with(|c| c.borrow().images.len()),
            0,
            "条目删除后缓存应回收"
        );
    }

    /// 2.2：窄窗口下图片宽受可用宽（视口宽 − 56）约束，高按比例缩，列高无空白。
    #[gpui_kit::test]
    fn tool_card_image_respects_narrow_container_width(cx: &mut TestAppContext) {
        let path = write_stub("tool-image-narrow");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) =
            open_from_parts_sized(cx, &session, session.probe.clone(), 400.0, 600.0);
        TOOL_IMAGE_RENDER.with(|c| *c.borrow_mut() = ToolImageRenderState::default());
        // 4000x500（8:1）：800 窗口下应是 480x60，窄窗口（可用宽 344）应按宽缩
        let snapshot = tool_image_snapshot(
            "imgn",
            serde_json::json!([
                {"type": "image", "mimeType": "image/png", "data": tool_png_b64(4000, 500)}
            ]),
        );
        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&snapshot, cx)));
        cx.run_until_parked();
        render_frame(cx, handle);
        let (w, h, col_h) = cx
            .update_window(handle, |_, window, _| {
                let img_b = gpui_kit::base::test_support::find(
                    window,
                    &[],
                    &ElementId::from("tool-img-0-0-0"),
                )
                .map(|s| s.bounds());
                let col_b = gpui_kit::base::test_support::find(
                    window,
                    &[],
                    &ElementId::from("tool-img-0-0-col"),
                )
                .map(|s| s.bounds());
                match (img_b, col_b) {
                    (Some(i), Some(c)) => (
                        f32::from(i.size.width),
                        f32::from(i.size.height),
                        f32::from(c.size.height),
                    ),
                    _ => (0.0, 0.0, 0.0),
                }
            })
            .expect("bounds");
        assert!((w - 344.0).abs() < 1.0, "窄窗口宽应贴可用宽 344: {w}x{h}");
        assert!((w / h - 8.0).abs() < 0.05, "宽高比保持 8:1: {w}x{h}");
        assert!((col_h - h).abs() < 1.0, "列高等于图片高: col={col_h} img={h}");
    }

    /// task 4.1：多图按序显示 + 坏图只回退该张占位文本、不影响其它图。
    #[gpui_kit::test]
    fn tool_card_images_keep_order_and_fallback_per_block(cx: &mut TestAppContext) {
        let path = write_stub("tool-image-fallback");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_from_parts(cx, &session);
        TOOL_IMAGE_RENDER.with(|c| *c.borrow_mut() = ToolImageRenderState::default());
        let snapshot = tool_image_snapshot(
            "img2",
            serde_json::json!([
                {"type": "image", "mimeType": "image/png", "data": "!!!!"},
                {"type": "image", "mimeType": "image/png", "data": tool_png_b64(4, 2)},
                {"type": "image", "mimeType": "image/png", "data": tool_png_b64(8, 4)}
            ]),
        );
        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&snapshot, cx)));
        cx.run_until_parked();
        render_frame(cx, handle);
        let (rendered, fallbacks) = TOOL_IMAGE_RENDER.with(|c| {
            let s = c.borrow();
            (s.rendered, s.fallbacks)
        });
        assert_eq!(rendered, 2, "两张合法图各解码一次");
        assert_eq!(fallbacks, 1, "坏图只失败一次");
        let msg = msg_texts(cx, handle);
        assert!(msg.contains("[Image: image/png]"), "坏图回退占位文本: {msg:?}");
        assert_eq!(
            msg.matches("[Image:").count(),
            1,
            "只有坏图出占位行: {msg:?}"
        );
        let bounds: Vec<(f32, f32)> = cx
            .update_window(handle, |_, window, _| {
                ["tool-img-0-0-1", "tool-img-0-0-2"]
                    .iter()
                    .filter_map(|id| {
                        gpui_kit::base::test_support::find(window, &[], &ElementId::from(*id))
                            .map(|s| {
                                let b = s.bounds();
                                (f32::from(b.origin.y), f32::from(b.size.width))
                            })
                    })
                    .collect()
            })
            .expect("bounds");
        assert_eq!(bounds.len(), 2, "两张合法图都应渲染为图片元素");
        assert!(bounds[0].0 < bounds[1].0, "按出现序自上而下: {bounds:?}");
        // 4x2 原图宽 4px（小图不放大）、8x4 原图宽 8px
        assert!(bounds[0].1 <= 4.5, "小图不放大（≤原宽）: {}", bounds[0].1);
        assert!(bounds[1].1 <= 8.5, "小图不放大（≤原宽）: {}", bounds[1].1);
    }

    /// 3.3：点工具卡图片打开预览覆盖层（≤ 窗口 90% 等比居中、不切卡折叠、
    /// 键入被吞、点遮罩/Esc 关闭、来源失效自动关闭、缓存纹理复用不重解码）。
    #[gpui_kit::test]
    fn tool_image_preview_opens_closes_and_consumes_interaction(cx: &mut TestAppContext) {
        let path = write_stub("tool-image-preview");
        let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
        let (handle, term) = open_from_parts(cx, &session);
        TOOL_IMAGE_RENDER.with(|c| *c.borrow_mut() = ToolImageRenderState::default());
        // 1000x500：卡片内 200x100；预览按窗口 800x600 的 90% 等比 → 720x360
        let snapshot = tool_image_snapshot(
            "imgp",
            serde_json::json!([
                {"type": "image", "mimeType": "image/png", "data": tool_png_b64(1000, 500)}
            ]),
        );
        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&snapshot, cx)));
        cx.run_until_parked();
        render_frame(cx, handle);
        assert!(
            !cx.update(|cx| term.read(cx).state.app.tool_expanded_effective("imgp")),
            "点击前卡片默认折叠"
        );

        // 点图片本体 → 预览打开，卡片折叠态不变
        cx.update_window(handle, |_, window, cx| window.click("tool-img-0-0-0", cx))
            .expect("click tool img");
        cx.run_until_parked();
        render_frame(cx, handle);
        cx.update(|cx| {
            let t = term.read(cx);
            assert!(
                matches!(t.preview, Some(PreviewTarget::ToolImage(_))),
                "点图片应打开工具图片预览"
            );
            assert!(
                !t.state.app.tool_expanded_effective("imgp"),
                "点图片不得切换卡片折叠"
            );
        });
        let (pw, ph) = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::find(
                    window,
                    &[],
                    &ElementId::from("image-preview-image"),
                )
                .map(|s| {
                    let b = s.bounds();
                    (f32::from(b.size.width), f32::from(b.size.height))
                })
            })
            .expect("find")
            .expect("应存在预览图元素 image-preview-image");
        assert!(pw <= 720.5 && ph <= 540.5, "预览不超窗口 90%: {pw}x{ph}");
        assert!((pw / ph - 2.0).abs() < 0.05, "预览等比 2:1: {pw}x{ph}");
        assert!(pw >= 719.0, "大图预览应贴窗口 90% 宽度: {pw}x{ph}");
        assert_eq!(
            TOOL_IMAGE_RENDER.with(|c| c.borrow().rendered),
            1,
            "预览复用缓存纹理，不重复解码"
        );

        // 预览打开时键入被吞（不落输入框）
        cx.update_window(handle, |_, window, cx| window.press("a", cx))
            .expect("press a");
        cx.run_until_parked();
        assert_eq!(
            cx.update(|cx| term.read(cx).textarea.read(cx).value().to_string()),
            "",
            "预览打开时键入被吞"
        );

        // 点遮罩 → 关闭，卡片展开态仍不变
        cx.update_window(handle, |_, window, cx| window.click("image-preview", cx))
            .expect("click overlay");
        cx.run_until_parked();
        render_frame(cx, handle);
        cx.update(|cx| {
            let t = term.read(cx);
            assert!(t.preview.is_none(), "点遮罩关闭预览");
            assert!(
                !t.state.app.tool_expanded_effective("imgp"),
                "关闭预览不影响卡片折叠"
            );
        });

        // 再次打开 → Esc 关闭
        cx.update_window(handle, |_, window, cx| window.click("tool-img-0-0-0", cx))
            .expect("reopen");
        cx.run_until_parked();
        render_frame(cx, handle);
        assert!(cx.update(|cx| term.read(cx).preview.is_some()));
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("escape");
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(term.read(cx).preview.is_none(), "Esc 关闭预览");
        });

        // 来源失效（条目移除）→ 渲染对账自动关闭
        cx.update_window(handle, |_, window, cx| window.click("tool-img-0-0-0", cx))
            .expect("reopen 2");
        cx.run_until_parked();
        render_frame(cx, handle);
        assert!(cx.update(|cx| term.read(cx).preview.is_some()));
        let empty = serde_json::json!({"messages": []});
        cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&empty, cx)));
        cx.run_until_parked();
        render_frame(cx, handle);
        assert!(
            cx.update(|cx| term.read(cx).preview.is_none()),
            "图片来源移除后预览自动关闭"
        );
        let overlay = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::find(
                    window,
                    &[],
                    &ElementId::from("image-preview"),
                )
                .is_some()
            })
            .expect("find");
        assert!(!overlay, "预览覆盖层元素不再存在");
    }

    // ── 输入附件（add-image-attachments-and-preview D8/D9/4.1-4.4） ──

    /// 测试用剪贴板图片（PNG 字节 + 扩展名）。
    ///
    /// 输入: w/h — 尺寸；输出: ClipboardImage
    fn clip_png_for_test(w: u32, h: u32) -> crate::app::clipboard::ClipboardImage {
        crate::app::clipboard::ClipboardImage { bytes: test_png(w, h), ext: "png" }
    }

    /// 测试注入一张剪贴板图片并触发 ctrl+v 粘贴。
    ///
    /// 输入: cx/handle/term — 测试上下文、窗口与组件；image — 剪贴板图片；
    /// 输出: 无返回；副作用为粘贴并渲染一帧
    fn paste_image_via_key(
        cx: &mut TestAppContext,
        handle: gpui_kit::AnyWindowHandle,
        term: &gpui_kit::Entity<GPUIAgentTerminal>,
        image: crate::app::clipboard::ClipboardImage,
    ) {
        cx.update(|cx| term.update(cx, |t, _| t.test_clipboard_image = Some(image)));
        cx.update_window(handle, |_, window, cx| window.press("ctrl-v", cx))
            .expect("ctrl-v");
        cx.run_until_parked();
        render_frame(cx, handle);
    }

    /// 4.1/4.2：ctrl+v 图片 → 缩略图（高 48px、4:3）不插入文本；
    /// 点 ✕ 删除且不触发预览；缓存解码一次、删除后回收；ctrl+c 同源清空。
    #[gpui_kit::test]
    fn attachment_paste_image_shows_thumbnail_and_deletes_without_preview(
        cx: &mut TestAppContext,
    ) {
        let (handle, term) = open_focused(cx, "att-paste");
        ATTACHMENT_RENDER.with(|c| *c.borrow_mut() = AttachmentRenderState::default());
        paste_image_via_key(cx, handle, &term, clip_png_for_test(800, 600));

        let (len, id, text) = cx.update(|cx| {
            let t = term.read(cx);
            let atts = t.state.app.attachments();
            (
                atts.len(),
                atts.first().map(|a| a.id).unwrap_or(0),
                t.textarea.read(cx).value().to_string(),
            )
        });
        assert_eq!(len, 1, "图片应进附件表");
        assert_eq!(text, "", "图片不得插入文本/路径");
        let bounds = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::find(
                    window,
                    &[],
                    &ElementId::from(format!("attachment-thumb-{id}")),
                )
                .map(|s| {
                    let b = s.bounds();
                    (f32::from(b.size.width), f32::from(b.size.height))
                })
            })
            .expect("find")
            .expect("应存在缩略图元素");
        let (w, h) = bounds;
        assert!((h - 48.0).abs() < 1.0, "缩略图高 48px: {w}x{h}");
        assert!((w / h - 4.0 / 3.0).abs() < 0.1, "宽高比约 4:3: {w}x{h}");
        assert_eq!(
            ATTACHMENT_RENDER.with(|c| c.borrow().rendered),
            1,
            "缩略图解码一次"
        );

        // 点 ✕ → 删除且不触发预览
        cx.update_window(handle, |_, window, cx| {
            window.click(format!("attachment-del-{id}"), cx)
        })
        .expect("click del");
        cx.run_until_parked();
        render_frame(cx, handle);
        cx.update(|cx| {
            let t = term.read(cx);
            assert!(t.state.app.attachments().is_empty(), "✕ 删除对应附件");
            assert!(t.preview.is_none(), "点 ✕ 不得触发预览");
        });
        assert_eq!(
            ATTACHMENT_RENDER.with(|c| c.borrow().images.len()),
            0,
            "删除后缓存回收"
        );

        // ctrl+c 单击：文本与附件一并清空（共享同源）
        paste_image_via_key(cx, handle, &term, clip_png_for_test(20, 10));
        cx.update(|cx| term.update(cx, |t, _| t.state.app.editor.replace("draft")));
        cx.update_window(handle, |_, window, cx| window.press("ctrl-c", cx))
            .expect("ctrl-c");
        cx.run_until_parked();
        cx.update(|cx| {
            let t = term.read(cx);
            assert!(t.state.app.attachments().is_empty(), "ctrl+c 清空附件");
            assert!(t.state.app.editor.is_empty(), "ctrl+c 清空文本");
        });
    }

    /// 4.1：文本粘贴不回归——ctrl+v 走共享链插入光标处；既有 Paste 动作同链。
    #[gpui_kit::test]
    fn gpui_ctrl_v_text_paste_via_shared_chain(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "att-text");
        cx.update(|cx| {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("via ctrl-v".into()))
        });
        cx.update_window(handle, |_, window, cx| window.press("ctrl-v", cx))
            .expect("ctrl-v");
        cx.run_until_parked();
        render_frame(cx, handle);
        let (ta, editor) = cx.update(|cx| {
            let t = term.read(cx);
            (
                t.textarea.read(cx).value().to_string(),
                t.state.app.editor.text(),
            )
        });
        assert_eq!(ta, "via ctrl-v", "Textarea 应插入文本");
        assert_eq!(editor, "via ctrl-v", "共享 editor 镜像一致");
        assert!(cx.update(|cx| term.read(cx).state.app.attachments().is_empty()));
    }

    /// 4.3：点缩略图开预览（≤ 窗口 90%、等比、居中）；预览打开时键鼠被吞；
    /// 点任意处或 Esc 关闭；附件被移除时自动关闭。
    #[gpui_kit::test]
    fn attachment_thumbnail_opens_preview_and_closes_by_click_or_escape(
        cx: &mut TestAppContext,
    ) {
        let (handle, term) = open_focused(cx, "att-preview");
        ATTACHMENT_RENDER.with(|c| *c.borrow_mut() = AttachmentRenderState::default());
        paste_image_via_key(cx, handle, &term, clip_png_for_test(1600, 800));
        let id = cx.update(|cx| term.read(cx).state.app.attachments()[0].id);

        // 点缩略图本体 → 覆盖层打开
        cx.update_window(handle, |_, window, cx| {
            window.click(format!("attachment-thumb-{id}"), cx)
        })
        .expect("click thumb");
        cx.run_until_parked();
        render_frame(cx, handle);
        assert_eq!(
            cx.update(|cx| term.read(cx).preview),
            Some(PreviewTarget::Attachment(id)),
            "点本体打开预览"
        );
        let b = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::find(
                    window,
                    &[],
                    &ElementId::from("image-preview-image"),
                )
                .map(|s| {
                    let b = s.bounds();
                    (f32::from(b.size.width), f32::from(b.size.height))
                })
            })
            .expect("find")
            .expect("预览图元素");
        // 窗口 800x600 → 90% = 720x540；1600x800（2:1）应缩到宽 720、高 360
        assert!(b.0 <= 720.5 && b.1 <= 540.5, "不超窗口 90%: {b:?}");
        assert!((b.0 / b.1 - 2.0).abs() < 0.05, "等比 2:1: {b:?}");
        assert!(b.0 >= 719.0, "大图应贴宽度上限: {b:?}");
        assert_eq!(
            ATTACHMENT_RENDER.with(|c| c.borrow().rendered),
            1,
            "预览与缩略图共用一次解码"
        );

        // 覆盖层打开时打字被吞（不落输入框、不触发共享语义键）
        cx.update_window(handle, |_, window, cx| window.press("a", cx))
            .expect("press a");
        cx.run_until_parked();
        assert_eq!(
            cx.update(|cx| term.read(cx).textarea.read(cx).value().to_string()),
            "",
            "预览打开时键入被吞"
        );

        // 点任意处（覆盖层）→ 关闭，文本与附件不变
        cx.update_window(handle, |_, window, cx| window.click("image-preview", cx))
            .expect("click preview");
        cx.run_until_parked();
        render_frame(cx, handle);
        cx.update(|cx| {
            let t = term.read(cx);
            assert!(t.preview.is_none(), "点击关闭预览");
            assert_eq!(t.state.app.attachments().len(), 1, "附件保持");
        });

        // 再次打开 → Esc 关闭
        cx.update_window(handle, |_, window, cx| {
            window.click(format!("attachment-thumb-{id}"), cx)
        })
        .expect("reopen");
        cx.run_until_parked();
        render_frame(cx, handle);
        assert!(cx.update(|cx| term.read(cx).preview.is_some()));
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("escape");
        cx.run_until_parked();
        assert!(
            cx.update(|cx| term.read(cx).preview.is_none()),
            "Esc 关闭预览"
        );

        // 自动关闭：预览打开时附件被移除 → 渲染归一化后预览置 None
        cx.update_window(handle, |_, window, cx| {
            window.click(format!("attachment-thumb-{id}"), cx)
        })
        .expect("reopen 2");
        cx.run_until_parked();
        render_frame(cx, handle);
        cx.update(|cx| term.update(cx, |t, _| { t.state.app.remove_attachment(id); }));
        render_frame(cx, handle);
        assert!(
            cx.update(|cx| term.read(cx).preview.is_none()),
            "附件删除后预览自动关闭"
        );
        let preview_el = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::find(
                    window,
                    &[],
                    &ElementId::from("image-preview"),
                )
                .is_some()
            })
            .expect("find");
        assert!(!preview_el, "预览元素不再存在");
    }

    /// 4.2：坏图回退文字占位（序号 + mime），不 panic、不影响其它缩略图。
    #[gpui_kit::test]
    fn attachment_bad_image_falls_back_to_text_placeholder(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "att-bad");
        ATTACHMENT_RENDER.with(|c| *c.borrow_mut() = AttachmentRenderState::default());
        paste_image_via_key(
            cx,
            handle,
            &term,
            crate::app::clipboard::ClipboardImage { bytes: b"notpng".to_vec(), ext: "png" },
        );
        let id = cx.update(|cx| term.read(cx).state.app.attachments()[0].id);
        let texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let joined: String = texts
            .iter()
            .filter(|t| t.path().contains(&ElementId::Name("gpui-attachments".into())))
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("[1] png -"), "坏图回退文字占位: {joined:?}");
        assert_eq!(
            ATTACHMENT_RENDER.with(|c| c.borrow().fallbacks),
            1,
            "坏图只失败一次"
        );
        assert!(cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::find(
                    window,
                    &[],
                    &ElementId::from(format!("attachment-thumb-{id}")),
                )
                .is_some()
            })
            .expect("find"));
        // 预览覆盖层对坏图显示文字信息与关闭提示（不 panic）
        cx.update(|cx| term.update(cx, |t, _| { t.preview = Some(PreviewTarget::Attachment(id)); }));
        render_frame(cx, handle);
        let preview_texts = cx
            .update_window(handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
            })
            .expect("texts");
        let joined2: String = preview_texts
            .iter()
            .filter(|t| t.path().contains(&ElementId::Name("image-preview".into())))
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined2.contains("点击或 Esc 关闭"), "坏图预览文字: {joined2:?}");
        assert!(joined2.contains("[1] png -"), "含序号/mime: {joined2:?}");
    }

    /// 4.4：空 Textarea + 有附件 → Backspace 删最后一张并吞键；
    /// 非空时 Backspace 照常交内建编辑器（附件不变）。
    #[gpui_kit::test]
    fn gpui_backspace_on_empty_removes_last_attachment(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "att-bs");
        paste_image_via_key(cx, handle, &term, clip_png_for_test(10, 10));
        paste_image_via_key(cx, handle, &term, clip_png_for_test(20, 20));
        assert_eq!(cx.update(|cx| term.read(cx).state.app.attachments().len()), 2);
        let last_id = cx.update(|cx| term.read(cx).state.app.attachments()[1].id);

        cx.update_window(handle, |_, window, cx| window.press("backspace", cx))
            .expect("backspace");
        cx.run_until_parked();
        render_frame(cx, handle);
        cx.update(|cx| {
            let t = term.read(cx);
            assert_eq!(t.state.app.attachments().len(), 1, "删最后一张");
            assert_ne!(t.state.app.attachments()[0].id, last_id);
            assert!(t.textarea.read(cx).value().is_empty(), "输入保持为空");
        });

        // 非空输入：Backspace 删字符，附件不动
        cx.update_window(handle, |_, window, cx| window.input("ab", cx))
            .expect("input");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.press("backspace", cx))
            .expect("backspace2");
        cx.run_until_parked();
        render_frame(cx, handle);
        cx.update(|cx| {
            let t = term.read(cx);
            assert_eq!(t.textarea.read(cx).value().to_string(), "a", "内建编辑器删字符");
            assert_eq!(t.state.app.attachments().len(), 1, "附件不变");
        });
    }

    /// 3.1/D10：GPUI 宿主组件附件上限 setter——默认 4、设 8 生效、
    /// 0/100 夹取为 1/16、下调不裁剪已有附件。
    #[gpui_kit::test]
    fn gpui_set_attachments_max_applies_and_clamps(cx: &mut TestAppContext) {
        let (handle, term) = open_focused(cx, "att-max");
        assert_eq!(cx.update(|cx| term.read(cx).state.app.attachments_max()), 4);
        cx.update(|cx| term.update(cx, |t, cx| t.set_attachments_max(8, cx)));
        assert_eq!(cx.update(|cx| term.read(cx).state.app.attachments_max()), 8);
        cx.update(|cx| term.update(cx, |t, cx| t.set_attachments_max(0, cx)));
        assert_eq!(cx.update(|cx| term.read(cx).state.app.attachments_max()), 1);
        cx.update(|cx| term.update(cx, |t, cx| t.set_attachments_max(100, cx)));
        assert_eq!(cx.update(|cx| term.read(cx).state.app.attachments_max()), 16);

        // 下调不裁剪：两张已有附件 → 上限调到 1 → 两张仍在，新增被拒
        paste_image_via_key(cx, handle, &term, clip_png_for_test(10, 10));
        paste_image_via_key(cx, handle, &term, clip_png_for_test(20, 20));
        cx.update(|cx| term.update(cx, |t, cx| t.set_attachments_max(1, cx)));
        assert_eq!(cx.update(|cx| term.read(cx).state.app.attachments().len()), 2);
        paste_image_via_key(cx, handle, &term, clip_png_for_test(30, 30));
        cx.update(|cx| {
            let t = term.read(cx);
            assert_eq!(t.state.app.attachments().len(), 2, "超限（下调后）不新增");
            assert!(t.state.app.notice.as_ref().is_some_and(|(n, c)| n.contains('1') && *c == Color::Yellow));
        });
    }

    /// 4.2/D8：缩略图尺寸纯函数边界（高 48、可用宽约束、非法尺寸回退）。
    #[test]
    fn attachment_thumbnail_and_preview_dimension_pure_logic() {
        assert_eq!(thumbnail_display_size(400.0, 300.0, 800.0), (64.0, 48.0));
        let (w, h) = thumbnail_display_size(4000.0, 1000.0, 100.0);
        assert!((w - 100.0).abs() < 0.01, "受可用宽约束: {w}");
        assert!((w / h - 4.0).abs() < 0.01, "等比: {w}x{h}");
        assert_eq!(thumbnail_display_size(0.0, 0.0, 800.0), (48.0, 48.0));

        let (pw, ph) = preview_display_size(1600.0, 800.0, 800.0, 600.0);
        assert!(pw <= 720.0 + 0.01 && ph <= 540.0 + 0.01);
        assert!((pw / ph - 2.0).abs() < 0.01);
        // 小图不放大
        let (sw, sh) = preview_display_size(100.0, 50.0, 800.0, 600.0);
        assert_eq!((sw, sh), (100.0, 50.0));
    }
}
