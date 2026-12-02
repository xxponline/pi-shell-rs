//! 真实链路冒烟（`session-wait`，默认 `#[ignore]`）：真实 pi + 真实模型 +
//! 窗口层的 `test_wait` 工具（无 GUI——dispatch 只记录不弹框）。
//!
//! 需要：`pi` 在 PATH（或 `PI_BIN`）、已完成登录、默认模型可用。会真实调用
//! 模型，故不随 `cargo test` 运行：
//!
//! ```bash
//! cargo test --features gpui-support --test session_wait_live -- --ignored --nocapture
//! ```
//!
//! 验证内容（session-wait spec）：
//! 1. 模型调用 `test_wait` → executor 立即返回（非阻塞）并携带等待标记
//! 2. 桥在回包前写入伴生等待文件 → `EmbeddedApp::is_wait()` 查询得到
//! 3. `EmbeddedApp::deliver` 注入 `[反馈 <id>] <正文>`（followUp）→ 清账
//! 4. 注入消息进入会话、模型继续生成

#![cfg(feature = "gpui-support")]

use std::time::{Duration, Instant};

use pi_shell_rs::app::embed::{EmbedConfig, EmbeddedApp};
use pi_shell_rs::app::render_oracle::FrameOracle;
use pi_shell_rs::gpui_agent::message_box::{TEST_WAIT, test_tools_injection};
use pi_shell_rs::wait::WaitStatus;

/// 全链路：模型调用 `test_wait` → 落盘等待 → 业务查询 → 交付 → 模型续跑。
#[test]
#[ignore = "需要真实 pi + 已登录模型"]
fn live_wait_marker_then_deliver_continues() {
    // dispatch 只记录不弹框（本用例不带 GUI）
    let injection = test_tools_injection(|_| true);

    // 整帧观测句柄（render-oracle）：屏幕断言以最终格子为准。
    let frame = FrameOracle::new(100, 30);
    let app = EmbeddedApp::spawn(EmbedConfig {
        pi_bin: std::env::var("PI_BIN").ok(),
        cols: 100,
        rows: 30,
        tools: Some(injection),
        frame: Some(frame.clone()),
        ..Default::default()
    })
    .expect("embed spawn（真实 pi）");

    // 1) 让模型调用 test_wait
    app.inject_text("必须调用 test_wait 工具，text 参数填“等确认”，feedback 填“已确认”。只做这一件事，不要解释。");
    app.inject_key(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Enter,
        crossterm::event::KeyModifiers::NONE,
    ));

    // 2) 等待状态出现（桥回包前落盘 → App 四确定点重读）
    let wait = loop {
        if let Some(w) = app.is_wait() {
            break w;
        }
        assert!(app.is_running(), "pi 会话已退出");
        assert!(
            Instant::now() < deadline_of(Duration::from_secs(240)),
            "等待状态未出现（模型未调用 test_wait？）"
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(wait.tool, TEST_WAIT, "等待由 test_wait 触发");
    assert_eq!(wait.status, WaitStatus::Waiting);
    assert_eq!(wait.payload["text"], "等确认", "载荷带回框文本");
    assert_eq!(wait.payload["feedback"], "已确认", "载荷带回反馈正文");

    // 3) 业务交付（与关框同一入口）
    let outcome = app.deliver(&wait.wait_id, "已确认").expect("交付成功");
    assert!(
        matches!(
            outcome,
            pi_shell_rs::wait::DeliverOutcome::Handled
                | pi_shell_rs::wait::DeliverOutcome::Started
                | pi_shell_rs::wait::DeliverOutcome::Queued
        ),
        "交付结果应为三态之一: {outcome:?}"
    );
    assert!(app.is_wait().is_none(), "交付后等待清除");
    // 伴生文件已删（幂等：二次交付应被校验拒绝）
    let err = app.deliver(&wait.wait_id, "再来一次").unwrap_err();
    assert!(err.contains("未处于等待"), "连续交付只生效一次: {err}");

    // 4) 注入进入会话，模型继续生成——断言取**整帧格子**（最终屏幕），
    //    不再把绘制流剥转义拼成文本（那只是绘制顺序）。
    let mut seen = String::new();
    let want = format!("[反馈{}]", wait.wait_id);
    let deadline = deadline_of(Duration::from_secs(120));
    loop {
        if frame_hit(&frame, &want) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "会话中未见反馈注入: {}",
            frame.text()
        );
        let chunk = app.take_ansi();
        seen.push_str(&String::from_utf8_lossy(&chunk));
        std::thread::sleep(Duration::from_millis(300));
    }

    // 反馈之后应有新增输出（模型继续生成，而非到此为止）
    let base = seen.len();
    let deadline = deadline_of(Duration::from_secs(90));
    loop {
        let chunk = app.take_ansi();
        seen.push_str(&String::from_utf8_lossy(&chunk));
        if seen.len() > base {
            break;
        }
        assert!(Instant::now() < deadline, "反馈后模型未继续生成");
        std::thread::sleep(Duration::from_millis(300));
    }

    app.shutdown();
}

/// 由相对时长构造绝对截止时刻。
///
/// 输入: d — 相对时长；输出: `Instant::now() + d`
fn deadline_of(d: Duration) -> Instant {
    Instant::now() + d
}

/// 按**整帧格子**判定屏幕是否出现目标文本。
///
/// 功能: 取观测句柄的当前完整屏幕（逐格重建的最终画面），逐行取文本后
///       去掉空白再比对——按格重绘时空格常被光标定位吞并，故忽略空白差异；
///       与被替换的「绘制流剥转义拼接」不同，这里的行序就是屏幕行序，
///       滚动、覆盖、重绘都以最终格子为准；
/// 输入: frame — 整帧观测句柄；needle — 目标文本；
/// 输出: 任一行命中即 `true`
fn frame_hit(frame: &FrameOracle, needle: &str) -> bool {
    let flat = |s: &str| -> String { s.chars().filter(|c| !c.is_whitespace()).collect() };
    let target = flat(needle);
    if target.is_empty() {
        return true;
    }
    frame.rows().iter().map(|r| flat(r)).collect::<String>().contains(&target)
}

/// 离线 → 启动 → 交付（链路 B 核心）：等待跨进程存活，重启恢复后照常交付。
#[test]
#[ignore = "需要真实 pi + 已登录模型"]
fn live_wait_survives_restart_then_delivers() {
    // 整帧观测句柄：两段会话先后各挂一次，观测方始终读同一句柄。
    let frame = FrameOracle::new(100, 30);
    // 第一段：起会话 → 模型进等待 → 关闭（不交付，等待文件保留）
    let app = EmbeddedApp::spawn(EmbedConfig {
        pi_bin: std::env::var("PI_BIN").ok(),
        cols: 100,
        rows: 30,
        tools: Some(test_tools_injection(|_| true)),
        frame: Some(frame.clone()),
        ..Default::default()
    })
    .expect("embed spawn（真实 pi）");
    app.inject_text("必须调用 test_wait 工具，text 参数填“重启前”，feedback 填“重启后反馈”。只做这一件事，不要解释。");
    app.inject_key(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Enter,
        crossterm::event::KeyModifiers::NONE,
    ));
    let before = loop {
        if let Some(w) = app.is_wait() {
            break w;
        }
        assert!(app.is_running(), "pi 会话已退出");
        assert!(
            Instant::now() < deadline_of(Duration::from_secs(240)),
            "等待状态未出现"
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    app.shutdown(); // 离线：等待文件保留（伴生文件与会话同存）
    assert_eq!(before.tool, TEST_WAIT);

    // 第二段：--continue 回到同一会话 → 等待应恢复
    let app2 = EmbeddedApp::spawn(EmbedConfig {
        pi_bin: std::env::var("PI_BIN").ok(),
        pi_args: vec!["--continue".to_string()],
        cols: 100,
        rows: 30,
        tools: Some(test_tools_injection(|_| true)),
        frame: Some(frame.clone()),
        ..Default::default()
    })
    .expect("respawn --continue");
    let restored = loop {
        if let Some(w) = app2.is_wait() {
            break w;
        }
        assert!(app2.is_running(), "重启后 pi 会话已退出");
        assert!(
            Instant::now() < deadline_of(Duration::from_secs(120)),
            "重启后等待未恢复"
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(
        restored.wait_id, before.wait_id,
        "重启恢复的是同一个等待"
    );
    assert_eq!(restored.payload["text"], "重启前", "载荷跨进程存活");

    // 交付照常
    app2
        .deliver(&restored.wait_id, "重启后反馈")
        .expect("重启后交付成功");
    assert!(app2.is_wait().is_none(), "交付后等待清除");

    // 注入进入会话：同样按整帧格子断言（最终屏幕，非绘制流）
    let want = format!("[反馈{}]", restored.wait_id);
    let deadline = deadline_of(Duration::from_secs(120));
    loop {
        if frame_hit(&frame, &want) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "重启后会话中未见反馈注入: {}",
            frame.text()
        );
        let _ = app2.take_ansi();
        std::thread::sleep(Duration::from_millis(300));
    }

    app2.shutdown();
}
