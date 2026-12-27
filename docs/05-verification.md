# 验证范围和复测

`scripts/check.ps1` 检查依赖边界，执行 Go 校验与测试、资源一致性检查、控件清单、命令与语言校验、Rust 格式化、静态检查、工作区测试和发布构建。默认测试不自动访问外部业务服务。

## 控件

1. 更新 [selector_cases.json](../scripts/selector_cases.json) 与实际入口，运行 `python scripts/check_controls.py`。清单检查只确认接线。
2. 在具备图形设备的测试机上，将 `FDSHELL_GLASS_PATH` 指向本次空目录，以单线程运行 fdshell-app 的忽略测试 `module_strips_capture`。使用 `python scripts/check_strips.py <图片目录> <输出.json>` 核查回落稳定性与笔画覆盖。检查器需要独立的 NumPy 和 FFmpeg。
3. 分别在新目录生成普通控件、连接表单和其他页面的原生图像。使用 `scripts/review_controls.py` 汇总。相同输入可以比较像素，跨尺寸或不同内容必须逐帧核对裁剪、轮廓、色散和字形。测试场景不代表真实业务服务。
4. 保持同一缩放与设备，先创建普通控件输出目录，并将 `FDSHELL_MQTT_PREVIEW` 和 `FDSHELL_GLASS_PATH` 指向它。生成 filewindow_capture、endcap_capture、document_list_capture、contact_capture、artwork_capture、reverse_lens_capture、navigation_lens_capture、transmission_capture、incident_colour_capture、audit_filter_capture 和 MQTT 预览帧。运行 `python scripts/check_lens.py <图片目录> <输出.json>` 验证首尾边距、四边接触、撤去细线后的残留、回程、文字锐度和邻项稳定性。
5. 在安装版操作设置、速查、审计、工作标签与二级菜单。检查无玻璃、开玻璃、减弱动态效果三类状态。分别测量首次启用、快速操作、连续运行和静置资源。记录总工作集、专用工作集、峰值与单核 CPU 时间，以及图形后端和驱动。禁止强制清空工作集以改善结果。

## 数据、连接与权限

只可在隔离环境创建测试对象。对三种数据库逐一覆盖日期时间、时区、整数上下界、小数精度、NULL、空字符串、引号和二进制。保存后重新读取，按目标方言验证复制、导入导出和六个跨库方向。记录不可逆映射及驱动依赖。不要让时间选择器自动替换未修改的有效值。

分别验证终端重连与文件传输、缓存过期与并发写入、消息订阅和收发、消费位点、容器状态和终端退出。MCP 独立验证工具发现、只读、允许和拒绝、撤销、过期、审计脱敏、跨作用域拒绝。外部客户端、协议层、离屏图像和桌面操作的覆盖分开报告。

## 更新检测

- 用当前版本和较早版本分别检查。常规请求只读取固定仓库正式发布页的重定向。相同版本不请求附件，新版本可读取校验清单与安装包大小，用户点击下载前不获取安装包正文。
- 运行 `go test -run Release ./...`（在 queuebridge 目录）。覆盖匿名限流、错误仓库、预览标签、重复摘要、修改内容和超出大小限制。缺少可靠摘要时只显示版本和发布页。
- 在线执行 `cargo test --bin fdshell-app anonymous_release_check -- --ignored --nocapture`，另核实设置页和实际下载内容。仅公开网页可用不能证明更新检查成功。

## 达梦运行时

1. 先生成锁定的运行时镜像。在 queuebridge 运行 `go test -count=1 -run DMRuntime ./...`。检查实际归档、模拟下载、缓存复用、损坏修复、路径越界及超限截断。镜像用例跳过时不能视为离线包验收通过。
2. 用系统 Java 和无 Java 的独立用户目录分别连接隔离 DM8。离线场景把运行时 ZIP 放在可执行文件旁。验证普通连接、双向 TLS、错误证书、读写冲突、迁移、导入导出、元数据、MCP 授权边界和会话退出。用 `scripts/TestDmTransport.java` 核对预登录协议。用 `dm_loopback_session_only` 验证仅授予 CREATE SESSION 的隔离账号能列出自己的空模式，读取自增字段和混合大小写列名。另在桌面从“创建并打开”进入普通账号的模式，查看表数据、主键和原生 DDL。
3. 运行 `python scripts/test_installer.py`。核对两种 MSI 及便携包中的程序、许可和可选运行时。公开后复验匿名获取运行时、重新打开及更新检查。

## 发布检查

核对源代码、变更记录、构建产物、版本号、第三方许可和 SHA-256。确认发布树和历史没有个人路径、真实连接、凭据、测试截图与内部报告。公开后通过未登录请求验证正式版本、安装包摘要和应用内更新提示。
