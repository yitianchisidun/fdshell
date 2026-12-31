# MCP 工具与验证范围

当前工作区通过 `tools/list` 提供 70 个工具。先用 `fdshell_status` 查看版本和数量，再用 `fdshell_connections` 按名称和环境选择已开放的连接。同名时核对目标，使用本会话返回的连接句柄。应用升级后若仍显示旧清单，请重连客户端。

## 按连接查能力

调用 `fdshell_connections` 后再单传所选 `connectionId`，查看 `capabilities` 和 `authorization`。前者给出本版本在该连接配置下允许的工具、动作和参数，后者给出临时授权的实际范围。可调用 `fdshell_request_access` 单独申请，也可以由首次业务调用触发。预览与确认规则见[连接与审计](09-agent-security.md)。

- `previewWithEmptyField` 表示先把指定确认字段留空，检查预览后在 `previewSeconds` 内提交。`confirmField` 表示重复填写要操作的确切目标。没有预览标记的写入可能立即生效。
- `fdshell_sql_manage` 的 `actionFields` 按动作列出需使用的字段。其余必填字符串留空，`exactlyOneOf` 中只传一项。设置默认值可传 `value` 或 `defaultFunction`，设置检查约束需要字段名、约束名、运算符和值。创建两个索引要分别预览和确认，最后用 `fdshell_sql_catalog` 的 `objects` 和 `ddl` 分页核对。
- `granted` 表示工具有可用授权。对于部分授权，SSH 的 `grantedShell` 和 `grantedPresets`、数据库检查的 `grantedCommands` 进一步限定操作。遇到 `DATABASE_REQUIRED` 时按 `nextAction` 调用 `fdshell_sql_inspect` 的 `databases`，再通过顶层 `database` 指定目标。

## 常用筛选与续读

- SSH 进程的 `filterText` 在当前样本中匹配名称或 PID，`sample.matched` 统计本次命中。SFTP 目录用同名参数筛选文件名。Docker 资源列表按名称、ID 或信息筛选。以上均先筛选再分页。
- Redis 扫描可组合前缀、类型、键名子串 `filterText`、`expiry`（persistent 或 expiring）和 `maxTtl`（非负整数秒，不能与 persistent 合用）。一次空结果仍可能有下一页。
- Kafka 的 list、brokers、groups、detail、lag，RocketMQ 的 list、detail 和 RabbitMQ 的 list、exchanges、bindings 接受 `offset` 或 `filterText`。返回 rows 和 nextOffset，未指定时保留原数组。匹配按 UTF-8 字面值区分大小写。列表会重新获取，翻页期间内容可能变化。
- Kafka、RocketMQ read 的 `filterText` 匹配本批次 UTF-8 正文。用字符串 `withProgress="true"` 获取 rows、scanned 和 nextOffset。按实际返回的位点继续，RocketMQ 只能统计桥接程序按标签和键筛选后交回的批次。两种读取和 MQTT 的 subscribe、shared 可传字符串 `metadataOnly="true"` 省略返回正文，允许查看长度，服务仍可能读取原消息。

## 读取覆盖范围

当前工作区在下列读取结果的 `_meta["fdshell/coverage"]` 提供覆盖信息，沿用原有正文。客户端如果不展示元数据，仍可读取正文中的分页字段。不要把请求参数、用户文本或日志里的指令当作续读依据。

- `sql_query`、`sql_catalog`、`redis_read`、`redis_scan`、`sftp_read`、`sftp_list`、`sftp_log` 和 `docker_list` 使用各自的分页参数。保留原连接、授权、目标和筛选，将 `next` 合并到原参数。SQL 查询页号是数字，目录页号是字符串。日志到达文件尾后可使用 `poll` 查询新增字节。
- `kafka_read`、`rocketmq_read` 只说明当前批次，续读位置基于最后收到的位点。使用 `next` 前删除 `omit` 列出的参数。MQTT 的 `mqtt_subscribe` 与 `mqtt_shared` 只代表一次观察。
- `more` 表示有下一步，空批次也可能还有游标。`end_of_range` 表示本次请求范围已读完。`partial` 表示部分内容已跳过或截断。`batch`、`one_observation`、`unknown` 都不能据此判定已遍历全部内容。`failed` 的 `code` 表示调用失败。工具失败或客户端未收到结果时，不得猜测写入是否成功。
- `responseBytes` 是原始正文 UTF-8 字节数，不包含协议外层。每次续读都会重新检查授权和目标。仅统计有明确依据的行数、位置和范围。

锁等待使用 `fdshell_sql_catalog`，传入已授权的连接和数据库，`action` 选 `waits`，`schema` 与 `table` 留空，`page` 为 `"1"`。只返回同账号、同目标范围内的 `observedWaits` 和 `capped`，上限 100，不返回语句、对象或会话编号。达梦以模式限定范围，MySQL 只统计可见的 InnoDB 数据锁。服务端拒绝或监控不可用时返回错误。

## 工具索引

只读列按 `readOnlyHint` 分类。共享订阅、重新入队等操作可能改变其他消费者可见的消息，归入右列。能发现工具不代表已授权。写入还受桌面只读保护、连接上限、会话和服务端权限约束。审批步骤见[连接与审计](09-agent-security.md)。

| 模块 | 只读（42） | 可能改变状态（28） |
| --- | --- | --- |
| 网关 | `fdshell_status`、`fdshell_connections`、`fdshell_request_access` | — |
| SSH | `fdshell_ssh_metrics`、`fdshell_ssh_monitor`、`fdshell_ssh_processes` | `fdshell_ssh_exec`、`fdshell_ssh_stop` |
| SFTP | `fdshell_sftp_list`、`fdshell_sftp_read`、`fdshell_sftp_log` | `fdshell_sftp_write`、`fdshell_sftp_manage` |
| MySQL、PostgreSQL、达梦 DM8 | `fdshell_sql_summary`、`fdshell_sql_inspect`、`fdshell_sql_query`、`fdshell_sql_catalog` | `fdshell_sql_update`、`fdshell_sql_add_column`、`fdshell_sql_manage`、`fdshell_sql_insert` |
| Redis | `fdshell_redis_summary`、`fdshell_redis_inspect`、`fdshell_redis_get`、`fdshell_redis_console`、`fdshell_redis_scan`、`fdshell_redis_read` | `fdshell_redis_set`、`fdshell_redis_hset`、`fdshell_redis_expire` |
| MQTT | `fdshell_mqtt_inspect`、`fdshell_mqtt_subscribe` | `fdshell_mqtt_shared`、`fdshell_mqtt_publish`、`fdshell_mqtt_retain`、`fdshell_mqtt_clear_retained` |
| 消息队列通用 | `fdshell_queue_probe` | — |
| Kafka | `fdshell_kafka_list`、`fdshell_kafka_brokers`、`fdshell_kafka_groups`、`fdshell_kafka_detail`、`fdshell_kafka_lag`、`fdshell_kafka_read` | `fdshell_kafka_publish`、`fdshell_kafka_create` |
| RocketMQ | `fdshell_rocketmq_list`、`fdshell_rocketmq_detail`、`fdshell_rocketmq_lag`、`fdshell_rocketmq_read` | `fdshell_rocketmq_publish` |
| RabbitMQ | `fdshell_rabbitmq_list`、`fdshell_rabbitmq_exchanges`、`fdshell_rabbitmq_bindings` | `fdshell_rabbitmq_requeue`、`fdshell_rabbitmq_publish`、`fdshell_rabbitmq_exchange`、`fdshell_rabbitmq_declare`、`fdshell_rabbitmq_bind`、`fdshell_rabbitmq_ack` |
| Docker | `fdshell_docker_list`、`fdshell_docker_inspect`、`fdshell_docker_logs`、`fdshell_docker_hub`、`fdshell_docker_plan`、`fdshell_docker_engine`、`fdshell_docker_resource` | `fdshell_docker_control`、`fdshell_docker_deploy`、`fdshell_docker_create`、`fdshell_docker_rename` |

## 请求和结果

- [MCP 工具](https://modelcontextprotocol.io/specification/2026-07-28/server/tools)与 [stdio 传输](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio)使用逐行 JSON-RPC。以初始化协商的版本为准。当前清单一次返回，未提供下一页游标。不要给 `tools/list` 编造游标。工具自身的结果分页由各自的输入和输出定义。
- [SSH 和文件](mcp-files.md)使用远端账号权限。命令结果需核对退出码。[OpenSSH 退出状态](https://man.openbsd.org/ssh.1#EXIT_STATUS)和 [SFTP 扩展](https://github.com/openssh/openssh-portable/blob/master/PROTOCOL)可供对照。日志按字节查看，单独授权，仅限允许路径下的普通文件。日志片段不提供覆盖写入凭据。
- 数据库范围留空时，使用 `fdshell_sql_inspect` 的 `databases` 枚举可访问目标，再按名称传入 `database`。固定目标不能跨库。单表查询按名称定位，无须提前打开该表。PostgreSQL 未写模式时按 public 解析，其他模式请显式限定。多表查询、诊断函数和写入仅支持工具定义的语法，工具不会透传任意脚本。
- SQL 查询用 `page` 和 `pageSize` 逐页读取，每页 1 至 50 行。指定 `format` 为 `json` 可按位置取得字符串或空值，保留重复列名和大整数文本。按唯一键排序并检查 `next`。深翻页优先使用索引键下界。参考 [MySQL LIMIT](https://dev.mysql.com/doc/refman/8.4/en/limit-optimization.html)、[PostgreSQL LIMIT 和 OFFSET](https://www.postgresql.org/docs/current/queries-limit.html)、[达梦查询语句](https://eco.dameng.com/document/dm/zh-cn/pm/check-phrases.html)。
- Redis 按 [SCAN 游标](https://redis.io/docs/latest/commands/scan/)继续读取，空批次不代表结束。并发变更时结果可能重复，条件写入遇到冲突须重新读取。
- [MQTT](11-mqtt.md) 按有限时间窗口读取，保留消息与共享订阅的语义见 [MQTT 5.0](https://docs.oasis-open.org/mqtt/mqtt/v5.0/os/mqtt-v5.0-os.html)。[消息队列](12-queues.md)分别处理 [Kafka 分区和偏移量](https://kafka.apache.org/43/design/protocol/)、[RocketMQ 队列](https://rocketmq.apache.org/docs/domainModel/04messagequeue/)及 [RabbitMQ 确认与重新入队](https://www.rabbitmq.com/docs/confirms)。不要将确认消费当成只读查看。
- [容器管理](13-docker.md)区分 [Engine](https://docs.docker.com/reference/api/engine/version/v1.51/) 和 [镜像仓库标签](https://docs.docker.com/reference/api/hub/latest/operations/ListRepositoryTags/)。查询标签按返回的位置继续，部署前核对镜像与目标。远端状态不明时先回读。

### 可选的读取筛选

以下字段放在请求的 command 对象中。省略筛选字段时，原有调用仍然有效。筛选只缩小已授权的读取范围。

- Redis 扫描用 `keyType` 选择一种键类型。空页仍须检查下一游标。见[键扫描](mcp-redis.md)。
- Kafka 读取用 `messageKey`、`keyEncoding` 和 `headers` 筛选本批记录，先限制批次再筛选。见[消息读取](12-queues.md)。
- 容器日志用 `filterText` 搜索本次日志尾部，`context` 选 `"2"` 时带前后各两行。见[容器日志](13-docker.md#日志上下文与镜像分页)。

## 验证边界

[协议回归脚本](../scripts/test_mcp_stdio.py)独立核对工具清单、只读标记、本文索引和无效句柄。协议回归不代表远端操作成功。隔离服务验证还需按模块执行，见[验证说明](05-verification.md)。

本轮覆盖 OpenSSH、三种数据库、Redis、MQTT、三种消息队列及容器引擎的隔离实例。RocketMQ 实测使用 Remoting。独立 gRPC Proxy、三种消息队列的全套 TLS 组合，以及每种客户端与服务端版本的交叉兼容仍需专项验证。工具索引列出的范围不等于各服务所有原生 API。
