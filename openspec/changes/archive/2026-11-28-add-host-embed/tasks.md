# Tasks

## 1. 存活观察口（liveness）

- [x] 1.1 在 `RpcSession` 泵线程侧维护三个位（进程存活 / 首见会话事件 /
      已关闭），`Closed` 转发与通道断开的置位点与组件 `TerminalState::closed`
      同源；验证：单元测试——stub pi 启动→首事件→关闭三阶段各位翻转正确
- [x] 1.2 暴露同步 `liveness()` 只读访问（任意线程可调、不产生订阅）；
      前置：`RpcActor` 开一个测试观测口（如 `subscriber_count()`，仅测试
      可见）供断言用——`subscribers` 字段私有，无观测口则"扇出订阅方数量
      不变"无从测起；验证：测试——观察调用前后事件扇出订阅方数量不变，
      且多线程并发读无数据竞争（`cargo test` 通过）
- [x] 1.3 三态推导的语义测试：存活未见事件=starting、已见事件=running、
      已关闭/进程终止=exited；验证：测试断言三态序列

## 2. 宿主形态构造入口（from_parts）

- [x] 2.1 `RpcSession` 暴露路由 actor 引用的只读访问（克隆廉价、不转移
      所有权）；验证：单元测试——两次取用得到同一 actor、原句柄仍可
      `shutdown`
- [x] 2.2 实现 `from_parts(actor, commander, probe, window, cx)` 构造：
      经 actor 自订阅建立事件接收端、复用 `new()` 的归约泵与探活快照注入
      （`apply_get_state` 同源）；验证分两层——(a) **订阅层**（`cfg(test)`
      不装归约泵，构造后无法从帧观测订阅）：构造后经 actor 扇出一条事件，
      `from_parts` 建立的接收端能收到该事件（订阅确实建立且先于消费）；
      (b) **状态层**：`state.reduce` 直注事件后渲染快照含归约结果——
      与 `new()` 路径同款断言。两层合起来才钉住"自订阅 + 归约复用"
- [x] 2.3 退出语义分叉：`from_parts` 不注册关闭会话钩子；验证：测试——
      构造后 drop 组件实体，stub pi 进程仍存活（`is_running` 仍真），
      随后由句柄 `shutdown()` 回收
- [x] 2.4 双形态渲染一致性：**同一 stub 会话**分别经 `new()`（按值接管）
      与 `from_parts()`（外部持有）构造——注意 `new()` 吃会话所有权，
      同一会话只能走一条路径，实际测法：同一 stub 脚本、同一事件序列
      分别注入两形态构造出的组件状态，渲染快照逐字一致；验证：
      ElementSnapshot 断言两路径相同（钉"共享组件体"，不钉会话共享）
- [x] 2.5 主订阅废弃（design D6）：宿主构造流程在 `from_parts` 前废弃
      主订阅——`RpcSession::discard_events(&mut self)`（take + drop，
      与 `take_events` 互斥、二次 panic 同口径）或文档约定宿主直接
      `take_events()`+drop（实现期二选一，见 design Open Questions）；
      验证：测试——废弃后经 actor 扇出 N 条事件，观测口订阅方计数
      不含主订阅（死订阅方被剔除）、接收端无积压
- [x] 2.6 结构体字段改形（design D4）：`session`/`_quit` 字段在
      `from_parts` 形态置空（`Option` 或等价），`new()` 置 `Some`；
      验证：两形态构造测试全绿 + `new()` 退出钩子既有行为不变
- [x] 2.7 探活快照字段缺失容错：probe 缺 model/sessionName 时构造不
      panic、状态行按空值渲染；验证：单元测试覆盖缺字段 probe

## 3. 回归与集成

- [x] 3.1 默认特性矩阵全绿：`cargo test`、`cargo clippy --all-targets`
      （不开 `gpui-support`）行为与变更前一致；验证：命令通过、无新告警
- [x] 3.2 `cargo test --features gpui-support` 全绿（含 1/2 组新增测试）；
      验证：命令通过
- [x] 3.3 独立窗口路径回归：`new()` 接管 + 关窗回收的既有测试原样通过；
      验证：`cargo test --features gpui-support` 中既有 window/embed 测试
      无一修改

## Workflow follow-up

- 归档本变更（openspec archive），确认 `gpui-agent-terminal` 规格同步。
- 发版/推 master 后通知宿主仓 pin 跟进（宿主直嵌 change 的前置）。
