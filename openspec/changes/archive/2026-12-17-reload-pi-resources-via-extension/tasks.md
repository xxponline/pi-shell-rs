# Tasks

## 1. 注入扩展：reload 命令

- [x] 1.1 在 `bridge-extension/trust.ts` 注册名为 `reload` 的扩展命令（handler
      `await ctx.reload()`，中文注释说明三要素），并扩展 `src/rpc/trust.rs` 既有
      源码一致性测试断言（源码含 `registerCommand`/`ctx.reload()`），验证：
      `cargo test -p pi-shell-rs rpc::trust`（或等价 `cargo test trust`）全绿
- [x] 1.2 用真实 pi 探针验证命令链路：`pi --mode rpc -e trust.ts` 下
      `prompt "/reload"` 返回 `disposition=="handled"`，随后 `get_commands`
      包含会话期间新增的 skill；验证方式为探针脚本输出比对（步骤记入本任务
      描述执行记录），并确认重载后命令本身仍出现在 `get_commands`（扩展重启后
      重新注册）
      - 执行记录：`probe-fixture-extension/probe_reload.py`（trusted cwd 临时项目，
        双根 `.pi/skills` + `.agents/skills` 各新增一个带 frontmatter 的 skill）
        → **8/8 PASS**：基线含 `reload`[extension]、基线无新 skill、
        `prompt "/reload"` → `disposition=="handled"`、重载后两根新 skill 均入
        `get_commands`、`reload` 命令重启后仍在（附：stdout 未见
        `session_start(reason=reload)` 转发，壳侧不依赖该事件，已记 design 风险）

## 2. `cmd_reload` 执行链改造（`src/app/mod.rs` + `src/app/event.rs`）

- [x] 2.1 增加重载结果回报通道（新增 `UiEvent` 变体或 `CommandsFetched` 载荷
      携带 outcome：全量成功 / 降级原因），`cmd_reload` 的 notice 改为结果到达时
      设置；验证：新增单测断言 `/reload` 分发后**不立即**出现绿条、回报到达后
      出现对应文案
- [x] 2.2 实现 D3 时序（预检 `get_commands` → 命中才 `prompt "/reload"` →
      `fetch_commands_quiet` 重拉），预检读原始响应找 `name=="reload" &&
      source=="extension"`；验证：recording commander 单测断言命令序列
      `get_commands → prompt "/reload" → get_commands` 且 `handled` 后绿条文案
      含「pi 资源已重载」
- [x] 2.3 实现 D4 降级矩阵：预检未命中 → **不发 prompt**、黄条「pi 侧资源未重载，
      仅本地缓存失效」；prompt 失败/超时/非 `handled` → 黄条未确认文案 + 日志；
      重拉失败 → 提示不含「列表已刷新」；验证：三个分支各一条单测
- [x] 2.4 保持既有守卫测试绿并补压缩分支（若缺）：流式/压缩中 `/reload` 黄条
      拒绝、不发任何 RPC；验证：`reload_refuses_when_streaming_or_compacting`
      及新增压缩用例通过

## 3. 工具桥与重载共存（tool-bridge delta）

- [x] 3.1 既有桥测试夹具下触发一次 pi 侧重载（经 1.1 的 `reload` 命令），
      断言桥接扩展重连、工具重注册、重载后工具调用正常返回；验证：
      `cargo test --features gpui-support bridge`（或定位既有 bridge 测试模块）
      新增用例通过；若服务端拒绝替换连接则修 `src/rpc/bridge.rs` 后复跑
      - 实现：`BridgeServer` 新增 `manifest_served_count`（每帧 Manifest +1）；
        live 用例 `tests/tool_bridge_live.rs::reload_reconnects_bridge_and_reregisters_tools`
        （ignored，真实 pi + 模型）——实测 **通过**：首次握手 → `prompt "/reload"`
        → handled → 计数递增（重连+重注册）→ get_state 照常 → 模型再次调用
        `host_echo` 到达 executor；26 个桥单测（含新增计数）全绿
- [x] 3.2 断言重载期间在途调用按既有失败语义返回、会话不中断；验证：桥测试
      新增用例通过
      - **场景按实测修订**（经书信 #93 确认）：pi 的 `isStreaming` 覆盖工具执行期，
        「重载与在途重叠」不可达——在途时 /reload 被守卫拒绝而非强拆。delta 场景
        改为「工具调用在途时拒绝重载」；实测验证：live 用例
        `reload_is_refused_while_tool_call_in_flight` **通过**（executor 阻塞在途 →
        `prompt "/reload"` handled 但握手计数不变 → 放行后 `inflight-ok` 回到
        会话、会话不中断）；真断链的在途失败语义由既有单测
        `disconnect_with_in_flight_call_warns_and_server_survives` 覆盖（26/26 绿）

## 4. 文档同步

- [x] 4.1 更新 `Docs/slash-commands.md`：#23 `/reload` 行改为新执行链与降级语义、
      更正动态命令一节「RPC 无 reload 方法」的过时结论；验证：文档描述与
      `cmd_reload` 实现逐条对照一致（含降级文案）
- [x] 4.2 更新 `Docs/tui-usage.md` 中 `/reload` 相关条目（刷新列表语义）；
      验证：grep `/reload` 各处描述与 `Docs/slash-commands.md` 无矛盾

## 5. 集成验证（双列矩阵）

- [x] 5.1 列 A 全绿：`cargo check && cargo test && cargo clippy --all-targets`
      零告警
      - 实测：check ✓；test **586 lib + 全部集成测试 0 失败**（含 reload 4 新用例）；
        clippy --all-targets exit 0 / 0 告警。**注意**：本会话环境带
        `PI_SHELL_TOOL_BRIDGE_ADDR/TOKEN` 泄漏（会污染 embed 桥 env 断言），
        跑测试须 `env -u` 剥离（该失败在基线上同样出现，非本 change 引入）
- [x] 5.2 列 B 全绿：`cargo test --features gpui-support` 通过且
      `cargo clippy --all-targets --features gpui-support` 零告警
      - 实测：test **808 passed / 0 failed**（exit 0）；clippy --features
        gpui-support exit 0 / 0 告警
- [x] 5.3 真实 pi 手工 PTY 验证（参考 `Docs/tui-usage.md`）：会话中新增 skill →
      `/reload` → 绿条文案正确、`/` 补全出现新 `skill:` 项、`skill:<name>` 调用
      展开生效；再验证扩展缺席场景（`--no-extensions` 或移除注入）走黄条降级
      - 实测：`probe-fixture-extension/pty_reload_check.py`（真实 alt-screen TUI +
        pyte 还原屏幕）→ **5/5 PASS**：①启动补全含 skill:pskill-a ②`/reload` 绿条
        「pi 资源已重载」③重载后补全含 skill:pskill-b（重拉生效）④`/skill:pskill-b`
        调用后正文标记 `PTY-RELOAD-MARKER-B-42` 进消息区（展开生效，真实模型一
        次）⑤PI_BIN 包装器剥 `-e` 模拟扩展缺席 → 黄条「pi 侧资源未重载，仅本地
        缓存已失效」

## Workflow follow-up

- 运行 `openspec validate reload-pi-resources-via-extension --strict` 并修复告警。
- 实现与双列矩阵验收完成后走 `/opsx-archive` 归档，同步
  `openspec/specs/tui-app` 与 `openspec/specs/tool-bridge` 主规格。
