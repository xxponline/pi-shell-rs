# Spec Delta

## MODIFIED Requirements

### Requirement: `@` token 触发与提取

编辑器输入中光标前存在以 `@` 起始的 token（`@路径` 或 `@"带引号路径"`，token 以空白/分隔符起始）时 MUST 打开文件补全菜单；光标移出该 token、token 被删除或输入提交时 MUST 关闭。token 提取 MUST 支持未闭合引号形态（`@"src/ma` 视为 `@"src/ma` 前缀）；普通斜杠命令 token（`/...`）不触发本菜单。

#### Scenario: 输入 @ 即触发

- **WHEN** 输入框为空或已有文本，键入 `@`
- **THEN** 打开文件补全菜单并列出会话工作目录下的顶层候选，输入框内容不变（`@` 保留）

#### Scenario: 续输即重过滤

- **WHEN** 菜单打开时继续键入 `src/`
- **THEN** token 变为 `@src/`，候选即时刷新为该目录内容/匹配项

#### Scenario: 引号形态

- **WHEN** 输入 `@"my fi`
- **THEN** 菜单以 `my fi` 为查询前缀继续提示，不因空格中断 token

#### Scenario: 注入工作目录与进程 cwd 不一致

- **WHEN** 嵌入方注入会话工作目录 `D:\proj` 而 pi-shell 进程 cwd 为 `C:\launch`，
  键入 `@`
- **THEN** 菜单列出 `D:\proj` 下的候选，而非 `C:\launch` 下的候选

### Requirement: 候选生成

候选 MUST 由两部分合并去重：① **基础目录候选**——按 token 中目录部分定位搜索目录（相对**会话工作目录**、支持 `~` 与绝对路径；以 `/` 结尾则列该目录），条目为大小写不敏感 `startsWith` 前缀匹配；② **递归模糊候选**——当系统存在 `fd` 时按查询在**会话工作目录**下递归搜索（对齐 pi：打分 文件名精确 100 / startsWith 80 / 文件名子串 50 / 路径子串 30、目录 +10；排序 分数降序→路径深度→长度→字典序）。合并后 MUST 去重并**截取前 20**；`fd` 缺失时仅保留基础目录候选。搜索目录不存在或不可读 MUST 返回空候选（静默，无错误提示）。

#### Scenario: 前缀与排序

- **WHEN** token 为 `@src/` 且该目录含 `lib`、`app.rs`、`main.rs`
- **THEN** 候选按目录优先、字母序列出，目录项带 `/` 后缀

#### Scenario: 模糊命中深层文件

- **WHEN** `fd` 存在且输入 `@login`，会话工作目录下的深层路径 `src/auth/login.ts` 匹配
- **THEN** 该候选出现且排序分高于仅路径包含的弱匹配项，总数不超过 20

#### Scenario: fd 缺失回落

- **WHEN** 系统无 `fd` 且输入 `@src`
- **THEN** 仍展示基础目录前缀匹配候选（如 `src/`），无报错
