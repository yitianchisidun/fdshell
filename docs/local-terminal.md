# Windows 本地终端

在左上角的「＋」选择「本地 PowerShell」或「本地 CMD」。在「全部连接」首页也可从新建菜单打开。每次选择启动独立进程，标签序号区分同一 Shell 的多次打开。列表支持按 Shell 名称查找。退出后可按 Enter 或点「重新打开」，仅重启当前标签，不重放命令。

将指针悬停在新建菜单中的本地终端项，可查看当前权限。以管理员身份运行时，标签会显示「管理员」。启动本地终端不会主动提权。应用根据 Windows [进程令牌](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-token_elevation)判断当前状态，无法读取时会明确提示。

## 运行边界

- 以当前桌面进程的权限在用户主目录启动。使用 [GetSystemDirectoryW](https://learn.microsoft.com/en-us/windows/win32/api/sysinfoapi/nf-sysinfoapi-getsystemdirectoryw) 定位系统目录，固定启动 Windows [PowerShell](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_powershell_exe?view=powershell-5.1) 的 `-NoLogo -NoProfile` 或 [CMD](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/cmd) 的 `/d`，避免自动运行用户配置脚本和 AutoRun 命令。查找失败时显示错误，不改用 PATH 搜索。
- 子进程继承一般桌面环境，移除应用的 `FDSHELL_*` 变量和 SSH askpass 设置。命令可操作本机文件和进程。Shell 和运行的程序仍可按各自配置记录历史。
- 本地终端没有连接档案、网络登录、凭据、SFTP、远程目录跟随、远程命令补全或 MCP 授权。连接簿、最近连接、审计和 SSH 空闲时限均不接收本地会话。关闭活动标签或窗口需确认，运行中的程序可能终止。
- 与 SSH 标签合计最多 8 个。复用 [ConPTY](https://learn.microsoft.com/en-us/windows/console/creating-a-pseudoconsole-session)、processkit、VT 屏幕、500 行滚回、受限输入队列及共享字体与主题。隐藏时继续读取，停止由输出触发的重绘。粘贴沿用终端确认面板，多行、含 Tab 或超过 4096 字节的内容需要接收端支持括号粘贴。

## 验证与恢复

在临时 Windows 测试账户下验证，避免污染真实 Shell 的命令历史。用 `cargo test --locked --bin fdshell-app local_terminal` 覆盖入口、系统路径、标签归属、关闭确认和重开。另行运行 `cargo test --locked --bin fdshell-app local_terminal_live_conpty -- --ignored`，验证真实 CMD 的跨命令状态、后台输出、正常退出，以及 PowerShell 的窗口宽度、Ctrl+C 中断和关闭后进程终止。

在真实窗口手动复核不同宽度和缩放下的菜单、深浅色、中文输入法、选区复制、查找和滚动，同时打开 SSH 档案并切换标签确认输入目标。在没有可用 Shell 的测试环境验证错误和重开。功能回退只需移除本地入口与会话代码，无连接库迁移。
