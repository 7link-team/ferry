# 安装 Ferry 集群节点

每台节点主机运行一个节点程序。节点程序通过本机 Docker 创建和管理 Ferry 服务端、PostgreSQL 和持久卷。Docker 套接字等同主机 root 权限。

## 准备

- 使用 Linux 主机和系统级 Docker Engine。系统服务方式还需要 systemd。`scripts/cluster-install.sh` 使用 curl、Node.js 和当前检出目录中的发行版公钥验证下载。
- 为每台主机开放 HTTP 端口 TCP 80、HTTPS 网页端口（默认 TCP 443）和集群端口（默认 TCP 7443）。若需手工指定地址，使用 `--private-ip` 或 `--public-ip`。`--port` 和 `--cluster-port` 可修改后两个端口。
- 使用容器时，将 `FERRY_NODE_IMAGE` 指向发行版公布的节点镜像标签。下文的 `10.0.0.11` 和 `10.0.0.12` 分别代表第一台和第二台的集群地址。

## 安装第一台

### Linux 系统服务

在对应发行版的源码根目录中，将 `FERRY_REPOSITORY` 设为 GitHub 的 `OWNER/REPOSITORY`，将 `FERRY_RELEASE_TAG` 设为带 `v` 前缀的发行版标签。安装脚本核验签名和程序摘要后注册 systemd 服务。

```sh
sudo sh scripts/cluster-install.sh "$FERRY_REPOSITORY" "$FERRY_RELEASE_TAG" --private-ip 10.0.0.11
sudo /var/lib/ferry-cluster/ferry-runner-service cluster status
```

命令输出访问地址、证书指纹和一次性初始化链接。打开链接创建平台管理员。

### Docker

```sh
sudo install -d -m 0700 /var/lib/ferry-cluster
sudo docker run -d --name ferry-node --network host --restart unless-stopped \
  --stop-timeout 120 --log-driver json-file --log-opt max-size=10m --log-opt max-file=3 \
  -v /var/run/docker.sock:/var/run/docker.sock \
  -v /var/lib/ferry-cluster:/var/lib/ferry-cluster \
  "$FERRY_NODE_IMAGE" cluster start --private-ip 10.0.0.11
sudo docker exec ferry-node ferry cluster status
sudo cat /var/lib/ferry-cluster/setup-link
```

容器把初始化链接写入状态目录。用 root 读取链接，并在首次登录前核对 HTTPS 证书指纹。容器节点运行的本机终端属于节点容器。

### Docker Compose

在第一台主机执行，每台主机使用独立的状态目录和本机 Docker。示例只声明 `node` 服务。

```sh
# 地址会自动识别；有多个时按文件中的说明写明
sudo install -d -m 0700 /var/lib/ferry-cluster
sudo --preserve-env=FERRY_NODE_IMAGE docker compose -f deploy/compose.node.yaml up -d
sudo --preserve-env=FERRY_NODE_IMAGE docker compose -f deploy/compose.node.yaml exec node ferry cluster status
sudo cat /var/lib/ferry-cluster/setup-link
```

`FERRY_NODE_STATE_DIR` 可改为另一个绝对路径，Compose 会将它挂载到容器内的相同路径。使用自定义目录时，在后续 `cluster` 管理命令中也传入 `--state-dir`。Compose 使用 `FERRY_NODE_PORT` 和 `FERRY_NODE_CLUSTER_PORT` 选择其他端口。`docker compose down` 停止和移除 Compose 的节点程序容器。要让本机停止参与集群，使用下文的 `cluster leave`。

## 域名证书

首次启动时传入 `--domain` 可启用 ACME 自动签发与续期。让该域名的 DNS 指向入口，并保持每台入口的 TCP 80 可访问。验证路径返回 HTTP-01 验证内容，其他请求跳转到 HTTPS。

默认使用 Let's Encrypt 生产目录。需要指定其他目录时，在每台节点的启动环境设置 `FERRY_ACME_DIRECTORY`。systemd 使用服务的 `Environment` 配置，Docker 使用 `--env FERRY_ACME_DIRECTORY`，通过 sudo 启动 Compose 时使用 `--preserve-env=FERRY_NODE_IMAGE,FERRY_ACME_DIRECTORY`。

可从初始节点上传证书及其私钥。证书文件包含叶证书与中间证书，私钥文件使用 PEM 格式。

```sh
sudo /var/lib/ferry-cluster/ferry-runner-service cluster set-certificate \
  --domain example.com --certificate /path/to/fullchain.pem --private-key /path/to/privkey.pem
```

平台管理员可通过 `GET /api/platform/domain-certificate` 查看分发进度、当前证书的到期时间和最近的错误。

## 加入其他主机

在第一台生成一份新令牌：

```sh
sudo /var/lib/ferry-cluster/ferry-runner-service cluster token
# 第一台使用 Docker 时
sudo docker exec ferry-node ferry cluster token
```

在目标主机的 root Bash 终端中，将令牌保存为仅 root 可读的文件。令牌通过无回显的输入读取。

```bash
umask 077
install -d -m 0700 /var/lib/ferry-cluster
read -rs -p '加入令牌: ' credential
printf '\n'
printf '%s\n' "$credential" > /var/lib/ferry-cluster/join.token
unset credential
```

系统服务方式在目标主机准备并验证对应平台的发行版节点程序后，从该程序所在目录运行：

```sh
./ferry-runner cluster start --private-ip 10.0.0.12 --join 10.0.0.11:7443 \
  --token /var/lib/ferry-cluster/join.token
```

Docker 方式沿用第一台的命令和挂载，把地址改为本机的，然后在 `cluster start` 参数中追加 `--join 10.0.0.11:7443 --token /var/lib/ferry-cluster/join.token`。如果本机用 Compose，在 `command` 列表末尾追加这四个参数。确认入群后可移除令牌文件。系统服务的首次启动也可通过 `--token -` 从标准输入接收令牌。

### Docker Swarm 或 Stack

先用前面的任一种方式安装第一台，再在 Swarm manager 生成并部署仅负责加入其他主机的 Stack。准备一个 Docker secret，每行填写目标 Swarm 节点的主机名、一个空格和为该主机单独生成的加入令牌。将此文件设为 `0600`，用 `docker secret create` 将它导入 Swarm。将 `SWARM_FIRST_HOST` 设为第一台的 Swarm 主机名，`SWARM_JOIN_SECRET` 设为已导入的 secret 名。

```sh
sudo docker run --rm "$FERRY_NODE_IMAGE" cluster swarm-installer \
  --image "$FERRY_NODE_IMAGE" --join 10.0.0.11:7443 \
  --first "$SWARM_FIRST_HOST" --secret "$SWARM_JOIN_SECRET" > compose.swarm.yaml
sudo docker stack deploy -c compose.swarm.yaml ferry-install
```

Swarm 的全局服务负责在目标主机上创建普通节点容器。每台主机的节点程序、服务端和数据库由本机 Docker 承载。确认目标节点已加入后，可运行 `sudo docker stack rm ferry-install` 移除安装器。该操作仅停止安装任务。

## 生命周期

以下命令在本机执行。系统服务使用 `sudo /var/lib/ferry-cluster/ferry-runner-service cluster <命令>`。查看状态、暂停和恢复时，Docker 用户可调用 `sudo docker exec ferry-node ferry cluster <命令>`，Compose 用户可调用 `docker compose -f deploy/compose.node.yaml exec node ferry cluster <命令>`。

| 操作 | 命令与结果 |
| --- | --- |
| 查看节点 | `cluster status` 查看本机状态和下一步，`cluster status --json` 输出机器可读状态，`cluster version` 查看本机选中的程序版本。 |
| 查看日志或诊断 | `cluster logs --lines 100` 查看本机节点和集群容器日志。`cluster diagnose --output cluster.tar` 保存不含密钥的状态摘要。 |
| 释放应急空间 | `cluster free-space` 删除本机 1 GiB 预留文件。 |
| 更换副本机器 | 在主库机器运行 `cluster token --replace <旧成员编号>`，在新机器用此令牌运行 `cluster replace <旧成员编号> --join <地址> --token <文件>`，并加上常用的本机 IP 参数。新副本补齐后再移除旧机器。 |
| 暂停或恢复 | `cluster pause` 保存暂停状态，Docker 重启后仍保持。运行 `cluster continue` 恢复。 |
| 更换安装方式 | 停止旧安装者，再使用新的安装方式，以同一状态目录运行 `cluster start --takeover`。 |
| 离开本机 | 多节点部署先在健康成员执行 `cluster remove <成员编号>`，再在本机运行 `cluster leave` 写入离开标记。重新运行旧容器和 Compose 配置时，离开标记仍生效。显式重新加入时使用新的加入令牌。 |
| 卸载本机 | `cluster uninstall` 停止并卸载本机安装。默认保留数据卷。显式添加 `--delete-data` 会删除该节点受管数据卷。 |

Docker 或 Compose 节点先停止原容器，再从主机启动一个临时容器执行 `leave` 或 `uninstall`：

```sh
sudo docker run --rm --network host \
  -v /var/run/docker.sock:/var/run/docker.sock \
  -v /var/lib/ferry-cluster:/var/lib/ferry-cluster \
  "$FERRY_NODE_IMAGE" cluster leave
```

更换镜像标签只更新启动载体。已安装节点继续使用状态目录中选中的程序版本。维护升级命令 `cluster upgrade` 由后续版本提供。
