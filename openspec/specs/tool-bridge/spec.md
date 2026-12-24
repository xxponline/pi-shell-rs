# tool-bridge Specification

## Purpose


在拉起 `pi --mode rpc` 时，把宿主侧配置的扩展工具（清单、描述、参数 schema、
提示词片段）注入到 pi 的模型请求中，并把工具执行路由到宿主 executor 执行，
pi 进程内只保留一个固定不变的桥接扩展。

## Requirements

### Requirement: 桥连接信息经环境注入

宿主 MUST 在 spawn pi 子进程之前建立仅监听本机回环的桥服务端并生成一次性
随机 token；连接地址与 token MUST 经环境变量传给 pi 子进程，工具清单等内容
MUST NOT 经环境变量传递，且 MUST 拒绝未持有效 token 的连接。桥连接变量的
取值 MUST 完全由本次启动装配决定：注入时子进程只看到本次桥的地址与 token
（同名 ambient 值 MUST 被覆盖），未注入时即使宿主环境残留同名变量也 MUST NOT
传给子进程。

#### Scenario: 启动即就绪

- **WHEN** 宿主拉起 pi 子进程
- **THEN** 桥监听已就绪，子进程环境变量中只有连接地址与 token

#### Scenario: 鉴权失败被拒绝

- **WHEN** 持错误 token 的本机进程尝试连接桥
- **THEN** 连接被拒绝，且不影响已建立的会话

#### Scenario: ambient 残留不泄漏给未注入子进程

- **WHEN** 宿主进程环境带有残留的桥地址与 token，随后以未注入工具的方式拉起 pi 子进程
- **THEN** 子进程环境中不含桥地址与 token，不会连接到残留的桥

#### Scenario: 注入值覆盖 ambient 残留

- **WHEN** 宿主进程环境带有残留的桥地址与 token，随后以注入工具的方式拉起 pi 子进程
- **THEN** 子进程环境中的桥地址与 token 是本次启动新生成的值，ambient 残留不生效

### Requirement: 工具清单经桥注入并进入模型可见面
pi 进程内固定扩展 MUST 在加载时连接桥、完成鉴权并取得工具清单，把每个
ToolSpec 注册为扩展工具；注册后工具的名称、描述与参数 schema MUST 出现在
模型请求的工具声明中，提示词片段 MUST 进入 system prompt。

#### Scenario: 启动后模型可见新工具
- **WHEN** 宿主配置了一个带描述的工具且会话发起对话
- **THEN** 模型请求的工具声明中包含该工具的名称、描述与参数 schema

#### Scenario: 空清单
- **WHEN** 宿主未配置任何工具
- **THEN** 不注册任何注入工具，会话行为与未启用桥时一致

### Requirement: 工具集按启动可变且管子固定
不同 Agent 启动 MUST 可携带不同的工具清单；清单内容的变化 MUST NOT 要求
修改或重新分发 pi 侧的桥接扩展文件。

#### Scenario: 两次启动清单不同
- **WHEN** 两次拉起 pi 分别携带不同清单
- **THEN** 各自会话中模型只见对应清单的工具，桥接扩展文件保持同一份

### Requirement: 执行路由到宿主 executor
模型发起对注入工具的调用时，pi 侧扩展 MUST 把调用 id、工具名与参数经桥
转发宿主；宿主 MUST 把它路由到清单对应的 executor，并把结果（内容与失败
标记）回传给 pi 写入会话。executor 报错时该调用 MUST 以失败结果返回模型，
会话 MUST NOT 因此中断。

#### Scenario: 成功执行
- **WHEN** 模型调用某注入工具且 executor 正常返回
- **THEN** 结果内容进入会话，模型收到工具输出

#### Scenario: executor 失败
- **WHEN** executor 返回错误
- **THEN** 该调用以失败结果返回模型，assistant 继续生成，会话不中断

### Requirement: 注入点只在宿主侧
桥的装配点 MUST 只在宿主侧：终端 TUI（`pi-shell-rs`）MUST NOT 起桥、MUST NOT
追加 `-e`、MUST NOT 注入桥环境变量；嵌入形态由上游经 `EmbedConfig` 提供清单与
executor；本仓 standalone GPUI 窗口（`pi-shell-gpui`）自带测试工具注入。
工具实现 MUST NOT 进核心 `rpc`/`session` 层。

#### Scenario: 终端 TUI 零装配
- **WHEN** 以终端 TUI 方式启动
- **THEN** pi 子进程的命令行只有 `--mode rpc`，环境里没有桥地址与 token，
         会话中没有注入工具

#### Scenario: 嵌入装配
- **WHEN** 上游以 `EmbedConfig.tools` 启动嵌入会话
- **THEN** pi 子进程带 `-e <桥接扩展>` 与桥环境变量，会话可见上游清单

### Requirement: GPUI 窗口内置阻塞式测试工具
standalone GPUI 窗口 MUST 注入测试工具 `test_msgbox`（参数为文本），其
executor 在窗口内弹出消息框并 MUST 阻塞至用户关闭才返回结果；关闭方式为
Enter 或 Esc。窗口未就绪或被销毁时该调用 MUST 快速失败而非永久挂起。

#### Scenario: 窗口内弹框
- **WHEN** 模型在 GPUI 窗口会话中调用 `test_msgbox`
- **THEN** 窗口弹出消息框，等待期间窗口其余部分照常渲染，关闭后模型收到结果

#### Scenario: 关闭前不返回
- **WHEN** 消息框尚未被关闭
- **THEN** 该调用保持在途，模型收不到结果

#### Scenario: 窗口销毁
- **WHEN** 消息框显示期间窗口被销毁
- **THEN** 该调用以失败结果收束，不永久挂起

### Requirement: 握手超时静默降级并记警告
扩展加载期连不上桥（连接被拒、超时或鉴权失败）时，pi 启动 MUST NOT 失败；
宿主 MUST 在握手超时后写警告日志，指明本会话注入工具将缺席。降级 MUST
不阻断既有会话功能。

#### Scenario: 桥不可达
- **WHEN** 扩展加载时桥服务端不存在或拒绝连接
- **THEN** 启动照常完成，宿主日志出现握手超时警告，会话无注入工具

### Requirement: 运行期断链降级
桥在会话运行中断开时，pi MUST NOT 崩溃；在途调用 MUST 以失败结果返回模型，
后续对注入工具的调用 MUST 同样快速失败而非无限等待。

#### Scenario: 宿主侧断链
- **WHEN** 桥连接在一次工具执行途中断开
- **THEN** 在途调用返回失败结果，会话继续，后续调用不再挂死

### Requirement: 工具名冲突在宿主侧校验
宿主 MUST 在握手时校验工具清单：与 pi 内置工具同名的条目 MUST 被拒绝注册
并记日志，MUST NOT 覆盖 pi 内置工具。

#### Scenario: 清单含内置名
- **WHEN** 清单中出现名为 `bash` 的工具
- **THEN** 该条目被拒绝并记日志，pi 内置 `bash` 行为不受影响

### Requirement: EmbedConfig 工具注入接口
embed 模式下上游 MUST 能经 `EmbedConfig` 提供工具清单与 executor 回调
（与 `set_title` / `theme` 等既有注入同模式）；未提供时 MUST 默认为不注入，
桥空转且不产生额外副作用。

#### Scenario: 上游注入
- **WHEN** 上游经 `EmbedConfig` 提供清单与 executor 并启动会话
- **THEN** 模型可见清单内工具，调用被路由到上游 executor

#### Scenario: 默认不注入
- **WHEN** 上游未提供工具注入字段
- **THEN** 会话中不存在注入工具，与本能力引入前的行为一致

### Requirement: 桥协议按方法名前向兼容
桥协议 v1 MUST 为请求-响应形态（pi 发起、宿主应答，宿主在 v1 中不主动发
消息）；两端 MUST 按方法名字符串路由消息，收到未知方法名时 MUST 以显式错误
应答而非崩溃，保证后续新增方法不破坏既有两端。

#### Scenario: 未知方法名
- **WHEN** 一端收到未知方法名的消息
- **THEN** 返回显式错误应答，连接与会话不受影响

### Requirement: pi 侧重载后桥接工具恢复

pi 核心执行资源重载（`session reload`，由注入扩展的 reload 命令驱动）会重启全部扩展，
其中包括桥接扩展。重载完成后桥接扩展 MUST 重新连接桥服务端、完成鉴权并重新注册工具
清单，模型请求的工具声明 MUST 恢复为与重载前等价的注入工具集；宿主 MUST NOT 因重载
崩溃或被迫重启 pi 进程，桥服务端 MUST 在旧连接断开后继续接纳新连接。重载只允许在
空闲时发生：注入工具调用在途（模型回合进行中）时触发重载 MUST 被守卫拒绝而非强拆
连接——该调用 MUST 正常完成返回模型，桥连接与会话 MUST NOT 中断。

#### Scenario: /reload 后注入工具可用
- **WHEN** 工具桥已就绪、注入工具已注册，用户触发 /reload 完成 pi 侧重载
- **THEN** 桥接扩展重连并重新注册工具，随后模型发起的注入工具调用正常经桥执行并返回结果

#### Scenario: 工具调用在途时拒绝重载
- **WHEN** 注入工具调用在途（模型回合进行中、宿主 executor 尚未返回）时触发 /reload
- **THEN** 重载被守卫拒绝（桥握手计数不变、不重连），在途调用随后正常完成返回模型，会话不中断
