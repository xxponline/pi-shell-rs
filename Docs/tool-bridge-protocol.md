# 工具桥协议底稿（已固化为规格）

> 状态: 本文是 explore 阶段的**设计依据与协议字段级笔记**，本身不是规格。
> 正式行为契约已随 `add-tool-bridge` 归档产出：
> [`openspec/specs/tool-bridge/spec.md`](../openspec/specs/tool-bridge/spec.md)
> （11 条需求）；字段与帧格式细节仍以本文为准。
> 结论来源: `/opsx-explore` 关于「启动 pi 时注入工具声明」的讨论。

## 1. 目标与非目标

**目标**: 拉起 `pi --mode rpc` 时, 让 pi 的模型请求里带上宿主配置的扩展工具
(声明 + 描述), 工具的**执行落在宿主侧**, pi 进程内只有一根固定的管子。

**非目标**:
- 不改 pi 核心 (维持「pi 核心零改动」);
- 不走 MCP (标准换来的 server 进程 + 协议栈对我们是纯开销, 两端都是自己人);
- 不注入历史消息 / 不合成 tool_call 内容;
- v1 不做执行期流式 (update) 与中止传播 (abort), 只预留。

## 2. 拓扑 (已决: F-A)

```
  上游 GUI 宿主 (与 pi-shell-rs 同进程)
     |  EmbedConfig —— 新增工具注入字段 (清单 + executor 回调)
     |  (与现有 set_title / copy_text / theme 注入同模式)
     v
  pi-shell-rs (同进程组件, 拥有 pi 子进程)
     |  桥协议 (跨进程, 唯一注入接口): manifest / call / result
     |  起监听、鉴权、握手超时警告、路由 call -> executor
     v
  pi --mode rpc (另一进程)
     bridge.ts (-e 加载): load 期取清单 -> registerTool;
     execute 期只做参数/结果转发。写死一次, 不含任何工具知识。
```

**F-A 依据**: pi-shell-rs 终结桥并向上转包, 与 `set_title` 等回调先例同构;
握手超时时序在它手里 (它负责 spawn); standalone 模式下没有上游,
`EmbedConfig` 默认空清单即「不注入」, 桥空转, 无需特判。

## 3. 关键决策记录

| # | 决策 | 理由 |
|---|---|---|
| D1 | 传输 = **loopback TCP + 随机 token** | Windows 必须支持 -> 排除 socketpair/fd; 单一实现免去 unix socket/named pipe 双写 |
| D2 | 清单**走桥取 (manifest), 不塞 env** | 绕开 Windows 环境块大小上限; env 只放连接信息 (`addr` + `token`) |
| D3 | 扩展 load 阶段可异步 | `ExtensionFactory = (pi) => void \| Promise<void>`, loader `await factory(...)` (ref/pi loader.ts:652); load 期 `registerTool` 合法 (loader.ts:187 注释) |
| D4 | load 期连不上 = **静默降级 + 日志警告** | 不阻断启动; 警告由宿主在握手超时时发, 走宿主现有 eprintln 日志 (扩展侧 stderr 在 TUI 主路径目前无人消费, 不作为主警告源) |
| D5 | 工具名冲突在**宿主侧校验**拒绝 | pi 注册表先内置后 `set()`, 同名会静默覆盖内置工具 (agent-session.ts:1690 附近) |
| D6 | 协议按**方法名字符串路由**, 不用枚举判等 | v1.5 加 update/abort 不动两端骨架 |
| D7 | 描述三层中 v1 只传 `description` + `promptSnippet` / `promptGuidelines` | `description`+schema 必进 API tools 声明; snippet/guidelines 进 system prompt; 提示词措辞由上游调, 管子不关心 |

## 4. 消息表 (v1 全部)

**v1 性质: 宿主从不主动发消息**, 全部 pi 发起、宿主应答; 无推送、无流。

```
  方向        方法        请求载荷                     响应载荷
  ----------------------------------------------------------------------
  pi -> 宿主  manifest    {id, token}                  {id, ok,
                                                         tools:[ToolSpec]}

  pi -> 宿主  call        {id, toolCallId,             {id, ok,
                          name, args}                  result:{content,
                                                         isError,
                                                         structuredContent?}}

  (v1.5 预留, 不实现)
  宿主 -> pi  update      {toolCallId, partial}        -- (单向)
  pi -> 宿主  abort       {toolCallId}                 -- (单向)
```

帧格式: **JSONL over TCP**, 与 pi 自身 RPC 协议同风格。

### ToolSpec

```json
{ "name": "shell_fetch",
  "label": "Fetch",
  "description": "...",
  "parameters": { "...": "JSON Schema, 原样透传 (宿主侧 serde_json::Value)" },
  "promptSnippet": "...",
  "promptGuidelines": ["..."] }
```

- `label` / `promptSnippet` / `promptGuidelines` 可选; 缺省时 pi 侧回退
  (`promptSnippet` 缺省 = 不进 Available tools 段, 与 pi 内置工具的
  `_normalizePromptSnippet` 语义一致);
- **不过桥的字段**: `execute` / `renderCall` / `renderResult` 等函数字段
  (进程边界过不去), `exposure` / `defaultActive` 等 v1 取默认
  (direct + 注册即激活);
- `parameters` 是 TS 侧唯一校验点: `registerTool` 要求 object
  (loader.ts:300), 宿主发非 object 会被 pi 拒 -> 归入 manifest 校验错误。

### result

对应 `AgentToolResult` 的模型可见子集 (ref/pi agent/src/types.ts:424):

- `content`: `[{type:"text",text} | {type:"image",...}]` 数组, 模型可见;
- `isError`: 工具失败标记 (失败时 assistant 仍会继续生成, 见
  rpc-protocol-notes failed_tool 实测);
- `structuredContent`: 可选, 匹配 `outputSchema` 时透传;
- **丢弃**: `details` (pi UI 用) / `usage` (记账用)。

## 5. 错误与生命周期语义

```
  阶段          故障                行为                          可见性
  --------------------------------------------------------------------------------
  load 期       connect/鉴权失败     扩展加载失败被 loader 吞,     宿主握手超时 warn:
                                     工具静默缺席                   "扩展未连接,
                                                                     本会话工具集将
                                                                     缺 N 个工具"
  运行期        宿主断链 (socket EOF) 在途 call 返回错误            execute 返回
                                                                     isError=true
  运行期        executor 超时/卡死   call 不返回                   v1 接受 (无超时);
                                                                     v1.5 由 abort 收口
  运行期        pi turn 被 abort     AbortSignal 触发             v1 不传播, 宿主任务
                                                                     可能孤儿; v1.5 abort
```

补充:
- **握手超时是宿主侧独立任务** (spawn 后计时, 收到 manifest 即取消),
  只 warn 不 fail;
- 桥断 = 该 pi 进程生命周期内不重连 (token 随 spawn 一次一换,
  重连语义留待真实需求出现);
- 孤儿任务问题被显式接受为 v1 限制。

## 6. 体量预估

| 侧 | 内容 | 估行数 |
|---|---|---|
| `bridge.ts` (固定管子) | env/连接/鉴权/读循环/ToolSpec→registerTool/execute↔call/错误映射 | 150–250 |
| 宿主 Rust (监听+codec+路由+超时) | serde 结构、manifest 校验 (D5)、call→executor、握手超时 | 300–400 |
| 宿主测试 | codec/路由/超时/断链 | ~150 |
| 本规格 | — | ~1 页 |

**成本大头不在 wire**, 在宿主侧接口设计 (EmbedConfig 字段形态、executor
同步回调 vs channel、并发 id 复用) 与时序语义 —— 留给 propose 阶段。

## 7. 决策补充与悬而未决 (留给 propose)

**已决 (本轮 explore 补充)**:

- ✅ **standalone (`cargo run`) 的工具来源**: 内置测试工具 `test_msgbox`
  (description「弹出一个消息框」, 参数 `{text: string}`), executor 经 TUI
  事件通道注入 (与 `inject_key` 同路), 复用现有 extension UI 弹窗 overlay。
  一个工具即可串起 模型发起 -> 桥转发 -> 宿主执行 -> UI 反馈 -> 结果回传
  的全链路冒烟测试。
- ✅ **`call` 阻塞至用户关闭**: MessageBox 为模态语义, 框未关则 call 不返回;
  顺带验证在途 call 期间 TUI 交互与会话均正常。v1 executor 允许长阻塞,
  与「孤儿任务可接受」是同一限制的两面。

**悬而未决**:

1. `EmbedConfig` 注入字段的形态: `manifest + executor` 合成一个结构体
   还是两个字段; executor 是 `Fn(name, args) -> Result` 还是 channel。
   (注: 上述 `test_msgbox` 槽位在 embed 模式下可由上游换原生窗口
   MessageBox executor —— 测试工具按模式供给, 不写死 standalone 专用);
2. 握手超时的取值与可配置性;
3. manifest 校验规则细节 (命名前缀策略: 统一前缀 vs 黑名单拦截);
4. `bridge.ts` 的分发: 随仓库静态文件 + `pi_args` 透传, 还是宿主写入
   临时目录 (影响 `EmbedConfig.pi_args` 现有字段的用法);
5. v1.5 (`update` / `abort`) 的触发条件与优先级。
