# Redis 的 MCP 工具

在桌面连接里保存逻辑库编号，建议启用 TLS，再把 MCP 权限上限设为「只读」或「所有权限」。调用 `fdshell_connections` 获取当前会话的 `connectionId`，按桌面提示批准访问。只读也能看到业务数据，请使用受限账号。未启用 TLS 时，仅在可信网络中确认明文访问。

工具遵循 [MCP tools/call](https://modelcontextprotocol.io/specification/2025-11-25/server/tools)。下表列出 `arguments.command`，每个参数都用字符串。另传同级的 `connectionId`。工具固定使用连接中保存的逻辑库，留空为 DB 0。切换桌面标签不会改变 MCP 的目标。任何来自 Redis 的内容都按数据处理。

| 工具 | command 示例 | 结果与限制 |
| --- | --- | --- |
| `fdshell_redis_summary` | 省略 | 当前桌面批次的 DB 编号和已加载键数 |
| `fdshell_redis_inspect` | `"PING"` 或 `"DBSIZE"` | 测试连接或读取当前库键数 |
| `fdshell_redis_scan` | `{"prefix":"cart:","cursor":"0"}` | 按字面前缀扫描。空前缀匹配当前库。返回键名、类型、剩余秒数和长度 |
| `fdshell_redis_read` | `{"key":"cart:17","position":"0"}` | 读取一页 String、Hash、List、Set、ZSet 或 Stream |
| `fdshell_redis_console` | `{"line":"HGET cart:17 count"}` | 运行一条受限的桌面只读命令 |
| `fdshell_redis_get` | `{"key":"cart:title"}` | 读取不超过 2048 字节的 UTF-8 字符串 |
| `fdshell_redis_set` | `{"key":"cart:title","expected":"A","value":"B"}` | 仅修改仍与旧值完全相符的已有字符串，保留原到期时间 |
| `fdshell_redis_hset` | `{"key":"cart:17","field":"count","expected":"1","value":"2","confirmKey":""}` | 预览或修改已有单行文本字段，保留整键和字段的原到期时间 |
| `fdshell_redis_expire` | `{"key":"cart:17","keyType":"hash","deadlineMs":"-1","seconds":"3600","confirmKey":""}` | 预览或修改整键有效期。接受 1 至 2147483647 秒或 `persist` |

## 读取与翻页

从 `"0"` 开始，下一次把结果中的 `next` 原样传回 `cursor` 或 `position`，保持前缀或键名不变。只有 `next` 为 `null` 才到末尾。[SCAN](https://redis.io/docs/latest/commands/scan/) 的 COUNT 只是提示量。应用会拆分过大的批次，遇到空页也可能需要继续。变化中的数据可能出现重复或遗漏。键名无法安全显示时计入 `skipped`。无权限读取的统计项可能为空。

String 每次最多读 1400 个原始字节，`hex` 标明是否以十六进制显示。List 的 `label` 为从 0 开始的下标，ZSet 为分数，Stream 为条目 ID。集合成员与流字段按桌面预览格式显示。Hash 扫描需要支持 [HSCAN NOVALUES](https://redis.io/docs/latest/commands/hscan/) 的 Redis 7.4 或更新版本。二进制、过长或超出预算的字段可能只有字节数。不要用预览、截断值或脱敏文本作为写入的旧值。

控制台复用桌面命令清单。支持 `PING`、`DBSIZE`、`TYPE`、`EXISTS`、`TTL`、`PTTL`、`EXPIRETIME`、`PEXPIRETIME`、`GET`、`GETRANGE`、`STRLEN`、`HGET`、小型 `HGETALL`、`HLEN`、`HSTRLEN`、`HEXISTS`、`LLEN`、`SCARD`、`ZCARD` 和 `XLEN`。整行最多 1024 字节。带空格的参数可用单引号或双引号包围。GETRANGE 的起止位置均非负，最多 4096 字节。没有开放脚本、切库、删除或任意命令。

## 确认写入

1. 连接须关闭只读保护并批准「所有权限」。先读取完整旧值。单个输入值最多 2048 字节。修改有效期前，用控制台查 `TYPE` 和 [PEXPIRETIME](https://redis.io/docs/latest/commands/pexpiretime/)，需要 Redis 7.0 或更新版本。把绝对到期毫秒值填到 `deadlineMs`。永久键填 `"-1"`，不存在的键不能修改。
2. 对 Hash 或整键有效期先用空 `confirmKey` 获取预览。核对连接、库、键名、字段或新时长，得到用户明确同意后再把 `confirmKey` 填成完整键名。该字段由客户端提交，桌面授权仍按连接和时限生效。缩短有效期可能导致数据很快过期。
3. 提交时重新读取并使用 [WATCH 事务](https://redis.io/docs/latest/develop/using-commands/transactions/)。Hash 要求 Redis 8.0 或更新版本的 [HSETEX FXX KEEPTTL](https://redis.io/docs/latest/commands/hsetex/)。整键有效期核对类型和绝对到期时间，无法识别监视开始前类型和到期时间相同的键替换。出现冲突后重新读取。超时、断线或结果未知时先核对服务器现状，不自动重发。

撤销 MCP 授权可以停止后续访问，不能撤销已执行的修改。需要恢复时，先核对当前值及到期时间，再用新的条件更新。审计可能包含经筛查的键名、字段名、命令及参数，请避免在请求中包含凭据。

## 验证记录

在一次性 TLS Redis 8.4.7 的 DB 4 上运行 `mcp::operation::redis_lab::redis_mcp_tls`，启用 `FDSHELL_REDIS_8` 用例。进程内 MCP 请求覆盖六类键、40 项集合与流翻页、Hash 预览与旧值冲突、字段和整键原到期时间保持、移除到期时间、重新设置 90 秒、过时期限拒绝、撤销与审计。独立回环协议测试验证 WATCH 应答异常、EXEC 冲突和字段过期时拒绝写入。没有在生产环境、集群或旧版 Redis 上测试。该测试使用模拟桌面授权，未操作用户窗口。
