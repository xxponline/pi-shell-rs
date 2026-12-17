# Design

## Context

根因链（详见 proposal.md Why；均已在 pi 1.8.0 `--mode rpc` 实测验证）：

```
pi 核心 ResourceLoader.skills —— 仅 构造 / resourceLoader.reload() 时扫描磁盘
 ├─ get_commands        → 读快照（壳侧唯一数据源，重拉拿到的仍是旧列表）
 ├─ skill:xxx 展开      → 读同一快照（新 skill 调用同样失效）
 └─ session.reload()    → 全量重扫；RPC 无命令直达
       ↑ 唯一 RPC 旁路：注入扩展 registerCommand，handler 内 await ctx.reload()
         （rpc-mode.ts 把 commandContextActions.reload 接到 ExtensionCommandContext）
```

实测：`prompt "/probe-reload"` → `disposition:"handled"`（handler await 完成后才回），
随后 `get_commands` 立刻包含会话期间新增的 skill。壳侧现状 `cmd_reload`
（`src/app/mod.rs`）只清 models/levels 缓存 + 重发 `get_commands`，绿条文案夸大。

既有约束：
- 注入扩展机制已存在——`src/rpc/trust.rs::launch_args()` 三种运行形态（终端 TUI /
  embed / GPUI 窗口）都追加 `-e <trust.ts>`，不依赖工具桥。
- `cmd_reload` 已有流式/压缩黄条守卫，与 `session.reload()` 自身的两道 throw 对齐。
- 合并规则：与内置同名的动态命令在补全中被过滤（`merge_candidates`）。

## Goals / Non-Goals

**Goals:**
- `/reload` 后新增/修改/删除的 skill（及扩展、提示模板等同类资源）立即生效：补全可见、
  `skill:<name>` 可调用，无需重启会话。
- 提示文案与实际生效内容一致；任何降级路径都如实说明。
- 三种运行形态共用同一实现（`cmd_reload` 在共享 App 层）。

**Non-Goals:**
- 不在 Rust 侧本地扫描 skill 目录（复刻 pi 的信任/祖先目录/前置元数据解析 = 双份逻辑
  漂移，且修不了调用侧）。
- 不改 RPC 协议、不给 pi 上游提改动（本仓消费既有 pi 二进制）。
- 不动 `/reload` 的流式/压缩守卫语义、不处理 `session_start(reason:"reload")` 事件
  （壳侧本就不消费该事件，仅验证无副作用）。

## Decisions

### D1 重载驱动方式：扩展命令桥接 `ctx.reload()`

| 备选 | 结论 |
|---|---|
| A. 注册扩展命令，handler `await ctx.reload()`，`prompt` 触发 | ✅ 采用：pi 官方 reload 语义（与原生交互式 `/reload` 同一 `session.reload()`），全量资源重扫，已实测打通 |
| B. 壳侧本地扫描 skill 补全 | ❌ 只修补全、调用仍坏（核心快照旧），且复刻信任判定逻辑 |
| C. 只改提示文案 | ❌ 不满足期望；作为 D4 的降级分支保留 |
| D. 触发 `new_session`/`switch_session` 换会话 | ❌ 换掉当前会话，语义不可接受 |

### D2 命令宿主与命名：trust.ts 内注册名为 `reload` 的命令

- **宿主选信任报告扩展**（`bridge-extension/trust.ts`）：它是唯一"每种运行形态都注入、
  不依赖桥"的扩展（project-trust 规格保证），放进它无需改任何 spawn 装配点；备选
  新增独立 `-e` 文件要改三处启动路径，备选 bridge.ts 在无桥形态缺席。
- **命令名 `reload`**：`prompt()` 对 `/` 开头文本先查扩展命令（先于模板/技能展开），
  同名不冲突；且既有合并规则把与内置同名的动态项从补全里过滤掉——菜单零噪音，
  用户仍走本地 `/reload` 分发。预检在 `get_commands` 原始列表里找
  `name=="reload" && source=="extension"`（预检读原始响应，不受客户端合并过滤影响）。
- trust.ts 的 `session_start` 回报逻辑与重载天然兼容（其注释已声明：`/reload` 再 emit
  `session_start` 覆盖刷新），project-trust 规格无需改动。

### D3 执行链与同步时序（`cmd_reload` 改造）

```
守卫(流式/压缩黄条拒绝，既有)
  → 清 models/levels 缓存(既有)
  → [工作线程]
     ① get_commands(同步, 15s 超时) ── 无 "reload"/extension ──► 降级分支(仅本地)
     ② prompt "/reload" (同步) ──► 期望 disposition=="handled"
         （pi 侧 ctx.reload() await 完成后才回响应，无需另等）
     ③ fetch_commands_quiet(既有静默拉取) → CommandsFetched 回填
     ④ 回报 UiEvent(带结果：全量成功 / 降级原因)
  → 主线程按④ 设置 notice（绿条=全量；黄条=降级如实文案）
```

- 现状 `cmd_reload` 同步设绿条；改为**结果到达时设提示**（新增 `UiEvent` 变体或在
  `CommandsFetched` 载荷里带 outcome），避免"先报成功、数据后到"。
- ① 的预检不可省：扩展缺席时 `prompt "/reload"` 会被当普通消息发给模型。
- ②③ 串行：`handled` 响应是 pi 侧重载完成的同步点，之后 `get_commands` 才新鲜。

### D4 结果矩阵（提示文案与实际一致）

| 情形 | prompt 发送 | 提示 |
|---|---|---|
| 预检命中 + `handled` + 重拉成功 | 是 | 绿条：pi 资源已重载（skills/扩展/模板）+ 本地缓存已失效 |
| 预检未命中（扩展缺席） | **否** | 黄条：pi 侧资源未重载，仅本地缓存失效 |
| 预检命中但 prompt 失败/超时/非 `handled` | 是（已发） | 黄条：pi 侧重载未确认，仅本地缓存失效；记日志 |
| 重拉 `get_commands` 失败 | 是 | 提示中不声称列表已刷新；缓存保持旧值（既有降级） |

### D5 守卫不变

流式/压缩黄条拒绝原样保留——既对齐用户预期，也提前挡掉 `session.reload()` 的两道
throw（"Wait for the current response/compaction to finish"），避免扩展侧 emitError。

## Risks / Trade-offs

- **[工具桥重连]** `ctx.reload()` 触发 `session_shutdown` → 桥接扩展重启、重连、重注册；
  若服务端不接受替换连接，重载后注入工具缺席 → tool-bridge delta 新增验收（重载后
  工具可用 + 在途调用时重载被守卫拒绝、调用正常完成——实测确认 pi 的 `isStreaming`
  覆盖工具执行期，「重载与在途重叠」不可达，delta 场景已按实测修订），实现期用
  桥测试（`manifest_served_count` 观测 + live 用例）验证。
- **[扩展整体重启]** 重载会重启用户全部全局扩展（pi 官方 `/reload` 同语义）——接受，
  这正是"重载"的含义；失败的扩展按 pi 既有降级继续。
- **[pi 版本兼容]** `ctx.reload()` 依赖 pi ≥ 1.8.0 扩展 API；更老版本走 D4 降级分支
  （如实黄条），不崩溃。
- **[响应与模型竞态]** 理论上 `handled` 判定失败时消息可能已进模型——预检 + 期望值
  校验把窗口压到接近零，且 `reload` 命名几乎不可能被真实模板占用。
- **[提示异步化]** 绿条从"点击即报"变为"结果到达才报"，用户感知多一次往返
  （两次 RPC，毫秒级）——换取文案真实性。

## Migration Plan

无数据迁移。实现顺序：扩展命令（trust.ts）→ `cmd_reload` 改造与降级矩阵 →
工具桥 reload 验收 → 文档同步（`Docs/slash-commands.md` #23 与动态命令节、
`Docs/tui-usage.md`）→ 双列测试矩阵（列 A + 列 B `--features gpui-support`）。

## Open Questions

（无——命令命名、宿主、时序与降级矩阵均已在 D2-D4 定案；工具桥重连行为属实现期
验证项，不改变本设计。）
