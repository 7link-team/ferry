//! Becoming a member, from both sides. The joining host writes its key down
//! before it says anything, so that asking again after a lost answer or a
//! stop at any point is asking as the same host.

use super::{
    certificates::{Certificates, pinned, secret},
    channel::{Offer, Purpose},
    journal,
    node::{Arguments, Node, Store},
};
use anyhow::{Context, anyhow, bail, ensure};
use ferry_protocol::cluster::{
    Secret,
    certificates::{ANY_MEMBER, create_key, public_key, sign},
    members::{
        Challenge, Enrolled, Identity, Join, JoinAnswer, MemberRole, Members, Refused, SignedJoin,
        Welcome,
    },
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
};
use tokio_rustls::{TlsConnector, rustls::pki_types::ServerName};

pub(super) const DEFAULT_PORT: u16 = 7443;
const PENDING: &str = "join.json";
const FRAME: u32 = 256 * 1024;
/// The whole conversation; the server decides within one transaction.
const LIMIT: Duration = Duration::from_secs(30);
/// How often all addresses are tried when nobody could decide.
const ROUNDS: u32 = 3;

/// What a token says: which cluster, and that its operator agrees.
#[derive(Clone)]
pub(super) struct Token {
    pub(super) authority: String,
    pub(super) secret: Secret,
}

impl Token {
    pub(super) fn text(&self) -> String {
        format!("{}.{}", self.authority, self.secret.0)
    }

    pub(super) fn parse(text: &str) -> anyhow::Result<Self> {
        let valid = |part: &str| part.len() == 64 && part.bytes().all(|b| b.is_ascii_hexdigit());
        let (authority, secret) = text
            .trim()
            .split_once('.')
            .filter(|(authority, secret)| valid(authority) && valid(secret))
            .context("--token 不是有效的加入令牌")?;
        Ok(Self {
            authority: authority.to_ascii_lowercase(),
            secret: Secret(secret.to_owned()),
        })
    }
}

/// `10.0.0.1`, `10.0.0.1:7443`, `fd00::1` or `[fd00::1]:7443`.
pub(super) fn address(text: &str) -> Result<SocketAddr, String> {
    let text = text.trim();
    if let Ok(address) = text.parse::<SocketAddr>() {
        return Ok(address);
    }
    let bare = text
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(text);
    bare.parse::<IpAddr>()
        .map(|ip| SocketAddr::new(ip, DEFAULT_PORT))
        .map_err(|_| format!("不是 IP 地址，或 IP 加端口：{text}"))
}

pub(super) async fn write<T: Serialize>(
    stream: &mut (impl AsyncWrite + Unpin),
    value: &T,
) -> anyhow::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    stream.write_u32(bytes.len().try_into()?).await?;
    stream.write_all(&bytes).await?;
    stream.flush().await?;
    Ok(())
}

pub(super) async fn read<T: DeserializeOwned>(
    stream: &mut (impl AsyncRead + Unpin),
) -> anyhow::Result<T> {
    let length = stream.read_u32().await?;
    ensure!(length <= FRAME, "消息过长");
    let mut bytes = vec![0; length as usize];
    stream.read_exact(&mut bytes).await?;
    // The content may be a secret: say only that it is not understood.
    serde_json::from_slice(&bytes).map_err(|_| anyhow!("无法识别对方的消息"))
}

/// The member's side. Who may join is decided by the server; this host only
/// vouches for the nonce and adds what the server does not have.
pub(super) async fn answer(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    offer: &Offer,
) -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    super::upgrade::ensure_open(&offer.store.dir)?;
    let talking = async {
        let nonce = secret()?;
        let challenge = Challenge {
            nonce: nonce.clone(),
        };
        write(&mut stream, &challenge).await?;
        let signed: SignedJoin = read(&mut stream).await?;
        ensure!(signed.nonce == nonce, "对方回应了另一次提问");
        let answer = match offer.server.call::<_, JoinAnswer>("/join", &signed).await {
            Ok(JoinAnswer::Accepted(identity)) => {
                Enrolled::Welcome(Box::new(welcome(&offer.store, identity)?))
            }
            Ok(JoinAnswer::Refused(refused)) => Enrolled::Refused(refused),
            Err(error) => Enrolled::Unavailable {
                detail: format!("{error:#}"),
            },
        };
        write(&mut stream, &answer).await?;
        stream.shutdown().await?;
        anyhow::Ok(())
    };
    tokio::time::timeout(LIMIT, talking)
        .await
        .context("对方没有及时回应")?
}

fn welcome(store: &Store, identity: Identity) -> anyhow::Result<Welcome> {
    let node = store.get();
    Ok(Welcome {
        cluster_id: node.cluster_id.clone(),
        identity,
        ca: node.certificates.ca.clone(),
        master_key: Secret(node.master_key.clone()),
        previous_master_keys: node.previous_master_keys.into_iter().map(Secret).collect(),
        database_password: Secret(node.database_password.clone()),
        image: store.image()?.pinned,
        members: node.members.active,
    })
}

#[derive(Serialize, Deserialize)]
struct Pending {
    arguments: Arguments,
    authority: String,
    key: String,
    host_token: String,
    #[serde(default)]
    replace: Option<String>,
}

/// The same host as last time, if the operator still describes it the same.
fn pending(
    dir: &Path,
    arguments: &Arguments,
    token: &Token,
    replace: Option<String>,
) -> anyhow::Result<Pending> {
    match std::fs::read(dir.join(PENDING)) {
        Ok(bytes) => {
            let found: Pending = journal::decode(&bytes).context("加入记录无法读取")?;
            if found.arguments == *arguments
                && found.authority == token.authority
                && found.replace == replace
            {
                return Ok(found);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("加入记录无法读取"),
    }
    let pending = Pending {
        arguments: arguments.clone(),
        authority: token.authority.clone(),
        key: create_key()?,
        host_token: secret()?,
        replace,
    };
    journal::write_versioned(dir, PENDING, &pending)?;
    Ok(pending)
}

/// Of no more use once the host is a member.
pub(super) fn forget_pending(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(PENDING));
}

enum Outcome {
    Welcome(Box<Welcome>),
    /// Another address will not say anything else.
    Refused(Refused),
}

pub(super) async fn join(
    dir: &Path,
    arguments: &Arguments,
    binds: Vec<IpAddr>,
    addresses: &[SocketAddr],
    token: &Token,
    pause: Duration,
    replace: Option<String>,
) -> anyhow::Result<Arc<Store>> {
    let pending = pending(dir, arguments, token, replace)?;
    let mut errors = vec![];
    for round in 0..ROUNDS {
        if round > 0 {
            tokio::time::sleep(pause).await;
        }
        errors.clear();
        for address in addresses {
            let asking = tokio::time::timeout(LIMIT, ask(*address, &pending, token));
            match asking.await.unwrap_or_else(|_| Err(anyhow!("没有回应"))) {
                Ok(Outcome::Welcome(welcome)) => {
                    let store = settle(dir, &pending, binds, *welcome)?;
                    forget_pending(dir);
                    return Ok(store);
                }
                Ok(Outcome::Refused(refused)) => bail!(explain(&refused)),
                Err(error) => errors.push(format!("{address}：{error:#}")),
            }
        }
    }
    bail!("无法加入集群：{}", errors.join("；"))
}

async fn ask(address: SocketAddr, pending: &Pending, token: &Token) -> anyhow::Result<Outcome> {
    let connecting = async {
        let stream = TcpStream::connect(address).await?;
        // Nothing has been said yet, and nothing is unless this is the
        // cluster the token belongs to.
        let connector = TlsConnector::from(Arc::new(pinned(&token.authority)?));
        let name = ServerName::try_from(ANY_MEMBER)?;
        anyhow::Ok(connector.connect(name, stream).await?)
    };
    let mut stream = tokio::time::timeout(Duration::from_secs(5), connecting)
        .await
        .map_err(|_| anyhow!("没有回应"))??;
    debug_assert_eq!(
        stream.get_ref().1.alpn_protocol(),
        Some(Purpose::Enroll.name())
    );
    let Challenge { nonce } = read(&mut stream).await?;
    let clock = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let request = serde_json::to_string(&Join {
        token: token.secret.clone(),
        replace: pending.replace.clone(),
        clock: i64::try_from(clock)?,
        node: pending
            .arguments
            .applicant(public_key(&pending.key)?, &pending.host_token),
    })?;
    let signature = sign(&pending.key, &SignedJoin::message(&nonce, &request))?;
    let signed = SignedJoin {
        nonce,
        request: Secret(request),
        signature,
    };
    write(&mut stream, &signed).await?;
    match read(&mut stream).await? {
        Enrolled::Welcome(welcome) => Ok(Outcome::Welcome(welcome)),
        Enrolled::Refused(refused) => Ok(Outcome::Refused(refused)),
        Enrolled::Unavailable { detail } => bail!("集群暂时不能受理：{detail}"),
    }
}

/// In one durable write this host is a member, with all it needs to start.
fn settle(
    dir: &Path,
    pending: &Pending,
    binds: Vec<IpAddr>,
    welcome: Welcome,
) -> anyhow::Result<Arc<Store>> {
    let mut certificates = Certificates {
        ca: welcome.ca,
        ca_key: None,
        node: String::new(),
        node_key: pending.key.clone(),
        serial: String::new(),
        valid_until: 0,
    };
    ensure!(
        certificates.ca_fingerprint()? == pending.authority,
        "收到的集群证书与令牌不符"
    );
    certificates.accept(welcome.identity.issued)?;
    let node = Node {
        arguments: pending.arguments.clone(),
        joined_to_replace: pending.replace.clone(),
        binds,
        cluster_id: welcome.cluster_id,
        id: welcome.identity.id,
        role: MemberRole::Server,
        host_name: super::node::host_name(),
        image: welcome.image.clone(),
        pinned: welcome.image,
        master_key: welcome.master_key.0,
        previous_master_keys: welcome
            .previous_master_keys
            .into_iter()
            .map(|key| key.0)
            .collect(),
        compose: None,
        database_password: welcome.database_password.0,
        superuser_password: String::new(),
        setup_token: String::new(),
        host_token: pending.host_token.clone(),
        certificates,
        database: None,
        database_volume: None,
        data_volume: None,
        protection_intent: false,
        promotion: None,
        protected_record: None,
        raft_member: None,
        raft_retiring: None,
        #[cfg(target_os = "linux")]
        replicas: Default::default(),
        // Version 0: whatever the server has is newer.
        members: Members {
            active: welcome.members,
            ..Default::default()
        },
        address_change: None,
        address_recovery: None,
        removed: false,
    };
    Ok(Arc::new(Store::create(dir, node)?))
}

fn explain(refused: &Refused) -> String {
    match refused {
        Refused::UnknownToken => "集群不认识这个令牌，请重新生成".into(),
        Refused::ExpiredToken => "令牌已过期，请用 cluster token 重新生成".into(),
        Refused::UsedToken => "令牌已被另一台主机使用，请为本机重新生成".into(),
        Refused::ReplacementUnavailable => super::i18n::text("clusterReplacementCredential").into(),
        Refused::Removed => "本机曾用此令牌加入，之后已被移出；请重新生成令牌".into(),
        Refused::BadSignature => "集群无法核实本机的密钥".into(),
        Refused::Clock { ahead } => format!(
            "本机时钟比集群{} {} 秒，超过 30 秒，请先校准时间",
            if *ahead > 0 { "快" } else { "慢" },
            ahead.abs() / 1000
        ),
        Refused::AddressTaken { address } => format!("地址 {address} 已属于另一台成员主机"),
        Refused::Invalid { detail } => format!("集群不接受本机的信息：{detail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster::{
        entry::Upstream,
        node_tests::{arguments, prepared},
    };
    use axum::{Json, Router, routing::post};
    use ferry_protocol::cluster::{
        certificates::{Authority, issue, verify},
        members::INTERNAL,
    };
    use std::{
        collections::HashMap,
        sync::{
            Mutex,
            atomic::{AtomicU32, Ordering},
        },
    };
    use tokio::{net::TcpListener, sync::watch};

    #[test]
    fn addresses_are_read_with_and_without_a_port() {
        for (text, expected) in [
            ("10.0.0.1", "10.0.0.1:7443"),
            ("10.0.0.1:9000", "10.0.0.1:9000"),
            ("fd00::1", "[fd00::1]:7443"),
            ("[fd00::1]", "[fd00::1]:7443"),
            ("[fd00::1]:9000", "[fd00::1]:9000"),
        ] {
            assert_eq!(address(text), Ok(expected.parse().unwrap()), "{text}");
        }
        for text in [
            "",
            "host",
            "10.0.0.1:",
            "10.0.0.1:x",
            "[fd00::1",
            "https://10.0.0.1",
        ] {
            assert!(address(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_token_is_read_back_and_anything_else_refused() {
        let token = Token {
            authority: "ab".repeat(32),
            secret: Secret("cd".repeat(32)),
        };
        let back = Token::parse(&format!(" {}\n", token.text())).unwrap();
        assert_eq!(back.text(), token.text());
        for text in ["", ".", &"ab".repeat(64), &format!("{}.x", "ab".repeat(32))] {
            assert!(Token::parse(text).is_err(), "{text}");
        }
    }

    /// A member with a server that decides like the real one, as far as the
    /// joining host can tell, and keeps count.
    struct Lab {
        address: SocketAddr,
        token: Token,
        taken: Arc<Mutex<HashMap<String, Identity>>>,
        asked: Arc<AtomicU32>,
        _dir: tempfile::TempDir,
        _gate: watch::Sender<Option<SocketAddr>>,
    }

    async fn lab() -> Lab {
        let dir = tempfile::tempdir().unwrap();
        let store = prepared(dir.path()).await;
        store
            .update(|node| node.previous_master_keys = vec!["bc".repeat(32)])
            .unwrap();
        let own = store.get();
        let authority = Authority {
            certificate: own.certificates.ca.clone(),
            key: own.certificates.ca_key.clone().unwrap(),
        };
        let token = Token {
            authority: own.certificates.ca_fingerprint().unwrap(),
            secret: Secret(secret().unwrap()),
        };
        let taken: Arc<Mutex<HashMap<String, Identity>>> = Arc::default();
        let asked = Arc::new(AtomicU32::new(0));
        let decide = {
            let (taken, asked, token) = (taken.clone(), asked.clone(), token.clone());
            move |Json(signed): Json<SignedJoin>| async move {
                asked.fetch_add(1, Ordering::SeqCst);
                let join: Join = serde_json::from_str(&signed.request.0).unwrap();
                let key = join.node.public_key.clone();
                let message = SignedJoin::message(&signed.nonce, &signed.request.0);
                assert!(verify(&key, &message, &signed.signature));
                let mut taken = taken.lock().unwrap();
                Json(if join.token != token.secret {
                    JoinAnswer::Refused(Refused::UnknownToken)
                } else if let Some(known) = taken.get(&key) {
                    JoinAnswer::Accepted(known.clone())
                } else if !taken.is_empty() {
                    JoinAnswer::Refused(Refused::UsedToken)
                } else {
                    let names = join.node.place.private.iter().map(|ip| ip.to_string());
                    let cluster = &own.cluster_id;
                    let names = names.collect();
                    let issued = issue(cluster, &authority, &key, Some("7"), names, 1);
                    let identity = Identity {
                        id: "7".into(),
                        issued: issued.unwrap(),
                    };
                    taken.insert(key, identity.clone());
                    JoinAnswer::Accepted(identity)
                })
            }
        };
        let app = Router::new().route(&format!("{INTERNAL}/join"), post(decide));
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server_address = server.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(server, app).await });
        let (gate, database) = watch::channel(None);
        let server = Arc::new(Upstream::fixed(server_address, &store));
        let offer = Offer {
            server: server.clone(),
            local_server: server,
            store,
            database,
            #[cfg(target_os = "linux")]
            replicas: None,
            links: Arc::default(),
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(super::super::channel::serve(listener, Arc::new(offer)));
        Lab {
            address,
            token,
            taken,
            asked,
            _dir: dir,
            _gate: gate,
        }
    }

    async fn attempt(dir: &Path, addresses: &[SocketAddr], token: &Token) -> anyhow::Result<Node> {
        let given = arguments("--private-ip 10.0.0.2").unwrap();
        let pause = Duration::from_millis(1);
        let binds = vec!["10.0.0.2".parse().unwrap()];
        join(dir, &given, binds, addresses, token, pause, None)
            .await
            .map(|store| store.get())
    }

    /// Passes everything on, but ends the connection after so many bytes of
    /// the member's answers.
    async fn cutting(to: SocketAddr, after: usize) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((near, _)) = listener.accept().await {
                let far = TcpStream::connect(to).await.unwrap();
                tokio::spawn(async move {
                    let (mut near_read, mut near_write) = near.into_split();
                    let (far_read, mut far_write) = far.into_split();
                    let up = tokio::spawn(async move {
                        let _ = tokio::io::copy(&mut near_read, &mut far_write).await;
                        // The request has arrived whole; the answer is lost.
                        std::future::pending::<()>().await;
                    });
                    let mut limited = far_read.take(after as u64);
                    let _ = tokio::io::copy(&mut limited, &mut near_write).await;
                    let _ = near_write.shutdown().await;
                    up.abort();
                });
            }
        });
        address
    }

    #[tokio::test]
    async fn an_answer_lost_at_any_point_is_fetched_again_by_the_same_host() {
        let lab = lab().await;
        // What the member sends in one conversation, measured by not cutting.
        let mut lost = 0;
        for after in (0..12_000).step_by(300) {
            let dir = tempfile::tempdir().unwrap();
            lab.taken.lock().unwrap().clear();
            let through = cutting(lab.address, after).await;
            let first = attempt(dir.path(), &[through], &lab.token).await;
            let decided = !lab.taken.lock().unwrap().is_empty();
            if first.is_ok() {
                assert!(lost > 0, "some answers were lost after the decision");
                return;
            }
            lost += u32::from(decided);
            assert!(!dir.path().join("node.json").exists());
            assert!(dir.path().join(PENDING).exists());
            let node = attempt(dir.path(), &[lab.address], &lab.token)
                .await
                .unwrap();
            assert_eq!(node.id, "7");
            assert_eq!(
                lab.taken.lock().unwrap().len(),
                1,
                "one host, however often it asks"
            );
            assert!(!dir.path().join(PENDING).exists());
        }
        panic!("the conversation never got through");
    }

    #[tokio::test]
    async fn a_stop_before_or_after_the_answer_is_written_changes_nothing() {
        let lab = lab().await;
        let dir = tempfile::tempdir().unwrap();
        let given = arguments("--private-ip 10.0.0.2").unwrap();
        // Stopped with the key written and nothing said.
        let key = pending(dir.path(), &given, &lab.token, None).unwrap().key;
        assert_eq!(lab.asked.load(Ordering::SeqCst), 0);
        let kept = std::fs::read(dir.path().join(PENDING)).unwrap();
        let first = attempt(dir.path(), &[lab.address], &lab.token)
            .await
            .unwrap();
        assert_eq!(first.certificates.node_key, key);
        assert_eq!(first.role, MemberRole::Server);
        assert_eq!(first.previous_master_keys, ["bc".repeat(32)]);
        let image = Store::load(dir.path()).unwrap().unwrap().image().unwrap();
        let plan = first.plan("10.0.0.1".parse().unwrap(), &image, 1, false);
        assert_eq!(
            plan.roles[0].env["FERRY_MASTER_KEY_PREVIOUS_FILE"].0,
            "/etc/ferry/master.previous"
        );
        let previous = plan.roles[0]
            .files
            .iter()
            .find(|file| file.path == "/etc/ferry/master.previous")
            .unwrap();
        assert_eq!(previous.content.0, "bc".repeat(32));
        assert_eq!(previous.mode, 0o600);
        assert!(!plan.roles[0].env.contains_key("FERRY_MASTER_KEY_PREVIOUS"));
        // Stopped after the answer, before it was written.
        std::fs::remove_file(dir.path().join("node.json")).unwrap();
        std::fs::write(dir.path().join(PENDING), kept).unwrap();
        let second = attempt(dir.path(), &[lab.address], &lab.token)
            .await
            .unwrap();
        assert_eq!(second.certificates.serial, first.certificates.serial);
        assert_eq!(second.id, first.id);

        // Another host cannot use what this one has used.
        let other = tempfile::tempdir().unwrap();
        let error = attempt(other.path(), &[lab.address], &lab.token)
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("另一台主机"), "{error}");
        assert!(!other.path().join("node.json").exists());
    }

    #[tokio::test]
    async fn the_next_address_is_tried_and_an_impostor_learns_nothing() {
        let own = lab().await;
        let impostor = lab().await;
        let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let nobody = dead.local_addr().unwrap();
        drop(dead);
        let dir = tempfile::tempdir().unwrap();
        let error = attempt(dir.path(), &[nobody, impostor.address], &own.token).await;
        let error = error.err().unwrap().to_string();
        assert!(error.contains("不是令牌所属的集群"), "{error}");
        assert_eq!(impostor.asked.load(Ordering::SeqCst), 0);
        let addresses = [nobody, impostor.address, own.address];
        attempt(dir.path(), &addresses, &own.token).await.unwrap();
        assert_eq!(impostor.asked.load(Ordering::SeqCst), 0);
        assert_eq!(own.asked.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_refusal_is_final_and_said_in_words() {
        let lab = lab().await;
        let mut wrong = lab.token.clone();
        wrong.secret = Secret(secret().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let error = attempt(dir.path(), &[lab.address, lab.address], &wrong).await;
        assert!(error.err().unwrap().to_string().contains("不认识这个令牌"));
        assert_eq!(lab.asked.load(Ordering::SeqCst), 1, "asked once");
        let text = explain(&Refused::Clock { ahead: -45_000 });
        assert!(text.contains("慢 45 秒"), "{text}");
    }

    /// Without a certificate there is nothing on this port but joining.
    #[tokio::test]
    async fn a_stranger_gets_no_other_purpose() {
        let lab = lab().await;
        for purpose in Purpose::MEMBERS {
            let mut config = pinned(&lab.token.authority).unwrap();
            config.alpn_protocols = vec![purpose.name().to_vec()];
            let stream = TcpStream::connect(lab.address).await.unwrap();
            let name = ServerName::try_from(ANY_MEMBER).unwrap();
            let connected = TlsConnector::from(Arc::new(config))
                .connect(name, stream)
                .await;
            // In TLS 1.3 the refusal only arrives with the first read.
            if let Ok(mut stream) = connected {
                let mut answer = [0; 2];
                assert!(stream.read_exact(&mut answer).await.is_err(), "{purpose:?}");
            }
        }
    }
}
