# Proposal

## Why

`/reload` 目前只清本地缓存（模型/级别参数缓存）并重发 `get_commands`，但 pi 核心的
skills/扩展/提示模板快照只在会话启动时扫描、RPC 又没有 reload 命令——实测（pi 1.8.0，
`--mode rpc`）同一进程内新增/修改/删除 skill 后反复发 `get_commands`，响应始终是旧快照，
`skill:<name>` 调用同样失效，必须重启会话才恢复。绿条「✓ 配置已重新加载」与实际生效内容
不符，用户被误导。原生 pi 的 `/reload` 能生效是因为同进程直接调 `session.reload()`；本壳
经实测确认存在一条 RPC 可达的旁路：注入扩展注册命令、handler 内 `await ctx.reload()`，
`prompt` 返回 `handled` 后 `get_commands` 立刻包含新 skill。

## What Changes

- **注入扩展新增 reload 命令**：常驻注入的信任报告扩展（三种运行形态都注入、不依赖工具桥）
  注册一个扩展命令，handler 执行 `await ctx.reload()`，触发 pi 核心全量重载
  （skills / 扩展 / 提示模板 / 主题 / 上下文文件重扫 + 扩展重启 + `session_start` 重发）。
- **`/reload` 执行链改造**：守卫（流式/压缩黄条拒绝，既有）→ 清本地缓存（既有）→
  预检 `get_commands` 确认 reload 命令已注入 → `prompt` 发送该命令并等待
  `disposition=="handled"`（此时 pi 侧重载已完成）→ 重拉 `get_commands` 回填动态命令
  缓存 → 绿条提示。
- **提示文案如实化**：成功提示描述实际生效内容（pi 资源已重载 + 本地缓存已失效）；
  预检失败（扩展未注入/命令不可用）时 MUST 降级为如实说明「仅本地缓存失效，pi 侧资源
  未重载」，绝不谎称全量完成。
- **禁止兜底直发**：reload 命令未预检通过时 MUST NOT 把该文本作为 prompt 发送（否则
  扩展缺席时会被当普通消息发给模型）。
- **工具桥与重载共存**：`ctx.reload()` 会 `session_shutdown` → 重启桥接扩展，工具
  必须在重载后恢复注册、后续调用可用；补一条桥生命周期验收。
- 文档同步：`Docs/slash-commands.md`（#23 行与动态命令一节，更正「RPC 无 reload 方法」）、
  `Docs/tui-usage.md`。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `tui-app`：「配置重读」需求从"仅本地配置重读"升级为"经扩展命令驱动 pi 核心全量重载 +
  本地缓存失效 + 如实提示 + 降级分支"；「动态斜杠命令补全」需求补充 `/reload` 后的
  `get_commands` 必须在 pi 侧重载完成之后发起（时序保证列表反映新资源）。
- `tool-bridge`：新增要求——pi 侧重载（`session reload`）后桥接扩展重启并重连，
  注入工具 MUST 恢复注册且后续调用可用，宿主不崩溃、在途调用按既有失败语义返回。

## Impact

- 代码：`bridge-extension/trust.ts`（注册 reload 命令）、`src/app/mod.rs::cmd_reload`
  （执行链改造）、`src/app/event.rs`（可能新增回报事件）、`src/app/commands.rs`
  （无变化或仅描述文案）；三种启动形态（终端 TUI / embed / GPUI 窗口）共用 `cmd_reload`。
- 依赖：依赖 pi ≥ 1.8.0 扩展 API 的 `ctx.reload()`（`ExtensionCommandContextActions`），
  以及注入扩展 `-e` 加载路径（`src/rpc/trust.rs::launch_args`，既有）。
- 风险面：重载会重启全部扩展（工具桥重连、信任扩展重报 `session_start`——后者已按
  重载语义设计）；`session.reload()` 自带流式/压缩两道 throw，与既有黄条守卫对齐。
- 规格：`openspec/specs/tui-app/spec.md`、`openspec/specs/tool-bridge/spec.md`
  随归档同步（不手工改）。
