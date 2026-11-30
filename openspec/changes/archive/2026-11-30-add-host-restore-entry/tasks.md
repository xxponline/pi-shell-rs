# Tasks

## 1. 宿主恢复链入口

- [x] 1.1 `AppState::restore_messages(data)` + `GPUIAgentTerminal::
      restore_messages(data)`：直转切换链后半段同一实现（整体替换 +
      客户端态复位，单点语义）；验证：单元测试——40 条历史全量重建
      且进程未重启、同一载荷二次注入幂等、注入后输入/滚动/展开为默认
- [x] 1.2 流式中注入的收束语义：注入时带在途增量，随后 `message_end`
      全量内容到达；验证：测试——最终条目数与内容正确、无重复/缺块
- [x] 1.3 回归矩阵：默认构建与 `--features gpui-support` 全绿、既有
      测试零改动；验证：命令通过

## Workflow follow-up

- 归档本变更（openspec archive），确认 `gpui-agent-terminal` 规格同步。
