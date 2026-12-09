//! The certificate behind an https:// check or a TLS port: read with its own
//! handshake that accepts any certificate, then judged here, so an expired or
//! untrusted certificate is reported by name and expiry is tracked even when
//! verification is off. A certificate that passes is reused for an hour.
use super::{Observation, Settings};
use serde::{Deserialize, Serialize};
use std::{sync::LazyLock, time::Duration};
use tokio_rustls::rustls::{
    RootCertStore,
    client::{verify_server_cert_signed_by_trust_anchor, verify_server_name},
    crypto::ring,
    pki_types::{CertificateDer, ServerName, UnixTime},
    server::ParsedCertificate,
};

const DAY_MS: i64 = 86_400_000;
/// A passing certificate is read again after this long, not on every probe.
pub(super) const REUSE_MS: i64 = 3_600_000;
const MAX_NAMES: usize = 50;

pub(super) static PUBLIC_ROOTS: LazyLock<RootCertStore> = LazyLock::new(|| RootCertStore {
    roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
});

/// What the check saw; `state` and `days_left` are re-judged on every probe.
#[derive(Clone, Default, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Certificate {
    pub subject: String,
    pub issuer: String,
    pub names: Vec<String>,
    pub not_before: i64,
    pub not_after: i64,
    pub trusted: bool,
    pub name_matches: bool,
    pub read_at: i64,
    pub days_left: i64,
    /// valid, warning, critical, expired, not-yet-valid, mismatch, untrusted.
    pub state: String,
}

/// Host, port and the name to verify, when this check talks TLS.
pub(super) fn target(kind: &str, settings: &Settings) -> Option<(String, u16, String)> {
    let url = match kind {
        "http" => reqwest::Url::parse(&settings.address).ok()?,
        "tcp" if settings.tls => {
            reqwest::Url::parse(&format!("tcp://{}", settings.address)).ok()?
        }
        _ => return None,
    };
    if kind == "http" && url.scheme() != "https" {
        return None;
    }
    let host = url.host_str()?.trim_matches(['[', ']']).to_owned();
    let port = url.port_or_known_default()?;
    let name = if kind == "tcp" && !settings.server_name.is_empty() {
        settings.server_name.clone()
    } else {
        host.clone()
    };
    Some((host, port, name))
}

pub(super) fn server_name(name: &str) -> Option<ServerName<'static>> {
    if let Ok(ip) = name.parse::<std::net::IpAddr>() {
        return Some(ServerName::IpAddress(ip.into()));
    }
    ServerName::try_from(name.to_owned()).ok()
}

/// Handshake once and read the leaf certificate. Trust is judged at a moment
/// inside the leaf's own validity, so an expired certificate from a trusted
/// issuer is reported as expired, not as untrusted.
pub(super) async fn read(
    host: &str,
    port: u16,
    name: &str,
    roots: &RootCertStore,
    now: i64,
) -> Result<Certificate, &'static str> {
    let name = server_name(name).ok_or("monitoring.addressInvalid")?;
    let tcp = tokio::net::TcpStream::connect((host, port))
        .await
        .map_err(|_| "monitoring.connectionFailed")?;
    let connector = tokio_rustls::TlsConnector::from(crate::holes::tls::UNVERIFIED.clone());
    let stream = connector
        .connect(name.clone(), tcp)
        .await
        .map_err(|_| "monitoring.certificateUnavailable")?;
    let chain = stream
        .get_ref()
        .1
        .peer_certificates()
        .filter(|chain| !chain.is_empty())
        .ok_or("monitoring.certificateUnavailable")?;
    let leaf: &CertificateDer<'_> = &chain[0];
    let mut certificate = parse(leaf).ok_or("monitoring.certificateUnavailable")?;
    let parsed =
        ParsedCertificate::try_from(leaf).map_err(|_| "monitoring.certificateUnavailable")?;
    certificate.name_matches = verify_server_name(&parsed, &name).is_ok();
    let at = now.clamp(
        certificate.not_before.min(certificate.not_after),
        certificate.not_after.max(certificate.not_before),
    );
    certificate.trusted = verify_server_cert_signed_by_trust_anchor(
        &parsed,
        roots,
        &chain[1..],
        UnixTime::since_unix_epoch(Duration::from_millis(at.max(0) as u64)),
        ring::default_provider()
            .signature_verification_algorithms
            .all,
    )
    .is_ok();
    certificate.read_at = now;
    Ok(certificate)
}

/// Judges the certificate at `now`: the failure reason, if any.
pub(super) fn judge(
    certificate: &mut Certificate,
    settings: &Settings,
    now: i64,
) -> Option<&'static str> {
    certificate.days_left = (certificate.not_after - now).div_euclid(DAY_MS);
    let (state, failure) = if now < certificate.not_before {
        ("not-yet-valid", Some("monitoring.certificateNotYetValid"))
    } else if now > certificate.not_after {
        ("expired", Some("monitoring.certificateExpired"))
    } else if settings.certificate_verify && !certificate.name_matches {
        ("mismatch", Some("monitoring.certificateMismatch"))
    } else if settings.certificate_verify && !certificate.trusted {
        ("untrusted", Some("monitoring.certificateUntrusted"))
    } else if certificate.days_left < i64::from(settings.certificate_critical_days) {
        ("critical", Some("monitoring.certificateExpiring"))
    } else if certificate.days_left < i64::from(settings.certificate_warning_days) {
        ("warning", None)
    } else {
        ("valid", None)
    };
    certificate.state = state.into();
    failure
}

/// Adds the certificate to a network observation. A failing certificate
/// marks the check down; one inside the warning window keeps it up with a
/// warning. `cached` is the certificate of the previous observation.
pub(super) async fn observe(
    mut observation: Observation,
    kind: &str,
    settings: &Settings,
    cached: Option<Certificate>,
    roots: &RootCertStore,
    now: i64,
) -> Observation {
    let Some((host, port, name)) = target(kind, settings) else {
        return observation;
    };
    // A verified HTTPS request fails on a bad certificate before it is read
    // here; read it then too, so the reason names the certificate.
    let refine = settings.certificate_verify
        && kind == "http"
        && observation.reason == "monitoring.connectionFailed";
    if observation.outcome != "up" && !refine {
        observation.certificate = cached;
        return observation;
    }
    let reusable = cached.clone().filter(|certificate| {
        now - certificate.read_at < REUSE_MS
            && now >= certificate.read_at
            && matches!(certificate.state.as_str(), "valid" | "warning")
    });
    let mut certificate = match reusable {
        Some(certificate) => certificate,
        None => {
            let read = tokio::time::timeout(
                Duration::from_secs(settings.timeout_seconds.into()),
                read(&host, port, &name, roots, now),
            )
            .await
            .unwrap_or(Err("monitoring.timeout"));
            match read {
                Ok(certificate) => certificate,
                Err(reason) => {
                    if observation.outcome == "up" {
                        observation.outcome = "down".into();
                        observation.reason = reason.into();
                    }
                    observation.certificate = cached;
                    return observation;
                }
            }
        }
    };
    let failure = judge(&mut certificate, settings, now);
    if let Some(reason) = failure {
        observation.outcome = "down".into();
        observation.reason = reason.into();
    } else if certificate.state == "warning" && observation.outcome == "up" {
        observation.reason = "monitoring.certificateWarning".into();
    }
    observation.certificate = Some(certificate);
    observation
}

// ------------------------------------------------------------------ DER

/// One DER element: tag, contents and what follows it.
fn element(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first, mut rest) = rest.split_first()?;
    let length = if first < 0x80 {
        usize::from(first)
    } else {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 || rest.len() < count {
            return None;
        }
        let length = rest[..count]
            .iter()
            .fold(0usize, |length, byte| length << 8 | usize::from(*byte));
        rest = &rest[count..];
        length
    };
    (rest.len() >= length).then(|| (tag, &rest[..length], &rest[length..]))
}

/// Subject, issuer, validity and alternative names of an X.509 certificate.
pub(super) fn parse(der: &[u8]) -> Option<Certificate> {
    let (0x30, certificate, _) = element(der)? else {
        return None;
    };
    let (0x30, mut tbs, _) = element(certificate)? else {
        return None;
    };
    if let Some((0xa0, _, rest)) = element(tbs) {
        tbs = rest;
    }
    let (_, _, rest) = element(tbs)?; // serial number
    let (_, _, rest) = element(rest)?; // signature algorithm
    let (0x30, issuer, rest) = element(rest)? else {
        return None;
    };
    let (0x30, validity, rest) = element(rest)? else {
        return None;
    };
    let (0x30, subject, rest) = element(rest)? else {
        return None;
    };
    let (_, _, mut rest) = element(rest)?; // public key
    let (before_tag, before, after) = element(validity)?;
    let (after_tag, after, _) = element(after)?;
    let mut names = Vec::new();
    while let Some((tag, contents, next)) = element(rest) {
        rest = next;
        if tag != 0xa3 {
            continue;
        }
        let (0x30, mut extensions, _) = element(contents)? else {
            return None;
        };
        while let Some((_, extension, next)) = element(extensions) {
            extensions = next;
            let Some((0x06, oid, mut value)) = element(extension) else {
                continue;
            };
            if oid != [0x55, 0x1d, 0x11] {
                continue;
            }
            if let Some((0x01, _, next)) = element(value) {
                value = next; // critical flag
            }
            let Some((0x04, value, _)) = element(value) else {
                continue;
            };
            let Some((0x30, mut list, _)) = element(value) else {
                continue;
            };
            while let Some((tag, name, next)) = element(list) {
                list = next;
                match (tag, name.len()) {
                    (0x82, _) => names.push(String::from_utf8_lossy(name).into_owned()),
                    (0x87, 4) => names.push(
                        std::net::Ipv4Addr::from(<[u8; 4]>::try_from(name).ok()?).to_string(),
                    ),
                    (0x87, 16) => names.push(
                        std::net::Ipv6Addr::from(<[u8; 16]>::try_from(name).ok()?).to_string(),
                    ),
                    _ => {}
                }
            }
        }
    }
    names.truncate(MAX_NAMES);
    Some(Certificate {
        subject: distinguished(subject),
        issuer: distinguished(issuer),
        names,
        not_before: time(before_tag, before)?,
        not_after: time(after_tag, after)?,
        ..Default::default()
    })
}

/// "CN=…, O=…" from a distinguished name; other attributes are left out.
fn distinguished(mut name: &[u8]) -> String {
    let mut parts = Vec::new();
    while let Some((_, set, next)) = element(name) {
        name = next;
        let mut set = set;
        while let Some((_, pair, next)) = element(set) {
            set = next;
            let Some((0x06, oid, value)) = element(pair) else {
                continue;
            };
            let label = match oid {
                [0x55, 0x04, 0x03] => "CN",
                [0x55, 0x04, 0x0a] => "O",
                _ => continue,
            };
            if let Some((_, value, _)) = element(value) {
                parts.push(format!(
                    "{label}={}",
                    String::from_utf8_lossy(value)
                        .chars()
                        .take(200)
                        .collect::<String>()
                ));
            }
        }
    }
    parts.join(", ")
}

/// UTCTime or GeneralizedTime (UTC, seconds precision) as epoch milliseconds.
fn time(tag: u8, value: &[u8]) -> Option<i64> {
    let text = std::str::from_utf8(value).ok()?.strip_suffix('Z')?;
    let (year, rest) = match tag {
        0x17 if text.len() == 12 => {
            let year: i32 = text[..2].parse().ok()?;
            (
                if year >= 50 { 1900 + year } else { 2000 + year },
                &text[2..],
            )
        }
        0x18 if text.len() == 14 => (text[..4].parse().ok()?, &text[4..]),
        _ => return None,
    };
    let field = |at: usize| rest.get(at..at + 2)?.parse::<u32>().ok();
    Some(
        chrono::NaiveDate::from_ymd_opt(year, field(0)?, field(2)?)?
            .and_hms_opt(field(4)?, field(6)?, field(8)?)?
            .and_utc()
            .timestamp_millis(),
    )
}
