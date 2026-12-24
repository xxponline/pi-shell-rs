# Spec Delta

## MODIFIED Requirements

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
