# 工作区排障指南

## 功能入口与当前边界

| 工作区 | 如何使用 | 应当知道的限制 |
| --- | --- | --- |
| SSH 与容器终端 | 粘贴多行或较长的命令，核对目标、编辑后插入，按 Enter 执行 | 预览最多 64 KiB。多行、含制表符或超过 4096 字节需要远端开启括号粘贴。取消不发送，控制字符会被拦截。Ctrl+A 等快捷键由远端处理 |
| SFTP 日志 | 打开日志后用「全文件查找」，从末尾反向找，悬停看上下文，单击命中项定位 | 逐块查找字面文本，每批最多 200 处，可停止或继续。跳转前重新核对附近字节。文件轮转后要重新查找 |
| MQTT 和三类队列 | 右键固定对比基准，按 JSON 路径看变化、临时忽略字段、查看数值趋势 | 仅使用本会话记录。遇到重复键、非 JSON 或超限内容时显示原文，趋势图跳过不能安全表示的大整数 |
| SQL 编辑器 | 从「更多操作」选择「在此标签重连」或为当前标签开启「自动保存加密恢复副本」 | 约 800 ms 停止输入后保存。恢复时核对目标，不执行 SQL。副本总计最多 64 份、密文 8 MiB。SQL 中手写的口令也属于文本，请按需开启 |
| 请求跟踪 | 右键「查找关联记录」，选字段路径、消息头或留空匹配回执与键，按主题和时间范围缩小范围 | MQTT 5 用响应主题与原始关联字节。仅检查当前会话已加载的可见消息，不自动订阅、消费队列或跨主机发送搜索词。可复制关联值，粘贴至选定的 SFTP 日志或容器时间线 |
| 数据库等待 | 查询执行中点「检查锁等待」，空闲时从「更多操作」打开「锁等待」 | 独立连接、按需读取，展示当前库或模式、同账号范围的等待方与阻塞方编号，并按可用性显示对象和等待时长。MySQL 时长按秒显示，读不到事务时间时仍可查看可见表名。最多 100 对。未观察到记录不能排除外部阻塞 |
| MCP | 读取结果的 `_meta["fdshell/coverage"]`，详见[覆盖范围](mcp-coverage.md) | 原始正文保留。批次、单条观察、可能还有数据、明确结束和部分结果单独表示 |
| SFTP 下载 | 暂停单文件下载，在同一次运行中继续，或明确取消清理临时文件 | 先校验身份、远端文件和本地已下载片段。服务器不支持摘要时需读回整个前缀。上传和重启后的下载不续传 |
| Redis | 从键列表打开「内存采样」，选择前缀、键数和时间，按键或前缀看排行 | 单连接、可停止、最多 2000 个键或 15 秒采样。使用 TYPE、PTTL 与 MEMORY USAGE SAMPLES 5，不取值。抽样排行不等于全库总量 |
| Docker | 在容器列表打开「日志时间线」，选择容器和时间范围，读取后输入请求 ID，勾选「前后各 2 行」，点击跳回来源 | 一次快照最多 6 个来源、并发 2 个，每个最多 200 行和 256 KiB。无可靠时间戳的行按来源单列，上下文只取同一来源 |

锁等待诊断的依据包括 [PostgreSQL 阻塞会话函数](https://www.postgresql.org/docs/current/functions-info.html)、[MySQL 8.4 Performance Schema](https://dev.mysql.com/doc/refman/8.4/en/performance-schema-data-lock-waits-table.html) 和[达梦动态性能视图](https://eco.dameng.com/document/dm/zh-cn/pm/dm8-admin-manual-appendix2.html)。MySQL 仅查 InnoDB 数据锁，时长来自 [INNODB_TRX](https://dev.mysql.com/doc/refman/8.4/en/information-schema-innodb-trx-table.html) 的 TRX_WAIT_STARTED。PostgreSQL 仅在 [pg_locks](https://www.postgresql.org/docs/current/view-pg-locks.html) 提供未授予锁的关系和 waitstart 时展示对应字段。达梦按事务编号展示，仍需在实际 DM8 服务上验证。
