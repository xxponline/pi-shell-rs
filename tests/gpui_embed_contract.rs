//! 依赖方形态的 GPUI 集成测试（spec: embedder-contract「受支持嵌入用法由本仓定义并可测」）。
//!
//! 本文件位于 `tests/`——库以**依赖方形态**编译（`cfg(test)` 恒为 false），
//! 正是历史缺陷发生的构建形态。路径照本仓成文的受支持嵌入用法：
//! 数据面句柄外持 → 宿主构造入口装配 → 恢复注入 → 显式推进 → 输入与命令发出。
//! 全程不调用任何"放弃确定性调度"类开关（不用 `allow_parking`）。
#![cfg(feature = "gpui-support")]

use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AppContext, Bounds, Point, TestAppContext, WindowBounds, WindowOptions, px, size,
};
use pi_shell_rs::gpui_agent::actor::RpcSession;
use pi_shell_rs::gpui_agent::terminal::{GPUIAgentTerminal, SinkMode};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// 写一个把入站行落盘的假 pi：每行回 `success`，`get_state` 回空 data。
///
/// 功能: 落盘可执行 shell 脚本并 chmod 755；
/// 输入: name — 目录区分名；
/// 输出: (脚本绝对路径, 命令日志路径)。
fn write_recording_stub(name: &str) -> (String, PathBuf) {
    let dir = std::env::temp_dir().join(format!("pi-shell-embed-{name}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let log = dir.join("commands.log");
    let body = format!(
        r#"#!/bin/sh
LOG='{log}'
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$LOG"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
done
"#,
        log = log.display()
    );
    let path = dir.join("fake-pi.sh");
    fs::write(&path, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    (path.to_string_lossy().into_owned(), log)
}

/// 轮询命令日志直到出现子串（假 pi 异步落盘；每次先推进前台任务）。
///
/// 功能: `run_until_parked` + 20ms 睡眠循环读日志；
/// 输入: cx — 测试上下文；log — 日志路径；needle — 待出现子串；ms — 超时；
/// 输出: true = 命中；false = 超时。
fn wait_log(cx: &mut TestAppContext, log: &Path, needle: &str, ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(ms);
    loop {
        cx.run_until_parked();
        if fs::read_to_string(log).is_ok_and(|t| t.contains(needle)) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 以宿主形态装配 → 恢复注入 → 显式推进 → 输入提交发出 prompt。
///
/// 功能: 走本仓成文的受支持嵌入用法全链路；断言历史重建条数与命令落盘；
/// 输入: 测试上下文（假 pi 提供会话，会话由测试外持、不移交所有权）；
/// 输出: 断言通过；不使用任何"放弃确定性调度"开关。
#[gpui_kit::test]
fn dependent_form_restore_then_prompt_reaches_core(cx: &mut TestAppContext) {
    let (path, log) = write_recording_stub("embed-contract");

    // 1) 数据面句柄外持：会话留在测试侧，只取三件可复制值。
    let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
    let actor = session.actor_ref();
    let commander = session.command_sender();
    let probe = session.probe.clone();

    cx.update(gpui_kit::init);
    let (handle, term) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(800.), px(600.)),
                })),
                ..Default::default()
            },
            cx,
            |window, cx| {
                let terminal = cx.new(|cx| {
                    GPUIAgentTerminal::from_parts_with_sink(
                        actor,
                        commander,
                        probe,
                        SinkMode::Manual,
                        window,
                        cx,
                    )
                });
                terminal.read(cx).input_focus().focus(window, cx);
                terminal
            },
        )
        .expect("open test window")
    });
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render frame");
    cx.run_until_parked();

    // 2) 恢复注入：整体重建并幂等。
    let data = serde_json::json!({"messages": [
        {"role":"user","content":[{"type":"text","text":"q-embed"}]},
        {"role":"assistant","content":[{"type":"text","text":"a-embed"}]}
    ]});
    cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&data, cx)));
    cx.run_until_parked();
    cx.update(|cx| {
        let entries = term.read(cx).state().session().entries().len();
        assert_eq!(entries, 2, "恢复注入应重建 2 条历史");
    });
    cx.update(|cx| term.update(cx, |term, cx| term.restore_messages(&data, cx)));
    cx.run_until_parked();
    cx.update(|cx| {
        let entries = term.read(cx).state().session().entries().len();
        assert_eq!(entries, 2, "二次注入幂等：不重复");
    });

    // 3) 显式推进（依赖方形态可用的公开入口；无后台唤醒）。
    cx.update(|cx| term.update(cx, |term, cx| term.advance(cx)));
    cx.run_until_parked();

    // 4) 输入与命令发出：消息体经 prompt 落盘到假 pi。
    cx.update_window(handle, |_, window, cx| {
        window.input("hello from embed", cx);
        window.press("enter", cx);
    })
    .expect("submit");
    assert!(
        wait_log(cx, &log, r#""type":"prompt""#, 5_000),
        "prompt 应落盘: log={:?}",
        fs::read_to_string(&log).unwrap_or_default()
    );
    let logged = fs::read_to_string(&log).unwrap_or_default();
    let line = logged
        .lines()
        .find(|l| l.contains("hello from embed"))
        .unwrap_or_default();
    assert!(
        line.contains(r#""type":"prompt""#),
        "消息体应经 prompt 发出: {line}"
    );
    assert!(
        !line.contains("streamingBehavior"),
        "空闲提交不应带 steer: {line}"
    );

    // 5) 会话外持：关闭窗口释放组件后，会话仍归测试侧存活（宿主形态不接管
    //    会话所有权）；若此处被误改为接管形态，进程会被回收而断言变红。
    let _ = cx.update_window(handle, |_, window, _| window.remove_window());
    cx.run_until_parked();
    drop(term);
    assert!(
        session.liveness().process_alive(),
        "宿主形态组件释放后会话应存活（会话生死归调用方）"
    );
}

/// 接管路径（6.1 默认）：组件释放即回收会话——与宿主路径相反的会话所有权。
///
/// 功能: `new_with_sink` 构造（会话按值移交组件）→ 关窗释放组件 → 轮询存活位；
/// 输入: 无（假 pi 由 [`write_recording_stub`] 提供）；
/// 输出: 断言通过（组件释放后进程存活位在有限时间内翻假）；超时则失败
#[gpui_kit::test]
fn takeover_form_component_release_recycles_session(cx: &mut TestAppContext) {
    let (path, _log) = write_recording_stub("takeover");
    let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
    let liveness = session.liveness();

    cx.update(gpui_kit::init);
    let (handle, term) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(800.), px(600.)),
                })),
                ..Default::default()
            },
            cx,
            |window, cx| {
                let terminal = cx.new(|cx| {
                    GPUIAgentTerminal::new_with_sink(session, SinkMode::Manual, window, cx)
                });
                terminal.read(cx).input_focus().focus(window, cx);
                terminal
            },
        )
        .expect("open test window")
    });
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render frame");
    cx.run_until_parked();

    // 释放组件：关窗 + 丢实体句柄 → 接管形态的会话所有权随之回收。
    let _ = cx.update_window(handle, |_, window, _| window.remove_window());
    drop(term);
    cx.run_until_parked();

    // 逐轮推进执行器并复查：实体释放与子进程回收都可能落在延迟任务里，
    // 只 sleep 不推进 App 会漏掉它们。
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        cx.update(|_| {});
        cx.run_until_parked();
        if !liveness.process_alive() {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !liveness.process_alive(),
        "接管形态组件释放后应由组件回收会话"
    );
}

/// 宿主路径（6.1）：组件释放后会话存活，且**可再次挂载**到同一会话。
///
/// 功能: `from_parts_with_sink` 挂载 → 关窗释放 → 断言会话仍活 → 用同一会话
///       再挂一个组件并渲染 → 断言可用；最后由测试（宿主）回收；
/// 输入: 无（假 pi 由 [`write_recording_stub`] 提供）；
/// 输出: 断言通过（释放后存活 + 重挂渲染出历史内容）
#[gpui_kit::test]
fn host_form_release_allows_remount(cx: &mut TestAppContext) {
    let (path, _log) = write_recording_stub("remount");
    let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");
    let liveness = session.liveness();

    cx.update(gpui_kit::init);
    let (handle, term) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(800.), px(600.)),
                })),
                ..Default::default()
            },
            cx,
            |window, cx| {
                let terminal = cx.new(|cx| {
                    GPUIAgentTerminal::from_parts_with_sink(
                        session.actor_ref(),
                        session.command_sender(),
                        session.probe.clone(),
                        SinkMode::Manual,
                        window,
                        cx,
                    )
                });
                terminal.read(cx).input_focus().focus(window, cx);
                terminal
            },
        )
        .expect("open test window")
    });
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render frame");
    cx.run_until_parked();

    // 释放第一个组件：宿主形态不接管会话。
    let _ = cx.update_window(handle, |_, window, _| window.remove_window());
    drop(term);
    cx.run_until_parked();
    assert!(
        liveness.process_alive(),
        "宿主形态组件释放后会话应存活"
    );

    // 再次挂载：同一会话 → 新组件渲染历史（先注入历史，再验证渲染）。
    let history = serde_json::json!({"messages": [
        {"role":"user","content":[{"type":"text","text":"q-remount"}]},
        {"role":"assistant","content":[{"type":"text","text":"a-remount"}]}
    ]});
    let (handle2, term2) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(800.), px(600.)),
                })),
                ..Default::default()
            },
            cx,
            |window, cx| {
                let terminal = cx.new(|cx| {
                    GPUIAgentTerminal::from_parts_with_sink(
                        session.actor_ref(),
                        session.command_sender(),
                        session.probe.clone(),
                        SinkMode::Manual,
                        window,
                        cx,
                    )
                });
                terminal.read(cx).input_focus().focus(window, cx);
                terminal
            },
        )
        .expect("open remount window")
    });
    cx.update(|cx| term2.update(cx, |term, cx| term.restore_messages(&history, cx)));
    cx.update_window(handle2, |_, window, cx| window.render_frame(cx))
        .expect("render remount frame");
    cx.run_until_parked();
    cx.update(|cx| {
        let entries = term2.read(cx).state().session().entries().len();
        assert_eq!(entries, 2, "重挂组件应能接收同一会话的历史");
    });

    // 收尾：宿主（测试）回收会话。
    let _ = cx.update_window(handle2, |_, window, _| window.remove_window());
    drop(term2);
    session.shutdown();
    cx.run_until_parked();
}

/// 宿主路径（6.1）：会话被**外部**关闭时，组件呈现断开态。
///
/// 功能: 宿主形态挂载 → 宿主 `session.shutdown()`（组件不持有会话，只能由
///       外部关）→ 推进后断言组件 `is_closed()` 置位（渲染面显示断开态）；
/// 输入: 无（假 pi 由 [`write_recording_stub`] 提供）；
/// 输出: 断言通过（外部关闭 → 组件断开态）
#[gpui_kit::test]
fn host_form_external_close_shows_disconnected_state(cx: &mut TestAppContext) {
    let (path, _log) = write_recording_stub("ext-close");
    let session = RpcSession::spawn(&path, &[], None).expect("spawn 应成功");

    cx.update(gpui_kit::init);
    let (handle, term) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(800.), px(600.)),
                })),
                ..Default::default()
            },
            cx,
            |window, cx| {
                let terminal = cx.new(|cx| {
                    GPUIAgentTerminal::from_parts_with_sink(
                        session.actor_ref(),
                        session.command_sender(),
                        session.probe.clone(),
                        SinkMode::Manual,
                        window,
                        cx,
                    )
                });
                terminal.read(cx).input_focus().focus(window, cx);
                terminal
            },
        )
        .expect("open test window")
    });
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render frame");
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(
            !term.read(cx).is_closed(),
            "挂载后连接应仍在（未断开）"
        );
    });

    // 外部关闭：宿主侧 shutdown → 补发 Closed 经 actor 订阅进组件接收端，
    // 显式推进（依赖方测试的确定性入口）后置断开态。
    session.shutdown();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        cx.update(|cx| term.update(cx, |term, cx| term.advance(cx)));
        cx.run_until_parked();
        let closed = cx.update(|cx| term.read(cx).is_closed());
        if closed {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let closed = cx.update(|cx| term.read(cx).is_closed());
    assert!(closed, "宿主外部关闭后组件应呈现断开态");

    let _ = cx.update_window(handle, |_, window, _| window.remove_window());
    drop(term);
    cx.run_until_parked();
}
