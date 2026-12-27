---
documentation_revision: "1.0"
organized_on: "2026-11-22"
source_updated_on: "2026-11-19"
---

# Docker Compose 快速部署

需要 Docker Engine/Desktop 与 Compose v2.20+，以及 `curl`（或 `wget`）。无需克隆仓库，一条命令完成：

```sh
curl -fsSL https://raw.githubusercontent.com/7link-team/ferry/main/scripts/quickstart.sh | sh
```

也可以写成 `bash <(curl -fsSL https://raw.githubusercontent.com/7link-team/ferry/main/scripts/quickstart.sh)`。脚本在当前目录创建部署目录 `ferry/`，下载最新已发布版本的 Compose 文件，镜像固定为同一版本，生成随机密钥，启动 Ferry、PostgreSQL、带认证及磁盘持久化的 NATS JetStream、Redis，等待服务健康后输出首次初始化令牌。打开 http://localhost:4290 完成平台初始化。Windows 请在 WSL 或 Git Bash 中执行。

传参使用 `sh -s --`。改用 MySQL，在**首次启动时**执行：

```sh
curl -fsSL https://raw.githubusercontent.com/7link-team/ferry/main/scripts/quickstart.sh | sh -s -- --database mysql
```

数据库二选一，不会同时启动两套业务数据库。已生成配置后，在同一位置重复执行会复用原密钥和版本，不再联网；重新传入的访问参数（`--domain`、`--allow-host`、`--bind`、`--port`）会替换原有设置，密钥不变。切换数据库会拒绝执行，需要独立部署目录及显式数据迁移。所有部署共用 Compose 项目名 `ferry`：如果本机已有其他目录的 Ferry 部署（容器或数据卷），脚本会拒绝新建第二套部署，并提示原部署所在的目录。请回到那里执行，否则新密钥会接管原有容器而无法连接原有数据库。`--version v0.1.0-alpha.29` 可指定版本，`--dir 路径` 可指定部署目录。版本固定为一个已发布版本，不会隐式跟随 `latest`。

## 域名与 HTTPS（自动证书）

为一个或多个域名开启 HTTPS：

```sh
curl -fsSL https://raw.githubusercontent.com/7link-team/ferry/main/scripts/quickstart.sh | sh -s -- --domain ops.example.com
# 多个域名，重复 --domain
curl -fsSL https://raw.githubusercontent.com/7link-team/ferry/main/scripts/quickstart.sh | sh -s -- --domain ops.example.com --domain ops.example.org
```

- **证书**：脚本在部署目录生成 `compose.https.yaml` 和 `caddy/Caddyfile`，启动 Caddy 作为 HTTPS 入口。Caddy 为每个域名自动申请 Let's Encrypt 证书，到期前自动续期，并把 HTTP 自动跳转到 HTTPS。新安装的证书保存在 `data/caddy-data/` 中，重启不会重新申请。
- **前提**：
  - 每个域名都已解析（A/AAAA 记录）到这台服务器；
  - 云安全组或防火墙放行 80 和 443 端口；
  - 本机没有其他程序占用 80 和 443 端口。

  证书验证不需要手动配置 DNS。
- **访问**：登录 Cookie 只通过 HTTPS 发送。新安装默认发布在 `0.0.0.0:4290`；如仅使用本机反向代理，可显式添加 `--bind 127.0.0.1`。已有部署保留原监听地址。
- **按访问域名生成命令**：从哪个域名打开 Ferry，Runner 安装命令和节点连接命令就显示哪个域名。
- **不在列表内的域名**：Ferry 拒绝访问。
- **已有部署加域名、换域名**：直接用新的完整域名列表重新执行上述命令。不需要先升级，也适用于更早版本的部署。
- **还没有域名时**：可以用 [sslip.io](https://sslip.io) 测试。它把 IP 写进域名即可解析，例如服务器 IP 为 `203.0.113.10` 时，使用 `--domain 203-0-113-10.sslip.io`。sslip.io 是第三方公共服务，正式使用请换成自己的域名。
- **排查证书问题**：查看 Caddy 日志，`docker compose ... -f compose.https.yaml logs caddy`。

## 局域网 HTTP

新安装默认发布在 `0.0.0.0:4290`，访问白名单初始只包含本机名称。允许局域网通过 IP 访问（换成服务器实际 IP）：

```sh
curl -fsSL https://raw.githubusercontent.com/7link-team/ferry/main/scripts/quickstart.sh | sh -s -- --allow-host 192.168.0.10 --bind 0.0.0.0
```

`--allow-host` 可重复使用，但不能与 `--domain` 同时使用：开启 HTTPS 后登录 Cookie 只通过 HTTPS 发送。从 HTTPS 切换到 `--allow-host` 时，脚本会停止并移除 Caddy。

如果改用自己的反向代理，代理需要满足：
- 保留 Host 头；
- 支持 WebSocket Upgrade；
- 设置足够长的终端会话空闲超时。

## Cloudflare Tunnel / 外部 HTTPS

HTTPS 由 cloudflared、Nginx 等外部代理提供时，用 `--proxy-domain`，不使用 `--domain`：

```sh
curl -fsSL https://raw.githubusercontent.com/7link-team/ferry/main/scripts/quickstart.sh | sh -s -- --proxy-domain ops.example.com
```

在原来执行安装命令的目录中，同一命令适用于已安装的部署：保留当前版本、数据库和密钥，更新访问白名单、监听地址与 HTTPS Cookie 设置，不启动 Caddy；原来配置了 Caddy 时会移除其入口。`--dir` 必须指向原部署目录。多个访问域名可重复传入 `--proxy-domain`，不能与 `--domain` 或 `--allow-host` 混用。

cloudflared 运行在宿主机时，源站填 `http://127.0.0.1:4290`；运行在独立容器时，填该容器能访问的宿主机地址。容器里的 `127.0.0.1` 指向容器自身。外部 HTTPS 在代理终止，代理到 Ferry 的连接使用 HTTP，并保留原始 Host 和 WebSocket Upgrade。

## 配置与维护

`--init-only` 只生成配置；`--without-redis` 不启动 Redis。随机生成的数据库密码、NATS/Redis 密码及主密钥保存在部署目录的 `.env.production`，重复运行不会重置。新建文件权限为 0600。

PostgreSQL 与 MySQL 的应用账号均不使用数据库管理员身份。数据库、Redis、NATS 客户端端口及管理端口不发布到宿主机；仅应用入口发布。日志滚动限制大小，新安装的数据挂载在部署目录的 `data/` 下，应用有健康检查、依赖就绪等待、优雅退出时间及重启策略。

Redis **当前未被 Ferry 使用**，是随全套方案提供的可选基础服务。现有连接、终端和文件跨实例路由实际使用 SQL + NATS。没有设置虚假的 Redis 应用配置。

以下维护命令在部署目录中执行，以 PostgreSQL 为例，MySQL 替换第二个文件名：

```sh
docker compose --env-file .env.production -f compose.production.yaml -f compose.postgres.yaml --profile redis -f compose.storage.yaml ps
docker compose --env-file .env.production -f compose.production.yaml -f compose.postgres.yaml --profile redis -f compose.storage.yaml logs -f --tail 100 ferry
docker compose --env-file .env.production -f compose.production.yaml -f compose.postgres.yaml --profile redis -f compose.storage.yaml down
```

`compose.storage.yaml` 由当前 quickstart 生成，必须放在最后；旧部署先重新运行 quickstart 生成此文件。启用了 Caddy 时，在它之前加 `-f compose.https.yaml`。`down` 保留持久数据；**不要给已有部署随意加 `-v`**。不要直接替换已有 `FERRY_MASTER_KEY`，否则已有凭证无法解密；需要轮换时按下文“主密钥轮换”操作。

### 主密钥轮换

1. 用 `openssl rand -hex 32` 生成新密钥。
2. 在 `.env.production` 中把原 `FERRY_MASTER_KEY` 的值移到 `FERRY_MASTER_KEY_PREVIOUS`（已有旧密钥时用英文逗号追加），再把新密钥写入 `FERRY_MASTER_KEY`，然后重启服务。
3. 新写入的密文只用新密钥；旧密文用 `FERRY_MASTER_KEY_PREVIOUS` 中的密钥解密，并在下次被保存时换成新密钥。不做全量重加密，因此在确认所有旧密文都已重新保存前，不要从 `FERRY_MASTER_KEY_PREVIOUS` 删除旧密钥。任一旧密钥格式错误时服务拒绝启动，错误信息会指出第几个。

### 重置账号密码（服务器本机）

无法通过邮件找回密码时，在服务器上执行（新密码从标准输入读取一行，至少 8 个字符，不能与最近 5 次密码相同）：

```sh
printf '%s
' '新密码' | docker compose --env-file .env.production -f compose.production.yaml -f compose.postgres.yaml --profile redis -f compose.storage.yaml exec -T ferry ferry-server admin reset-password user@example.com
```

成功后该账号所有登录会话失效，并在平台活动记录中以系统身份写入 `admin.reset_password`。邮箱不存在时退出码为 2。该命令不提供 HTTP 接口。

### 数据库升级中断（MySQL）

多个 Ferry 进程同时启动时，只有一个会升级数据库，其他的等待。PostgreSQL 和 SQLite 上，升级进程中途停止后，其他进程会自动接手。MySQL 的表结构改动不能回滚，数据库可能仍在执行已停止进程留下的语句，因此不会自动接手，日志会给出持有者编号：

1. 确认日志中的升级进程已经停止。
2. 用与启动服务相同的 `-f` 参数运行 `docker compose … run --rm ferry admin migrate --take-over 持有者编号`。命令列出数据库中正在运行的语句，不做改动。
3. 确认其中没有该进程留下的语句后，加上 `--confirm-stopped` 再运行一次。

命令提示某一步“不能续跑”时：新安装请重建空数据库，旧版本升级请恢复升级前的备份。

升级失败后，即使数据库结构没有变化，不兼容的旧版本也会拒绝启动；修复问题后重新运行新版本即可。**v0.20.0-alpha 及更早版本不会做这项检查**：只要尝试过升级到更新的版本，退回它们之前必须先恢复备份。

## 一键升级

在部署目录的**上一级目录**执行（与安装时相同的位置，或用 `--dir` 指定部署目录）：

```sh
curl -fsSL https://raw.githubusercontent.com/7link-team/ferry/main/scripts/quickstart.sh | sh -s -- --upgrade
# 升级到指定版本
curl -fsSL https://raw.githubusercontent.com/7link-team/ferry/main/scripts/quickstart.sh | sh -s -- --upgrade --version v0.1.0-alpha.29
```

升级步骤：

1. 读取当前版本。目标版本与当前版本相同时，不做任何操作。
2. 拒绝降级（包括降到当前版本的预发布版本），因为数据库迁移只能向前执行。
3. 数据库服务需处于运行状态。用 `pg_dump` 或 `mysqldump` 导出数据库；导出失败时立即停止，不做任何改动。
4. 将数据库导出文件、`.env.production` 和全部 Compose 文件备份到部署目录下的 `backups/<时间>-<旧版本>-to-<新版本>/`，该目录仅当前用户可读。
5. 下载新版本标签下的全部 Compose 文件。全部下载完成后才替换旧文件。
6. `.env.production` 中只修改 `FERRY_IMAGE` 的版本号；镜像仓库地址、密钥、地址和端口保持不变。
7. 校验配置并拉取镜像。任一步骤失败时还原原有文件，正在运行的服务不受影响。
8. 重启服务并等待恢复健康。原部署启用了 Redis 时继续启用。

如果新版本启动后不健康，脚本会输出该版本的日志查看命令，以及具体的回滚命令：用备份覆盖文件、导入数据库导出文件、重新启动。

`--upgrade` 只接受 `--dir` 和 `--version`。

版本升级的 SQL 备份不包含全部应用文件和 JetStream 数据；完整迁移按下文停机归档整个目录。

`FERRY_IMAGE` 使用 digest 固定或非版本标签时，脚本拒绝升级。这种情况需要手动升级：

1. 将 `FERRY_IMAGE` 改为目标镜像。
2. 若新版本发布说明提到 Compose 文件变化，用该版本标签下的文件替换部署目录中的同名文件。
3. 执行 `pull` 和 `up -d --wait`。

## 迁移到集群

在旧部署所在的 Linux 主机上，以 root 运行同版本的节点程序。需要 Docker Compose，支持内置或外部 PostgreSQL。先检查数据库、文件、磁盘和端口，确认后才迁移。脚本可用 `--yes`。旧服务在最终导出、复制和校验期间停机。校验失败会清理新副本并恢复旧服务。中断后用原目录和状态目录重跑同一命令。

```sh
ferry cluster start --from-compose /opt/ferry
```

用安装器镜像时，将状态目录和旧部署目录按宿主机原路径挂载。`NODE_IMAGE` 是该版本的节点安装器镜像。

```sh
docker run -it --network host --restart unless-stopped \
  -v /var/run/docker.sock:/var/run/docker.sock \
  -v /var/lib/ferry-cluster:/var/lib/ferry-cluster \
  -v /opt/ferry:/opt/ferry:ro \
  "$NODE_IMAGE" cluster --state-dir /var/lib/ferry-cluster start --from-compose /opt/ferry
```

迁移保留原访问地址、端口、主密钥及 S3 设置。已登记的 Runner 会重连，网页用户需重新登录。旧 Ferry、NATS、Redis 容器及数据保留，旧 Ferry 已关闭自动重启。旧数据库保留。继续使用原 Caddy 的部署须保留 Caddy 容器、配置、证书目录和原 `egress` 网络。

切换后手动回退会丢失切换时间以来的写入。切换时间为 Unix 毫秒，见迁移输出或状态目录下 `cluster/compose-import.json` 的 `cutover`。先运行 `ferry cluster --state-dir /var/lib/ferry-cluster pause` 停止新集群，确认接受写入损失后，再在旧目录用原来的 Compose 参数执行 `start nats ferry`。如果内置 PostgreSQL 已停止，先执行 `start postgres`。原来启用了 Redis 时，也先执行 `start redis`。使用容器安装器时，在安装器容器内用 `/usr/local/bin/ferry node-container cluster --state-dir /var/lib/ferry-cluster pause` 执行暂停。旧服务运行期间保持新集群暂停。

确认不再回退后，在旧目录以原 Compose 参数执行 `down`，再按需归档或删除旧数据目录和环境文件。如果还在用原 Caddy，改用 `rm -s -f ferry postgres nats` 删除旧应用及内置数据库容器，已启用 Redis 时另执行 `rm -s -f redis`。外部 PostgreSQL 由其管理员清理。共享 S3 桶仍供集群使用。

## 生产边界

这是完整的**单机持久化部署**，不是跨宿主机高可用方案。单台机器故障会同时影响数据库、单副本 NATS 和应用；Redis AOF 也不替代备份。上线仍需配置实际域名/TLS、数据库定期备份和恢复演练、宿主机磁盘/容量监控。

跨宿主机高可用使用外部数据库高可用集群、至少三节点 NATS JetStream（`FERRY_NATS_REPLICAS=3`）、应用负载均衡。各应用副本共享数据库、主密钥及 NATS 命名空间，但必须有**独立数据卷和实例 ID**；不要直接对本文件的 Ferry 服务执行 `--scale`，因为其发布端口和数据卷是单实例定义。详见 README「多实例节点通信」。

负载均衡与停机：

- 容器健康检查用 `/api/status`（只表示进程存活，数据库故障时仍为 200）；负载均衡摘流量用 `/api/ready`（200 或 503，返回 `database`、`worker`、`cluster` 三项；`cluster` 只展示，未启用集群时为 `null`）。检查请求的 `Host` 必须是 IP 或 `localhost`，否则会经过查询数据库的中间层，或被转发到预览应用。
- `FERRY_DRAIN_SECONDS`（默认 0）设为大于负载均衡判定摘除所需的时间。收到停止信号后，实例在这段时间内照常提供服务，但 `/api/ready` 为 503，也不再领取新任务。
- 容器停止宽限时间（`stop_grace_period`）必须大于 `FERRY_DRAIN_SECONDS`、运行中任务的收尾时间与 20 秒之和；20 秒是等待剩余 HTTP 连接和集群请求的上限，各 10 秒。

NATS：

- `FERRY_NATS_URL` 用逗号列出全部节点，单个节点不可达时仍能启动。跨机器时使用 `tls://`；私有 CA 用 `FERRY_NATS_CA_FILE` 指定。
- 副本数从 1 增加到 3，依次执行：NATS 扩为三节点；全部 Ferry 实例升级到支持此命令的版本；在任一实例的环境中运行 `ferry-server admin nats-replicas 3`；把各实例的 `FERRY_NATS_REPLICAS` 改为 3 并重启。实例启动时不会修改副本数，现有副本数低于配置时拒绝启动。
- 命令中途停止会留下占位记录，其他进程不能修改。确认原进程已停止后，按提示加 `--take-over 持有者编号 --confirm-stopped` 重新运行。
- 运行中的实例每分钟检查一次副本数，低于配置时 `/api/ready` 的 `cluster` 为 `false`，重新运行上述命令即可恢复。

本地环境未安装 Docker 时，只能执行配置/启动脚本测试，不能将其宣称为实际容器启动验收。

## 全部数据放在部署目录

新安装默认目录布局如下；数据库只启动所选的一种：

```text
ferry/
  .env.production
  compose.*.yaml
  scripts/
  caddy/
  data/
    ferry/
    postgres/
    mysql/
    nats/
    redis/
    caddy-data/
    caddy-config/
  backups/
```

Compose 中仍使用 `volumes:` 字段，但挂载源是 `./data/ferry` 等本地目录，不是 Docker 命名卷。Ferry 的文件、实例身份、数据库、Redis AOF、NATS JetStream 和 Caddy 证书都随目录保存。不要删除或重新生成 `.env.production`，其中包含解密已有凭据所需的主密钥。新目录权限由 quickstart 初始化，兼容非 root 的 Ferry 容器。

### 已有命名卷迁移

普通重跑和版本升级继续使用已有命名卷，不会突然切换到空目录。迁移是独立命令，不与 `--upgrade` 或访问配置参数混用。在安装目录的上一级执行：

```sh
curl -fsSL https://raw.githubusercontent.com/7link-team/ferry/main/scripts/quickstart.sh | sh -s -- --migrate-storage
# 原部署在其他位置时显式指定，例如：
# curl -fsSL https://raw.githubusercontent.com/7link-team/ferry/main/scripts/quickstart.sh | sh -s -- --dir /opt/ferry --migrate-storage
```

脚本先检查卷归属、目标目录和剩余空间，预拉镜像，然后停止服务；每个原卷完整归档到 `backups/<时间>-storage-<进程号>/`，复制到 `data/`，核对文件 SHA-256、UID/GID、权限、时间和链接元数据后再切换。目标目录已经存在时拒绝覆盖，空间不足以保存归档和副本时也会提前退出。

复制失败时保留归档和原卷，把本次的部分副本移至备份目录，恢复原配置并重新启动原先运行的服务。切换后如果健康检查失败，保留目录存储，输出排查命令；修复后重跑普通 quickstart，不能自动回退到可能已经过期的原卷。成功后原卷仍保留，不自动删除。重复执行已完成的迁移不会再次复制。

### 停机打包迁移到新机器

仅目录模式可直接这样迁移，命名卷模式先完成上一步。以下示例在部署目录的上一级执行，使用 PostgreSQL；MySQL 将 `compose.postgres.yaml` 换为 `compose.mysql.yaml`。启用了 Caddy 时，在最后的 `compose.storage.yaml` 前增加 `-f ferry/compose.https.yaml`。

```sh
# 停止全部服务，等待数据库和消息队列落盘。
docker compose --env-file ferry/.env.production -f ferry/compose.production.yaml -f ferry/compose.postgres.yaml --profile redis -f ferry/compose.storage.yaml stop
# 使用 root，保留容器 UID、权限、符号链接，包含隐藏的 .env.production。
tar --numeric-owner -czpf ferry-backup.tar.gz ferry
```

将归档复制到相同 CPU 架构、具有 Docker Compose 的新机器，在目标父目录以 root 解压后启动：

```sh
tar --numeric-owner -xzpf ferry-backup.tar.gz
curl -fsSL https://raw.githubusercontent.com/7link-team/ferry/main/scripts/quickstart.sh | sh
```

新机器复用解压出的版本、配置、密钥和数据。更换域名时再用 `--proxy-domain` 或 `--domain` 更新访问配置。确认新机器运行正常后再处理旧部署，避免两份相同实例身份同时运行。目录归档包含密钥与数据库，应按敏感备份保存。

See [Container sandbox configuration and 503 recovery](compose-sandbox.md).
