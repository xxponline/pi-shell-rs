//! 嵌入入口：宿主（GUI）在自己进程内运行 pi-shell-rs TUI（design D1）。
//!
//! 与 standalone `run()` 的差异：
//! - 不触碰真实终端（无 raw-mode/alt-screen；标题/剪贴板走注入 sink）
//! - pi 子进程经 [`RpcClient::spawn_in`] 带工作目录启动（spec: Sidebar
//!   session creation 的 cwd 要求）
//! - 键盘事件由宿主经 [`EmbeddedApp::inject_key`] 注入（无 crossterm poll 线程）
//! - 绘制输出为 ANSI 字节（[`VirtualBackend`] → [`EmbeddedApp::take_ansi`]），
//!   宿主喂自己的 vt100 解析器
//! - 探活/启动失败返回 `Err`，绝不 `process::exit`（不能杀掉宿主进程）

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crossterm::event::KeyEvent;
use ratatui::layout::Size;

use crate::app::event::{EventSink, spawn_event_sources, UiEvent};
use crate::app::host_api::HostApi;
use crate::app::terminal::TerminalGuard;
use crate::app::virtual_terminal::{AnsiBuffer, VirtualBackend};
use crate::app::App;
use pi_shell_rs::rpc::bridge::{BridgeConfig, LaunchBridge, prepare_launch};
use pi_shell_rs::rpc::{ResponsePolicy, RpcClient};

/// 嵌入会话配置。
#[derive(Default)]
pub struct EmbedConfig {
    /// pi 二进制；`None` = `resolve_binary()`（`PI_BIN` 覆盖或 `pi`）。
    pub pi_bin: Option<String>,
    /// 透传给 pi 的额外参数（如 `-e <extension>`）。
    pub pi_args: Vec<String>,
    /// 会话工作目录（workspace 绝对路径）。
    pub cwd: Option<PathBuf>,
    /// 初始终端尺寸；`(0, 0)` = 80x24。
    pub cols: u16,
    pub rows: u16,
    /// 窗口标题回调（`setTitle` 扩展方法）。
    pub set_title: Option<Box<dyn Fn(String) + Send>>,
    /// 剪贴板回调（`/copy` 等，替代 OSC52）。
    pub copy_text: Option<Box<dyn Fn(String) + Send>>,
    /// 启动注入配色（宿主配色注入 design D5）；`None` = 默认深底现值，
    /// 输出与未注入逐字节一致。语法主题名无效时渲染回退默认（不 panic，
    /// 宿主可经 [`TuiTheme::is_syntax_theme_valid`] 预检）。
    pub theme: Option<crate::app::theme::TuiTheme>,
    /// 工具注入（tool-bridge）：清单 + 执行器，与 `set_title`/`theme` 同为
    /// 「上游给内容、pi-shell-rs 送达」模式。`None` = 不注入：不起桥、
    /// 不加 `-e`、不加 env，行为与本能力引入前逐字节一致。
    pub tools: Option<crate::rpc::ToolInjection>,
    /// 一次性放行本项目资源（change `trust-visibility-and-approve` D7）。
    ///
    /// `true` → pi 命令行追加 `--approve`；`false`（默认）→ **不追加任何**信任相关
    /// 参数（保住既有 argv）。语义注意：pi 的 `--approve` 比「信任当前项目」更宽
    /// ——压过 `trust.json` 已存的 `false`、对本次进程所有 cwd 生效，且**不写盘**。
    pub approve: bool,
    /// 附件数量上限覆盖（add-image-attachments-and-preview D10）：
    /// `None` = 默认 4；`Some(n)` 统一夹取到 1..=16。不写入 `settings.json`。
    pub attachments_max: Option<usize>,
    /// 整帧取格观测句柄（`render-oracle` D7）：`Some` 时绘制链路挂
    /// [`crate::app::render_oracle::FrameCapture`]，观测方随时可取
    /// 「当前完整屏幕」（逐格字符与样式）。`None` = 不叠帧（纯透传）。
    /// 本仓验证设施，**不是**消费方能力；观测口方法集合仍为冻结面。
    pub frame: Option<crate::app::render_oracle::FrameOracle>,
}

/// 嵌入会话句柄：宿主持有它来注入输入、取帧、关闭会话。
pub struct EmbeddedApp {
    keys: Sender<UiEvent>,
    ansi: AnsiBuffer,
    size: Arc<Mutex<Size>>,
    running: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
    /// 当前会话文件的共享句柄（与工具桥或 App 同一份；`is_wait` 据此定位
    /// 伴生等待文件——`add-session-wait` design D2/D6）。
    session_handle: std::sync::Arc<std::sync::RwLock<Option<PathBuf>>>,
    /// 宿主会话操作句柄（`add-host-session-api` D1）：三原料与事件循环线程
    /// 共享同一份真相，与 GPUI DebugView 调的是同一份实现。
    host: HostApi,
}

impl EmbeddedApp {
    /// 启动嵌入会话：spawn `pi --mode rpc`（带 cwd）→ 探活 → 启动 app 线程。
    ///
    /// 失败返回 `Err` 并已终止刚拉起的 pi 子进程（不会退出宿主进程）。
    pub fn spawn(config: EmbedConfig) -> Result<Self, String> {
        let _guard = TerminalGuard::enter_embedded().map_err(|e| e.to_string())?;

        let binary = config
            .pi_bin
            .clone()
            .unwrap_or_else(pi_shell_rs::rpc::resolve_binary);

        // 工具桥（tool-bridge）：有注入才起桥、才加 `-e`/env；None 时
        // env 与参数均为空，spawn 行为与本能力引入前一致。
        let bridge: Option<LaunchBridge> = match config.tools.clone() {
            Some(injection) => Some(
                prepare_launch(injection, BridgeConfig::default())
                    .map_err(|e| format!("工具桥启动失败: {e}"))?,
            ),
            None => None,
        };
        let mut extra_args = config.pi_args.clone();
        let env: Vec<(String, String)> = match &bridge {
            Some(b) => {
                extra_args.extend(b.args.iter().cloned());
                b.env.clone()
            }
            None => Vec::new(),
        };
        // 信任报告扩展无条件注入（change `trust-visibility-and-approve` D8）：
        // 不依赖 `config.tools`、不依赖桥；写文件失败则降级为「未知态」。
        match pi_shell_rs::rpc::trust::launch_args() {
            Ok(args) => extra_args.extend(args),
            Err(e) => eprintln!("信任报告扩展注入失败（本次不显示未信任提示）: {e}"),
        }
        // 一次性放行（D7）：只在开启时追加 `--approve`，默认路径一个信任相关参数都不加。
        if config.approve {
            extra_args.push("--approve".to_string());
        }

        let mut client =
            RpcClient::spawn_with(&binary, &extra_args, config.cwd.as_deref(), &env)
                .map_err(|e| format!("无法启动 pi ({binary}): {e}"))?;

        let mut app = App::new();
        // 会话作用域锚点（`fix-resume-list-cwd-scope` D3）：pi 的实际运行目录，
        // 与 spawn 传给 pi 的 cwd 同值——不同步时 `/resume` 与宿主
        // `list_session` 会派生到启动目录的项目子目录。不改进程 cwd。
        app.set_session_cwd(config.cwd.clone());
        app.set_terminal_sinks(crate::app::terminal::TerminalSinks {
            set_title: config.set_title,
            copy_text: config.copy_text,
        });
        // 启动配色注入（design D5）：None = 默认；首帧起即用注入值。
        if let Some(theme) = config.theme {
            app.set_theme(theme);
        }
        // 附件上限启动覆盖（D10）：None = 代码内默认 4（1..=16 夹取）。
        if let Some(max) = config.attachments_max {
            app.set_attachments_max(max);
        }
        // 会话句柄：有桥则复用桥的（桥据此写伴生等待文件），无桥则自建
        //（仅查询用）；App 在探活与切会话时同步路径，宿主与桥读同一份真相。
        let session_handle = match &bridge {
            Some(b) => b.server.session_handle(),
            None => std::sync::Arc::new(std::sync::RwLock::new(None)),
        };
        app.set_session_handle(session_handle.clone());

        // 探活（spec: 启动即建立会话状态；失败则杀掉子进程返回 Err）
        match client.send_command(
            serde_json::json!({"type": "get_state"}),
            Duration::from_secs(15),
            ResponsePolicy::RequireSuccess,
        ) {
            Ok(data) => {
                app.state.apply_get_state(&data);
                app.note_session_file(&data);
                // 启动补齐中断的交付（write-ahead 幂等恢复，design D4）。
                if let Err(e) = app.recover_pending_delivery(&client.command_sender()) {
                    eprintln!("反馈补发失败: {e}");
                }
            }
            Err(e) => {
                client.shutdown();
                return Err(format!("pi 探活失败 (get_state): {e}"));
            }
        }

        // 事件源：不 spawn crossterm poll 线程，键经 keys 注入。
        let sources = spawn_event_sources(&mut client, true);
        {
            let settings_path = app.settings_path();
            App::fetch_commands_quiet(&client.command_sender(), &sources.report, settings_path);
        }

        // 共享尺寸槽 + 虚拟终端。
        let cols = if config.cols == 0 { 80 } else { config.cols };
        let rows = if config.rows == 0 { 24 } else { config.rows };
        let size = Arc::new(Mutex::new(Size::new(cols, rows)));
        let backend = VirtualBackend::with_shared_size(size.clone());
        let ansi = backend.buffer();
        // 整帧观测（render-oracle）：注入句柄才叠格，否则纯透传。
        let capture =
            crate::app::render_oracle::FrameCapture::new(backend, config.frame.clone());
        let mut terminal = ratatui::Terminal::new(capture).map_err(|e| e.to_string())?;

        let running = Arc::new(AtomicBool::new(true));
        let running_in_thread = running.clone();

        let commander = client.command_sender();
        // 宿主会话操作句柄：commander 克隆 + **稳定路径槽**（design D2，与
        // GPUI 组件同款取法——控制面读点身份恒定，不随桥句柄换新而变）+
        // 回流注入点。
        let host = HostApi::new(
            commander.clone(),
            app.path_slot(),
            EventSink::Channel(sources.keys.clone()),
        )
        .with_session_cwd(config.cwd.clone())
        .with_trust_slot(app.trust_slot());
        let events = sources.events;
        let report = sources.report;
        let thread = crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Session, move || {
            // 桥服务端随会话存活（drop 即停监听），会话结束后不再接纳连接。
            let _bridge = bridge;
            let _ = app.event_loop(&mut terminal, &events, &commander, &report);
            // 会话结束（宿主关闭或 pi 自行退出）：确保子进程被杀并回收。
            client.shutdown();
            running_in_thread.store(false, Ordering::SeqCst);
        });

        Ok(Self {
            keys: sources.keys,
            ansi,
            size,
            running,
            thread: Mutex::new(Some(thread)),
            session_handle,
            host,
        })
    }

    /// 注入一个按键（宿主把 GPUI 键事件合成为 crossterm `KeyEvent`）。
    pub fn inject_key(&self, key: KeyEvent) {
        let _ = self.keys.send(UiEvent::Key(key));
    }

    /// 注入滚轮行数（宿主换算：负=上滚看更早、正=下滚看更新；
    /// Alt 倍率与像素累积都在宿主侧完成 — terminal-pointer-and-scroll-input D1/D3）。
    pub fn inject_wheel(&self, lines: i16) {
        let _ = self.keys.send(UiEvent::Wheel(lines));
    }

    /// 注入左键点击（0-based 会话帧单元坐标；命中表在 pi-shell 内部）。
    pub fn inject_click(&self, x: u16, y: u16) {
        let _ = self.keys.send(UiEvent::Click { x, y });
    }

    /// 注入已提交的文本（IME commit）：逐字符转为字符键事件。
    pub fn inject_text(&self, text: &str) {
        for c in text.chars() {
            let _ = self.keys.send(UiEvent::Key(KeyEvent::new(
                crossterm::event::KeyCode::Char(c),
                crossterm::event::KeyModifiers::NONE,
            )));
        }
    }

    /// 运行时切换配色（宿主配色注入 design D5）：经 keys 通道送
    /// `UiEvent::Theme`，event loop 应用新值、清渲染双缓存并重绘——
    /// 下一帧全部注入面（工具卡面板/滚动条/语法高亮）按新值重发。
    ///
    /// 输入: theme — 完整配色值（语法主题名无效时渲染回退默认、不 panic）
    /// 输出: 无返回值；副作用为事件入队（异步应用，下一帧生效）
    pub fn set_theme(&self, theme: crate::app::theme::TuiTheme) {
        let _ = self.keys.send(UiEvent::Theme(theme));
    }

    /// 运行时设置附件数量上限（嵌入方覆盖入口，D10）。
    ///
    /// 输入: n — 期望上限（统一夹取到 1..=16；下调不裁剪已有附件）；
    /// 输出: 无返回值；副作用为事件入队（异步应用，下一帧生效）
    pub fn set_attachments_max(&self, n: usize) {
        let _ = self.keys.send(UiEvent::AttachmentsMax(n));
    }

    /// 宿主 pane 尺寸变化：写入共享槽并请求重绘（autoresize 生效）。
    pub fn resize(&self, cols: u16, rows: u16) {
        *self.size.lock().unwrap() = Size::new(cols, rows);
        let _ = self.keys.send(UiEvent::Resize);
    }

    /// 取走自上次取走以来的 ANSI 帧字节（宿主喂 vt100 解析器）。
    pub fn take_ansi(&self) -> Vec<u8> {
        self.ansi.take()
    }

    /// 会话线程是否仍在运行（false = pi 已退出或已关闭；spec: `exited` 徽章）。
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// 查询当前会话的等待状态（业务轮询面；读伴生文件，不改变任何状态）。
    ///
    /// 输入: 无（读共享会话句柄 + 伴生等待文件）
    /// 输出: `Some(`[`WaitState`]`)` = 处于等待（含等待标识与载荷）；
    ///       未等待 / 无会话 / 文件缺失损坏 → `None`
    pub fn is_wait(&self) -> Option<crate::wait::WaitState> {
        let path = {
            let guard = self
                .session_handle
                .read()
                .unwrap_or_else(|e| e.into_inner());
            guard.clone()
        }?;
        crate::wait::read_wait(&path)
    }

    /// 交付反馈（业务侧唯一入口）：经事件循环在 App 上执行校验 → 注入 → 清账。
    ///
    /// 输入: wait_id — 期望交付的等待标识（与当前不符即拒绝）；body — 反馈正文
    /// 输出: `Ok(`[`DeliverOutcome`]`)`；校验失败/注入失败返回 `Err` 且等待不变；
    ///       阻塞至主线程处理完（或事件循环已退出）
    pub fn deliver(
        &self,
        wait_id: &str,
        body: &str,
    ) -> Result<crate::wait::DeliverOutcome, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.keys
            .send(UiEvent::Deliver {
                wait_id: wait_id.to_string(),
                body: body.to_string(),
                reply: tx,
            })
            .map_err(|_| "事件循环已退出，无法交付".to_string())?;
        rx.recv()
            .unwrap_or_else(|_| Err("事件循环已退出，无法交付".to_string()))
    }

    /// 取当前会话标识。
    ///
    /// 功能: 经共享会话句柄由文件名派生（与 pi `header.id` 同源）；
    /// 输入: 无
    /// 输出: `Some(标识)` = 已有会话；`None` = 尚无或文件名不合规。
    ///       纯读，不产生任何命令往返
    pub fn session_id(&self) -> Option<String> {
        self.host.session_id()
    }

    /// 查询当前 Agent 的项目信任状态。
    ///
    /// 功能: 透出控制面的三态查询（与界面状态格同源）；
    /// 输入: 无
    /// 输出: `Some(true)` 已信任 / `Some(false)` 未信任 / `None` 未知（pi 未回报、
    ///       扩展缺席或切会话空窗）。纯读，不产生任何命令往返
    pub fn trust_state(&self) -> Option<bool> {
        self.host.trust_state()
    }

    /// 列出当前可切换的会话。
    ///
    /// 功能: 复用人机会话选择器的同一数据源（cwd 作用域）；
    /// 输入: 无
    /// 输出: 会话列表（mtime 倒序，每项含 `id`）；目录缺失或不可读时为空
    pub fn list_session(&self) -> Vec<crate::app::host_api::SessionItem> {
        self.host.list_session()
    }

    /// 切换到指定会话（严格完成语义）。
    ///
    /// 功能: 校验标识 → 三连 RPC → 有界等待本地会话句柄同步；
    /// 输入: session_id — 目标会话标识（须在 cwd 作用域内可列出）
    /// 输出: `(true, "")` = 已切换且本地已同步（随后 `session_id()` 立即
    ///       为新值）；`(false, reason)` = 标识查无 / 即当前会话 / 任一步
    ///       失败 / 同步超时。校验不通过时不发出任何命令
    pub fn switch_session(&self, session_id: &str) -> (bool, String) {
        self.host.switch_session(session_id)
    }

    /// 新建会话（严格完成语义）。
    ///
    /// 功能: 三连 RPC → 有界等待本地会话句柄从旧值变为新值；
    /// 输入: 无
    /// 输出: `(true, "")` = 已新建且本地已同步；`(false, reason)` = 任一步
    ///       失败或同步超时
    pub fn new_session(&self) -> (bool, String) {
        self.host.new_session()
    }

    /// 业务接管输入（锁）：Agent 只与业务层交互。
    ///
    /// 功能: 单向入队翻转输入闸门标志，白名单与等待期间逐字一致；
    /// 输入: 无
    /// 输出: 无返回值；不等待处理结果
    pub fn lock_input(&self) {
        self.host.set_input_locked(true);
    }

    /// 解除业务接管：恢复人机交互。
    ///
    /// 功能: 单向入队清除输入闸门标志；
    /// 输入: 无
    /// 输出: 无返回值；无自动解除条件，只能由宿主显式调用
    pub fn unlock_input(&self) {
        self.host.set_input_locked(false);
    }

    /// 关闭会话：请求退出事件循环并等待线程结束（线程侧杀 pi 子进程）。
    /// 幂等。
    pub fn shutdown(&self) {
        let _ = self.keys.send(UiEvent::Shutdown);
        if let Ok(mut guard) = self.thread.lock()
            && let Some(handle) = guard.take()
        {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Instant;

    /// 造一个假 pi：记录自身 cwd 到 `<dir>/pwd.txt`，并对每个请求回 success。
    ///
    /// 功能: 复制 fake-pi 进 dir 并旁挂 behavior.json（拷贝式 spawn，D2——
    ///       `EmbedConfig.pi_bin` 只有程序路径、没有参数通道）；
    /// 输入: dir — 行为目录（pwd.txt 同落此处）；
    /// 输出: 可执行路径（直接当 `pi_bin` 用）
    fn write_stub(dir: &std::path::Path) -> PathBuf {
        let pwd_file = dir.join("pwd.txt");
        crate::test_util::copy_fake(
            dir,
            &format!("fake-pi{}", std::env::consts::EXE_SUFFIX),
            serde_json::json!({"mode": "echo", "pwd": pwd_file}),
        )
    }

    /// 造一个假 pi：把 argv 与桥环境变量记到文件，并对每个请求回 success。
    ///
    /// 功能: 复制 fake-pi 进 dir 并旁挂 dump 行为；
    /// 输入: dir — 行为目录（argv.txt 同落此处）；
    /// 输出: 可执行路径
    fn write_arg_dump_stub(dir: &std::path::Path) -> PathBuf {
        let dump = dir.join("argv.txt");
        crate::test_util::copy_fake(
            dir,
            &format!("fake-pi{}", std::env::consts::EXE_SUFFIX),
            serde_json::json!({"mode": "echo", "dump": dump}),
        )
    }

    /// `EmbedConfig.cwd` 注入后：App 锚点与宿主 `list_session` 同指该项目。
    ///
    /// 功能: 复现 `EmbeddedApp::spawn` 的两处注入（`app.set_session_cwd`
    ///       与 `HostApi::with_session_cwd`），断言锚点已规范化、宿主列表与
    ///       选择器（`list_sessions_json_at`）集合完全一致且含该项目会话——
    ///       `EmbedConfig.cwd` 与宿主进程 cwd 不同也不会回退到后者；
    /// 输入: 无（自建临时锚点与夹具会话）
    /// 输出: 无返回值；断言失败即注入链漏接或两侧锚点不一致
    #[test]
    fn embed_config_cwd_anchors_host_and_selector() {
        let (anchor, project_dir, file) =
            crate::app::sessions::anchor_fixture::plant("embed-anchor");
        let config = EmbedConfig {
            cwd: Some(anchor.clone()),
            ..Default::default()
        };

        // ① App 侧：spawn 在 App::new() 后调用同一 setter
        let mut app = App::new();
        app.set_session_cwd(config.cwd.clone());
        assert_eq!(
            app.session_cwd(),
            Some(anchor.as_path()),
            "App 锚点应为规范化后的 EmbedConfig.cwd"
        );

        // ② 宿主侧：spawn 构造 HostApi 后调用同一 builder
        let host = HostApi::new(
            crate::rpc::CommandSender::disconnected(),
            app.path_slot(),
            EventSink::Detached,
        )
        .with_session_cwd(config.cwd.clone());
        let items = host.list_session();
        assert!(
            items.iter().any(|i| i.path == file),
            "宿主列表应含注入项目的会话: {:?}",
            items.iter().map(|i| &i.path).collect::<Vec<_>>()
        );
        for it in &items {
            assert!(
                it.path.starts_with(&project_dir),
                "列表项应落在注入项目目录 {:?}: {:?}",
                project_dir,
                it.path
            );
        }
        // ③ 与选择器同源
        let selector: Vec<PathBuf> =
            crate::app::sessions::parse_sessions_json(
                &crate::app::sessions::list_sessions_json_at(&anchor),
            )
            .into_iter()
            .map(|i| i.path)
            .collect();
        assert_eq!(
            items.iter().map(|i| i.path.clone()).collect::<Vec<_>>(),
            selector,
            "宿主 list_session 与 /resume 选择器必须同源"
        );

        crate::app::sessions::anchor_fixture::cleanup(&anchor, &project_dir, &file);
    }

    /// 造一个最小假 pi 并连出宿主会话句柄（测试里字面构造 `EmbeddedApp` 用）。
    ///
    /// 功能: 起只回 success 的假 pi，把它的命令句柄与给定通道/句柄组好
    ///       [`HostApi`]；
    /// 输入: tx — 事件回流通道；handle — 会话路径共享句柄
    /// 输出: (HostApi, RpcClient, 临时目录)——调用方负责 shutdown 与清理目录
    fn dummy_host(
        tx: Sender<UiEvent>,
        handle: Arc<std::sync::RwLock<Option<PathBuf>>>,
    ) -> (HostApi, crate::rpc::RpcClient, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "hostapi-dummy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let stub = write_stub(&dir);
        let client = crate::rpc::RpcClient::spawn(stub.to_str().unwrap(), &[]).expect("起假 pi");
        // 会话锚点与手工构造的 `EmbeddedApp` 一致（默认根下派生临时目录项目，
        // 该目录无会话 —— 与旧行为同为空列表）。
        let host = HostApi::new(client.command_sender(), handle, EventSink::Channel(tx))
            .with_session_cwd(Some(dir.clone()));
        (host, client, dir)
    }

    /// 等待文件出现并返回内容（超时 panic）。
    fn wait_file(path: &std::path::Path) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(text) = fs::read_to_string(path)
                && text.lines().count() >= 2
            {
                return text;
            }
            assert!(Instant::now() < deadline, "{path:?} 未写出");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// 嵌入句柄的信任三态查询：启动后尚无报告时为未知，不猬也不报错
    /// （change `trust-visibility-and-approve` task 3.3）。
    #[test]
    fn embedded_trust_state_is_unknown_before_report() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("trust-embed-{}-{unique}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let stub = write_arg_dump_stub(&dir);

        let app = EmbeddedApp::spawn(EmbedConfig {
            pi_bin: Some(stub.to_str().unwrap().to_string()),
            cwd: Some(dir.clone()),
            cols: 40,
            rows: 10,
            ..Default::default()
        })
        .expect("embed spawn");
        assert_eq!(
            app.trust_state(),
            None,
            "假 pi 不会回报信任状态，查询必须是未知而非猜测"
        );
        app.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    /// `EmbedConfig.approve`：默认不追任何信任参数，开启后 argv 含 `--approve`
    /// （change `trust-visibility-and-approve` task 4.1）。
    #[test]
    fn approve_flag_only_added_when_requested() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("approve-embed-{}-{unique}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let stub = write_arg_dump_stub(&dir);

        // approve = false（Default）：argv 中无 --approve / --no-approve。
        let off = EmbeddedApp::spawn(EmbedConfig {
            pi_bin: Some(stub.to_str().unwrap().to_string()),
            cwd: Some(dir.clone()),
            cols: 40,
            rows: 10,
            ..Default::default()
        })
        .expect("embed spawn");
        let dump = wait_file(&dir.join("argv.txt"));
        assert!(!dump.contains("--approve"), "默认不得放行: {dump:?}");
        assert!(!dump.contains("--no-approve"), "也不得显式关: {dump:?}");
        off.shutdown();

        // approve = true：argv 尾部含 --approve（其余参数不变）。
        let _ = fs::remove_file(dir.join("argv.txt"));
        let on = EmbeddedApp::spawn(EmbedConfig {
            pi_bin: Some(stub.to_str().unwrap().to_string()),
            cwd: Some(dir.clone()),
            cols: 40,
            rows: 10,
            approve: true,
            ..Default::default()
        })
        .expect("embed spawn with approve");
        let dump = wait_file(&dir.join("argv.txt"));
        let lines: Vec<&str> = dump.lines().collect();
        assert_eq!(&lines[..2], ["--mode", "rpc"], "基础参数不变: {dump:?}");
        assert!(
            lines[..lines.len() - 1].contains(&"--approve"),
            "开启后必须带 --approve: {dump:?}"
        );
        assert!(
            !dump.contains("--no-approve"),
            "不另加反向参数: {dump:?}"
        );
        on.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    /// 工具注入接线：`EmbedConfig.tools` 有值 → 子进程得到桥的 `-e <文件>` 与
    /// 桥 env；无值 → argv 仍只剩信任报告扩展的 `-e`（无条件注入），桥 env 为空。
    #[test]
    fn tool_injection_reaches_child_argv_and_env() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("bridge-embed-{}-{unique}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let stub = write_arg_dump_stub(&dir);

        // 1) 不注入：argv 无 -e，env 两变量为空。
        let plain = EmbeddedApp::spawn(EmbedConfig {
            pi_bin: Some(stub.to_str().unwrap().to_string()),
            cwd: Some(dir.clone()),
            cols: 40,
            rows: 10,
            ..Default::default()
        })
        .expect("embed spawn");
        let dump = wait_file(&dir.join("argv.txt"));
        let plain_lines: Vec<&str> = dump.lines().collect();
        // 无工具注入时 argv 只有 `--mode rpc -e <信任报告扩展>`（无条件注入）。
        assert_eq!(
            &plain_lines[..3],
            ["--mode", "rpc", "-e"],
            "不注入工具时命令行只有基础参数与信任扩展: {dump:?}"
        );
        assert!(
            std::path::Path::new(plain_lines[3]).is_file(),
            "信任扩展文件必须已写出: {dump:?}"
        );
        let plain_src = fs::read_to_string(plain_lines[3]).unwrap();
        assert!(
            plain_src.contains("isProjectTrusted"),
            "无工具注入时加载的必须是信任报告扩展: {dump:?}"
        );
        assert!(
            !plain_src.contains("PI_SHELL_TOOL_BRIDGE_ADDR"),
            "默认不得加载桥扩展: {dump:?}"
        );
        assert_eq!(
            plain_lines[plain_lines.len() - 1],
            "|",
            "桥 env 必须为空（ADDR|TOKEN 均为空）: {dump:?}"
        );
        assert!(
            !dump.contains("--approve") && !dump.contains("--no-approve"),
            "默认不追任何信任相关参数: {dump:?}"
        );
        plain.shutdown();

        // 2) 注入：argv 含 `-e <存在的文件>`，env 给出回环地址与 token。
        let _ = fs::remove_file(dir.join("argv.txt"));
        let injection = crate::rpc::ToolInjection {
            tools: vec![crate::rpc::ToolSpec {
                name: "show_dialog".to_string(),
                label: None,
                description: "上游工具".to_string(),
                parameters: serde_json::json!({"type": "object", "properties": {}}),
                prompt_snippet: None,
                prompt_guidelines: None,
            }],
            executor: std::sync::Arc::new(|_, _| crate::rpc::ToolExecResult::ok("x")),
        };
        let with_tools = EmbeddedApp::spawn(EmbedConfig {
            pi_bin: Some(stub.to_str().unwrap().to_string()),
            cwd: Some(dir.clone()),
            cols: 40,
            rows: 10,
            tools: Some(injection),
            ..Default::default()
        })
        .expect("embed spawn with tools");
        let dump = wait_file(&dir.join("argv.txt"));
        let lines: Vec<&str> = dump.lines().collect();
        // argv 形如 `--mode rpc -e <tmp>.ts`（前三段与既有行为一致）。
        assert_eq!(&lines[..3], ["--mode", "rpc", "-e"], "argv: {dump:?}");
        assert!(
            std::path::Path::new(lines[3]).is_file(),
            "-e 指向的扩展文件必须已写出: {dump:?}"
        );
        assert!(lines[3].ends_with(".ts"), "扩展必须是 TS: {dump:?}");
        // 第二个 `-e` 是信任报告扩展，两个 `-e` 并存（pi 支持多个 `-e`）。
        assert_eq!(lines[4], "-e", "argv: {dump:?}");
        assert!(
            std::path::Path::new(lines[5]).is_file(),
            "信任扩展文件必须已写出: {dump:?}"
        );
        let trust_src = fs::read_to_string(lines[5]).unwrap();
        assert!(
            trust_src.contains("isProjectTrusted"),
            "第二个 -e 必须指向信任报告扩展: {dump:?}"
        );
        let (addr, token) = lines[6].split_once('|').expect("addr|token 行");
        assert!(addr.starts_with("127.0.0.1:"), "只监听回环: {addr}");
        assert!(!token.is_empty(), "token 必须非空");
        assert!(
            !dump.contains("show_dialog"),
            "清单不得经 env/argv 传递: {dump:?}"
        );
        with_tools.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    /// 写一个假 pi（bun 脚本）：连上工具桥取清单写入文件，同时应答 RPC。
    fn write_bun_stub(dir: &std::path::Path, bun: &std::path::Path) -> PathBuf {
        let manifest = dir.join("manifest.json");
        let script = r#"
import net from "node:net";
const addr = process.env.PI_SHELL_TOOL_BRIDGE_ADDR;
const token = process.env.PI_SHELL_TOOL_BRIDGE_TOKEN;
const sock = net.createConnection({ host: addr.split(":")[0], port: Number(addr.split(":")[1]) });
sock.setEncoding("utf8");
let buf = "";
sock.on("connect", () => sock.write(JSON.stringify({ method: "hello", token }) + "
"));
sock.on("data", (chunk) => {
  buf += chunk;
  let i;
  while ((i = buf.indexOf("
")) >= 0) {
    const line = buf.slice(0, i).trim();
    buf = buf.slice(i + 1);
    if (!line) continue;
    const frame = JSON.parse(line);
    if (frame.hello === true) {
      sock.write(JSON.stringify({ method: "manifest", id: "m" }) + "
");
    } else if (frame.id === "m") {
      const names = (frame.manifest ?? []).map((t) => t.name);
      require("node:fs").writeFileSync(process.argv[2], JSON.stringify(names));
    }
  }
});
let stdin = "";
process.stdin.setEncoding("utf8");
process.stdin.on("data", (chunk) => {
  stdin += chunk;
  let i;
  while ((i = stdin.indexOf("
")) >= 0) {
    const line = stdin.slice(0, i).trim();
    stdin = stdin.slice(i + 1);
    if (!line) continue;
    let id = null;
    try { id = JSON.parse(line).id ?? null; } catch { continue; }
    process.stdout.write(JSON.stringify({ type: "response", id, success: true, data: {} }) + "
");
  }
});
"#;
        let ts = dir.join("fake-pi.ts");
        fs::write(&ts, script).unwrap();
        // fake-pi 的 `exec` 模式替掉原来的 sh 包装层：pi 会传 `--mode rpc`，
        // bun 脚本自己解析不到那两个参数，故固定交给子进程、不透传。
        crate::test_util::copy_fake(
            dir,
            &format!("fake-pi{}", std::env::consts::EXE_SUFFIX),
            serde_json::json!({
                "mode": "exec",
                "program": bun,
                "exec_args": [ts, manifest],
            }),
        )
    }

    /// 上游注入的清单原样到达桥（standalone 内置工具不参与 embed 模式）。
    #[test]
    fn upstream_tools_replace_builtin_manifest() {
        let Some(bun) = which("bun") else {
            eprintln!("bun 不在 PATH 上, 跳过");
            return;
        };
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("bridge-embed2-{}-{unique}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let stub = write_bun_stub(&dir, &bun);
        let manifest_file = dir.join("manifest.json");

        let upstream = crate::rpc::ToolSpec {
            name: "host_widget".to_string(),
            label: None,
            description: "上游工具".to_string(),
            parameters: serde_json::json!({"type": "object", "properties": {}}),
            prompt_snippet: None,
            prompt_guidelines: None,
        };
        let app = EmbeddedApp::spawn(EmbedConfig {
            pi_bin: Some(stub.to_string_lossy().into_owned()),
            cwd: Some(dir.clone()),
            cols: 40,
            rows: 10,
            tools: Some(crate::rpc::ToolInjection {
                tools: vec![upstream],
                executor: std::sync::Arc::new(|_, _| crate::rpc::ToolExecResult::ok("x")),
            }),
            ..Default::default()
        });

        let Ok(app) = app else {
            eprintln!("bun 脚本启动失败, 跳过");
            let _ = fs::remove_dir_all(&dir);
            return;
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !manifest_file.exists() {
            assert!(Instant::now() < deadline, "桥清单未取回: {manifest_file:?}");
            std::thread::sleep(Duration::from_millis(30));
        }
        let names: Vec<String> =
            serde_json::from_str(&fs::read_to_string(&manifest_file).unwrap()).unwrap();
        assert_eq!(
            names,
            vec!["host_widget".to_string()],
            "embed 模式清单完全来自上游"
        );
        app.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    /// PATH 上找可执行文件（测试用；找不到返回 None → 跳过）。
    fn which(bin: &str) -> Option<PathBuf> {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .map(|d| d.join(bin))
            .find(|p| p.is_file())
    }

    #[test]
    fn spawn_sets_child_cwd_and_shuts_down_cleanly() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("embed-test-{}-{unique}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let stub = write_stub(&dir);

        let app = EmbeddedApp::spawn(EmbedConfig {
            pi_bin: Some(stub.to_str().unwrap().to_string()),
            cwd: Some(dir.clone()),
            cols: 40,
            rows: 10,
            ..Default::default()
        })
        .expect("embed spawn");

        // 1) 子进程 cwd == 传入的工作目录
        let pwd_file = dir.join("pwd.txt");
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if pwd_file.exists() {
                break;
            }
            assert!(Instant::now() < deadline, "stub never recorded pwd");
            std::thread::sleep(Duration::from_millis(20));
        }
        let recorded = fs::read_to_string(&pwd_file).unwrap();
        let recorded = recorded.trim();
        let want = std::fs::canonicalize(&dir).unwrap();
        let got = std::fs::canonicalize(recorded).unwrap();
        assert_eq!(got, want, "pi child cwd must equal the workspace path");

        // 2) app 线程已出帧（首帧 ANSI 可取）
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if !app.take_ansi().is_empty() {
                break;
            }
            assert!(Instant::now() < deadline, "no frame produced");
            assert!(app.is_running(), "thread died early");
            std::thread::sleep(Duration::from_millis(50));
        }

        // 3) 关闭：线程退出、子进程被杀（is_running=false），幂等
        assert!(app.is_running());
        app.shutdown();
        assert!(!app.is_running());
        app.shutdown();

        let _ = fs::remove_dir_all(&dir);
    }

    /// 输入→帧通路（task 2.3 回归网）：注入键 → app 线程重绘 → 取到含新
    /// 字符的 ANSI 帧（与既有 TestBackend 测试并列）。
    #[test]
    fn inject_key_produces_frame_with_new_text() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("embed-frame-{}-{unique}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let stub = write_stub(&dir);
        let app = EmbeddedApp::spawn(EmbedConfig {
            pi_bin: Some(stub.to_str().unwrap().to_string()),
            cwd: Some(dir.clone()),
            cols: 40,
            rows: 10,
            ..Default::default()
        })
        .expect("embed spawn");

        // 等首帧（app 线程启动并完成首次绘制）
        let deadline = Instant::now() + Duration::from_secs(3);
        while app.take_ansi().is_empty() {
            assert!(Instant::now() < deadline, "no initial frame");
            assert!(app.is_running(), "thread died early");
            std::thread::sleep(Duration::from_millis(20));
        }

        // 注入一个不太可能出现在其他帧内容里的字符
        app.inject_key(KeyEvent::new(
            crossterm::event::KeyCode::Char('汉'),
            crossterm::event::KeyModifiers::NONE,
        ));

        // 等到包含该字符的新帧（编辑器输入框渲染）
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let bytes = app.take_ansi();
            if !bytes.is_empty() && String::from_utf8_lossy(&bytes).contains('汉') {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "frame with injected char never arrived"
            );
            assert!(app.is_running(), "thread died");
            std::thread::sleep(Duration::from_millis(20));
        }

        app.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn spawn_failure_returns_err_without_killing_host() {
        let err = match EmbeddedApp::spawn(EmbedConfig {
            pi_bin: Some("/nonexistent/pi-binary-xyz".to_string()),
            ..Default::default()
        }) {
            Ok(_) => panic!("spawn must fail for a missing binary"),
            Err(e) => e,
        };
        assert!(err.contains("无法启动 pi"), "err: {err}");
    }

    /// 门面透传断言（terminal-pointer-and-scroll-input task 1.1）：
    /// inject_wheel / inject_click 必须把载荷原样送进 keys 通道（宿主 GUI
    /// 换算好行数/坐标后经此进事件循环）。
    #[test]
    fn inject_wheel_and_click_forward_payloads_to_keys_channel() {
        let (tx, rx) = std::sync::mpsc::channel();
        let size = Arc::new(Mutex::new(Size::new(10, 4)));
        let backend = VirtualBackend::with_shared_size(size.clone());
        let handle = std::sync::Arc::new(std::sync::RwLock::new(None));
        let (host, client, cdir) = dummy_host(tx.clone(), handle.clone());
        let app = EmbeddedApp {
            keys: tx,
            ansi: backend.buffer(),
            size,
            running: Arc::new(AtomicBool::new(true)),
            thread: Mutex::new(None),
            session_handle: handle,
            host,
        };

        app.inject_wheel(-3);
        match rx.try_recv().expect("wheel 应送达 keys 通道") {
            UiEvent::Wheel(lines) => assert_eq!(lines, -3, "上滚负行数原样透传"),
            other => panic!("期望 Wheel, 得到 {other:?}"),
        }

        app.inject_wheel(7);
        match rx.try_recv().expect("wheel 应送达 keys 通道") {
            UiEvent::Wheel(lines) => assert_eq!(lines, 7, "下滚正行数原样透传"),
            other => panic!("期望 Wheel, 得到 {other:?}"),
        }

        app.inject_click(12, 7);
        match rx.try_recv().expect("click 应送达 keys 通道") {
            UiEvent::Click { x, y } => assert_eq!((x, y), (12, 7), "坐标原样透传"),
            other => panic!("期望 Click, 得到 {other:?}"),
        }

        client.shutdown();
        let _ = fs::remove_dir_all(&cdir);
    }

    /// 宿主配色注入（design D5）：`set_theme` 把完整配色原样送进 keys 通道
    /// （UiEvent::Theme，event loop 应用）；`EmbedConfig` 默认 theme=None
    /// （未注入路径与现状逐字节一致）；主题名预检让宿主可感知（design D3）。
    ///
    /// 输入: 无（构造直通 keys 通道的 EmbeddedApp）
    /// 输出: 断言通过；载荷/默认值/预检三方面验证
    #[test]
    fn set_theme_forwards_payload_and_config_defaults_to_none() {
        // None 默认：未注入路径行为不变
        assert!(EmbedConfig::default().theme.is_none(), "默认不注入配色");
        assert!(
            crate::app::theme::TuiTheme::default().is_syntax_theme_valid(),
            "默认主题名应有效"
        );
        let bogus = crate::app::theme::TuiTheme {
            syntax_theme: "no-such-theme".to_string(),
            ..Default::default()
        };
        assert!(
            !bogus.is_syntax_theme_valid(),
            "无效主题名应可被宿主预检出（渲染侧回退默认）"
        );

        // 注入值送达：set_theme → keys 通道收到原样 Theme 载荷
        let (tx, rx) = std::sync::mpsc::channel();
        let size = Arc::new(Mutex::new(Size::new(10, 4)));
        let backend = VirtualBackend::with_shared_size(size.clone());
        let handle = std::sync::Arc::new(std::sync::RwLock::new(None));
        let (host, client, cdir) = dummy_host(tx.clone(), handle.clone());
        let app = EmbeddedApp {
            keys: tx,
            ansi: backend.buffer(),
            size,
            running: Arc::new(AtomicBool::new(true)),
            thread: Mutex::new(None),
            session_handle: handle,
            host,
        };

        let injected = crate::app::theme::TuiTheme {
            tool_running_bg: ratatui::style::Color::Rgb(1, 2, 3),
            syntax_theme: "base16-ocean.light".to_string(),
            ..Default::default()
        };
        app.set_theme(injected.clone());
        match rx.try_recv().expect("set_theme 应送达 keys 通道") {
            UiEvent::Theme(t) => assert_eq!(t, injected, "配色载荷原样透传"),
            other => panic!("期望 Theme, 得到 {other:?}"),
        }

        client.shutdown();
        let _ = fs::remove_dir_all(&cdir);
    }

    /// 附件上限配置（add-image-attachments-and-preview D10）：`EmbedConfig`
    /// 默认 None（走代码内默认 4）；`set_attachments_max` 把期望值原样送进
    /// keys 通道（`UiEvent::AttachmentsMax`，event loop 应用并统一夹取）。
    ///
    /// 输入: 无（构造直通 keys 通道的 EmbeddedApp）
    /// 输出: 断言通过；默认值/透传/夹取函数边界三方面验证
    #[test]
    fn set_attachments_max_forwards_and_config_defaults_to_none() {
        assert!(
            EmbedConfig::default().attachments_max.is_none(),
            "默认不覆盖（上限为 4）"
        );
        assert_eq!(
            crate::app::attachment::clamp_attachments_max(0),
            1,
            "0 夹取为 1"
        );
        assert_eq!(
            crate::app::attachment::clamp_attachments_max(100),
            16,
            "100 夹取为 16"
        );

        let (tx, rx) = std::sync::mpsc::channel();
        let size = Arc::new(Mutex::new(Size::new(10, 4)));
        let backend = VirtualBackend::with_shared_size(size.clone());
        let handle = std::sync::Arc::new(std::sync::RwLock::new(None));
        let (host, client, cdir) = dummy_host(tx.clone(), handle.clone());
        let app = EmbeddedApp {
            keys: tx,
            ansi: backend.buffer(),
            size,
            running: Arc::new(AtomicBool::new(true)),
            thread: Mutex::new(None),
            session_handle: handle,
            host,
        };
        app.set_attachments_max(8);
        match rx.try_recv().expect("set_attachments_max 应送达 keys 通道") {
            UiEvent::AttachmentsMax(n) => assert_eq!(n, 8, "上限载荷原样透传"),
            other => panic!("期望 AttachmentsMax, 得到 {other:?}"),
        }
        client.shutdown();
        let _ = fs::remove_dir_all(&cdir);
    }

    /// embed 等待面（spec「上层业务可查询」「交付反馈并重新进入对话」）：
    /// 查询幂等不改状态；交付失败返回错误且状态不变；成功后清账。
    #[test]
    fn is_wait_queries_and_deliver_keeps_state_on_failure() {
        use crate::wait::{DeliverOutcome, WaitMarker, WaitState, read_wait, wait_file_path,
            write_wait,
        };

        let dir = std::env::temp_dir().join(format!(
            "embed-wait-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("建临时目录");
        let session = dir.join("s.jsonl");
        let log = dir.join("recv.log");

        // 假 pi：get_state 回 sessionFile，其余回 success；请求全部落日志。
        let stub = crate::test_util::copy_fake(
            &dir,
            &format!("fake-pi{}", std::env::consts::EXE_SUFFIX),
            serde_json::json!({"mode": "stateful", "session": session, "log": log}),
        );

        let app = EmbeddedApp::spawn(EmbedConfig {
            pi_bin: Some(stub.to_string_lossy().into_owned()),
            cwd: Some(dir.clone()),
            cols: 40,
            rows: 10,
            ..Default::default()
        })
        .expect("embed spawn");

        // 置位等待（探活已把 sessionFile 同步进共享句柄）
        write_wait(
            &session,
            &WaitState::waiting(&WaitMarker::new("w1"), "test_wait", "c1"),
        )
        .expect("写等待文件");

        // 查询：幂等且不改变状态
        let first = app.is_wait().expect("应查到等待");
        assert_eq!(first.wait_id, "w1");
        assert_eq!(first.payload, serde_json::Value::Null);
        let before = fs::read_to_string(wait_file_path(&session)).expect("读等待文件");
        let second = app.is_wait().expect("再次查询");
        assert_eq!(first, second, "查询幂等");
        let after = fs::read_to_string(wait_file_path(&session)).expect("读等待文件");
        assert_eq!(before, after, "查询不改变状态");

        // 交付失败（标识不符）→ Err 且状态不变
        let err = app.deliver("w9", "错的").unwrap_err();
        assert!(err.contains("标识不符"), "{err}");
        assert_eq!(
            app.is_wait().map(|s| s.wait_id),
            Some("w1".to_string()),
            "失败后仍处于等待"
        );
        let after_fail = fs::read_to_string(wait_file_path(&session)).expect("读等待文件");
        assert_eq!(before, after_fail, "失败不改文件");

        // 交付成功 → 注入 + 清账 + 输入解禁
        let outcome = app.deliver("w1", "处理完毕").expect("交付成功");
        assert_eq!(outcome, DeliverOutcome::Handled, "假 pi 未给 disposition");
        assert!(app.is_wait().is_none(), "交付后等待清除");
        assert!(read_wait(&session).is_none(), "伴生文件已删");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let text = fs::read_to_string(&log).unwrap_or_default();
            if text.contains("[反馈 w1] 处理完毕") {
                assert!(
                    text.contains(r#""streamingBehavior":"followUp""#),
                    "必须带 followUp: {text}"
                );
                break;
            }
            assert!(Instant::now() < deadline, "反馈未发出: {text}");
            std::thread::sleep(Duration::from_millis(20));
        }

        app.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    /// 取 ANSI 输出的可见文本（剥掉 CSI 序列；ratatui 用光标定位逐字重绘）。
    ///
    /// 输入: s — 含 ANSI 转义的字符串
    /// 输出: 仅可见字符的字符串
    fn visible(s: &str) -> String {
        let mut out = String::new();
        let mut it = s.chars().peekable();
        while let Some(c) = it.next() {
            if c == '\u{1b}' && it.peek() == Some(&'[') {
                it.next();
                for n in it.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&n) {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    /// 宿主会话接口六件套（`add-host-session-api` 5.1）：经 `EmbeddedApp`
    /// 调用，返回形状与 `HostApi` 一致；接管/解除经事件回流在真实事件循环
    /// 上生效。
    #[test]
    fn host_session_api_delegates_through_embedded_app() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("hostapi-{}-{unique}", std::process::id()));
        fs::create_dir_all(&dir).expect("建临时目录");
        let log = dir.join("recv.log");

        // 假 pi：get_state 递增返回 sessionFile（供 new_session 观察本地同步），
        // 其余一律 success；请求全部落日志。计数器在假 pi 进程内自增（原脚本
        // 落 n.txt，语义等价——单测里只有一份假 pi 进程）。
        let stub = crate::test_util::copy_fake(
            &dir,
            &format!("fake-pi{}", std::env::consts::EXE_SUFFIX),
            serde_json::json!({
                "mode": "stateful",
                "session": dir.join("2026-01-01T00-00-00-000Z_s{{n}}.jsonl"),
                "log": log,
            }),
        );

        let app = EmbeddedApp::spawn(EmbedConfig {
            pi_bin: Some(stub.to_string_lossy().into_owned()),
            cwd: Some(dir.clone()),
            cols: 80,
            rows: 24,
            ..Default::default()
        })
        .expect("embed spawn");

        // ① session_id：探活的 get_state 已把 sessionFile 同步进共享句柄
        assert_eq!(app.session_id().as_deref(), Some("s1"), "标识由文件名派生");

        // ② list_session：与选择器同一数据源（作用域锚点 = EmbedConfig.cwd）
        assert_eq!(
            app.list_session().len(),
            pi_shell_rs::app::sessions::list_current_sessions_at(&dir).len(),
            "应与 /resume 选择器同源（锚定 EmbedConfig.cwd）"
        );

        // ③ switch_session 校验分支：不发命令、形状与 HostApi 一致
        let (ok1, reason1) = app.switch_session("s1");
        assert!(!ok1 && reason1.contains("已是当前会话"), "{reason1}");
        let (ok2, reason2) = app.switch_session("definitely-ghost-id");
        assert!(!ok2 && reason2.contains("会话不存在"), "{reason2}");

        // ④ new_session：三连后本地句柄变更 → true，标识立即为新值
        let (ok3, reason3) = app.new_session();
        assert!(ok3, "新建应成功: {reason3}");
        assert!(reason3.is_empty(), "成功时 reason 应为空: {reason3}");
        assert_eq!(app.session_id().as_deref(), Some("s2"), "返回后标识立即可信");

        // ⑤ lock_input：接管期间提交被拦，命令零发出
        app.lock_input();
        app.inject_text("blocked-msg");
        app.inject_key(KeyEvent::new(
            crossterm::event::KeyCode::Enter,
            crossterm::event::KeyModifiers::NONE,
        ));
        std::thread::sleep(Duration::from_millis(300));
        let sent = fs::read_to_string(&log).unwrap_or_default();
        assert!(
            !sent.contains("blocked-msg"),
            "接管期间不应发出 prompt: {sent}"
        );
        // 黄条经 ANSI 可见（接管的可观察反馈）
        let ansi = visible(&String::from_utf8_lossy(&app.take_ansi()));
        assert!(ansi.contains("由业务接管中"), "应有接管黄条: {ansi}");

        // ⑥ unlock_input：恢复后提交照常发出
        app.unlock_input();
        app.inject_text("after-unlock");
        app.inject_key(KeyEvent::new(
            crossterm::event::KeyCode::Enter,
            crossterm::event::KeyModifiers::NONE,
        ));
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let text = fs::read_to_string(&log).unwrap_or_default();
            if text.contains("after-unlock") {
                assert!(text.contains(r#""type":"prompt""#), "{text}");
                break;
            }
            assert!(Instant::now() < deadline, "解除后未发出 prompt: {text}");
            std::thread::sleep(Duration::from_millis(20));
        }

        app.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}
