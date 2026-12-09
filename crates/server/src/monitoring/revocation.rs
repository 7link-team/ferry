//! Whether the certificates a check reads have been revoked: the OCSP
//! response stapled in the handshake, then the OCSP responder and the CRL
//! named in each certificate. Responses and CRLs are accepted only when
//! signed by the certificate's issuer (or, for OCSP, by a responder the
//! issuer certified for OCSP signing) and still current. Fetches go through
//! the monitor's own HTTP client; a result is kept until its next update.
use super::certificate::{X509, element, encode, public_key, whole, x509};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio_rustls::rustls::{RootCertStore, crypto::ring, pki_types::CertificateDer};

const SKEW_MS: i64 = 300_000;
const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 86_400_000;
/// An undetermined status is retried after this long, not on every probe.
pub(super) const RETRY_MS: i64 = 900_000;
const OCSP_LIMIT: usize = 65_536;
const CRL_LIMIT: usize = 8 * 1024 * 1024;
/// The leaf and up to three intermediates.
const MAX_CHECKED: usize = 4;
const SHA1: [u8; 5] = [0x2b, 0x0e, 0x03, 0x02, 0x1a];
const SHA256: [u8; 9] = [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
const OCSP_BASIC: [u8; 9] = [0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01, 0x01];

#[derive(Clone, Default, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Revocation {
    /// good, revoked or unknown.
    pub status: String,
    /// ocsp-stapled, ocsp or crl; empty when undetermined.
    pub method: String,
    /// Why the status is unknown (a message key).
    pub reason: String,
    pub revoked_at: i64,
    /// RFC 5280 reason name, e.g. keyCompromise.
    pub revoked_reason: String,
    /// The revoked certificate, when it is not the leaf.
    pub subject: String,
    pub checked_at: i64,
    pub next_update: i64,
    /// Checked again after this.
    pub valid_until: i64,
}

/// A public key with the encoded name of the certificate that holds it.
#[derive(Clone, Debug)]
pub struct Key {
    /// AlgorithmIdentifier contents.
    pub algorithm: Vec<u8>,
    pub bits: Vec<u8>,
    pub name: Vec<u8>,
}

enum Status {
    Good { next: i64 },
    Revoked { at: i64, reason: String, next: i64 },
}

fn reason_name(code: u8) -> &'static str {
    match code {
        1 => "keyCompromise",
        2 => "cACompromise",
        3 => "affiliationChanged",
        4 => "superseded",
        5 => "cessationOfOperation",
        6 => "certificateHold",
        8 => "removeFromCRL",
        9 => "privilegeWithdrawn",
        10 => "aACompromise",
        _ => "unspecified",
    }
}

/// Whether `key` signed `message`, with any algorithm the TLS stack accepts
/// for that kind of key.
fn verify(key: &Key, message: &[u8], signature: &[u8]) -> bool {
    ring::default_provider()
        .signature_verification_algorithms
        .all
        .iter()
        .filter(|algorithm| algorithm.public_key_alg_id().as_ref() == key.algorithm.as_slice())
        .any(|algorithm| {
            algorithm
                .verify_signature(&key.bits, message, signature)
                .is_ok()
        })
}

/// The key of the certificate that issued `chain[index]`: the next one sent,
/// or a trusted root.
fn issuer_key(chain: &[X509<'_>], index: usize, roots: &RootCertStore) -> Option<Key> {
    let certificate = &chain[index];
    if let Some(next) = chain.get(index + 1)
        && next.subject_raw == certificate.issuer_raw
    {
        return Some(next.key.clone());
    }
    let anchor = roots
        .roots
        .iter()
        .find(|anchor| anchor.subject.as_ref() == certificate.issuer)?;
    let mut key = public_key(anchor.subject_public_key_info.as_ref())?;
    key.name = encode(0x30, anchor.subject.as_ref());
    Some(key)
}

fn digest(algorithm: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    let algorithm = match algorithm {
        a if a == SHA1 => &::ring::digest::SHA1_FOR_LEGACY_USE_ONLY,
        a if a == SHA256 => &::ring::digest::SHA256,
        _ => return None,
    };
    Some(::ring::digest::digest(algorithm, data).as_ref().to_vec())
}

/// An OCSP request (RFC 6960) for one certificate, identified with SHA-1 as
/// responders universally support.
pub(super) fn request(certificate: &X509<'_>, issuer: &Key) -> Vec<u8> {
    let mut algorithm = encode(0x06, &SHA1);
    algorithm.extend([0x05, 0x00]);
    let mut id = encode(0x30, &algorithm);
    id.extend(encode(
        0x04,
        &digest(&SHA1, &issuer.name).unwrap_or_default(),
    ));
    id.extend(encode(
        0x04,
        &digest(&SHA1, &issuer.bits).unwrap_or_default(),
    ));
    id.extend(encode(0x02, certificate.serial));
    let request = encode(0x30, &encode(0x30, &id));
    encode(0x30, &encode(0x30, &encode(0x30, &request)))
}

/// Whether an OCSP CertID (its contents) names this certificate of this issuer.
fn names(id: &[u8], certificate: &X509<'_>, issuer: &Key) -> bool {
    let check = || {
        let (0x30, algorithm, rest) = element(id)? else {
            return None;
        };
        let (0x06, oid, _) = element(algorithm)? else {
            return None;
        };
        let (0x04, name, rest) = element(rest)? else {
            return None;
        };
        let (0x04, key, rest) = element(rest)? else {
            return None;
        };
        let (0x02, serial, _) = element(rest)? else {
            return None;
        };
        Some(
            serial == certificate.serial
                && digest(oid, &issuer.name)? == name
                && digest(oid, &issuer.bits)? == key,
        )
    };
    check().unwrap_or(false)
}

fn current(this_update: i64, next_update: i64, now: i64) -> Result<(), &'static str> {
    if this_update > now + SKEW_MS {
        return Err("monitoring.revocationResponseInvalid");
    }
    if next_update != 0 && next_update < now - SKEW_MS {
        return Err("monitoring.revocationStale");
    }
    Ok(())
}

/// Reads an OCSP response for `certificate` (RFC 6960, basic responses).
fn ocsp(
    response: &[u8],
    certificate: &X509<'_>,
    issuer: &Key,
    now: i64,
) -> Result<Status, &'static str> {
    const INVALID: &str = "monitoring.revocationResponseInvalid";
    let parse = || -> Option<Result<Status, &'static str>> {
        let (0x30, body, _) = element(response)? else {
            return None;
        };
        let (0x0a, status, rest) = element(body)? else {
            return None;
        };
        if status != [0] {
            return Some(Err("monitoring.revocationResponderError"));
        }
        let (0xa0, bytes, _) = element(rest)? else {
            return None;
        };
        let (0x30, bytes, _) = element(bytes)? else {
            return None;
        };
        let (0x06, kind, rest) = element(bytes)? else {
            return None;
        };
        let (0x04, basic, _) = element(rest)? else {
            return None;
        };
        if kind != OCSP_BASIC {
            return None;
        }
        let (0x30, basic, _) = element(basic)? else {
            return None;
        };
        let (0x30, mut data, signed, rest) = whole(basic)? else {
            return None;
        };
        let (0x30, _, rest) = element(rest)? else {
            return None;
        };
        let (0x03, signature, rest) = element(rest)? else {
            return None;
        };
        let signature = super::certificate::bits(signature)?;
        // Signed by the issuer, or by a responder the issuer certified for it.
        let mut authentic = verify(issuer, signed, signature);
        if !authentic
            && let Some((0xa0, certificates, _)) = element(rest)
            && let Some((0x30, mut certificates, _)) = element(certificates)
        {
            while let Some((_, _, der, next)) = whole(certificates) {
                certificates = next;
                if let Some(responder) = x509(der)
                    && responder.issuer_raw == issuer.name.as_slice()
                    && responder.ocsp_signing
                    && responder.not_before <= now + SKEW_MS
                    && now - SKEW_MS <= responder.not_after
                    && verify(issuer, responder.tbs, responder.signature)
                    && verify(&responder.key, signed, signature)
                {
                    authentic = true;
                    break;
                }
            }
        }
        if !authentic {
            return Some(Err("monitoring.revocationSignatureInvalid"));
        }
        if let Some((0xa0, _, rest)) = element(data) {
            data = rest; // version
        }
        let (_, _, rest) = element(data)?; // responder id
        let (0x18, _, rest) = element(rest)? else {
            return None; // produced at
        };
        let (0x30, mut responses, _) = element(rest)? else {
            return None;
        };
        while let Some((0x30, single, next)) = element(responses) {
            responses = next;
            let (0x30, id, rest) = element(single)? else {
                return None;
            };
            if !names(id, certificate, issuer) {
                continue;
            }
            let (tag, status, rest) = element(rest)?;
            let (0x18, this_update, rest) = element(rest)? else {
                return None;
            };
            let this_update = super::certificate::time(0x18, this_update)?;
            let next_update = match element(rest) {
                Some((0xa0, next, _)) => {
                    let (0x18, next, _) = element(next)? else {
                        return None;
                    };
                    super::certificate::time(0x18, next)?
                }
                _ => 0,
            };
            if let Err(reason) = current(this_update, next_update, now) {
                return Some(Err(reason));
            }
            return Some(match tag {
                0x80 => Ok(Status::Good { next: next_update }),
                0xa1 => {
                    let (0x18, at, rest) = element(status)? else {
                        return None;
                    };
                    let code = match element(rest) {
                        Some((0xa0, reason, _)) => match element(reason) {
                            Some((0x0a, [code], _)) => *code,
                            _ => 0,
                        },
                        _ => 0,
                    };
                    Ok(Status::Revoked {
                        at: super::certificate::time(0x18, at)?,
                        reason: reason_name(code).into(),
                        next: next_update,
                    })
                }
                _ => Err("monitoring.revocationNotKnown"),
            });
        }
        None
    };
    parse().unwrap_or(Err(INVALID))
}

/// Reads a CRL issued by `issuer` for `certificate`.
fn crl(der: &[u8], certificate: &X509<'_>, issuer: &Key, now: i64) -> Result<Status, &'static str> {
    const INVALID: &str = "monitoring.revocationResponseInvalid";
    let (this_update, next_update) = (|| {
        let (0x30, list, _) = element(der)? else {
            return None;
        };
        let (0x30, mut tbs, signed, rest) = whole(list)? else {
            return None;
        };
        let (0x30, _, rest) = element(rest)? else {
            return None;
        };
        let (0x03, signature, _) = element(rest)? else {
            return None;
        };
        if !verify(issuer, signed, super::certificate::bits(signature)?) {
            return Some(Err("monitoring.revocationSignatureInvalid"));
        }
        if let Some((0x02, _, rest)) = element(tbs) {
            tbs = rest; // version
        }
        let (0x30, _, rest) = element(tbs)? else {
            return None;
        };
        let (0x30, _, name, rest) = whole(rest)? else {
            return None;
        };
        if name != certificate.issuer_raw {
            return Some(Err(INVALID));
        }
        let (tag, this_update, rest) = element(rest)?;
        let this_update = super::certificate::time(tag, this_update)?;
        let next_update = match element(rest) {
            Some((tag @ (0x17 | 0x18), next, _)) => super::certificate::time(tag, next)?,
            _ => 0,
        };
        Some(Ok((this_update, next_update)))
    })()
    .unwrap_or(Err(INVALID))?;
    current(this_update, next_update, now)?;
    let list = webpki::OwnedCertRevocationList::from_der(der).map_err(|_| INVALID)?;
    match webpki::CertRevocationList::from(list).find_serial(certificate.serial) {
        Ok(Some(revoked)) => Ok(Status::Revoked {
            at: i64::try_from(revoked.revocation_date.as_secs())
                .unwrap_or(i64::MAX / 1000)
                .saturating_mul(1000),
            reason: reason_name(revoked.reason_code.map_or(0, |code| code as u8)).into(),
            next: next_update,
        }),
        Ok(None) => Ok(Status::Good { next: next_update }),
        Err(_) => Err(INVALID),
    }
}

fn usable(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
}

/// A response body of at most `limit` bytes.
async fn fetch(
    request: reqwest::RequestBuilder,
    limit: usize,
    timeout: Duration,
) -> Result<Vec<u8>, &'static str> {
    use futures::StreamExt;
    const UNAVAILABLE: &str = "monitoring.revocationUnavailable";
    let read = async {
        let response = request.send().await.map_err(|_| UNAVAILABLE)?;
        if !response.status().is_success() {
            return Err(UNAVAILABLE);
        }
        if response
            .content_length()
            .is_some_and(|length| length > limit as u64)
        {
            return Err("monitoring.revocationTooLarge");
        }
        let mut stream = response.bytes_stream();
        let mut body = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| UNAVAILABLE)?;
            if body.len() + chunk.len() > limit {
                return Err("monitoring.revocationTooLarge");
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    };
    tokio::time::timeout(timeout, read)
        .await
        .unwrap_or(Err(UNAVAILABLE))
}

/// The status of one certificate and how it was learned.
async fn status(
    client: &reqwest::Client,
    certificate: &X509<'_>,
    issuer: &Key,
    stapled: &[u8],
    now: i64,
    timeout: Duration,
) -> Result<(Status, &'static str), &'static str> {
    // The first source's answer explains best why the status is unknown;
    // an unreachable source gives way to one that answered.
    let mut first: Option<&'static str> = None;
    let mut failed = |reason: &'static str| {
        if first.is_none_or(|first| first == "monitoring.revocationUnavailable") {
            first = Some(reason);
        }
    };
    if !stapled.is_empty() {
        match ocsp(stapled, certificate, issuer, now) {
            Ok(status) => return Ok((status, "ocsp-stapled")),
            Err(reason) => failed(reason),
        }
    }
    if let Some(url) = certificate.ocsp.iter().find(|url| usable(url)) {
        let request = client
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/ocsp-request")
            .body(request(certificate, issuer));
        match fetch(request, OCSP_LIMIT, timeout)
            .await
            .and_then(|body| ocsp(&body, certificate, issuer, now))
        {
            Ok(status) => return Ok((status, "ocsp")),
            Err(reason) => failed(reason),
        }
    }
    if let Some(url) = certificate.crl.iter().find(|url| usable(url)) {
        match fetch(client.get(url), CRL_LIMIT, timeout)
            .await
            .and_then(|body| crl(&body, certificate, issuer, now))
        {
            Ok(status) => return Ok((status, "crl")),
            Err(reason) => failed(reason),
        }
    }
    Err(first.unwrap_or("monitoring.revocationNoSource"))
}

fn until(now: i64, next_update: i64) -> i64 {
    if next_update > 0 {
        next_update.min(now + DAY_MS).max(now + SKEW_MS)
    } else {
        now + HOUR_MS
    }
}

/// The revocation status of a chain: revoked when any checked certificate
/// is, otherwise the leaf's own status.
pub(super) async fn check(
    client: &reqwest::Client,
    chain: &[CertificateDer<'static>],
    stapled: &[u8],
    roots: &RootCertStore,
    now: i64,
    timeout: Duration,
) -> Revocation {
    let unknown = |reason: &str| Revocation {
        status: "unknown".into(),
        reason: reason.into(),
        checked_at: now,
        valid_until: now + RETRY_MS,
        ..Default::default()
    };
    let work = async {
        let Some(parsed) = chain
            .iter()
            .map(|der| x509(der))
            .collect::<Option<Vec<_>>>()
        else {
            return unknown("monitoring.revocationResponseInvalid");
        };
        let mut leaf = Err("monitoring.revocationNoSource");
        for index in 0..parsed.len().min(MAX_CHECKED) {
            let certificate = &parsed[index];
            if index > 0 && certificate.subject_raw == certificate.issuer_raw {
                break;
            }
            let result = match issuer_key(&parsed, index, roots) {
                Some(issuer) => {
                    let stapled = if index == 0 { stapled } else { &[] };
                    status(client, certificate, &issuer, stapled, now, timeout).await
                }
                None => Err("monitoring.revocationIssuerMissing"),
            };
            match result {
                Ok((Status::Revoked { at, reason, next }, method)) => {
                    return Revocation {
                        status: "revoked".into(),
                        method: method.into(),
                        revoked_at: at,
                        revoked_reason: reason,
                        subject: if index == 0 {
                            String::new()
                        } else {
                            super::certificate::parse(chain[index].as_ref())
                                .map(|certificate| certificate.subject)
                                .unwrap_or_default()
                        },
                        checked_at: now,
                        next_update: next,
                        valid_until: until(now, next),
                        ..Default::default()
                    };
                }
                Ok((Status::Good { next }, method)) if index == 0 => leaf = Ok((next, method)),
                Err(reason) if index == 0 => leaf = Err(reason),
                _ => {}
            }
        }
        match leaf {
            Ok((next, method)) => Revocation {
                status: "good".into(),
                method: method.into(),
                checked_at: now,
                next_update: next,
                valid_until: until(now, next),
                ..Default::default()
            },
            Err(reason) => unknown(reason),
        }
    };
    tokio::time::timeout(timeout * 2, work)
        .await
        .unwrap_or_else(|_| unknown("monitoring.revocationUnavailable"))
}
