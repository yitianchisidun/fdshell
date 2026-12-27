# 从源码构建

目标平台为 Windows x64。按仓库根目录的 rust-toolchain.toml 安装 Rust 及链接器。另需 PowerShell 7.3+、Python 3.11+、Go 1.25.5 或兼容版本、JDK 17+ 和 Windows 资源编译器。使用 GNU 工具链时准备 windres，并确保工具链提供 dwmapi 和 uxtheme 导入库。独立文件窗口通过系统桌面合成器请求投影。安装包使用 WiX 5.0.2。

```powershell
python scripts/docker_tools.py
cargo run --locked -p fdshell-app
pwsh -NoProfile -File scripts/check.ps1
pwsh -NoProfile -File scripts/check.ps1 -Installer
```

容器工具下载脚本校验固定版本的摘要。构建脚本在本地编译嵌入式消息协议组件和 JDBC 适配器。应用启动不需要 Go。首次构建从 Maven Central 获取达梦 JDBC 8.1.5.45，校验固定 SHA-256 及分发条款后嵌入程序。构建用 JDK 与终端用户运行时独立，见[达梦连接](14-review.md)。开发实例和正式版可能同时访问当前账户连接库。集成测试应使用单独的数据目录、隔离服务和合成数据。

## 正式版本检查

桌面端仅发送已安装版本号和操作类型，下载时还发送用户已确认的目标版本及预期摘要。协议组件通过匿名 HTTPS 读取固定仓库的公开最新版本链接，检查重定向的完整前缀和稳定标签，不解析页面内容。网页连接失败时可读 REST 元数据，接口限流时可以使用公开发布附件。仅允许从固定发布路径跳转一次到 GitHub 的发布附件主机。校验清单最多 32 KiB，安装包最多 512 MiB。下载前重新核对版本和摘要，写入临时文件时检查字节数和 SHA-256，桌面端再次检查文件并持有只读句柄。版本页和摘要来自同一发布渠道，摘要校验不能替代代码签名。

## 交付

从已通过检查的同一份可执行文件生成安装包、完整便携包、核心包和容器工具包。使用 `python scripts/build_portable.py --exe <发布程序路径>` 生成便携文件。生成前在发布构建中使用编译器路径映射移除本机目录。确认版本、许可、包内文件、可执行文件摘要和更新接口对应。发布前重走安装、原位升级、启动及检查更新。

完整验证步骤见[验收清单](05-verification.md)。更改主题、指令或资源后分别运行 `sync_design.py`、`sync_commands.py` 或 `sync_brand.py` 并核对生成差异。

### 达梦离线发布

使用 `python scripts/dm_bundle.py --runtime` 在 Windows x64 校验固定版本的 Temurin JDK 和对应源代码，通过 jlink 生成专用镜像，复核 `queuebridge/dm_runtime.json` 中的压缩包、大小和文件树摘要。运行 `python scripts/build_installer.py --offline` 生成离线安装包。将运行时 ZIP、对应源码归档和校验清单一起放在清单指定的发布标签下。升级运行时时审核依赖、许可和模块，使用新的附件名与标签，再显式更新清单、重编主程序。保留旧版依赖的公开附件。
