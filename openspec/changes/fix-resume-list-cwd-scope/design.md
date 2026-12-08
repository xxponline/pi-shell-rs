# Design

## Context

会话作用域的三段链路（见 proposal.md - Why）：

```
spawn:  gpui opts.cwd / embed EmbedConfig.cwd ──→ 只给 pi 子进程
                                                        │ pi 在 D:\proj 建会话
                                                        ▼
                                    sessions/--D--proj--/xxx.jsonl
list:   project_sessions_dir() ← std::env::current_dir()  ← pi-shell 进程在 C:\launch
                                    └─ 派生 --C--launch-- → 列表空/错项目
```

同源消费方共 4 类：选择器（`list_sessions_json`）、宿主
`HostApi::list_session`（`host_api.rs:128`）、删除/导入目录校验
（`mod.rs:2130/2675`）、自定义根 `filter_by_cwd` 的比较目标
（`sessions.rs:107`）。TUI 下 `opts.cwd == None`、pi 继承进程 cwd，两
者恒等——所以既有测试全绿也测不出失配。

约束：`app → session → rpc → pi` 单向依赖；embed 是**宿主进程**（不能改
宿主 cwd）；gpui 有 Takeover/Host 两条构造路径但共享 `state.app`。

## Goals / Non-Goals

**Goals:**
- 作用域锚点 = pi 会话 cwd（注入值优先，回退进程 cwd），四类消费方同源。
- TUI 与未注入 cwd 的启动：行为逐字节不变（回退链保证）。
- 漏接可被编译器或同源断言测试捕获。

**Non-Goals:**
- 不做 `set_current_dir`（embed 会改宿主进程 cwd；gpui 下 TUI 语义虽可
  但把"改全局状态"当机制，日后嵌入方复用窗口进程时埋雷）。
- 不动 `current_cwd_key()`（trust.json 键）与路径补全的 cwd 消费——同源
  独立消费者，本次只修会话作用域；若后续确认 trust 键也需锚定，另行立案。
- 不改 pi 侧行为与 RPC 协议。

## Decisions

**D1：显式 `session_cwd: Option<PathBuf>` 槽，不做 set_current_dir。**
备选 A（spawn 前 `set_current_dir(opts.cwd)`）一行生效、所有
`current_dir()` 调用点自动跟随——被否：embed 形态 `EmbeddedApp::spawn`
运行在宿主进程里，改进程 cwd 影响宿主的相对路径行为（越权）；且 cwd 变
更是全局副作用，测试并行时互相污染。备选 B（从 `session_file` 父目录反
推 `--<cwd>--` 再解码）——被否：`safe_dir_name` 是有损映射（`:`/`/`/`\`
都变 `-`，无法唯一还原），且 session_file 在首条消息前可能不存在。显式
槽语义清晰、可测、失败模式是"回退现行为"而非"算出错误路径"。

**D2：`sessions.rs` 加 `_at(cwd)` 纯函数变体，原函数保留为进程 cwd 包装。**
`project_sessions_dir_at(cwd: &Path)` / `list_current_sessions_at(cwd)` /
`filter_by_cwd` 比较目标参数化；现有零参函数 =
`_at(current_dir())`。理由：纯函数可单测（Some/None × 默认/自定义根），
既有调用方与测试不改即保持行为，新调用方显式传锚点。备选（直接改原函数
签名）会同时改动全部调用方，diff 大且失去"未注入 = 旧行为"的对照基准。

**D3：注入点选"App 构造后 setter"，两形态各一处。**
- embed：`EmbeddedApp::spawn` 在 `App::new()` 后
  `app.set_session_cwd(config.cwd.clone())`（`embed.rs:110` 旁）。
- gpui：`window.rs::run_with` 构造组件后一次性写入
  `state.app.set_session_cwd(opts.cwd)`——Takeover（`GPUIAgentTerminal::new`）
  与 Host（`from_parts`）两路径都在 `Mount` 分派前后可拿到实体，**在
  window 层注入而不是改两个构造函数签名**（构造函数有 20+ 测试调用点，
  签名变更波及面大；注入点只有 1 处）。
- `HostApi`：加 `session_cwd` 字段（`new` 增参或 builder setter，取
  builder——测试构造点 8 处，setter 不破坏现签名），embed 两处构造
  （`embed.rs:172/425`）传入与 App 同一值。

**D4：回退链 = 注入值 → 进程 cwd，`None` 语义 = "与进程 cwd 相同"。**
`App::session_cwd()` 返回 `Option<&Path>`，消费方
`.unwrap_or(current_dir)`。这样"未注入"不是特例而是默认态，TUI 不需要
任何分支。Windows 下比较统一走既有 `current_cwd_key()` 风格的
canonicalize（大小写/尾分隔符/`\\?\` 前缀归一），避免注入值 `d:\proj`
与 pi 写入的 `D:\proj` 字符串不等。

**D5：同源断言升级为锚点敏感测试。**
既有 `list_session_matches_selector_source_and_carries_id` 只断言"两处调
用同一个函数"；新增用例在**注入 cwd ≠ 进程 cwd** 的场景下断言两者仍一
致且指向注入项目——这正是本 bug 的回归钉子。

## Risks / Trade-offs

- [四类消费方漏接一处 → 该处静默回退进程 cwd] → tasks 按消费方逐一列
  条目；D5 锚点敏感测试覆盖选择器+宿主两条主链；删除/导入由同锚点单测
  （`project_sessions_dir_at` 直测）覆盖。
- [`filter_by_cwd` 字符串比较在 Windows 上大小写/分隔符不等] → D4 统一
  canonicalize；单测覆盖 `d:\proj` vs `D:\proj` 归一。
- [`--cwd` 相对路径（如 `--cwd ../proj`）] → spawn 前与注入槽统一
  canonicalize 一次，pi 与列表看到同一个绝对路径。
- [gpui 注入时序：组件先渲染一帧、后收到 cwd] → 注入发生在 `run_with`
  构造返回前（首帧前），/resume 必然在注入之后；窗口无"注入前可交互"
  的窗口期。

## Migration Plan

纯行为修复，无数据/协议迁移；回滚即 revert。`--cwd` 用户升级后
/resume 立即指对项目。

## Open Questions

（无——注入点、回退语义、比较归一均已在 D1-D5 定案。）
