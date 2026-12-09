//! `fake-pi` 自身的行为单测（change `fix-windows-test-fake-pi` task 1.2/1.3）。
//!
//! 每个模式一条"一行入一行出"的快照断言：起真二进制 → 灌 stdin → 断言
//! stdout / 落盘副作用 / 退出码。这些测试同时充当 D4 模式表的可执行文档。

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// 集成测试轨 helper（design D3 另一轨）；本目标同时充当它的冒烟用例。
mod common;

/// 取 `fake-pi` 可执行路径（cargo 保证集成测试前已构建该 bin）。
///
/// 输入: 无
/// 输出: 可执行文件绝对路径
fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fake-pi"))
}

/// 起一个假 pi，灌入 `input` 后关 stdin，收齐 stdout 与退出码。
///
/// 输入: args — 传给 fake-pi 的参数；input — 写进 stdin 的全部文本；
///       copy — `Some(dir)` 时先复制可执行文件到该目录（拷贝式 spawn 用）
/// 输出: (stdout 全文, 退出码)；进程起不来即 panic
fn run_with<A: AsRef<std::ffi::OsStr>>(args: &[A], input: &str, copy: Option<&Path>) -> (String, i32) {
    let exe = match copy {
        Some(dir) => {
            std::fs::create_dir_all(dir).expect("建临时目录");
            let target = dir.join(format!("fake-pi{}", std::env::consts::EXE_SUFFIX));
            std::fs::copy(bin(), &target).expect("复制 fake-pi");
            target
        }
        None => bin(),
    };
    let mut child = Command::new(&exe)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("起 fake-pi");
    child
        .stdin
        .take()
        .expect("取 stdin")
        .write_all(input.as_bytes())
        .expect("灌 stdin");
    let mut out = String::new();
    child
        .stdout
        .take()
        .expect("取 stdout")
        .read_to_string(&mut out)
        .expect("读 stdout");
    let status = child.wait().expect("等 fake-pi 退出");
    (out, status.code().unwrap_or(-1))
}

/// 只取 stdout（不关心退出码）的便捷封装。
///
/// 输入: args — 参数；input — stdin 文本
/// 输出: stdout 全文
fn run<A: AsRef<std::ffi::OsStr>>(args: &[A], input: &str) -> String {
    run_with(args, input, None).0
}

/// 无参数启动：行为全由旁挂 `behavior.json` 提供（拷贝式 spawn 用）。
///
/// 输入: dir — 持有 behavior.json 的目录；input — stdin 文本
/// 输出: (stdout 全文, 退出码)
fn run_sibling(dir: &Path, input: &str) -> (String, i32) {
    run_with::<&str>(&[], input, Some(dir))
}

/// 建一个隔离临时目录（按 pid + 计数器去重）。
///
/// 输入: tag — 目录名标记
/// 输出: 目录绝对路径（调用方负责清理）
fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "fake-pi-test-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&d).expect("建临时目录");
    d
}

/// 一行入一行出的默认应答快照（echo 模式 + 未知参数忽略）。
#[test]
fn echo_replies_success_per_line_and_ignores_unknown_args() {
    let out = run(
        &["--mode", "rpc", "--behavior", "echo"],
        "{\"type\":\"get_state\",\"id\":\"1\"}\n{\"type\":\"prompt\",\"id\":\"2\"}\n",
    );
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "两行入两行出: {out:?}");
    let v: serde_json::Value = serde_json::from_str(lines[0]).expect("应答是合法 JSON");
    assert_eq!(v["type"], "response");
    assert_eq!(v["id"], "1");
    assert_eq!(v["success"], true);
    assert_eq!(v["data"], serde_json::json!({}));
}

/// stateful：get_state 回 sessionFile 且 `{{n}}` 每次自增，其余回默认。
#[test]
fn stateful_answers_session_file_with_incrementing_placeholder() {
    let out = run(
        &[
            "--behavior",
            "stateful",
            "--fake-session",
            "C:\\s\\x{{n}}.jsonl",
        ],
        "{\"type\":\"get_state\",\"id\":\"a\"}\n{\"type\":\"prompt\",\"id\":\"b\"}\n{\"type\":\"get_state\",\"id\":\"c\"}\n",
    );
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 3, "{out:?}");
    let first: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(first["data"]["sessionFile"], "C:\\s\\x1.jsonl", "{out:?}");
    let second: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(second["data"], serde_json::json!({}), "非 get_state 回默认");
    let third: serde_json::Value = serde_json::from_str(lines[2]).unwrap();
    assert_eq!(third["data"]["sessionFile"], "C:\\s\\x2.jsonl", "{out:?}");
}

/// replay：启动即吐固定行（含非 JSON 行）后退出。
#[test]
fn replay_dumps_fixed_lines_at_startup_then_exits() {
    let d = dir("replay");
    let file = d.join("fixed.jsonl");
    std::fs::write(
        &file,
        "{\"type\":\"response\",\"id\":\"1\",\"success\":true}\nnot json at all\n",
    )
    .expect("写固定行");
    let (out, code) = run_with(
        &["--behavior", "replay", "--fake-file", file.to_str().unwrap()],
        "",
        None,
    );
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "固定两行原样吐出: {out:?}");
    assert_eq!(lines[1], "not json at all");
    assert_eq!(code, 0, "吐完即退出");
    let _ = std::fs::remove_dir_all(&d);
}

/// reverse：攒满 batch 后按到达**逆序**回 id。
#[test]
fn reverse_replies_batch_in_reverse_arrival_order() {
    let out = run(
        &["--behavior", "reverse", "--fake-batch", "3"],
        "{\"id\":\"a\"}\n{\"id\":\"b\"}\n{\"id\":\"c\"}\n",
    );
    let ids: Vec<serde_json::Value> = out
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["id"].clone())
        .collect();
    assert_eq!(
        ids,
        vec![
            serde_json::json!("c"),
            serde_json::json!("b"),
            serde_json::json!("a")
        ],
        "逆序回 id: {out:?}"
    );
}

/// drain：只读 stdin 到 EOF，一个字节都不回。
#[test]
fn drain_reads_stdin_without_replying() {
    let (out, code) = run_with(&["--behavior", "drain"], "{\"id\":\"1\"}\n", None);
    assert!(out.is_empty(), "哑进程不应答: {out:?}");
    assert_eq!(code, 0);
}

/// `--fake-linger-ms`：读到 stdin EOF 后拖住不退（优雅退出负控假件）。
#[test]
fn linger_ms_holds_process_after_stdin_eof() {
    use std::time::{Duration, Instant};
    let mut child = Command::new(bin())
        .args(["--behavior", "echo", "--fake-linger-ms", "600"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("起 fake-pi");
    child
        .stdin
        .take()
        .expect("取 stdin")
        .write_all(b"{\"id\":\"1\"}\n")
        .expect("灌 stdin");
    // 上面 take 出的 stdin 随 write_all 结束即 drop → EOF 已送达
    let t0 = Instant::now();
    // EOF 后 300ms 时必须还活着（linger 600ms 未到）
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        child.try_wait().expect("try_wait").is_none(),
        "EOF 后 linger_ms 未到，进程不应退出"
    );
    let status = child.wait().expect("等退出");
    assert!(status.success(), "linger 结束后应正常退出");
    assert!(
        t0.elapsed() >= Duration::from_millis(550),
        "必须真的拖到 linger_ms 才退，实测 {:?}",
        t0.elapsed()
    );
}

/// emit：原文不补换行，`--fake-exit` 透传退出码。
#[test]
fn emit_prints_verbatim_text_and_honors_exit_code() {
    let (out, code) = run_with(
        &["--behavior", "emit", "--fake-emit", "hello clipboard"],
        "",
        None,
    );
    assert_eq!(out, "hello clipboard", "不补换行");
    assert_eq!(code, 0);

    let (out2, code2) = run_with(&["--behavior", "emit", "--fake-exit", "3"], "", None);
    assert!(out2.is_empty(), "无文本即无输出");
    assert_eq!(code2, 3, "退出码透传");
}

/// edit：append / overwrite / bom 三种操作 + 非零退出码。
#[test]
fn edit_transforms_target_file_by_op() {
    let d = dir("edit");
    let target = d.join("body.txt");
    // 先把 fake-pi 复制进目录（拷贝式 spawn：editor 只拿单路径，无参数通道）
    run_sibling(&d, "");
    let exe = d.join(format!("fake-pi{}", std::env::consts::EXE_SUFFIX));

    std::fs::write(&target, "original").unwrap();
    let st = Command::new(&exe)
        .args([
            "--behavior",
            "edit",
            "--fake-edit-op",
            "append",
            "--fake-emit",
            "\nedited",
        ])
        .arg(target.to_str().unwrap())
        .status()
        .expect("起 edit 假 pi");
    assert_eq!(st.code(), Some(0));
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "original\nedited",
        "append 语义"
    );

    // overwrite
    let st = Command::new(&exe)
        .args([
            "--behavior",
            "edit",
            "--fake-edit-op",
            "overwrite",
            "--fake-emit",
            "line1\nline2\n",
        ])
        .arg(target.to_str().unwrap())
        .status()
        .expect("起 edit 假 pi");
    assert_eq!(st.code(), Some(0));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "line1\nline2\n");

    // BOM
    let st = Command::new(&exe)
        .args([
            "--behavior",
            "edit",
            "--fake-edit-op",
            "bom",
            "--fake-emit",
            "bommed",
        ])
        .arg(target.to_str().unwrap())
        .status()
        .expect("起 edit 假 pi");
    assert_eq!(st.code(), Some(0), "BOM 写入应成功");
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "\u{feff}bommed",
        "BOM 前置"
    );

    // 非零退出（不碰文件）
    let st = Command::new(&exe)
        .args(["--behavior", "edit", "--fake-exit", "3"])
        .status()
        .expect("起 edit 假 pi");
    assert_eq!(st.code(), Some(3), "退出码 3");

    let _ = std::fs::remove_dir_all(&d);
}

/// record 旗标：log 逐行追加、pwd 记 cwd、pid 记自身、dump 记 argv+桥环境。
#[test]
fn record_flags_write_log_pwd_pid_and_dump() {
    let d = dir("record");
    let log = d.join("recv.log");
    let pwd = d.join("pwd.txt");
    let pid = d.join("pid.txt");
    let dump = d.join("dump.txt");

    let args = [
        "--behavior",
        "echo",
        "--fake-log",
        log.to_str().unwrap(),
        "--fake-pwd",
        pwd.to_str().unwrap(),
        "--fake-pid",
        pid.to_str().unwrap(),
        "--fake-dump",
        dump.to_str().unwrap(),
    ];
    let _ = run_with(&args, "{\"id\":\"1\"}\n{\"id\":\"2\"}\n", None);

    let logged = std::fs::read_to_string(&log).expect("log 应写出");
    assert!(logged.contains("\"id\":\"1\"") && logged.contains("\"id\":\"2\""), "{logged}");

    let cwd = std::fs::read_to_string(&pwd).expect("pwd 应写出");
    assert_eq!(
        Path::new(cwd.trim()),
        std::env::current_dir().expect("取 cwd"),
        "pwd 记自身工作目录"
    );

    let recorded: u64 = std::fs::read_to_string(&pid)
        .expect("pid 应写出")
        .trim()
        .parse()
        .expect("pid 是数字");
    assert!(recorded > 0);

    let dumped = std::fs::read_to_string(&dump).expect("dump 应写出");
    assert!(dumped.contains("--behavior"), "argv 首段应落盘: {dumped}");
    assert!(
        dumped.lines().last().is_some_and(|l| l.contains('|')),
        "末行应是桥环境 ADDR|TOKEN: {dumped}"
    );

    let _ = std::fs::remove_dir_all(&d);
}

/// 旁挂 `behavior.json` 兜底 + CLI 显式项覆盖（D2 顺序：CLI > 旁挂 > 默认）。
#[test]
fn sibling_behavior_json_is_fallback_and_cli_overrides_it() {
    let d = dir("sibling");
    std::fs::write(
        d.join("behavior.json"),
        r#"{"mode":"stateful","session":"S{{n}}.jsonl"}"#,
    )
    .unwrap();

    // 旁挂生效：get_state 走 stateful
    let (out, _) = run_sibling(&d, "{\"type\":\"get_state\",\"id\":\"1\"}\n");
    let v: serde_json::Value = serde_json::from_str(out.trim()).expect("合法应答");
    assert_eq!(v["data"]["sessionFile"], "S1.jsonl", "旁挂生效: {out:?}");

    // CLI 覆盖旁挂：显式 echo 后 get_state 回默认空 data
    let (out2, _) = run_with(
        &["--behavior", "echo"],
        "{\"type\":\"get_state\",\"id\":\"1\"}\n",
        Some(&d),
    );
    let v2: serde_json::Value = serde_json::from_str(out2.trim()).expect("合法应答");
    assert_eq!(v2["data"], serde_json::json!({}), "CLI 优先: {out2:?}");

    let _ = std::fs::remove_dir_all(&d);
}

/// 规则引擎：`when_types` 命中回自定义应答，`emit` 事件行 + 默认应答回落，
/// `silent` 静默，`delay_ms` 真的拖慢。
#[test]
fn rules_dispatch_by_type_emit_events_and_silence() {
    let d = dir("rules");
    let beh = serde_json::json!({
        "mode": "echo",
        "default": {"type":"response","id":"{{id}}","success":true},
        "rules": [
            {"when_types": ["boom"], "reply": {"type":"response","id":"{{id}}","success":false,"error":"boom"}},
            {"when_types": ["quiet"], "silent": true},
            {"when_types": ["evt"], "emit": ["{\"type\":\"agent_start\"}"]},
            {"when": "\"type\":\"slow\"", "delay_ms": 120}
        ]
    });
    std::fs::write(d.join("behavior.json"), beh.to_string()).unwrap();

    let input = "{\"type\":\"boom\",\"id\":\"1\"}\n{\"type\":\"quiet\",\"id\":\"2\"}\n{\"type\":\"evt\",\"id\":\"3\"}\n{\"type\":\"slow\",\"id\":\"4\"}\n{\"type\":\"y\",\"id\":\"5\"}\n";
    let start = std::time::Instant::now();
    let (out, _) = run_sibling(&d, input);
    let elapsed = start.elapsed();

    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 5, "quiet 不应回，evt 回事件+默认: {out:?}");

    let boom: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(boom["success"], false);
    assert_eq!(boom["error"], "boom");

    let evt0: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(evt0["type"], "agent_start", "事件行在前");
    let evt1: serde_json::Value = serde_json::from_str(lines[2]).unwrap();
    assert_eq!(evt1["id"], "3", "事件行后回落默认应答");

    let slow: serde_json::Value = serde_json::from_str(lines[3]).unwrap();
    assert_eq!(slow["id"], "4", "慢行照常回落默认应答");
    let tail: serde_json::Value = serde_json::from_str(lines[4]).unwrap();
    assert_eq!(tail["id"], "5", "慢行之后的请求照常应答");
    assert!(
        elapsed >= std::time::Duration::from_millis(120),
        "delay_ms 应生效: {elapsed:?}"
    );

    let _ = std::fs::remove_dir_all(&d);
}


/// 集成测试轨 helper（`tests/common/mod.rs`，D3）冒烟：路径可取、可 spawn。
#[test]
fn common_helper_resolves_and_spawns() {
    let path = common::fake_pi();
    assert!(path.is_file(), "{path:?} 应存在");

    // 直连参数轨：echo 应答
    let (out, code) = run_with(&common::echo_args(), "{\"id\":\"common\"}\n", None);
    assert!(out.contains("\"id\":\"common\""), "应回 success: {out:?}");
    assert_eq!(code, 0);

    // 拷贝式轨：复制 exe + 旁挂 behavior.json 按旁挂行为出文本
    let d = dir("common-copy");
    let exe = common::copy_fake(
        &d,
        &format!("pbpaste{}", std::env::consts::EXE_SUFFIX),
        serde_json::json!({"mode": "emit", "text": "via sibling"}),
    );
    let mut child = Command::new(&exe)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn 拷贝件");
    let mut out2 = String::new();
    child
        .stdout
        .take()
        .expect("stdout")
        .read_to_string(&mut out2)
        .expect("读出");
    let _ = child.wait();
    assert_eq!(out2, "via sibling", "拷贝件按旁挂 behavior.json 出文本");
    let _ = std::fs::remove_dir_all(&d);
}
