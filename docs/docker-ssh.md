# 通过已保存的 SSH 连接访问 Docker

## 目标与验收方法

在 Windows 上通过已有 SSH 配置测试、保存并重新打开远端 Docker 引擎。检查新建、编辑、复制、连接测试、授权、文件操作和部署生成连接的入口。优先避免更换目标后仍沿用密码、证书或 MCP 授权，也要防止把远端部署服务的密码交给本机监听进程。

通过合成连接验证序列化、重绑、切换和权限，通过原生离屏点选验证表单，真实远端验证需使用隔离引擎。取消草稿应保留原配置。回退旧版前保留加密连接库备份，旧版无法识别新增字段。

参考 [Docker SSH 访问说明](https://docs.docker.com/engine/security/protect-access/)、[Docker 连接端点](https://docs.docker.com/reference/cli/docker/#using-ssh-sockets) 和 [Docker CLI 的 SSH 连接实现](https://github.com/docker/cli/blob/master/cli/connhelper/connhelper.go)。远端账号需有 Docker 套接字访问权。按 [Windows 下拉选择规范](https://learn.microsoft.com/windows/apps/develop/ui/controls/combo-box)，连接方式使用共享分段控件，已保存的 SSH 连接使用单选下拉菜单。

## 新建和排错

1. 先在 SSH 分类中保存连接。核对主机指纹，测试登录。可以使用保存的密码、指定的本机私钥或 SSH Agent。临时输入但没有保存的密码不会被复制。
2. 在「全部」或「Docker」下新建 Docker 连接，选择「SSH」，从下拉菜单选取已有连接。核对账号、主机、端口、认证方式和已绑定的主机指纹。如果没有可选项，先保存一个有效的 SSH 连接。
3. 点击「测试连接」。远端需要能在非交互登录时直接调用 Docker CLI，账号需要访问 `/var/run/docker.sock` 的权限。这里使用固定命令 `docker --host=unix:///var/run/docker.sock system dial-stdio`，不支持自定义套接字路径、交互式 sudo 提权或切换远端 Docker 上下文。测试通过后点击「创建并打开」。
4. SSH 连接快照和密码独立保存在 Docker 配置中。修改或删除原 SSH 连接不会更新已有 Docker 配置。登录方式、指纹或密码变化时，先在原 SSH 连接核对并保存，再编辑 Docker 连接，重新选择来源、测试和保存。私钥仍引用本机路径，文件内容不会复制。Agent 仍需可用。

## 传输与权限

普通 Linux 引擎的 [docker 组可获得主机 root 级权限](https://docs.docker.com/engine/install/linux-postinstall/#manage-docker-as-a-non-root-user)。请使用受信任的专用账号。桌面只读保护限制应用操作，不能收回账号在远端已有的权限。

本机命名管道、TCP 双向 TLS 和 SSH 三种方式分别校验。SSH 失败不会自动转到本机管道或明文 TCP。切换方式或重新选取 SSH 来源将清除旧凭据和 MCP 许可，并重新开启只读保护。只有本机管道可把部署的服务端口和密码直接带入本机连接。两种远端方式均需用户先转发端口并明确填写本机端口，应用不预填服务密码。

保存 SSH 密码时，用 Docker 连接 ID、传输方式、主机、端口、账号和已绑定的指纹重新密封。选择来源、分配新 ID 和复制连接时均重新绑定。SSH 密码不会作为 Docker 客户端证书交给协议桥。旧版已有本机管道和双向 TLS 的保存格式及凭据绑定不变。

MCP 默认关闭，启用后需单独批准 Docker 操作。发现清单使用 `driver=docker` 和 `transport=ssh`，授权窗口列出 SSH 账号和目标。Docker 授权仅提供现有 Docker 工具，不提供 SSH Shell、主机监控或 SFTP。原 SSH 配置的独立授权仍需在该配置上管理。变更 Docker 目标后原连接句柄失效。

## 验证范围

运行 `cargo test --locked -p fdshell-app docker_ssh` 检查密码重绑、复制和旧格式读取、Agent 与私钥、目标切换、部署后的端口与服务密码、MCP 句柄及菜单。原生表单测试使用浅色宽窗和深色窄窗的模拟指针。真实回环测试用 `scripts/test_ssh_vm.py` 对应的 `ssh_engine_roundtrip` 隔离用例。离屏交互不能证明真实登录、远端 CLI 或服务端账号权限。恢复旧版时使用升级前备份，保留当前库副本，避免丢失升级后另存的配置。

首轮验证通过了凭据重绑与复制、私钥和 Agent 配置校验、授权失效、部署连接保护和两种宽度的表单点选。另用 scripts/test_ssh_vm.py --docker 在隔离虚拟机中启动 Docker Engine 29.10.2，核对 Ed25519 主机密钥，使用配置指定的临时私钥验证列出容器以及只读时拒绝删除。该用例没有执行远端写操作，不能替代真实网络下密码登录、密钥轮换、外部 MCP 客户端和交互式终端的专项验证。
