//! 测试期 `fake-pi` 定位与供给 helper（change `fix-windows-test-fake-pi`，design D3 单测轨）。
//!
//! 只在 `cargo test` 下存在（`#[cfg(test)]`），供 `src/` 内的库单测复用；
//! 集成测试（`tests/`）走 `tests/common/mod.rs` 的 `CARGO_BIN_EXE_fake-pi`
//! 轨，probe 等 bin target 的测试各带一份同构 helper（bin 编译 lib 时
//! `cfg(test)` 关闭，拿不到本模块）。

use std::path::{Path, PathBuf};

use serde_json::Value;

/// 取 `fake-pi` 可执行路径：从 `current_exe()` 所在目录**逐级向上**找
/// `fake-pi(.exe)`（本仓测试可执行文件可能落在 `target/<profile>/deps/`，
/// 也可能落在 `target/<profile>/build/<pkg>/<hash>/out/`，单一跳数不可靠）。
///
/// 输入: 无
/// 输出: 可执行文件绝对路径；找不到即 panic 并打印修复指引
///       （design D3：`cargo test --lib` 单跑时 bin 可能未构建）
pub(crate) fn fake_pi() -> PathBuf {
    let name = format!("fake-pi{}", std::env::consts::EXE_SUFFIX);
    let exe = std::env::current_exe().expect("取当前测试可执行路径");
    let mut cursor = exe.parent().map(Path::to_path_buf);
    for _ in 0..10 {
        let Some(dir) = cursor else { break };
        let cand = dir.join(&name);
        if cand.is_file() {
            return cand;
        }
        cursor = dir.parent().map(Path::to_path_buf);
    }
    panic!(
        "找不到 fake-pi（按名 {name} 自 {exe:?} 逐级向上未命中）。修复：先跑完整 \
         `cargo test`（cargo 会先构建 bin），或先执行 `cargo build --bin fake-pi`\
         （design D3 定位方案）。"
    );
}

/// 把行为写成旁挂 `behavior.json`，返回可直接拼进 spawn 的参数表。
///
/// 输入: dir — 旁挂目录（不存在则创建）；behavior — 行为 JSON
///       （mode/rules/default 等，见 `fake-pi` 模块文档）
/// 输出: `["--behavior-file", "<dir>/behavior.json"]`
pub(crate) fn behavior_args(dir: &Path, behavior: Value) -> Vec<String> {
    let path = write_behavior(dir, behavior);
    vec![
        "--behavior-file".to_string(),
        path.to_string_lossy().into_owned(),
    ]
}

/// 把行为写到 `<dir>/behavior.json`。
///
/// 输入: dir — 目录；behavior — 行为 JSON
/// 输出: 写出的文件路径
pub(crate) fn write_behavior(dir: &Path, behavior: Value) -> PathBuf {
    std::fs::create_dir_all(dir).expect("建行为目录");
    let path = dir.join("behavior.json");
    std::fs::write(&path, behavior.to_string()).expect("写 behavior.json");
    path
}

/// 纯 echo 的启动参数（不落文件，最轻的“只应答不动作”假件）。
///
/// 输入: 无
/// 输出: `["--behavior", "echo"]`
pub(crate) fn echo_args() -> Vec<String> {
    vec!["--behavior".to_string(), "echo".to_string()]
}

/// 哑进程：只吸 stdin 不应答（替代直接 `spawn("/bin/sh")` 的测试面）。
///
/// 输入: 无
/// 输出: (fake-pi 可执行路径, `["--behavior", "drain"]`)
pub(crate) fn drain() -> (PathBuf, Vec<String>) {
    (
        fake_pi(),
        vec!["--behavior".to_string(), "drain".to_string()],
    )
}

/// 拷贝式 spawn：复制 `fake-pi` 到 `<dir>/<name>` 并旁挂 `behavior.json`。
///
/// clipboard 按名找 `pbpaste`、editor 只拿单路径，都没有参数通道，
/// 只能"复制 exe + 同目录行为文件"（design D2）。
///
/// 输入: dir — 目标目录（不存在则创建）；name — 复制后的文件名
///       （Windows 下需带 `.exe` 才能被 `Command::new` 找到）；behavior — 行为 JSON
/// 输出: 复制出的可执行文件路径
pub(crate) fn copy_fake(dir: &Path, name: &str, behavior: Value) -> PathBuf {
    std::fs::create_dir_all(dir).expect("建拷贝目录");
    let target = dir.join(name);
    std::fs::copy(fake_pi(), &target).expect("复制 fake-pi");
    write_behavior(dir, behavior);
    target
}

/// 冒烟：路径可取到、且真能 spawn 出一个应答 echo 的进程。
#[test]
fn fake_pi_path_resolves_and_spawns() {
    let path = fake_pi();
    assert!(path.is_file(), "{path:?} 应存在");

    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    let mut child = Command::new(&path)
        .args(echo_args())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn fake-pi");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"{\"id\":\"smoke\"}\n")
        .expect("灌入");
    let mut out = String::new();
    child
        .stdout
        .take()
        .expect("stdout")
        .read_to_string(&mut out)
        .expect("读出");
    let _ = child.wait();
    assert!(out.contains("\"id\":\"smoke\""), "应回 success: {out:?}");
}
