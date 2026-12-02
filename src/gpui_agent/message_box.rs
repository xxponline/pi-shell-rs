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

/// GPUI 测试工具名（阻塞式消息框）。
pub const TEST_MSGBOX: &str = "test_msgbox";

/// GPUI 测试工具名（非阻塞等待，`add-session-wait`）。
pub const TEST_WAIT: &str = "test_wait";

/// 关框时的交付信息（`test_wait` 专属）：关框走真实 deliver。
#[derive(Debug, Clone)]
pub struct WaitDelivery {
    /// 等待标识（交付校验与 `[反馈 <id>]` 前缀用）。
    pub wait_id: String,
    /// 业务反馈正文（原样保留在前缀之后）。
    pub feedback: String,
}

/// 消息框面板宽度占窗比（与浮层面板同为 70%）。
const PANEL_WIDTH_PCT: f32 = 70.0;

/// 一条待显示的弹框请求（桥线程 → GPUI 线程）。
///
/// `done` 在用户关闭消息框时收到一次；阻塞式 `test_msgbox` 的 executor
/// 等待它。`wait` 为 Some 时关框走真实交付（`test_wait`）。
pub struct MsgBoxRequest {
    /// 框内文本。
    pub text: String,
    /// 关框通知发送端。
    pub done: Sender<()>,
    /// 交付信息（`test_wait`）；`None` = 纯展示框（`test_msgbox`）。
    pub wait: Option<WaitDelivery>,
}

/// 打开中的消息框状态（挂在终端组件上，随组件生命周期）。
pub struct MessageBoxState {
    /// 框内文本（支持多行）。
    pub text: String,
    /// 关框通知发送端；`None` = 已关闭（防重复发送）。
    pub done: Option<Sender<()>>,
    /// 交付信息（`test_wait`）；`Some` 时关框触发真实 deliver。
    pub wait: Option<WaitDelivery>,
}

impl MessageBoxState {
    /// 构造纯展示打开态（`test_msgbox`）。
    ///
    /// 输入: text — 框内文本；done — 关框通知端
    /// 输出: 打开态（无交付信息）；副作用无
    pub fn new(text: String, done: Sender<()>) -> Self {
        Self {
            text,
            done: Some(done),
            wait: None,
        }
    }

    /// 附上交付信息（`test_wait`）：关框时走真实 deliver。
    ///
    /// 输入: wait — 等待标识与反馈正文
    /// 输出: 自身（链式）；副作用无
    pub fn with_wait(mut self, wait: WaitDelivery) -> Self {
        self.wait = Some(wait);
        self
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

/// standalone GPUI 窗口的注入配置：清单 `test_msgbox` + `test_wait`。
///
/// 功能: 生成与嵌入形态同构的 [`ToolInjection`]（核心只认这个接口）。
/// 输入: dispatch — 把弹框请求交给 GPUI 侧的回调（内部应投递到 UI 线程）；
///       该回调返回 `false` 表示窗口未就绪；
/// 输出: [`ToolInjection`]；`test_msgbox` executor **阻塞**至关框后返回
///       「已弹出」，`test_wait` executor **立即返回**并携带等待标记；
///       未就绪/通道断开时返回失败结果（不 panic、不挂死）
pub fn test_tools_injection(
    dispatch: impl Fn(MsgBoxRequest) -> bool + Send + Sync + 'static,
) -> ToolInjection {
    ToolInjection {
        tools: vec![test_msgbox_spec(), test_wait_spec()],
        executor: std::sync::Arc::new(move |name, args| {
            let text = args
                .get("text")
                .and_then(|t| t.as_str())
                .unwrap_or("(无文本)")
                .to_string();
            match name {
                TEST_MSGBOX => {
                    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
                    if !dispatch(MsgBoxRequest {
                        text,
                        done: done_tx,
                        wait: None,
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
                }
                TEST_WAIT => {
                    // 非阻塞（与 test_msgbox 对照）：立即返回带等待标记；
                    // 关框时经 WaitDelivery 走真实 deliver（design D8）。
                    let wait_id = args
                        .get("waitId")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .unwrap_or_else(|| {
                            let nanos = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_nanos())
                                .unwrap_or(0);
                            format!("w-{nanos}")
                        });
                    let feedback = args
                        .get("feedback")
                        .and_then(|v| v.as_str())
                        .unwrap_or("已确认")
                        .to_string();
                    // 无阻塞方：receiver 立即丢弃，关框通知无人等待也无妨。
                    let (done_tx, _done_rx) = std::sync::mpsc::channel::<()>();
                    // 载荷先取：框文本与反馈要随等待标记落盘，重启后据此复现（6.3）。
                    let payload = serde_json::json!({
                        "source": TEST_WAIT,
                        "text": text.clone(),
                        "feedback": feedback.clone(),
                    });
                    if !dispatch(MsgBoxRequest {
                        text,
                        done: done_tx,
                        wait: Some(WaitDelivery {
                            wait_id: wait_id.clone(),
                            feedback,
                        }),
                    }) {
                        return pi_shell_rs::rpc::ToolExecResult::error(
                            "GPUI 窗口未就绪，无法显示等待框",
                        );
                    }
                    pi_shell_rs::rpc::ToolExecResult::ok(format!("已进入等待 {wait_id}"))
                        .with_wait(pi_shell_rs::wait::WaitMarker {
                            id: wait_id,
                            payload,
                        })
                        // 等待类结果收束本批工具：不再多生成一句「等待中」，
                        // 会话直接进空闲（add-session-wait Q1）。
                        .with_terminate()
                }
                other => pi_shell_rs::rpc::ToolExecResult::error(format!("未知工具: {other}")),
            }
        }),
    }
}

/// `test_wait` 的工具声明（模型可见面）。
///
/// 输入: 无；输出: 名字/描述/参数 schema/提示词片段齐全的 [`ToolSpec`]
pub fn test_wait_spec() -> ToolSpec {
    ToolSpec {
        name: TEST_WAIT.to_string(),
        label: Some("测试等待".to_string()),
        description: "进入等待反馈状态：立即返回并让会话等待外部反馈，同时弹出宿主消息框；\
                      用户关闭消息框时以 [反馈 <id>] 注入反馈并继续。参数 text 为框内文本，\
                      feedback 为关框时注入的反馈正文（缺省“已确认”）。"
            .to_string(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "text": {"type": "string", "description": "消息框要显示的文本"},
                "feedback": {"type": "string", "description": "关框时注入的反馈正文"},
                "waitId": {"type": "string", "description": "等待标识（缺省自动生成）"}
            },
            "required": ["text"],
            "additionalProperties": false
        }),
        prompt_snippet: Some(
            "test_wait(text, feedback?): 进入等待反馈状态，收到反馈后继续".to_string(),
        ),
        prompt_guidelines: None,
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
        MsgBoxRequest, MessageBoxState, TEST_MSGBOX, TEST_WAIT, test_msgbox_spec,
        test_tools_injection, test_wait_spec,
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
        let injection = test_tools_injection(move |req| {
            *sink.lock().unwrap() = Some(req);
            true
        });
        let exec = injection.executor.clone();
        let handle = crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Transient, move || {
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
        let injection = test_tools_injection(|_| false);
        let result = (injection.executor)(TEST_MSGBOX, serde_json::json!({"text": "x"}));
        assert!(result.is_error);
        assert!(result.text.contains("未就绪"));
    }

    /// 未知工具名走失败结果（不误弹框）。
    #[test]
    fn unknown_tool_name_fails() {
        let injection = test_tools_injection(|_| true);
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

    /// `test_wait` 声明形状：模型可见面齐全、参数含 text/feedback/waitId、
    /// 不撞 pi 内置名。
    #[test]
    fn wait_spec_is_model_visible_and_not_reserved() {
        let spec = test_wait_spec();
        assert_eq!(spec.name, TEST_WAIT);
        assert!(!spec.description.is_empty());
        assert_eq!(spec.parameters["required"][0], "text");
        assert!(spec.parameters["properties"]["feedback"].is_object());
        assert!(spec.parameters["properties"]["waitId"].is_object());
        assert!(
            pi_shell_rs::rpc::bridge::reserved_tool_name(&spec.name).is_none(),
            "测试工具不得与内置名冲突"
        );
        // 清单同时含两个测试工具
        let injection = test_tools_injection(|_| true);
        let names: Vec<&str> = injection.tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec![TEST_MSGBOX, TEST_WAIT], "两工具都在清单");
    }

    /// `test_wait` 非阻塞（add-session-wait 6.1）：立即返回并携带等待标记，
    /// 弹框请求携带交付信息；与 `test_msgbox` 的阻塞形成对照。
    #[test]
    fn wait_executor_returns_immediately_with_marker() {
        let received: Arc<Mutex<Option<MsgBoxRequest>>> = Arc::new(Mutex::new(None));
        let sink = received.clone();
        let injection = test_tools_injection(move |req| {
            *sink.lock().unwrap() = Some(req);
            true
        });

        let started = std::time::Instant::now();
        let result = (injection.executor)(
            TEST_WAIT,
            serde_json::json!({"text": "等确认", "feedback": "通过", "waitId": "w-7"}),
        );
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(500),
            "executor 不得阻塞（对照 test_msgbox）: {elapsed:?}"
        );
        assert!(!result.is_error);

        let marker = result.wait.expect("结果必须携带等待标记");
        assert_eq!(marker.id, "w-7");
        assert_eq!(marker.payload["source"], TEST_WAIT);
        assert!(
            result.terminate,
            "等待类结果应带收束标记（省掉「等待确认中」那轮生成）"
        );

        let req = received.lock().unwrap().take().expect("应派发弹框请求");
        assert_eq!(req.text, "等确认");
        let delivery = req.wait.expect("test_wait 框必须带交付信息");
        assert_eq!(delivery.wait_id, "w-7");
        assert_eq!(delivery.feedback, "通过");
    }

    /// 标记经桥落盘：`test_wait` 的结果写入伴生等待文件（会话进入等待），
    /// 且应答帧不携带标记（不回传 pi）。
    #[test]
    fn wait_marker_lands_in_companion_file_via_bridge() {
        use pi_shell_rs::rpc::bridge::{parse_frame, route_frame};

        let dir = std::env::temp_dir().join(format!(
            "wait-tool-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let session = dir.join("s.jsonl");

        let injection = test_tools_injection(|_| true);
        let frame = parse_frame(&format!(
            r#"{{"method":"call","id":"1","callId":"c1","name":"{TEST_WAIT}","arguments":{{"text":"t","waitId":"w-9"}}}}"#
        ));
        let reply = route_frame(&frame, &injection.tools, &injection.executor, Some(&session))
            .expect("应答");
        assert!(
            reply["result"].get("wait").is_none(),
            "等待标记不得回传 pi"
        );
        assert_eq!(reply["result"]["isError"], false);

        let state = pi_shell_rs::wait::read_wait(&session).expect("会话应进入等待");
        assert_eq!(state.wait_id, "w-9");
        assert_eq!(state.tool, TEST_WAIT);
        assert_eq!(state.tool_call_id, "c1");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
