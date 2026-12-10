# S1 高

## DEF-001 没有稳定发布通道，1.0 之后的预发布会推给正式用户

- **归类**　发布工程／兼容承诺；候选 `bac20096`；影响桌面、移动、一键安装、容器部署。关联 RC-06。
- **描述与影响**　桌面与移动更新固定包含预发布：`desktop/tauri.conf.json:66` `"includePrereleases": true`，`desktop/src/updater.rs:89-92` 按此筛选。安装脚本取最新签名版本不区分预发布（`scripts/quickstart.sh:156-172`）。每个 `v*` 标签都把镜像 `latest` 指过去（`.github/workflows/server-image.yml:148`），`compose.yaml:4` 默认用 `latest`。发 1.0.0 后，任何 `1.1.0-alpha` 都会被正式用户当成更新安装。预期：正式版用户默认只收稳定版（[正式版准入](../../../../.agents/skills/deep-acceptance-test/references/production-readiness.md)「发布工程」）。可逆性：已推镜像不可重指（项目约定）。
- **核验**　静态确认：读取上述配置与筛选代码（主核验者复核）。
- **修复与复测**　桌面/移动增加稳定与预发布通道设置，默认稳定；安装脚本与 compose 默认稳定标签；`latest` 只跟随非预发布版本；补 updater 单测（稳定通道忽略预发布、预发布通道接收两者）和发布脚本测试。

## DEF-002 现场版本到候选的升级路径未验证

- **归类**　升级与数据；影响所有已部署实例（生产为 v0.16.7-alpha）。关联 RC-02、AC-36。
- **描述与影响**　数据升级测试只从 `v0.1.0-alpha.34` 与 `v0.1.0-alpha.1` 起（`.github/workflows/build.yml:289-316`），Runner 升级只从 `v0.8.1-alpha` 起（`.github/workflows/runner-services.yml:130`）。没有从 v0.16.7 或 v0.17.x 带真实形态数据升级到候选的验证；候选新增 7 个迁移。`test-workflow-storage-upgrade.py` 不在 CI。
- **核验**　静态确认：主核验者读取 build.yml 与 runner-services.yml 对应行。
- **修复与复测**　CI 增加「上一已发布版本（及生产所在版本）带数据 → 候选」三数据库升级，Runner N-1 混合版本冒烟；发布说明写升级顺序与回退方式。

详细证据：[audits/sql-upgrade.md](../audits/sql-upgrade.md)、[audits/operations-release.md](../audits/operations-release.md)。
