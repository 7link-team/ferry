use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{net::SocketAddr, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpSocket},
    task::JoinHandle,
};
use tokio_rustls::{TlsAcceptor, rustls::pki_types::PrivatePkcs8KeyDer};

#[test]
fn parses_and_strips_credentials_from_nats_addresses() {
    let servers =
        Servers::parse(" TLS://user:pass%2Cword@one:4223, tls://user:pass%2cword@[::1] ").unwrap();
    assert!(servers.require_tls);
    assert_eq!(servers.username.as_deref(), Some("user"));
    assert_eq!(servers.password.as_deref(), Some("pass,word"));
    assert_eq!(servers.addresses[0].host(), "one");
    assert_eq!(servers.addresses[0].port(), 4223);
    assert_eq!(servers.addresses[1].host(), "::1");
    assert_eq!(servers.addresses[1].port(), 4222);
    for address in &servers.addresses {
        assert_eq!(address.username(), None);
        assert_eq!(address.password(), None);
    }
    let servers = Servers::parse("nats://token@localhost").unwrap();
    assert!(!servers.require_tls);
    assert_eq!(servers.username.as_deref(), Some("token"));
    assert_eq!(servers.password, None);
}

#[test]
fn rejects_invalid_nats_addresses_without_echoing_credentials() {
    for (url, expected) in [
        ("", "entry 1"),
        ("localhost:4222", "entry 1"),
        ("nats://", "entry 1"),
        ("nats://localhost,", "entry 2"),
        ("nats://localhost:abc", "entry 1"),
        ("wss://private-user:private-password@one", "entry 1"),
        ("nats://private-user:private-password@one?query", "entry 1"),
        ("nats://private-user:private-password@one,tls://two", "mix"),
        (
            "nats://private-user:private-password@one,nats://two",
            "identical",
        ),
        (
            "nats://user:private-password@one,nats://user:other@two",
            "identical",
        ),
        ("nats://private-user:private-password,word@one", "%2C"),
        ("nats://private-user:%FF@one", "UTF-8"),
    ] {
        let err = Servers::parse(url).err().expect("invalid NATS URL");
        let error = format!("{err:#}");
        assert!(error.contains(expected), "{error}");
        assert!(!error.contains("private-user"), "{error}");
        assert!(!error.contains("private-password"), "{error}");
    }
}

#[test]
fn identifies_plaintext_addresses_to_warn_about() {
    for host in ["10.0.0.8", "192.0.2.1", "2001:db8::1", "nats.example"] {
        assert!(warn_for_plaintext(host), "{host}");
    }
    for host in ["127.0.0.1", "::1", "::ffff:127.0.0.1", "localhost", "nats"] {
        assert!(!warn_for_plaintext(host), "{host}");
    }
}

#[tokio::test]
async fn requires_both_client_certificate_and_key() {
    let path = Path::new("unused.pem");
    for (cert, key) in [(Some(path), None), (None, Some(path))] {
        let err = connect(
            "nats://localhost",
            Settings {
                ca: None,
                cert,
                key,
                ..Default::default()
            },
        )
        .await
        .err()
        .expect("a partial TLS client identity is invalid");
        assert!(err.to_string().contains("must be set together"));
    }
}

// Reuse the monitoring fixtures. The leaf has an IP SAN for 127.0.0.1.
const CA: &[u8] = include_bytes!("../../monitoring/fixtures/ca.der");
const LEAF: &[u8] = include_bytes!("../../monitoring/fixtures/leaf.der");
const KEY: &[u8] = include_bytes!("../../monitoring/fixtures/leaf.key.der");
const WRONG_CA: &[u8] = include_bytes!("../../monitoring/fixtures/chain/root.der");

fn write_ca(path: &Path, der: &[u8]) {
    let pem = format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        STANDARD.encode(der)
    );
    std::fs::write(path, pem).unwrap();
}

async fn tls_listener(discovered: Vec<String>) -> (SocketAddr, JoinHandle<bool>) {
    let server = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![CertificateDer::from(LEAF.to_vec())],
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(KEY.to_vec())),
    )
    .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(server));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.unwrap();
        let info = serde_json::json!({
            "tls_required": true,
            "connect_urls": discovered,
        });
        tcp.write_all(format!("INFO {info}\r\n").as_bytes())
            .await
            .unwrap();
        let Ok(tls) = acceptor.accept(tcp).await else {
            return false;
        };
        let mut tls = BufReader::new(tls);
        let mut line = String::new();
        tls.read_line(&mut line).await.unwrap();
        let connect: serde_json::Value =
            serde_json::from_str(line.strip_prefix("CONNECT ").unwrap()).unwrap();
        assert_eq!(connect["user"], "user");
        assert_eq!(connect["pass"], "pass,word");
        line.clear();
        tls.read_line(&mut line).await.unwrap();
        assert_eq!(line, "PING\r\n");
        tls.write_all(b"PONG\r\n").await.unwrap();
        true
    });
    (address, task)
}

#[tokio::test]
async fn connects_with_private_ca_after_unreachable_first_address() {
    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("ca.pem");
    write_ca(&ca, CA);
    let (server, handshake) = tls_listener(Vec::new()).await;
    // Keep the port reserved without listening, so the first TCP attempt fails.
    let unreachable = TcpSocket::new_v4().unwrap();
    unreachable.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let first = unreachable.local_addr().unwrap();
    let url = format!("tls://user:pass%2Cword@{first},tls://user:pass%2Cword@{server}");
    let tls = Settings {
        ca: Some(&ca),
        ..Default::default()
    };
    let client = tokio::time::timeout(Duration::from_secs(5), connect(&url, tls))
        .await
        .unwrap()
        .unwrap();
    assert!(handshake.await.unwrap());
    drop(client);
}

#[tokio::test]
async fn refuses_tls_server_with_wrong_ca() {
    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("ca.pem");
    write_ca(&ca, WRONG_CA);
    let (server, handshake) = tls_listener(Vec::new()).await;
    let url = format!("tls://user:pass%2Cword@{server}");
    let tls = Settings {
        ca: Some(&ca),
        ..Default::default()
    };
    let err = tokio::time::timeout(Duration::from_secs(5), connect(&url, tls))
        .await
        .unwrap()
        .err()
        .expect("wrong CA must fail");
    assert!(
        err.to_string()
            .starts_with("cannot connect to cluster NATS")
    );
    assert!(!format!("{err:#}").contains("pass"));
    assert!(!handshake.await.unwrap());
}

async fn plaintext_listener() -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let plaintext = tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.unwrap();
        tcp.write_all(b"INFO {}\r\n").await.unwrap();
        // The first byte must start a TLS handshake record, never a NATS CONNECT.
        assert_eq!(tcp.read_u8().await.unwrap(), 0x16);
        tcp.write_all(b"-ERR 'TLS unavailable'\r\n").await.unwrap();
    });
    (address, plaintext)
}

#[tokio::test]
async fn ca_file_requires_tls_even_with_nats_scheme() {
    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("ca.pem");
    write_ca(&ca, CA);
    let (server, plaintext) = plaintext_listener().await;
    let url = format!("nats://user:pass%2Cword@{server}");
    let tls = Settings {
        ca: Some(&ca),
        ..Default::default()
    };
    let err = tokio::time::timeout(Duration::from_secs(5), connect(&url, tls))
        .await
        .unwrap()
        .err()
        .expect("plaintext server must fail");
    assert!(
        err.to_string()
            .starts_with("cannot connect to cluster NATS")
    );
    plaintext.await.unwrap();
}

#[tokio::test]
async fn configured_only_never_dials_a_discovered_server() {
    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("ca.pem");
    write_ca(&ca, CA);
    let discovered = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let other = discovered.local_addr().unwrap().to_string();
    let (seed, handshake) = tls_listener(vec![other]).await;
    let url = format!("tls://user:pass%2Cword@{seed}");
    let settings = Settings {
        ca: Some(&ca),
        configured_only: true,
        ..Default::default()
    };
    let client = connect(&url, settings).await.unwrap();
    assert!(handshake.await.unwrap());
    // The seed is gone now, so the client keeps looking for a server.
    let dialled = tokio::time::timeout(Duration::from_secs(3), discovered.accept()).await;
    assert!(
        dialled.is_err(),
        "dialled an address it was not configured with"
    );
    drop(client);
}

#[tokio::test]
async fn requires_tls_for_discovered_nats_addresses() {
    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("ca.pem");
    write_ca(&ca, CA);
    let (discovered, plaintext) = plaintext_listener().await;
    let websocket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_url = format!("ws://{}", websocket.local_addr().unwrap());
    let (seed, handshake) = tls_listener(vec![ws_url, discovered.to_string()]).await;
    let url = format!("tls://user:pass%2Cword@{seed}");
    let tls = Settings {
        ca: Some(&ca),
        ..Default::default()
    };
    let client = tokio::time::timeout(Duration::from_secs(5), connect(&url, tls))
        .await
        .unwrap()
        .unwrap();
    assert!(handshake.await.unwrap());
    // The seed closes after PONG. Skip the WebSocket address and require TLS
    // from the discovered TCP peer.
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            result = plaintext => result.unwrap(),
            _ = websocket.accept() => panic!("unexpected connection to a discovered WebSocket"),
        }
    })
    .await
    .unwrap();
    drop(client);
}
