# Ferry

[English](README.md) · [简体中文](README.zh-CN.md) · [繁體中文](README.zh-TW.md) · **日本語** · [한국어](README.ko.md) · [Bahasa Melayu](README.ms.md)

**セルフホスト型の運用・ワークフロープラットフォーム。** ホスト、リポジトリ、ビルド、ノードワークフロー、アプリケーションのデプロイを 1 つのワークスペースで管理できます。

[![Build](https://github.com/7link-team/ferry/actions/workflows/build.yml/badge.svg)](https://github.com/7link-team/ferry/actions/workflows/build.yml)
[![Release](https://img.shields.io/github/v/release/7link-team/ferry?include_prereleases)](https://github.com/7link-team/ferry/releases)

Docker の Web サービスとして、または Windows / macOS / Linux 向けのデスクトップアプリとして動作します。Rust、React、TypeScript、Tauri で構築されています。

[クイックスタート](#クイックスタート) · [主な機能](#主な機能) · [設定](#設定) · [開発](#開発) · [ドキュメント](#ドキュメント)

> Ferry は現在 **アルファ版のプレリリース** です。アップグレード前に、データベース、データディレクトリ、暗号化マスターキーをバックアップしてください。サポート範囲と互換性はリリースノートとドキュメントに従います。

## 主な機能

| 領域 | 内容 |
| --- | --- |
| ホスト | Runner Agent または SSH による接続、グループとタグ、リモートターミナル、ファイル転送、リソース監視 |
| ビルドパイプライン | GitHub Actions 形式、ビジュアルフォームと高度な YAML 編集、ジョブの依存関係、ログと成果物 |
| ノードワークフロー | ビジュアルキャンバス、アプリ・連携ノード、式、AI とファイル処理、実行ビュー、バージョン履歴 |
| リポジトリとコード分析 | コードホスティングの認可、リポジトリイベントと通知、コミット統計、作成者の別名、コミットヒートマップ |
| デプロイ | Compose、Docker、systemd、Swarm によるホストおよびホストグループへのデプロイ、差分プレビュー、履歴、ロールバック |
| メンテナンス | 定期ジョブ、アラート監視、辞書と型付き設定、テンプレート、CSV / XLSX のインポートとエクスポート |
| AI とコラボレーション | Agent との会話（CLI または API モデル）、作業項目のツリーとボード、ロードマップ、自らの作業を追跡し人に助けを求める Agent、セマンティック検索対応のナレッジベース、ファイルライブラリ |
| プラットフォーム管理 | ワークスペースの分離、メンバーとロール、認証情報、プラットフォームアカウント、メールテンプレート、ログイン保護、システム監視 |

英語、簡体字中国語、繁体字中国語、日本語、韓国語、マレー語に対応し、複数のテーマ、ライト／ダークモード、システム設定への追従を選べます。

## クイックスタート

### Docker によるワンコマンドデプロイ

Docker と Compose v2.20 以上が必要です。Linux、macOS、または Windows の WSL / Git Bash で実行します：

```sh
curl -fsSL https://raw.githubusercontent.com/7link-team/ferry/main/scripts/quickstart.sh | sh
```

スクリプトは `ferry/` デプロイディレクトリを作成し、**Ferry + PostgreSQL + NATS JetStream + Redis** を起動し、最新リリースにバージョンを固定してランダムなシークレットを生成します。ヘルスチェックに合格すると、セットアップトークンが表示されます。

**http://localhost:4290** を開き、トークンを使って最初のプラットフォームスーパー管理者を作成します。**デフォルトのアカウントやパスワードはありません。**

ドメイン、HTTPS、MySQL、バックアップ、アップグレードについては [Compose デプロイガイド](docs/guides/compose-quickstart.md) を参照してください。

### 軽量なシングルホストデプロイ

単一のサービスだけを動かす場合は、このリポジトリの Compose ファイルを使います。デフォルトでは SQLite とローカルファイルストレージを使用します：

```sh
git clone https://github.com/7link-team/ferry.git
cd ferry
docker compose up -d
docker compose exec ferry cat /data/setup-token
```

**http://localhost:4290** を開いてセットアップを完了します。データは `ferry-data` ボリュームに保存されます。シングルホストの基本機能には Redis も NATS も必要ありません。

### デスクトップアプリ

[Releases](https://github.com/7link-team/ferry/releases) からお使いのプラットフォーム向けのインストーラーをダウンロードしてください。デスクトップアプリは内蔵サーバーを起動することも、リモートの Ferry サーバーに接続することもできます。

### 最初のホストを接続する

ワークスペースを作成し、ホストページで **Runner Agent** または **SSH** を選択します。Runner のインストールコマンドは画面上で生成され、システムサービスとしても現在のユーザーとしてもインストールできます。ターミナルとジョブは接続に使ったアカウントの権限で実行されます。

## 設定

| 設定 | デフォルト / 用途 |
| --- | --- |
| `FERRY_DATA_DIR` | データディレクトリ。コンテナ内では `/data` |
| `FERRY_DATABASE_URL` | 空の場合は SQLite。MySQL 8 以上と PostgreSQL にも対応 |
| `FERRY_MASTER_KEY` | 16 進数 64 桁の暗号化マスターキー。未設定の場合はデータディレクトリに `master.key` を生成して再利用 |
| `FERRY_MASTER_KEY_PREVIOUS` | 任意。カンマ区切りの旧マスターキーで、ローテーション前に書き込まれた値の復号にのみ使用。形式が不正な場合は起動に失敗 |
| プラットフォーム設定 → アクセス URL | 任意。主要な公開 URL とプレビュー用ルートドメイン。コンソールは到達可能な任意の IP またはドメインで受け付け、サインインと権限は引き続き必要 |
| `FERRY_TRUSTED_PROXIES` | 信頼するプロキシの CIDR。サインイン IP などの記録で転送ヘッダーを信頼するかどうかを決定 |
| `FERRY_GEOIP_URL_<NAME>` | 公開アドレスに接続できない場合に使う、IP 位置情報データベースの独自ダウンロード先。`<NAME>` は `DBIP`、`IP2REGION_V4`、`IP2REGION_V6`、`GEOLITE2`、`IP2LOCATION`。圧縮形式は提供元と同じにしてください |
| `FERRY_REDIS_URL` | 任意の Redis 接続。システム監視に表示 |
| `FERRY_NATS_URL` | インスタンス間のノード通信に使う NATS JetStream アドレス。任意指定で、複数ある場合はカンマで区切ります。全アドレスで `nats://` または `tls://` のどちらか一方と同じ認証情報を使い、パスワード内のカンマは `%2C` と記述します。 |
| `FERRY_NATS_CA_FILE` | システムの信頼済みルートに追加する任意の PEM CA 証明書バンドル。自動検出されたサーバーを含め、接続全体で TLS を必須にします。 |
| `FERRY_NATS_CERT_FILE` | 相互 TLS 用の任意の PEM クライアント証明書チェーン。`FERRY_NATS_KEY_FILE` と合わせて設定します。 |
| `FERRY_NATS_KEY_FILE` | クライアント証明書の PEM 秘密鍵。`FERRY_NATS_CERT_FILE` と合わせて設定します。 |
| `FERRY_DRAIN_SECONDS` | 既定値 `0`。停止シグナルの受信後もサービスを続ける秒数。その間にロードバランサーがトラフィックを移します。`/api/ready` は 503 を返し、新しいバックグラウンド処理は開始しません。コンテナの停止猶予時間は、この値、実行中タスクの終了に必要な時間、20 秒の合計より長くしてください |

ファイルストレージはプラットフォーム設定で **ローカルファイル（シングルホスト）** または **S3（シングルホストまたはクラスター）** から選択します。マルチインスタンス構成には、共有の PostgreSQL または MySQL データベース、同一のマスターキーとクラスター名前空間、インスタンスごとに独立したデータディレクトリ、NATS JetStream、共有ファイルストレージが必要です。SQLite ファイルを複数のマシンで共有しないでください。リバースプロキシは WebSocket に対応している必要があります。

認証情報はサーバー上で暗号化して保存されます。**マスターキーを失うと、データベースに保存された認証情報は復号できなくなります。** バックアップや移行の際は必ず一緒に保管してください。OAuth アプリ、メール、サインイン認証、ストレージは画面上で設定します。

## 互換性

- **ビルドとノードワークフロー**：Actions や n8n などのツールを参考にしていますが、すべてのサードパーティ製 Action、n8n ノード、ComfyUI プラグインの動作を保証するものではありません。[ワークフロー拡張の例](examples/workflow-extensions/README.md) を参照してください。
- **式サンドボックス**：Windows と Linux に対応しています。Linux では分離機能が利用可能である必要があり、非特権ユーザー名前空間が禁止された環境では式の実行が拒否されます。macOS ではサンドボックス化された式はまだサポートされていません。
- **ホストでの実行**：Windows はホストモードの Actions ジョブに対応しています。コンテナイメージのジョブには Linux が必要です。利用できるツールと権限は、対象ホストにインストールされているものによって異なります。
- **デプロイ**：Compose、Docker、systemd、Swarm が利用可能で、Kubernetes / Helm はまだ提供していません。ロールバックはプラットフォームが保持する設定と成果物を復元するもので、アプリケーションのボリュームデータは復元しません。アプリケーションのレコードを削除してもリモートのサービスは停止しません。

## 開発

Rust の stable 版、Node.js 24、npm が必要です。まず Web アセットをビルドしてから、組み込みサーバーを起動します：

```sh
npm ci
npm run build
cargo build -p ferry-sandbox
cargo run -p ferry-server
```

サーバーはデフォルトで `127.0.0.1:4290` で待ち受けます。別のターミナルでフロントエンドの開発サーバーを起動します：

```sh
npm run dev
```

**http://localhost:5173** を開きます。`/api` へのリクエストは `4290` にプロキシされます。チェックを実行します：

```sh
cargo fmt --all -- --check
cargo check --workspace
cargo test --workspace
npm run typecheck
npm test
```

| ディレクトリ | 内容 |
| --- | --- |
| `src/app` | ページ構成、ルーティング、リソース登録 |
| `src/features` | ホスト、ワークフロー、リポジトリ、デプロイなどの機能モジュール |
| `src/shared` | 共通 UI、フォーム、テーブル、API、テーマ、言語 |
| `crates/server` | HTTP サーバー、データベース、マイグレーション、組み込み Web アセット |
| `crates/runner` | ホストエージェントとジョブ実行 |
| `crates/protocol` | サーバーと Runner が共有するプロトコル |
| `crates/sandbox` | 分離された式実行プロセス |
| `desktop` | Tauri デスクトップアプリ |

フロントエンドの依存関係は `app → features → shared` の方向です。デスクトップのパッケージング、Runner のライフサイクル、マルチデータベースの受け入れ検証については、以下のドキュメントを参照してください。

## ドキュメント

[ドキュメント索引](docs/README.md) にカテゴリ、バージョン、更新日が掲載されています。多くのドキュメント本文はまだ中国語のみです。

- [製品と技術設計](docs/architecture/platform-product-and-technical-design.md)
- [Compose デプロイ、HTTPS、バックアップとアップグレード](docs/guides/compose-quickstart.md)
- [リポジトリ接続と認可](docs/guides/repository-connections.md)
- [デプロイとデータのインポート / エクスポート](docs/guides/deployments-and-transfers.md)
- [ワークフロー機能一覧](docs/reference/workflow-capability-matrix.md) · [ワークフロープラットフォーム設計](docs/architecture/workflow-platform-v3.md)
- [ワークフロー拡張の例](examples/workflow-extensions/README.md)
- [Runner のインストール、運用、アップグレード](docs/plans/t16-runner-lifecycle.md)
- [デスクトップアプリの更新](docs/plans/t17-desktop-unattended-updates.md)
- [実装と受け入れ記録](docs/archive/implementation/t12-product-completion.md)

## ライセンス

Ferry は [PolyForm Noncommercial License 1.0.0](LICENSE.md) の下で提供されています。非商用目的に限り、使用・改変・再配布できます（個人利用、学習・研究、慈善団体・教育機関・公的研究機関・政府機関による利用）。商用利用には別途商用ライセンスが必要です。[Issues](https://github.com/7link-team/ferry/issues) からメンテナーにご連絡ください。

## フィードバックと貢献

問題の報告やアイデアの提案は [Issues](https://github.com/7link-team/ferry/issues) からお願いします。バージョン、OS、デプロイ方法、再現手順、機密情報を除いたログを添えてください。コードを提出する前に、関連するチェックを実行してください。
