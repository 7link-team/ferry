//! The cluster's authority and its members' certificates. Shared because both
//! sides issue them: the server when a host joins or renews, and the node
//! program for the first host and when the whole cluster has been away.

use super::members::Issued;
use anyhow::{Context, anyhow, ensure};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, PKCS_ECDSA_P256_SHA256, PKCS_ECDSA_P384_SHA384, PublicKeyData, SerialNumber,
    SignatureAlgorithm, SigningKey,
};
use ring::{
    rand::{SecureRandom, SystemRandom},
    signature::{
        ECDSA_P256_SHA256_ASN1, ECDSA_P256_SHA256_FIXED_SIGNING, ECDSA_P384_SHA384_ASN1,
        EcdsaKeyPair, UnparsedPublicKey,
    },
};
use sha2::{Digest, Sha256};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
pub const NODE_DAYS: u32 = 365;
/// In every node's certificate: any member, for those who do not know which.
pub const ANY_MEMBER: &str = "member.ferry.internal";

/// In exactly one node's certificate. Membership is judged by it, so that a
/// renewed certificate needs no announcement.
pub fn node_name(id: &str) -> String {
    format!("node-{id}.ferry.internal")
}

/// PEM text.
#[derive(Clone)]
pub struct Authority {
    pub certificate: String,
    pub key: String,
}

struct PublicKey(Vec<u8>);

impl PublicKeyData for PublicKey {
    fn der_bytes(&self) -> &[u8] {
        &self.0
    }
    fn algorithm(&self) -> &'static SignatureAlgorithm {
        &PKCS_ECDSA_P256_SHA256
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> anyhow::Result<Vec<u8>> {
    ensure!(
        text.len().is_multiple_of(2) && text.bytes().all(|b| b.is_ascii_hexdigit()),
        "not hexadecimal"
    );
    let pair = |at| u8::from_str_radix(&text[at..at + 2], 16).map_err(Into::into);
    (0..text.len()).step_by(2).map(pair).collect()
}

fn random<const N: usize>() -> anyhow::Result<[u8; N]> {
    let mut bytes = [0; N];
    let filled = SystemRandom::new().fill(&mut bytes);
    filled.map_err(|_| anyhow!("the system gives no random numbers"))?;
    Ok(bytes)
}

/// 256 random bits as hexadecimal text: a key, a token or a nonce.
pub fn secret() -> anyhow::Result<String> {
    Ok(hex(&random::<32>()?))
}

fn params(names: Vec<String>, common_name: &str, days: u32) -> anyhow::Result<CertificateParams> {
    let mut params = CertificateParams::new(names)?;
    params
        .distinguished_name
        .push(DnType::CommonName, common_name);
    let now = SystemTime::now();
    // Another host's clock may be a little behind.
    params.not_before = (now - DAY).into();
    params.not_after = (now + days * DAY).into();
    Ok(params)
}

fn authority_params(cluster_id: &str) -> anyhow::Result<CertificateParams> {
    let mut params = params(vec![], &format!("Ferry cluster {cluster_id}"), 3650)?;
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    Ok(params)
}

pub fn create_authority(cluster_id: &str) -> anyhow::Result<Authority> {
    let key = KeyPair::generate()?;
    let certificate = authority_params(cluster_id)?.self_signed(&key)?;
    Ok(Authority {
        certificate: certificate.pem(),
        key: key.serialize_pem(),
    })
}

/// A new private key as PEM.
pub fn create_key() -> anyhow::Result<String> {
    Ok(KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?.serialize_pem())
}

/// An ACME CSR contains the requested DNS name in subjectAltName.
pub fn domain_csr(domain: &str) -> anyhow::Result<(String, Vec<u8>)> {
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
    let params = CertificateParams::new(vec![domain.to_owned()])?;
    let csr = params.serialize_request(&key)?;
    Ok((key.serialize_pem(), csr.der().to_vec()))
}

/// JOSE ES256 uses fixed-width R and S rather than the ASN.1 signature used by members.
pub fn sign_es256(key: &str, message: &[u8]) -> anyhow::Result<Vec<u8>> {
    let key = KeyPair::from_pem(key)?;
    let rng = SystemRandom::new();
    let key =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, key.serialized_der(), &rng)
            .map_err(|_| anyhow!("invalid ACME account key"))?;
    Ok(key
        .sign(&rng, message)
        .map_err(|_| anyhow!("ACME account signing failed"))?
        .as_ref()
        .to_vec())
}

pub fn p256_coordinates(key: &str) -> anyhow::Result<([u8; 32], [u8; 32])> {
    let pair = KeyPair::from_pem(key)?;
    let point = pair.public_key_raw();
    ensure!(point.len() == 65 && point[0] == 4, "invalid P-256 key");
    Ok((point[1..33].try_into()?, point[33..65].try_into()?))
}

pub fn public_key(key: &str) -> anyhow::Result<String> {
    Ok(hex(KeyPair::from_pem(key)?.public_key_raw()))
}

pub fn matches_public_key(spki: &[u8], registered: &str) -> bool {
    unhex(registered).is_ok_and(|point| PublicKey(point).subject_public_key_info() == spki)
}

pub fn sign(key: &str, message: &[u8]) -> anyhow::Result<String> {
    Ok(hex(&SigningKey::sign(&KeyPair::from_pem(key)?, message)?))
}

pub fn verify(public_key: &str, message: &[u8], signature: &str) -> bool {
    let (Ok(key), Ok(signature)) = (unhex(public_key), unhex(signature)) else {
        return false;
    };
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, key)
        .verify(message, &signature)
        .is_ok()
}

/// The cluster CA can be P-256 or P-384 depending on when it was created.
pub fn verify_authority_signature(
    key: &str,
    message: &[u8],
    signature: &str,
) -> anyhow::Result<bool> {
    let key = KeyPair::from_pem(key)?;
    let algorithm = if key.algorithm() == &PKCS_ECDSA_P256_SHA256 {
        &ECDSA_P256_SHA256_ASN1
    } else if key.algorithm() == &PKCS_ECDSA_P384_SHA384 {
        &ECDSA_P384_SHA384_ASN1
    } else {
        return Err(anyhow!("unsupported cluster authority"));
    };
    let Ok(signature) = unhex(signature) else {
        return Ok(false);
    };
    Ok(UnparsedPublicKey::new(algorithm, key.public_key_raw())
        .verify(message, &signature)
        .is_ok())
}

/// `names` are the addresses and domains under which the host is reached;
/// `id` is known once it is a member.
pub fn issue(
    cluster_id: &str,
    authority: &Authority,
    public_key: &str,
    id: Option<&str>,
    names: Vec<String>,
    days: u32,
) -> anyhow::Result<Issued> {
    let point = unhex(public_key)?;
    ensure!(
        point.len() == 65 && point[0] == 4,
        "the public key is not an uncompressed P-256 point"
    );
    let names = names
        .into_iter()
        .chain([ANY_MEMBER.to_owned()])
        .chain(id.map(node_name))
        .collect();
    let mut node = params(names, "Ferry node", days)?;
    node.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    node.extended_key_usages = vec![
        ExtendedKeyUsagePurpose::ServerAuth,
        ExtendedKeyUsagePurpose::ClientAuth,
    ];
    node.use_authority_key_identifier_extension = true;
    let mut serial = random::<16>()?;
    // Positive and of full length, so that its text is the same everywhere.
    serial[0] = serial[0] & 0x7f | 0x40;
    node.serial_number = Some(SerialNumber::from_slice(&serial));
    let until = SystemTime::now() + days * DAY;
    // The issuer is rebuilt rather than read back: name and key identify it.
    let issuer = authority_params(cluster_id)?;
    let key = KeyPair::from_pem(&authority.key).context("the authority's key is unreadable")?;
    let certificate = node.signed_by(&PublicKey(point), &Issuer::from_params(&issuer, &key))?;
    Ok(Issued {
        certificate: certificate.pem(),
        serial: hex(&serial),
        valid_until: i64::try_from(until.duration_since(UNIX_EPOCH)?.as_millis())?,
    })
}

/// SHA-256 of a certificate's bytes.
pub fn fingerprint(der: &[u8]) -> String {
    hex(&Sha256::digest(der))
}

/// The serial number out of a certificate's bytes: the first number after the
/// version, two levels down.
pub fn serial(der: &[u8]) -> Option<String> {
    fn enter(der: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
        let (&found, rest) = der.split_first()?;
        let (&first, mut rest) = rest.split_first()?;
        let mut length = usize::from(first);
        if first & 0x80 != 0 {
            let count = usize::from(first & 0x7f);
            if count == 0 || count > 4 {
                return None;
            }
            length = 0;
            for byte in rest.get(..count)? {
                length = length << 8 | usize::from(*byte);
            }
            rest = &rest[count..];
        }
        (found == tag && rest.len() >= length).then(|| rest.split_at(length))
    }
    let (certificate, _) = enter(der, 0x30)?;
    let (body, _) = enter(certificate, 0x30)?;
    let body = match enter(body, 0xa0) {
        Some((_, after_version)) => after_version,
        None => body,
    };
    Some(hex(enter(body, 0x02)?.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_holds_for_its_message_and_key_only() {
        let (key, other) = (create_key().unwrap(), create_key().unwrap());
        let public = public_key(&key).unwrap();
        let signature = sign(&key, b"nonce and request").unwrap();
        assert!(verify(&public, b"nonce and request", &signature));
        assert!(!verify(&public, b"another nonce", &signature));
        assert!(!verify(
            &public_key(&other).unwrap(),
            b"nonce and request",
            &signature
        ));
        assert!(!verify("zz", b"nonce and request", &signature));
        assert!(!verify(&public, b"nonce and request", "é1"));
    }

    #[test]
    fn offline_recovery_verifies_with_the_clusters_own_authority() {
        let other = create_authority("other").unwrap();
        for algorithm in [&PKCS_ECDSA_P256_SHA256, &PKCS_ECDSA_P384_SHA384] {
            let key = KeyPair::generate_for(algorithm).unwrap().serialize_pem();
            let message = b"offline address map";
            let signature = sign(&key, message).unwrap();
            assert!(verify_authority_signature(&key, message, &signature).unwrap());
            assert!(!verify_authority_signature(&key, b"changed", &signature).unwrap());
            assert!(!verify_authority_signature(&other.key, message, &signature).unwrap());
            assert!(!verify_authority_signature(&key, message, "zz").unwrap());
        }
    }

    #[test]
    fn certificate_public_key_must_match_the_registered_key() {
        let key = create_key().unwrap();
        let spki = KeyPair::from_pem(&key).unwrap().subject_public_key_info();
        assert!(matches_public_key(&spki, &public_key(&key).unwrap()));
        assert!(!matches_public_key(
            &spki,
            &public_key(&create_key().unwrap()).unwrap()
        ));
        assert!(!matches_public_key(&spki, "04"));
    }

    #[test]
    fn a_public_key_that_is_none_is_refused() {
        let authority = create_authority("c").unwrap();
        for key in ["", "04", &"04".repeat(64), "xyz"] {
            assert!(
                issue("c", &authority, key, None, vec![], 1).is_err(),
                "{key}"
            );
        }
    }

    #[test]
    fn the_serial_is_found_in_the_certificate_itself() {
        let authority = create_authority("c").unwrap();
        let public = public_key(&create_key().unwrap()).unwrap();
        for _ in 0..20 {
            let names = vec!["10.0.0.1".into(), "fd00::1".into()];
            let issued = issue("c", &authority, &public, Some("7"), names, 1).unwrap();
            let text: String = issued
                .certificate
                .lines()
                .filter(|line| !line.starts_with('-'))
                .collect();
            use base64::Engine;
            let der = base64::engine::general_purpose::STANDARD
                .decode(text)
                .unwrap();
            assert_eq!(serial(&der), Some(issued.serial));
            for cut in [0, 1, 5, 20] {
                assert_eq!(serial(&der[..cut]), None);
            }
        }
    }
}
