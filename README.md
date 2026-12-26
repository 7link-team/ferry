# Ferry

**English** · [简体中文](README.zh-CN.md) · [繁體中文](README.zh-TW.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Bahasa Melayu](README.ms.md)

**A self-hosted operations and workflow platform.** Manage hosts, repositories, builds, node workflows and application deployments in one workspace.

[![Build](https://github.com/7link-team/ferry/actions/workflows/build.yml/badge.svg)](https://github.com/7link-team/ferry/actions/workflows/build.yml)
[![Release](https://img.shields.io/github/v/release/7link-team/ferry?include_prereleases)](https://github.com/7link-team/ferry/releases)

Runs as a Docker web service or as a desktop app for Windows, macOS and Linux. Built with Rust, React, TypeScript and Tauri.

[Quick start](#quick-start) · [Features](#features) · [Configuration](#configuration) · [Development](#development) · [Documentation](#documentation)

> Ferry is in **alpha pre-release**. Back up the database, the data directory and the encryption master key before upgrading; the release notes and documentation define the supported scope and compatibility.

## Features

| Area | What it does |
| --- | --- |
| Hosts | Runner Agent or SSH access, groups and tags, remote terminal, file transfer and resource monitoring |
| Build pipelines | GitHub Actions format, visual form and advanced YAML editing, job dependencies, logs and artifacts |
| Node workflows | Visual canvas, app and integration nodes, expressions, AI and file processing, execution view and version history |
| Repositories and code insights | Code-hosting authorization, repository events and notifications, commit statistics, author aliases and a commit heatmap |
| Deployments | Compose, Docker, systemd and Swarm, to hosts and host groups, with diff preview, history and rollback |
| Maintenance | Scheduled jobs, alert monitoring, dictionaries and typed configuration, templates and CSV / XLSX import and export |
| AI and collaboration | Agent conversations (CLI or API models), work item trees and boards, roadmap, Agents that track their work and ask for a person, knowledge base with semantic search, file library |
| Platform administration | Workspace isolation, members and roles, credentials, platform accounts, email templates, login protection and system monitoring |

Available in English, Simplified Chinese, Traditional Chinese, Japanese, Korean and Malay, with several themes, light and dark modes and a follow-the-system option.

## Quick start

### One-command Docker deployment

Requires Docker with Compose v2.20+. Run on Linux, macOS, or Windows WSL / Git Bash:

```sh
curl -fsSL https://raw.githubusercontent.com/7link-team/ferry/main/scripts/quickstart.sh | sh
```

The script creates a `ferry/` deployment directory, starts **Ferry + PostgreSQL + NATS JetStream + Redis**, pins the latest release and generates random secrets. Once the health check passes, it prints a setup token.

Open **http://localhost:4290** and use the token to create the first platform super administrator. **There is no default account or password.**

For domains, HTTPS, MySQL, backups and upgrades, see the [Compose deployment guide](docs/guides/compose-quickstart.md).

### Lightweight single-host deployment

To run a single service, use the Compose file in this repository. It uses SQLite and local file storage by default:

```sh
git clone https://github.com/7link-team/ferry.git
cd ferry
docker compose up -d
docker compose exec ferry cat /data/setup-token
```

Open **http://localhost:4290** to finish setup. Data is kept in the `ferry-data` volume; the single-host basics need neither Redis nor NATS.

### Desktop app

Download the installer for your platform from [Releases](https://github.com/7link-team/ferry/releases). The desktop app can start a built-in server or connect to a remote Ferry server.

### Connect your first host

Create a workspace, then choose **Runner Agent** or **SSH** on the Hosts page. The interface generates the Runner install command, as a system service or for the current user; terminals and jobs run as the connecting account.

## Configuration

| Setting | Default / purpose |
| --- | --- |
| `FERRY_DATA_DIR` | Data directory; `/data` in the container |
| `FERRY_DATABASE_URL` | Empty for SQLite; MySQL 8+ and PostgreSQL are also supported |
| `FERRY_MASTER_KEY` | 64-hex-digit encryption master key; when unset, `master.key` is generated in the data directory and reused |
| `FERRY_MASTER_KEY_PREVIOUS` | Optional comma-separated previous master keys, used only to decrypt values written before a rotation; startup fails on a malformed value |
| Platform settings → Access URLs | Optional primary public URL and preview root domain; the console accepts any reachable IP or domain and still requires sign-in and permissions |
| `FERRY_TRUSTED_PROXIES` | Trusted proxy CIDRs, which decide whether forwarded headers are trusted for sign-in IPs and similar records |
| `FERRY_GEOIP_URL_<NAME>` | Your own download address for an IP location database, when the public ones are unreachable. `<NAME>` is `DBIP`, `IP2REGION_V4`, `IP2REGION_V6`, `GEOLITE2` or `IP2LOCATION`; serve the same archive format as the provider |
| `FERRY_REDIS_URL` | Optional Redis connection, shown in system monitoring |
| `FERRY_NATS_URL` | Optional comma-separated NATS JetStream addresses for multi-instance node communication. Use only `nats://` or only `tls://`, with identical credentials on every address. Encode commas in passwords as `%2C`. |
| `FERRY_NATS_CA_FILE` | Optional PEM CA bundle added to the system trust roots. Requires TLS for the entire connection, including discovered servers. |
| `FERRY_NATS_CERT_FILE` | Optional PEM client certificate chain for mutual TLS. Set together with `FERRY_NATS_KEY_FILE`. |
| `FERRY_NATS_KEY_FILE` | PEM private key for the client certificate. Set together with `FERRY_NATS_CERT_FILE`. |
| `FERRY_DRAIN_SECONDS` | Default `0`. Seconds an instance keeps serving after a stop signal while the load balancer moves traffic away; `/api/ready` returns 503 and no new background work is taken. The container stop grace period must exceed this value plus the time running tasks need to finish plus 20 seconds |

File storage is chosen in platform settings: **Local files (single host)** or **S3 (single host or cluster)**. A multi-instance deployment needs a shared PostgreSQL or MySQL database, the same master key and cluster namespace, a separate data directory per instance, NATS JetStream and shared file storage; never share a SQLite file across machines. The reverse proxy must support WebSocket.

Credentials are stored encrypted on the server. **If the master key is lost, stored credentials in the database cannot be decrypted**; keep it with your backups and migrations. OAuth apps, email, sign-in verification and storage are configured in the interface.

## Compatibility

- **Builds and node workflows**: inspired by Actions, n8n and similar tools; not every third-party Action, n8n node or ComfyUI plugin is guaranteed to work. See the [workflow extension examples](examples/workflow-extensions/README.md).
- **Expression sandbox**: supported on Windows and Linux; Linux needs working isolation, and environments that forbid unprivileged user namespaces refuse to run expressions. Sandboxed expressions are not yet supported on macOS.
- **Host execution**: Windows supports host-mode Actions jobs; container image jobs need Linux. Available tools and permissions depend on what is installed on the target host.
- **Deployment**: Compose, Docker, systemd and Swarm are available; Kubernetes / Helm is not yet. Rollback restores the configuration and artifacts the platform keeps, not application volume data; deleting an application record does not stop the remote service.

## Development

Requires stable Rust, Node.js 24 and npm. Build the web assets first, then start the embedded server:

```sh
npm ci
npm run build
cargo build -p ferry-sandbox
cargo run -p ferry-server
```

The server listens on `127.0.0.1:4290` by default. In another terminal, start the frontend dev server:

```sh
npm run dev
```

Open **http://localhost:5173**; `/api` requests are proxied to `4290`. Run the checks:

```sh
cargo fmt --all -- --check
cargo check --workspace
cargo test --workspace
npm run typecheck
npm test
```

| Directory | Contents |
| --- | --- |
| `src/app` | Page composition, routing and resource registration |
| `src/features` | Feature modules such as hosts, workflows, repositories and deployments |
| `src/shared` | Shared UI, forms, tables, API, themes and languages |
| `crates/server` | HTTP server, database, migrations and embedded web assets |
| `crates/runner` | Host agent and job execution |
| `crates/protocol` | Protocol shared by the server and the Runner |
| `crates/sandbox` | Isolated expression process |
| `desktop` | Tauri desktop app |

Frontend dependencies flow `app → features → shared`. For desktop packaging, the Runner lifecycle and multi-database acceptance, see the documents below.

## Documentation

The [documentation index](docs/README.md) lists categories, versions and update dates. Many document bodies are still in Chinese.

- [Product and technical design](docs/architecture/platform-product-and-technical-design.md)
- [Compose deployment, HTTPS, backup and upgrade](docs/guides/compose-quickstart.md)
- [Repository connections and authorization](docs/guides/repository-connections.md)
- [Deployments and data import / export](docs/guides/deployments-and-transfers.md)
- [Workflow capability matrix](docs/reference/workflow-capability-matrix.md) · [Workflow platform design](docs/architecture/workflow-platform-v3.md)
- [Workflow extension examples](examples/workflow-extensions/README.md)
- [Runner installation, operation and upgrade](docs/plans/t16-runner-lifecycle.md)
- [Desktop app updates](docs/plans/t17-desktop-unattended-updates.md)
- [Implementation and acceptance records](docs/archive/implementation/t12-product-completion.md)

## License

Ferry is licensed under the [PolyForm Noncommercial License 1.0.0](LICENSE.md). You may use, modify and share it for noncommercial purposes: personal use, study and research, and use by charities, educational institutions, public research and government organizations. Any commercial use needs a separate commercial license; please contact the maintainers through [Issues](https://github.com/7link-team/ferry/issues).

## Feedback and contributing

Report problems or suggest ideas through [Issues](https://github.com/7link-team/ferry/issues). Please include the version, operating system, deployment method, steps to reproduce and redacted logs; run the relevant checks before submitting code.
