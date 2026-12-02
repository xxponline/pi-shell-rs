# Tasks

## 1. 桥协议类型与 codec（宿主侧协议纯逻辑）

- [x] 1.1 在 `src/rpc/bridge.rs` 定义协议类型：`ToolSpec`（name/label/
     description/parameters/promptSnippet/promptGuidelines）、manifest/call/
     result 三对消息、错误应答；验证：单测覆盖序列化/反序列化往返与
     `parameters` 作为 `serde_json::Value` 的透传（`cargo test` 对应用例绿）。
- [x] 1.2 实现 JSONL 读写与按方法名字符串路由（未知方法名返回显式错误应答
     而非断连）；验证：单测覆盖一帧多方法交错、未知方法名、畸形行不崩溃
     （`cargo test` 绿）。
- [x] 1.3 实现内置工具名黑名单校验（名单从 `ref/pi` 源码导出并注释版本
     来源，含 `mcp__` 前缀保留）；验证：单测覆盖 `bash` 同名被拒、
     `mcp__x` 被拒、普通名通过（`cargo test` 绿）。

## 2. 桥服务端（监听、鉴权、握手、路由）

- [x] 2.1 实现桥服务端：`127.0.0.1:0` 监听、随机 token 生成与校验、
     连接后按序处理 manifest 请求（返回清单）与 call 请求（路由到
     executor）；验证：单测用本地 TCP 客户端驱动——正确 token 取到清单、
     错误 token 被拒、call 收到 executor 结果（`cargo test` 绿）。
- [x] 2.2 实现握手超时任务：spawn 后 5s 计时、收到合法 manifest 即取消，
     超时经宿主现有 `eprintln!` 日志输出「扩展未连接，注入工具将缺席」
     警告且不阻断启动；验证：单测（短超时常量注入）覆盖超时告警触发与
     握手成功后不告警（`cargo test` 绿）。
- [x] 2.3 实现运行期断链语义：连接 EOF/写失败时释放在途调用（返回失败
     结果）、后续调用快速失败不挂死；验证：单测覆盖客户端中途断开时
     executor 返回路径（`cargo test` 绿）。
- [x] 2.4 每个 call 独立线程执行 executor（并发调用不被慢调用串行卡住）；
     验证：单测用两个阻塞 executor 并发证明互不等待（`cargo test` 绿）。

## 3. 桥接扩展 `bridge.ts`（pi 侧固定管子）

- [x] 3.1 编写 `bridge-extension/bridge.ts`：读 env（地址+token）→ 连接 → 鉴权 →
     请求 manifest → 逐条 `registerTool`（execute 内转发 call、回传
     result/isError，EOF/失败映射为 `isError`）；验证：`bun build` + 假宿主端到端
     跑通（已记录），且文件不含任何具体工具知识（人工核查
     + 评审记录）。
- [x] 3.2 `include_str!("../../bridge-extension/bridge.ts")` 编入宿主并实现
     启动时写临时文件（路径按 spawn 唯一：pid + 序号）；验证：单测覆盖
     写出内容与源文件逐字节一致、两次 spawn 路径不同、同一次 spawn 内
     路径恒定（`cargo test` 绿）。

## 4. spawn 注入点（env 与 `-e` 装配）

- [x] 4.1 扩展 `Transport::spawn_rpc_in` / `RpcClient` 支持注入子进程
     env（不破坏现有签名与探针用法）；验证：既有 `rpc` 模块测试全绿，
     新增用例断言 env 传入子进程（`cargo test` 绿）。
- [x] 4.2 在应用 spawn 路径组装注入：起桥服务 → 生成 token → env
     （addr+token）+ `["-e", 临时文件]` 附加到启动参数；验证：集成测试
     （fake pi 脚本读取 env 与 argv 断言）覆盖两者的出现与内容边界
     （`cargo test` 绿）。

## 5. 注入接口与 standalone 测试工具

- [x] 5.1 `EmbedConfig` 新增 `tools: Option<ToolInjection>`（清单 + 同步
     阻塞 executor 闭包，`Send + Sync`），默认 `None` = 不注入；验证：
     单测覆盖默认路径不启动桥副作用、注入路径清单送达（`cargo test` 绿）。
- [x] 5.2 standalone 零注入回归：`App::run()` 不引桥（无 `-e`/env/监听），
     注入只经 `EmbedConfig.tools`；验证：单测覆盖 `EmbedConfig` 默认值下
     子进程 argv 只有 `--mode rpc` 且桥 env 为空（`cargo test` 绿），
     并人工核查 `run()` 内无桥相关调用。
- [x] 5.3 embed 模式槽位验证：上游提供 `ToolInjection` 时替换内置清单；
     验证：单测覆盖 `EmbedConfig.tools` 提供后桥收到的是上游清单
     （`cargo test` 绿）。
- [x] 5.4 standalone GPUI 窗口注入 `test_msgbox`（窗口层，不入核心）：
     `RpcSession::spawn_with_env` + 窗口装配（起桥 → `-e` → env）+ 弹框
     浮层（Enter/Esc 关闭）+ 跨线程泵（桥线程 → UI 线程，阻塞不占 UI）；
     验证：`cargo test --features gpui-support --lib` 覆盖清单/阻塞/未就绪
     快速失败/幂等关闭（绿），`cargo run --features gpui-support --bin
     pi-shell-gpui` 启动 12s 且 stderr 无「握手超时」告警。

## 6. 端到端冒烟与回归

- [x] 6.1 全链路冒烟：注入清单 → pi 取到清单并声明给模型 → 模型调用 →
     宿主 executor 收到调用 → 结果回传进入会话；验证：`tests/tool_bridge_live.rs`
     的真实模型用例（ignored，需登录）实测 7.7s 通过；GPUI 窗口侧另按
     `Docs/tui-usage.md` 手工点一遍消息框。
- [x] 6.2 降级冒烟：带 `bridge.ts` 但不启动桥（手动杀监听）→ 启动照常、
     宿主日志出现握手超时警告、会话无注入工具；验证：手动执行并核对
     日志输出。
- [x] 6.3 冲突冒烟：清单注入名为 `bash` 的工具 → 被拒并记日志、内置
     `bash` 正常；验证：手动执行（或复用 1.3 单测 + 2.1 集成断言）。
- [x] 6.4 全量质量门禁：`cargo test` 全绿、`cargo clippy --all-targets`
     零告警、`openspec validate add-tool-bridge --strict` 通过；验证：
     三条命令输出核对。

## Workflow follow-up

- 归档 change（`/opsx-archive`），归档时同步 `Docs/tool-bridge-protocol.md`
  的状态标注（探索底稿 → 已由规格承接）。
