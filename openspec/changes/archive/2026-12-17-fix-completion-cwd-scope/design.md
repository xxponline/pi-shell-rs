# Design

## Context

补全基准目录的现状（见 proposal.md - Why）：

```
spawn:  gpui opts.cwd / embed EmbedConfig.cwd ──→ 只给 pi 子进程
                                                        │ pi 在 D:\proj 运行
                                                        ▼
                                                        （会话/资源全部正确）
        嵌入式 App（同一宿主进程，cwd = C:\launch 或 /）
                                                        │
completion:  open_path_completion  ──── std::env::current_dir()  ← mod.rs:3567
             refresh_completion    ──── std::env::current_dir()  ← mod.rs:3651
                                        └─ @ 补全 / force 路径续算共用
                                        ▼
                                  列表 = C:\launch 顶层（打包态为 /）→ 缺项目文件
```

约束：
- `App::session_cwd`（`mod.rs:498`）与 `App::set_session_cwd`（`mod.rs:488`）
  已由 change `fix-resume-list-cwd-scope` 提供，并被 embed
  （`embed.rs`）/ gpui（`window.rs`）/ 宿主 `GPUIAgentTerminal::set_session_cwd`
  注入；语义为 `Option<PathBuf>`，`None` = 回退进程 cwd。
- 上游明确不做 `set_current_dir`（embed 会污染宿主进程 cwd；gpui 多项目
  共用一个进程，chdir 只能对一个会话生效）。
- 补全逻辑在 `app` 层、无 IO 依赖面变化；`autocomplete.rs` 纯函数已收
  `base_dir: &Path` 参数，无需改签名。

## Goals / Non-Goals

**Goals:**
- 补全基准目录与会话工作目录同源（注入值优先，未注入回退进程 cwd）。
- TUI 与未注入 cwd 的启动：行为逐字节不变（回退链保证）。
- 漏接可被单测捕获：注入锚点 ≠ 进程 cwd 时断言候选来自锚点目录。

**Non-Goals:**
- 不动 `current_cwd_key()`（trust.json 键，`mod.rs:2708` 一带）、
  `compute_edit_preview` 的相对路径（`mod.rs:195`）、`/export` 默认落点
  （`mod.rs:2733`）——同源独立消费者，另行立案（与前一 change 的
  Non-Goals 一致）。
- 不改 pi 侧行为与 RPC 协议；不改 `autocomplete.rs` 候选算法与排序。

## Decisions

**D1：`App` 加统一读取点 `effective_cwd()`，三处调用点改读它。**
`session_cwd().map(Path::to_path_buf).or_else(|| std::env::current_dir().ok()).unwrap_or_default()`
——消费方只此一处回退链，后续同源消费者（trust 键等）立案时直接复用。
备选 A（每处各写 `session_cwd().unwrap_or(current_dir())`）——被否：三份
回退逻辑易漂移。备选 B（改 `session_cwd()` 签名直接返回 `Path`）——被否：
既有消费方（选择器、删除/导入）用 `Option` 语义区分"注入/回退"分支，
改签名牵连大。

**D2：`open_path_completion` 与 `refresh_completion` 两处共 3 个
`current_dir()` 调用点全改（`mod.rs:3567` / `mod.rs:3651` 一次取 base
供 `@` 与 force 续算共用）。** 只改 Tab 强制补全会漏 `@` 与续算——
两者同在 `refresh_completion` 内同一 `base` 变量，改一处即全覆盖。

**D3：不改 `autocomplete.rs` 纯函数。** `at_suggestions(text, base_dir)`
/ `path_suggestions(text, base_dir, force)` / `run_fd(query, base_dir)`
已把基准当参数传入；`fd` 的搜索根随 `base_dir` 自动正确。

**D4：测试形态——注入锚点 ≠ 进程 cwd。**
仿 `session_cwd_injection_stores_normalized_anchor`（`terminal.rs`）与
`resume_selector_and_delete_scope_follow_injected_session_cwd`：
临时目录建两个不同文件集（anchor 目录含 `anchor-only.txt`，进程 cwd 含
`launch-only.txt`），`app.set_session_cwd(Some(anchor))` 后：
- `open_path_completion(false, true)` 候选含 `anchor-only.txt` 不含
  `launch-only.txt`；
- `refresh_completion`（编辑器输入 `@`）候选同源；
- `session_cwd = None` 时仍按进程 cwd（既有测试不改即通过）。

## Risks / Trade-offs

- [补全相关既有测试隐式依赖进程 cwd] → 它们均在 `session_cwd = None`
  下运行（`App` 默认值），行为不变；仅新增注入场景断言锚点生效。
- [`fd` 子进程在无该二进制的环境跳过模糊分支] → 基础目录候选断言已足
  覆盖锚点；`fd_args` 的 base 参数可由纯函数单测直接断言，不依赖 `fd`
  存在。
- [锚点为相对路径] → `set_session_cwd` 已统一 `normalize_cwd`（绝对化 +
  剥 verbatim），补全拿到的是绝对路径；无需二次处理。

## Migration Plan

宿主（balabala-agent-gui）已通过 `GPUIAgentTerminal::set_session_cwd` 注入
会话根——上游落地后宿主只需 bump `Cargo.toml` 里的 pi-shell-rs rev，无
需改动代码。回滚即 revert 本 change。
