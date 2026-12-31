# 验证范围和复测

`scripts/check.ps1` 检查依赖边界，执行 Go 校验与测试、资源一致性检查、控件清单、命令与语言校验、Rust 格式化、静态检查、工作区测试和发布构建。默认测试不自动访问外部业务服务。

## 0.1.89 具名 Agent、快捷键与磁盘挂载

- 在 Windows x64 上运行工作区默认测试，926 项通过，162 项默认跳过。另单独执行 Agent 创建与列表、完整设置、在线会话、审批、磁盘和快捷键的 6 项界面渲染测试。快捷键与中文输入法用合成键盘事件检查焦点、冲突、选词及保存，不代替每种物理键盘与输入法的实测。
- 用隔离存储检查重复复制、改名和重启后编号不变，同一客户端分别新建的 Agent 编号不同。删除后拒绝旧配置并撤销对应授权，其他 Agent 保持在线。测试损坏的配对文件和凭据，确保不会自动降级到普通接入。
- 用本机一次性 PostgreSQL 和 Mosquitto 测试一次性批准、配对只读恢复、同名不同配置隔离、离线撤销和消息收发。重连时重新获取句柄，授权不续期。Cursor、VS Code 和通用 JSON 仅验证配置结构，未做完整客户端接入验证。
- 独立测试产品从 0.1.88 升级到 0.1.89，核对取消、安装路径和升级后重启。测试目录与用户安装隔离。

## 0.1.88 MCP 配对、读权限恢复与撤销

- `cargo test --workspace --locked` 覆盖签名异常、冒用标签、连接版本变更、写入申请、原期限、撤销在途读取、单次审批并发与真实按钮交互。使用 `native_direct_read_prompt` 和 `online_client_capture` 检查共享范围、窄窗口及无在线会话时的撤销入口。
- 配对接入必须通过 [Ed25519 严格验签](https://docs.rs/ed25519-dalek/3.0.0/ed25519_dalek/struct.VerifyingKey.html#method.verify_strict)。运行 `invalid_config_proof_does_not_fall_back_to_anonymous` 和 `paired_identity_requires_the_current_handshake`，确认无效证明与上次连接的证明均被拒绝，正常证明能得到原配对身份。升级时还要使用旧桥接程序复测原配置。
- 并发审批用 `paired_approval_resolves_siblings_without_extending_to_writes` 和 `cancelling_a_write_or_preflight_retires_the_prompt_for_all_waiters`。让不同进程同时等待同一配对的只读授权，核对撤销先于唤醒时的拒绝、未获授权的写请求和其他客户端的隔离。取消原始预申请或写操作后，旧弹窗不得批准，也不能留下配对授权。
- 使用 `scripts/test_mcp_stdio.py` 在桌面未启动和已接入两种状态下检查工具、资源、资源模板的无效分页游标和请求元数据。无效请求不得改变客户端身份，错误的取消通知不得中止有效请求。
- `python -B scripts/test_mcp_clients.py --tests <桌面测试程序> --app <桌面程序> --bridge <桥接程序> --claude <Claude Code 程序> --workbuddy <codebuddy-lite-wb.mjs> --codex <Codex 程序>` 需要 Windows、Python 3.11 以上和 Node.js。每个客户端使用独立临时用户目录，不读写日常客户端配置。Claude Code 和 WorkBuddy 随附客户端各启动两次 `mcp list`，服务端核对配置证明、应用标签及不同会话。Codex 启动两次 app-server，每次两个临时对话，检查工具发现、配对状态和新旧会话。普通配置另用 `scripts/test_mcp_codex.py`。以上验证不包括模型对话、图形客户端的配置导入或第三方账户登录。
- `scripts/test_mcp_loopback.py` 使用本机一次性 PostgreSQL 与 Mosquitto。先批准配对读取，再接入普通配置、同名不同密钥、原密钥及离线撤销后的原密钥，核对实际读取、过期句柄、剩余时间和撤销。配对夹具生成临时密钥，测试输出不打印配对配置。

本轮在 Windows 上通过了上述三款客户端的命令行接入测试和本机回环测试。核对了 70 项工具的发现、68 项需连接工具的失效句柄、16 个并发会话以及桌面退出后的重新发现。测试桌面的自动更新请求由本机代理隔离，公开版本检测与下载安装包另行验收。

侧栏回归使用 `scripts/check_search.py`。在明暗两种外观、三档宽度和五档缩放下测量搜索图标、文字和侧栏固定入口。扫描设置整行检查残留或重复的角标，核对行尾角标直径和数字位置。

## 终端、远程文件与消息复用

- [Windows 本地终端](local-terminal.md)的 local_terminal_live_conpty 测试启动真实 CMD 和 PowerShell，检查输入输出、窗口尺寸、Ctrl+C 和退出。使用隔离目录运行，避免引入个人配置。
- [SSH 登录与连接耗时](ssh-settings.md)覆盖 SSH、SFTP 和 Docker 共用的参数。隔离 OpenSSH 测试以临时账号保存 0775 和 0777 目录下的普通文件，确认 0775 目录中显式覆盖上传成功，0555 目录拒绝写入。模拟他人修改内容、修改权限，以及 MCP 尝试写入共享目录，验证拒绝时仍然保留原内容。回环测试还覆盖暂存损坏、拒绝重命名、6 MiB 分段编辑及 UTF-8 跨段。
- [Docker 通过 SSH](docker-ssh.md)的常规虚拟机测试使用模拟 Engine。运行 `python scripts/test_ssh_vm.py --docker --python-packages <离线包目录>` 可在隔离客体启动真实 Engine，须在 Docker 测试目录内备好脚本校验的 docker-29.10.2.tgz。引擎只监听客体的 Unix 套接字。测试用指定私钥登录，读取一个临时容器并确认只读限制阻止删除。未向业务服务器发送请求。
- 消息右键菜单在 MQTT、Kafka、RocketMQ 和 RabbitMQ 中共用。通过 copy_identifier_from_empty_message_never_uses_the_composite_caption、row_menu_copies_exact_wire_text_or_binary_without_changing_selection 和 mqtt_row_reuse_is_local_and_requires_consent_for_an_edited_draft 实际打开菜单并核对动作次序。复制及可用的草稿操作之后，只保留「对比字段」和「查找关联记录」两项分析操作，最后是「删除本地记录」。只读时不提供填入发布区。对比取同主题、同方向的上一条可见消息。
- 用 multiline_drag_preserves_stripes_and_empty_rows 测试跨空行拖动，检查浅色和深色主题下选区、行号与条纹。
- `python scripts/test_mqtt.py <mosquitto.exe>` 启动隔离的 Mosquitto 实例，检查 MQTT 3.1.1、5.0、历史、MCP 及桌面消息交互。用合成数据测试 MQTT 与三种队列的发布草稿，核对取消替换、只读、被移除的记录、原始字节和发布路由。草稿测试不发送消息。

0.1.88 的 Windows 验证中，工作区常规测试 919 项通过，160 项默认跳过。另行运行本地 ConPTY、SFTP 回环、5 项隔离 SSH 客体测试、真实 Docker Engine 29.10.2 的 SSH 测试和 5 项 Mosquitto 测试均通过。Clippy、Go 测试和静态检查、共享控件、配色与本地化校验通过。三种队列的草稿交互使用模拟消息，未验证实际业务主机的 ACL、Windows Agent 登录及长时间 VPN 保活。

## 0.1.87 SFTP 传输与远端文件保存

- 在隔离 OpenSSH 虚拟机运行 `scripts/test_ssh_vm.py`。分两次拖入文件和目录，核对嵌套文件、空目录、并发、切换页面与目录刷新。确认相似前缀的其他文件仍能编辑，在扫描时打开同路径编辑窗口会阻止上传写入。用临时文件检查只改时间、同长度不同内容、权限变化、共享目录只读比较、目录拒绝创建临时文件和恢复后显式保存。
- 运行 `scripts/test_ssh_loopback.py` 检查过期分段、暂存损坏、原子重命名拒绝、第三方并发更新及保存后回读。用 `save_failure_layout` 检查宽窄窗口的草稿操作与继续输入。
- 用 `transfer_action_frames`、`cancel_hit_target_is_inside_the_active_row` 和 `transfer_gallery` 检查传输四栏、单条和混合列表、上传取消、下载暂停与取消、长列表和空分类。

本轮复测使用 Windows 客户端、隔离 Linux 客体和本机回环服务。工作区 855 项测试通过，151 项默认跳过，另行运行的 OpenSSH 客体四项均通过。单文件和混合列表截图见[传输面板](15-hig.md#检查数据和后台任务)。调试构建在大文件回环测试中触发服务时限。按脚本使用优化构建，设置 FDSHELL_TEST_DOCUMENT、FDSHELL_TEST_NODELAY、FDSHELL_TEST_SHIFT 为 1，FDSHELL_TEST_DOCUMENT_MIB 为 17，验证全文回写和回读通过。单次保存及校验耗时 2374 毫秒，仅代表本次回环样本。未连接业务服务器。

## 0.1.86 工作区排障与恢复

测试使用合成数据、回环地址和一次性客体。用户入口见[任务清单](16-troubleshooting.md#功能入口与当前边界)。

- 用 `reviewed_paste` 检查取消、编辑、终端模式、尾部换行、控制符和分包。运行 `scripts/test_ssh_vm.py` 的 Vim 与 Python 两种隔离环境，核对方向键、点击定位与复制。测试环境仅在本机开放 SSH。
- `ssh_vm_log_windows` 使用带中文和 ANSI 的合成稀疏日志。在约 2.8 GiB 文件末尾 32 KiB 内布置 200 个匹配项，同时用 8 字节的文件做对照。检查命中位置、轮转、截断、字节替换与链接拒绝。该对照未覆盖全文件无命中或真实 VPN。
- `ssh_vm_real` 检查 1,048,583 字节的单文件，损坏前缀被拒绝。无摘要扩展的服务读取 1,048,576 字节校验，续写 7 字节。该场景不节约前缀网络流量。未在支持远端摘要的真实服务器验证节流效果。
- `scripts/test_mqtt.py` 启动独立 Mosquitto。MQTT 3.1.1、5.0、WebSocket、TLS、MCP 回执与桌面历史共 5 个用例通过。另用本地消息检查冻结、重复字段、JSON 指针、大整数、Kafka 二进制键与重名头、RocketMQ 和 RabbitMQ 路由。三种队列的新关联功能未连接真实集群测试。
- `sql_mcp_loopback_roundtrip` 只连接一次性回环实例。Windows 保留默认端口时，可以将 `FDSHELL_MCP_MYSQL_TEST_PORT` 与 `FDSHELL_MCP_PG_TEST_PORT` 分别设置为隔离 MySQL 和 PostgreSQL 的临时端口。先确认端口确属本次实例，再运行测试。两端使用 `fd35` 测试库和用户，`FDSHELL_DM35` 指向本轮临时口令文件。
- `loopback_data_tool` 的临时数据库使用 `visits(record_id, source)`，预置 `201` 和 `Web`。核对一次更新成功、按相同旧值再次更新返回冲突、回读为新值。`waits_scoped_loopback` 另需主键 `1` 的一行。MySQL 账号可读取 `INNODB_TRX` 且启用了等待计时时，设置 `FDSHELL_WAIT_TIMER=1`。无法读取计时的受限账号保持该变量未设置，核对耗时显示为空。
- 分别在临时 PostgreSQL 16.2 和 MySQL 8.4.8 运行 `waits_scoped_loopback`。核对阻塞前、阻塞中、释放后计数 0 → 1 → 0，以及授权、跨库和不同登录隔离。PostgreSQL 表锁能定位到 public.visits，事务 ID 等待未推测对象。MySQL 使用系统时区转换后，在 UTC、UTC+8、UTC−7 和 SYSTEM 会话对同一等待样本得到相同秒数。达梦仅核对视图及合成筛选，未在 DM8 上重现真实等待。验证加密草稿重新打开、绑定目标变化、篡改和移除，未模拟系统掉电。
- 在本地 Redis 8.4.7 TLS 1.3 环境运行 `scripts/test_redis_mcp.py`，按前缀命中 1 个键，原到期时间未改变。未在大规模生产集群压测。
- Rust 测试覆盖 Docker 时间戳相同、缺失、上下文隔离和筛选。运行 Go 的 `TestTimelineLogOptions` 检查 API 参数。对本机双向 TLS Docker 测试虚拟机指定 `FDSHELL_TIMELINE_PORT`，运行 `timeline_isolates_an_unavailable_source`，验证来源失效时仍能查看另一个容器的带时间戳日志。

## 窗口移动和终端定位

- 运行 `logo_drag`、`fast_caption_drag` 和 `dialog_drag`，核对主窗口、文件窗口、常规弹窗和设置页。检查标题拖动、边界、关闭按钮和重新打开后的初始位置。
- 运行 `prompt_click`，覆盖普通及应用光标模式、中文、自动换行、链接和快速点击后立即输入。拖选、密码提示、已执行的行和鼠标接管模式不应产生方向键。
- 运行 `scripts/test_ssh_vm.py --editor-packages DIR`，在隔离 SSH 会话中粘贴路径，依次按 Ctrl+A、右、左、Ctrl+E，单击中间字符，再按 Ctrl+A 并点回同一位置，插入文本。对超过终端宽度的输入，点击上一行并插入文本。核对远端实际回显、光标位置和后缀，再清空输入，全程不提交这行内容。

## 0.1.85 SSH 指纹核对与文件行号

- 用 `scripts/test_ssh_trust.py` 在回环地址模拟换钥。分别用 Ed25519、ECDSA 和 RSA 各核对 22 次握手，覆盖同地址新建连接、取消、重试、核对后再次换钥、绑定后重连。取消后保留新输入的密码，每组中仅最后一次通过核对的测试可以提交该密码，系统记录保持不变。没有可信指纹时应停止。
- 设置 `FDSHELL_SSH_VM_PNG`，运行 `scripts/test_ssh_vm.py --editor-packages DIR`。用真实鼠标事件打开菜单，切换 BusyBox vi 本地行号并核对绘制内容。切换 Vim 原生行号并检查远端屏幕。继续验证光标、翻页、插入和退出。定制状态栏可能不提供可识别的信息。
- 用 `host_identity_capture` 和 `filewindow_capture_rows` 检查窄窗口、明暗主题和 100% 至 200% 缩放下的核对操作、行号间距、分隔线和条纹。检查本地行号不参与正文选区，日志只在能确定绝对行号时显示绝对值。

## 0.1.83 外观和后台更新

- 在隔离 Redis 上运行 `scripts/test_service_views.py`，确认命令候选可点击，Enter 只提交一次，临时密码不进入命令区，点击空白处可继续输入，历史与清屏保留草稿，写命令仍被拦截。切换宽窄窗口和 100% 至 200% 缩放，检查提示符、折行与缓存的屏外行不改变条纹顺序。

- 默认外观不应载入任何图片。用 `FDSHELL_READING_SAMPLE` 指向本地示例图可单独预览选图效果。切换工作区和整个应用，确认裁切框随区域宽高变化，滚轮以指针位置缩放，拖动结束后辅助线消失。图片不随安装包分发。
- 运行 `scripts/test_installer.py --exe <发布程序路径>`，检查个人路径跨块、大小写及宽字符识别，并用隔离产品测试安装和回滚。用 `scripts/test_update.py` 检查取消安装和更新后重启。
- 将 `FDSHELL_GLASS_PATH` 指向空目录，运行 `cargo test --locked --bin fdshell-app filewindow_capture_rows -- --ignored`。同一编辑窗口依次显示两种自定义行色、关闭全部条纹、恢复默认。检查普通文件、分段编辑与日志，覆盖深浅色主题和 100%、125%、150%、175%、200% 缩放。按行对无文字区域连续 51 个像素分别取三个通道的中位数。
- 使用隔离的已解锁设置库和示例连接拍摄主窗口。对照无图、仅工作区和整个应用，按相同坐标核对深浅色下侧栏、顶部栏和文件窗口的像素变化。避免禁用态的文字和图标误导评审。逐一检查三种数据库、Redis、MQTT、三种消息队列和 Docker 视图，独立文件窗口用相同位置和相同行号对比。
- 设定 `FDSHELL_GLASS_PATH` 与 `FDSHELL_STRIP=wallpaper-scope`，运行 `module_strips_capture` 与 `scripts/check_strips.py`。再将 `FDSHELL_STRIP_WALLPAPER` 指向本地样图，改用空输出目录重跑。对有图帧运行检查时附加 `--baseline` 和无图帧目录，验证双向拖动时背景确实发生变化，镜片中心的各颜色通道差异不超过 2 级，同时核对文字与回落状态。
- 使用 100%、125%、150%、175%、200% 缩放检查外观页左右列与裁切窗口的文字基线。玻璃开启和关闭分别测试按下滑块边缘不跳值、拖动到轨道外、松开、点击轨道定位。对比原生截图中 `slider-held` 与 `slider-dark` 的初始帧、按压帧、移动帧和回落帧。使用独立的空目录设置 `FDSHELL_DRAG_ROOT`，运行发布构建的忽略测试 `appearance_drag_probe`。每种材质、每个目标分别录制 80 帧。测试含 GPU 同步等待，不能代替窗口实际呈现帧率。
- Windows 安装包使用随机测试标识验证升级、故障回滚、修复与卸载。分别记录 MSI 字节数、安装目录逻辑长度和文件实际磁盘占用。仅对本包交付的可执行文件尝试 [Windows 透明压缩](https://learn.microsoft.com/windows-server/administration/windows-commands/compact)，不支持时保持普通文件。复核安装前后摘要与第三方工具启动，检查安装目录中的无关文件未被改动。
- 使用黑白棋盘壁纸，将两行的颜色设为黑白，把不透明度调到 100%。检查深浅色、语法高亮与 ANSI 文字。切换到备用屏幕后应保留程序指定的背景。

- 运行 `cargo test --locked --bin fdshell-app reading` 覆盖旧设置、选色、保存和取消、默认色、布局、设置关闭与重复下载。用空目录设置 `FDSHELL_READING_SHOTS`，单独运行 `reading_settings_capture` 并传入 `--ignored`，检查深浅色、玻璃开关、窄窗口、单页取色板、图片裁切及终端画面。
- `cargo test --locked --bin fdshell-app -- ui::transfer::tests common_types_are_case_insensitive` 检查拖放收集、自动展开、手动关闭和图标映射。指定独立的 `FDSHELL_READING_SHOTS` 目录后运行 `cargo test --locked --bin fdshell-app transfer_gallery -- --ignored`，检查 125% 浅色与 150% 深色下的 128 条记录、空筛选、已取消、单条和清空。用 `python scripts/test_ssh_loopback.py` 验证回环服务的多文件传输、冲突和取消。
- 仅在独立的空 `LOCALAPPDATA` 下设置 `FDSHELL_TEST_VERSION`、`FDSHELL_TEST_DIGEST` 和 `FDSHELL_TEST_SIZE`，运行 `live_progress` 并传入 `--ignored --nocapture`。必须取得已公开的 Windows 安装包，关闭和重开设置期间字节数不回退，最终校验匹配。测试不安装下载的文件。

## 0.1.82 混合输入

- 运行 `mixed_wheel_and_key_events_reach_the_pty_in_order`，在共享终端的同一帧输入向下滚轮、右移和向上滚轮。三组事件必须按顺序到达，不能把相反方向的滚动抵消。普通 Shell 保留本地滚动，Ctrl 加滚轮只改缩放。
- 运行 `shifted_tab_is_backtab_in_both_cursor_modes`，核对普通与应用光标模式的 Shift+Tab，松键不应再发送。

## 0.1.81 终端导航和消息发送反馈

1. 运行 `scripts/test_ssh_vm.py --editor-packages DIR`，目录中放入已签名的 Alpine 索引、OpenSSH、Vim、less 及相应依赖包。通过真实 SSH 在临时文件的 160 行文本上测试 vi、Vim。普通模式和插入模式分别验证四个方向，再检查 Home、End、翻页、Alt 加滚轮及退出。移动后输入一个字符并核对落点，避免只检查本地按键编码。检查 less 上下逐行滚动和返回 Shell。
2. 部分 Windows 伪终端未透传备用屏幕和应用光标标志。实机链路与模拟协商需分别验证。用 `negotiated_cursor_keys_and_wheel_do_not_leak_into_the_shell` 覆盖模式切换、补全抢键、鼠标报告和返回普通终端后的滚轮行为。
3. 在隔离 MQTT 服务中用 `scripts/test_service_views.py` 冻结接收显示后发布，核对发送条目、主题计数和回执。检查 QoS 0 与服务端确认的区别。导入、失败和非发布回执不得产生成功反馈。恢复显示后不得重复追加。
4. 对 Kafka、RocketMQ、RabbitMQ 分别用 `queue_service_views` 发布不符合当前筛选的消息。确认成功状态始终可见，主动定位才清除冲突筛选，保留发送草稿并核对实际目标。仅用隔离测试资源执行写入。

## 0.1.80 主机身份与连接诊断

1. 用 `scripts/test_ssh_trust.py` 指定测试二进制与同版本应用，在回环地址轮换 SSH 主机密钥。核对首次信任、变更拦截、确认期间再次换钥、已保存密码隔离、专用记录重连、原记录重连及撤销标记。检查无凭据探测，原系统记录不可改写。另用 `host_identity_capture` 检查深浅色及窄窗口，取消后不保存。
2. 隔离 MySQL、PostgreSQL 实例分别检查受信、不受信、服务端要求加密和再次使用有效证书。验证达梦双向 TLS、JDBC 连接拒绝、断链与嵌套异常。核对 Redis 的连接、认证、选库和命令权限。
3. MQTT 3.1.1 和 5.0 检查 TLS、WSS、双向认证、延迟确认和错误证书。三种消息队列与容器引擎分别检查证书拒绝和网络错误。容器写请求送达后断线必须提示结果未知，不得重放。
4. 回环和虚拟机验证不能确定特定 VPN 实际指向哪台服务器。跨网络复核要使用同一时刻的目的地址、VPN 路由、主机指纹或证书名称。

## 0.1.79 远端文件与终端

1. 指定本地截图目录 FDSHELL_GLASS_PATH，运行忽略的 filewindow_capture 系列测试。浅色和深色分别在 100%、125%、150%、175%、200% 缩放检查脚本、配置文件、大文件和只读日志。空行占一行。普通文件从 1 开始，局部日志和分段显示的超长行用 + 标示片段内编号。冲突对比保留变更行颜色。
2. editor_copy_excludes_ruling_and_preserves_spaces 核对缩进、空行、中文、尾换行和编辑状态。editor_click_on_visible_row 核对光标，jump_to_last_and_first 核对大文档首尾跳转。设置 FDSHELL_PERF 后可扩展到 30 万行。
3. 用隔离 SSH 测试机运行选区复制测试。先拖选文件名并按 Ctrl+C，确认只产生一次复制命令，远端仍能读取输入。按 Esc 清除选区后再次按 Ctrl+C，确认前台等待退出。不读取系统剪贴板内容。按 IP 连接，提示符使用来宾主机名。切到 /tmp，暂停跟随并返回主目录，核对文件栏仍在 /tmp，恢复后回到主目录。
4. 运行 MCP 协议回归，核对三项新增筛选参数均可省略。Redis 在隔离逻辑库分别测试普通和 TLS 连接。Kafka 核对重复消息头的顺序和未提交位点。Docker 用本机隔离引擎测试日志尾部搜索、上下文合并和无匹配。

## 0.1.78 工具清单和交互回归

1. 运行 `python scripts/test_mcp_stdio.py <应用可执行文件>`，核对[工具清单](mcp-coverage.md)、权限、旧版和新版客户端握手、失效句柄、断开和并发审计。测试使用临时桌面，不连接业务服务。另在本地临时数据库和消息服务上运行 `loopback_concurrent_stdio`，同时核对订阅等待、取消和同会话 SQL 请求。
2. 在隔离库构造 106 张表，分别让 demo 位于第一页和第二页。使用 `tls_read_lease` 核对同一条单表查询。使用 `quoted_names_fields_and_offsets` 对照带引号的列名、注释、精度、1,205 行样本的首尾页及显式与推断表名。达梦同时检查两个模式的同名表，切换时驱动进程不能沿用，空闲后须释放。
3. 执行 `click_completes_and_returns` 和 `entire_completion_row`，实际按下并释放鼠标，确认只补全且可以继续键入。运行隔离 SSH 来宾，连续产生两帧四列布局再恢复，核对命令行、光标和回显。切换隐藏标签、最小化、缩放及拖动分栏均需检查。
4. 在表格中先格式化 JSON，点空白、切换标签和翻页，检查弹层关闭。手动编辑的内容在返回原表时可恢复，取消后清除。核对带表头复制、重复字段名、空值和特殊字符。检查容器日志匹配行的上下文复制，确认不会带出筛选范围以外的大段日志。

## 0.1.77 目录、分页、并发与远端文件

测试服务均隔离，使用合成数据。界面截图由原生界面测试生成，用于检查控件与布局，不代表所有设备的显示情况。

| 范围 | 本轮观察 |
|---|---|
| PostgreSQL | 同一会话访问两个含同名表的库，按唯一键排序，25 页取完 1205 行。检查显式 LIMIT 和 OFFSET、当前库、版本、权限、分页与确认回执串库拒绝 |
| MySQL、PostgreSQL、达梦 | 三库共 188 次原生界面交互，核对表格、字段、索引、DDL、视图和导出入口。另做了 8 次切库回读，单行结果保留列别名。达梦复核两个模式的同名表，无法可靠取得注释时明确标记不可用 |
| 终端 | 在主屏和备用屏反复刷新反色中文表头。明暗外观分别在 100%、125%、150%、175%、200% 用 GPU 离屏渲染，检查整段底色及相邻列位置。见[常规显示](controls/terminal-wide-light.png)和[深色高分屏](controls/terminal-wide-dark.png) |
| SSH 与 SFTP | 在隔离 OpenSSH 来宾中查看 62.6 MiB 和 2.8 GiB 稀疏样本，验证首尾、追加、截断、两轮移走和重建、符号链接替换拒绝。2.8 GiB 文本连续打开关闭三次，仅取首个窗口。命令复核中文、分流输出和非零退出状态 |
| Redis 与消息 | Redis 复核真实加密连接和复用。MQTT 普通和共享订阅、非保留发布可在同一会话完成。约 4 秒空监听中 10 次 PostgreSQL 请求耗时 4.2–32.9 毫秒。三类消息队列分别回环，额外复核无路由退回 |
| 容器 | 在隔离引擎中检查资源、指标、详情和日志。暂停回看时保留 200 行，恢复跟随时显示最新记录 |

同一台隔离达梦实例上，目录查询交替运行 7 轮，两版每次均返回同一组 6 个模式。减少重复视图读取后，耗时中位数从 1564 毫秒降到 1333 毫秒。普通辅助索引使用统一标记。

该次记录未对生产数据执行写入。单机测试不能推断其他网络、所有权限组合或所有负载的响应时间。分页请求间数据可能变化，深偏移依旧有服务器开销，见 [PostgreSQL 分页](https://www.postgresql.org/docs/current/queries-limit.html) 和 [MySQL LIMIT 优化](https://dev.mysql.com/doc/refman/8.4/en/limit-optimization.html)。

### 混合负载与资源核对

安装版在连接列表页面采样 60 次，主进程工作集平均 85.9 MB，从启动到该次采样结束的峰值为 94.8 MB。混合负载另用优化测试程序，同时执行 SSH 文件操作、PostgreSQL 查询与写入回读、Redis、MQTT 和三种消息队列请求，叠加 15 或 260 个标签的离屏渲染。两个版本交替各测一次，每次 8 项用例通过，退出后各测试作业中的进程数均为 0。

| 标签 | 玻璃 | 主进程均值 MB | 主进程峰值 MB | 进程树峰值 MB | 进程树私有驻留峰值 MB | 进程树 CPU 毫秒 0.1.76 → 0.1.77 |
|---|---|---|---|---|---|
| 15 | 关 | 45.5 | 73.3 | 177.0 | 73.1 | 5062 → 4594 |
| 15 | 开 | 49.4 | 81.2 | 164.3 | 73.5 | 5297 → 5188 |
| 260 | 关 | 46.6 | 79.5 | 163.0 | 72.2 | 7297 → 6141 |
| 260 | 开 | 67.9 | 126.1 | 198.9 | 91.1 | 6812 → 6641 |

按 [Windows 工作集计数器](https://learn.microsoft.com/en-us/windows/win32/api/psapi/ns-psapi-process_memory_counters_ex2) 计量。主进程峰值取系统记录，进程树峰值取约 8 毫秒间隔的采样最大值。进程树包含 SSH、控制台及协议子进程，共享内存可能重复计入。私有工作集单列。进程树工作集超过 130 MB，单次测试不能证明所有工作负荷都能持续降低 CPU 或加快响应。

单独运行 4 轮回环 Redis GET，每轮 48 次，取各轮中位数的中位数。桌面直读 0.366 毫秒，MCP 含审计 2.650 毫秒，开始与结束持久化分别为 0.994 和 1.075 毫秒。保留两次持久化，未达到单次读取与桌面直读同速的目标。

## 0.1.76 连接与资源复测

- 达梦在同一查询标签中切换已有的两个模式，分别交替使用重新登录和空闲会话复用。每次回读当前模式并检查连接目标，切换到不存在的模式时检查失败恢复。再测目录关闭、切换连接和临时密码。目录最多保留一个待移交的空闲会话，8 秒未选择就释放。其他数据库仍按目标库建连。
- 用回环服务运行 `redis_mcp_plain` 和 `redis_mcp_tls`。设置 `FDSHELL_MCP_TIMING=1` 采集授权、开始记录、命令、结束记录的分段耗时，区分单次和多客户端。用 16 个授权会话各读取 24 次，复核 768 条审计记录，确认拒绝、撤销、连接隔离和加密存储行为。分段计时仅在测试构建使用。
- 浅色和深色分别在相同窗口、主题和缩放下抓取原始画面。检查纯色压缩前后图像一致，再用彩色底图、文字、滑动与嵌套弹窗复核完整采样。内存和 CPU 单独取样，不能把截图回读的临时缓冲计入日常空闲数据。

- 图形资源回收。仅在已测的 0x1002 / 0x1636 集成显卡使用 Vulkan 时尝试提前回收上传缓冲。窗口帧间隔小于 13 毫秒、超过 40 毫秒或本轮页面处理已用 8 毫秒时仅非阻塞检查。其余帧至多请求等待 2.5 毫秒。连续 3 次失败或一次检查实际超过 4 毫秒后停用该优化，不关闭动画或玻璃。对照需固定缩放与分辨率，并单独统计切页时的帧时间、CPU 和峰值。

## 0.1.75 同类入口复测

- 安装和恢复。使用 `scripts/test_installer.py` 生成独立产品编号，用内容不同的 MCP 程序模拟升级。核对中途失败后所有安装文件的摘要、其他文件保留、中文自定义路径、只修快捷方式、完整修复和卸载。安装日志同时检查 1926 和 1909，不能只看退出码。

- 首次打开。用全新的临时目录并发请求 Kafka、RocketMQ 和 RabbitMQ，随后复用同一目录再读。核对单份协议组件、完整校验、损坏文件拒用，以及容器交互终端和升级助手。使用独立测试产品验证取消、安装和重启，避免覆盖真实环境。

- 连接和目录。使用隔离库，依次执行临时登录、切库、切回旧库、按关键词检索和迁移预览。分别模拟握手无应答、空闲连接失效、权限不足和认证拒绝。只恢复可安全重复的目录读取，不重放用户 SQL。
- Redis。使用仅可读取部分元数据的测试账户，检查同一批次可读键、过期键、超长字段和权限变化。整条连接失去认证时必须报错。验证多页预览、复制和只读滚动条。
- MCP。使用临时授权核对同库连续浏览、切换目标、过期、撤销和多客户端并发。按每次已执行操作核对开始与结束事件。分别记录连接复用次数、桌面直读与含审计请求延迟。
- 图形与多页。运行优化构建中的 multi_page_render_probe，使用 FDSHELL_BENCH_PROFILE=daily 选择 15 页，默认重载为 260 页。分别设 FDSHELL_BENCH_GLASS 为 off 和 on。用 atlas_density_capture 核对多个缩放比例和大图上传。进程工作集、峰值工作集、私有内存和外部服务消耗应分别列明。渲染夹具不能代替实际业务请求或桌面进程测量。

## 0.1.73 分页、消息菜单和 SQL 回读

- 工作区默认测试通过 668 项。专用环境用例独立运行，未全量执行所有忽略项。三种引擎均在回环隔离环境操作，使用合成数据。
- 运行 live_seek，核对 MySQL 8.4、PostgreSQL 18 和达梦 DM8 TLS 的页码全选、末页、中间页和首页。运行 live_list_seek 验证 MySQL 和 PostgreSQL 表清单的第 1、3 页往返。按五档显示缩放核对共用页码行，检查浅色、深色、玻璃开关以及非数字、越界和超长粘贴。
- 使用每页 300 行、主键间隔为 2 的 PostgreSQL 100,000,003 行测试表。live_heavy_ui_seek 经实际输入事件和离屏渲染验证，后台得到 333,334 页约需 10.95 秒，统计期间转入第 2 页用时 45 毫秒。随后跳到第 166,667 页、末页、首页分别为 34、26、25 毫秒。末页 103 行。时间从提交页码至测试界面收到指定页，包含渲染等待。单机单轮数值不代表远程网络或任意排序的上限。
- live_sparse_pages 在上述表和 MySQL 1,000,003 行表各做 14 次主键升降序跳转，核对行号、键、内容、余数与下一页状态。统计和分段信息在同一可重复读快照中生成，定位点最多 256 个。多次翻页期间外部变更后可刷新重新统计。
- 三种引擎运行 ddl_catalog_roundtrip 和 clipboard_query_and_export_replay。实际建表、导出、回导后比对表结构。表格复制、带别名的查询结果复制和 SQL 文件分别经应用及原生执行回读，共 18 条数据路径。另验证 PostgreSQL 下一条自增值和 MySQL 非 UTC 会话的时间值。未实测 MySQL 5.7。受限回导不支持的依赖和表达式需单独处理，单表脚本不涵盖全部数据库对象。
- 分别在 PostgreSQL 18.7、MySQL 8.4.8 和 DM8 创建相互引用的表，从导出列表选择所有普通表，生成原生 SQL，在空库或空模式执行文件。检查表和列注释、主键、唯一约束、双向外键与删除规则、CHECK、默认值、复合和独立索引、记录内容。前两种引擎额外核对函数索引和索引注释，PostgreSQL 核对条件索引、INCLUDE 和非默认模式。复杂定义用受限模式导出时应拒绝，不能留下残缺文件。
- PostgreSQL 使用 UTC、Asia/Kathmandu 和 America/New_York 会话检查“现在”保持同一瞬间。MySQL 验证 TIMESTAMP(6)，DM8 验证有偏移的 TIMESTAMP(9) 真实列，插入和更新均保留九位小数。单独查询达梦时间表达式时服务端返回的精度可能不同。
- live_catalog_workflow 在真实服务上完成 PostgreSQL 68 次、MySQL 65 次和 DM8 55 次界面点击，覆盖打开表、复制 DDL、切换导出格式、查看索引和对象定义。DM8 在首次并行编译期间等待复制输出失败，空载复测通过。最终构建复测 DM8 设计器、整模式基础表回导和界面流程均通过，界面测试共记录 1531 帧。复制表结构优先借用匹配连接的空闲会话，完成后仅归还给原页面，达梦元数据操作使用适配器会话时限。
- 分别在隔离服务验证 MySQL、PostgreSQL、达梦、Redis、MQTT、Kafka、RocketMQ 和 RabbitMQ 的非 TLS 连接、允许与拒绝路径。PostgreSQL 省略目标时验证 postgres，达梦使用默认模式与账号名不同的会话，验证仅访问授权模式。Docker 本机命名管道只做路由和权限检查。
- first_frame_after_restore 在浅色和深色、材质开关两种状态下模拟焦点切回及最小化恢复。用实际后台编译路径完成离屏 GPU 提交，修复前玻璃开启时两项还原首帧丢失材质，修复后八组静态场景的首帧与基准文件相同。该用例不测系统合成器切换窗口的过渡帧。
- 在 Windows 安装包原位升级后核对全部 17 个文件。前台运行和最小化两种情况下再次启动，确认桌面进程 ID 和窗口句柄不变。先后用 `fdshell.exe --mcp` 和 `fdshell-mcp.exe --mcp` 各并发初始化 6 个客户端，每轮仅保留一个桌面窗口，关闭各自标准输入后 6 个桥接进程均以 0 退出。两轮桥接进程工作集的中位数分别为 17.23 和 4.74 MiB，关闭至退出最长耗时分别为 9.9 和 2.8 毫秒。工作集包含共享映射，这是单机初始化时的采样。
- 本机 MQTT、Kafka、RocketMQ 和 RabbitMQ 验证左键详情、右键复制和删除、缓存切换。RabbitMQ 使用独立临时队列，在本地删除后再次读取验证服务端消息保留。

## 0.1.72 监听与显示复测

- 默认工作区测试通过 648 项，另运行 5 项本机 MQTT 测试和 2 项消息队列测试。其余需独立环境的测试未在本轮执行。
- 用两条独立订阅和 120 行消息复现工具栏暂停后订阅仍在监听的问题。修复后验证服务端确认、侧栏与工具栏同步、清空当前筛选结果和恢复单条监听。
- 在 Windows 安装版上订阅本机测试主题，分别从顶部和侧栏暂停，再从顶部恢复。冻结显示期间列表保持 3 条，恢复显示后可见 6 条。清除其中一个子主题的 2 条消息后，其他两个子主题仍有 4 条消息。
- 在本机 Kafka、RocketMQ Remoting 和 RabbitMQ 上切换监听目标，分别用工具栏和监听菜单暂停。模拟刷新请求未完成的状态，验证暂停仍可用。RabbitMQ 只监控队列状态，未取出消息。未覆盖 RocketMQ gRPC Proxy。

## 0.1.71 订阅与消息交互复测

- 默认工作区测试通过 646 项。另在本机服务上执行 4 项 MQTT 测试和 2 项消息队列测试，均通过。其余需独立环境的测试未在本轮执行。
- 运行 scripts/test_mqtt.py，覆盖 MQTT 3.1.1 和 5.0、本地加密连接、WebSocket、MCP 和桌面订阅回执。让服务器拒绝发布，分别验证手动关闭和 8 秒自动收起，确认仍能收到允许订阅的消息。
- 在安装版双击本机 MQTT 连接，订阅演示主题，暂停后关闭标签。重开时验证已连接、订阅保留且收件为零。恢复后收到 3 条保留消息，点击气泡空白处打开对应详情，再移除演示订阅。
- 在隔离服务上运行 queue_lab_navigation 和 queue_lab_watches。验证 Kafka、RocketMQ 的消息详情和监听切换，以及 RabbitMQ 只刷新队列状态且不取消息。RocketMQ 实测使用 Remoting，未覆盖 gRPC Proxy。

## 0.1.70 数据库与 MCP 复测

- 使用临时 MySQL、PostgreSQL、DM8，运行 live_catalog_workflow。三种驱动分别完成 63、66、53 次指针操作。检查名称单击、箭头折叠、表、视图、过程、结构、迁移与导出入口。核对达梦表空间表单的三个输入框左边界，以及在线客户端在宽、窄窗口的排列。
- 在隔离库运行 tls_designer_ops、dm_designer_ops 与 sql_dm_tls_rpc。先预览再建表，验证错误目标和重复字段被拒绝，回读含单引号的注释，插入并查询一行，再改列名、复制结构、改表名、清空与删除。MySQL 和 PostgreSQL 预置 105 张表，验证后续页的准确定位。达梦使用双向 TLS。
- PostgreSQL、达梦通过服务端系统视图回查新模式、改名后的表空间。PostgreSQL 另验改模式名、库被占用时改名失败和释放后成功。验证新库可打开且旧名失效。
- 使用隔离环境验证 SSH 和 SFTP 文本读写、Redis TLS、MQTT TLS、Docker 双向 TLS 及三种消息队列的回环桥接。未在真实主机终止进程，未覆盖三种队列的完整 TLS 审批链路及 RocketMQ gRPC Proxy。
- 使用 scripts/test_mcp_stdio.py 验证不同协议版本发现工具、过期句柄、并发客户端和审计。单会话 64 帧限额另用本地管道验证，检查超限请求不执行，恢复后可继续调用。已有审计命令编号保持原序，新增 29 个编号接在末尾。

## 控件

1. 更新 [selector_cases.json](../scripts/selector_cases.json) 与实际入口，运行 `python scripts/check_controls.py`。清单检查只确认接线。
2. 在具备图形设备的测试机上，将 `FDSHELL_GLASS_PATH` 指向本次空目录，以单线程运行 fdshell-app 的忽略测试 `module_strips_capture`。使用 `python scripts/check_strips.py <图片目录> <输出.json>` 核查回落稳定性与笔画覆盖。检查器需要独立的 NumPy 和 FFmpeg。
3. 分别在新目录生成普通控件、连接表单和其他页面的原生图像。使用 `scripts/review_controls.py` 汇总。相同输入可以比较像素，跨尺寸或不同内容必须逐帧核对裁剪、轮廓、色散和字形。测试场景不代表真实业务服务。
4. 保持同一缩放与设备，先创建普通控件输出目录，并将 `FDSHELL_MQTT_PREVIEW` 和 `FDSHELL_GLASS_PATH` 指向它。生成 filewindow_capture、endcap_capture、document_list_capture、contact_capture、artwork_capture、reverse_lens_capture、navigation_lens_capture、transmission_capture、incident_colour_capture、audit_filter_capture 和 MQTT 预览帧。运行 `python scripts/check_lens.py <图片目录> <输出.json>` 验证首尾边距、四边接触、撤去细线后的残留、回程、文字锐度和邻项稳定性。
5. 在安装版操作设置、速查、审计、工作标签与二级菜单。检查无玻璃、开玻璃、减弱动态效果三类状态。分别测量首次启用、快速操作、连续运行和静置资源。记录总工作集、专用工作集、峰值与单核 CPU 时间，以及图形后端和驱动。禁止强制清空工作集以改善结果。

### 遮挡与输入对齐

指定独立目录给 `FDSHELL_PICKER_PREVIEW`。运行 `covered_glyph_frames` 比较下层控件出现、隐藏时的展开菜单，在两种外观和两种材质状态下检查重叠区域。运行 `replay_editor_frames` 核对宽、中、窄三种布局的键和正文首行，文字起点与标签中线偏差上限为 1 个逻辑点。勾选后单独点复制，检查剪贴板与勾选结果。使用隔离测试主题执行 `kafka_draft_roundtrip`，按消息头搜索后对比打开、取消和明确发布时的位点。

### 同名标签与键盘导航

使用 `cargo test --locked -p fdshell-app ui::tabs::` 验证两个连接的同名查询、隐藏模式的同名表、重新绑定的库名、无结果取消和 20 个标签的跨屏选择。多项匹配且未用方向键指定目标时，按 Enter 保持列表打开。复测点击关闭、拖经关闭区和输入法选词。

设置 `FDSHELL_PICKER_PREVIEW` 为本次图片目录后重跑，检查浅深主题、开关材质、窄窗、长连接名、100% 至 200% 缩放下的来源和关闭区。样例只用内存中的模拟连接与表，不能替代真实服务验证。

### 多标签切换、结果和内存

执行 `cargo test --locked --release -p fdshell-app --bin fdshell-app --no-run`，将输出的测试可执行文件绝对路径赋给 `$fixture`。在 PowerShell 运行 `./scripts/bench_tabs.ps1 -Fixture $fixture -Runs 3`，再加 `-Render` 单独跑一轮图形提交。前者测试 256 个百行、24 列的独立查询结果以及混合连接标签，记录顶栏重绘、跨页跳转、双页往返、筛选和反复关闭的开销。后者在查询、审计和含 500 条样例消息的 MQTT 页面间跳转，等待每次 GPU 提交完成。每种材质模式使用新进程。计时为微秒，工作集、进程峰值与私有提交量以字节记录。cpu_ms 是该进程从启动到采样点累计的用户态与内核态 CPU 毫秒，相邻点相减得到区间开销。对比时固定编译配置、显卡、分辨率和电源模式，勿与编译任务争抢资源。

检查后台返回结果、筛选、NULL、排序、非 ASCII 文本、确认关闭和断开清理。应只显示本次选中的目标，不能恢复已失效数据。连续开关后比较私有提交量与句柄是否持续攀升。取样不能用于推断任意并发连接数下的内存上限、实际网络延迟或长时间运行无泄漏。

补测 100 行、8 列的窄表以及 63、64 个单元格的边界。后台表格与查询结果共用内存快照。切页后核验 125、126、4,095、4,096 字节的文本、长值、中文、NULL 标记缺失或不规则的结果。按列排序前后切换标签，筛选应继续指向同一内容，取消排序后恢复初始行序。切换只临时移交网格缓冲区，不能持久化结果或丢弃草稿。

桌面基准用 `./scripts/bench_idle.ps1 -Exe $exe -Fixture $fixture -Runs 2`，以相同的临时配置交替测量开关材质。分别报告稳定工作集、私有工作集、私有提交量和从进程启动开始的峰值。再加 `-Maximized` 验证最大化时的窗口缓冲开销。使用 `-LaunchesPerProfile 2` 在同一临时配置下连续正常启动和退出两次，按 `launch` 分别统计首次运行与再次启动。保留每轮首个样本，不清理用户的显卡缓存。大图解码另用独立进程测量 RGB、RGBA 的峰值，核对预乘透明度和高位深转换。保留单边 4,096 像素、总计 4,194,304 像素和解码器内存限制，测试截断及超限输入。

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
- 回归「点击退出并安装后只退出」时，连续重绘不得清空安装意图。在更新助手就绪、普通重绘、原生窗口返回关闭事件三个阶段连续验证。已确认的同一组客户端只提示一次，中途新增客户端或出现未保存操作则取消安装。旧进程退出前，更新进程必须持有已复核的安装包。在线客户端或工作区会话需用户确认断开。取消、出现新的 MCP 会话、仍有未保存的修改或安装程序未就绪时，保留原窗口。更新工具仅允许固定缓存文件，不接受外部指定的程序或安装参数。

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

在隔离测试服务运行 `live_catalog_workflow`，用 MySQL、PostgreSQL、达梦分别核对首屏、主键连续翻页、排序、按需统计、越界和编辑保护。不得用现有业务库造数。使用同一套回环环境和独立截图目录，在测试库新增 `page_sample(id INT PRIMARY KEY, title VARCHAR(64))`，MySQL 与 PostgreSQL 分别插入从 1 开始的 9000 和 300000 行，标题使用 `value-` 加编号。更新表统计后运行 `live_seek`，核对每页 300 行、首行主键、末页和回首页。页码中的估算值不得当作上限。用 selects_current_page_inline_and_only_commits_on_enter 验证单击全选、回车与取消。用 inline_pager_capture 验证缩放、左右布局及玻璃主题。在相同隔离环境中创建 page_heavy，第一列为整数主键 id，第二列为从 1 开始的连续整数 label，令 id 等于 2 × label + 1。设置 LOOP_ROWS 为行数，运行 live_sparse_pages。确认首末页、深页、升降序、空洞、每一行的键与值和下一页标记，分别记录后台统计和跳页耗时。

在该测试库增加 `zseek001` 至 `zseek205` 共 205 张空表。MySQL 另为隔离账号提供同名的 205 个可见测试库。运行 `live_list_seek`，检查第 1 页到第 3 页的表清单往返、库清单前后游标和空页保护。SSH 文件列表越过缓存边界不得发起连续读取，Redis 扫描的返回数不可用来推算总页数。

审计列表使用同一页码控件。用 `persistent_cursor_delete_and_clear` 检查过滤结果总数、非连续页的第一条事件和新事件插入后的页边界。界面复测需在筛选、直接跳末页、返回首页和切换在线客户端后检查记录区间。仅查询当前页的记录，详情按需读取。
