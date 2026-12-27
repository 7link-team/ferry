# 端到端测试

所有 e2e 脚本都在这里，按业务分类；Windows、macOS、Linux 用同一条命令。

```sh
npm run e2e -- --list                     # 全部脚本、适用系统、额外依赖
npm run e2e -- platform-ui                # 按名字跑一个（省略 test- 和扩展名）
npm run e2e -- account shell              # 按分类跑；与脚本重名时写 cluster/
npm run e2e -- ui --jobs 3                # 全部界面检查，3 个并行；每个脚本单独一份日志
npm run e2e -- release-upgrade -- 旧程序 新程序   # “--” 之后的参数原样传给脚本
```

退出码：全部通过为 0；有失败，或点名的脚本在本机全部跳过，为 1；名字不存在为 2。系统不符、Docker 未运行，或脚本只允许点名运行时显示 `SKIP`，不算通过。

本机系统不对时，在 GitHub 的 Actions → “Run e2e scripts” 里填同样的名字，选 Linux、Windows 或 macOS 运行，截图和日志作为附件保留。

## 准备

- 依赖：`npm ci`；浏览器用 `npx playwright install chromium`，没有时自动改用已安装的 Chrome 或 Edge。
- 多数脚本启动真实服务端：先 `npm run build && cargo build -p ferry-server -p ferry-runner -p ferry-sandbox`。
- 请在普通控制台运行。从屏蔽了 Ctrl+C 的后台环境启动时，`host-workspace` 的终端中断检查会失败。
- 每个脚本使用自己的临时目录和随机端口，不连接正在使用的 Ferry。个别脚本需要 Python 包、模型 CLI 登录或外部程序，见文件开头说明。

| 环境变量 | 作用 |
| --- | --- |
| `FERRY_BINARY`、`FERRY_RUNNER_BINARY`、`FERRY_SANDBOX_PATH` | 指定被测程序，默认 `target/debug` |
| `PLAYWRIGHT_CHROME_PATH`、`FERRY_BROWSER_CHANNEL` | 指定浏览器 |
| `FERRY_E2E_OUTPUT` | 截图和报告目录，默认在仓库外的 `ferry-verification` |
| `FERRY_TEST_CLUSTER_TRANSPORT=direct` | Run `npm run e2e -- cluster` over Direct on Linux. Set `FERRY_TEST_DATABASE_URL` to an empty, isolated PostgreSQL or MySQL database and install its `psql` or `mysql` client. |
| `PYTHON` | 指定 Python 3 |

## 目录

| 目录 | 内容 |
| --- | --- |
| `account` | 登录、二步验证、设备与令牌、个人设置 |
| `platform` | 平台管理、站点设置、邮件、监控、资源限制 |
| `workspace` | 成员角色、仪表盘、变量、字典、模板、导入导出、知识库 |
| `collaboration` | 工作项、计划、目标 |
| `agents` | 智能体、模型、会话 |
| `pipelines` / `workflows` | 流水线与 Actions / 工作流画布、执行、沙箱 |
| `deployments` | 应用部署、市场、预览、高可用、快速安装 |
| `hosts` | 节点、Runner 安装升级、SSH、终端 |
| `repositories` | 代码连接、授权、洞察、贡献统计 |
| `monitoring` | 告警、定时任务、健康检查、通知 |
| `shell` | 全局界面：列表、表单、主题、语言、标准操作 |
| `security` | 越权访问扫描 |
| `cluster` / `upgrade` | 多实例与多数据库 / 版本升级、更新包 |
| `clients` | 桌面端、iOS、安装包、服务端镜像 |
| `lib` | 公共代码，不能单独运行 |

`--list` 中标为 `by name only` 的脚本按分类运行时跳过，点名才执行：需要参数、本机登录、耗时很长或会临时改源码的，以及标为 `outdated` 的——它们按旧界面或旧规则编写，目前会失败，修好后从 `lib/catalog.mjs` 的 `BY_NAME` 删除。

`test-*` 会判定通过或失败；`probe-*` 只输出观察结果，由人判断。

## 新增脚本

1. 放进对应分类，命名 `test-<名字>.mjs`（界面脚本以 `-ui` 结尾），文件开头一句话写明验证什么。
2. 用 `lib/env.mjs`：`builtBinary('ferry-server')`、`launchBrowser()`、`servePage()`（只测界面、接口用桩数据时）、`await evidence('<名字>')`。不要写死 `.exe`、`/tmp` 或浏览器路径。
3. 只能在某个系统运行、需要 Docker，或不适合批量运行：登记到 `lib/catalog.mjs`。
4. `node --test e2e/lib/catalog.check.mjs` 检查以上规则和 CI 中的路径，CI 每次都跑。

单个构建脚本自己的单元测试（如 `scripts/test-collect-contributions.py`）仍与被测脚本放在一起。仍可复现的安全缺陷脚本不进公开仓库，修复后改成断言再加入 `security`。
