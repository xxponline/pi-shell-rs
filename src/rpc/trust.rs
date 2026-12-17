//! 信任报告扩展的无条件注入装配（change `trust-visibility-and-approve` design D1/D8）。
//!
//! 与工具桥（[`crate::rpc::bridge`]）并列但**互不依赖**：工具桥只在宿主提供清单时
//! 才起，而信任报告是每种运行形态都要的，因此本模块单独一套「写临时文件 + 拼 `-e`」。
//! pi 的命令行支持多个 `-e`，且 `--no-extensions` 只禁项目/全局扩展、不误伤 CLI `-e`。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

/// 信任状态格 key：扩展写 `setStatus` 用的键，也是壳侧识别「这一格是信任报告」的依据。
/// 取专属名以免与其它扩展常用的 `status` / `model` 之类撞键。
pub const TRUST_STATUS_KEY: &str = "pi-shell-trust";

/// 未信任记号：扩展写进状态格的机器记号（显示文案由壳侧决定）。
pub const TRUST_STATUS_UNTRUSTED: &str = "untrusted";

/// 信任记号：扩展写进状态格的机器记号（壳侧据此清掉状态格并记「已信任」）。
pub const TRUST_STATUS_TRUSTED: &str = "trusted";

/// 信任报告扩展源码：编译期嵌入（与 [`crate::rpc::bridge::BRIDGE_EXTENSION_SOURCE`] 同法）。
///
/// 为何用 `include_str!` 而非随仓库读文件：被当库引用（上游 GUI）时依赖方的构建产物
/// 里没有本仓库目录树，静态嵌入使报告扩展成为二进制的一部分——无需配置、不依赖 CWD。
pub const TRUST_EXTENSION_SOURCE: &str = include_str!("../../bridge-extension/trust.ts");

/// 写出本次 spawn 专用的信任报告扩展临时文件。
///
/// 功能: 把嵌入源码落到系统临时目录，供 `pi -e <path>` 加载；
/// 输入: 无；文件名带 `pid` + 全局自增序号，避开多宿主实例的「A 写、B 读半截」交错；
/// 输出: 写好的文件路径，形如 `<tmp>/pi-shell-trust-<pid>-<n>.ts`；写失败回 `io::Error`。
///       不自动删除（临时目录自回收）
pub fn write_extension_file() -> std::io::Result<PathBuf> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!("pi-shell-trust-{}-{n}.ts", std::process::id()));
    std::fs::write(&path, TRUST_EXTENSION_SOURCE)?;
    Ok(path)
}

/// 组装信任报告扩展的 `-e` 参数（追加到 pi 命令行尾部）。
///
/// 功能: 写临时扩展文件并拼成 `["-e", <路径>]` 两段；
/// 输入: 无；
/// 输出: 参数向量；写文件失败回 `io::Error`，由调用方决定降级（不注入即「未知」态）
pub fn launch_args() -> std::io::Result<Vec<String>> {
    let path = write_extension_file()?;
    Ok(vec!["-e".to_string(), path.to_string_lossy().into_owned()])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 嵌入的扩展源码与仓库文件逐字节一致（include_str! 未漏更新）。
    #[test]
    fn embedded_extension_matches_repo_file() {
        let on_disk = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/bridge-extension/trust.ts"
        ))
        .expect("仓库里的 trust.ts 必须存在");
        assert_eq!(TRUST_EXTENSION_SOURCE, on_disk);
        assert!(!TRUST_EXTENSION_SOURCE.is_empty());
        assert!(
            TRUST_EXTENSION_SOURCE.contains("isProjectTrusted"),
            "嵌入的必须是信任报告扩展本体"
        );
        assert!(
            TRUST_EXTENSION_SOURCE.contains("session_start"),
            "取值必须挂在 session_start（factory 期取值恒错）"
        );
        assert!(
            TRUST_EXTENSION_SOURCE.contains("registerCommand(\"reload\""),
            "必须注册 reload 驱动命令（change reload-pi-resources-via-extension D2）"
        );
        assert!(
            TRUST_EXTENSION_SOURCE.contains("ctx.reload()"),
            "reload 命令必须经 ctx.reload() 触达 pi 核心全量重载"
        );
    }

    /// 临时文件：内容与嵌入源码一致，两次写出路径不同（并发 spawn 不交错）。
    #[test]
    fn extension_file_is_written_uniquely_per_spawn() {
        let first = write_extension_file().expect("写临时文件");
        let second = write_extension_file().expect("写临时文件");
        assert_ne!(first, second, "每次 spawn 必须独有路径");
        for path in [&first, &second] {
            let written = std::fs::read_to_string(path).expect("文件必须存在");
            assert_eq!(written, TRUST_EXTENSION_SOURCE, "写出内容逐字节一致");
            assert!(path.to_string_lossy().ends_with(".ts"), "pi 需按 TS 加载");
        }
        let _ = std::fs::remove_file(&first);
        let _ = std::fs::remove_file(&second);
    }

    /// launch_args：两段 `-e <已写出的文件>`；注入不依赖工具桥（无桥也产出）。
    #[test]
    fn launch_args_points_to_written_extension_file() {
        let args = launch_args().expect("组装参数");
        assert_eq!(args.len(), 2, "恒为 -e <path> 两段");
        assert_eq!(args[0], "-e");
        assert!(PathBuf::from(&args[1]).is_file(), "扩展文件必须已写出");
        assert!(args[1].ends_with(".ts"), "pi 按扩展名加载 TS");
        let content = std::fs::read_to_string(&args[1]).expect("可读");
        assert_eq!(content, TRUST_EXTENSION_SOURCE);
        let _ = std::fs::remove_file(&args[1]);
    }
}
