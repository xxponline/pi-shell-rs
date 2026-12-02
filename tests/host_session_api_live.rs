//! 真实链路回归（`add-host-session-api` 4.4，默认 `#[ignore]`）：真实 pi。
//!
//! 需要 `pi` 在 PATH（或 `PI_BIN`）且已完成登录。只发 RPC 命令、不调模型：
//!
//! ```bash
//! cargo test --test host_session_api_live -- --ignored --nocapture
//! ```
//!
//! 验证内容（`host-session-api` spec）：
//! 1. `list_session()` 列得出当前会话（cwd 作用域与选择器同源）
//! 2. `new_session()` 严格完成 → `session_id()` 立即为新值
//! 3. `switch_session()` 返回 `true` 后 `session_id()` **立即可信**（D3 有界同步）
//! 4. 校验分支：即当前会话 / 标识查无 → `false + reason` 且不发起切换

use pi_shell_rs::app::embed::{EmbedConfig, EmbeddedApp};

/// 列会话 → 新建 → 切换 → 标识即时可信 → 两条校验分支。
#[test]
#[ignore = "需要真实 pi + 已登录"]
fn live_list_switch_new_roundtrip() {
    let app = EmbeddedApp::spawn(EmbedConfig {
        pi_bin: std::env::var("PI_BIN").ok(),
        cols: 100,
        rows: 30,
        ..Default::default()
    })
    .expect("embed spawn（真实 pi）");

    // 1) 列会话：应有可切换的历史会话（空会话尚未落盘，不入列是正确行为）
    let items = app.list_session();
    assert!(!items.is_empty(), "应至少列出一个可切换会话");
    assert!(
        items.iter().all(|i| !i.id.is_empty()),
        "每项都应带会话标识"
    );
    let target = items[0].id.clone();
    let current = app.session_id().expect("应有当前会话 id");

    // 2) 新建：严格完成，标识立即变为新值
    let (ok, reason) = app.new_session();
    assert!(ok, "新建应成功: {reason}");
    assert!(reason.is_empty(), "成功时 reason 应为空: {reason}");
    let after_new = app.session_id().expect("新建后应有 id");
    assert_ne!(after_new, current, "新建后标识应变化");

    // 3) 切到列表中的既有会话：返回 true 后 session_id() 立即可信（D3）
    let (ok2, reason2) = app.switch_session(&target);
    assert!(ok2, "切换应成功: {reason2}");
    assert_eq!(
        app.session_id().as_deref(),
        Some(target.as_str()),
        "D3：switch_session 返回 true 后 session_id() 立即可信"
    );

    // 4) 校验分支：即当前会话 / 标识查无 → false + reason
    let (ok3, reason3) = app.switch_session(&target);
    assert!(!ok3, "当前会话不应切换");
    assert!(reason3.contains("已是当前会话"), "{reason3}");
    let (ok4, reason4) = app.switch_session("no-such-session-id-zzz");
    assert!(!ok4, "查无标识不应切换");
    assert!(reason4.contains("会话不存在"), "{reason4}");

    // 5) 切完再列：目标会话仍在（新建的空会话尚未落盘、不入列，属预期——
    //    pi 只在有内容时才写文件，没文件就不可切换）
    let ids: Vec<String> = app.list_session().into_iter().map(|i| i.id).collect();
    assert!(ids.contains(&target), "目标会话仍在列: {ids:?}");

    app.shutdown();
}
