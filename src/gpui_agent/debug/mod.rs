//! 调试子系统（`add-host-session-api` D8）：外围测试台，embed 模式零触达。
//!
//! - [`subsystem`]：只有按钮 / 输入框 / 输出框三类控件的通用注册表
//! - [`view`]：由主窗口状态行右端按钮打开的调试视图
//!
//! 依赖方向：`debug → gpui_agent::terminal`（单向读 `HostApi` 与状态），
//! 核心层（`app`/`session`/`rpc`）不感知本模块。

pub mod subsystem;
pub mod view;
