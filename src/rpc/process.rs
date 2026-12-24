//! Child-process transport for `pi --mode rpc` (or `PI_BIN` override).
//!
//! Three OS threads:
//!   - writer thread:  sends JSONL lines to child stdin
//!   - stdout reader:  parses each line into [`WireMessage`]
//!   - stderr reader:  forwards raw timestamped lines on a separate channel
//!
//! Generic over the spawned program so tests can point it at a fake "pi"
//! shell script that replays fixture lines.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

/// Windows 上 `Command::creation_flags` 所需的 trait；该 trait 在非 Windows
/// 平台不存在，故整个 use 用 `cfg(windows)` 罩住。
#[cfg(windows)]
use std::os::windows::process::CommandExt;

use crate::rpc::jsonl::{OutgoingCommand, WireMessage};

/// Something observed on the child's stdout.
#[derive(Debug, Clone)]
pub enum TransportEvent {
    /// A decoded stdout line (JSON or an unparseable verbatim line).
    Message(WireMessage),
    /// The stdout reader thread ended (child closed stdout / exited).
    StdoutClosed,
}

/// A raw stderr line with a timestamp relative to transport start.
#[derive(Debug, Clone)]
pub struct StderrLine {
    pub at: Duration,
    pub text: String,
}

/// Handle used to send commands and receive events.
pub struct Transport {
    pub events: Receiver<TransportEvent>,
    pub stderr: Receiver<StderrLine>,
    /// 写端句柄；`None` = 已经 [`Transport::close_stdin`]（写端已关，`send_raw` 报错属预期）。
    write_tx: Option<Sender<String>>,
    child: Child,
}

/// 解析要启动的 pi 可执行文件（所有 `pi --mode rpc` 启动路径的入口）。
///
/// 功能: 按优先级给出可直接 `Command::new` 的 pi 路径。
/// 输入: 无（读进程环境变量 `PI_BIN` 与 `PATH`）。
/// 输出: `PI_BIN` 显式非空值 → 原样返回；否则走 [`resolve_binary_in`]，
///       最终回退 `"pi"`（保留原有的缺装报错路径，不吞掉错误信息）。
pub fn resolve_binary() -> String {
    resolve_binary_in(std::env::var("PI_BIN").ok(), std::env::var_os("PATH"))
}

/// [`resolve_binary`] 的纯函数核心（注入环境，便于无副作用单测）。
///
/// 功能: 同 [`resolve_binary`] 的解析顺序。
/// 输入: pi_bin — `PI_BIN` 的取值（`None` = 未设置；空串视为未设置，
///       避免 spawn `""`）；path — `PATH` 的取值（仅 Windows 参与解析）。
/// 输出: 可执行文件路径字符串；Windows 上依次尝试
///       `pi.exe` → `pi.cmd` → `pi.bat`（cmd 的 PATHEXT 语义，目录优先），
///       找不到回退 `"pi"`。非 Windows 恒为 `PI_BIN` 或 `"pi"`。
fn resolve_binary_in(pi_bin: Option<String>, path: Option<std::ffi::OsString>) -> String {
    if let Some(bin) = pi_bin
        && !bin.is_empty()
    {
        return bin;
    }
    #[cfg(windows)]
    if let Some(found) = find_pi_on_path(path.as_deref()) {
        return found;
    }
    #[cfg(not(windows))]
    let _ = &path;
    "pi".to_string()
}

/// Windows 上按 PATHEXT 语义在 `PATH` 逐目录找 pi 可执行文件。
///
/// 为什么需要: `Command::new("pi")` 走 CreateProcess 只尝试 `pi.exe`，
/// 既不读 PATHEXT，也不执行安装器放在 `~\.pi\agent\bin\` 下的无扩展名
/// sh 脚本 `pi` — 启动报 `failed to spawn \`pi --mode rpc\`: program not found`
/// （`cargo run` 实测）。而 `pi.cmd` 可被 CreateProcess 直接拉起
/// （内部转 cmd.exe，实测 RPC 握手通过）。
///
/// 输入: path — `PATH` 原始值（`None` 直接返回 `None`）。
/// 输出: 首个存在的 `pi.exe` / `pi.cmd` / `pi.bat` 的拼接路径；
///       找不到返回 `None`（调用方回退 `"pi"` 保留原报错路径）。
#[cfg(windows)]
fn find_pi_on_path(path: Option<&std::ffi::OsStr>) -> Option<String> {
    let path = path?;
    for dir in std::env::split_paths(path) {
        for ext in ["exe", "cmd", "bat"] {
            let cand = dir.join(format!("pi.{ext}"));
            if cand.is_file() {
                return Some(cand.to_string_lossy().into_owned());
            }
        }
    }
    None
}

impl Transport {
    /// 以管道 stdio 启动 `<bin> --mode rpc`（子进程继承本进程工作目录）。
    ///
    /// 输入: binary — 可执行文件路径；extra_args — 追加到 `--mode rpc` 之后的参数。
    /// 输出: 就绪的 [`Transport`]；spawn 失败返回带上下文的 `io::Error`。
    pub fn spawn_rpc(binary: &str, extra_args: &[String]) -> std::io::Result<Self> {
        Self::spawn_rpc_in(binary, extra_args, None)
    }

    /// 同 [`spawn_rpc_in`]，但可为子进程指定工作目录（embed 模式：会话 workspace 路径）。
    ///
    /// 输入: binary / extra_args 同上；cwd — 子进程工作目录（`None` 继承本进程）。
    /// 输出: 就绪的 [`Transport`]；spawn 失败返回带上下文的 `io::Error`。
    pub fn spawn_rpc_in(
        binary: &str,
        extra_args: &[String],
        cwd: Option<&std::path::Path>,
    ) -> std::io::Result<Self> {
        Self::spawn_rpc_with(binary, extra_args, cwd, &[])
    }

    /// 同 [`spawn_rpc_in`]，但额外向子进程注入环境变量（工具桥：addr + token）。
    ///
    /// 功能: 在既有 spawn 路径上叠加 env 注入；桥连接变量（
    ///       [`crate::rpc::bridge::ENV_BRIDGE_ADDR`] / `ENV_BRIDGE_TOKEN`）
    ///       先从子进程环境剔除再应用本次 `env` 对——子进程看到的桥环境
    ///       只由本次启动决定，宿主 ambient 残留不泄漏（fix-bridge-env-
    ///       ambient-leak）；其余参数语义不变。
    /// 输入: binary / extra_args / cwd 同上；env — `(变量名, 值)` 对，
    ///       追加在继承环境之上（空切片时子进程桥变量恒为空，不再受宿主
    ///       ambient 影响）
    /// 输出: 就绪的 [`Transport`]；spawn 失败返回带上下文的 `io::Error`
    pub fn spawn_rpc_with(
        binary: &str,
        extra_args: &[String],
        cwd: Option<&std::path::Path>,
        env: &[(String, String)],
    ) -> std::io::Result<Self> {
        let mut cmd = Command::new(binary);
        cmd.arg("--mode")
            .arg("rpc")
            .args(extra_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // 桥连接变量打底剔除：未提供即干净，提供了则以本次值覆盖 ambient。
        // 清单固定为本仓定义的两个连接变量，不做前缀通杀（design D2）。
        for key in [
            crate::rpc::bridge::ENV_BRIDGE_ADDR,
            crate::rpc::bridge::ENV_BRIDGE_TOKEN,
        ] {
            cmd.env_remove(key);
        }
        for (key, value) in env {
            cmd.env(key, value);
        }
        if let Some(cwd) = cwd {
            cmd.current_dir(cwd);
        }
        // GUI 宿主 (windows_subsystem="windows") 无控制台: 不加此标志时 Windows 会为
        // pi 子进程新建可见控制台窗口 (实测 WT 标题变为 "pi"); debug 宿主有控制台,
        // 子进程继承故不触发。stdio 已全部 piped, 不需要控制台; 实测加标志后
        // RPC get_state 探活照常通过。
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

        let mut child = cmd.spawn().map_err(|e| {
            std::io::Error::new(
                e.kind(),
                format!("failed to spawn `{binary} --mode rpc`: {e}"),
            )
        })?;

        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");

        let (event_tx, event_rx) = mpsc::channel::<TransportEvent>();
        let (err_tx, err_rx) = mpsc::channel::<StderrLine>();
        let (write_tx, write_rx) = mpsc::channel::<String>();

        let started = Instant::now();

        // Writer thread.
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Session, move || {
            let mut stdin = stdin;
            while let Ok(line) = write_rx.recv() {
                if stdin.write_all(line.as_bytes()).is_err()
                    || stdin.write_all(b"\n").is_err()
                    || stdin.flush().is_err()
                {
                    break;
                }
            }
        });

        // Stdout reader thread.
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Session, move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(text) => {
                        let msg = WireMessage::parse_line(&text);
                        if event_tx.send(TransportEvent::Message(msg)).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = event_tx.send(TransportEvent::StdoutClosed);
        });

        // Stderr reader thread (separate channel; never mixed with stdout).
        crate::thread_budget::spawn(crate::thread_budget::ThreadKind::Session, move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                if err_tx
                    .send(StderrLine {
                        at: started.elapsed(),
                        text: line,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });

        Ok(Transport {
            events: event_rx,
            stderr: err_rx,
            write_tx: Some(write_tx),
            child,
        })
    }

    /// Send a command envelope (id inserted by [`OutgoingCommand`]).
    pub fn send(&self, cmd: &OutgoingCommand) -> std::io::Result<()> {
        self.send_raw(&cmd.to_line())
    }

    /// Send one pre-serialized JSON object line (no id injection).
    pub fn send_raw(&self, line: &str) -> std::io::Result<()> {
        self.write_tx
            .as_ref()
            .ok_or_else(|| std::io::Error::other("stdin closed"))?
            .send(line.to_string())
            .map_err(|_| std::io::Error::other("writer thread gone"))
    }

    /// 关闭子进程 stdin 写端（优雅退出第一步：管道 EOF）。
    ///
    /// 功能: 丢弃写端 `Sender` → writer 线程 `recv` 断开退出 → 其持有的
    ///       `ChildStdin` 被 drop → 子进程 stdin 收到 EOF（pi 侧
    ///       `onInputEnd → shutdown()` 优雅链的触发点）。幂等：重复调用无害。
    /// 输入: `&mut self`；无其它参数。
    /// 输出: 无返回值；副作用为 stdin 关闭与 writer 线程退出；此后
    ///       [`Transport::send_raw`] 返回 Err 属预期（写端已不存在）。
    pub fn close_stdin(&mut self) {
        self.write_tx = None;
    }

    /// 有界等待子进程自行退出并回收（reap），超时未退则兜底强杀。
    ///
    /// 功能: 以 `try_wait` 每 5ms 轮询至多 `bound`；界内观察到退出即完成
    ///       回收（无僵尸）；界内未退则 `kill + wait` 兜底。
    /// 输入: `&mut self`；bound — 等待上界。
    /// 输出: `Some(status)` = 子进程在界内自行退出（已回收）；
    ///       `None` = 兜底强杀或 `wait` 失败（回收动作仍已尽力执行）。
    pub fn reap(&mut self, bound: Duration) -> Option<std::process::ExitStatus> {
        let deadline = Instant::now() + bound;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return Some(status),
                Ok(None) if Instant::now() >= deadline => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return None;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                Err(_) => {
                    let _ = self.child.wait();
                    return None;
                }
            }
        }
    }

    /// Kill the child and best-effort reap it.
    pub fn shutdown(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drain events until timeout/closed, collecting every stdout line.
    fn drain(transport: &Transport) -> Vec<WireMessage> {
        let mut out = Vec::new();
        while let Ok(TransportEvent::Message(m)) =
            transport.events.recv_timeout(Duration::from_secs(5))
        {
            out.push(m);
        }
        out
    }

    /// 建一个由旁挂 `behavior.json` 驱动的 fake-pi（design D2 旁挂轨）。
    ///
    /// 输入: name — 临时目录名标记；behavior — 行为 JSON（mode/rules/default…）
    /// 输出: (fake-pi 可执行路径, 启动参数 `--behavior-file <json>`)
    fn fake_pi(name: &str, behavior: serde_json::Value) -> (std::path::PathBuf, Vec<String>) {
        let dir =
            std::env::temp_dir().join(format!("probe-lib-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let args = crate::test_util::behavior_args(&dir, behavior);
        (crate::test_util::fake_pi(), args)
    }

    #[test]
    fn fake_pi_replays_lines_over_transport() {
        // 静态序列：启动即吐固定两行（一行 JSON、一行非 JSON）后退出
        let dir =
            std::env::temp_dir().join(format!("probe-lib-replay-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fixed = dir.join("fixed.jsonl");
        std::fs::write(
            &fixed,
            "{\"type\":\"response\",\"id\":\"1\",\"success\":true}\nnot json at all\n",
        )
        .unwrap();
        let (bin, args) = fake_pi("replay", serde_json::json!({"mode": "replay", "file": fixed}));
        let transport = Transport::spawn_rpc(bin.to_str().unwrap(), &args).unwrap();
        let msgs = drain(&transport);
        assert_eq!(msgs.len(), 2, "expected two lines, got {msgs:?}");
        match &msgs[0] {
            WireMessage::Json(v) => {
                assert_eq!(v.get("type").and_then(|t| t.as_str()), Some("response"));
                assert_eq!(v.get("id").and_then(|t| t.as_str()), Some("1"));
            }
            other => panic!("expected json, got {other:?}"),
        }
        match &msgs[1] {
            WireMessage::ParseError { raw } => assert_eq!(raw, "not json at all"),
            other => panic!("expected parse_error, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `PI_BIN` 显式覆盖优先，且空串视为未设置（不 spawn `""`）。
    #[test]
    fn resolve_binary_prefers_nonempty_pi_bin() {
        assert_eq!(
            resolve_binary_in(Some("/x/pi".into()), None),
            "/x/pi",
            "PI_BIN 必须优先"
        );
        assert_eq!(
            resolve_binary_in(Some(String::new()), None),
            "pi",
            "空 PI_BIN 视为未设置，回退 pi"
        );
    }

    /// 未设置 `PI_BIN` 且 PATH 解析不到时回退 `"pi"`（保留原报错路径）。
    #[test]
    fn resolve_binary_falls_back_to_pi_name() {
        assert_eq!(resolve_binary_in(None, None), "pi", "无 PATH 时回退 pi");
        #[cfg(not(windows))]
        assert_eq!(
            resolve_binary_in(None, Some(std::ffi::OsString::from("/nowhere"))),
            "pi",
            "非 Windows 不做 PATH 解析，行为不变"
        );
    }

    /// Windows: PATH 上必须解析到已存在且带可执行后缀的文件，
    /// 否则 `Command::new("pi")` 报 program not found（启动回归测试）。
    #[cfg(windows)]
    #[test]
    fn resolve_binary_finds_executable_on_windows_path() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!(
            "resolve-bin-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = std::env::join_paths([dir.as_path()]).unwrap();

        // 空目录: 回退 "pi"
        assert_eq!(
            resolve_binary_in(None, Some(path.clone())),
            "pi",
            "PATH 上没有 pi 时必须回退"
        );

        // 只有 pi.cmd: 必须解析到它（安装器布局）
        fs::write(dir.join("pi.cmd"), "@echo off\n").unwrap();
        let got = resolve_binary_in(None, Some(path.clone()));
        assert_eq!(got, dir.join("pi.cmd").to_string_lossy());

        // pi.exe 出现后优先于 pi.cmd（PATHEXT 优先级）
        fs::write(dir.join("pi.exe"), b"MZ").unwrap();
        let got = resolve_binary_in(None, Some(path));
        assert!(got.ends_with("pi.exe"), "exe 优先: {got}");
        assert!(std::path::Path::new(&got).is_file(), "结果必须存在: {got}");

        let _ = fs::remove_dir_all(&dir);
    }

    /// 生产路径端到端: 复刻 `cargo run` 启动序列 — `resolve_binary()` →
    /// `RpcClient::spawn` → `get_state` 握手成功，即 program not found
    /// 启动故障的回归测试。未装 pi 则跳过。
    #[test]
    fn production_spawn_resolves_real_pi() {
        use crate::rpc::client::{ResponsePolicy, RpcClient};

        let binary = resolve_binary();
        let real = find_real_pi();
        if binary == "pi" && real.is_none() {
            eprintln!("pi 不在 PATH 上, 跳过");
            return;
        }
        // PI_BIN / Windows 解析给出的路径优先；否则用 PATH 上找到的真实路径
        let target = if binary == "pi" {
            real.expect("已确认 PATH 上有 pi")
        } else {
            binary
        };
        let client =
            RpcClient::spawn(&target, &[]).expect("生产路径必须能启动 pi（不得报 program not found）");
        client
            .send_command(
                serde_json::json!({"type": "get_state"}),
                std::time::Duration::from_secs(30),
                ResponsePolicy::RequireSuccess,
            )
            .expect("pi --mode rpc 必须能完成启动握手");
        client.shutdown();
    }

    /// 在 PATH 上找真实存在的 pi（跨平台，仅测试用: 判断是否跳过端到端测试）。
    fn find_real_pi() -> Option<String> {
        #[cfg(windows)]
        {
            find_pi_on_path(std::env::var_os("PATH").as_deref())
        }
        #[cfg(not(windows))]
        {
            let path = std::env::var_os("PATH")?;
            for dir in std::env::split_paths(&path) {
                let cand = dir.join("pi");
                if cand.is_file() {
                    return Some(cand.to_string_lossy().into_owned());
                }
            }
            None
        }
    }

    /// 环境注入：子进程能看到传入的变量，不传时行为与既有 spawn 一致。
    #[test]
    fn spawn_with_injects_child_environment() {
        let dir = std::env::temp_dir().join(format!(
            "spawn-env-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let dump = dir.join("env.txt");
        // 落桥环境后即退出（原脚本无读循环）
        let (bin, args) = fake_pi("env", serde_json::json!({"mode": "emit", "dump_env": dump}));
        let env = vec![
            (
                crate::rpc::bridge::ENV_BRIDGE_ADDR.to_string(),
                "127.0.0.1:4242".to_string(),
            ),
            (
                crate::rpc::bridge::ENV_BRIDGE_TOKEN.to_string(),
                "tok-abc".to_string(),
            ),
        ];
        let transport = Transport::spawn_rpc_with(bin.to_str().unwrap(), &args, None, &env).unwrap();
        let content = wait_env_dump(&dump);
        assert_eq!(
            content.trim(),
            "127.0.0.1:4242|tok-abc",
            "子进程必须拿到注入的 env"
        );
        drop(transport);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 等待假 pi 把桥环境落盘并返回内容（轮询至多 5s）。
    ///
    /// 输入: dump — 落盘路径；
    /// 输出: 文件内容（非空）；超时返回空串（调用方断言会失败）
    fn wait_env_dump(dump: &std::path::Path) -> String {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if let Ok(text) = std::fs::read_to_string(dump)
                && !text.trim().is_empty()
            {
                return text;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        String::new()
    }

    /// ambient 残留不泄漏（fix-bridge-env-ambient-leak 1.2）：宿主进程环境
    /// 带残留桥变量时，未注入的 spawn 必须把它们从子进程环境剔除。
    #[test]
    fn spawn_strips_ambient_bridge_env() {
        // 复现污染现场：直接给测试进程设 ambient 残留（不依赖开发机 shell 干净）
        // unsafe: Rust 2024 下 set_var/remove_var 为 unsafe（同进程其它测试
        // 不读这两个桥变量，且测后立即还原）。
        unsafe {
            std::env::set_var(crate::rpc::bridge::ENV_BRIDGE_ADDR, "127.0.0.1:1");
            std::env::set_var(crate::rpc::bridge::ENV_BRIDGE_TOKEN, "stale-token");
        }
        let reset = || unsafe {
            std::env::remove_var(crate::rpc::bridge::ENV_BRIDGE_ADDR);
            std::env::remove_var(crate::rpc::bridge::ENV_BRIDGE_TOKEN);
        };

        let dir = std::env::temp_dir().join(format!(
            "spawn-ambient-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let dump = dir.join("env.txt");
        let (bin, args) = fake_pi("ambient", serde_json::json!({"mode": "emit", "dump_env": dump.clone()}));

        // 未注入（空 env 对）：子进程桥环境必须为空，ambient 残留不得穿透
        let transport = Transport::spawn_rpc_with(bin.to_str().unwrap(), &args, None, &[]).unwrap();
        let content = wait_env_dump(&dump);
        assert_eq!(content.trim(), "|", "未注入时子进程不得读到 ambient 桥变量: {content:?}");
        drop(transport);
        reset();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 注入值覆盖 ambient（fix-bridge-env-ambient-leak 1.3）：即使宿主环境
    /// 有残留，子进程看到的也必须是本次启动注入的新值。
    #[test]
    fn spawn_injected_bridge_env_overrides_ambient() {
        unsafe {
            std::env::set_var(crate::rpc::bridge::ENV_BRIDGE_ADDR, "127.0.0.1:1");
            std::env::set_var(crate::rpc::bridge::ENV_BRIDGE_TOKEN, "stale-token");
        }
        let dir = std::env::temp_dir().join(format!(
            "spawn-override-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let dump = dir.join("env.txt");
        let (bin, args) = fake_pi("override", serde_json::json!({"mode": "emit", "dump_env": dump.clone()}));
        let env = vec![
            (crate::rpc::bridge::ENV_BRIDGE_ADDR.to_string(), "127.0.0.1:4242".to_string()),
            (crate::rpc::bridge::ENV_BRIDGE_TOKEN.to_string(), "tok-new".to_string()),
        ];

        let transport = Transport::spawn_rpc_with(bin.to_str().unwrap(), &args, None, &env).unwrap();
        let content = wait_env_dump(&dump);
        assert_eq!(
            content.trim(),
            "127.0.0.1:4242|tok-new",
            "子进程必须只看到本次注入值，ambient 残留不得生效: {content:?}"
        );
        drop(transport);
        unsafe {
            std::env::remove_var(crate::rpc::bridge::ENV_BRIDGE_ADDR);
            std::env::remove_var(crate::rpc::bridge::ENV_BRIDGE_TOKEN);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `close_stdin` 关写端 → fake-pi echo 读到 stdin EOF 即退出（stdout 关闭）。
    #[test]
    fn close_stdin_delivers_eof_and_child_exits() {
        let (bin, args) = fake_pi("close-stdin", serde_json::json!({"mode": "echo"}));
        let mut transport = Transport::spawn_rpc(bin.to_str().unwrap(), &args).unwrap();
        // 先确认进程活着（能收到对命令的应答）
        transport
            .send_raw(r#"{"id":"1","type":"get_state"}"#)
            .expect("写端应可用");
        let first = transport
            .events
            .recv_timeout(Duration::from_secs(5))
            .expect("应收到应答");
        assert!(matches!(first, TransportEvent::Message(_)));
        // 关写端：此后 send_raw 报错属预期
        transport.close_stdin();
        assert!(
            transport.send_raw("{}").is_err(),
            "关写端后 send_raw 应报错"
        );
        // 子进程读到 EOF 即退出 → stdout 关闭
        let mut saw_closed = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            match transport.events.recv_timeout(Duration::from_millis(200)) {
                Ok(TransportEvent::StdoutClosed) => {
                    saw_closed = true;
                    break;
                }
                Ok(_) => {}
                Err(_) => {}
            }
        }
        assert!(saw_closed, "close_stdin 后子进程应读 EOF 退出（stdout 关闭）");
        let _ = std::fs::remove_dir_all(std::path::Path::new(&args[1]).parent().unwrap());
    }

    /// 优雅退出后 `reap` 观察到退出码并完成回收（无僵尸）。
    #[test]
    fn reap_collects_gracefully_exited_child() {
        let (bin, args) = fake_pi("reap", serde_json::json!({"mode": "echo"}));
        let mut transport = Transport::spawn_rpc(bin.to_str().unwrap(), &args).unwrap();
        transport.close_stdin();
        // 等 stdout 关闭（子进程已自行退出）
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match transport.events.recv_timeout(Duration::from_millis(200)) {
                Ok(TransportEvent::StdoutClosed) => break,
                Ok(_) => {}
                Err(_) if Instant::now() < deadline => {}
                Err(_) => panic!("子进程应退出"),
            }
        }
        let status = transport
            .reap(Duration::from_secs(5))
            .expect("界内自行退出应返回退出码");
        assert!(status.success(), "echo 读 EOF 应以 0 退出，得到 {status:?}");
        // 已回收：再次 try_wait 不挂起且仍为已退出
        assert!(
            transport.child.try_wait().unwrap().is_some(),
            "子进程必须已被回收"
        );
        let _ = std::fs::remove_dir_all(std::path::Path::new(&args[1]).parent().unwrap());
    }

    #[test]
    fn missing_binary_errors_clearly() {
        let err = match Transport::spawn_rpc("/nonexistent/pi-binary-xyz", &[]) {
            Ok(_) => panic!("expected spawn to fail"),
            Err(e) => e,
        };
        assert!(err.to_string().contains("failed to spawn"));
    }

    #[test]
    fn stderr_is_separate_from_stdout() {
        // stdout 两行（一行非 JSON）+ stderr 一行，两条流互不串扰
        let (bin, args) = fake_pi(
            "stderr",
            serde_json::json!({
                "mode": "emit",
                "text": "stdout-json-line-placeholder\n{\"type\":\"x\"}\n",
                "stderr": "a stderr warning\n",
            }),
        );
        let transport = Transport::spawn_rpc(bin.to_str().unwrap(), &args).unwrap();

        let mut stderr_text = String::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if let Ok(line) = transport.stderr.recv_timeout(Duration::from_millis(200)) {
                stderr_text.push_str(&line.text);
                stderr_text.push('\n');
                if stderr_text.contains("a stderr warning") {
                    break;
                }
            }
        }
        assert!(stderr_text.contains("a stderr warning"), "stderr: {stderr_text:?}");

        let stdout_msgs = drain(&transport);
        let stdout_dump: String = stdout_msgs
            .iter()
            .map(|m| match m {
                WireMessage::Json(v) => v.to_string(),
                WireMessage::ParseError { raw } => raw.clone(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(stdout_dump.contains("stdout-json-line-placeholder"));
        assert!(!stdout_dump.contains("a stderr warning"));

        let _ = std::fs::remove_dir_all(std::path::Path::new(&args[1]).parent().unwrap());
    }
}
