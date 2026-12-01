# Proposal: add-tool-bridge

## Why

「可控宿主」要给模型注入宿主自己的扩展工具（清单与描述随每次 Agent 启动变化），
且工具的执行必须落在宿主侧（Rust），而 pi 侧只允许一个写死不动的管子。pi 的
RPC 命令表没有通用 `execute_tool`、也没有注入工具声明的入口，唯一现成通道是
`-e` 扩展加载——需要一条从宿主到 pi 进程的私有桥，把「声明注入」和「执行回传」
接通，同时不改 pi 核心（`Docs/roadmap.md` 的架构底线）。

## What Changes

- 新增**工具桥协议**（JSONL over loopback TCP + 随机 token）：pi 进程内固定
  管子扩展 `bridge.ts` 经桥取工具清单（`manifest`）并 `registerTool`，执行期
  把 `call` 转上桥、把宿主 executor 的结果转回（v1 仅此两对请求-响应，
  宿主从不主动发消息；`update`/`abort` 只预留方法名路由）。
- 新增**宿主侧桥服务**：spawn 前起监听、生成 token、经 env 只传连接信息
  （addr + token）、`-e` 带上 `bridge.ts`；握手超时发警告日志（静默降级，
  不阻断启动）；`call` 路由到 executor 并回传结果。
- `EmbedConfig` 新增**工具注入字段**（清单 + executor 回调），与现有
  `set_title` / `copy_text` / `theme` 注入同模式——工具集与提示词措辞最终由
  上游决定，pi-shell-rs 只送达。
- **standalone 模式**内置测试工具 `test_msgbox`（弹出消息框、阻塞至关闭），
  一个工具串起全链路冒烟；embed 模式同槽位可由上游换原生实现。
- 工具名**冲突校验**在宿主侧做（pi 注册表同名会静默覆盖内置工具）。
- `Docs/tool-bridge-protocol.md` 的探索底稿升格为实现依据（规格细节以
  specs/design 为准）。

## Capabilities

### New Capabilities

- `tool-bridge`: 启动 pi 时经私有桥注入宿主侧工具声明（清单含描述/参数
  schema/提示词片段）、把工具执行路由到宿主 executor、桥的失败降级与日志
  语义、注入接口（EmbedConfig）与 standalone 测试工具。

### Modified Capabilities

（无——桥搭在既有 spawn、浮层、工具卡片行为之上，不改变任何既有需求；
`rpc-client` 的 spawn 语义、`tui-app` 的浮层与卡片需求均保持不变。）

## Impact

- **新增代码**：`bridge.ts`（固定管子扩展，随仓库分发）、宿主侧桥服务
  （监听/鉴权/codec/路由/握手超时，落点在 `rpc` 或 `app` 层，design 定）。
- **修改**：`src/app/embed.rs` 的 `EmbedConfig`（新增注入字段）、
  spawn 调用点（注入 env 与 `-e` 参数）。
- **依赖**：仅用标准库 TCP 与现有 serde 生态，不引入 MCP 或新协议栈。
- **不改**：pi 核心（`ref/pi` 只读参照）；既有 specs 的需求文本。
- **风险面**：Windows 上 loopback TCP + token 的跨平台行为、扩展 API 版本
  兼容（全部压在 `bridge.ts` 单文件上，与探针 fixture 同待遇）。
