# Design

## Context

`Docs/tool-bridge-protocol.md` 是本设计的探索底稿（决策 D1–D7 与消息表均出自
那次讨论），proposal说明动机。此处只补实现视角的现状约束：

- pi 侧唯一免改核心的注入口是 `-e` 扩展加载；扩展 factory 支持 async
  （`ExtensionFactory = (pi) => void | Promise<void>`），load 期
  `registerTool` 合法——「连接 → 取清单 → 注册」的时序成立。
- pi 注册表先放内置、后 `set()` 自定义，同名会**静默覆盖**内置工具。
- 本仓 spawn 管道现成：`RpcClient::spawn_in(binary, extra_args, cwd)`；
  `EmbedConfig.pi_args` 已可透传参数。pi 子进程 stderr 已 piped 但 TUI 主
  路径无人消费——扩展侧日志不能作为主警告源。
- `EmbedConfig` 已有 `set_title` / `copy_text` / `theme` 三个「上游给内容、
  pi-shell-rs 送达」的注入先例，工具注入沿用该模式（F-A）。
- 目标平台含 Windows（`process.rs` 已有 `CREATE_NO_WINDOW` 分支意识）。

## Goals / Non-Goals

**Goals:**

- v1 打通：清单注入（模型可见）→ 执行路由到宿主 executor → 结果回传。
- 注入只属 embed/gpui 路径；standalone 保持零装配（见 D8）。
- 三段故障均有定义好的降级与日志（握手超时 / 断链 / 冲突）。

**Non-Goals:**

- 执行期流式 `update` 与中止传播 `abort`（v1.5，仅预留方法名路由）。
- MCP 接入、历史消息注入、改 pi 核心。
- 桥断线重连（token 一次一换，进程生命周期内不重连）。

## Decisions

### D1 拓扑 F-A：pi-shell-rs 终结桥，向上经 EmbedConfig 转包

上游（同进程 GUI）只提供语义（清单 + executor），pi-shell-rs 负责监听、
鉴权、路由与握手时序。**备选 F-B**（上游直接终结桥、pi-shell-rs 只透传
env）被否：握手超时警告只有 spawn 方做得了，且 `set_title` 先例已定下
「pi-shell-rs 终结、向上回调」的基调。standalone 模式下没有上游，
`EmbedConfig` 默认值即「不注入」，无需特判。

### D2 传输：loopback TCP + 随机 token；清单走桥不走 env

Windows 必须支持 → 排除 socketpair/fd 继承；unix socket + named pipe 双写
被否（两套实现换不来额外收益）。监听 `127.0.0.1:0`（端口由 OS 选），地址与
token 经 env 传递。**清单不塞 env**：绕开 Windows 环境块大小上限，且 env 只
承载连接信息、内容只走桥，接口保持唯一。威胁模型：同用户进程可读 env 属
本地单机工具可接受范围，token 只防误连与越权连接。

### D3 桥接扩展 `bridge.ts` 的位置与分发

**仓库位置**：顶层 `bridge-extension/bridge.ts`，对齐现有先例
`probe-fixture-extension/probe-ui.ts`（.ts 不混入 `src/`；与 fixture 相邻，
pi 升级做探针回归时两个扩展文件同视野）。宿主经
`include_str!("../../bridge-extension/bridge.ts")` 在**编译期**嵌入。

**分发**：运行时写入临时文件后 spawn 附加 `-e <path>`，env 只带连接信息。
选 `include_str!` 的决定性理由是**被当库引用的场景**：源码静态编译进 rlib，
依赖方（上游 GUI）的构建产物自带同一份内容，无需仓库树、无需配置、无需
知道桥的存在（不填 `EmbedConfig.tools` 即完全无感）。**备选**：随仓库静态
文件 + 相对路径解析被否——依赖方运行时没有本仓库树，且依赖 CWD/安装布局。

**临时文件路径按 spawn 唯一**（`temp_dir()/pi-shell-bridge-<pid>-<n>.ts`）：
多宿主实例并发时避免「A 写、B 的 pi 读半截」的写读交错（同构建内容虽
逐字节相同，交错仍有害）。要求只是同一 spawn 内路径恒定（pi 启动时一次性
加载），无需跨启动持久；退出清理可选（temp 目录自回收）。该文件与
`probe-fixture-extension/probe-ui.ts` 同待遇：**版本兼容负担全部压在这一个
文件上**，pi 扩展 API 演进时只动它。

### D4 消息路由：JSONL + 方法名字符串分发

帧格式 JSONL over TCP，与 pi 自身 RPC 协议同风格（本仓读写模式可直接复用）。
两端按 `type` 字段字符串分发，未知方法名回显显式错误应答——v1.5 加
`update`/`abort` 不动骨架。v1 性质：**宿主从不主动发消息**，宿主侧无推送
逻辑。

### D5 执行模型：同步阻塞 executor + 每调用一线程

`EmbedConfig` 新增单字段：

```rust
pub struct ToolInjection {
    pub manifest: Vec<ToolSpec>,          // name/description/parameters/promptSnippet...
    pub executor: Arc<dyn Fn(&str, serde_json::Value) -> ToolExecResult + Send + Sync>,
    //                 ^工具名   ^参数                    ^{content, isError}
}
```

选同步闭包而非 channel：`test_msgbox` 的语义就是阻塞至关闭，同步签名最直白；
桥服务端在独立线程运行，阻塞不影响 TUI 事件循环。**每个 `call` 起一个短线程**
执行 executor——模型可能并发发起多个工具调用，串行循环会被一个慢调用
（等用户关框）卡住后续；并发工具调用是低频小数量，无线程池的必要。
`Fn` 需 `Send + Sync`（被多线程调用），返回值经 JSON 序列化回传。

### D6 名单校验：内置名黑名单 + `mcp__` 前缀保留

宿主在收到 manifest 时校验：与 pi 内置工具同名（实现时从 `ref/pi` 源码
导出名单：`bash`/`powershell`/`read`/`edit`/`write`/`grep`/`find`/`ls` 及
扩展注册的 `codemode`/`tool_search` 等）或以 `mcp__` 开头的条目拒绝注册并
记日志。**不强制**统一前缀（对模型可见的命名是上游的自由），黑名单是防
事故而非防恶意。风险：pi 升级新增内置名而名单未跟进 → 见 Risks。

### D7 失败语义：握手超时 5s 静默降级，警告走宿主日志

spawn 后宿主起 5s 计时（收到合法 manifest 即取消）；超时仅
`eprintln!`（宿主现有日志方式，draw-probe 已有 TUI 运行中 eprintln 先例）
输出「扩展未连接，本会话注入工具将缺席」级别的警告，不 fail 启动。扩展侧
`console.error` 只作辅助线索（stderr 在 TUI 主路径当前无人消费，不依赖它）。
断链：bridge.ts 读到 EOF/写失败 → 在途 `execute` 返回 `isError` 结果，
后续调用同样快速失败。

### D8 三个形态三种待遇：TUI 零装配 / GPUI 窗口自带测试工具 / 嵌入听上游

| 形态 | 装配 | 为什么 |
|---|---|---|
| 终端 TUI（`pi-shell-rs`） | **不装配**（无桥、无 `-e`、无 env） | 没有上游可托付执行语义；内建示例工具只会给产品加无用面与长期维护负担 |
| standalone GPUI 窗口（`pi-shell-gpui`） | 注入 `test_msgbox` | 需要一条能现场点验的全链路：窗口自己弹框、阻塞至关闭，正好当活体自检 |
| 嵌入（`EmbeddedApp`） | 听上游 `EmbedConfig.tools` | F-A 边界：内容与执行都归上游，本仓只送达与路由 |

**测试工具写在窗口层**（`gpui_agent/message_box`），不进核心 `rpc`/`session`：
核心只提供协议与装配（`rpc::bridge`），工具声明 + 消息框 UI + 阻塞语义都在
gpui 窗口侧，与嵌入形态共用同一个 `ToolInjection` 接口。

**跨线程要点**：桥的 executor 跑在桥线程，GPUI 是单线程且 `AsyncApp` 非
`Send`——executor 只把「弹框请求 + 关框通知端」投进 `std` 通道，窗口侧用
「独立线程转 tokio 通道 + 前台任务」的泵（与组件回报泵同法）把它搬到 UI
线程；executor 在桥线程阻塞等关框，不占 UI 线程。窗口销毁时请求通道断开，
executor 得到失败结果而非永久挂起。

冒烟：`cargo run --features gpui-support --bin pi-shell-gpui` 启动 12s，
stderr 无「工具桥握手超时」即说明 pi 侧扩展已连上（超时告警在 5s 触发）。

## Risks / Trade-offs

- **pi 扩展 API 版本漂移** → 兼容面收敛在 `bridge.ts` 单文件；fixture 扩展
  已是同模式的前哨，pi 升级时先跑探针全量回归即可发现。
- **内置名单过期** → 黑名单静态导出，pi 升级可能引入新内置名未入名单 →
  同名覆盖复现。缓解：名单注释标明导出自 `ref/pi` 的版本/日期，升级 ref 时
  任务清单里有对照项；且覆盖只影响注入清单内的工具（上游命名可控）。
- **executor 卡死** → v1 无超时（`test_msgbox` 等待用户是设计内的阻塞），
  孤儿/挂死任务显式接受，v1.5 `abort` 收口——与 spec「运行期断链快速失败」
  不冲突（断链有 EOF 兜底，卡死没有）。
- **eprintln 与 TUI 并存** → 沿用 draw-probe 先例（同一终端直接写），不新增
  花屏面；警告只在握手超时这一低频路径触发。
- **token 明文在 env** → D2 已记录的威胁模型，接受。

## Migration Plan

无迁移：新能力默认「不注入」（`EmbedConfig` 无字段、standalone 除
`test_msgbox` 外无清单），既有行为逐字节不变；回滚 = 不填注入字段。
`Docs/tool-bridge-protocol.md` 在归档时同步标注规格去向。

## Open Questions

- v1.5（`update`/`abort`）的触发条件与优先级——不改变 v1 规格与任务拆分，
  实现期再议。
- 握手超时是否需要对外可配置（现取常量 5s）——默认值不影响验收，暴露与否
  属后续打磨。
- executor 是否要携带调用上下文（`call_id` / `session_id`）：现签名为
  `Fn(&str, Value)`，多会话共用一个闭包或同会话并发调用时无法辨识来源；
  会话级隔离已由「每次 spawn 一个独立桥（端口 + token）」保证。若上游需要
  关联调用 id（v1.5 `update`/`abort` 的前提），应向 `Fn(&ToolCallCtx, Value)`
  演进。
