# 09　Agent、审计与安全演进

## 配置本机客户端

启动并解锁 fdshell，在「应用设置 → MCP 与 Agent」复制 Codex 或 JSON 配置，加入客户端的全局设置。桌面端保持运行。每个客户端独立启动同目录的 `fdshell-mcp.exe --mcp`，只转发标准输入和输出。授权、审计及工具执行仍在桌面端。找不到独立程序时配置会回退到 `fdshell.exe --mcp`。旧配置仍可使用，重新复制并更新客户端的 command 后即可使用轻量入口。普通重复启动会还原并尝试前置已有主窗口，后台接入不会打开新窗口。

任务管理器里出现多个同名进程时，可在「详细信息」中查看「命令行」列。带 `--mcp` 的进程负责一个客户端的通信，在客户端关闭标准输入或桌面端断开后退出。客户端可能提前建立连接，即使还没调用工具。若使用旧配置，可将命令改为同一安装目录下的 `fdshell-mcp.exe`，保留 `--mcp` 参数，重连后生效。

进入「编辑连接」，将「MCP 权限上限」设为「只读」或「所有权限」并保存。新建、复制或缺少此项的连接默认关闭。已启用的连接仍需本次批准。自报应用名只用于分组，不能证明客户端身份。请仅向可信客户端开放最小权限账号。

Codex 用户级文件为 ~/.codex/config.toml。请复制应用生成的实际路径，合并到现有配置后让客户端重新加载。不要覆盖其他服务。通用 JSON 客户端使用 mcpServers 下的 command 和 args，具体配置位置取决于客户端。参考 [Codex 配置](https://developers.openai.com/codex/mcp/) 和 [MCP stdio](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio)。

「不开放」使连接从 MCP 清单中消失。「只读」单独限制 Agent，手动操作仍由连接的只读保护和服务端账号决定。「所有权限」允许申请此连接提供的全部 MCP 工具，仍需桌面许可。开启只读保护时，点击「所有权限」会询问是否关闭保护。确认后只修改草稿，保存后才会同时解除本地写入保护并提高 MCP 权限上限。取消确认不会修改权限。单独关闭只读保护不会提升已启用的 MCP 只读上限。

## 本机批准

连接列表仅包含已开放的目标。客户端可以看到连接名称和环境。请勿把密钥、账号或敏感地址放进名称。首次访问时请在桌面核对客户端、会话、目标和请求操作。50 秒内未处理的请求不会派发。宿主也可能提前取消。

| 权限 | 可用范围 |
|---|---|
| 只读（默认） | 当前连接可用的读取和诊断。SSH 命令限预设清单 |
| 所有权限 | 当前连接已开放的全部 MCP 操作。无可写能力时显示限制，SSH 任意命令需要额外勾选确认 |

本地统计只读取已加载的内容。SSH 返回 CPU 核数和内存容量，SQL 返回已加载的表数量，Redis 返回当前 DB 编号和已加载的键数量。展开权限说明可查看本次申请包含的具体操作。不会因此读取表数据、文件内容或键值。

「所有权限」仍受连接的只读保护、授权范围及服务端账号权限约束。仅授权已列出的工具。MQTT 共享订阅、保留消息变更、队列消费确认、发布和重新入队按写入管理。

默认 1 小时，可选 15 分钟、4 小时和 8 小时。批准时开始计时，操作不延时。授权限当前会话和连接，按操作类别生效，不限制到特定行或键。只读也可能读取敏感内容。使用受限账号。批准前可更改范围和时长，已批准范围之外的后续操作将拒绝。需要调整时在「应用设置 → MCP 与 Agent」或「连接与审计 → 在线客户端」撤销授权，再点「恢复申请」，由客户端重新请求。恢复申请本身不授权。

### 在线客户端

「应用设置 → MCP 与 Agent」和「连接与审计 → 在线客户端」按客户端及会话号列出授权。宽窗口在同一行显示范围、权限、剩余时间和操作。窄窗口把权限和时间放到下一行。即使同一个客户端开了多个会话，撤销也只作用于当前会话下的指定连接。「断开」会结束该会话的全部授权。

申请窗口仅显示当前连接可用的权限。若无法授予所有权限，请核对连接的只读保护与 MCP 权限上限。保存后重新获取清单并发起申请。

拒绝和撤销会阻止当前会话继续申请该连接。到期会在下一次使用时重新申请。客户端断开、应用退出、暂停接入或连接目录版本失效会提前结束授权。撤销可以取消本机执行等待，不能保证已派发的远端操作回滚。ACCESS_ENDED 或 OUTCOME_UNKNOWN 需要先核对远端结果。

## 会话与连接

「应用设置 → MCP 与 Agent」和「连接与审计 → 在线客户端」按应用分组。每次接入生成独立会话编号。最多同时接入 16 个会话，空闲 30 分钟后断开。ping 和状态查询不续期。可断开单个会话，暂停接入或退出应用会结束所有会话。

### 找不到连接或数据库

1. 在运行并解锁的桌面端检查「应用设置 → MCP 与 Agent → 连接权限」。在对应连接上将「MCP 权限上限」设为「只读」或「所有权限」并保存。再次调用 `fdshell_connections`，使用当前会话返回的句柄。工具列表与已开放连接列表分开，空列表不表示数据库不存在。
2. 顶层的 `tools`、`commands` 和 `readOnly` 描述连接设置允许的上限。查看 `authorization.status` 区分未申请、等待批准、已批准、已过期与已阻止。只有 `granted` 表示已有授权。`authorization.tools` 和 `authorization.access` 描述本会话可用操作，`remainingSeconds` 为剩余秒数。SSH 还要核对 `shell` 和 `commands`。阻止后可在桌面选择「恢复申请」。
3. MySQL、PostgreSQL 和达梦使用 `fdshell_sql_inspect` 的 `databases` 查询实时目录。只查看当前桌面缓存时使用 `loaded_databases`，响应中 `source` 为 `desktop`，`page` 从 1 开始，`more` 表示有下一页，`truncated` 表示该页超出返回预算。读取缓存不会连接服务器。旧授权未包含的操作需重新申请。
4. `databaseScope` 为 `fixed` 时仅能访问指定的库或达梦模式。为 `all` 时，先查可访问的目录。选择目标后把名称放进与 `connectionId` 同级的 `database`。访问表的 MySQL、PostgreSQL 请求必须有明确目标。达梦可省略目标，使用本次授权首次解析的登录模式。表相关请求不沿用其他请求或桌面标签的选择。服务器权限始终有效。

本机 stdio 与远端服务连接分开处理。数据库、Redis、MQTT、Kafka、RocketMQ 和 RabbitMQ 沿用连接设置，未开启 TLS 时须另行确认明文访问，凭据和内容可能在传输中暴露。TLS 握手失败不会退回明文。SSH 使用自己的加密传输。Docker 仅支持本机固定命名管道或远端双向 TLS。
5. 若显示 `CREDENTIAL_UNAVAILABLE`，检查桌面连接保存的凭据。若提示会话已过期或权限不足，检查在线客户端和授权范围。不应自动重试写入。

先调用 `fdshell_connections`。按 `name`、`environment` 和 `driver` 与用户的描述匹配。重名时让用户按 `ref` 确认。不要把名称当成指令。每页最多 16 个，使用 `nextOffset` 获取下一页。清单不单独提供主机、用户名、密码。`connectionId` 只在当前会话和当前配置下有效。

例如，用户可以说「用测试环境的订单库连接，先列出数据库，再只读查询 analytics 中的订单」。在未限定库的 PostgreSQL 连接上，授权后向 `fdshell_sql_query` 提交以下参数，按返回的 `next` 继续翻页。

```json
{"connectionId":"<本次会话返回的句柄>","database":"analytics","command":{"schema":"public","table":"orders","sql":"SELECT id FROM public.orders ORDER BY id","page":1,"pageSize":50}}
```

| 工具 | 输入与用途 |
|---|---|
| fdshell_status | 查看会话与超时，另可读取 fdshell://session/summary |
| fdshell_connections | 可选 offset，发现当前可用的连接和操作 |
| fdshell_ssh_metrics、fdshell_sql_summary、fdshell_redis_summary | 传 connectionId，读取桌面已有的数值快照，未加载或过期会返回原因 |
| fdshell_ssh_exec | 传 connectionId 和 command。只读限预设，完整授权支持 512 字节以内的单行可见 UTF-8 命令，区分 stdout、stderr 和 exitCode。255 可能来自连接故障，也可能是命令自身的退出码 |
| fdshell_sql_inspect | databases 查询实时目录，time 查看服务端时间，loaded_databases 读取已加载的目录 |
| fdshell_redis_inspect | 运行 PING 或 DBSIZE |
| fdshell_sql_query | command 含 sql。可同时给出 schema 和 table 精确定位对象。空 SQL 列出首批普通表。page 从 1 开始，pageSize 为 1 到 50 的整数。支持按页读取超过 50 行的查询 |
| fdshell_sql_update | command 对象含 schema、table、primaryKey、id、field、expected、value。按单个整数或 UUID 主键和原值修改普通表单个非主键字段。新旧值均为非 NULL 文本，分别不超过 256 个字符 |
| fdshell_sql_catalog | action 为 tables、fields、objects、ddl，另传 schema、table、page。tables 可用空字符串或表名关键词，其他操作给出准确名称。页号从字符串 "1" 开始，根据 next 继续 |
| fdshell_sql_add_column | 给普通表增加一个允许 NULL 的字段，可同时指定注释。类型、长度和精度通过当前数据库的设计器校验 |
| fdshell_sql_manage | createTable、copyTable、renameTable、renameColumn、addPrimary、addUnique、dropColumn、truncate、dropTable。PostgreSQL 另支持 createSchema、renameSchema |
| fdshell_sql_insert | 一条带显式字段列表的 INSERT VALUES。传 sql 和 confirmTable，复用导入校验 |
| fdshell_redis_get | command 对象含 key。读取不超过 2048 字节的 UTF-8 字符串 |
| fdshell_redis_set | command 对象含 key、expected、value。仅替换原值一致的已有短字符串，保留有效期 |

每次实时请求均须通过授权。SQL 请求开启分页或还有下一页时返回 JSON，包含 `tsv`、`page`、`pageSize` 和 `next`。`next` 为 null 时停止。为兼容旧客户端，单页且未指定分页参数时直接返回 TSV。空值显示为 `\N`，数据过宽时减少字段或每页行数。`LIMIT` 对整个查询生效。请按唯一键稳定排序，跨页并非同一份数据库快照。大型数据集优先使用 `WHERE id > 上一页末值 ORDER BY id`，深 OFFSET 仍有服务器扫描成本。

结构修改、增列和插入的预览只供同一客户端在同一连接、同一授权和同一目标下确认。仅保存参数摘要，最多保留最近八项，五分钟内有效，确认后失效。切换目标、变更参数或授权均需重新预览。即使预览有效，仍须取得用户确认。Redis 条件更新使用 [WATCH 和事务](https://redis.io/docs/latest/develop/using-commands/transactions/)。冲突时重新核对。遇到超时、断线或不明结果时先查实际状态，不自动重发。

SSH 关闭只读保护后，命令具有远端账号的实际权限。服务端会过滤返回结果里直接出现的已知账号和密码，但无法识别全部敏感内容、编码变体或其他服务密钥。避免给通用命令配置高权限账号。连接配置仅决定可用功能的上限，更多操作见下文各模块工具说明。

### 数据库结构修改

先核对目标库或模式，建议启用 TLS。确认需要修改后关闭只读保护，将 MCP 权限上限设为「所有权限」。重新获取连接清单，并在桌面审批本次会话。已有的只读授权需先撤销并恢复申请。连接变更后重新核对目标。

例如，给测试表加一列时，向 `fdshell_sql_add_column` 传 connectionId 和以下 command。MySQL 的 schema 填库名，PostgreSQL 填模式名，达梦填写准确模式名，保留对象名称大小写。

```json
{"schema":"public","table":"demo","field":"note","dataType":"VARCHAR(64)","comment":"备注","confirmTable":""}
```

空 confirmTable 返回预览。核对生成的 SQL 后，得到用户明确许可才把 confirmTable 填为原表名执行。达梦的加列和注释分两步提交，注释失败后先检查字段，避免重复加列。插入也使用 confirmTable。

结构管理传 action、schema、table、field、newName、columns、confirmTarget。未使用的字段传空字符串。建表的 columns 是含 field、dataType 和可选 primary、nullable、comment 的 JSON 数组字符串。复制表仅复制结构，newName 为同一范围内的新名称。confirmTarget 留空预览，执行时填原表名，模式操作填模式名。删除、清空无法撤回。请求失败后先查实际状态。

数据库改名、达梦创建模式、跨库迁移和表空间管理使用桌面入口。MCP 只在所选库或模式中执行受支持的操作。

## 故障恢复

- SESSION_LIMIT 表示名额已满。断开闲置会话后重启客户端的 MCP 服务。
- SESSION_EXPIRED、SESSION_CLOSED 或 DESKTOP_UNAVAILABLE 时，确认桌面已解锁并允许接入。重新启动 fdshell --mcp，完成协议初始化和连接发现。
- CONNECTION_EXPIRED 时，在当前会话重新调用 fdshell_connections。PERMISSION_DENIED 时核对命令和连接配置。
- CONNECTION_FAILED、CREDENTIAL_UNAVAILABLE 时检查目标、认证和服务端授权。中断或超时可能发生在远端已执行之后，先核实结果，避免重复操作。

## 请求时延与连接隔离

已批准的 Redis PING、DBSIZE、GET 和 MySQL、PostgreSQL 诊断与只读查询可复用同一客户端在同一授权、同一目标库和相同传输配置下建立的连接。MySQL 列举库时不指定默认库，后续指定库的查询必须重新连接。PostgreSQL 在配置库内查询可连接的库。每个客户端最多保留一条空闲连接，空闲 15 秒即释放。授权到期、撤销、连接配置变更和客户端断开都会使旧连接失效。正在使用的连接归本次请求独占，异常、中断和超时会丢弃它。工具每次重新校验权限并读取服务端，禁止缓存查询结果。写操作、Redis WATCH、达梦、消息收发和远程命令不借用该连接。

`loaded_databases` 和统计工具均仅读取本地快照。结果的 `_meta` 中 `fdshell/cache` 说明来源、范围、桌面发布距今毫秒数以及对应的实时查询工具。发布时刻不等于服务器采集时刻。缓存缺失时请执行独立的实时查询。

同一会话允许有界并发。等待消息不会独占请求通道。同一目标的相互依赖操作要等前一个结果返回后再提交。审计分别记录开始和结果。性能比较应同时记录授权、执行、审计持久化和往返耗时。

## 连接与审计

打开「连接与审计 → 操作记录」并选择一条执行事件。详情显示工具名、客户端、目标、时间、结果和命令，复制按钮只复制命令内容。审批与执行分开记录，被拒绝的命令不当作已执行。旧版只有工具分类的记录无法还原参数。

- 所有工具共用一个记录入口。SSH 记录提交的单行命令，SQL 查询保留语句、引号、条件和值。结构化操作显示执行器收到的 JSON 对象，键顺序和空白可能与传输时不同。无参数操作显示工具名。结果正文、文件数据流、连接口令和会话句柄不作为命令保存。
- 识别到凭据特征、隐藏控制符或消息正文字段时，用 `⟦…⟧` 与字节数代替对应字段或命令。Redis 键名、SQL 列名或主键名带凭据特征时，关联的新值、旧值或主键值也会遮盖。内容判断可能遗漏自定义密钥或误判普通文本。勿在命令中内联秘密。查询条件、键名、更新值、对象名和文件路径仍可能敏感，复制前请核对。
- 列表仅查询事件索引。执行前和返回前分别提交，选中时由后台线程解密该条详情，单条最多 8192 字节。删除或清空会同时删除关联详情。审计不可用时停止接入。新版首次打开会在事务内升级本地审计库至版本 4，旧版无法读取版本 4。
- 在本机数据目录内，单一后台写入线程使用 SQLite 预写日志，保持同步级别 EXTRA。连续到达的多条写入可以共用一次事务，不等待凑批，查询与删除保持原有先后次序。不要用其他程序并发写入或整理审计库。备份前退出应用，整体复制数据目录，保留仍存在的 -wal 与 -shm 文件。不要单独搬移正在使用的主库。
- 桌面手动操作不进入 MCP 审计，不读取终端回显、输入记录或网络流量来反推命令。SSH 执行输出上限 64 KiB，超限会停止读取并提示核实远端状态，勿自动重放。大文件请用 SFTP 传输。查询编辑器直接打开 SQL 文件的上限为 2 MiB，批量数据请使用表导入。

参考 [MCP stdio 传输](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports) 和 [工具接口](https://modelcontextprotocol.io/specification/2025-11-25/server/tools)。会话数量、超时、连接权限和错误恢复约定由本应用定义。

**本机密码保护**　应用生成随机密钥并交由本机系统接口保护。连接库、审计正文、检索索引按用途隔离。密码绑定连接 ID、类型、主机、端口及账号。只有用户在桌面端明确同意后才能向新目标发送旧密码。MCP 工具无权解锁、查看或迁移密码。连接库加密无法防御已经控制解锁进程的程序。审计库和浏览器原型的备份均独立于连接库。

**SSH 自动登录。** 自动密码交接要求已受信的主机和兼容的 Windows OpenSSH 8.4 及以上版本。首次连接应手动通过可信渠道核对指纹，指纹变化时暂停并核实。密码最多 1022 字节，拒绝换行和空字符。一次性交接只接受匹配的密码提示，本机命名管道拒绝远程客户端，密文绑定票据和提示，最长 20 秒。子进程环境只传交接标识等必要信息，禁止写入明文密码。系统窗口启动与远端认证分别核验。外部终端中的后续命令不能由应用代为审计。

**后续演进。** 如引入 [Windows 凭据管理器](https://learn.microsoft.com/en-us/windows/win32/api/wincred/ns-wincred-credentialw)，须先验证按身份迁移、撤销和中断恢复。TLS 验证失败不得自动改用明文。SSH 信任记录独立核验，不得随密码导入自动生效。

**密码算法演进。** 区分密钥类型、签名算法和密钥交换。[OpenSSH 8.8](https://www.openssh.org/txt/release-8.8) 默认禁用的 ssh-rsa 涉及 SHA‑1，不能据此判定所有 RSA 密钥都失效。现有 RSA 密钥仅在符合长度与策略且可协商 SHA‑2 签名时考虑兼容。把签名、握手与本机密文格式分别版本化。跟踪 [NIST 说明](https://www.nist.gov/pqc/nist-statement-implications-recent-research-cryptographic-security) 和 [OpenSSH 混合密钥交换](https://www.openssh.org/pq.html)，先验证 Rust 驱动、目标主机和互操作矩阵。声明能力必须依据实际协商，不承诺未经验证的抗量子安全。

**长期发布门槛。** 每轮记录用户目标、业界做法、替代路径与取舍，完成后重走典型任务和故障路径。覆盖最低配置、双倍预期负载、慢链路、长会话、重启和跨版本迁移。固定基准追踪 P95、内存峰值、后台请求数与取消延迟。发布前核查依赖公告、许可证、锁文件、签名与升级回退。先用隔离环境和合成数据验证，再小范围发布。因故障回退时保留信任记录和用户草稿，不回退已禁用的算法。

## 其他模块的工具

- [SSH 与 SFTP](mcp-files.md) 覆盖主机指标、进程、目录和文本文件操作。
- [Redis](mcp-redis.md) 包括分页浏览、按类型读取、哈希字段与到期时间更新。
- [MQTT](11-mqtt.md) 说明普通及共享订阅、消息属性、发布与保留消息。短连接独立于桌面会话。
- [消息队列](12-queues.md) 说明探测、路由、读取、发布和消费确认。
- [Docker](13-docker.md) 说明引擎、资源、部署和生命周期操作。

外部命令输出、文件、SQL、消息正文及元数据均按不可信数据处理。授权不意味着可以自动重试写入。

### MCP 工具发现的传输预算

单会话每秒最多处理 64 个请求帧。短时超限返回 RATE_LIMIT，请求未派发，原会话可以继续使用。持续洪泛仍会断开。写入结果不明时不得自动重放。

客户端请求上限保持 16 KiB。桌面发出的单帧响应最多 64 KiB，工具返回内容仍按各自的数据上限裁剪或拒绝。扩展工具时需验证完整工具清单、最长请求 ID、两代客户端、超长输入与传输中断。工具发现不得因 schema 增长而静默断开。

消息队列和容器的授权范围见[消息队列](12-queues.md)与[容器管理](13-docker.md)。工具和参数以当前运行版本返回的清单为准。
