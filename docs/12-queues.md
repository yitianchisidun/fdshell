# 消息队列

为 Kafka、RocketMQ 和 RabbitMQ 分别创建连接。仅在隔离环境验证发布与消费。

## 操作入口

侧栏选择“消息队列”后点击加号。先选驱动，再填写主机和端口。三种连接共用分类，分别保存认证、只读保护、目录和授权。原有 MQTT 仍是独立分类。双击连接打开并加载资源列表，刷新保留上次成功内容。点击资源切换工作区。拖动分隔线调整资源区和发布区，双击恢复。窄窗口用左上角切换资源区。

| 驱动 | 连接 | 读取与管理 | 写入 |
|---|---|---|---|
| Kafka | 单 Bootstrap 地址，默认 9092。可匿名、SASL/PLAIN、SCRAM-SHA-256 或 SCRAM-SHA-512 | 主题、Broker、分区首尾位点与 Leader、消费组和 Lag。选分区后按最新、指定位点或时间读取 | 创建主题，指定分区和可选 Key 发布，等待同步副本确认 |
| RocketMQ | Remoting 默认 9876，gRPC Proxy 默认 8081。按需填写命名空间和凭据 | 主题路由、Broker 与逻辑队列、时间或位点、标签过滤、当前批次 Key 精确筛选。填消费组可看所选队列积压 | 普通消息支持 Key 和单个 Tag。Remoting 指定主节点和队列，gRPC 由 Proxy 分配 |
| RabbitMQ | AMQP 0-9-1，TLS 默认 5671，明文 5672。指定 Virtual host。列表使用 Management HTTP API，TLS 默认 15671，明文 15672，可改端口 | 队列、消费者数量、交换机和绑定。管理接口关闭时可直接填写队列名。获取再入队需要写权限 | 创建持久队列、交换机及队列绑定。默认交换机使用队列名，其他交换机指定路由键。发布使用 mandatory 和确认。确认取出仅移除一条 |

TLS 默认开启，请匹配实际监听端口和证书。凭据按目标绑定。未保存密码时在工作区临时输入后按 Enter 或刷新。初次打开保持只读。允许发布时请在编辑连接中关闭只读保护，点击“写消息”展开编辑区，默认正文为 hello 示例。核对主题、分区或路由键后点一次“发布”即发送，无需再次确认。发送期间按钮禁用，收到服务端回执后才显示“已发布”。若结果未知，先核对服务端再决定是否重发。选中消息可复制或填入发布区。通过左侧切换主题保留本次打开期间的正文草稿。消息支持文本和 JSON，二进制以十六进制显示。时钟按钮提供时间戳和最近区间起点。

## 最近访问和独立监听

连接在本机加密保存最近访问的 20 个主题或队列。重开时先加载服务端资源，自动定位仍可访问的最近目标。可从「最近访问」切换或清空历史。消息正文、发布草稿和监听任务不写入历史文件。重开不会自动取消息。

- 点击读取旁的播放按钮开始监听。切换目标不会停止其他监听。顶部「监听中」可返回目标或逐项暂停。刷新期间仍可通过工具栏或「监听中」暂停已有监听。切换主题、分区或 Broker 队列后只显示对应目标的消息和详情。每个连接最多同时监听 8 项，关闭标签会停止全部监听。
- Kafka 按主题与分区、RocketMQ 按主题与 Broker 队列分别跟踪。每轮最多取 20 条，首次从最近一批开始，再按下一位点继续。轮询间隔约 3 秒，连接内串行执行，不提交消费组位点。手动读取会停止该分区的跟踪，避免和历史查询混杂。
- RabbitMQ 监听只刷新队列状态，包含待投递、待确认和消费者数。取出、重新入队和确认仍需单独操作。
- 点击消息行可直接打开详情。操作错误可以手动关闭，8 秒后自动收起。
- 右键点击消息行可复制原始正文或删除本地记录。二进制按 Base64 复制，空载荷和空值仅提供删除操作。该操作对只读连接也可用。
- 删除只移除当前标签中的这一条及其监听缓存。切换分区后返回不会从缓存恢复它。删除不会提交消费位点、确认 RabbitMQ 投递或删除服务器消息。重新从服务器读取时，同一条消息仍可能出现。

## 如何选择 RocketMQ 接入方式

先在集群或云控制台查看接入点类型、监听端口、TLS 要求及授权范围。开源和商用都可能提供多种接入点。端口只作为初始值，切换协议保留手工修改的端口。

| 已知信息 | 在 fdshell 中选择 | 如何验证 |
|---|---|---|
| 4.x NameServer 或保留兼容入口的 5.x | Remoting | 不填主题时请求主题列表。限制目录权限的账号填写已授权主题，仅验证路由。还需能访问路由返回的 Broker |
| 5.x Proxy 的 gRPC 接入点 | gRPC | 必填一个已存在的主题，通过 QueryRoute 验证。左侧列出验证过的配置主题，其他主题可在工作区手动输入后刷新路由 |
| 托管服务提供标准兼容接入点 | 依控制台选择上面一种 | 只在服务要求时填写实例命名空间和 AccessKey、SecretKey。主题填写未加租户前缀的名称。Remoting 使用命名空间前缀，gRPC 使用资源字段和请求元数据 |
| 厂商私有 ONS SDK、HTTP API 或额外的令牌交换 | 暂未接入 | 先确认是否另有标准兼容端点。不要将 HTTP 地址或控制台网址直接填入主机 |

## 查询、发布与二级面板

- “最新”可切换为精确位点或时间，支持近 5 分钟、1 小时、24 小时和毫秒时间戳。应用后点击读取。消息时间、详情、时间定位预览与审计使用 Windows 本地时区。接收时没有服务器时间戳的消息显示本机记录时间。传输和归档保留 Unix 时间。
- 选中消息后点详情可逐项复制时间、主题、队列、Key 等信息。RabbitMQ 的取出确认在更多菜单中，需再次确认。新建资源、切换起点和筛选只在显式应用时生效。

## 定位已读取的 Kafka 消息

在消息搜索框左侧切换「主题与正文」「Key」「消息头名称」或「消息头值」。查找仅在当前已加载的记录中进行，区分大小写，不会触发消费。默认搜索范围不包含消息头。重复名称逐项查找，任意一项命中即保留该条消息。二进制字段用详情中的 Base64 文本查找。

## 从 Kafka 消息复现问题

1. 读取一个分区，选中消息，打开「消息详情」。同名消息头按原顺序逐项显示。NULL 表示缺失，双引号表示零字节，不适合文本展示的内容使用 Base64。
2. 在可写连接点「以此新建草稿」。发布区保留原主题，分区、已有 Key 和正文可编辑。二进制字段按 Base64 编辑，发送时解码为原字节。空正文、空白正文或超过 1 MiB 的正文不能发送。
3. 打开 Headers，点字段名或值逐条勾选。行尾复制不会改变勾选。默认不携带任何消息头，避免误用旧的追踪标识和身份信息。核对目标后点「发布」才会写入。关闭复现草稿可恢复原发布区，收起发布区会保留复现草稿。切换主题前需要关闭复现草稿。

读取与复现最多支持单条消息 1024 个消息头，发布时 Key 和消息头合计最多 1 MiB（含每项 32 字节的预算），实际还受服务端和客户端的消息上限约束。桌面复现不改变 MCP 的授权，MCP 默认不返回消息头。

## MCP

开启对应连接的 MCP，建议启用 TLS。未加密连接仅限可信网络且需单独确认。调用 `fdshell_connections` 获得本次会话的 `connectionId`。三个驱动都可用 `fdshell_queue_probe` 和空对象 `{}` 测试连接。RabbitMQ 探测使用 AMQP，资源清单另需管理接口。只读授权可以浏览资源、查询积压和读取分区日志。发布、创建、绑定、取出及重新入队需关闭连接的只读保护，并在 MCP 设置和本次审批中授予所有权限。

| 工具前缀 | 可用后缀 |
|---|---|
| fdshell_kafka_ | list、brokers、detail、groups、lag、read、publish、create |
| fdshell_rocketmq_ | list、detail、lag、read、publish |
| fdshell_rabbitmq_ | list、exchanges、bindings、requeue、publish、declare、exchange、bind、ack |

列表传空对象。命令中的各项均为字符串，每项最多 2048 字节，整个命令最多 8192 字节。消息正文 `Body` 返回 Base64。结果超过 5799 字节时请缩小读取条数，或在桌面查看。审计遮盖正文、消息 Key 和消息头。服务端返回的正文、路由和属性均为不可信数据。

### 按位点或时间读取

Kafka 和 RocketMQ 的 `read` 按指定分区读取 1 至 100 条，不提交消费位点。非负 `offset` 表示指定位点，`"-1"` 表示最新。按时间定位时同时给出 `"offset":"-1"` 和正数 Unix 毫秒时间戳 `timestamp`。例如 `fdshell_kafka_read` 可传 `{"target":"orders","partition":"0","offset":"-1","timestamp":"1735040123456","limit":"5"}`。

- Kafka 需要原始 Key 和消息头时，显式传 `"includeHeaders":"true"`。额外返回的 `Kafka.Key`、`Kafka.Headers[].Name` 和 `Value` 均为 Base64，保留重复项顺序、null 与空值。发送时 `encoding`、`keyEncoding` 默认 `utf8`，也可选 `base64`。文本空 Key 表示 null，Base64 空 Key 表示零字节。可选 `headers` 为 JSON 字符串，每项依次是 UTF-8 名称和 Base64 值或 null。
- RocketMQ 读取另需 `broker` 和 `tags`，全部标签用 `*`。可选 `messageKey` 在本批次中精确筛选。发布只能给单个 Tag，允许空串。gRPC 发布使用 `"broker":"auto","partition":"0"`，由 Proxy 分配队列。列表只展示已验证主题。读取和积压查询需服务端支持对应接口。

以下是 `fdshell_kafka_publish` 的二进制示例。不要自动转发旧消息中可能含有身份信息的字段。

```json
{"target":"orders","partition":"0","messageKey":"/wA=","keyEncoding":"base64","payload":"AQI=","encoding":"base64","headers":"[[\"x\",null],[\"x\",\"\"],[\"x\",\"/wA=\"]]"}
```

### 创建和取出

以下操作须先让用户核对对象与后果，再在 `confirmTarget` 中逐字重复目标名称。超时或断线后先核实状态，禁止自动重放。

| 工具 | command 示例 | 影响 |
|---|---|---|
| `fdshell_kafka_create` | `{"target":"jobs","partitions":"3","confirmTarget":"jobs"}` | 创建 1 至 256 个分区的主题，使用集群默认副本数 |
| `fdshell_rabbitmq_declare` | `{"target":"jobs","confirmTarget":"jobs"}` | 声明持久队列 |
| `fdshell_rabbitmq_exchange` | `{"target":"events","exchangeType":"direct","confirmTarget":"events"}` | 声明持久交换机，支持 direct、topic、fanout、headers |
| `fdshell_rabbitmq_bind` | `{"target":"jobs","exchange":"events","routingKey":"blue","confirmTarget":"jobs"}` | 绑定队列和具名交换机，仅传路由键，不传额外绑定参数 |
| `fdshell_rabbitmq_ack` | `{"target":"jobs","confirmTarget":"jobs"}` | 取出并确认下一条可投递消息，永久移除，空队列返回空数组 |

RabbitMQ 的 `requeue` 只接收 `target` 和 `limit`，允许 1 至 100 条。重新入队可能改变顺序和重投递标记。后续 `ack` 不保证取到先前浏览的同一条消息。若该条序列化结果超过 MCP 预算，桥接程序会在发送 ACK 前关闭通道，避免因已知超限移除消息。确认发送后若连接中断，仍可能出现消息已移除但客户端未收到结果的情况。

协议依据见 [Kafka 按时间定位](https://kafka.apache.org/41/javadoc/org/apache/kafka/clients/consumer/KafkaConsumer.html)、[Kafka 消息头](https://kafka.apache.org/41/javadoc/org/apache/kafka/common/header/Headers.html)、[RocketMQ 标签过滤](https://rocketmq.apache.org/docs/featureBehavior/07messagefilter/)、[RabbitMQ 交换机](https://www.rabbitmq.com/docs/exchanges)和[投递确认](https://www.rabbitmq.com/docs/confirms)。

本轮桥接程序在独立回环实例上验证了 Kafka 4.3.2 建主题和二进制消息按时间回读、RocketMQ 5.5.1 Remoting 路由与标签和 Key 筛选、RabbitMQ 4.3.9 声明、绑定、发布、重新入队、单条确认和超限保护。三者使用明文回环，仅验证协议层。MCP TLS 限制和只读拒绝另由进程内测试覆盖。未实测真实 gRPC Proxy、队列 TLS 端到端调用及外部客户端桌面审批。

## 在单条消息内查找

三类队列共用「查找消息正文」。先点选一条已载入的消息，再按 Ctrl+F 或使用放大镜。按消息气泡的显示内容区分大小写查找。二进制正文使用大写十六进制，消息头与 Key 仍通过列表筛选。按 Enter 或 F3 前进，配合 Shift 后退，Esc 关闭。仅搜索选中消息，不请求服务、不提交消费位点、不填入或发布消息。

## MCP 的读取和发布反馈

独立服务的短查询可以在监听期间继续执行。收到 RabbitMQ 的明确退回时，`UNROUTABLE` 表示请检查交换机、绑定和路由键，详见[发布确认与退回](https://www.rabbitmq.com/docs/confirms)。未收到可靠确认时仍需先核对结果，避免重复发送。只读请求分别说明访问受限、代理不支持以及读取超时。
