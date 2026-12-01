//! standalone GPUI 窗口的测试工具：阻塞式消息框（tool-bridge，`pi-shell-gpui` 专属）。
//!
//! 边界（design D8）：工具清单与执行器属于**窗口宿主**，不进核心 `rpc`/`session`
//! 层——核心只提供桥协议与装配（`rpc::bridge`）。终端 TUI（`pi-shell-rs`）不注入；
//! 嵌入形态由外部宿主自带 executor；只有本仓的 standalone GPUI 窗口注入
//! `test_msgbox`，用来现场验证「清单注入 → 模型调用 → 宿主执行 → 结果回传」。
//!
//! 执行语义与嵌入形态一致：executor **阻塞**到用户关闭消息框才返回。

use std::sync::mpsc::Sender;

use gpui_kit::base::TestTextExt;
use gpui_kit::component::theme::ActiveTheme;
use gpui_kit::*;

use pi_shell_rs::rpc::bridge::{ToolInjection, ToolSpec};

/// GPUI 测试工具名（注入清单里唯一的一条）。
pub const TEST_MSGBOX: &str = "test_msgbox";

/// 消息框面板宽度占窗比（与浮层面板同为 70%）。
const PANEL_WIDTH_PCT: f32 = 70.0;

/// 一条待显示的弹框请求（桥线程 → GPUI 线程）。
///
/// `done` 在用户关闭消息框时收到一次；桥线程上的 executor 阻塞等待它。
pub struct MsgBoxRequest {
    /// 框内文本。
    pub text: String,
    /// 关框通知发送端。
    pub done: Sender<()>,
}

/// 打开中的消息框状态（挂在终端组件上，随组件生命周期）。
pub struct MessageBoxState {
    /// 框内文本（支持多行）。
    pub text: String,
    /// 关框通知发送端；`None` = 已关闭（防重复发送）。
    pub done: Option<Sender<()>>,
}

impl MessageBoxState {
    /// 构造打开态。
    ///
    /// 输入: text — 框内文本；done — 关框通知端
    /// 输出: 打开态；副作用无
    pub fn new(text: String, done: Sender<()>) -> Self {
        Self {
            text,
            done: Some(done),
        }
    }

    /// 关闭并放行阻塞中的 executor。
    ///
    /// 输入: 无（取走 `done`）
    /// 输出: `true` = 首次关闭（已发通知）；`false` = 重复关闭（无副作用）
    pub fn close(&mut self) -> bool {
        match self.done.take() {
            Some(tx) => tx.send(()).is_ok(),
            None => false,
        }
    }
}

/// standalone GPUI 窗口的注入配置：清单 `test_msgbox` + 阻塞执行器。
///
/// 功能: 生成与嵌入形态同构的 [`ToolInjection`]（核心只认这个接口）。
/// 输入: dispatch — 把弹框请求交给 GPUI 侧的回调（内部应投递到 UI 线程）；
///       该回调返回 `false` 表示窗口未就绪；
/// 输出: [`ToolInjection`]；executor 阻塞至关框后返回「已弹出」，
///       未就绪/通道断开时返回失败结果（不 panic、不挂死）
pub fn test_msgbox_injection(
    dispatch: impl Fn(MsgBoxRequest) -> bool + Send + Sync + 'static,
) -> ToolInjection {
    ToolInjection {
        tools: vec![test_msgbox_spec()],
        executor: std::sync::Arc::new(move |name, args| {
            if name != TEST_MSGBOX {
                return pi_shell_rs::rpc::ToolExecResult::error(format!("未知工具: {name}"));
            }
            let text = args
                .get("text")
                .and_then(|t| t.as_str())
                .unwrap_or("(无文本)")
                .to_string();
            let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
            if !dispatch(MsgBoxRequest {
                text,
                done: done_tx,
            }) {
                return pi_shell_rs::rpc::ToolExecResult::error(
                    "GPUI 窗口未就绪，无法显示消息框",
                );
            }
            // 阻塞至用户关闭（与嵌入形态一致：关框前调用保持在途）。
            match done_rx.recv() {
                Ok(()) => pi_shell_rs::rpc::ToolExecResult::ok("已弹出"),
                Err(_) => pi_shell_rs::rpc::ToolExecResult::error("消息框等待被中断"),
            }
        }),
    }
}

/// `test_msgbox` 的工具声明（模型可见面）。
///
/// 输入: 无；输出: 名字/描述/参数 schema/提示词片段齐全的 [`ToolSpec`]，
///       名称不与 pi 内置工具冲突（宿主侧校验会拒绝重名）
pub fn test_msgbox_spec() -> ToolSpec {
    ToolSpec {
        name: TEST_MSGBOX.to_string(),
        label: Some("测试消息框".to_string()),
        description: "弹出一个阻塞式消息框并等待用户关闭。参数 text 为框内文本。\
                      用于验证宿主工具注入链路。"
            .to_string(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "text": {"type": "string", "description": "消息框要显示的文本"}
            },
            "required": ["text"],
            "additionalProperties": false
        }),
        prompt_snippet: Some(
            "test_msgbox(text): 弹出宿主侧消息框并等待关闭（注入链路自检）".to_string(),
        ),
        prompt_guidelines: None,
    }
}

/// 消息框覆盖层（全窗遮罩 + 居中面板，样式取主题 token）。
///
/// 输入: state — 打开中的消息框；size — 整窗像素；cx — App（主题 token）
/// 输出: 绝对定位的覆盖元素（阻断后方鼠标命中）；无副作用
pub(crate) fn message_box_layer(
    state: &MessageBoxState,
    size: Size<Pixels>,
    cx: &App,
) -> AnyElement {
    let vw = f32::from(size.width);
    let panel_w = vw * PANEL_WIDTH_PCT / 100.0;
    let body = state.text.clone();
    div()
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .bg(cx.theme().overlay)
        .child(
            div()
                .flex()
                .flex_col()
                .w(px(panel_w))
                .max_h(px(f32::from(size.height) * 0.6))
                .overflow_hidden()
                .bg(cx.theme().popover)
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .px_3()
                        .py_2()
                        .text_sm()
                        .text_color(cx.theme().foreground)
                        .child("宿主工具 · test_msgbox".to_string()),
                )
                .child(
                    div()
                        .px_3()
                        .py_1()
                        .text_sm()
                        .text_color(cx.theme().foreground)
                        .child(body.clone())
                        .test_text(body),
                )
                .child(
                    div()
                        .px_3()
                        .py_2()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("Enter / Esc 关闭".to_string()),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    // 显式导入（不用 glob）：glob 会把 gpui 的 `test` 属性宏带进来，
    // 裸 `#[test]` 会解析到它 → 无限递归（见 window.rs 同款注释）。
    use super::{
        MsgBoxRequest, MessageBoxState, TEST_MSGBOX, test_msgbox_injection, test_msgbox_spec,
    };
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// 清单形状：模型可见面齐全且不撞 pi 内置名。
    #[test]
    fn spec_is_model_visible_and_not_reserved() {
        let spec = test_msgbox_spec();
        assert_eq!(spec.name, TEST_MSGBOX);
        assert!(!spec.description.is_empty());
        assert_eq!(spec.parameters["required"][0], "text");
        assert!(spec.prompt_snippet.is_some());
        assert!(
            pi_shell_rs::rpc::bridge::reserved_tool_name(&spec.name).is_none(),
            "测试工具不得与内置名冲突"
        );
    }

    /// executor 阻塞到关框：派发先到、结果后到。
    #[test]
    fn executor_blocks_until_closed() {
        let received: Arc<Mutex<Option<MsgBoxRequest>>> = Arc::new(Mutex::new(None));
        let sink = received.clone();
        let injection = test_msgbox_injection(move |req| {
            *sink.lock().unwrap() = Some(req);
            true
        });
        let exec = injection.executor.clone();
        let handle = std::thread::spawn(move || {
            exec(TEST_MSGBOX, serde_json::json!({"text": "hi"}))
        });

        let mut req = None;
        for _ in 0..100 {
            if let Some(r) = received.lock().unwrap().take() {
                req = Some(r);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let req = req.expect("必须派发弹框请求");
        assert_eq!(req.text, "hi");
        assert!(!handle.is_finished(), "关闭前调用必须保持在途");

        req.done.send(()).unwrap();
        let result = handle.join().unwrap();
        assert_eq!(result.text, "已弹出");
        assert!(!result.is_error);
    }

    /// 窗口未就绪时快速失败（不 panic、不挂死）。
    #[test]
    fn executor_fails_fast_without_window() {
        let injection = test_msgbox_injection(|_| false);
        let result = (injection.executor)(TEST_MSGBOX, serde_json::json!({"text": "x"}));
        assert!(result.is_error);
        assert!(result.text.contains("未就绪"));
    }

    /// 未知工具名走失败结果（不误弹框）。
    #[test]
    fn unknown_tool_name_fails() {
        let injection = test_msgbox_injection(|_| true);
        let result = (injection.executor)("other", serde_json::json!({}));
        assert!(result.is_error);
    }

    /// 关闭语义：首次发通知返回 true，重复关闭无副作用。
    #[test]
    fn state_close_is_idempotent() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut state = MessageBoxState::new("x".into(), tx);
        assert!(state.close());
        assert!(rx.try_recv().is_ok());
        assert!(!state.close(), "第二次关闭不再发通知");
    }
}
