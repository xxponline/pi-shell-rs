//! 独立窗口运行形态（spec: 独立窗口运行形态）。
//!
//! 创建 gpui-kit 窗口并内嵌 [`crate::gpui_agent::terminal::GPUIAgentTerminal`]；
//! 关闭窗口时退出会话并回收 pi 子进程（`pi-shell-gpui` bin 的入口逻辑）。
//!
//! 生命周期：探活成功 → 开窗（组件接管会话）→ 关窗/退出 → 组件实体 Drop
//! 与 `on_app_quit` 钩子双路调用幂等 `shutdown`，pi 必被回收。

use gpui_kit::*;

use crate::gpui_agent::actor::{RpcActor, RpcSession};
use crate::gpui_agent::message_box::{MsgBoxRequest, test_tools_injection};
use crate::gpui_agent::terminal::GPUIAgentTerminal;
use pi_shell_rs::rpc::bridge::{BridgeConfig, prepare_launch};

/// 独立窗口启动配置（spec: 独立窗口运行形态 + 夹具的两条构造路径与启动注入）。
#[derive(Debug, Default, Clone)]
pub struct RunOptions {
    /// 宿主构造路径：会话外持，组件经 `from_parts` 挂载——组件不持有会话
    /// 所有权，事件循环退出后由**宿主**（本窗口进程）回收 pi。
    /// `false`（默认）= 既有接管路径：会话按值移交组件，关窗由组件回收 pi。
    pub host_form: bool,
    /// pi 可执行文件；`None` = `resolve_binary()`（`PI_BIN` 覆盖或 `pi`）。
    pub pi_bin: Option<String>,
    /// 会话工作目录；`None` = 继承当前进程 cwd。
    pub cwd: Option<std::path::PathBuf>,
    /// 启动即提交的初始输入（6.2 最小启动注入）；`None`/空串 = 不注入。
    pub prompt: Option<String>,
}

/// `pi-shell-gpui` 命令行用法（`--help` 与参数错误时打印）。
pub const USAGE: &str = "用法: pi-shell-gpui [选项]

      --host-form         宿主构造路径（会话外持；组件不持有会话所有权）
      --pi-bin <路径>      pi 可执行文件（默认 PI_BIN 环境变量或 pi）
      --cwd <目录>         会话工作目录
      --prompt <文本>      启动即提交的初始输入（无需人工输入即可复现场景）
      -h, --help          显示本帮助";

impl RunOptions {
    /// 从命令行参数解析启动配置。
    ///
    /// 功能: 识别 `--host-form`、`--pi-bin/--cwd/--prompt`（`--k=v` 与
    ///       `--k v` 两种写法都支持）；
    /// 输入: args — 不含程序名的参数切片；
    /// 输出: `Ok(RunOptions)`；未知参数或缺值 → `Err(中文原因)`（调用方打印
    ///       [`USAGE`] 并以退出码 2 结束）
    pub fn from_args(args: &[String]) -> Result<Self, String> {
        let mut out = Self::default();
        let mut i = 0;
        while i < args.len() {
            let raw = args[i].clone();
            let (flag, inline) = match raw.split_once('=') {
                Some((f, v)) => (f, Some(v.to_string())),
                None => (raw.as_str(), None),
            };
            match flag {
                "--host-form" => {
                    if inline.is_some() {
                        return Err("--host-form 不接受值".to_string());
                    }
                    out.host_form = true;
                }
                "--pi-bin" | "--cwd" | "--prompt" => {
                    let value = match inline {
                        Some(v) => v,
                        None => {
                            i += 1;
                            args.get(i)
                                .cloned()
                                .ok_or_else(|| format!("{flag} 需要一个值"))?
                        }
                    };
                    match flag {
                        "--pi-bin" => out.pi_bin = Some(value),
                        "--cwd" => out.cwd = Some(std::path::PathBuf::from(value)),
                        _ => out.prompt = Some(value),
                    }
                }
                other => return Err(format!("未知参数: {other}")),
            }
            i += 1;
        }
        if out.prompt.as_deref() == Some("") {
            out.prompt = None;
        }
        Ok(out)
    }
}

/// 组件挂载方式（6.1：独立窗口的两条构造路径）。
///
/// 变体: [`Mount::Takeover`] = 既有接管路径（会话按值移交组件）；
///       [`Mount::Host`] = 宿主路径（会话留在窗口进程，组件只取三件可复制值）。
enum Mount {
    /// 接管形态：组件持有会话，关窗由组件回收 pi（默认路径）。
    Takeover(RpcSession),
    /// 宿主形态：会话外持，组件经 `from_parts` 挂载（spec: 宿主形态构造）。
    Host {
        /// 路由 actor 引用（组件自建订阅）。
        actor: kameo::actor::ActorRef<RpcActor>,
        /// 命令句柄（提交/中止）。
        commander: pi_shell_rs::rpc::CommandSender,
        /// 探活快照（组件自建状态）。
        probe: serde_json::Value,
    },
}

impl Mount {
    /// 按挂载方式构造组件（两条路径共用同一渲染/输入/归约语义）。
    ///
    /// 功能: 分派到 `GPUIAgentTerminal::new`（接管）或 `from_parts`（宿主）；
    /// 输入: window/cx — gpui 窗口与实体上下文；
    /// 输出: 组件实体（供窗口挂载）
    fn build(self, window: &mut Window, cx: &mut Context<GPUIAgentTerminal>) -> GPUIAgentTerminal {
        match self {
            Mount::Takeover(session) => GPUIAgentTerminal::new(session, window, cx),
            Mount::Host {
                actor,
                commander,
                probe,
            } => GPUIAgentTerminal::from_parts(actor, commander, probe, window, cx),
        }
    }
}

/// 独立窗口入口（默认配置）：等价 `run_with(RunOptions::default())`。
///
/// 功能: 以接管路径 + 无启动注入运行独立窗口；
/// 输入: 无；
/// 输出: 同 [`run_with`]。
pub fn run() {
    run_with(RunOptions::default());
}

/// 独立窗口入口：拉起会话 → 开窗内嵌组件 → 阻塞运行至退出。
///
/// 功能: 解析 pi 二进制、spawn + `get_state` 探活（失败打印可读错误并
///       以退出码 1 结束，不悬挂不崩溃——spec: 启动探活与错误提示），
///       按 [`RunOptions::host_form`] 选构造路径，按 `prompt` 做启动注入，
///       然后进入 gpui 事件循环（`QuitMode::LastWindowClosed`：关窗即退；
///       接管形态由组件的退出钩子/实体 Drop 回收 pi，宿主形态由本函数在
///       事件循环退出后回收——会话生死归宿主）；
/// 输入: opts — 启动配置（见 [`RunOptions`]）；
/// 输出: 无返回值；正常退出码 0，启动失败退出码 1（stderr 中文可读错误）。
/// pi `scrollbarTrack` 预计算（light.json okhsl → sRGB，task1.4）。
const SCROLLBAR_TRACK_LIGHT: &str = "#e1e3e4";
/// pi `scrollbarThumb` 预计算（light.json）。
const SCROLLBAR_THUMB_LIGHT: &str = "#96a0a4";
/// pi `scrollbarTrack` 预计算（dark.json）。
const SCROLLBAR_TRACK_DARK: &str = "#484e52";
/// pi `scrollbarThumb` 预计算（dark.json）。
const SCROLLBAR_THUMB_DARK: &str = "#97a0a5";

/// 滚动条 token 按 mode 覆写为 pi 值（task1.4；spec: 消息区滚动条 pi 同源）。
///
/// 功能: 把全局 Theme 的 light/dark 两份 `ThemeConfig.colors` 的
///       `scrollbar.background` / `scrollbar.thumb.background` /
///       `scrollbar.thumb.hover.background` 三个字段全部换成 pi
///       `scrollbarTrack/Thumb` 预计算 hex（pi 无 hover token → hover 取
///       thumb 值；kit 默认主题显式给了 hover，不写会残留默认灰），再触发
///       `Theme::change` 重解析；
/// 输入: cx — gpui App（须已 `gpui_kit::init` 且全局 Theme 已创建；
///       未创建时直接跳过——首次 `Theme::change` 后再调即可）；
/// 输出: 无返回；副作用为全局主题配置与解析色（track/thumb/hover）更新。
pub(crate) fn apply_pi_scrollbar_tokens(cx: &mut gpui_kit::App) {
    use gpui_kit::component::theme::{Theme, ThemeConfig};
    use std::rc::Rc;
    if !cx.has_global::<Theme>() {
        return;
    }
    let (light, dark, mode) = {
        let t = Theme::global(cx);
        (t.light_theme.clone(), t.dark_theme.clone(), t.mode)
    };
    let patch = |cfg: Rc<ThemeConfig>, track: &str, thumb: &str| -> Rc<ThemeConfig> {
        let mut c = cfg.as_ref().clone();
        c.colors.scrollbar = Some(track.into());
        c.colors.scrollbar_thumb = Some(thumb.into());
        c.colors.scrollbar_thumb_hover = Some(thumb.into());
        Rc::new(c)
    };
    {
        let t = Theme::global_mut(cx);
        t.light_theme = patch(light, SCROLLBAR_TRACK_LIGHT, SCROLLBAR_THUMB_LIGHT);
        t.dark_theme = patch(dark, SCROLLBAR_TRACK_DARK, SCROLLBAR_THUMB_DARK);
    }
    // reload_mode=true：换配置后重应用（`Theme::change` 文档承诺的通路）。
    Theme::change(mode, None, cx);
}

pub fn run_with(opts: RunOptions) {
    let binary = opts
        .pi_bin
        .clone()
        .unwrap_or_else(crate::rpc::resolve_binary);

    // 测试工具注入（tool-bridge）：只有 standalone GPUI 窗口注入 `test_msgbox`；
    // 终端 TUI 不注入，嵌入形态由外部宿主自带 executor（design D8）。
    // 桥线程 → 本进程 UI 线程：std 通道 + 前台任务泵（GPUI 非线程安全，
    // 不能在桥线程直接摸 App/实体）。
    let (req_tx, req_rx) = std::sync::mpsc::channel::<MsgBoxRequest>();
    let injection = test_tools_injection(move |req| req_tx.send(req).is_ok());
    let bridge = match prepare_launch(injection, BridgeConfig::default()) {
        Ok(bridge) => bridge,
        Err(e) => {
            eprintln!("工具桥启动失败: {e}");
            std::process::exit(1);
        }
    };
    // 桥服务端随进程存活（drop 即停监听）：放在 run() 栈上，闭包只借不取。
    let (mut args, env) = (bridge.args.clone(), bridge.env.clone());
    // 信任报告扩展无条件注入（change `trust-visibility-and-approve` D8）：
    // 与本路径必有的工具桥 `-e` 并存（pi 支持多个 `-e`）。
    match crate::rpc::trust::launch_args() {
        Ok(trust_args) => args.extend(trust_args),
        Err(e) => eprintln!("信任报告扩展注入失败（本次不显示未信任提示）: {e}"),
    }
    // 会话句柄先取出（伴生等待文件定位），桥本体随后留栈保活。
    let session_handle = bridge.server.session_handle();
    let _bridge = bridge.server;

    let session = match RpcSession::spawn_with_env(&binary, &args, opts.cwd.as_deref(), &env) {
        Ok(session) => session,
        Err(e) => {
            // 展示可读错误并干净结束（spec: pi 缺失 / 探活失败两 scenario）。
            eprintln!("{e}");
            eprintln!("请确认已安装 pi，并用原生 pi 完成登录（~/.pi/agent/auth.json）。");
            std::process::exit(1);
        }
    };
    let req_rx = std::sync::Mutex::new(req_rx);

    // 6.1 两条构造路径：宿主形态会话**留在本函数**（事件循环退出后由宿主回收），
    // 接管形态会话按值移交组件（关窗由组件回收）。
    let mut held = Some(session);
    let mount = if opts.host_form {
        let s = held.as_ref().expect("会话已建立");
        Mount::Host {
            actor: s.actor_ref(),
            commander: s.command_sender(),
            probe: s.probe.clone(),
        }
    } else {
        Mount::Takeover(held.take().expect("会话已建立"))
    };
    let prompt = opts.prompt.clone();
    // 会话作用域锚点（`fix-resume-list-cwd-scope` D3）：pi 实际运行目录——
    // Takeover/Host 两条构造路径共用同一注入点（组件构造后、首帧前），
    // 规范化由 App 侧统一完成；`None` 时仍为进程 cwd（行为不变）。
    let session_cwd = opts.cwd.clone();

    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        // 启动默认 System + 按当前外观应用（spec: 启动默认跟随系统外观；
        // A3 内存态不落盘），随后覆写滚动条 token（task1.4；Theme 已创建）。
        crate::gpui_agent::theme::init_theme(cx);
        apply_pi_scrollbar_tokens(cx);
        // 关窗即退（宿主仓实测：macOS 默认 Explicit 会进程残留）。
        cx.set_quit_mode(QuitMode::LastWindowClosed);

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(
                size(px(1000.), px(640.)),
                cx,
            )),
            titlebar: Some(TitlebarOptions {
                title: Some("pi-shell".into()),
                ..Default::default()
            }),
            ..Default::default()
        };

        gpui_kit::open_window(options, cx, |window, cx| {
            // system 随 OS 外观热切换（task2.2）：订阅保活于 Global 至退出；
            // 固定 Light/Dark 在回调内自判不动作（幂等）。
            let sub =
                window.observe_window_appearance(crate::gpui_agent::theme::on_appearance_changed);
            cx.set_global(crate::gpui_agent::theme::AppearanceSubscription(sub));
            let terminal = cx.new(|cx| mount.build(window, cx));
            terminal.update(cx, |term, cx| {
                // 会话作用域锚点：`--cwd` 与 spawn 传给 pi 的 cwd 同值，
                // 确保 /resume 与宿主 list_session 指向 pi 所在项目。
                term.set_session_cwd(session_cwd.clone());
                // 注册桥会话句柄：探活/切会话时 App 同步路径，桥据此写等待文件。
                term.register_session_handle(session_handle.clone());
                // 6.2 启动注入：写入并提交初始输入，无需人工输入即可复现场景。
                if let Some(p) = prompt.clone() {
                    term.submit_prompt(&p, window, cx);
                }
                let _ = cx;
            });
            // 开窗即聚焦输入窗（后续焦点由 gpui 焦点环/点击维护）。
            terminal.read(cx).input_focus().focus(window, cx);
            // 消息框泵：std 通道 → tokio → 前台任务逐条显示（与组件回报泵同法）。
            spawn_message_box_pump(req_rx, terminal.downgrade(), cx);
            terminal
        })
        .expect("打开窗口失败");
    });

    // 宿主形态：事件循环退出后由**宿主**回收会话（组件全程未持有所有权；
    // 接管形态此处已 None——会话已移交组件，由组件的退出钩子回收）。
    drop(held);
}

/// 消息框泵：把桥线程的弹框请求搬到 GPUI 前台执行。
///
/// 功能: 独立线程把 `std::sync::mpsc` 接收端转成 tokio 无界通道，再在 GPUI
///       前台任务里逐条取用并更新终端组件（GPUI 单线程，桥线程不能直接触达）；
///       实体释放后任务自行退出。
/// 输入: rx — 请求接收端（`Mutex` 包裹以移动进闭包）；weak — 终端实体弱引用；
///       cx — 窗口上下文
/// 输出: 无返回值；副作用为沿生命周期存活的前台任务
fn spawn_message_box_pump(
    rx: std::sync::Mutex<std::sync::mpsc::Receiver<MsgBoxRequest>>,
    weak: gpui_kit::WeakEntity<GPUIAgentTerminal>,
    cx: &mut gpui_kit::App,
) {
    let (tx, mut async_rx) = tokio::sync::mpsc::unbounded_channel::<MsgBoxRequest>();
    crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Session, move || {
        // 锁只在这一条线程里取：桥线程只持有发送端。
        let rx = match rx.lock() {
            Ok(guard) => guard,
            Err(_) => return,
        };
        while let Ok(req) = rx.recv() {
            if tx.send(req).is_err() {
                break; // 消费方（窗口）已结束
            }
        }
    });
    cx.spawn(async move |cx: &mut gpui_kit::AsyncApp| {
        while let Some(req) = async_rx.recv().await {
            let shown = weak
                .update(cx, |term, cx| term.show_message_box(req, cx))
                .is_ok();
            if !shown {
                // 组件已释放：让阻塞中的 executor 得到结果而不是永久等待。
                // （done 已被 move 进 update 闭包，只能依赖其内部发送；
                //  update 失败时 done 已随闭包丢弃 → executor 收到断开错误。）
                break;
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    // 显式导入（不 glob）：glob 会把 `gpui::*` 的 `test` 属性宏引进作用域，
    // gpui 测试宏展开发出的裸 `#[test]` 会解析到它 → 无限递归（kit lib.rs 注释）。
    use super::apply_pi_scrollbar_tokens;
    use gpui_kit::component::theme::{Theme, ThemeMode};

    /// pi 滚动条 token 覆写（task1.4）：两 mode 解析 track/thumb = pi 预计算，
    /// hover = thumb（pi 无 hover token），切回 mode 补丁仍在。
    ///
    /// 功能: pin 后打补丁 → 断言浅色解析值；切 Dark 再断言；切回 Light 复验；
    /// 输入: 测试上下文（`gpui_kit::init` 已执行）；
    /// 输出: 断言通过（track/thumb/hover 均为 pi 同源 RGB）。
    #[gpui_kit::test]
    fn pi_scrollbar_tokens_apply_per_mode(cx: &mut gpui_kit::TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(crate::gpui_agent::theme::init_theme);
        cx.update(apply_pi_scrollbar_tokens);
        let rgb = |h: gpui_kit::Hsla| {
            let c: gpui_kit::Rgba = h.into();
            (
                (c.r * 255.0).round() as u8,
                (c.g * 255.0).round() as u8,
                (c.b * 255.0).round() as u8,
            )
        };
        cx.update(|cx| {
            let t = Theme::global(cx);
            assert_eq!(rgb(t.scrollbar), (0xe1, 0xe3, 0xe4), "浅 track");
            assert_eq!(rgb(t.scrollbar_thumb), (0x96, 0xa0, 0xa4), "浅 thumb");
            assert_eq!(
                rgb(t.scrollbar_thumb_hover),
                (0x96, 0xa0, 0xa4),
                "浅 hover = thumb（pi 无 hover token）"
            );
            Theme::change(ThemeMode::Dark, None, cx);
            let t = Theme::global(cx);
            assert_eq!(rgb(t.scrollbar), (0x48, 0x4e, 0x52), "深 track");
            assert_eq!(rgb(t.scrollbar_thumb), (0x97, 0xa0, 0xa5), "深 thumb");
            Theme::change(ThemeMode::Light, None, cx);
            let t = Theme::global(cx);
            assert_eq!(rgb(t.scrollbar), (0xe1, 0xe3, 0xe4), "切回浅 track 补丁仍在");
        });
    }
}
