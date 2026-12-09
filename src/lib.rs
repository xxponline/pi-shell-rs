//! pi-shell-rs 库：无头 RPC 连接、会话状态，以及驱动 `pi --mode rpc` 的
//! TUI 应用。`app` 模块是可嵌入内核：独立 bin 只是它的一层薄壳，宿主应用
//! （如 GUI shell）可注入输入源与虚拟终端后端后嵌入它。


// 允许 crate 内路径写成 `pi_shell_rs::rpc::...`（app 模块最初写在 bin
// crate 里，这个写法在 lib 里才成立）。
extern crate self as pi_shell_rs;

pub mod app;
pub mod rpc;
pub mod session;
pub mod thread_budget;
pub mod wait;

/// 测试期 `fake-pi` 定位与供给 helper（change `fix-windows-test-fake-pi`，
/// design D3 单测轨）；产线代码不可见。
#[cfg(test)]
pub(crate) mod test_util;

/// GPUI 构建模式（feature `gpui-support`，design D4）：核心薄层 RPC 路由
/// （kameo actor）与 GPUIAgentTerminal 组件。特性关闭时整棵树编译期不存在。
#[cfg(feature = "gpui-support")]
pub mod gpui_agent;
