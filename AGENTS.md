# AGENTS.md

## 项目简介

用 Rust 复刻 pi 的终端 TUI：拉起 `pi --mode rpc` 无头核心，用 ratatui 在通用终端
渲染出与 pi 使用体验一致的界面，并在其上做定制。定位、功能分层与阶段路线见
[`Docs/roadmap.md`](Docs/roadmap.md)。

## 关键文档

| 文档 | 内容 |
|---|---|
| `Docs/roadmap.md` | 产品定位、复刻范围三档、工程结构、阶段 0-4 路线图（防漂移基准） |
| `Docs/rpc-protocol-notes.md` | RPC 协议实测笔记（事件流、message_update 增量语义、实测结论） |
| `Docs/library-and-replay.md` | `rpc` / `session` 库模块 API 与离线回放用法 |
| `Docs/tui-usage.md` | TUI 启动方式、键位、与原生 pi 的已知差异 |
| `Docs/probe-usage.md` | 协议探针用法（抓取真实事件流归档） |
| `Docs/embedder-testing-notes.md` | **宿主嵌入方**的测试契约：`SinkMode` 注入缝、显式推进入口、控制面脱离界面用法（缺陷已根治，留档说明） |
| `Docs/pi-tui-interaction.md` | pi TUI 操作逻辑整理（分发模型/键位全表/差异清单——复刻基准） |
| `Docs/gpui-window-bench.md` | 独立 GPUI 窗口**夹具**手册（两条构造路径 / 启动注入 / 调试台 8 入口 / 用途冻结） |
| `Docs/embedding-usage.md` | 《受支持嵌入用法》：注入点、控制面、等待/交付、装配顺序、线程预算 |
| `openspec/specs/` | 持久能力规格（rpc-probe / rpc-client / session-state / tui-app） |

## 编码规范

### 函数注释（强制）

**每个函数都必须写中文文档注释**，说明三件事：

1. **功能**：这个函数做什么
2. **输入**：参数是什么、含义、取值约束
3. **输出**：返回什么 / 产生什么副作用 / 错误情形

格式（`///`）：

```rust
/// 从探针归档的 transcript JSONL 重建会话状态。
///
/// 输入: reader — 逐行 JSON，形如 {"seq":..,"dir":..,"raw":..}
/// 输出: 只喂入 dir=="in" 的 raw 后得到的 SessionState；
///       非 JSON 行与出站行被跳过，不会报错
pub fn replay_jsonl<R: Read>(reader: R) -> std::io::Result<SessionState> { ... }
```

- 中文书写；简单函数可紧凑为"功能；输入…；输出…"一两行，但三要素不可省略。
- 提到的行为必须与实现一致，不得凭空描述。
- 结构体/枚举/公开字段也用 `///` 注释（中文）；现有英文注释在触碰该代码时顺手翻译。

### 其它 Rust 约定

- 提交前**双列都要跑**（与 `Docs/tui-usage.md` 双矩阵一致）：
  - 列 A（默认构建）：`cargo check` + `cargo test` + `cargo clippy --all-targets`
    （不带特性）——只跑列 B 会漏掉门/调用点失配类回归（曾因
    `apply_core_event` 只在 `gpui-support` 下存在导致列 A 编译失败）。
  - 列 B（GPUI 路径）：`cargo test --features gpui-support` 全绿 +
    `cargo clippy --all-targets --features gpui-support` 零告警。**必须带该特性**：
    `gpui-support` 不在 default，裸 `cargo test` 根本不编译 `gpui_agent`
    （宿主形态所在的那棵树），等于漏检。
  - 失败集合验收：与基线 diff 零新增（Windows 上假 pi `.sh` 脚本的既有
    平台失败另见 change `fix-windows-test-fake-pi`）。
- 弱类型边界（`serde_json::Value` 进）集中判别，输出用强类型；协议演进不改归约语义。
- session 层不依赖终端；app 层不做状态归约——`app → session → rpc → pi` 单向依赖。
- 纯逻辑（状态映射、编辑缓冲、文本截断）抽成无 TTY 可测的函数并配单测；
  真实终端行为用 PTY 手工验证（参考 `Docs/tui-usage.md`）。

## 工作流

- 需求变更走 OpenSpec：`/opsx-propose` 规划 → `/opsx-apply` 实现 → `/opsx-archive` 归档同步。
- 提交前运行 `openspec validate <change> --strict`；主规格修改随归档同步，不手工改
  `openspec/specs/`（归档流程除外）。
- 新场景/新能力先查 `Docs/roadmap.md` 是否越界（阶段 3/4 的功能不要提前做）。

## 常用命令

```bash
cargo run                        # 启动 TUI（default-run）
cargo run --bin probe -- --list  # 协议探针
cargo check && cargo test && cargo clippy --all-targets   # 列 A（默认构建，不带特性）
cargo test --features gpui-support        # 全部测试（含 fixture 离线回放 + 宿主形态树）
cargo clippy --all-targets --features gpui-support   # 静态检查（同上，必须带特性）
cargo run --bin pi-shell-gpui --features gpui-support  # GPUI 独立窗口（夹具）
# 窗口夹具参数：--host-form 宿主路径 / --cwd / --pi-bin / --prompt 启动注入
# 操作手册：Docs/gpui-window-bench.md（含调试台 8 入口与用途冻结）
PI_BIN=/path/to/pi cargo run     # 指定 pi 可执行文件
```
