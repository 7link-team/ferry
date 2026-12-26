# Ferry

[English](README.md) · [简体中文](README.zh-CN.md) · [繁體中文](README.zh-TW.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · **Bahasa Melayu**

**Platform operasi dan aliran kerja yang dihoskan sendiri.** Urus hos, repositori, binaan, aliran kerja nod dan penggunaan aplikasi dalam satu ruang kerja.

[![Build](https://github.com/7link-team/ferry/actions/workflows/build.yml/badge.svg)](https://github.com/7link-team/ferry/actions/workflows/build.yml)
[![Release](https://img.shields.io/github/v/release/7link-team/ferry?include_prereleases)](https://github.com/7link-team/ferry/releases)

Berjalan sebagai perkhidmatan web Docker atau sebagai aplikasi desktop untuk Windows, macOS dan Linux. Dibina dengan Rust, React, TypeScript dan Tauri.

[Mula pantas](#mula-pantas) · [Ciri-ciri](#ciri-ciri) · [Konfigurasi](#konfigurasi) · [Pembangunan](#pembangunan) · [Dokumentasi](#dokumentasi)

> Ferry berada dalam **pra-keluaran alpha**. Sandarkan pangkalan data, direktori data dan kunci induk penyulitan sebelum menaik taraf; nota keluaran dan dokumentasi menentukan skop yang disokong dan keserasian.

## Ciri-ciri

| Bidang | Fungsi |
| --- | --- |
| Hos | Akses melalui Runner Agent atau SSH, kumpulan dan tag, terminal jauh, pemindahan fail dan pemantauan sumber |
| Saluran paip binaan | Format GitHub Actions, borang visual dan penyuntingan YAML lanjutan, kebergantungan tugas, log dan artifak |
| Aliran kerja nod | Kanvas visual, nod aplikasi dan integrasi, ungkapan, AI dan pemprosesan fail, paparan pelaksanaan dan sejarah versi |
| Repositori dan cerapan kod | Kebenaran pengehosan kod, peristiwa dan pemberitahuan repositori, statistik komit, alias pengarang dan peta haba komit |
| Penggunaan | Compose, Docker, systemd dan Swarm, ke hos dan kumpulan hos, dengan pratonton perbezaan, sejarah dan pemulihan semula |
| Penyelenggaraan | Tugas berjadual, pemantauan amaran, kamus dan konfigurasi bertaip, templat serta import dan eksport CSV / XLSX |
| AI dan kolaborasi | Perbualan Ejen (model CLI atau API), pepohon dan papan item kerja, peta jalan, Ejen yang menjejaki kerja mereka dan meminta bantuan orang, pangkalan pengetahuan dengan carian semantik, pustaka fail |
| Pentadbiran platform | Pengasingan ruang kerja, ahli dan peranan, bukti kelayakan, akaun platform, templat e-mel, perlindungan log masuk dan pemantauan sistem |

Tersedia dalam bahasa Inggeris, Cina Ringkas, Cina Tradisional, Jepun, Korea dan Melayu, dengan beberapa tema, mod cerah dan gelap serta pilihan ikut sistem.

## Mula pantas

### Penggunaan Docker dengan satu arahan

Memerlukan Docker dengan Compose v2.20+. Jalankan pada Linux, macOS, atau Windows WSL / Git Bash:

```sh
curl -fsSL https://raw.githubusercontent.com/7link-team/ferry/main/scripts/quickstart.sh | sh
```

Skrip ini mencipta direktori penggunaan `ferry/`, memulakan **Ferry + PostgreSQL + NATS JetStream + Redis**, menetapkan keluaran terkini dan menjana rahsia rawak. Setelah semakan kesihatan lulus, ia mencetak token persediaan.

Buka **http://localhost:4290** dan gunakan token tersebut untuk mencipta pentadbir super platform yang pertama. **Tiada akaun atau kata laluan lalai.**

Untuk domain, HTTPS, MySQL, sandaran dan naik taraf, lihat [panduan penggunaan Compose](docs/guides/compose-quickstart.md).

### Penggunaan ringan satu hos

Untuk menjalankan satu perkhidmatan sahaja, gunakan fail Compose dalam repositori ini. Ia menggunakan SQLite dan storan fail tempatan secara lalai:

```sh
git clone https://github.com/7link-team/ferry.git
cd ferry
docker compose up -d
docker compose exec ferry cat /data/setup-token
```

Buka **http://localhost:4290** untuk melengkapkan persediaan. Data disimpan dalam volum `ferry-data`; fungsi asas satu hos tidak memerlukan Redis mahupun NATS.

### Aplikasi desktop

Muat turun pemasang untuk platform anda daripada [Releases](https://github.com/7link-team/ferry/releases). Aplikasi desktop boleh memulakan pelayan terbina dalam atau menyambung ke pelayan Ferry jauh.

### Sambungkan hos pertama anda

Cipta ruang kerja, kemudian pilih **Runner Agent** atau **SSH** pada halaman Hos. Antara muka menjana arahan pemasangan Runner, sama ada sebagai perkhidmatan sistem atau untuk pengguna semasa; terminal dan tugas berjalan sebagai akaun yang menyambung.

## Konfigurasi

| Tetapan | Lalai / tujuan |
| --- | --- |
| `FERRY_DATA_DIR` | Direktori data; `/data` dalam bekas |
| `FERRY_DATABASE_URL` | Kosong untuk SQLite; MySQL 8+ dan PostgreSQL turut disokong |
| `FERRY_MASTER_KEY` | Kunci induk penyulitan 64 digit heks; jika tidak ditetapkan, `master.key` dijana dalam direktori data dan digunakan semula |
| `FERRY_MASTER_KEY_PREVIOUS` | Kunci induk terdahulu yang dipisahkan koma (pilihan), digunakan hanya untuk menyahsulit nilai yang ditulis sebelum putaran; permulaan gagal jika nilainya cacat |
| Tetapan platform → URL akses | URL awam utama dan domain akar pratonton (pilihan); konsol menerima sebarang IP atau domain yang boleh dicapai dan masih memerlukan log masuk serta kebenaran |
| `FERRY_TRUSTED_PROXIES` | CIDR proksi dipercayai, yang menentukan sama ada pengepala yang dimajukan dipercayai untuk IP log masuk dan rekod seumpamanya |
| `FERRY_GEOIP_URL_<NAME>` | Alamat muat turun anda sendiri untuk pangkalan data lokasi IP apabila alamat awam tidak dapat dicapai. `<NAME>` ialah `DBIP`, `IP2REGION_V4`, `IP2REGION_V6`, `GEOLITE2` atau `IP2LOCATION`; format arkib mesti sama dengan penyedia |
| `FERRY_REDIS_URL` | Sambungan Redis (pilihan), dipaparkan dalam pemantauan sistem |
| `FERRY_NATS_URL` | Senarai alamat NATS JetStream pilihan untuk komunikasi nod berbilang instans, dipisahkan dengan koma. Gunakan hanya `nats://` atau hanya `tls://` dan gunakan kelayakan yang sama pada setiap alamat. Kodkan koma dalam kata laluan sebagai `%2C`. |
| `FERRY_NATS_CA_FILE` | Himpunan CA PEM pilihan yang ditambahkan pada akar amanah sistem. Mewajibkan TLS untuk seluruh sambungan, termasuk pelayan yang ditemui secara automatik. |
| `FERRY_NATS_CERT_FILE` | Rantaian sijil klien PEM pilihan untuk TLS bersama. Tetapkan bersama `FERRY_NATS_KEY_FILE`. |
| `FERRY_NATS_KEY_FILE` | Kunci peribadi PEM untuk sijil klien. Tetapkan bersama `FERRY_NATS_CERT_FILE`. |
| `FERRY_DRAIN_SECONDS` | Lalai `0`. Bilangan saat instans terus memberi perkhidmatan selepas isyarat berhenti sementara pengimbang beban mengalihkan trafik; `/api/ready` memulangkan 503 dan tiada kerja latar baharu diambil. Tempoh ihsan henti kontena mesti melebihi nilai ini, masa untuk menamatkan tugas yang sedang berjalan dan 20 saat |

Storan fail dipilih dalam tetapan platform: **Fail tempatan (satu hos)** atau **S3 (satu hos atau kluster)**. Penggunaan berbilang instans memerlukan pangkalan data PostgreSQL atau MySQL yang dikongsi, kunci induk dan ruang nama kluster yang sama, direktori data berasingan bagi setiap instans, NATS JetStream dan storan fail yang dikongsi; jangan sekali-kali berkongsi fail SQLite merentas mesin. Proksi songsang mesti menyokong WebSocket.

Bukti kelayakan disimpan secara tersulit pada pelayan. **Jika kunci induk hilang, bukti kelayakan yang tersimpan dalam pangkalan data tidak dapat dinyahsulit**; simpan kunci itu bersama sandaran dan migrasi anda. Aplikasi OAuth, e-mel, pengesahan log masuk dan storan dikonfigurasikan dalam antara muka.

## Keserasian

- **Binaan dan aliran kerja nod**: diilhamkan oleh Actions, n8n dan alat seumpamanya; tidak semua Action pihak ketiga, nod n8n atau pemalam ComfyUI dijamin berfungsi. Lihat [contoh sambungan aliran kerja](examples/workflow-extensions/README.md).
- **Kotak pasir ungkapan**: disokong pada Windows dan Linux; Linux memerlukan pengasingan yang berfungsi, dan persekitaran yang melarang ruang nama pengguna tanpa keistimewaan akan enggan menjalankan ungkapan. Ungkapan dalam kotak pasir belum disokong pada macOS.
- **Pelaksanaan hos**: Windows menyokong tugas Actions mod hos; tugas imej bekas memerlukan Linux. Alat dan kebenaran yang tersedia bergantung pada apa yang dipasang pada hos sasaran.
- **Penggunaan**: Compose, Docker, systemd dan Swarm tersedia; Kubernetes / Helm belum lagi. Pemulihan semula memulihkan konfigurasi dan artifak yang disimpan oleh platform, bukan data volum aplikasi; memadam rekod aplikasi tidak menghentikan perkhidmatan jauh.

## Pembangunan

Memerlukan Rust stabil, Node.js 24 dan npm. Bina aset web dahulu, kemudian mulakan pelayan terbenam:

```sh
npm ci
npm run build
cargo build -p ferry-sandbox
cargo run -p ferry-server
```

Pelayan mendengar pada `127.0.0.1:4290` secara lalai. Dalam terminal lain, mulakan pelayan pembangunan bahagian hadapan:

```sh
npm run dev
```

Buka **http://localhost:5173**; permintaan `/api` diproksikan ke `4290`. Jalankan semakan:

```sh
cargo fmt --all -- --check
cargo check --workspace
cargo test --workspace
npm run typecheck
npm test
```

| Direktori | Kandungan |
| --- | --- |
| `src/app` | Komposisi halaman, penghalaan dan pendaftaran sumber |
| `src/features` | Modul ciri seperti hos, aliran kerja, repositori dan penggunaan |
| `src/shared` | UI, borang, jadual, API, tema dan bahasa yang dikongsi |
| `crates/server` | Pelayan HTTP, pangkalan data, migrasi dan aset web terbenam |
| `crates/runner` | Ejen hos dan pelaksanaan tugas |
| `crates/protocol` | Protokol yang dikongsi oleh pelayan dan Runner |
| `crates/sandbox` | Proses ungkapan terasing |
| `desktop` | Aplikasi desktop Tauri |

Kebergantungan bahagian hadapan mengalir `app → features → shared`. Untuk pembungkusan desktop, kitaran hayat Runner dan penerimaan berbilang pangkalan data, lihat dokumen di bawah.

## Dokumentasi

[Indeks dokumentasi](docs/README.md) menyenaraikan kategori, versi dan tarikh kemas kini. Banyak kandungan dokumen masih dalam bahasa Cina.

- [Reka bentuk produk dan teknikal](docs/architecture/platform-product-and-technical-design.md)
- [Penggunaan Compose, HTTPS, sandaran dan naik taraf](docs/guides/compose-quickstart.md)
- [Sambungan dan kebenaran repositori](docs/guides/repository-connections.md)
- [Penggunaan dan import / eksport data](docs/guides/deployments-and-transfers.md)
- [Matriks keupayaan aliran kerja](docs/reference/workflow-capability-matrix.md) · [Reka bentuk platform aliran kerja](docs/architecture/workflow-platform-v3.md)
- [Contoh sambungan aliran kerja](examples/workflow-extensions/README.md)
- [Pemasangan, operasi dan naik taraf Runner](docs/plans/t16-runner-lifecycle.md)
- [Kemas kini aplikasi desktop](docs/plans/t17-desktop-unattended-updates.md)
- [Rekod pelaksanaan dan penerimaan](docs/archive/implementation/t12-product-completion.md)

## Lesen

Ferry dilesenkan di bawah [PolyForm Noncommercial License 1.0.0](LICENSE.md). Anda boleh menggunakan, mengubah suai dan berkongsinya untuk tujuan bukan komersial: kegunaan peribadi, pembelajaran dan penyelidikan, serta kegunaan oleh badan kebajikan, institusi pendidikan, organisasi penyelidikan awam dan kerajaan. Sebarang kegunaan komersial memerlukan lesen komersial berasingan; sila hubungi penyelenggara melalui [Issues](https://github.com/7link-team/ferry/issues).

## Maklum balas dan sumbangan

Laporkan masalah atau cadangkan idea melalui [Issues](https://github.com/7link-team/ferry/issues). Sila sertakan versi, sistem pengendalian, kaedah penggunaan, langkah untuk menghasilkan semula dan log yang telah disunting maklumat sensitifnya; jalankan semakan berkaitan sebelum menghantar kod.
