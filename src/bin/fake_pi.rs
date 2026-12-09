//! 测试专用假 pi：用一个跨平台 Rust 二进制替代散落各处的 `#!/bin/sh` 假件。
//!
//! change `fix-windows-test-fake-pi`（design D1/D2/D4）。Windows 的
//! CreateProcess 执行不了 shell 脚本，故把 5 类脚本语义收敛到这一个 bin。
//!
//! # 行为供给与优先级（D2）
//!
//! **CLI 参数 > 旁挂 `behavior.json` > 内置默认 echo**：
//!
//! - CLI：`--behavior <mode>` 与 `--fake-*` 旗标；未知参数一律忽略（transport
//!   固定拼接的 `--mode rpc` 即属此类）。
//! - 旁挂：与可执行文件**同目录**的 `behavior.json`——拷贝式 spawn（clipboard
//!   按名找 `pbpaste`、editor 只拿单路径）没有参数通道，靠"复制 exe + 旁挂
//!   文件"表达行为；也可用 `--behavior-file <path>` 显式指定。
//! - **不用进程环境变量**传行为：clipboard/editor 测试无全局锁，env 会在并行
//!   测试间串扰，旁挂文件天然每测独立。
//!
//! # 模式（D4，开放集）
//!
//! | mode | 语义 |
//! |---|---|
//! | `echo` | 读一行 → 抽 `id` → 回默认 success |
//! | `stateful` | 同 echo，但 `get_state` 回 `sessionFile`（模板支持 `{{n}}` 递增） |
//! | `replay` | 启动即吐 `file` 全部行后退出（静态序列） |
//! | `reverse` | 攒 `batch` 条请求后按到达**逆序**回 id（probe 乱序路由专用） |
//! | `emit` | 打印 `text` 原文（不补换行）后按 `exit` 退出 |
//! | `drain` | 只读 stdin 到 EOF（哑进程，替代直接 `spawn("/bin/sh")`） |
//! | `edit` | 变换 `argv[1]` 文件（append/overwrite/bom）后按 `exit` 退出 |
//! | `exec` | 把固定参数交给另一个程序并继承 stdio（替代 `#!/bin/sh` 包装层） |
//!
//! # 记录旗标（正交，可叠加在任意模式上）
//!
//! `--fake-log <path>` 入站行落盘、`--fake-pwd <path>` 自身 cwd 落盘、
//! `--fake-dump <path>` argv + 桥环境落盘、`--fake-dump-env <path>` 仅桥环境、
//! `--fake-pid <path>` 自身 pid 落盘。
//!
//! # 规则（模式表的开放扩展）
//!
//! `rules` 按顺序取**第一条命中**的规则：`when`（入站行子串）、`when_types`
//! （`type` 字段任一命中）、`when_argv`（argv 拼接子串）三者给定才算命中
//! （AND）。命中后依次：`delay_ms` 睡眠 → `emit` 打 JSONL 事件行（补 `\n`）/
//! `text` 打原文 → `silent` 静默返回 → `reply` 打应答 → 都没有则回落默认
//! 应答。未命中任何规则同样回落默认应答。

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

/// 行为模式；缺省 `echo`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    /// 读行抽 id 回 success。
    #[default]
    Echo,
    /// `get_state` 回 `sessionFile`，其余同 echo。
    Stateful,
    /// 启动吐固定行后退出。
    Replay,
    /// 攒批逆序回 id。
    Reverse,
    /// 打印固定原文后退出。
    Emit,
    /// 读 stdin 到 EOF，不应答。
    Drain,
    /// 变换 argv[1] 文件后退出。
    Edit,
    /// 把固定参数交给另一个程序并继承 stdio（包装脚本的跨平台替代）。
    Exec,
}

/// 一条命中规则：条件与动作（design D4 的开放扩展）。
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "snake_case")]
struct Rule {
    /// 入站行子串命中条件（RPC 模式）。
    when: Option<String>,
    /// `type` 字段任一命中的候选集（RPC 模式）。
    when_types: Vec<String>,
    /// argv 拼接子串命中条件（emit/edit 模式为主）。
    when_argv: Option<String>,
    /// 命中后先睡眠的毫秒数。
    delay_ms: u64,
    /// 要打出的 JSONL 事件行（每行补 `\n`，支持 `{{id}}`/`{{n}}`/`{{line}}`）。
    emit: Vec<String>,
    /// 要打出的 stdout 原文（不补换行，emit 模式用）。
    text: Option<String>,
    /// 要打出的应答 JSON（序列化后做占位替换）。
    reply: Option<Value>,
    /// 命中后只做上面动作、不回默认应答。
    silent: bool,
}

/// 完整行为描述：CLI 与 `behavior.json` 合并后的结果。
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "snake_case")]
struct Behavior {
    /// 模式；`None` 视作 `echo`。
    mode: Option<Mode>,
    /// 入站行追加到该文件（`--fake-log`）。
    log: Option<PathBuf>,
    /// 启动时往 stderr 打一段原文（`--fake-stderr`，分流测试用）。
    stderr: Option<String>,
    /// 自身 cwd 写入该文件（`--fake-pwd`）。
    pwd: Option<PathBuf>,
    /// argv 逐行 + 桥环境 `ADDR|TOKEN` 写入该文件（`--fake-dump`）。
    dump: Option<PathBuf>,
    /// 仅桥环境 `ADDR|TOKEN` 写入该文件（`--fake-dump-env`）。
    dump_env: Option<PathBuf>,
    /// 自身 pid 写入该文件（`--fake-pid`）。
    pid: Option<PathBuf>,
    /// `replay` 模式的固定行来源（`--fake-file`）。
    file: Option<PathBuf>,
    /// `emit` 模式的 stdout 原文（`--fake-emit`，不补换行）。
    text: Option<String>,
    /// `stateful` 的 `sessionFile` 模板，支持 `{{n}}` 递增占位（`--fake-session`）。
    session: Option<String>,
    /// `edit` 的操作名（`append`/`overwrite`/`bom`，缺省 overwrite）。
    edit_op: Option<String>,
    /// `exec` 模式要拉起的程序。
    program: Option<String>,
    /// `exec` 模式传给程序的固定参数（**不**透传本进程收到的参数）。
    exec_args: Vec<String>,
    /// emit 模式打印前的全局延迟毫秒（`--fake-delay-ms`）。
    delay_ms: Option<u64>,
    /// 读到 stdin EOF 后拖住不退的毫秒数（优雅退出负控：`--fake-linger-ms`）。
    linger_ms: Option<u64>,
    /// `reverse` 模式攒批大小（`--fake-batch`，缺省 1）。
    batch: Option<usize>,
    /// 退出码（`--fake-exit`，emit/edit 用，缺省 0）。
    exit: Option<i32>,
    /// 默认应答 JSON；缺省 `{"type":"response","id":"{{id}}","success":true,"data":{}}`。
    default: Option<Value>,
    /// 命中规则（按序首条命中）。
    rules: Vec<Rule>,
}

/// 取模式（`None` 回落 `echo`）。
///
/// 输入: behavior — 已合并的行为描述
/// 输出: 实际生效的 [`Mode`]
fn mode_of(beh: &Behavior) -> Mode {
    beh.mode.unwrap_or_default()
}

/// 抽 JSON 字段值（形如 `"id":"x"` / `"type":"get_state"`，允许冒号后带空格）。
///
/// 输入: line — 单行文本；key — 字段名（不含引号）
/// 输出: 字段值字符串；字段缺失或无值返回 `None`
fn extract_field(line: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":");
    let mut rest = line;
    while let Some(pos) = rest.find(&needle) {
        rest = &rest[pos + needle.len()..];
        let after = match rest.trim_start_matches([' ', '\t']).strip_prefix('"') {
            Some(a) => a,
            // 冒号后不是引号（非本字段的值）：继续找下一处同名字段
            None => continue,
        };
        return after.split_once('"').map(|(v, _)| v.to_string());
    }
    None
}

/// 做占位替换。
///
/// 输入: text — 模板；id — 当前请求 id；n — `stateful` 递增计数；
///       line — 当前入站行原文
/// 输出: 替换后的字符串（`{{id}}`/`{{n}}`/`{{line}}`）
fn substitute(text: &str, id: &str, n: u64, line: &str) -> String {
    text.replace("{{id}}", id)
        .replace("{{n}}", &n.to_string())
        .replace("{{line}}", line)
}

/// 顺序解析 CLI：已知旗标取值，未知参数（含 `--mode rpc`）忽略。
///
/// 输入: args — 去掉 argv[0] 的参数表
/// 输出: 合并了 CLI 覆盖项的行为描述 + 位置参数（edit 模式取首个）
fn parse_cli(args: &[String]) -> (Behavior, Vec<String>) {
    let mut beh = Behavior::default();
    let mut positional = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--behavior" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    beh.mode = Some(parse_mode(v));
                }
            }
            // 由 load_behavior 单独处理，这里只消费取值
            "--behavior-file" | "--mode" => i += 1,
            "--fake-log" => {
                i += 1;
                beh.log = args.get(i).map(PathBuf::from);
            }
            "--fake-stderr" => {
                i += 1;
                beh.stderr = args.get(i).cloned();
            }
            "--fake-pwd" => {
                i += 1;
                beh.pwd = args.get(i).map(PathBuf::from);
            }
            "--fake-dump" => {
                i += 1;
                beh.dump = args.get(i).map(PathBuf::from);
            }
            "--fake-dump-env" => {
                i += 1;
                beh.dump_env = args.get(i).map(PathBuf::from);
            }
            "--fake-pid" => {
                i += 1;
                beh.pid = args.get(i).map(PathBuf::from);
            }
            "--fake-file" => {
                i += 1;
                beh.file = args.get(i).map(PathBuf::from);
            }
            "--fake-emit" => {
                i += 1;
                beh.text = args.get(i).cloned();
            }
            "--fake-session" => {
                i += 1;
                beh.session = args.get(i).cloned();
            }
            "--fake-edit-op" => {
                i += 1;
                beh.edit_op = args.get(i).cloned();
            }
            "--fake-exec" => {
                i += 1;
                beh.program = args.get(i).cloned();
            }
            "--fake-exec-arg" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    beh.exec_args.push(v.clone());
                }
            }
            "--fake-delay-ms" => {
                i += 1;
                beh.delay_ms = args.get(i).and_then(|v| v.parse().ok());
            }
            "--fake-linger-ms" => {
                i += 1;
                beh.linger_ms = args.get(i).and_then(|v| v.parse().ok());
            }
            "--fake-batch" => {
                i += 1;
                beh.batch = args.get(i).and_then(|v| v.parse().ok());
            }
            "--fake-exit" => {
                i += 1;
                beh.exit = args.get(i).and_then(|v| v.parse().ok());
            }
            // 未知旗标：不消费取值（假件只收已知旗标）
            other if other.starts_with("--") => {}
            other => positional.push(other.to_string()),
        }
        i += 1;
    }
    (beh, positional)
}

/// 解析模式名；未知名回落 `echo`（保持宽松，避免测试因拼写直接崩）。
///
/// 输入: v — 模式名字符串
/// 输出: 对应 [`Mode`]；未知名取 `Echo`
fn parse_mode(v: &str) -> Mode {
    match v {
        "stateful" => Mode::Stateful,
        "replay" => Mode::Replay,
        "reverse" => Mode::Reverse,
        "emit" => Mode::Emit,
        "drain" => Mode::Drain,
        "edit" => Mode::Edit,
        "exec" => Mode::Exec,
        _ => Mode::Echo,
    }
}

/// 旁挂 `behavior.json` 的解析路径：`--behavior-file` 显式优先，
/// 否则取可执行文件同目录的 `behavior.json`（D2 兄弟文件）。
///
/// 输入: args — CLI 参数表
/// 输出: 待读取的文件路径（可能不存在）
fn behavior_file_path(args: &[String]) -> PathBuf {
    if let Some(pos) = args.iter().position(|a| a == "--behavior-file")
        && let Some(p) = args.get(pos + 1)
    {
        return PathBuf::from(p);
    }
    let self_exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("fake-pi"));
    self_exe
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("behavior.json")
}

/// 载入行为：文件打底，CLI 显式项覆盖（D2 顺序 CLI > 旁挂 > 默认）。
///
/// 输入: args — CLI 参数表
/// 输出: 合并后的行为描述；文件缺失或解析失败时按 CLI/默认值继续
fn load_behavior(args: &[String]) -> Behavior {
    let (cli, _) = parse_cli(args);
    let mut beh = Behavior::default();
    let path = behavior_file_path(args);
    if let Ok(text) = std::fs::read_to_string(&path)
        && let Ok(file) = serde_json::from_str::<Behavior>(&text)
    {
        beh = file;
    }
    // CLI 显式项逐字段覆盖（None = 未在 CLI 指定）
    if cli.mode.is_some() {
        beh.mode = cli.mode;
    }
    if cli.log.is_some() {
        beh.log = cli.log;
    }
    if cli.stderr.is_some() {
        beh.stderr = cli.stderr;
    }
    if cli.pwd.is_some() {
        beh.pwd = cli.pwd;
    }
    if cli.dump.is_some() {
        beh.dump = cli.dump;
    }
    if cli.dump_env.is_some() {
        beh.dump_env = cli.dump_env;
    }
    if cli.pid.is_some() {
        beh.pid = cli.pid;
    }
    if cli.file.is_some() {
        beh.file = cli.file;
    }
    if cli.text.is_some() {
        beh.text = cli.text;
    }
    if cli.session.is_some() {
        beh.session = cli.session;
    }
    if cli.edit_op.is_some() {
        beh.edit_op = cli.edit_op;
    }
    if cli.program.is_some() {
        beh.program = cli.program;
    }
    if !cli.exec_args.is_empty() {
        beh.exec_args = cli.exec_args;
    }
    if cli.delay_ms.is_some() {
        beh.delay_ms = cli.delay_ms;
    }
    if cli.linger_ms.is_some() {
        beh.linger_ms = cli.linger_ms;
    }
    if cli.batch.is_some() {
        beh.batch = cli.batch;
    }
    if cli.exit.is_some() {
        beh.exit = cli.exit;
    }
    if cli.default.is_some() {
        beh.default = cli.default;
    }
    if !cli.rules.is_empty() {
        beh.rules = cli.rules;
    }
    beh
}

/// 打一行到 stdout 并立即 flush（父进程按行读，必须现刷）。
///
/// 输入: s — 要写出的文本（不含换行）
/// 输出: 无返回值；写失败静默忽略（管道已关时不应 panic）
fn out_line(s: &str) {
    let mut stdout = std::io::stdout();
    let _ = writeln!(stdout, "{s}");
    let _ = stdout.flush();
}

/// 打一段原文到 stdout 并 flush（**不**补换行，emit 模式语义）。
///
/// 输入: s — 原文
/// 输出: 无返回值；写失败静默忽略
fn out_raw(s: &str) {
    let mut stdout = std::io::stdout();
    let _ = write!(stdout, "{s}");
    let _ = stdout.flush();
}

/// 追加一行到日志文件（`--fake-log` 语义：逐行追加，不截断）。
///
/// 输入: path — 日志路径；line — 入站行原文
/// 输出: 无返回值；写失败静默忽略
fn append_log(path: &Path, line: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

/// 判定规则是否命中：给定的条件全部成立才算命中（AND）。
///
/// 输入: rule — 候选规则；line — 入站行；cmd — 入站行的 `type` 字段；
///       argv — 本进程 argv 拼接串
/// 输出: `true` = 命中
fn rule_matches(rule: &Rule, line: &str, cmd: Option<&str>, argv: &str) -> bool {
    if let Some(w) = &rule.when
        && !line.contains(w.as_str())
    {
        return false;
    }
    if !rule.when_types.is_empty()
        && !rule.when_types.iter().any(|t| Some(t.as_str()) == cmd)
    {
        return false;
    }
    if let Some(w) = &rule.when_argv
        && !argv.contains(w.as_str())
    {
        return false;
    }
    true
}

/// 取命中的规则（按序首条）。
///
/// 输入: beh — 行为；line — 入站行；cmd — `type` 字段；argv — argv 拼接串
/// 输出: 命中规则的克隆；无命中返回 `None`
fn find_rule(beh: &Behavior, line: &str, cmd: Option<&str>, argv: &str) -> Option<Rule> {
    beh.rules
        .iter()
        .find(|r| rule_matches(r, line, cmd, argv))
        .cloned()
}

/// 执行一条规则的动作（延迟 → 事件行/原文 → 静默 → 应答）。
///
/// 输入: rule — 已命中的规则；id — 请求 id；n — 递增计数；line — 入站行
/// 输出: `true` = 规则已完全消费本次动作（不再回落默认应答）；
///       `false` = 规则只做了延迟/事件行，调用方回落默认应答
fn run_rule(rule: &Rule, id: &str, n: u64, line: &str) -> bool {
    if rule.delay_ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(rule.delay_ms));
    }
    for ev in &rule.emit {
        out_line(&substitute(ev, id, n, line));
    }
    if let Some(text) = &rule.text {
        out_raw(&substitute(text, id, n, line));
        return true;
    }
    if rule.silent {
        return true;
    }
    if let Some(reply) = &rule.reply {
        out_line(&substitute(&reply.to_string(), id, n, line));
        return true;
    }
    false
}

/// 默认应答文本：`behavior.default` 缺省时回 success 空 data。
///
/// 输入: beh — 行为；id — 请求 id；n — 递增计数；line — 入站行
/// 输出: 已做占位替换的应答 JSON 文本
fn default_reply(beh: &Behavior, id: &str, n: u64, line: &str) -> String {
    let raw = beh.default.clone().unwrap_or_else(|| {
        serde_json::json!({"type":"response","id":"{{id}}","success":true,"data":{}})
    });
    substitute(&raw.to_string(), id, n, line)
}

/// 桥环境 `ADDR|TOKEN` 一行（缺省空串，与 shell 假件的 `"$VAR"` 展开一致）。
///
/// 输入: 无
/// 输出: `ADDR|TOKEN` 文本（不含换行）
fn bridge_env_line() -> String {
    let addr = std::env::var(bridge_env::ADDR).unwrap_or_default();
    let token = std::env::var(bridge_env::TOKEN).unwrap_or_default();
    format!("{addr}|{token}")
}

/// 桥环境变量名常量（与 `rpc::bridge` 同名；bin 不依赖 lib 的测试面）。
mod bridge_env {
    /// 桥地址环境变量名。
    pub(crate) const ADDR: &str = "PI_SHELL_TOOL_BRIDGE_ADDR";
    /// 桥令牌环境变量名。
    pub(crate) const TOKEN: &str = "PI_SHELL_TOOL_BRIDGE_TOKEN";
}

/// 记录正交旗标：pwd / dump / dump_env / pid（在进入模式前执行）。
///
/// 输入: beh — 行为
/// 输出: 无返回值；各写入失败均静默忽略（测试环境允许目标不可写）
fn run_records(beh: &Behavior) {
    if let Some(p) = &beh.pwd
        && let Ok(cwd) = std::env::current_dir()
    {
        let _ = std::fs::write(p, format!("{}\n", cwd.display()));
    }
    if let Some(p) = &beh.dump {
        let argv: Vec<String> = std::env::args().skip(1).collect();
        let mut text = argv.join("\n");
        text.push('\n');
        text.push_str(&bridge_env_line());
        text.push('\n');
        let _ = std::fs::write(p, text);
    }
    if let Some(p) = &beh.dump_env {
        let _ = std::fs::write(p, format!("{}\n", bridge_env_line()));
    }
    if let Some(p) = &beh.pid {
        let _ = std::fs::write(p, format!("{}\n", std::process::id()));
    }
}

/// `replay` 模式：启动即吐 `file` 全部行后退出。
///
/// 输入: beh — 行为（`file` 为固定行来源）
/// 输出: 进程退出码（`behavior.exit`，缺省 0）
fn run_replay(beh: &Behavior) -> i32 {
    if let Some(path) = &beh.file
        && let Ok(text) = std::fs::read_to_string(path)
    {
        for line in text.lines() {
            // 启动期无请求 id，`{{id}}` 置空（固定序列本就不含占位）
            out_line(&substitute(line, "", 0, ""));
        }
    }
    beh.exit.unwrap_or(0)
}

/// `drain` 模式：只读 stdin 到 EOF，不应答（哑进程语义）。
///
/// 输入: beh — 行为（取 `linger_ms`）
/// 输出: 进程退出码（0；配置了 `linger_ms` 则先拖住再退）
fn run_drain(beh: &Behavior) -> i32 {
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let mut line = String::new();
    while reader.read_line(&mut line).unwrap_or(0) > 0 {
        line.clear();
    }
    linger_on_eof(beh);
    0
}

/// 读到 stdin EOF 后按 `linger_ms` 拖住不退。
///
/// 功能: 优雅退出负控——EOF 已到但进程不退出，逼出调用方的超时强杀路径。
/// 输入: beh — 行为；`linger_ms` 为 `None` 或 0 时立即返回。
/// 输出: 无返回值；副作用为睡眠至多 `linger_ms` 毫秒。
fn linger_on_eof(beh: &Behavior) {
    if let Some(ms) = beh.linger_ms
        && ms > 0
    {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

/// `emit` 模式：按规则/默认打印 stdout 原文后按 `exit` 退出。
///
/// 输入: beh — 行为；argv — argv 拼接串（`when_argv` 分支）
/// 输出: 进程退出码（`behavior.exit`，缺省 0）
fn run_emit(beh: &Behavior, argv: &str) -> i32 {
    if let Some(ms) = beh.delay_ms
        && ms > 0
    {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    if let Some(rule) = find_rule(beh, "", None, argv)
        && run_rule(&rule, "", 0, "")
    {
        return beh.exit.unwrap_or(0);
    }
    if let Some(text) = &beh.text {
        out_raw(text);
    }
    beh.exit.unwrap_or(0)
}

/// `edit` 模式：变换位置参数指向的文件后按 `exit` 退出。
///
/// 输入: beh — 行为（`text` 为写入内容、`edit_op` 为操作名）；positional —
///       位置参数，首个即目标文件（editor 拿单路径，无旗标）
/// 输出: 进程退出码（`behavior.exit`，缺省 0）
fn run_edit(beh: &Behavior, positional: &[String]) -> i32 {
    if let (Some(target), Some(text)) = (positional.first(), beh.text.as_ref()) {
        let op = beh.edit_op.as_deref().unwrap_or("overwrite");
        let _ = apply_edit(Path::new(target), op, text);
    }
    beh.exit.unwrap_or(0)
}

/// 对目标文件施加编辑操作。
///
/// 输入: target — 目标文件路径；op — `append`/`overwrite`/`bom`；
///       text — 写入内容
/// 输出: `Ok(())` 成功；`Err` 目标不可写等 IO 错误（调用方静默忽略）
fn apply_edit(target: &Path, op: &str, text: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    match op {
        "append" => {
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(target)?;
            f.write_all(text.as_bytes())?;
        }
        "bom" => {
            let mut f = std::fs::File::create(target)?;
            f.write_all("\u{feff}".as_bytes())?;
            f.write_all(text.as_bytes())?;
        }
        _ => {
            std::fs::write(target, text)?;
        }
    }
    Ok(())
}

/// RPC 主循环：逐行读入 → 记日志 → 命中规则/默认应答（`reverse` 先攒批）。
///
/// 输入: beh — 行为；argv — argv 拼接串
/// 输出: 进程退出码（0；stdin EOF 即返回）
fn run_rpc_loop(beh: &Behavior, argv: &str) -> i32 {
    let mode = mode_of(beh);
    let batch = beh.batch.unwrap_or(1).max(1);
    let mut counter: u64 = 0;
    let mut pending: Vec<(String, String, Option<Rule>)> = Vec::new();

    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let mut buf = String::new();
    loop {
        buf.clear();
        match reader.read_line(&mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => break,
        }
        let line = buf.trim_end_matches(['\r', '\n']).to_string();
        if let Some(log) = &beh.log {
            append_log(log, &line);
        }
        let id = extract_field(&line, "id").unwrap_or_default();
        let cmd = extract_field(&line, "type");
        let rule = find_rule(beh, &line, cmd.as_deref(), argv);

        if mode == Mode::Reverse {
            pending.push((line, id, rule));
            if pending.len() >= batch {
                emit_batch(beh, &mut pending, &mut counter);
            }
        } else {
            emit_reply(beh, &line, &id, rule, &mut counter);
        }
    }
    // EOF：`reverse` 剩余攒批按逆序发出，避免半途丢应答
    if mode == Mode::Reverse && !pending.is_empty() {
        emit_batch(beh, &mut pending, &mut counter);
    }
    linger_on_eof(beh);
    beh.exit.unwrap_or(0)
}

/// 把攒下的批量按**到达逆序**逐条执行应答。
///
/// 输入: beh — 行为；pending — 待发队列（就地清空）；counter — 递增计数
/// 输出: 无返回值；副作用是往 stdout 写逆序应答
fn emit_batch(
    beh: &Behavior,
    pending: &mut Vec<(String, String, Option<Rule>)>,
    counter: &mut u64,
) {
    for (line, id, rule) in pending.drain(..).rev() {
        emit_reply(beh, &line, &id, rule, counter);
    }
}

/// 执行一次应答：命中规则优先，否则按模式回落默认应答。
///
/// 输入: beh — 行为；line — 入站行；id — 请求 id；rule — 已命中的规则；
///       counter — `stateful` 递增计数（就地推进）
/// 输出: 无返回值；副作用是往 stdout 写应答/事件行
fn emit_reply(beh: &Behavior, line: &str, id: &str, rule: Option<Rule>, counter: &mut u64) {
    let cmd = extract_field(line, "type");
    if let Some(rule) = rule
        && run_rule(&rule, id, *counter, line)
    {
        return;
    }
    // stateful：get_state 回 sessionFile（模板 `{{n}}` 每次自增）
    if mode_of(beh) == Mode::Stateful
        && cmd.as_deref() == Some("get_state")
        && let Some(tmpl) = &beh.session
    {
        *counter += 1;
        let path = substitute(tmpl, id, *counter, line);
        let reply = serde_json::json!({
            "type": "response",
            "id": id,
            "success": true,
            "data": {"sessionFile": path},
        });
        out_line(&reply.to_string());
        return;
    }
    out_line(&default_reply(beh, id, *counter, line));
}

/// `exec` 模式：拉起固定程序并继承 stdio（替代 `#!/bin/sh` 包装层）。
///
/// 输入: beh — 行为（`program` + `exec_args`）
/// 输出: 子进程退出码；程序拉不起来回 1
fn run_exec(beh: &Behavior) -> i32 {
    let Some(program) = &beh.program else {
        return beh.exit.unwrap_or(0);
    };
    match std::process::Command::new(program)
        .args(&beh.exec_args)
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit())
        .status()
    {
        Ok(st) => st.code().unwrap_or(0),
        Err(_) => 1,
    }
}

/// 总入口：解析参数 → 落记录旗标 → 按模式分派。
///
/// 输入: args — 去掉 argv[0] 的参数表
/// 输出: 进程退出码
fn run(args: &[String]) -> i32 {
    let beh = load_behavior(args);
    let (_, positional) = parse_cli(args);
    let argv = args.join(" ");

    run_records(&beh);
    if let Some(text) = &beh.stderr {
        let mut err = std::io::stderr();
        let _ = write!(err, "{text}");
        let _ = err.flush();
    }
    match mode_of(&beh) {
        Mode::Replay => run_replay(&beh),
        Mode::Drain => run_drain(&beh),
        Mode::Emit => run_emit(&beh, &argv),
        Mode::Edit => run_edit(&beh, &positional),
        Mode::Exec => run_exec(&beh),
        Mode::Echo | Mode::Stateful | Mode::Reverse => run_rpc_loop(&beh, &argv),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(&args));
}
