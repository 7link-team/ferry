//! The certificate behind an https:// check or a TLS port: read with its own
//! handshake that accepts any certificate, then judged here, so an expired or
//! untrusted certificate is reported by name and expiry is tracked even when
//! verification is off. The whole chain the server sends is judged, so an
//! intermediate that expires first drives the expiry. A passing certificate
//! is reused for an hour (and until its revocation status needs a refresh).
use super::{Observation, Settings, revocation};
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio_rustls::rustls::{
    self, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
    client::{
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        verify_server_cert_signed_by_trust_anchor, verify_server_name,
    },
    crypto::ring,
    pki_types::{CertificateDer, ServerName, UnixTime, pem::PemObject},
    server::ParsedCertificate,
};

const DAY_MS: i64 = 86_400_000;
/// A passing certificate is read again after this long, not on every probe.
pub(super) const REUSE_MS: i64 = 3_600_000;
const MAX_NAMES: usize = 50;
/// Intermediates beyond this are neither shown nor judged.
const MAX_CHAIN: usize = 6;
pub(super) const MAX_BUNDLE_BYTES: usize = 65_536;
const MAX_BUNDLE_CERTIFICATES: usize = 100;

pub(super) static PUBLIC_ROOTS: LazyLock<RootCertStore> = LazyLock::new(|| RootCertStore {
    roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
});

/// What the check saw; `state`, `days_left` and the chain's days are
/// re-judged on every probe.
#[derive(Clone, Default, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Certificate {
    pub subject: String,
    pub issuer: String,
    pub names: Vec<String>,
    pub serial: String,
    pub not_before: i64,
    pub not_after: i64,
    pub trusted: bool,
    pub name_matches: bool,
    pub read_at: i64,
    /// Days until the first certificate of the chain expires.
    pub days_left: i64,
    /// valid, warning, critical, expired, not-yet-valid, mismatch, untrusted,
    /// revoked, revocation-unknown.
    pub state: String,
    /// The leaf first, then each certificate the server sent after it.
    pub chain: Vec<Link>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revocation: Option<revocation::Revocation>,
}

#[derive(Clone, Default, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Link {
    pub subject: String,
    pub issuer: String,
    pub not_before: i64,
    pub not_after: i64,
    pub days_left: i64,
    /// A self-signed root sent by the server: shown, never judged.
    pub self_signed: bool,
    /// This certificate expires first and drives the expiry.
    pub expires_first: bool,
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

/// The certificates of a PEM CA bundle; each must be usable as a trust anchor.
pub(super) fn bundle(pem: &str) -> Result<Vec<CertificateDer<'static>>, (&'static str, usize)> {
    if pem.trim().is_empty() {
        return Ok(Vec::new());
    }
    if pem.len() > MAX_BUNDLE_BYTES {
        return Err(("monitoring.caBundleTooLarge", 0));
    }
    if pem.contains("PRIVATE KEY") {
        return Err(("monitoring.caBundlePrivateKey", 0));
    }
    let mut certificates = Vec::new();
    for (index, certificate) in CertificateDer::pem_slice_iter(pem.as_bytes()).enumerate() {
        let certificate =
            certificate.map_err(|_| ("monitoring.caBundleCertificateInvalid", index + 1))?;
        if webpki::anchor_from_trusted_cert(&certificate).is_err() {
            return Err(("monitoring.caBundleCertificateInvalid", index + 1));
        }
        certificates.push(certificate);
        if certificates.len() > MAX_BUNDLE_CERTIFICATES {
            return Err(("monitoring.caBundleTooLarge", 0));
        }
    }
    if certificates.is_empty() {
        return Err(("monitoring.caBundleInvalid", 0));
    }
    Ok(certificates)
}

/// The roots this check trusts: the public roots (unless it trusts only its
/// bundle) and its own CA bundle.
pub(super) fn roots(settings: &Settings, public: &RootCertStore) -> RootCertStore {
    let mut roots = if settings.ca_only {
        RootCertStore::empty()
    } else {
        public.clone()
    };
    for certificate in bundle(&settings.ca_bundle).unwrap_or_default() {
        let _ = roots.add(certificate);
    }
    roots
}

/// Accepts whatever certificate the server presents (it is judged after the
/// handshake) and keeps the OCSP response the server staples to it.
#[derive(Debug)]
struct Capture {
    accept: crate::holes::tls::AcceptAnyCertificate,
    stapled: Mutex<Vec<u8>>,
}
impl ServerCertVerifier for Capture {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if let Ok(mut stapled) = self.stapled.lock() {
            *stapled = ocsp_response.to_vec();
        }
        self.accept
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.accept.verify_tls12_signature(message, cert, dss)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.accept.verify_tls13_signature(message, cert, dss)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.accept.supported_verify_schemes()
    }
}

/// One handshake: the certificate as judged facts, the chain as sent and the
/// stapled OCSP response, if any.
pub(super) struct Handshake {
    pub certificate: Certificate,
    pub chain: Vec<CertificateDer<'static>>,
    pub stapled: Vec<u8>,
}

/// Handshake once and read the chain. Trust is judged at a moment inside the
/// chain's validity, so an expired certificate from a trusted issuer is
/// reported as expired, not as untrusted.
pub(super) async fn read(
    host: &str,
    port: u16,
    name: &str,
    roots: &RootCertStore,
    now: i64,
) -> Result<Handshake, &'static str> {
    let name = server_name(name).ok_or("monitoring.addressInvalid")?;
    let tcp = tokio::net::TcpStream::connect((host, port))
        .await
        .map_err(|_| "monitoring.connectionFailed")?;
    let provider = Arc::new(ring::default_provider());
    let capture = Arc::new(Capture {
        accept: crate::holes::tls::AcceptAnyCertificate(provider.clone()),
        stapled: Mutex::new(Vec::new()),
    });
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| "monitoring.certificateUnavailable")?
        .dangerous()
        .with_custom_certificate_verifier(capture.clone())
        .with_no_client_auth();
    let stream = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name.clone(), tcp)
        .await
        .map_err(|_| "monitoring.certificateUnavailable")?;
    let chain: Vec<CertificateDer<'static>> = stream
        .get_ref()
        .1
        .peer_certificates()
        .filter(|chain| !chain.is_empty())
        .ok_or("monitoring.certificateUnavailable")?
        .iter()
        .take(MAX_CHAIN + 1)
        .map(|certificate| certificate.clone().into_owned())
        .collect();
    let stapled = capture
        .stapled
        .lock()
        .map(|stapled| stapled.clone())
        .unwrap_or_default();
    let leaf = &chain[0];
    let mut certificate = parse(leaf).ok_or("monitoring.certificateUnavailable")?;
    for der in &chain {
        let link = x509(der).ok_or("monitoring.certificateUnavailable")?;
        certificate.chain.push(Link {
            subject: distinguished(link.subject),
            issuer: distinguished(link.issuer),
            not_before: link.not_before,
            not_after: link.not_after,
            self_signed: link.subject_raw == link.issuer_raw,
            ..Default::default()
        });
    }
    let parsed =
        ParsedCertificate::try_from(leaf).map_err(|_| "monitoring.certificateUnavailable")?;
    certificate.name_matches = verify_server_name(&parsed, &name).is_ok();
    let (from, until) = window(&certificate);
    let at = now.clamp(from.min(until), until.max(from));
    certificate.trusted = verify_server_cert_signed_by_trust_anchor(
        &parsed,
        roots,
        &chain[1..],
        unix(at),
        ring::default_provider()
            .signature_verification_algorithms
            .all,
    )
    .is_ok();
    certificate.read_at = now;
    Ok(Handshake {
        certificate,
        chain,
        stapled,
    })
}

pub(super) fn unix(ms: i64) -> UnixTime {
    UnixTime::since_unix_epoch(Duration::from_millis(ms.max(0) as u64))
}

/// When the whole chain is valid: the latest start and the earliest end of
/// the certificates that are judged (self-signed roots are not).
fn window(certificate: &Certificate) -> (i64, i64) {
    let judged = || {
        certificate
            .chain
            .iter()
            .enumerate()
            .filter(|(index, link)| *index == 0 || !link.self_signed)
            .map(|(_, link)| link)
    };
    let from = judged()
        .map(|link| link.not_before)
        .max()
        .unwrap_or(certificate.not_before)
        .max(certificate.not_before);
    let until = judged()
        .map(|link| link.not_after)
        .min()
        .unwrap_or(certificate.not_after)
        .min(certificate.not_after);
    (from, until)
}

/// Judges the certificate at `now`: the failure reason, if any.
pub(super) fn judge(
    certificate: &mut Certificate,
    settings: &Settings,
    now: i64,
) -> Option<&'static str> {
    let (from, until) = window(certificate);
    certificate.days_left = (until - now).div_euclid(DAY_MS);
    let mut first = None;
    for (index, link) in certificate.chain.iter_mut().enumerate() {
        link.days_left = (link.not_after - now).div_euclid(DAY_MS);
        link.expires_first = false;
        if (index == 0 || !link.self_signed) && first.is_none() && link.not_after == until {
            first = Some(index);
        }
    }
    if let Some(index) = first {
        certificate.chain[index].expires_first = true;
    }
    let by_intermediate = first.is_some_and(|index| index > 0) && until < certificate.not_after;
    let revocation = certificate
        .revocation
        .as_ref()
        .filter(|_| settings.revocation != "off");
    let (state, failure) = if now < from {
        ("not-yet-valid", Some("monitoring.certificateNotYetValid"))
    } else if now > until {
        if by_intermediate {
            ("expired", Some("monitoring.intermediateExpired"))
        } else {
            ("expired", Some("monitoring.certificateExpired"))
        }
    } else if settings.certificate_verify && !certificate.name_matches {
        ("mismatch", Some("monitoring.certificateMismatch"))
    } else if settings.certificate_verify && !certificate.trusted {
        ("untrusted", Some("monitoring.certificateUntrusted"))
    } else if revocation.is_some_and(|revocation| revocation.status == "revoked") {
        ("revoked", Some("monitoring.certificateRevoked"))
    } else if certificate.days_left < i64::from(settings.certificate_critical_days) {
        if by_intermediate {
            ("critical", Some("monitoring.intermediateExpiring"))
        } else {
            ("critical", Some("monitoring.certificateExpiring"))
        }
    } else if settings.revocation == "hard"
        && revocation.is_some_and(|revocation| revocation.status == "unknown")
    {
        ("revocation-unknown", Some("monitoring.revocationUnknown"))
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
/// warning. `cached` is the certificate of the previous observation;
/// revocation sources are fetched through `client`, the monitor's egress.
#[allow(clippy::too_many_arguments)]
pub(super) async fn observe(
    mut observation: Observation,
    kind: &str,
    settings: &Settings,
    cached: Option<Certificate>,
    public: &RootCertStore,
    client: &reqwest::Client,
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
    let revocation_on = settings.revocation != "off";
    let reusable = cached.clone().filter(|certificate| {
        now - certificate.read_at < REUSE_MS
            && now >= certificate.read_at
            && matches!(certificate.state.as_str(), "valid" | "warning")
            && (!revocation_on
                || certificate
                    .revocation
                    .as_ref()
                    .is_some_and(|revocation| now < revocation.valid_until))
    });
    let timeout = Duration::from_secs(settings.timeout_seconds.into());
    let mut certificate = match reusable {
        Some(certificate) => certificate,
        None => {
            let roots = roots(settings, public);
            let read = tokio::time::timeout(timeout, read(&host, port, &name, &roots, now))
                .await
                .unwrap_or(Err("monitoring.timeout"));
            match read {
                Ok(handshake) => {
                    let mut certificate = handshake.certificate;
                    if revocation_on {
                        // A status still fresh for this very certificate is kept.
                        let previous = cached
                            .as_ref()
                            .filter(|previous| previous.serial == certificate.serial)
                            .and_then(|previous| previous.revocation.clone())
                            .filter(|revocation| now < revocation.valid_until);
                        certificate.revocation = Some(match previous {
                            Some(revocation) => revocation,
                            None => {
                                revocation::check(
                                    client,
                                    &handshake.chain,
                                    &handshake.stapled,
                                    &roots,
                                    now,
                                    timeout,
                                )
                                .await
                            }
                        });
                    }
                    certificate
                }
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
    if !revocation_on {
        certificate.revocation = None;
    }
    let failure = judge(&mut certificate, settings, now);
    if let Some(reason) = failure {
        observation.outcome = "down".into();
        observation.reason = reason.into();
    } else if observation.outcome == "up" {
        if certificate.state == "warning" {
            observation.reason = if certificate
                .chain
                .iter()
                .skip(1)
                .any(|link| link.expires_first)
            {
                "monitoring.intermediateWarning".into()
            } else {
                "monitoring.certificateWarning".into()
            };
        } else if certificate
            .revocation
            .as_ref()
            .is_some_and(|revocation| revocation.status == "unknown")
        {
            observation.reason = "monitoring.revocationUnknown".into();
        }
    }
    observation.certificate = Some(certificate);
    observation
}

// ------------------------------------------------------------------ DER

/// One DER element: tag, contents and what follows it.
pub(super) fn element(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (tag, contents, _, rest) = whole(input)?;
    Some((tag, contents, rest))
}

/// One DER element with its own encoding: tag, contents, the whole element
/// and what follows it.
pub(super) fn whole(input: &[u8]) -> Option<(u8, &[u8], &[u8], &[u8])> {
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
    if rest.len() < length {
        return None;
    }
    let header = input.len() - rest.len();
    Some((
        tag,
        &rest[..length],
        &input[..header + length],
        &rest[length..],
    ))
}

/// A DER element from its tag and contents.
pub(super) fn encode(tag: u8, contents: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let length = contents.len();
    if length < 0x80 {
        out.push(length as u8);
    } else {
        let bytes: Vec<u8> = length
            .to_be_bytes()
            .into_iter()
            .skip_while(|byte| *byte == 0)
            .collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
    out.extend_from_slice(contents);
    out
}

/// The parts of an X.509 certificate the checks use.
pub(super) struct X509<'a> {
    /// The signed part, as encoded.
    pub tbs: &'a [u8],
    pub signature: &'a [u8],
    pub serial: &'a [u8],
    /// Distinguished names: contents, and the whole element (for hashing and
    /// comparing).
    pub issuer: &'a [u8],
    pub issuer_raw: &'a [u8],
    pub subject: &'a [u8],
    pub subject_raw: &'a [u8],
    pub key: revocation::Key,
    pub not_before: i64,
    pub not_after: i64,
    pub names: Vec<String>,
    pub ocsp: Vec<String>,
    pub crl: Vec<String>,
    /// Extended key usage includes OCSP signing.
    pub ocsp_signing: bool,
}

/// A BIT STRING's bits (DER: no unused bits).
pub(super) fn bits(contents: &[u8]) -> Option<&[u8]> {
    match contents.split_first()? {
        (0, bits) => Some(bits),
        _ => None,
    }
}

/// The algorithm and key bits of a SubjectPublicKeyInfo's contents.
pub(super) fn public_key(spki: &[u8]) -> Option<revocation::Key> {
    let (0x30, algorithm, rest) = element(spki)? else {
        return None;
    };
    let (0x03, key, _) = element(rest)? else {
        return None;
    };
    Some(revocation::Key {
        algorithm: algorithm.to_vec(),
        bits: bits(key)?.to_vec(),
        name: Vec::new(),
    })
}

/// URIs among GeneralNames (tag [6]).
fn uris(mut names: &[u8], out: &mut Vec<String>) {
    while let Some((tag, name, next)) = element(names) {
        names = next;
        if tag == 0x86 {
            out.push(String::from_utf8_lossy(name).into_owned());
        }
    }
}

pub(super) fn x509(der: &[u8]) -> Option<X509<'_>> {
    let (0x30, certificate, _) = element(der)? else {
        return None;
    };
    let (0x30, mut tbs, tbs_raw, rest) = whole(certificate)? else {
        return None;
    };
    let (_, _, rest) = element(rest)?; // signature algorithm
    let (0x03, signature, _) = element(rest)? else {
        return None;
    };
    if let Some((0xa0, _, rest)) = element(tbs) {
        tbs = rest;
    }
    let (0x02, serial, rest) = element(tbs)? else {
        return None;
    };
    let (_, _, rest) = element(rest)?; // signature algorithm
    let (0x30, issuer, issuer_raw, rest) = whole(rest)? else {
        return None;
    };
    let (0x30, validity, rest) = element(rest)? else {
        return None;
    };
    let (0x30, subject, subject_raw, rest) = whole(rest)? else {
        return None;
    };
    let (0x30, spki, mut rest) = element(rest)? else {
        return None;
    };
    let (before_tag, before, after) = element(validity)?;
    let (after_tag, after, _) = element(after)?;
    let mut names = Vec::new();
    let (mut ocsp, mut crl, mut ocsp_signing) = (Vec::new(), Vec::new(), false);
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
            if let Some((0x01, _, next)) = element(value) {
                value = next; // critical flag
            }
            let Some((0x04, value, _)) = element(value) else {
                continue;
            };
            let Some((0x30, mut list, _)) = element(value) else {
                continue;
            };
            match oid {
                // subjectAltName
                [0x55, 0x1d, 0x11] => {
                    while let Some((tag, name, next)) = element(list) {
                        list = next;
                        match (tag, name.len()) {
                            (0x82, _) => names.push(String::from_utf8_lossy(name).into_owned()),
                            (0x87, 4) => names.push(
                                std::net::Ipv4Addr::from(<[u8; 4]>::try_from(name).ok()?)
                                    .to_string(),
                            ),
                            (0x87, 16) => names.push(
                                std::net::Ipv6Addr::from(<[u8; 16]>::try_from(name).ok()?)
                                    .to_string(),
                            ),
                            _ => {}
                        }
                    }
                }
                // cRLDistributionPoints: [0] distributionPoint → [0] fullName
                [0x55, 0x1d, 0x1f] => {
                    while let Some((_, point, next)) = element(list) {
                        list = next;
                        if let Some((0xa0, name, _)) = element(point)
                            && let Some((0xa0, full, _)) = element(name)
                        {
                            uris(full, &mut crl);
                        }
                    }
                }
                // authorityInfoAccess: id-ad-ocsp
                [0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x01, 0x01] => {
                    while let Some((_, access, next)) = element(list) {
                        list = next;
                        if let Some((0x06, method, location)) = element(access)
                            && method == [0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01]
                        {
                            uris(location, &mut ocsp);
                        }
                    }
                }
                // extKeyUsage: id-kp-OCSPSigning
                [0x55, 0x1d, 0x25] => {
                    while let Some((0x06, purpose, next)) = element(list) {
                        list = next;
                        ocsp_signing |= purpose == [0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x09];
                    }
                }
                _ => {}
            }
        }
    }
    names.truncate(MAX_NAMES);
    let mut key = public_key(spki)?;
    key.name = subject_raw.to_vec();
    Some(X509 {
        tbs: tbs_raw,
        signature: bits(signature)?,
        serial,
        issuer,
        issuer_raw,
        subject,
        subject_raw,
        key,
        not_before: time(before_tag, before)?,
        not_after: time(after_tag, after)?,
        names,
        ocsp,
        crl,
        ocsp_signing,
    })
}

/// Subject, issuer, validity and alternative names of an X.509 certificate.
pub(super) fn parse(der: &[u8]) -> Option<Certificate> {
    let certificate = x509(der)?;
    Some(Certificate {
        subject: distinguished(certificate.subject),
        issuer: distinguished(certificate.issuer),
        serial: certificate
            .serial
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        not_before: certificate.not_before,
        not_after: certificate.not_after,
        names: certificate.names,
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

/// UTCTime or GeneralizedTime (UTC; fractions of a second are dropped) as
/// epoch milliseconds.
pub(super) fn time(tag: u8, value: &[u8]) -> Option<i64> {
    let text = std::str::from_utf8(value).ok()?.strip_suffix('Z')?;
    let text = text.split_once('.').map_or(text, |(whole, _)| whole);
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
