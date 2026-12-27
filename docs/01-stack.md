# 从源码构建

目标平台为 Windows x64。按仓库根目录的 rust-toolchain.toml 安装 Rust 及链接器。另需 PowerShell 7.3+、Python 3.11+、Go 1.25.5 或兼容版本、JDK 17+ 和 Windows 资源编译器。使用 GNU 工具链时准备 windres。安装包使用 WiX 5.0.2。

```powershell
python scripts/docker_tools.py
cargo run --locked -p fdshell-app
pwsh -NoProfile -File scripts/check.ps1
pwsh -NoProfile -File scripts/check.ps1 -Installer
```

容器工具下载脚本校验固定版本的摘要。构建脚本在本地编译嵌入式消息协议组件和 JDBC 适配器。应用启动不需要 Go。达梦驱动单独安装，见[达梦连接](14-review.md)。开发实例和正式版可能同时访问当前账户连接库。集成测试应使用单独的数据目录、隔离服务和合成数据。

## 交付

从已通过检查的同一份可执行文件生成安装包、完整便携包、核心包和容器工具包。使用 `python scripts/build_portable.py --exe <发布程序路径>` 生成便携文件。生成前在发布构建中使用编译器路径映射移除本机目录。确认版本、许可、包内文件、可执行文件摘要和更新接口对应。发布前重走安装、原位升级、启动及检查更新。

完整验证步骤见[验收清单](05-verification.md)。更改主题、指令或资源后分别运行 `sync_design.py`、`sync_commands.py` 或 `sync_brand.py` 并核对生成差异。
