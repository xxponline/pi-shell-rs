# Spec Delta: embedder-contract

## ADDED Requirements

### Requirement: 嵌入方可配置附件上限

附件数量上限 MUST 有代码内默认值（4）与夹取范围 1..=16。本项目 MUST 允许嵌入方经
启动配置（`EmbedConfig.attachments_max`，`None` = 默认）与运行时 setter（嵌入句柄与
GPUI 宿主组件）覆盖该值；覆盖值 MUST 同样夹取到 1..=16。配置 MUST NOT 写入
`~/.pi/agent/settings.json`；该公开项 MUST 记入 `Docs/embedding-usage.md` 的受支持
嵌入用法。

#### Scenario: 未配置取默认

- **WHEN** 嵌入方不配置附件上限
- **THEN** 上限为 4

#### Scenario: 启动配置与运行时覆盖

- **WHEN** 嵌入方以 `EmbedConfig.attachments_max = Some(8)` 启动，或运行时经 setter
  设为 12
- **THEN** 上限立即按新值生效（达到该值后再粘贴被拒绝并提示）

#### Scenario: 越界值夹取

- **WHEN** 嵌入方传入 0 或 100
- **THEN** 生效上限分别为 1 与 16，不 panic

#### Scenario: 下调不裁剪已有附件

- **WHEN** 已存在 4 张附件时把上限下调为 2
- **THEN** 已有 4 张附件保留不被删除，仅阻止继续新增直到数量低于上限

#### Scenario: 不落盘

- **WHEN** 嵌入方配置了非默认上限
- **THEN** `~/.pi/agent/settings.json` 不出现附件上限相关键
