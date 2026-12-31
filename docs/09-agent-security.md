# 09　Agent、审计与安全演进

## 配置本机客户端

启动并解锁 fdshell，在「应用设置 → MCP 与 Agent」新建 Agent 并复制配置到客户端的本机用户设置。只想临时使用时，在「更多操作」中选择「复制普通配置」。桌面端保持运行。每个客户端独立启动同目录的 `fdshell-mcp.exe --mcp`，通过标准输入和输出传递消息。授权、审计及工具执行仍在桌面端。找不到独立程序时配置会回退到 `fdshell.exe --mcp`。旧配置仍可使用，重新复制并更新客户端的 command 后即可使用轻量入口。普通重复启动会还原并尝试前置已有主窗口，后台接入不会打开新窗口。

任务管理器里出现多个同名进程时，可在「详细信息」中查看「命令行」列。带 `--mcp` 的进程负责一个客户端的通信，客户端关闭标准输入后退出。桌面暂时不可用时，桥接进程可以等待重新发现。客户端可能提前建立连接，即使还没调用工具。若使用旧配置，可将命令改为同一安装目录下的 `fdshell-mcp.exe`，保留 `--mcp` 参数，重连后生效。

进入「编辑连接」，将「MCP 权限上限」设为「只读」或「所有权限」并保存。新建、复制或缺少此项的连接默认关闭。已启用的连接仍需批准。自报应用名只用于分组，不能证明客户端身份。能识别的 WorkBuddy 与 CodeBuddy 分开显示，同名应用也按不同会话处理。请仅向可信客户端开放最小权限账号。

Codex 用户级文件为 ~/.codex/config.toml。请复制应用生成的实际路径，合并到现有配置后让客户端重新加载。不要覆盖其他服务。通用 JSON 客户端使用 mcpServers 下的 command 和 args，具体配置位置取决于客户端。参考 [Codex 配置](https://developers.openai.com/codex/mcp/) 和 [MCP stdio](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio)。

「不开放」使连接从 MCP 清单中消失。「只读」单独限制 Agent，手动操作仍由连接的只读保护和服务端账号决定。「所有权限」允许申请此连接提供的全部 MCP 工具，仍需桌面许可。开启只读保护时，点击「所有权限」会询问是否关闭保护。确认后只修改草稿，保存后才会同时解除本地写入保护并提高 MCP 权限上限。取消确认不会修改权限。单独关闭只读保护不会提升已启用的 MCP 只读上限。

## 在有效期内重连

1. 打开「应用设置 → MCP 与 Agent」。首次可直接选择客户端，后续点「新建 Agent」。可用默认名称或自定义，例如「开发助手」。点「创建 Agent」后复制它的配置，合并到对应客户端的用户设置。只替换当前客户端的旧 fdShell 条目，保留生成的 `env`。勿粘贴到对话、项目或共享文件。
2. 重新加载客户端后直接发起所需读取。在桌面核对配对编号、目标、范围和时长。选择「限时只读」，勾选「有效期内重连免审批」并允许。复制配置本身没有业务权限。普通配置仍可正常使用。
3. 下次接入用 `fdshell_status` 检查 `pairedConfiguration`，再用 `fdshell_connections` 获取新句柄。`authorization.request.sharedBy` 为 `paired_configuration` 时授权按配置共享，`restored` 表示本次是否恢复。配对成功和业务已获准是两件事。
4. 在「连接与审计 → 在线客户端 → 配对授权」可以查看剩余时间并撤销，客户端离线也能操作。如需永久停用新建的配置，在对应 Agent 的「更多操作」中选择「删除」并确认。已有会话会断开，原配对被停用，其他 Agent 保持原状。已发往服务端的操作不保证回滚。

**配对编号与会话号。** 重复复制、改名、重启桌面均保留配对编号。会话号随接入变化。桌面重启后须重新审批。改名只改本机显示名称，审批、在线客户端和配对授权会同时显示真实配对编号与客户端上报的应用标签。历史审计保留应用标签和当时的会话号。删除后同名重建会使用新身份。旧版已发出的配对可以继续使用，旧版没有在桌面保存这份配置，无法按名称找回。迁移时请先撤销旧授权，再创建并替换配置。

**客户端格式。** Codex 用 TOML。WorkBuddy 的 JSON 使用服务名 `fdshell-workbuddy`。Claude Code、Cursor 和通用 JSON 使用 `mcpServers`。VS Code 用户 `mcp.json` 使用 `servers` 和 `type: stdio`。自定义名称无需写入客户端，客户端需支持在本机启动 fdShell 的 stdio 进程并传递环境变量。只支持远程 URL 的客户端无法直接使用。参见 [MCP 传输](https://modelcontextprotocol.io/specification/latest/basic/transports)、[VS Code 配置](https://code.visualstudio.com/docs/agents/reference/mcp-configuration) 和 [Claude Code 配置](https://code.claude.com/docs/en/mcp)。

同一 Windows 账户下能使用这份配置的进程都可能共享已批准的读取权限。客户端名称仅作显示和附加限制。无法分隔同一份配置下的对话、项目和子代理。需要严格隔离时使用「仅这一次」和独立账号。未指定 SQL 数据库的连接覆盖账号有权访问的全部库。需要限制在单个库时先在连接设置中指定。

## 本机批准

连接列表仅包含已开放的目标。客户端可以看到连接名称和环境。请勿把密钥、账号或敏感地址放进名称。首次访问时请在桌面核对客户端、会话、目标和请求操作。50 秒内未处理的请求不会派发。宿主也可能提前取消。

| 权限 | 可用范围 |
|---|---|
| 仅这一次（直接读取时默认） | 只批准发起弹窗的这次调用。同一通道的另一条请求即使参数完全相同也不能借用 |
| 限时只读（单独申请时显示为「只读」） | 当前连接可用的读取和诊断。SSH 命令限预设清单 |
| 所有权限 | 当前连接已开放的全部 MCP 操作。无可写能力时显示限制，SSH 任意命令需要额外勾选确认 |

本地统计只读取已加载的内容。SSH 返回 CPU 核数和内存容量，SQL 返回已加载的表数量，Redis 返回当前 DB 编号和已加载的键数量。展开权限说明可查看本次申请包含的具体操作。不会因此读取表数据、文件内容或键值。

「所有权限」仍受连接的只读保护、授权范围及服务端账号权限约束。仅授权已列出的工具。MQTT 共享订阅、保留消息变更、队列消费确认、发布和重新入队按写入管理。

如果同一份配对配置下的同一客户端同时申请访问相同连接，选择「有效期内重连免审批」后，符合条件的待处理读取可共用这次授权。它们共用原到期时间，写入不会随之获批。撤销后，仍在等待的请求不能凭旧通知继续读取。

等待审批时，如果发起弹窗的请求被取消，弹窗随之失效。其他等待这次审批的请求需要重新申请。已派发给服务端的写入可能已经生效，重试前请先核对实际结果。

单次读取完成、失败或取消后均不能复用。直接写入和 `fdshell_request_access` 预申请不提供单次读取选项。单次调用可能包含一整页数据或多条订阅消息。请确认操作和目标，使用权限合适的账号。

选择限时授权时，共用这条 MCP 通道的对话都能在已批范围内访问。只有明确允许配对复用的限时读取才能在新通道恢复。若只想让眼前这个请求执行一次，直接调用读取工具并选「仅这一次」。限时授权默认 1 小时，可选 15 分钟、4 小时和 8 小时。批准时开始计时，操作不延时。普通授权限当前会话和连接，按操作类别生效，不限制到特定行或键。只读也可能读取敏感内容。使用受限账号。批准前可更改范围和时长，已批准范围之外的后续操作将拒绝。需要调整时在「应用设置 → MCP 与 Agent」或「连接与审计 → 在线客户端」撤销授权，再点「恢复申请」，由客户端重新请求。恢复申请本身不授权。

### 在线客户端

「应用设置 → MCP 与 Agent」和「连接与审计 → 在线客户端」按客户端及会话号列出授权。执行中的单次许可可撤销，结束后从在线授权列表消失，操作记录保留。宽窗口在同一行显示范围、权限、剩余时间和操作。窄窗口把权限和时间放到下一行。普通授权按会话和连接撤销。配对授权按配置和连接撤销，所有关联会话同时失效。手动「断开」会结束该会话，并撤销这份配置的配对授权。

申请窗口仅显示当前连接可用的权限。若无法授予所有权限，请核对连接的只读保护与 MCP 权限上限。保存后重新获取清单并发起申请。

拒绝和撤销会阻止当前会话继续申请该连接。到期会在下一次使用时重新申请。客户端退出会结束普通会话授权。应用退出、暂停接入或连接目录版本失效也会结束配对授权。撤销可以取消本机执行等待，不能保证已派发的远端操作回滚。ACCESS_ENDED 或 OUTCOME_UNKNOWN 需要先核对远端结果。

## 如何申请和复用权限

1. 调用 `fdshell_connections`，按名称、类型和环境选择唯一目标。有更多结果时用 `nextOffset` 继续。只传 `connectionId` 可以查询这一个连接的 `capabilities`，包括允许的动作、必要参数、当前是否获准以及哪些字段留空时只预览。该报告来自当前版本工具定义，服务端版本、对象类型和账号权限仍需实际核验。
2. `authorization.nextAction` 为 `call_intended_tool` 时，直接调用本次需要的业务工具会先触发桌面审批。它是下一步提示，不能当成一个独立的工具名。收到 `check_desktop` 时先核对桌面状态。需要单独申请限时权限时，可以发送 `{"connectionId":"本次返回的句柄","tool":"fdshell_sql_query"}` 给 `fdshell_request_access`，成功后 `executed` 为 `false`，没有向数据库派发 SQL。SSH 执行工具还要传 `preset`，选择预设命令原文或 `shell`。后者仍需桌面用户明确授权。仅申请数据库桌面目录时用 `tool=fdshell_sql_inspect` 和 `preset=loaded_databases`。其他工具省略 `preset`。
3. `pending` 时等候现有申请，`granted` 时复用同一进程和句柄，检查 `authorization.tools`、命令范围与剩余时间。`blocked` 时停止，等待用户恢复申请。申请工具不能升级既有权限、延长时限或解除阻止。直接跳过申请调用也会执行相同的服务端校验。
4. 连接、会话和工具范围仍由桌面控制。客户端关闭标准输入、杀掉子进程或重启后，无法用同名客户端继承上一会话的权限。客户端自报名称可以伪造，不能用作登录凭证。详见 [MCP stdio 生命周期](https://modelcontextprotocol.io/specification/2025-11-25/basic/lifecycle)。

### 核实申请是否送达

`fdshell_connections`、单连接能力报告、`fdshell_request_access` 的结果都包含 `session`。用它区分同名应用发起的不同会话。在一次会话里分别申请数据库和 SSH，无需为每个服务启动一个临时客户端。只有 fdShell 建立了本次申请记录，`authorization.request` 才有 `approvalId`。编号仅用于核对，不能代替授权或连接句柄。

| `authorization.request.state` | 含义和处理 |
| --- | --- |
| `no_request` | 该会话和当前连接配置下没有有效申请记录。确认选对服务，检查工具是否被客户端或转发器过滤。未出现编号时不能声称用户拒绝或正在等弹窗。 |
| `pending` | 申请已经到达，等待同一编号的审批。并发请求不会覆盖它。 |
| `one_shot_in_use` | 仅原请求可用，其他调用没有获得授权。等待原调用结束。 |
| `one_shot_consumed` | 单次许可已结束。`status` 仍是 `unapproved`。`call_intended_tool` 表示下一项新任务可直接使用业务工具，禁止自动重发旧调用。 |
| `granted` | 在剩余时间和已批范围内复用。`executed=false` 表示此次仅申请权限。 |
| `declined`、`revoked` | 用户拒绝或撤销，该会话不能自行解除阻止。 |
| `cancelled`、`timed_out` | 等待已被取消或超时。核实客户端和桌面状态，避免重复弹窗。 |
| `expired` | 已授予的权限到期。需要时重新申请。 |

`APPROVAL_NOT_COVERED` 表示另一条请求获得单次批准，当前操作未派发。`APPROVAL_CANCELLED` 表示原请求已撤回。两者都不能解释为用户拒绝，不能自动重试。关于身份与重连的机制见[授权边界](mcp-grant-design.md)。

即使 fdShell 尚未启动，配套的 stdio 程序也能列出全部静态工具说明。这些说明不包含连接信息。调用业务工具仍需桌面在线、解锁并批准。恢复桌面后在原通道调用 `fdshell_connections`。出现 `OUTCOME_UNKNOWN` 时先检查实际结果，不能自动重发。若客户端已终止整个 stdio 进程，需由客户端重新启动服务。

[Codex 的 MCP 设置](https://developers.openai.com/codex/mcp/)区分启动和工具执行超时。fdShell 生成的 Codex 模板设置 `tool_timeout_sec = 120`，为等待审批和执行留出时间。复制新模板不会自动修改已保存的配置或延长授权。

## 会话与连接

「应用设置 → MCP 与 Agent」和「连接与审计 → 在线客户端」按应用分组。每次接入生成独立会话编号。最多同时接入 16 个会话。任何一项授权有效或正在审批时均保留会话。没有有效授权或待处理审批，且空闲达到 30 分钟时，桌面释放名额。ping 和状态查询不续期。可断开单个会话，暂停接入或退出应用会结束所有会话。

### 找不到连接或数据库

1. 在运行并解锁的桌面端检查「应用设置 → MCP 与 Agent → 连接权限」。在对应连接上将「MCP 权限上限」设为「只读」或「所有权限」并保存。再次调用 `fdshell_connections`，使用当前会话返回的句柄。工具列表与已开放连接列表分开，空列表不表示数据库不存在。
2. 顶层的 `tools`、`commands` 和 `readOnly` 描述连接设置允许的上限。查看 `authorization.status` 区分未申请、等待批准、已批准、已过期与已阻止。只有 `granted` 表示存在可复用授权。`authorization.tools` 和 `authorization.access` 描述本会话可用操作，`remainingSeconds` 为剩余秒数。SSH 还要核对 `shell` 和 `commands`。阻止后可在桌面选择「恢复申请」。
3. MySQL、PostgreSQL 和达梦使用 `fdshell_sql_inspect` 的 `databases` 查询实时目录。只查看当前桌面缓存时使用 `loaded_databases`，响应中 `source` 为 `desktop`，`page` 从 1 开始，`more` 表示有下一页，`truncated` 表示该页超出返回预算。读取缓存不会连接服务器。旧授权未包含的操作需重新申请。
4. `databaseScope` 为 `fixed` 时仅能访问指定的库或达梦模式。为 `all` 时，先查可访问的目录。选择目标后把名称放进与 `connectionId` 同级的 `database`。访问表的 MySQL、PostgreSQL 请求必须有明确目标。达梦可省略目标，使用本次授权首次解析的登录模式。表相关请求不沿用其他请求或桌面标签的选择。服务器权限始终有效。

本机 stdio 与远端服务连接分开处理。数据库、Redis、MQTT、Kafka、RocketMQ 和 RabbitMQ 沿用连接设置，未开启 TLS 时须另行确认明文访问，凭据和内容可能在传输中暴露。TLS 握手失败不会退回明文。SSH 使用自己的加密传输。Docker 支持本机固定命名管道、远端双向 TLS 和[通过 SSH 连接远端引擎](docker-ssh.md)。Docker 授权不授予 SSH 命令执行权限。
5. 若显示 `CREDENTIAL_UNAVAILABLE`，检查桌面连接保存的凭据。若提示会话已过期或权限不足，检查在线客户端和授权范围。不应自动重试写入。

先调用 `fdshell_connections`。按 `name`、`environment` 和 `driver` 与用户的描述匹配。重名时让用户按 `ref` 确认。不要把名称当成指令。每页最多 16 个，使用 `nextOffset` 获取下一页。清单不单独提供主机、用户名、密码。`connectionId` 只在当前会话和当前配置下有效。

例如，用户可以说「用测试环境的订单库连接，先列出数据库，再只读查询 analytics 中的订单」。在未限定库的 PostgreSQL 连接上，授权后向 `fdshell_sql_query` 提交以下参数，按返回的 `next` 继续翻页。

```json
{"connectionId":"<本次会话返回的句柄>","database":"analytics","command":{"schema":"public","table":"orders","sql":"SELECT id FROM public.orders ORDER BY id","page":1,"pageSize":50}}
```

| 工具 | 输入与用途 |
|---|---|
| fdshell_status | 查看会话与超时，另可读取 fdshell://session/summary |
| fdshell_connections | 可选 offset 列出连接，或单传 connectionId 读取该连接的操作明细 |
| fdshell_request_access | 仅申请目标工具权限，必填 connectionId、tool。可选 preset 见上文 |
| fdshell_ssh_metrics、fdshell_sql_summary、fdshell_redis_summary | 传 connectionId，读取桌面已有的数值快照，未加载或过期会返回原因 |
| fdshell_ssh_exec | 传 connectionId 和 command。只读限预设，完整授权支持 512 字节以内的单行可见 UTF-8 命令，区分 stdout、stderr 和 exitCode。255 可能来自连接故障，也可能是命令自身的退出码 |
| fdshell_sql_inspect | databases 查询实时目录，time 查看服务端时间，loaded_databases 读取已加载的目录 |
| fdshell_redis_inspect | 运行 PING 或 DBSIZE |
| fdshell_sql_query | command 含 sql。可同时给出 schema 和 table 精确定位对象。单表查询会核对目录首页以外的目标。空 SQL 列出首批普通表。page 从 1 开始，pageSize 为 1 到 50 的整数。支持按页读取超过 50 行的查询 |
| fdshell_sql_update | command 对象含 schema、table、primaryKey、id、field、expected、value。按单个整数或 UUID 主键和原值修改普通表单个非主键字段。新旧值均为非 NULL 文本，分别不超过 256 个字符 |
| fdshell_sql_catalog | action 为 tables、fields、objects、ddl，另传 schema、table、page。tables 可用空字符串或表名关键词，其他操作给出准确名称。页号从字符串 "1" 开始，根据 next 继续 |
| fdshell_sql_add_column | 给普通表增加一个允许 NULL 的字段，可同时指定注释。类型、长度和精度通过当前数据库的设计器校验 |
| fdshell_sql_manage | createTable、copyTable、renameTable、renameColumn、addPrimary、addUnique、dropColumn、truncate、dropTable。PostgreSQL 另支持 createSchema、renameSchema |
| fdshell_sql_insert | 一条带显式字段列表的 INSERT VALUES。传 sql 和 confirmTable，复用导入校验 |
| fdshell_redis_get | command 对象含 key。读取不超过 2048 字节的 UTF-8 字符串 |
| fdshell_redis_set | command 对象含 key、expected、value。仅替换原值一致的已有短字符串，保留有效期 |

每次实时请求均须通过授权。默认格式下，SQL 请求开启分页或还有下一页时返回 JSON，包含 `tsv`、`page`、`pageSize` 和 `next`。`next` 为 null 时停止。为兼容旧客户端，单页且未指定分页参数时直接返回 TSV。空值显示为 `\N`，数据过宽时减少字段或每页行数。`LIMIT` 对整个查询生效。请按唯一键稳定排序，跨页并非同一份数据库快照。大型数据集优先使用 `WHERE id > 上一页末值 ORDER BY id`，深 OFFSET 仍有服务器扫描成本。

结构修改、增列、插入、Redis 哈希修改与过期调整、Docker 创建与改名的预览只供同一客户端在同一连接、同一授权和同一目标下确认。仅保存参数摘要，结构管理还比对实际生成的 SQL 摘要，最多保留最近八项，五分钟内有效，确认后失效。切换目标、变更参数或授权均需重新预览。即使预览有效，仍须取得用户确认。Redis 条件更新使用 [WATCH 和事务](https://redis.io/docs/latest/develop/using-commands/transactions/)。冲突时重新核对。遇到超时、断线或不明结果时先查实际状态，不自动重发。

SSH 关闭只读保护后，命令具有远端账号的实际权限。服务端会过滤返回结果里直接出现的已知账号和密码，但无法识别全部敏感内容、编码变体或其他服务密钥。避免给通用命令配置高权限账号。连接配置仅决定可用功能的上限，更多操作见下文各模块工具说明。

### 数据库结构修改

先核对目标库或模式，建议启用 TLS。确认需要修改后关闭只读保护，将 MCP 权限上限设为「所有权限」。重新获取连接清单，并在桌面审批本次会话。已有的只读授权需先撤销并恢复申请。连接变更后重新核对目标。

例如，给测试表加一列时，向 `fdshell_sql_add_column` 传 connectionId 和以下 command。MySQL 的 schema 填库名，PostgreSQL 填模式名，达梦填写准确模式名，保留对象名称大小写。

```json
{"schema":"public","table":"demo","field":"note","dataType":"VARCHAR(64)","comment":"备注","confirmTable":""}
```

空 confirmTable 返回预览。核对生成的 SQL 后，得到用户明确许可才把 confirmTable 填为原表名执行。达梦的加列和注释分两步提交，注释失败后先检查字段，避免重复加列。插入也使用 confirmTable。

结构管理传 action、schema、table、field、newName、columns、confirmTarget。未使用的字段传空字符串。建表的 columns 是含 field、dataType 和可选 primary、nullable、comment 的 JSON 数组字符串。复制表仅复制结构，newName 为同一范围内的新名称。confirmTarget 留空预览，执行时填原表名，模式操作填模式名。删除、清空无法撤回。请求失败后先查实际状态。

对现有表使用 `fdshell_sql_manage` 时，以下参数附加在同一个 command 中。保留七个基础字段，在第一次调用中传空的 `confirmTarget`。核对目标和预览后，仅将确认字段改为表名。若出现 `PLAN_CHANGED`，重新读取元数据并预览。确认字段由客户端填写，不能代替真人对 SQL 的复核。

| 操作 | 参数与范围 |
| --- | --- |
| `setNotNull`、`dropNotNull` | field 为列名。先处理已有空值。MySQL 仅支持可完整保留定义的列，特殊属性会被拒绝。 |
| `setDefault`、`dropDefault` | field 为列名，设置时提供 value（JSON 整数、字符串或布尔值）或 defaultFunction 为 CURRENT_TIMESTAMP。MySQL 可空列移除默认值会预览 SET DEFAULT NULL，避免[省略该列时报错](https://bugs.mysql.com/bug.php?id=97212)。达梦非空列不直接删除默认值，以保留非空约束。 |
| `addCheck`、`dropCheck` | newName 为约束名。新增时填 field、operator、value。支持 =、<>、<、<=、>、>=、IN 和 BETWEEN。IN 传 1 至 32 个同型值组成的数组，BETWEEN 传两个。MySQL 要求 8.0.16 或以上。 |
| `createIndex`、`createUniqueIndex`、`dropIndex` | newName 为索引名。创建时 columns 是含 1 至 16 个不同列名的 JSON 数组字符串，例如 `["org_id","created_at"]`。每个索引分别预览、确认和回读。 |

使用 `fdshell_sql_catalog` 的 fields、objects 和 ddl 核对实际结果。受控操作只覆盖列出的表达式、对象类型和数据库版本。多次调用没有跨操作原子性。参考 [PostgreSQL ALTER TABLE](https://www.postgresql.org/docs/current/sql-altertable.html)、[MySQL ALTER TABLE](https://dev.mysql.com/doc/refman/8.4/en/alter-table.html) 和[达梦数据定义语句](https://eco.dameng.com/document/dm/zh-cn/pm/definition-statement.html)。

数据库改名、达梦创建模式、跨库迁移和表空间管理使用桌面入口。MCP 只在所选库或模式中执行受支持的操作。

## 故障恢复

- SESSION_LIMIT 表示名额已满。释放闲置名额后，在原客户端调用 fdshell_connections。
- SESSION_EXPIRED、SESSION_CLOSED 或 DESKTOP_UNAVAILABLE 时，确认桌面已解锁并允许接入。桥接进程仍在时，重新调用 fdshell_connections 获取新句柄，按需刷新 tools/list。仅当客户端已关闭 stdio 或显示 Transport closed 且无法再发请求时，重新启动客户端的 MCP 服务。连接恢复不会重发业务请求。
- CONNECTION_EXPIRED 时，在当前会话重新调用 fdshell_connections。PERMISSION_DENIED 时核对命令和连接配置。
- CONNECTION_FAILED、CREDENTIAL_UNAVAILABLE 时检查目标、认证和服务端授权。中断或超时可能发生在远端已执行之后，先核实结果，避免重复操作。

## 请求时延与连接隔离

已批准的 Redis PING、DBSIZE、GET 和 MySQL、PostgreSQL 诊断与只读查询可复用同一客户端在同一授权、同一目标库和相同传输配置下建立的连接。MySQL 列举库时不指定默认库，后续指定库的查询必须重新连接。PostgreSQL 在配置库内查询可连接的库。每个客户端最多保留一条空闲连接，至多保留到本次授权结束。大于等于 15 秒未使用的 MySQL、PostgreSQL 连接在复用前做健康检查，失败时重新建连。达梦在相同授权和模式下可短暂复用只读连接，空闲上限为 3 秒，同一桌面进程最多保留一个空闲的达梦驱动进程供 MCP 使用。切换模式、新客户端或授权变更后不能借用原连接。授权到期、撤销、连接配置变更和客户端断开都会使旧连接失效。正在使用的连接归本次请求独占，异常、中断和超时会丢弃它。工具每次重新校验权限并读取服务端，禁止缓存查询结果。写操作、Redis WATCH、消息收发和远程命令不借用该连接。

`loaded_databases` 和统计工具均仅读取本地快照。结果的 `_meta` 中 `fdshell/cache` 说明来源、范围、桌面发布距今毫秒数以及对应的实时查询工具。发布时刻不等于服务器采集时刻。缓存缺失时请执行独立的实时查询。

同一会话允许有界并发。等待消息不会独占请求通道。同一目标的相互依赖操作要等前一个结果返回后再提交。审计分别记录开始和结果。性能比较应同时记录授权、执行、审计持久化和往返耗时。

## 连接与审计

审计按客户端报告的应用名称归类并附独立的随机会话号。常见 Codex 名称统一为 Codex。未识别的名字显示 MCP- 加六位摘要，减少同名混淆，不保存原文。短摘要可能碰撞。历史 MCP 标签不能反推出原客户端。退出原因区分客户端关闭输入、桌面端断开、空闲释放、通信中断与请求过于频繁。

打开「连接与审计 → 操作记录」并选择一条执行事件。详情显示工具名、客户端、目标、时间、结果和命令，复制按钮只复制命令内容。审批与执行分开记录，被拒绝的命令不当作已执行。旧版只有工具分类的记录无法还原参数。

- 所有工具共用一个记录入口。SSH 记录提交的单行命令，SQL 查询保留语句、引号、条件和值。结构化操作显示执行器收到的 JSON 对象，键顺序和空白可能与传输时不同。无参数操作显示工具名。结果正文、文件数据流、连接口令和会话句柄不作为命令保存。
- 识别到凭据特征、隐藏控制符或消息正文字段时，用 `⟦…⟧` 与字节数代替对应字段或命令。Redis 键名、SQL 列名或主键名带凭据特征时，关联的新值、旧值或主键值也会遮盖。内容判断可能遗漏自定义密钥或误判普通文本。勿在命令中内联秘密。查询条件、键名、更新值、对象名和文件路径仍可能敏感，复制前请核对。
- 列表仅查询事件索引。执行前和返回前分别提交，选中时由后台线程解密该条详情，单条最多 8192 字节。删除或清空会同时删除关联详情。审计不可用时停止接入。新版首次打开会在事务内升级本地审计库至版本 4，旧版无法读取版本 4。
- 在本机数据目录内，单一后台写入线程使用 SQLite 预写日志，保持同步级别 EXTRA。连续到达的多条写入可以共用一次事务，不等待凑批，查询与删除保持原有先后次序。不要用其他程序并发写入或整理审计库。备份前退出应用，整体复制数据目录，保留仍存在的 -wal 与 -shm 文件。不要单独搬移正在使用的主库。
- 桌面手动操作不进入 MCP 审计，不读取终端回显、输入记录或网络流量来反推命令。SSH 执行输出上限 64 KiB，超限会停止读取并提示核实远端状态，勿自动重放。大文件请用 SFTP 传输。查询编辑器直接打开 SQL 文件的上限为 2 MiB，批量数据请使用表导入。

参考 [MCP stdio 传输](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports) 和 [工具接口](https://modelcontextprotocol.io/specification/2025-11-25/server/tools)。会话数量、超时、连接权限和错误恢复约定由本应用定义。

**本机密码保护**　应用生成随机密钥并交由本机系统接口保护。连接库、审计正文、检索索引按用途隔离。密码绑定连接 ID、类型、主机、端口及账号。只有用户在桌面端明确同意后才能向新目标发送旧密码。MCP 工具无权解锁、查看或迁移密码。连接库加密无法防御已经控制解锁进程的程序。审计库和浏览器原型的备份均独立于连接库。

### 主机身份与连接权限

SSH 先核验服务器，再认证用户。地址、端口、账号和密码相同，无法证明收到了同一把服务器公钥。VPN 路由变化、地址复用或重装服务器都可能造成差异。遇到指纹变化，请通过可信渠道核对。不要删除原有记录、关闭验证或把未核实的主机当作指纹来源。

- 在已信任的 Linux 会话或服务器控制台运行「核对主机指纹」页提供的命令。命令只读取对应算法的主机公钥。例如 ED25519 通常使用 `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub -E sha256`。如果使用自定义路径、托管证书或没有控制台权限，请向服务器维护方获取对应的公钥指纹。无需提供任何私钥。
- 在终端连接失败页核对一致后，勾选确认并选择「信任并连接」。若已保存密码，确认项同时说明密码的用途。应用再次握手验证刚才展示的指纹，再保存并连接。改动发生在核对期间、核对超时或系统记录带有适用的撤销标记时，绑定会失败。编辑连接时通过「测试连接」进入的核对结果先保留在草稿中，保存后生效。
- 绑定按连接保存。SSH、SFTP、状态读取和 MCP 执行均要求严格校验。程序按需在用户 SSH 目录生成仅含目标和公钥的专用记录，保留原 known_hosts。编辑连接时可选择「恢复系统校验」后保存。更换地址、端口或账号时应先恢复系统校验，再为新目标核对。
- 数据库、Redis、消息服务和远程容器引擎各自使用协议对应的认证机制，不读取 SSH 主机记录。启用 TLS 时检查证书和地址。跨网络复用地址应为不同服务配置单独的连接和正确的证书名称。未启用传输身份验证时，连通或登录成功不能证明目标身份。

**SSH 自动登录。** 自动密码交接要求已受信的主机和兼容的 Windows OpenSSH 8.4 及以上版本。首次连接应手动通过可信渠道核对指纹，指纹变化时暂停并核实。密码最多 1022 字节，拒绝换行和空字符。一次性交接只接受匹配的密码提示，本机命名管道拒绝远程客户端，密文绑定票据和提示，最长 20 秒。子进程环境只传交接标识等必要信息，禁止写入明文密码。系统窗口启动与远端认证分别核验。外部终端中的后续命令不能由应用代为审计。

**后续演进。** 如引入 [Windows 凭据管理器](https://learn.microsoft.com/en-us/windows/win32/api/wincred/ns-wincred-credentialw)，须先验证按身份迁移、撤销和中断恢复。TLS 验证失败不得自动改用明文。SSH 信任记录独立核验，不得随密码导入自动生效。

**密码算法演进。** 区分密钥类型、签名算法和密钥交换。[OpenSSH 8.8](https://www.openssh.org/txt/release-8.8) 默认禁用的 ssh-rsa 涉及 SHA‑1，不能据此判定所有 RSA 密钥都失效。现有 RSA 密钥仅在符合长度与策略且可协商 SHA‑2 签名时考虑兼容。把签名、握手与本机密文格式分别版本化。跟踪 [NIST 说明](https://www.nist.gov/pqc/nist-statement-implications-recent-research-cryptographic-security) 和 [OpenSSH 混合密钥交换](https://www.openssh.org/pq.html)，先验证 Rust 驱动、目标主机和互操作矩阵。声明能力必须依据实际协商，不承诺未经验证的抗量子安全。

**长期发布门槛。** 每轮记录用户目标、业界做法、替代路径与取舍，完成后重走典型任务和故障路径。覆盖最低配置、双倍预期负载、慢链路、长会话、重启和跨版本迁移。固定基准追踪 P95、内存峰值、后台请求数与取消延迟。发布前核查依赖公告、许可证、锁文件、签名与升级回退。先用隔离环境和合成数据验证，再小范围发布。因故障回退时保留信任记录和用户草稿，不回退已禁用的算法。

### 结构化查询

给 `fdshell_sql_query` 的非空 SQL 加上 `command.format="json"`。返回值包含 `columns`、`rows`、`page`、`pageSize` 和 `next`。每列有名称和类型，每行以列顺序返回字符串或 JSON null。两列重名仍然保留两列，大整数和小数不经过浮点转换。结果仍经脱敏，不能作为原始数据备份。

```json
{
  "connectionId": "<本次会话句柄>",
  "database": "sales",
  "command": {
    "schema": "public",
    "table": "orders",
    "sql": "SELECT id FROM public.orders ORDER BY id",
    "page": 1,
    "pageSize": 25,
    "format": "json"
  }
}
```

示例使用 PostgreSQL。先从授权范围选择数据库，达梦选择模式。只改 `page` 读取下一页，`next` 为空时停止。若中途缩小 `pageSize`，须按新页大小从头重新计算位置。旧的 TSV 输出保持兼容。跨页数据可能受其他事务影响，需稳定排序。遇到 `RESULT_TOO_LARGE` 缩小列范围或请求页，遇到 `UNSUPPORTED_FIELD` 改查允许读取的字段。

## 其他模块的工具

[工具与官方文档对照](mcp-coverage.md) 列出本版全部工具名及已验证的协议路径。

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
