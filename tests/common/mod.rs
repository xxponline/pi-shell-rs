//! 集成测试轨的 `fake-pi` 供给 helper（change `fix-windows-test-fake-pi`，design D3）。
//!
//! `tests/` 下每个测试目标各自 `mod common;` 引入；与 `src/test_util.rs`
//! （库单测轨）同构，差别只在路径来源：这里用 cargo 保证的
//! `CARGO_BIN_EXE_fake-pi`，无需 `current_exe()` 上跳两级。
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use serde_json::Value;

/// 取 `fake-pi` 可执行路径（cargo 在集成测试编译期注入的绝对路径）。
///
/// 输入: 无
/// 输出: 可执行文件绝对路径
pub(crate) fn fake_pi() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fake-pi"))
}

/// 把行为写成旁挂 `behavior.json`，返回可直接拼进 spawn 的参数表。
///
/// 输入: dir — 旁挂目录（不存在则创建）；behavior — 行为 JSON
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

/// 纯 echo 的启动参数（不落文件，最轻的"只应答不动作"假件）。
///
/// 输入: 无
/// 输出: `["--behavior", "echo"]`
pub(crate) fn echo_args() -> Vec<String> {
    vec!["--behavior".to_string(), "echo".to_string()]
}

/// 拷贝式 spawn：复制 `fake-pi` 到 `<dir>/<name>` 并旁挂 `behavior.json`。
///
/// 拷贝走 [`copy_exec_atomic`]：原地 `fs::copy` 会在 macOS 上被 AMFI
/// 间歇性 SIGKILL（change `fix-copy-spawn-amfi-kill` design D1）。
///
/// 输入: dir — 目标目录（不存在则创建）；name — 复制后的文件名
///       （Windows 下需带 `.exe` 才能被 `Command::new` 找到）；behavior — 行为 JSON
/// 输出: 复制出的可执行文件路径
pub(crate) fn copy_fake(dir: &Path, name: &str, behavior: Value) -> PathBuf {
    std::fs::create_dir_all(dir).expect("建拷贝目录");
    let target = dir.join(name);
    copy_exec_atomic(&fake_pi(), &target);
    write_behavior(dir, behavior);
    target
}

/// 把可执行件原子地拷到目标路径（与 `src/test_util.rs` 同构，design D1/D2）。
///
/// 功能: 先拷到**同目录**点前缀临时名，再 `fs::rename` 覆盖目标——让每次
///       拷贝式 spawn 拿到的都是**从未被执行过的新 inode**。原地 `fs::copy`
///       截断重写一个已 exec 过的目标时，macOS AMFI 会在并发下间歇性判签名
///       无效并在 `main()` 前 SIGKILL 子进程（`Code Signature Invalid`）。
/// 输入: src — 源可执行文件；target — 目标路径（其父目录即临时文件所在目录，
///       跨设备无法 rename）
/// 输出: 无返回值；副作用为 target 被原子替换为 src 的新拷贝；
///       任一步失败即 panic（测试 helper，不静默）
fn copy_exec_atomic(src: &Path, target: &Path) {
    let dir = target.parent().unwrap_or_else(|| Path::new("."));
    let file_name = target
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "fake-pi".to_string());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("时间戳")
        .as_nanos();
    // 点前缀：避免被按名查找的 helper 误认成真件（design D2）。
    let tmp = dir.join(format!(".{file_name}.tmp-{nanos}"));
    std::fs::copy(src, &tmp).expect("拷到临时名");
    std::fs::rename(&tmp, target).expect("原子替换目标");
}
