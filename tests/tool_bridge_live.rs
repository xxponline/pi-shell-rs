//! 真实链路冒烟（默认 `#[ignore]`）：桥 + 真实 pi + 真实模型。
//!
//! 需要：`pi` 在 PATH（或 `PI_BIN`）、已完成登录、默认模型可用。会真实调用一次
//! 模型，故不随 `cargo test` 运行：
//!
//! ```bash
//! cargo test --test tool_bridge_live -- --ignored --nocapture
//! ```
//!
//! 验证内容（tool-bridge spec：清单进入模型可见面 / 执行路由 / 结果回传）：
//! 1. pi 加载 `bridge.ts` 并取走清单（host 侧 manifest_served）
//! 2. 模型请求里出现注入工具 → 模型真的调用它
//! 3. 宿主 executor 收到调用与参数
//! 4. 结果（宿主返回的文本）回到会话，assistant 继续

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pi_shell_rs::rpc::bridge::{
    BridgeConfig, ToolExecResult, ToolInjection, ToolSpec, prepare_launch,
    write_extension_file,
};
use pi_shell_rs::rpc::{ResponsePolicy, RpcClient};
use serde_json::json;

/// 全链路：模型调用宿主注入的工具并把结果写进会话。
#[test]
#[ignore = "需要真实 pi + 已登录模型"]
fn live_model_calls_injected_tool() {
    let calls: Arc<Mutex<Vec<(String, serde_json::Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = calls.clone();

    let injection = ToolInjection {
        tools: vec![ToolSpec {
            name: "host_echo".to_string(),
            label: Some("宿主回显".to_string()),
            description: "回显宿主侧收到的文本，用于验证宿主工具注入链路。".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {"text": {"type": "string", "description": "要回显的文本"}},
                "required": ["text"],
                "additionalProperties": false
            }),
            prompt_snippet: Some("host_echo(text): 回显文本（宿主工具自检）".to_string()),
            prompt_guidelines: None,
        }],
        executor: Arc::new(move |name, args| {
            sink.lock().unwrap().push((name.to_string(), args.clone()));
            ToolExecResult::ok("host-echo-ok")
        }),
    };

    let launch = prepare_launch(injection, BridgeConfig::default()).expect("起桥");
    let binary = pi_shell_rs::rpc::resolve_binary();
    let client = RpcClient::spawn_with(&binary, &launch.args, None, &launch.env)
        .expect("spawn 真实 pi（带 -e 与桥 env）");

    client
        .send_command(
            json!({"type": "get_state"}),
            Duration::from_secs(30),
            ResponsePolicy::RequireSuccess,
        )
        .expect("探活");

    // 1) 扩展加载并取走清单
    let deadline = Instant::now() + Duration::from_secs(30);
    while !launch.server.manifest_served() {
        assert!(Instant::now() < deadline, "pi 未取走清单（扩展未加载？）");
        std::thread::sleep(Duration::from_millis(50));
    }

    // 2) 让模型调用注入工具
    client
        .send_command(
            json!({
                "type": "prompt",
                "message": "必须调用 host_echo 工具，text 参数填 live-check。只做这一件事，不要解释。"
            }),
            Duration::from_secs(60),
            ResponsePolicy::RequireSuccess,
        )
        .expect("prompt 被接受");

    // 3) 等宿主 executor 收到调用
    let deadline = Instant::now() + Duration::from_secs(240);
    loop {
        if !calls.lock().unwrap().is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "模型未调用注入工具（或用例超时）");
        std::thread::sleep(Duration::from_millis(100));
    }
    let got = calls.lock().unwrap().clone();
    assert_eq!(got[0].0, "host_echo", "工具名应原样到达宿主");
    assert_eq!(
        got[0].1.get("text").and_then(|v| v.as_str()),
        Some("live-check"),
        "参数应原样到达宿主: {:?}",
        got[0].1
    );

    // 4) 结果回到会话：消息里应出现宿主返回的文本
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut found = false;
    while Instant::now() < deadline {
        if let Ok(data) = client.send_command(
            json!({"type": "get_messages"}),
            Duration::from_secs(15),
            ResponsePolicy::RequireSuccess,
        ) && data.to_string().contains("host-echo-ok")
        {
            found = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    assert!(found, "宿主返回的结果必须进入会话（get_messages 未见 host-echo-ok）");

    client.shutdown();
    let _ = std::fs::remove_file(&launch.args[1]);
}

/// 降级冒烟：带 `-e bridge.ts` 但桥不存在 → pi 启动照常、会话可用。
///
/// 对应 spec「握手超时静默降级并记警告」的 pi 侧一半（宿主侧告警见 bridge 单测）。
/// 输入: 无（读 PATH/PI_BIN 与登录态）
/// 输出: 无返回值；断言 get_state 探活成功（扩展连不上不得拖垮启动）
#[test]
#[ignore = "需要真实 pi"]
fn unreachable_bridge_does_not_block_startup() {
    let ext = write_extension_file().expect("写扩展文件");
    // 127.0.0.1:1 上没有监听：连接会被拒绝。
    let env = vec![
        (
            "PI_SHELL_TOOL_BRIDGE_ADDR".to_string(),
            "127.0.0.1:1".to_string(),
        ),
        ("PI_SHELL_TOOL_BRIDGE_TOKEN".to_string(), "x".to_string()),
    ];
    let args = vec!["-e".to_string(), ext.to_string_lossy().into_owned()];
    let binary = pi_shell_rs::rpc::resolve_binary();
    let client = RpcClient::spawn_with(&binary, &args, None, &env).expect("spawn 真实 pi");

    let state = client
        .send_command(
            json!({"type": "get_state"}),
            Duration::from_secs(30),
            ResponsePolicy::RequireSuccess,
        )
        .expect("扩展连不上桥时，pi 启动与探活必须照常");
    assert!(
        state.get("model").is_some() || state.get("sessionFile").is_some(),
        "get_state 应返回正常会话信息: {state}"
    );

    client.shutdown();
    let _ = std::fs::remove_file(&ext);
}

/// change reload-pi-resources-via-extension 3.1（spec：/reload 后注入工具可用）：
/// 经信任扩展的 reload 命令驱动 pi 侧重载后，桥接扩展必须重连、重新取清单
/// （`manifest_served_count` 递增）、会话不中断，且重载后注入工具仍可被模型调用。
///
/// 输入: 无（读 PATH/PI_BIN 与登录态；真实模型一次）
/// 输出: 无返回值；断言握手计数递增 + get_state 照常 + executor 收到重载后的调用
#[test]
#[ignore = "需要真实 pi + 已登录模型"]
fn reload_reconnects_bridge_and_reregisters_tools() {
    let calls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = calls.clone();
    let injection = ToolInjection {
        tools: vec![ToolSpec {
            name: "host_echo".to_string(),
            label: Some("宿主回显".to_string()),
            description: "回显宿主侧收到的文本，用于验证重载后工具链路恢复。".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {"text": {"type": "string", "description": "要回显的文本"}},
                "required": ["text"],
                "additionalProperties": false
            }),
            prompt_snippet: Some("host_echo(text): 回显文本（重载后工具自检）".to_string()),
            prompt_guidelines: None,
        }],
        executor: Arc::new(move |name, _args| {
            sink.lock().unwrap().push(name.to_string());
            ToolExecResult::ok("post-reload-ok")
        }),
    };

    let launch = prepare_launch(injection, BridgeConfig::default()).expect("起桥");
    // 信任扩展 = reload 命令宿主（change D2）：与桥扩展同为 CLI -e，可共存
    let trust_args = pi_shell_rs::rpc::trust::launch_args().expect("写信任扩展");
    let trust_path = trust_args[1].clone();
    let mut args = launch.args.clone();
    args.extend(trust_args);
    let binary = pi_shell_rs::rpc::resolve_binary();
    let client = RpcClient::spawn_with(&binary, &args, None, &launch.env)
        .expect("spawn 真实 pi（带桥 + 信任扩展）");

    client
        .send_command(
            json!({"type": "get_state"}),
            Duration::from_secs(30),
            ResponsePolicy::RequireSuccess,
        )
        .expect("探活");

    // 首次握手：桥接扩展加载并取走清单
    let deadline = Instant::now() + Duration::from_secs(30);
    while launch.server.manifest_served_count() < 1 {
        assert!(Instant::now() < deadline, "桥接扩展应完成首次握手");
        std::thread::sleep(Duration::from_millis(50));
    }
    let before = launch.server.manifest_served_count();

    // 驱动 pi 侧重载（prompt 直发，不经壳侧守卫）
    let resp = client
        .send_command(
            json!({"type": "prompt", "message": "/reload"}),
            Duration::from_secs(60),
            ResponsePolicy::RequireSuccess,
        )
        .expect("prompt /reload 应被接受");
    assert_eq!(
        resp.get("disposition").and_then(|d| d.as_str()),
        Some("handled"),
        "reload 命令应由扩展处理: {resp}"
    );

    // 重连 + 重注册：旧连接断开、新扩展实例重新取清单（计数递增）
    let deadline = Instant::now() + Duration::from_secs(30);
    while launch.server.manifest_served_count() <= before {
        assert!(
            Instant::now() < deadline,
            "重载后桥接扩展应重连并重新取清单（before={before}）"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // 会话不中断：重载后探活照常
    let state = client
        .send_command(
            json!({"type": "get_state"}),
            Duration::from_secs(30),
            ResponsePolicy::RequireSuccess,
        )
        .expect("重载后 get_state 必须照常");
    assert!(
        state.get("sessionFile").is_some() || state.get("model").is_some(),
        "重载后会话信息应正常: {state}"
    );

    // 重载后注入工具仍可被模型调用（executor 收到调用）
    client
        .send_command(
            json!({
                "type": "prompt",
                "message": "必须调用 host_echo 工具，text 参数填 reload-check。只做这一件事，不要解释。"
            }),
            Duration::from_secs(60),
            ResponsePolicy::RequireSuccess,
        )
        .expect("prompt 被接受");
    let deadline = Instant::now() + Duration::from_secs(240);
    while calls.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "重载后模型应仍能调用注入工具");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(calls.lock().unwrap()[0], "host_echo", "工具名应原样到达宿主");

    client.shutdown();
    let _ = std::fs::remove_file(&launch.args[1]);
    let _ = std::fs::remove_file(&trust_path);
}

/// change reload-pi-resources-via-extension（tool-bridge delta 场景「工具调用
/// 在途时拒绝重载」）：模型回合进行中（工具调用在途、executor 阻塞）发
/// `prompt "/reload"`——pi 侧 `ctx.reload()` 流式守卫拒绝重载（握手计数不变），
/// 命令仍回 handled；放行后在途调用正常完成返回模型、会话不中断。
///
/// 输入: 无（读 PATH/PI_BIN 与登录态；真实模型一次）
/// 输出: 无返回值；断言重载被拒（不重连）+ 在途调用结果进入会话
#[test]
#[ignore = "需要真实 pi + 已登录模型"]
fn reload_is_refused_while_tool_call_in_flight() {
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let gate_rx = Arc::new(Mutex::new(gate_rx));
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let injection = ToolInjection {
        tools: vec![ToolSpec {
            name: "host_echo".to_string(),
            label: Some("宿主回显".to_string()),
            description: "回显宿主侧收到的文本，阻塞至测试放行以维持在途调用。".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {"text": {"type": "string", "description": "要回显的文本"}},
                "required": ["text"],
                "additionalProperties": false
            }),
            prompt_snippet: Some("host_echo(text): 回显文本".to_string()),
            prompt_guidelines: None,
        }],
        executor: Arc::new(move |_name, _args| {
            let _ = entered_tx.send(());
            let _ = gate_rx.lock().unwrap().recv();
            ToolExecResult::ok("inflight-ok")
        }),
    };

    let launch = prepare_launch(injection, BridgeConfig::default()).expect("起桥");
    let trust_args = pi_shell_rs::rpc::trust::launch_args().expect("写信任扩展");
    let trust_path = trust_args[1].clone();
    let mut args = launch.args.clone();
    args.extend(trust_args);
    let binary = pi_shell_rs::rpc::resolve_binary();
    let client = RpcClient::spawn_with(&binary, &args, None, &launch.env)
        .expect("spawn 真实 pi");

    client
        .send_command(
            json!({"type": "get_state"}),
            Duration::from_secs(30),
            ResponsePolicy::RequireSuccess,
        )
        .expect("探活");
    let deadline = Instant::now() + Duration::from_secs(30);
    while launch.server.manifest_served_count() < 1 {
        assert!(Instant::now() < deadline, "桥接扩展应完成首次握手");
        std::thread::sleep(Duration::from_millis(50));
    }
    let before = launch.server.manifest_served_count();

    // 模型回合：调用注入工具，executor 阻塞 → 调用在途、回合 streaming
    client
        .send_command(
            json!({
                "type": "prompt",
                "message": "必须调用 host_echo 工具，text 参数填 gate-check。只做这一件事，不要解释。"
            }),
            Duration::from_secs(60),
            ResponsePolicy::RequireSuccess,
        )
        .expect("prompt 被接受");
    entered_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("executor 应收到来自模型的在途调用");

    // 在途期间触发 /reload：pi 侧流式守卫拒绝重载（不重连），命令仍 handled
    let resp = client
        .send_command(
            json!({"type": "prompt", "message": "/reload"}),
            Duration::from_secs(30),
            ResponsePolicy::RequireSuccess,
        )
        .expect("prompt /reload 应被接受");
    assert_eq!(
        resp.get("disposition").and_then(|d| d.as_str()),
        Some("handled"),
        "reload 命令由扩展处理: {resp}"
    );
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        launch.server.manifest_served_count(),
        before,
        "流式中重载必须被拒（不得重连）"
    );

    // 放行：在途调用完成并返回模型，会话不中断
    gate_tx.send(()).expect("放行 executor");
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut found = false;
    while Instant::now() < deadline {
        if let Ok(data) = client.send_command(
            json!({"type": "get_messages"}),
            Duration::from_secs(15),
            ResponsePolicy::RequireSuccess,
        ) && data.to_string().contains("inflight-ok")
        {
            found = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    assert!(found, "在途调用结果必须回到会话（get_messages 未见 inflight-ok）");

    client.shutdown();
    let _ = std::fs::remove_file(&launch.args[1]);
    let _ = std::fs::remove_file(&trust_path);
}
