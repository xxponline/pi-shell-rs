# 宿主嵌入方的测试契约（GPUI 组件）

面向**把 GPUI 组件当依赖用**的宿主仓（`GPUIAgentTerminal::new` /
`from_parts_with_sink` 的调用方），不是本仓自己的测试。本页只陈**本仓事实**与
**本仓定义的用法**：接口形状以本仓规格与 `Docs/embedding-usage.md` 为唯一来源。

> 状态：**已修**（change `set-host-form-contract`）。历史上的「`cfg(test)` 门对
> 依赖方失效」缺陷已由运行期注入缝根治，规避手段不再是契约的一部分。

## 契约（依赖方现在拿到什么）

### 1. 宿主可见形状不随内部编译配置改变

组件的类型形状、导出符号集合与运行期装配（事件泵、订阅接管、构造器）**不因
内部测试编译配置而分叉**。同一构造入口在本仓测试构建与依赖方构建下产出**形状
一致**的组件：字段同类型、泵是否安装由**运行期入参**决定，不由 `cfg` 决定。

- 本仓 `src/gpui_agent/terminal.rs` 内 `cfg(not(test))` 计数为 **0**；
- 结构体不含任何 `cfg(test)` 字段；
- 依赖方**不会**再遇到「生产态泵 + 测试调度器」被判定为非确定性的 panic。

### 2. 唤醒方式由调用方选择（`SinkMode`）

```rust
pub enum SinkMode {
    /// 自动泵（生产）：std → tokio → `cx.spawn` 批量应用并重绘。
    Auto,
    /// 显式推进（测试 / 无 UI）：只入队不唤醒，由调用方调 `advance*`。
    Manual,
}
```

- `GPUIAgentTerminal::new(session, window, cx)` / `from_parts(...)` 默认 `Auto`；
- 需要确定性时用 `new_with_sink(..., SinkMode::Manual, ...)` /
  `from_parts_with_sink(..., SinkMode::Manual, ...)`；
- 该选择是**运行期入参**，不涉及 cargo feature，也不要求调用方改自己的构建配置。

### 3. 显式推进入口对外可达

```rust
term.advance(cx);                // 会话事件 + 回报事件，按序各取空一轮
term.advance_session_events(cx); // 只推进会话事件
term.advance_ui_events(cx);      // 只推进回报事件
```

`Manual` 形态下事件只入队不唤醒；调 `advance*` 后**全部已到达事件按序生效**，
推进前后状态都可断言。本仓不再存在任何「只给本仓测试用」的测试专用符号。

### 4. 控制面可脱离界面实体使用

`HostApi` 只依赖数据面句柄，**不要求**组件或窗口已存在：

```rust
let host = HostApi::headless(commander, path_slot);  // 无任何界面实体
host.session_id();
host.list_session();
host.wait_state()?;              // 无需组件即可查询等待
host.deliver(&wait_id, "正文")?; // 无需组件即可交付
```

会话切换与新建是**同步阻塞**调用并自带等待上界：超时返回失败与原因，**不**在
本层内起线程——线程调度归调用方。

## 依赖方如何做确定性测试（本仓口径）

1. 构造组件时选 `SinkMode::Manual`；
2. 驱动会话 / 注入输入后，调 `term.advance(cx)` 推进；
3. 断言 `term.state()`、`term.session()`、`term.is_closed()` 等公开读点；
4. 需要整屏渲染时走渲染观测口（`app::render_oracle`，见
   `Docs/embedding-usage.md` §8），断言以最终格子为准。

整套口径**只用本仓可见的公开 API** 描述，不要求调用方关闭其测试调度器的
确定性检测（`allow_parking()` 之类的开关不再是、也不应是契约的一部分）。

**照抄可跑的样例**：`tests/gpui_embed_contract.rs` 以**依赖方形态**编译
（独立集成测试目标，本仓内部测试配置恒为否），覆盖宿主形态挂载 → 恢复注入 →
输入提交 → 会话存活/重挂/断开态的完整路径。

## 历史缺陷（已根治，仅留档）

过去组件把「后台线程唤醒前台任务」用 `#[cfg(not(test))]` 挡在本仓测试之外。
`cfg(test)` 只对 `cargo test` 直接构建的那个 crate 成立，依赖永远以非测试态
编译——于是对依赖方，泵照常安装而手动推进入口**连符号都不存在**，依赖方被
强制进入「生产态泵 + 测试调度器」的组合，panic 出自
`gpui_pre_scheduler::test_scheduler::assert_correct_thread`，且发生在断言之后
（表现为「测试过了却 FAILED」）。

根治方式（不是规避）：**单一运行期注入缝 `SinkMode`** 同时决定回报泵、归约泵
与事件源是否安装，显式推进入口改为 `pub`。原「建议修法（待办）」里的三条
（运行期判定、推进入口去 `cfg(test)`、cargo feature 开关）中，前两条已落地，
第三条按设计**不做**——feature 会污染全图构建，运行期入参已足够。

## 影响面

- 所有宿主嵌入方（`add-host-embed` / `add-host-session-api` 的使用者）；
- 尤其做「拉起真实后端 + 等流式落地」的集成测试——gpui 组件最值得被测的
  那类路径。如今这类测试可以在**不放弃确定性调度**的前提下通过。
