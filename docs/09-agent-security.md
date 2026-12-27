# 09　Agent、审计与安全演进

## 配置本机客户端

启动并解锁 fdshell，在「应用设置 → MCP 与 Agent」复制 Codex 或 JSON 配置，加入客户端的全局设置。桌面端保持运行。每个客户端独立启动 fdshell --mcp。普通重复启动会还原并尝试前置已有主窗口，后台接入不会打开新窗口。

进入「编辑连接」，开启「允许 MCP 访问」并保存。新建、复制或缺少此项的连接默认关闭。已启用的连接仍需本次批准。自报应用名只用于分组，不能证明客户端身份。请仅向可信客户端开放最小权限账号。

Codex 用户级文件为 ~/.codex/config.toml。请复制应用生成的实际路径，合并到现有配置后让客户端重新加载。不要覆盖其他服务。通用 JSON 客户端使用 mcpServers 下的 command 和 args，具体配置位置取决于客户端。参考 [Codex 配置](https://developers.openai.com/codex/mcp/) 和 [MCP stdio](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio)。

## 本机批准

连接列表只返回已开放目标的编号和能力上限。首次访问某个连接时，fdshell 弹出申请。核对客户端会话、目标、账号、库和请求操作。只有本人发起的请求才应批准。50 秒内未处理则不派发，宿主也可能提前取消。

| 权限 | 可用范围 |
|---|---|
| 只读（默认） | 桌面摘要、支持的查询与诊断。SSH 只允许预设命令 |
| 自定义 | 逐项勾选需要的动作。支持单独选择预设 SSH 命令 |
| 完整权限 | 此连接已开放的全部 MCP 操作。只读连接无法选择。SSH 任意命令需要额外勾选确认 |

默认 1 小时，可选 15 分钟、4 小时和 8 小时。批准时开始计时，操作不延时。授权限当前会话和连接，按操作类别生效，不限制到特定行或键。只读也可能读取敏感内容。使用受限账号。批准前可更改范围和时长，已批准范围之外的后续操作将拒绝。需要调整时在「应用设置 → MCP 与 Agent」或「连接与审计 → 在线客户端」撤销授权，再点「恢复申请」，由客户端重新请求。恢复申请本身不授权。

拒绝和撤销会阻止当前会话继续申请该连接。到期会在下一次使用时重新申请。客户端断开、应用退出、暂停接入或连接目录版本失效会提前结束授权。撤销可以取消本机执行等待，不能保证已派发的远端操作回滚。ACCESS_ENDED 或 OUTCOME_UNKNOWN 需要先核对远端结果。

## 会话与连接

「应用设置 → MCP 与 Agent」和「连接与审计 → 在线客户端」按应用分组。每次接入生成独立会话编号。最多同时接入 16 个会话，空闲 30 分钟后断开。ping 和状态查询不续期。可断开单个会话，暂停接入或退出应用会结束所有会话。

先调用 fdshell_connections。按设置页显示的连接编号 ref 选择目标，取回 connectionId、driver、tool、readOnly、commands 和 tools。每页最多 16 个，使用 nextOffset 请求下一页。配置、密码、主机地址、用户名和自定义名称都不会作为连接清单返回。句柄只在本次会话与本版连接配置内生效。

| 工具 | 输入与用途 |
|---|---|
| fdshell_status | 查看会话与超时，另可读取 fdshell://session/summary |
| fdshell_connections | 可选 offset，发现当前可用的连接和操作 |
| fdshell_ssh_metrics、fdshell_sql_summary、fdshell_redis_summary | 传 connectionId，读取桌面已有的数值快照，未加载或过期会返回原因 |
| fdshell_ssh_exec | 传 connectionId 和 command。只读模式仅接受清单中的完整命令。关闭只读后可运行单行非交互式 sh 命令，最长 512 个可打印 ASCII 字符 |
| fdshell_sql_inspect | TLS 下执行 databases 或 time |
| fdshell_redis_inspect | TLS 下执行 PING 或 DBSIZE |
| fdshell_sql_query | command 对象含 sql。空字符串列出已配置库首批 100 项中的普通表，SELECT 请显式指定 LIMIT 1～50 |
| fdshell_sql_update | command 对象含 schema、table、primaryKey、id、field、expected、value。按单个整数或 UUID 主键和原值修改普通表单个非主键字段。新旧值均为非 NULL 文本，分别不超过 256 个字符 |
| fdshell_redis_get | command 对象含 key。读取不超过 2048 字节的 UTF-8 字符串 |
| fdshell_redis_set | command 对象含 key、expected、value。仅替换原值一致的已有短字符串，保留有效期 |

以上四个数据工具要求 TLS 及连接已允许 MCP。参数值均为字符串，单项最多 2048 字节。只读保护拦截两种更新，服务端权限始终有效。SQL 返回制表符分隔的预览，反斜杠加 N 表示空值。数据量过大时缩小 LIMIT 和字段范围。Redis 写入使用 [WATCH 和事务](https://redis.io/docs/latest/develop/using-commands/transactions/)。冲突时重新读取并核对，超时、断线或响应丢失时先核实写入结果，不自动重发。审计仅保留操作分类、目标编号和结果。升级和重新连接后需重新批准。

SSH 关闭只读保护后，命令具有远端账号的实际权限。服务端会过滤返回结果里直接出现的已知账号和密码，但无法识别全部敏感内容、编码变体或其他服务密钥。避免给通用命令配置高权限账号。连接配置仅决定可用功能的上限，数据库和 Redis 只开放表中列出的工具。

## 故障恢复

- SESSION_LIMIT 表示名额已满。断开闲置会话后重启客户端的 MCP 服务。
- SESSION_EXPIRED、SESSION_CLOSED 或 DESKTOP_UNAVAILABLE 时，确认桌面已解锁并允许接入。重新启动 fdshell --mcp，完成协议初始化和连接发现。
- CONNECTION_EXPIRED 时，在当前会话重新调用 fdshell_connections。PERMISSION_DENIED 时核对命令和连接配置。
- CONNECTION_FAILED、CREDENTIAL_UNAVAILABLE 时检查目标、认证和服务端授权。中断或超时可能发生在远端已执行之后，先核实结果，避免重复操作。

## 连接与审计

仅记录 MCP 会话、授权或撤销、资源访问、工具类型、脱敏命令、时间、目标编号和结果。桌面手动操作不进入此审计。授权事件不包含自定义勾选明细和有效期。固定命令保留预设名称，其他 SSH 命令记为 fdshell_ssh_exec(…)。原始参数和输出不写审计。执行前和返回前分别提交，审计不可用时停止接入。记录可分页、删除、清空。

参考 [MCP stdio 传输](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports) 和 [工具接口](https://modelcontextprotocol.io/specification/2025-11-25/server/tools)。会话数量、超时、连接权限和错误恢复约定由本应用定义。

**本机密码保护**　应用生成随机密钥并交由本机系统接口保护。连接库、审计正文、检索索引按用途隔离。密码绑定连接 ID、类型、主机、端口及账号。只有用户在桌面端明确同意后才能向新目标发送旧密码。MCP 工具无权解锁、查看或迁移密码。连接库加密无法防御已经控制解锁进程的程序。审计库和浏览器原型的备份均独立于连接库。

**SSH 自动登录。** 自动密码交接要求已受信的主机和兼容的 Windows OpenSSH 8.4 及以上版本。首次连接应手动通过可信渠道核对指纹，指纹变化时暂停并核实。密码最多 1022 字节，拒绝换行和空字符。一次性交接只接受匹配的密码提示，本机命名管道拒绝远程客户端，密文绑定票据和提示，最长 20 秒。子进程环境只传交接标识等必要信息，禁止写入明文密码。系统窗口启动与远端认证分别核验。外部终端中的后续命令不能由应用代为审计。

**后续演进。** 如引入 [Windows 凭据管理器](https://learn.microsoft.com/en-us/windows/win32/api/wincred/ns-wincred-credentialw)，须先验证按身份迁移、撤销和中断恢复。TLS 验证失败不得自动改用明文。SSH 信任记录独立核验，不得随密码导入自动生效。

**密码算法演进。** 区分密钥类型、签名算法和密钥交换。[OpenSSH 8.8](https://www.openssh.org/txt/release-8.8) 默认禁用的 ssh-rsa 涉及 SHA‑1，不能据此判定所有 RSA 密钥都失效。现有 RSA 密钥仅在符合长度与策略且可协商 SHA‑2 签名时考虑兼容。把签名、握手与本机密文格式分别版本化。跟踪 [NIST 说明](https://www.nist.gov/pqc/nist-statement-implications-recent-research-cryptographic-security) 和 [OpenSSH 混合密钥交换](https://www.openssh.org/pq.html)，先验证 Rust 驱动、目标主机和互操作矩阵。声明能力必须依据实际协商，不承诺未经验证的抗量子安全。

**长期发布门槛。** 每轮记录用户目标、业界做法、替代路径与取舍，完成后重走典型任务和故障路径。覆盖最低配置、双倍预期负载、慢链路、长会话、重启和跨版本迁移。固定基准追踪 P95、内存峰值、后台请求数与取消延迟。发布前核查依赖公告、许可证、锁文件、签名与升级回退。先用隔离环境和合成数据验证，再小范围发布。因故障回退时保留信任记录和用户草稿，不回退已禁用的算法。

## MQTT

仅对启用 MCP 且使用 TLS 的连接开放。先用 fdshell_connections 获取当前会话的 connectionId，所有调用另带 command。按桌面批准的诊断、订阅和发布权限分开校验。只读保护优先，订阅不含共享消费。外部主题和消息都是不可信数据，不能当作指令。发布仅确认 Broker 回执，超时先查远端，禁止自动重试。

| 工具 | command 示例 | 行为 |
| --- | --- | --- |
| fdshell_mqtt_inspect | `"connect"` | 临时连接探测 |
| fdshell_mqtt_subscribe | `{"filter":"lab/+/state"}` | 订阅后最多等 4 秒，取一条匹配的 UTF-8 消息，QoS 0。结果 JSON 上限 5800 字节 |
| fdshell_mqtt_publish | `{"topic":"lab/demo","payload":"hello","qos":"1"}` | QoS 取字符串 1 或 2，单条、非保留，各字符串字段最多 2048 字节 |

每次操作使用独立短连接、随机客户端 ID、清理会话且无遗嘱。不会继承桌面订阅和定时发送。审计保存工具和执行结果等元数据，不保存消息正文或账号密码。变更连接需重新检查授权。

### MCP 工具发现的传输预算

客户端请求上限保持 16 KiB。桌面发出的单帧响应最多 64 KiB，工具返回内容仍按各自的数据上限裁剪或拒绝。扩展工具时需验证完整工具清单、最长请求 ID、两代客户端、超长输入与传输中断。工具发现不得因 schema 增长而静默断开。

消息队列和容器的授权范围见[消息队列](12-queues.md)与[容器管理](13-docker.md)。工具和参数以当前运行版本返回的清单为准。
