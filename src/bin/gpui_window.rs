//! `pi-shell-gpui` 独立窗口入口（spec: 独立窗口运行形态）。
//!
//! 功能：以 `gpui-support` 特性构建的独立窗口形态——拉起会话并内嵌
//! GPUIAgentTerminal；输入: 命令行参数（见 `--help` 与
//! [`pi_shell_rs::gpui_agent::window::USAGE`]：`--host-form` 两条构造路径、
//! `--pi-bin` / `--cwd` / `--prompt` 启动注入）；输出: 窗口进程，关闭窗口即
//! 退出并回收 pi（接管形态由组件回收，宿主形态由窗口进程回收）。
#![cfg(feature = "gpui-support")]

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{}", pi_shell_rs::gpui_agent::window::USAGE);
        return;
    }
    match pi_shell_rs::gpui_agent::window::RunOptions::from_args(&args) {
        Ok(opts) => pi_shell_rs::gpui_agent::window::run_with(opts),
        Err(e) => {
            eprintln!("{e}");
            eprintln!("{}", pi_shell_rs::gpui_agent::window::USAGE);
            std::process::exit(2);
        }
    }
}
