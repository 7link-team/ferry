# Ferry

[English](README.md) · [简体中文](README.zh-CN.md) · **繁體中文** · [日本語](README.ja.md) · [한국어](README.ko.md) · [Bahasa Melayu](README.ms.md)

**自架的維運與工作流程平台。** 在同一個工作空間中管理主機、儲存庫、建置、節點工作流程和應用程式部署。

[![Build](https://github.com/7link-team/ferry/actions/workflows/build.yml/badge.svg)](https://github.com/7link-team/ferry/actions/workflows/build.yml)
[![Release](https://img.shields.io/github/v/release/7link-team/ferry?include_prereleases)](https://github.com/7link-team/ferry/releases)

可作為 Docker Web 服務執行，或作為 Windows / macOS / Linux 桌面應用程式使用，以 Rust、React、TypeScript 和 Tauri 建置。

[快速開始](#快速開始) · [主要功能](#主要功能) · [部署設定](#部署設定) · [本機開發](#本機開發) · [文件](#文件)

> Ferry 目前處於 **Alpha 預先發行階段**。升級前請備份資料庫、資料目錄和加密主金鑰；支援範圍與相容性以發行說明和文件為準。

## 主要功能

| 模組 | 功能 |
| --- | --- |
| 主機 | Runner Agent 或 SSH 連線，群組與標籤，遠端終端機、檔案傳輸和資源監控 |
| 建置管線 | GitHub Actions 格式，視覺化表單與進階 YAML 編輯，工作相依性、執行記錄和建置成品 |
| 節點工作流程 | 視覺化畫布，應用程式與整合節點、運算式、AI 與檔案處理，執行檢視與版本歷程 |
| 儲存庫與程式碼洞察 | 程式碼託管平台授權、儲存庫事件與通知，提交統計、作者別名和提交熱度圖 |
| 應用程式部署 | Compose、Docker、systemd、Swarm，部署至主機與主機群組，差異預覽、歷史版本和復原 |
| 系統維護 | 排程工作、警示監控，字典與型別化設定，範本和 CSV / XLSX 匯入匯出 |
| AI 與協作 | Agent 對話（CLI 或 API 模型），工作項目樹與看板、路線圖，Agent 追蹤自身工作並請求人員協助，知識庫與語意搜尋，檔案庫 |
| 平台管理 | 工作空間隔離、成員與角色、憑證，平台帳號、電子郵件範本、登入防護與系統監控 |

提供英文、簡體中文、繁體中文、日文、韓文和馬來文介面，以及多套主題、淺色與深色模式和跟隨系統設定。

## 快速開始

### Docker 一鍵部署

需要 Docker 與 Compose v2.20+，在 Linux、macOS 或 Windows WSL / Git Bash 中執行：

```sh
curl -fsSL https://raw.githubusercontent.com/7link-team/ferry/main/scripts/quickstart.sh | sh
```

指令碼會建立 `ferry/` 部署目錄，啟動 **Ferry + PostgreSQL + NATS JetStream + Redis**，固定使用最新發行版本並產生隨機密鑰。健康檢查通過後會輸出初始化權杖。

開啟 **http://localhost:4290**，使用權杖建立第一個平台超級管理員。**沒有預設帳號或密碼。**

網域、HTTPS、MySQL、備份與升級方式請參閱 [Compose 部署指南](docs/guides/compose-quickstart.md)。

### 輕量單機部署

若只想執行單一服務，可使用本儲存庫中的 Compose 檔案，預設採用 SQLite 和本機檔案儲存：

```sh
git clone https://github.com/7link-team/ferry.git
cd ferry
docker compose up -d
docker compose exec ferry cat /data/setup-token
```

開啟 **http://localhost:4290** 完成初始化。資料保存在 `ferry-data` 磁碟區中；單機基本功能不需要 Redis 或 NATS。

### 桌面應用程式

從 [Releases](https://github.com/7link-team/ferry/releases) 下載對應平台的安裝程式。桌面應用程式可啟動內建伺服器，也可連線至遠端 Ferry 伺服器。

### 連接第一台主機

建立工作空間，然後在主機頁面選擇 **Runner Agent** 或 **SSH**。介面會產生 Runner 安裝指令，可選擇以系統服務或目前使用者方式安裝；終端機與工作以連線帳號的身分執行。

## 部署設定

| 設定 | 預設值 / 用途 |
| --- | --- |
| `FERRY_DATA_DIR` | 資料目錄；容器內為 `/data` |
| `FERRY_DATABASE_URL` | 留空則使用 SQLite；也支援 MySQL 8+ 與 PostgreSQL |
| `FERRY_MASTER_KEY` | 64 位十六進位加密主金鑰；未設定時會在資料目錄產生並重複使用 `master.key` |
| `FERRY_MASTER_KEY_PREVIOUS` | 選填，以逗號分隔的舊主金鑰，僅用於解密輪替前寫入的值；格式錯誤時會拒絕啟動 |
| 平台設定 → 存取網址 | 選填的主要公開網址和預覽根網域；主控台接受任何可連線的 IP 或網域，仍需登入與權限 |
| `FERRY_TRUSTED_PROXIES` | 受信任代理的 CIDR，決定登入 IP 等紀錄是否採信轉送標頭 |
| `FERRY_GEOIP_URL_<NAME>` | 公開位址無法連線時，IP 定位庫的自有下載位址。`<NAME>` 為 `DBIP`、`IP2REGION_V4`、`IP2REGION_V6`、`GEOLITE2` 或 `IP2LOCATION`；檔案壓縮格式與原提供者一致 |
| `FERRY_REDIS_URL` | 選填的 Redis 連線，顯示於系統監控 |
| `FERRY_NATS_URL` | 選填的 NATS JetStream 位址清單，以逗號分隔，用於多執行個體節點通訊。僅可全用 `nats://` 或全用 `tls://`，各位址的憑證須一致，密碼中的逗號寫作 `%2C`。 |
| `FERRY_NATS_CA_FILE` | 選填的 PEM CA 憑證組合，加入系統信任根。對整個連線強制使用 TLS，包括自動探索的伺服器。 |
| `FERRY_NATS_CERT_FILE` | 用於雙向 TLS 的選填 PEM 用戶端憑證鏈，須與 `FERRY_NATS_KEY_FILE` 一起設定。 |
| `FERRY_NATS_KEY_FILE` | 用戶端憑證的 PEM 私密金鑰，須與 `FERRY_NATS_CERT_FILE` 一起設定。 |
| `FERRY_DRAIN_SECONDS` | 預設 `0`。收到停止訊號後繼續提供服務的秒數，供負載平衡器移走流量；期間 `/api/ready` 回傳 503，不再領取新的背景工作。容器停止寬限時間必須大於該值、執行中工作的收尾時間與 20 秒之和 |

檔案儲存可在平台設定中選擇 **本機檔案（單機）** 或 **S3（單機或叢集）**。多執行個體部署需要共用的 PostgreSQL 或 MySQL 資料庫、相同的主金鑰與叢集命名空間、每個執行個體各自獨立的資料目錄、NATS JetStream 和共用檔案儲存；切勿跨機器共用 SQLite 檔案。反向代理必須支援 WebSocket。

憑證在伺服器端加密儲存。**遺失主金鑰後，資料庫中已儲存的憑證將無法解密**；請隨備份與遷移一併妥善保管。OAuth 應用程式、電子郵件、登入驗證和儲存空間皆可在介面中設定。

## 相容範圍

- **建置與節點工作流程**：參考 Actions、n8n 等工具的設計，不保證相容所有第三方 Action、n8n 節點或 ComfyUI 外掛程式。請參閱 [工作流程擴充範例](examples/workflow-extensions/README.md)。
- **運算式沙箱**：支援 Windows 與 Linux；Linux 需要可用的隔離能力，禁止非特權使用者命名空間的環境會拒絕執行運算式。macOS 暫不支援沙箱運算式。
- **主機執行**：Windows 支援主機模式的 Actions 工作，容器映像檔工作需要 Linux；可用的工具與權限取決於目標主機實際安裝的內容。
- **部署**：目前提供 Compose、Docker、systemd、Swarm；尚未提供 Kubernetes / Helm。復原會還原平台保存的設定與成品，不含應用程式磁碟區資料；刪除應用程式紀錄不會停止遠端服務。

## 本機開發

需要 Rust stable、Node.js 24 和 npm。先建置 Web 資源，再啟動內嵌伺服器：

```sh
npm ci
npm run build
cargo build -p ferry-sandbox
cargo run -p ferry-server
```

伺服器預設監聽 `127.0.0.1:4290`。在另一個終端機中啟動前端開發伺服器：

```sh
npm run dev
```

開啟 **http://localhost:5173**，`/api` 請求會代理至 `4290`。執行檢查：

```sh
cargo fmt --all -- --check
cargo check --workspace
cargo test --workspace
npm run typecheck
npm test
```

| 目錄 | 內容 |
| --- | --- |
| `src/app` | 頁面組合、路由與資源註冊 |
| `src/features` | 主機、工作流程、儲存庫、部署等功能模組 |
| `src/shared` | 共用 UI、表單、表格、API、主題與語言 |
| `crates/server` | HTTP 伺服器、資料庫、遷移與內嵌 Web 資源 |
| `crates/runner` | 主機代理程式與工作執行 |
| `crates/protocol` | 伺服器與 Runner 共用的通訊協定 |
| `crates/sandbox` | 運算式隔離執行程序 |
| `desktop` | Tauri 桌面應用程式 |

前端相依方向為 `app → features → shared`。桌面封裝、Runner 生命週期與多資料庫驗收請參閱下方文件。

## 文件

[文件索引](docs/README.md)列出分類、版本和更新日期。許多文件內文仍為中文。

- [產品與技術設計](docs/architecture/platform-product-and-technical-design.md)
- [Compose 部署、HTTPS、備份與升級](docs/guides/compose-quickstart.md)
- [儲存庫連線與授權](docs/guides/repository-connections.md)
- [部署與資料匯入 / 匯出](docs/guides/deployments-and-transfers.md)
- [工作流程能力矩陣](docs/reference/workflow-capability-matrix.md) · [工作流程平台設計](docs/architecture/workflow-platform-v3.md)
- [工作流程擴充範例](examples/workflow-extensions/README.md)
- [Runner 安裝、執行與升級](docs/plans/t16-runner-lifecycle.md)
- [桌面應用程式更新](docs/plans/t17-desktop-unattended-updates.md)
- [實作與驗收紀錄](docs/archive/implementation/t12-product-completion.md)

## 授權條款

Ferry 採用 [PolyForm Noncommercial License 1.0.0](LICENSE.md) 授權。可在非商業用途下使用、修改和散布：個人使用、學習研究，以及慈善機構、教育機構、公共研究機構和政府機關使用。任何商業用途需另行取得商業授權，請透過 [Issues](https://github.com/7link-team/ferry/issues) 聯絡維護者。

## 意見回饋與參與貢獻

歡迎透過 [Issues](https://github.com/7link-team/ferry/issues) 回報問題或提出建議。回報時請附上版本、作業系統、部署方式、重現步驟和去識別化的記錄；提交程式碼前請執行相關檢查。
