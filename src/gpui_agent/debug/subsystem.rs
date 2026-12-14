//! 调试子系统（`add-host-session-api` D8）：只有按钮 / 输入框 / 输出框
//! 三类控件的通用注册表。
//!
//! 定位是**测试台**，不是通用 UI 框架：宿主侧代码把要暴露的调试项
//! `register` 进来，[`crate::gpui_agent::debug::view::DebugView`] 按注册
//! 顺序渲染。后续挂别的调试信息（桥状态、等待状态）只需再 `register`，
//! 视图无需改动。
//!
//! 特性门控：随 `gpui-support` 一同编入，默认构建零成本。

/// 按钮点击动作（逐项覆盖 `HostApi::SURFACE` 的控制面测试入口）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugAction {
    /// 查询当前会话标识并回填输出框。
    SessionId,
    /// 列出可切换会话并回填输出框。
    ListSession,
    /// 切换会话（目标取自会话标识输入框）。
    SwitchSession,
    /// 新建会话。
    NewSession,
    /// 业务接管输入（锁）。
    LockInput,
    /// 解除业务接管。
    UnlockInput,
    /// 查询当前等待状态（标识 / 相位 / 载荷）并回填输出框。
    WaitState,
    /// 交付反馈（等待标识取当前等待，正文取输入框）。
    Deliver,
    /// 查询项目信任状态（信任 / 未信任 / 未知）并回填输出框。
    TrustState,
}

/// 调试项：**只有这三类控件**，枚举本身即"未知类型不可表达"的保证。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebugItem {
    /// 按钮：标签 + 点击动作。
    Button {
        /// 按钮上显示的文本。
        label: String,
        /// 点击时执行的动作。
        action: DebugAction,
    },
    /// 输入框：可编辑值（切换会话的目标标识）。
    Input {
        /// 定位用标识。
        id: String,
        /// 字段标签。
        label: String,
        /// 当前值。
        value: String,
    },
    /// 输出框：只读内容，由动作回填。
    Output {
        /// 定位用标识。
        id: String,
        /// 字段标签。
        label: String,
        /// 当前内容。
        content: String,
    },
}

/// 调试子系统：按注册顺序保存调试项。
#[derive(Debug, Default)]
pub struct DebugSubsystem {
    /// 注册序的调试项（渲染与回填共用这一份顺序）。
    items: Vec<DebugItem>,
}

impl DebugSubsystem {
    /// 构造空调试子系统。
    ///
    /// 功能: 建一个未注册任何项的子系统；
    /// 输入: 无
    /// 输出: 空注册表（等价 `Default`）
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册一个调试项。
    ///
    /// 功能: 追加到注册序末尾；
    /// 输入: item — 按钮 / 输入框 / 输出框之一
    /// 输出: 无返回值；副作用为注册表增长
    pub fn register(&mut self, item: DebugItem) {
        self.items.push(item);
    }

    /// 按注册顺序读取全部调试项。
    ///
    /// 功能: 提供渲染用的只读视图；
    /// 输入: 无
    /// 输出: 与注册顺序一致的切片
    pub fn items(&self) -> &[DebugItem] {
        &self.items
    }

    /// 按注册顺序读取可变调试项。
    ///
    /// 功能: 提供回填/编辑用的可变视图；
    /// 输入: 无
    /// 输出: 与注册顺序一致的可变切片
    pub fn items_mut(&mut self) -> &mut [DebugItem] {
        &mut self.items
    }

    /// 回填输出框内容。
    ///
    /// 功能: 按 `id` 定位输出框并覆盖其内容；
    /// 输入: id — 输出框标识；content — 新内容
    /// 输出: `true` = 找到并回填；`false` = 无此标识（调用方自行提示）
    pub fn set_output(&mut self, id: &str, content: impl Into<String>) -> bool {
        let content = content.into();
        for item in &mut self.items {
            if let DebugItem::Output { id: oid, content: c, .. } = item
                && oid == id
            {
                *c = content;
                return true;
            }
        }
        false
    }

    /// 读输入框当前值。
    ///
    /// 功能: 按 `id` 定位输入框；
    /// 输入: id — 输入框标识
    /// 输出: `Some(值)` = 找到；`None` = 无此标识
    pub fn input_value(&self, id: &str) -> Option<&str> {
        self.items.iter().find_map(|i| match i {
            DebugItem::Input { id: iid, value, .. } if iid == id => Some(value.as_str()),
            _ => None,
        })
    }

    /// 回写输入框值（渲染层把编辑器内容镜像进子系统，供统一读取口径）。
    ///
    /// 功能: 按 `id` 定位输入框并覆盖其值；
    /// 输入: id — 输入框标识；value — 编辑器当前值
    /// 输出: `true` = 找到并回写；`false` = 无此标识
    pub fn set_input(&mut self, id: &str, value: impl Into<String>) -> bool {
        let value = value.into();
        for item in &mut self.items {
            if let DebugItem::Input { id: iid, value: v, .. } = item
                && iid == id
            {
                *v = value;
                return true;
            }
        }
        false
    }

    /// 定位按钮动作（渲染层命中测试用）。
    ///
    /// 功能: 按标签找按钮动作；
    /// 输入: label — 按钮标签
    /// 输出: `Some(动作)` = 找到；`None` = 无此按钮
    pub fn action_for_label(&self, label: &str) -> Option<DebugAction> {
        self.items.iter().find_map(|i| match i {
            DebugItem::Button { label: l, action } if l == label => Some(*action),
            _ => None,
        })
    }

    /// 注册宿主会话接口的测试控件（spec: 调试视图承载宿主会话接口测试）。
    ///
    /// 功能: 把 6 个宿主接口映射为按钮 / 输入框 / 输出框并按固定顺序注册；
    /// 输入: 无
    /// 输出: 已注册 8 项的子系统——标识/列表/新建/接管/解除各一按钮，
    ///       切换为「输入框 + 按钮」，末尾一个结果输出框
    pub fn with_session_api() -> Self {
        let mut sub = Self::new();
        sub.register(DebugItem::Button {
            label: "session_id".into(),
            action: DebugAction::SessionId,
        });
        sub.register(DebugItem::Button {
            label: "list_session".into(),
            action: DebugAction::ListSession,
        });
        // 单输入框双用途：切换目标标识 / 交付反馈正文（视图只挂一个 textarea）。
        sub.register(DebugItem::Input {
            id: "sid".into(),
            label: "input → session_id / body".into(),
            value: String::new(),
        });
        sub.register(DebugItem::Button {
            label: "switch_session".into(),
            action: DebugAction::SwitchSession,
        });
        sub.register(DebugItem::Button {
            label: "new_session".into(),
            action: DebugAction::NewSession,
        });
        sub.register(DebugItem::Button {
            label: "lock_input".into(),
            action: DebugAction::LockInput,
        });
        sub.register(DebugItem::Button {
            label: "unlock_input".into(),
            action: DebugAction::UnlockInput,
        });
        sub.register(DebugItem::Button {
            label: "wait_state".into(),
            action: DebugAction::WaitState,
        });
        sub.register(DebugItem::Button {
            label: "deliver".into(),
            action: DebugAction::Deliver,
        });
        sub.register(DebugItem::Button {
            label: "trust_state".into(),
            action: DebugAction::TrustState,
        });
        sub.register(DebugItem::Output {
            id: "out".into(),
            label: "result".into(),
            content: String::new(),
        });
        sub
    }

    /// 控制面动作 → 调试台按钮标签（逐项对齐 [`crate::app::host_api::HostApi::SURFACE`]）。
    ///
    /// 功能: 给契约测试提供「方法清单 ↔ 按钮标签」的唯一映射；新增控制面
    ///       方法必须同时进 `HostApi::SURFACE` 与本表；
    /// 输入: 无（编译期常量）；
    /// 输出: (控制面方法名, 按钮标签) 切片
    pub const SURFACE_BUTTONS: &'static [(&'static str, &'static str)] = &[
        ("session_id", "session_id"),
        ("list_session", "list_session"),
        ("switch_session", "switch_session"),
        ("new_session", "new_session"),
        ("set_input_locked", "lock_input"),
        ("set_input_locked", "unlock_input"),
        ("wait_state", "wait_state"),
        ("deliver", "deliver"),
        ("trust_state", "trust_state"),
    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_keeps_order_across_three_kinds() {
        let mut sub = DebugSubsystem::new();
        sub.register(DebugItem::Button {
            label: "list_session".into(),
            action: DebugAction::ListSession,
        });
        sub.register(DebugItem::Input {
            id: "sid".into(),
            label: "session_id".into(),
            value: "abc".into(),
        });
        sub.register(DebugItem::Output {
            id: "out".into(),
            label: "result".into(),
            content: String::new(),
        });
        sub.register(DebugItem::Button {
            label: "new_session".into(),
            action: DebugAction::NewSession,
        });

        let labels: Vec<&str> = sub
            .items()
            .iter()
            .map(|i| match i {
                DebugItem::Button { label, .. } => label.as_str(),
                DebugItem::Input { label, .. } => label.as_str(),
                DebugItem::Output { label, .. } => label.as_str(),
            })
            .collect();
        assert_eq!(labels, ["list_session", "session_id", "result", "new_session"]);
    }

    #[test]
    fn set_output_and_input_value_locate_by_id() {
        let mut sub = DebugSubsystem::new();
        sub.register(DebugItem::Input {
            id: "sid".into(),
            label: "session_id".into(),
            value: "old".into(),
        });
        sub.register(DebugItem::Output {
            id: "out".into(),
            label: "result".into(),
            content: String::new(),
        });

        assert_eq!(sub.input_value("sid"), Some("old"));
        assert_eq!(sub.input_value("nope"), None);
        assert!(sub.set_output("out", "(true, \"\")"));
        assert_eq!(sub.input_value("sid"), Some("old"), "输入框不受影响");
        assert!(!sub.set_output("nope", "x"), "无此标识应返回 false");

        // 内容确实写进了输出框
        let content = sub.items().iter().find_map(|i| match i {
            DebugItem::Output { id, content, .. } if id == "out" => Some(content.as_str()),
            _ => None,
        });
        assert_eq!(content, Some("(true, \"\")"));
    }

    #[test]
    fn action_for_label_resolves_buttons_only() {
        let mut sub = DebugSubsystem::new();
        sub.register(DebugItem::Button {
            label: "lock_input".into(),
            action: DebugAction::LockInput,
        });
        sub.register(DebugItem::Output {
            id: "lock_input".into(),
            label: "同名输出框".into(),
            content: String::new(),
        });
        assert_eq!(
            sub.action_for_label("lock_input"),
            Some(DebugAction::LockInput)
        );
        assert_eq!(sub.action_for_label("missing"), None);
    }

    /// 枚举只有三类控件 = "未知类型不可表达"在类型层成立。
    #[test]
    fn only_three_control_kinds_are_expressible() {
        let all = [
            DebugItem::Button {
                label: "b".into(),
                action: DebugAction::SessionId,
            },
            DebugItem::Input {
                id: "i".into(),
                label: "l".into(),
                value: String::new(),
            },
            DebugItem::Output {
                id: "o".into(),
                label: "l".into(),
                content: String::new(),
            },
        ];
        // 三种之外没有别的构造路径（编译期保证），此处锁死变体名防漂移
        let kind = |i: &DebugItem| match i {
            DebugItem::Button { .. } => "button",
            DebugItem::Input { .. } => "input",
            DebugItem::Output { .. } => "output",
        };
        let kinds: Vec<&str> = all.iter().map(kind).collect();
        assert_eq!(kinds, ["button", "input", "output"]);
    }

    /// 契约（spec: embedder-contract「受支持嵌入用法由本仓定义并可测」）：
    /// 调试台按钮与控制面成文清单 `HostApi::SURFACE` 逐项对齐——
    /// **缺任一即红**，且 `set_input_locked` 因锁/解两个入口占两格。
    #[test]
    fn debug_buttons_cover_host_surface_item_by_item() {
        use crate::app::host_api::HostApi;

        let sub = DebugSubsystem::with_session_api();
        let registered: Vec<&str> = sub
            .items()
            .iter()
            .filter_map(|i| match i {
                DebugItem::Button { label, .. } => Some(label.as_str()),
                _ => None,
            })
            .collect();

        // ① 映射表里的每个方法都在 SURFACE 里，且每个方法都有按钮
        let mut covered: Vec<&str> = Vec::new();
        for (method, button) in DebugSubsystem::SURFACE_BUTTONS {
            assert!(
                HostApi::SURFACE.contains(method),
                "映射表方法 {method} 未列入 HostApi::SURFACE"
            );
            assert!(
                registered.contains(button),
                "控制面 {method} 缺调试台入口 {button}"
            );
            if !covered.contains(method) {
                covered.push(method);
            }
        }
        // ② SURFACE 每个方法都被映射覆盖（新方法进表即漏配 → 红）
        for method in HostApi::SURFACE {
            assert!(
                covered.contains(method),
                "控制面 {method} 未映射到任何调试台按钮"
            );
        }
        // ③ 反向：没有多余按钮（除映射表列出的之外）
        for button in &registered {
            assert!(
                DebugSubsystem::SURFACE_BUTTONS.iter().any(|(_, b)| b == button),
                "调试台按钮 {button} 未在映射表中"
            );
        }
    }
}
