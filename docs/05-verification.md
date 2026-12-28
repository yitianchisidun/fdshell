# 验证范围和复测

`scripts/check.ps1` 检查依赖边界，执行 Go 校验与测试、资源一致性检查、控件清单、命令与语言校验、Rust 格式化、静态检查、工作区测试和发布构建。默认测试不自动访问外部业务服务。

## 控件

1. 更新 [selector_cases.json](../scripts/selector_cases.json) 与实际入口，运行 `python scripts/check_controls.py`。清单检查只确认接线。
2. 在具备图形设备的测试机上，将 `FDSHELL_GLASS_PATH` 指向本次空目录，以单线程运行 fdshell-app 的忽略测试 `module_strips_capture`。使用 `python scripts/check_strips.py <图片目录> <输出.json>` 核查回落稳定性与笔画覆盖。检查器需要独立的 NumPy 和 FFmpeg。
3. 分别在新目录生成普通控件、连接表单和其他页面的原生图像。使用 `scripts/review_controls.py` 汇总。相同输入可以比较像素，跨尺寸或不同内容必须逐帧核对裁剪、轮廓、色散和字形。测试场景不代表真实业务服务。
4. 保持同一缩放与设备，先创建普通控件输出目录，并将 `FDSHELL_MQTT_PREVIEW` 和 `FDSHELL_GLASS_PATH` 指向它。生成 filewindow_capture、endcap_capture、document_list_capture、contact_capture、artwork_capture、reverse_lens_capture、navigation_lens_capture、transmission_capture、incident_colour_capture、audit_filter_capture 和 MQTT 预览帧。运行 `python scripts/check_lens.py <图片目录> <输出.json>` 验证首尾边距、四边接触、撤去细线后的残留、回程、文字锐度和邻项稳定性。
5. 在安装版操作设置、速查、审计、工作标签与二级菜单。检查无玻璃、开玻璃、减弱动态效果三类状态。分别测量首次启用、快速操作、连续运行和静置资源。记录总工作集、专用工作集、峰值与单核 CPU 时间，以及图形后端和驱动。禁止强制清空工作集以改善结果。

### 遮挡与输入对齐

指定独立目录给 `FDSHELL_PICKER_PREVIEW`。运行 `covered_glyph_frames` 比较下层控件出现、隐藏时的展开菜单，在两种外观和两种材质状态下检查重叠区域。运行 `replay_editor_frames` 核对宽、中、窄三种布局的键和正文首行，文字起点与标签中线偏差上限为 1 个逻辑点。勾选后单独点复制，检查剪贴板与勾选结果。使用隔离测试主题执行 `kafka_draft_roundtrip`，按消息头搜索后对比打开、取消和明确发布时的位点。

### 同名标签与键盘导航

使用 `cargo test --locked -p fdshell-app ui::tabs::` 验证两个连接的同名查询、隐藏架构的同名表、重新绑定的库名、无结果取消和 20 个标签的跨屏选择。多项匹配且未用方向键指定目标时，按 Enter 保持列表打开。复测点击关闭、拖经关闭区和输入法选词。

设置 `FDSHELL_PICKER_PREVIEW` 为本次图片目录后重跑，检查浅深主题、开关材质、窄窗、长连接名、100% 至 200% 缩放下的来源和关闭区。样例只用内存中的模拟连接与表，不能替代真实服务验证。

### 多标签切换、结果和内存

执行 `cargo test --locked --release -p fdshell-app --bin fdshell-app --no-run`，将输出的测试可执行文件绝对路径赋给 `$fixture`。在 PowerShell 运行 `./scripts/bench_tabs.ps1 -Fixture $fixture -Runs 3`，再加 `-Render` 单独跑一轮图形提交。前者测试 256 个百行、24 列的独立查询结果以及混合连接标签，记录顶栏重绘、跨页跳转、双页往返、筛选和反复关闭的开销。后者在查询、审计和含 500 条样例消息的 MQTT 页面间跳转，等待每次 GPU 提交完成。每种材质模式使用新进程。计时为微秒，工作集、进程峰值与私有提交量以字节记录。cpu_ms 是该进程从启动到采样点累计的用户态与内核态 CPU 毫秒，相邻点相减得到区间开销。对比时固定编译配置、显卡、分辨率和电源模式，勿与编译任务争抢资源。

检查后台返回结果、筛选、NULL、排序、非 ASCII 文本、确认关闭和断开清理。应只显示本次选中的目标，不能恢复已失效数据。连续开关后比较私有提交量与句柄是否持续攀升。取样不能用于推断任意并发连接数下的内存上限、实际网络延迟或长时间运行无泄漏。

补测 100 行、8 列的窄表以及 63、64 个单元格的边界。后台表格与查询结果共用内存快照。切页后核验 125、126、4,095、4,096 字节的文本、长值、中文、NULL 标记缺失或不规则的结果。按列排序前后切换标签，筛选应继续指向同一内容，取消排序后恢复初始行序。切换只临时移交网格缓冲区，不能持久化结果或丢弃草稿。

桌面基准用 `./scripts/bench_idle.ps1 -Exe $exe -Fixture $fixture -Runs 2`，以相同的临时配置交替测量开关材质。分别报告稳定工作集、私有工作集、私有提交量和从进程启动开始的峰值。再加 `-Maximized` 验证最大化时的窗口缓冲开销。大图解码另用独立进程测量 RGB、RGBA 的峰值，核对预乘透明度和高位深转换。保留单边 4,096 像素、总计 4,194,304 像素和解码器内存限制，测试截断及超限输入。

### 字形与玻璃的性能回归

在两份同配置的发布测试程序上设置独立的空目录作为 `FDSHELL_GLASS_PATH`，分别运行 `& $fixture --ignored --test-threads=1 --nocapture ui::theme::material::gallery:: ui::theme::material::strips::`。核对文件名、尺寸与解码后的 RGBA，重点看第一帧、下拉菜单与文字交叉、双向拖动、图标、释放与关闭。另运行 `& $fixture --ignored atlas_density_capture`，在同一设备上对照原生图集和紧凑图集，包含连续缩放和单边 4,096 像素的预览。不同 GPU 后端应分开核验。

单独交替运行 `& $fixture --ignored --nocapture rapid_switch_probe` 至少五轮。记录开关两种模式的点击提交数、每轮 P95、超过 16.67 毫秒的帧数、工作集峰值。用 `p95=` 前的空格区分整帧与 `prep95=`，后者只包含界面准备。与多标签基准一起检查，排除以卡顿换取内存降低的改动。

## 数据、连接与权限

只可在隔离环境创建测试对象。对三种数据库逐一覆盖日期时间、时区、整数上下界、小数精度、NULL、空字符串、引号和二进制。保存后重新读取，按目标方言验证复制、导入导出和六个跨库方向。记录不可逆映射及驱动依赖。不要让时间选择器自动替换未修改的有效值。

分别验证终端重连与文件传输、缓存过期与并发写入、消息订阅和收发、消费位点、容器状态和终端退出。MCP 独立验证工具发现、只读、允许和拒绝、撤销、过期、审计脱敏、跨作用域拒绝。外部客户端、协议层、离屏图像和桌面操作的覆盖分开报告。

### MCP 响应与落盘

- 在同一台机器上分别运行两个待比较版本的 scripts/test_mcp_stdio.py。使用独立的临时桌面和 16 个 stdio 客户端同时发送各 24 次状态请求。核对 384 个回执的会话身份、数据库新增事件数、中位数、P95、P99 和最大耗时。该测试包含客户端、命名管道和持久审计，不含远端服务。
- 设置 FDSHELL_MCP_TIMING 后用 scripts/test_redis_mcp.py 运行隔离 TLS 用例。每个命令交替调用桌面控制台提交至回执和进程内 MCP 请求各 48 次。检查 PING、GET、新值、TTL、连接计数与撤销。以 16 个独立会话各执行 24 次 GET，核对 384 个真实返回值和 768 条执行前后记录。分别报告冷连接与热连接，不将窗口绘制或审批等待混入内部计时。
- 运行忽略用例 tls_read_lease 时使用一次性 MySQL 和 PostgreSQL 实例。FDSHELL_SQL_FIXTURE 指定 mysql 或 postgres，LOOP_PORT 指定回环端口，FDSHELL_SQL_LAB 指向只含临时证书 ca.pem 与临时口令文件 password 的测试目录。账户 lab_user 在 lab 库可读取 demo 表的 id 与 label，样本为 1 和 sample。校验信任隔离、表目录边界与撤权，再各对测 32 次整数查询和按主键查询。测试专用 CA 仅在指定回环目标和测试任务内生效。首次查询后临时撤除测试 CA，连续读取时间和库列表各 32 次以验证复用。MySQL 由无默认库返回指定库时必须重新握手，缺少可信 CA 时失败，恢复后重试只读查询。PostgreSQL 应保持在同一个配置库。
- 大输出测试保持原 5 秒超时，分别检查超限中断和下一条命令。不得用放宽超时、降低并发、跳过授权或提前返回替代性能改进。

## 更新检测

- 在完全静止的窗口观察启动检查，核对本地时间、关闭自动检查、重新开启立即检查和返回前台补查。检查中不可重复提交。用同一版本、较新版本、清单不可用和断网逐一验证。网络失败时保留已确认的版本信息。
- 在 Windows 上运行 `python scripts/test_update.py`，用独立的每用户安装标识、带空格的中文目录与测试程序验证 MSI。取消交接不改变版本。允许交接后，等待旧程序正常退出，核对注册的版本和目录、目标文件内容以及新进程写回的启动标记。测试后卸载独立标识的测试包。
- 回归「点击退出并安装后只退出」时，连续重绘不得清空安装意图。旧进程退出前，更新进程必须持有已复核的安装包。在线客户端或工作区会话需用户确认断开。取消、出现新的 MCP 会话、仍有未保存的修改或安装程序未就绪时，保留原窗口。更新工具仅允许固定缓存文件，不接受外部指定的程序或安装参数。

- 用当前版本和较早版本分别检查。常规请求只读取固定仓库正式发布页的重定向。相同版本不请求附件，新版本可读取校验清单与安装包大小，用户点击下载前不获取安装包正文。
- 运行 `go test -run Release ./...`（在 queuebridge 目录）。覆盖匿名限流、错误仓库、预览标签、重复摘要、修改内容和超出大小限制。缺少可靠摘要时只显示版本和发布页。
- 在线执行 `cargo test --bin fdshell-app anonymous_release_check -- --ignored --nocapture`，另核实设置页和实际下载内容。仅公开网页可用不能证明更新检查成功。

### 会话与更新交互回归

- 两个同名客户端、三个连接，逐项撤销与恢复，核对授权、审计目标和会话号，再断开其中一条。检查另一条会话及其授权保持有效。
- 连接表单按十种驱动测试。覆盖关闭保护的取消和确认、连接保存后的权限范围、只读回切。另在数据库申请中分别验证只读保护、未启用 TLS、未选库和可写范围。
- 设置环境变量 `FDSHELL_GLASS_PATH` 指向已有的本地目录，运行 `cargo test --locked -p fdshell-app --bin fdshell-app -- online_client_capture install_confirmation_capture --ignored`。检查明暗、窄宽、长连接名、剩余时间、断开和撤销位置。截图使用合成会话和更新元数据。
- 已校验安装包遇到在线客户端时，测试第一次点击、取消、会话变化、重新确认和设置草稿拦截。用 `python scripts/test_update.py` 对独立测试产品验证取消、正常交接及安装后重开。

## 达梦运行时

1. 先生成锁定的运行时镜像。在 queuebridge 运行 `go test -count=1 -run DMRuntime ./...`。检查实际归档、无网络复用、缓存复用、损坏修复、路径越界及超限截断。镜像用例跳过时不能视为安装包验收通过。
2. 用系统 Java 和无 Java 的独立用户目录分别连接隔离 DM8。断开外网并清空测试目录内的专用缓存，从安装目录首次连接。验证普通连接、双向 TLS、错误证书、读写冲突、迁移、导入导出、元数据、MCP 授权边界和会话退出。用 `scripts/TestDmTransport.java` 核对预登录协议。用 `dm_loopback_session_only` 验证仅授予 CREATE SESSION 的隔离账号能列出自己的空模式，读取自增字段和混合大小写列名。另在桌面从“创建并打开”进入普通账号的模式，查看表数据、主键和原生 DDL。
3. 运行 `python scripts/test_installer.py`。核对唯一 MSI 中的程序、许可与运行时，检查标准版和旧离线版升级、修复及卸载。公开后复验重新打开及更新检查。

## 冲突、复现与日志回看

- SFTP 回环覆盖旧版本提交失败、只读取得远端新版本、保留本地草稿、采用 CRLF 基准和第三次变动拒绝覆盖。核对另存阶段的来源标记、同名拒绝与写入完整性。用 comparison_controls_preserve_the_document 验证两种主题下的窗口操作。
- 在隔离 Kafka 运行 kafka_draft_roundtrip。专用主题 fdshell-replay-lab 仅用于合成消息。比较建草稿、取消、主动发布前后的分区末位点，核对空值、空字节、同名消息头、二进制 Key 和正文，确认未选择的追踪字段未发送。
- 在隔离 Docker 准备名为 fd-review-scroll 的容器，先输出超过 200 行再每秒输出一行递增编号。运行 docker_review_scrolling，启用自动刷新后向上滚动，跨三个轮询间隔验证快照不变，点击「回到最新」验证已读到更新编号。
- 服务用例默认跳过，单独在对应测试环境运行。设置 FDSHELL_PICKER_PREVIEW 为已存在的输出目录可留存原生界面截图，截图仅使用合成数据。

## 宽表与单条消息

- `find_column_frames` 和 `message_find_frames` 覆盖明暗、窄窗、玻璃开关和方向切换。测试前把 FDSHELL_PICKER_PREVIEW 设为已存在的空目录，可输出原生截图。需要核对表头、第一行、固定边界、完整数值、中文跨行及命中滚动位置。
- `postgres_column_navigation` 只连接回环地址。使用临时测试实例，FDSHELL_COLUMN_PORT 指定端口，数据库 postgres，角色 demo。准备 public.fdshell_columns，50 行、24 个整数列，从 field_0 到 field_23，其中第 19 和 24 列分别改名为 warehouse_id、warehouse_name，主键 field_0 从 1 开始。测试本身只查询。
- 临时消息服务单独运行 `local_broker_pointer_roundtrip` 与 `kafka_draft_roundtrip`。检查查找前后的发布草稿、过滤范围和收发记录，只有明确发布时才新增消息。

## 发布检查

核对源代码、变更记录、构建产物、版本号、第三方许可和 SHA-256。确认发布树和历史没有个人路径、真实连接、凭据、测试截图与内部报告。公开后通过未登录请求验证正式版本、安装包摘要和应用内更新提示。

## 目录与数据分页回归

在隔离测试服务运行 `live_catalog_workflow`，用 MySQL、PostgreSQL、达梦分别核对首屏、主键连续翻页、排序、按需统计、越界和编辑保护。不得用现有业务库造数。使用同一套回环环境和独立截图目录，在测试库新增 `page_sample(id INT PRIMARY KEY, title VARCHAR(64))`，MySQL 与 PostgreSQL 分别插入从 1 开始的 9000 和 300000 行，标题使用 `value-` 加编号。更新表统计后运行 `live_seek`，核对每页 300 行、首行主键、末页和回首页。页码中的估算值不得当作上限。用 `accepts_page_number_by_enter_and_click` 验证回车与点击。

在该测试库增加 `zseek001` 至 `zseek205` 共 205 张空表。MySQL 另为隔离账号提供同名的 205 个可见测试库。运行 `live_list_seek`，检查第 1 页到第 3 页的表清单往返、库清单前后游标和空页保护。SSH 文件列表越过缓存边界不得发起连续读取，Redis 扫描的返回数不可用来推算总页数。

审计列表使用同一页码控件。用 `persistent_cursor_delete_and_clear` 检查过滤结果总数、非连续页的第一条事件和新事件插入后的页边界。界面复测需在筛选、直接跳末页、返回首页和切换在线客户端后检查记录区间。仅查询当前页的记录，详情按需读取。
