use super::Secret;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

pub const ENTRY: &str = "/domain-entry";
pub const LOCAL: &str = "/domain-certificate";
pub const HTTP_PATH: &str = "/.well-known/acme-challenge/";
pub const DIRECTORY_ENV: &str = "FERRY_ACME_DIRECTORY";
pub const MAX_PEM: usize = 96 * 1024;

pub fn domain_name(name: &str) -> bool {
    name.len() <= 253
        && name.contains('.')
        && name.parse::<IpAddr>().is_err()
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Request {
    Acme {
        domain: String,
    },
    Upload {
        domain: String,
        certificate: String,
        private_key: Secret,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Certificate {
    pub generation: u64,
    pub domain: String,
    pub certificate: String,
    pub private_key: Secret,
    pub valid_until: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Challenge {
    pub generation: u64,
    pub domain: String,
    pub token: String,
    pub value: String,
    pub expires_at: i64,
}

impl Challenge {
    pub fn valid(&self) -> bool {
        let token = |text: &str| {
            (22..=256).contains(&text.len())
                && text
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        };
        token(&self.token)
            && self
                .value
                .split_once('.')
                .is_some_and(|(prefix, thumbprint)| {
                    prefix == self.token && thumbprint.len() == 43 && token(thumbprint)
                })
    }
}

#[derive(Serialize, Deserialize)]
pub struct EntryReport {
    pub challenge: Option<Challenge>,
    pub staged: Option<u64>,
    pub active: Option<u64>,
    pub claim: bool,
}

#[derive(Serialize, Deserialize)]
pub struct EntryReply {
    pub status: Status,
    pub challenge: Option<Challenge>,
    pub staging_generation: Option<u64>,
    pub staged: Option<Certificate>,
    pub active_generation: Option<u64>,
    pub active: Option<Certificate>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    Directory,
    Order,
    EntriesUnavailable,
    Validation,
    IssuedCertificateInvalid,
    LeaseExpired,
    StagingExpired,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub domain: Option<String>,
    pub automatic: Option<bool>,
    pub phase: Phase,
    pub active_domain: Option<String>,
    pub valid_until: Option<i64>,
    pub error: Option<Failure>,
    pub entries: usize,
    pub confirmed: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Unconfigured,
    Waiting,
    Issuing,
    Staging,
    Ready,
    Failed,
}

#[cfg(feature = "certificates")]
pub mod validation {
    use super::*;
    use anyhow::{Context, ensure};
    use rustls::{
        RootCertStore,
        client::{WebPkiServerVerifier, danger::ServerCertVerifier},
        crypto::ring,
        pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime, pem::PemObject},
        sign::CertifiedKey,
    };
    use std::sync::OnceLock;
    use x509_parser::parse_x509_certificate;

    fn roots() -> &'static RootCertStore {
        static ROOTS: OnceLock<RootCertStore> = OnceLock::new();
        ROOTS.get_or_init(|| {
            let mut roots =
                RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            for certificate in rustls_native_certs::load_native_certs().certs {
                let _ = roots.add(certificate);
            }
            roots
        })
    }

    pub fn check(certificate: &Certificate) -> anyhow::Result<(CertifiedKey, i64)> {
        check_with_roots(certificate, roots().clone())
    }

    pub fn check_with_roots(
        certificate: &Certificate,
        roots: RootCertStore,
    ) -> anyhow::Result<(CertifiedKey, i64)> {
        ensure!(domain_name(&certificate.domain), "invalid domain");
        let pem = &certificate.certificate;
        let key = &certificate.private_key.0;
        ensure!(
            pem.len() <= MAX_PEM && key.len() <= MAX_PEM,
            "certificate input too large"
        );
        let chain =
            CertificateDer::pem_slice_iter(pem.as_bytes()).collect::<Result<Vec<_>, _>>()?;
        let (leaf, issuers) = chain.split_first().context("empty certificate chain")?;
        let mut until = i64::MAX;
        for (index, der) in chain.iter().enumerate() {
            let (rest, current) = parse_x509_certificate(der)
                .map_err(|_| anyhow::anyhow!("invalid X.509 certificate"))?;
            ensure!(rest.is_empty(), "invalid X.509 encoding");
            ensure!(
                current.validity().is_valid(),
                "certificate is outside its validity period"
            );
            until = until.min(current.validity().not_after.timestamp() * 1_000);
            if let Some(next) = chain.get(index + 1) {
                let (_, issuer) = parse_x509_certificate(next)
                    .map_err(|_| anyhow::anyhow!("invalid X.509 issuer"))?;
                ensure!(
                    current.issuer() == issuer.subject(),
                    "certificate chain is out of order"
                );
                current
                    .verify_signature(Some(issuer.public_key()))
                    .map_err(|_| anyhow::anyhow!("invalid chain signature"))?;
            }
        }
        let provider = ring::default_provider();
        WebPkiServerVerifier::builder_with_provider(roots.into(), provider.clone().into())
            .build()?
            .verify_server_cert(
                leaf,
                issuers,
                &ServerName::try_from(certificate.domain.as_str())?,
                &[],
                UnixTime::now(),
            )?;
        let key = PrivateKeyDer::from_pem_slice(key.as_bytes())?;
        let certified = CertifiedKey::from_der(chain, key, &provider)?;
        certified.keys_match()?;
        Ok((certified, until))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::cluster::certificates;
        use rcgen::{CertificateParams, DnType, Issuer, KeyPair};
        use std::time::{Duration, SystemTime};

        #[test]
        fn web_certificate_requires_matching_key_name_trust_chain_and_validity() {
            let name = "cluster.example";
            let ca = certificates::create_authority("web-test").unwrap();
            let root = CertificateDer::from_pem_slice(ca.certificate.as_bytes()).unwrap();
            let mut roots = RootCertStore::empty();
            roots.add(root).unwrap();
            let private_key = certificates::create_key().unwrap();
            let issued = certificates::issue(
                "web-test",
                &ca,
                &certificates::public_key(&private_key).unwrap(),
                None,
                vec![name.into()],
                7,
            )
            .unwrap();
            let candidate = Certificate {
                generation: 1,
                domain: name.into(),
                certificate: issued.certificate,
                private_key: Secret(private_key),
                valid_until: 0,
            };
            let (_, until) = check_with_roots(&candidate, roots.clone()).unwrap();
            assert!(issued.valid_until.abs_diff(until) < 2_000);
            let wrong_name = Certificate {
                domain: "other.example".into(),
                ..candidate.clone()
            };
            let wrong_key = Certificate {
                private_key: Secret(certificates::create_key().unwrap()),
                ..candidate.clone()
            };
            let unrelated = certificates::create_authority("other").unwrap().certificate;
            let wrong_chain = Certificate {
                certificate: format!("{}{}", candidate.certificate, unrelated),
                ..candidate.clone()
            };
            let mut expired = CertificateParams::new(vec![name.into()]).unwrap();
            let day = Duration::from_secs(86_400);
            expired.not_before = (SystemTime::now() - day * 2).into();
            expired.not_after = (SystemTime::now() - day).into();
            let signer = KeyPair::from_pem(&ca.key).unwrap();
            let mut ca_params = CertificateParams::default();
            ca_params
                .distinguished_name
                .push(DnType::CommonName, "Ferry cluster web-test");
            let issuer = Issuer::from_params(&ca_params, &signer);
            let subject = KeyPair::from_pem(&candidate.private_key.0).unwrap();
            let expired = Certificate {
                certificate: expired.signed_by(&subject, &issuer).unwrap().pem(),
                ..candidate.clone()
            };
            for bad in [wrong_name, wrong_key, wrong_chain, expired] {
                assert!(check_with_roots(&bad, roots.clone()).is_err());
            }
            assert!(check_with_roots(&candidate, RootCertStore::empty()).is_err());
        }
    }
}
