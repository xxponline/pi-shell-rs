//! 调试视图（`add-host-session-api` D8 / 6.2）：注册序调试项的置顶面板。
//!
//! 与 [`crate::gpui_agent::overlay`] 同法——状态在子系统里、本模块只读
//! 直绘：全窗遮罩 + 居中面板。按钮点击经弱实体回组件分派（[`crate::
//! gpui_agent::terminal::GPUIAgentTerminal::run_debug_action`]），**渲染
//! 线程不执行阻塞动作**（切换/新建起线程后回填）。

use gpui_kit::base::TestTextExt;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::theme::ActiveTheme;
use gpui_kit::*;

use crate::gpui_agent::debug::subsystem::{DebugItem, DebugSubsystem};
use crate::gpui_agent::terminal::GPUIAgentTerminal;

/// 面板宽度上限（px；窄窗按视口收缩）。
const PANEL_W: f32 = 560.0;

/// 面板高度上限占窗比。
const PANEL_MAX_H_PCT: f32 = 0.85;

/// 调试视图层：遮罩 + 面板（树序挂根末尾即置顶，盖住浮层与消息框之下？——
/// 不，调用方决定挂载顺序，本函数只产元素）。
///
/// 功能: 把注册序的按钮 / 输入框 / 输出框渲染成面板行；
/// 输入: sub — 调试子系统；input — 会话标识输入框的编辑器实体；size — 整窗
///       像素；cx — App（主题 token）；this — 组件弱引用（点击回组件分派）
/// 输出: 面板元素（`Div`）
pub(crate) fn debug_layer(
    sub: &DebugSubsystem,
    input: &Entity<TextareaState>,
    size: Size<Pixels>,
    cx: &App,
    this: WeakEntity<GPUIAgentTerminal>,
) -> Div {
    let vw = f32::from(size.width);
    let vh = f32::from(size.height);
    let panel_w = vw.min(PANEL_W);
    let panel_max_h = vh * PANEL_MAX_H_PCT;

    let rows: Vec<Div> = sub
        .items()
        .iter()
        .map(|item| item_row(item, input, &this, cx))
        .collect();

    div()
        .absolute()
        .inset_0()
        // 不 occlude：调试面板非模态，必须让状态行右端的开/关按钮保持可点
        // （遮罩会把它挡住，导致开了就关不掉）。
        .flex()
        .items_center()
        .justify_center()
        .bg(cx.theme().overlay)
        .child(
            div()
                .id("gpui-debug-panel")
                .flex()
                .flex_col()
                .w(px(panel_w))
                .max_h(px(panel_max_h))
                .overflow_hidden()
                .bg(cx.theme().popover)
                .border_1()
                .border_color(cx.theme().border)
                .child(header_row(cx))
                .children(rows),
        )
}

/// 面板标题行（含关闭提示；开关在状态行右端按钮）。
///
/// 功能: 组标题行；
/// 输入: cx — App（主题 token）
/// 输出: `Div` 标题行
fn header_row(cx: &App) -> Div {
    let title = " Debug (状态行右端按钮开/关) ".to_string();
    div()
        .px_3()
        .py_2()
        .text_sm()
        .text_color(cx.theme().foreground)
        .child(div().child(title.clone()).test_text(title))
}

/// 单个调试项 → 面板行。
///
/// 功能: 按控件类型渲染——按钮带点击分派、输入框绑编辑器、输出框只读；
/// 输入: item — 调试项；input — 会话标识编辑器实体；this — 组件弱引用；
///       cx — App（主题 token）
/// 输出: `Div` 行
fn item_row(
    item: &DebugItem,
    input: &Entity<TextareaState>,
    this: &WeakEntity<GPUIAgentTerminal>,
    cx: &App,
) -> Div {
    match item {
        DebugItem::Button { label, action } => {
            let action = *action;
            let weak = this.clone();
            let shown = format!("[ {label} ]");
            // id / test_text / on_click 必须落在同一元素上（观察注册按 id 找）。
            div().mx_3().mt_1().child(
                div()
                    .id(format!("dbg-btn-{label}"))
                    .px_3()
                    .py_1()
                    .bg(cx.theme().list_active)
                    .text_sm()
                    .text_color(cx.theme().foreground)
                    .cursor_pointer()
                    .test_support()
                    .test_text(shown.clone())
                    .child(shown)
                    .on_click(move |_, _, cx| {
                        if let Some(entity) = weak.upgrade() {
                            entity.update(cx, |term, cx| term.run_debug_action(action, cx));
                        }
                    }),
            )
        }
        DebugItem::Input { label, .. } => div()
            .mx_3()
            .mt_2()
            .flex()
            .flex_col()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(div().child(format!("{label}:")))
            .child(
                div()
                    .mt_1()
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(Textarea::new(input).appearance(false)),
            ),
        DebugItem::Output { label, content, .. } => {
            let shown = if content.is_empty() {
                format!("{label}: —")
            } else {
                format!("{label}: {content}")
            };
            div()
                .mx_3()
                .mt_2()
                .mb_3()
                .text_sm()
                .text_color(cx.theme().foreground)
                .child(div().child(shown.clone()).test_text(shown))
        }
    }
}

#[cfg(test)]
mod tests {
    //! 显式导入、不用 glob——`gpui_kit::*` 会把 `#[test]` 宏遮蔽掉，
    //! 遮蔽后宏生成的 `#[test]` 无限递归展开（宿主仓同款教训）。
    use super::{DebugItem, DebugSubsystem};
    use crate::gpui_agent::debug::subsystem::DebugAction;

    /// 面板行按注册序产出，且三类控件各自可辨（测试用 `test_text` 拼接）。
    #[test]
    fn panel_rows_follow_registration_order() {
        let sub = DebugSubsystem::with_session_api();
        let labels: Vec<&str> = sub
            .items()
            .iter()
            .map(|i| match i {
                DebugItem::Button { label, .. } => label.as_str(),
                DebugItem::Input { label, .. } => label.as_str(),
                DebugItem::Output { label, .. } => label.as_str(),
            })
            .collect();
        // 与 spec「标识/列表/新建各一按钮，切换为输入框+按钮，接管与解除各一，
        // 等待查询与交付各一（逐项覆盖 HostApi::SURFACE）」
        assert_eq!(
            labels,
            [
                "session_id",
                "list_session",
                "input → session_id / body",
                "switch_session",
                "new_session",
                "lock_input",
                "unlock_input",
                "wait_state",
                "deliver",
                "trust_state",
                "result",
            ]
        );
    }

    /// 注册序与动作一一对应（分派层据此路由，不靠位置硬编码）。
    #[test]
    fn every_button_has_an_action() {
        let sub = DebugSubsystem::with_session_api();
        for item in sub.items() {
            if let DebugItem::Button { label, action } = item {
                assert!(
                    matches!(
                        action,
                        DebugAction::SessionId
                            | DebugAction::ListSession
                            | DebugAction::SwitchSession
                            | DebugAction::NewSession
                            | DebugAction::LockInput
                            | DebugAction::UnlockInput
                            | DebugAction::WaitState
                            | DebugAction::Deliver
                            | DebugAction::TrustState
                    ),
                    "未知动作: {label}"
                );
            }
        }
    }
}
