//! This host's certificate and what is built from it. The issuing itself is
//! shared with the server; everything that checks a certificate is rustls.

use anyhow::{Context, anyhow, ensure};
use ferry_protocol::cluster::{
    certificates::{self, ANY_MEMBER, Authority, NODE_DAYS},
    members::Issued,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio_rustls::rustls::{
    ClientConfig, DigitallySignedStruct, DistinguishedName, Error, RootCertStore, ServerConfig,
    SignatureScheme,
    client::{
        WebPkiServerVerifier,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::{CryptoProvider, ring},
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime, pem::PemObject},
    server::WebPkiClientVerifier,
};

use super::channel::Purpose;

/// PEM text.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Certificates {
    pub(super) ca: String,
    /// Only the first host has it, besides the database and the operator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) ca_key: Option<String>,
    pub(super) node: String,
    pub(super) node_key: String,
    #[serde(default)]
    pub(super) serial: String,
    /// Unix milliseconds; 0 for one from before this was kept.
    #[serde(default)]
    pub(super) valid_until: i64,
}

/// The configurations of everything this host listens on and dials with.
pub(super) struct Tls {
    pub(super) web: Arc<ServerConfig>,
    /// For a host that has no certificate yet.
    pub(super) enroll: Arc<ServerConfig>,
    /// For the other members, who must show theirs.
    pub(super) member: Arc<ServerConfig>,
    pub(super) client: Arc<ClientConfig>,
}

fn provider() -> Arc<CryptoProvider> {
    ring::default_provider().into()
}

pub(super) fn der(pem: &str) -> anyhow::Result<CertificateDer<'static>> {
    CertificateDer::from_pem_slice(pem.as_bytes()).context("证书无法读取")
}

fn roots(ca: CertificateDer<'static>) -> anyhow::Result<Arc<RootCertStore>> {
    let mut roots = RootCertStore::empty();
    roots.add(ca)?;
    Ok(roots.into())
}

/// As browsers show it.
pub(super) fn fingerprint(pem: &str) -> anyhow::Result<String> {
    let digest = certificates::fingerprint(&der(pem)?).to_uppercase();
    let pairs: Vec<_> = digest
        .as_bytes()
        .chunks(2)
        .map(String::from_utf8_lossy)
        .collect();
    Ok(pairs.join(":"))
}

/// The first host makes its own authority and signs for itself.
pub(super) fn create(cluster_id: &str, names: Vec<String>) -> anyhow::Result<Certificates> {
    let authority = certificates::create_authority(cluster_id)?;
    let node_key = certificates::create_key()?;
    let mut own = Certificates {
        ca: authority.certificate,
        ca_key: Some(authority.key),
        node: String::new(),
        node_key,
        serial: String::new(),
        valid_until: 0,
    };
    let key = own.ca_key.clone().unwrap_or_default();
    own.renew_with(cluster_id, &key, None, names)?;
    Ok(own)
}

impl Certificates {
    #[cfg(target_os = "linux")]
    pub(super) fn verify_rotation(&self, previous: &str) -> anyhow::Result<()> {
        let verifier =
            WebPkiClientVerifier::builder_with_provider(roots(der(&self.ca)?)?, provider())
                .build()?;
        let now = UnixTime::now();
        verifier.verify_client_cert(&der(&self.node)?, &[], now)?;
        ensure!(
            verifier
                .verify_client_cert(&der(previous)?, &[], now)
                .is_err(),
            "{}",
            super::recovery::message("runner.rotationIdentity")
        );
        Ok(())
    }

    pub(super) fn public_key(&self) -> anyhow::Result<String> {
        certificates::public_key(&self.node_key)
    }

    pub(super) fn ca_fingerprint(&self) -> anyhow::Result<String> {
        Ok(certificates::fingerprint(&der(&self.ca)?))
    }

    /// Without any server: the authority's key is at hand.
    pub(super) fn renew_with(
        &mut self,
        cluster_id: &str,
        ca_key: &str,
        id: Option<&str>,
        names: Vec<String>,
    ) -> anyhow::Result<()> {
        let authority = Authority {
            certificate: self.ca.clone(),
            key: ca_key.into(),
        };
        let key = self.public_key()?;
        let issued = certificates::issue(cluster_id, &authority, &key, id, names, NODE_DAYS)?;
        self.accept(issued)
    }

    /// Takes over a certificate only if it is good for this key and cluster.
    pub(super) fn accept(&mut self, issued: Issued) -> anyhow::Result<()> {
        let mut next = self.clone();
        next.node = issued.certificate;
        next.serial = issued.serial;
        next.valid_until = issued.valid_until;
        next.tls()?;
        WebPkiServerVerifier::builder_with_provider(roots(der(&next.ca)?)?, provider())
            .build()?
            .verify_server_cert(
                &der(&next.node)?,
                &[],
                &ServerName::try_from(ANY_MEMBER)?,
                &[],
                UnixTime::now(),
            )
            .context("证书不是由本集群签发，或不在有效期内")?;
        *self = next;
        Ok(())
    }

    fn chain(&self) -> anyhow::Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
        let key =
            PrivateKeyDer::from_pem_slice(self.node_key.as_bytes()).context("证书私钥无法读取")?;
        // With the authority's own, which a joining host knows by its hash.
        Ok((vec![der(&self.node)?, der(&self.ca)?], key))
    }

    pub(super) fn tls(&self) -> anyhow::Result<Tls> {
        let server = |protocols: &[&[u8]], members: bool| -> anyhow::Result<Arc<ServerConfig>> {
            let builder = ServerConfig::builder_with_provider(provider())
                .with_safe_default_protocol_versions()?;
            let builder = if members {
                let roots = roots(der(&self.ca)?)?;
                builder.with_client_cert_verifier(
                    WebPkiClientVerifier::builder_with_provider(roots, provider()).build()?,
                )
            } else {
                builder.with_no_client_auth()
            };
            let (chain, key) = self.chain()?;
            // `with_single_cert` also refuses a key that is not the certificate's.
            let mut config = builder.with_single_cert(chain, key)?;
            config.alpn_protocols = protocols.iter().map(|name| name.to_vec()).collect();
            Ok(config.into())
        };
        let (chain, key) = self.chain()?;
        let client = ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots(der(&self.ca)?)?)
            .with_client_auth_cert(chain, key)?;
        let members: Vec<_> = Purpose::MEMBERS.iter().map(|each| each.name()).collect();
        Ok(Tls {
            // WebSockets need HTTP/1.1, which every client speaks.
            web: server(&[b"http/1.1"], false)?,
            enroll: server(&[Purpose::Enroll.name()], false)?,
            member: server(&members, true)?,
            client: client.into(),
        })
    }

    /// Trusts this cluster and nobody else, and says nothing about itself.
    pub(super) fn client(&self) -> anyhow::Result<Arc<ClientConfig>> {
        let config = ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots(der(&self.ca)?)?)
            .with_no_client_auth();
        Ok(config.into())
    }
}

/// For a host that knows its future cluster only by the hash of the
/// authority's certificate: it must be in the chain that is shown, and the
/// rest is judged as if it had been trusted all along.
#[derive(Debug)]
struct Pinned {
    authority: String,
    provider: Arc<CryptoProvider>,
}

pub(super) fn pinned(authority: &str) -> anyhow::Result<ClientConfig> {
    let pinned = Pinned {
        authority: authority.to_owned(),
        provider: provider(),
    };
    let mut config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(pinned))
        .with_no_client_auth();
    config.alpn_protocols = vec![Purpose::Enroll.name().to_vec()];
    Ok(config)
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let known =
            |shown: &&CertificateDer<'_>| certificates::fingerprint(shown) == self.authority;
        let authority = intermediates
            .iter()
            .find(known)
            .ok_or_else(|| Error::General("这不是令牌所属的集群".into()))?;
        let mut roots = RootCertStore::empty();
        roots.add(authority.clone().into_owned())?;
        WebPkiServerVerifier::builder_with_provider(roots.into(), self.provider.clone())
            .build()
            .map_err(|error| Error::General(error.to_string()))?
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        tokio_rustls::rustls::crypto::verify_tls12_signature(message, cert, dss, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        tokio_rustls::rustls::crypto::verify_tls13_signature(message, cert, dss, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }

    fn root_hint_subjects(&self) -> Option<&[DistinguishedName]> {
        None
    }
}

/// The authority contained in an encrypted recovery file.
#[derive(Serialize, Deserialize)]
pub(super) struct Recovery {
    pub(super) ca_certificate: String,
    pub(super) ca_private_key: String,
}

impl Recovery {
    pub(super) fn of(&self, own: &Certificates) -> anyhow::Result<&str> {
        ensure!(
            der(&self.ca_certificate)? == der(&own.ca)?,
            "恢复文件属于另一个集群"
        );
        Ok(&self.ca_private_key)
    }
}

pub(super) fn secret() -> anyhow::Result<String> {
    certificates::secret().map_err(|_| anyhow!("系统没有提供随机数"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_rustls::{TlsAcceptor, TlsConnector};

    /// Whether `client` accepts what `server` shows under this name.
    async fn accepted(
        server: Arc<ServerConfig>,
        client: Arc<ClientConfig>,
        name: &'static str,
    ) -> bool {
        let (near, far) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move { TlsAcceptor::from(server).accept(far).await });
        let name = ServerName::try_from(name).unwrap();
        TlsConnector::from(client).connect(name, near).await.is_ok()
    }

    #[tokio::test]
    async fn the_node_certificate_is_valid_for_every_advertised_name_and_no_other() {
        let names = ["10.0.0.1", "203.0.113.1", "fd00::1", "ops.example.com"];
        let own = create("c-1", names.map(str::to_owned).into()).unwrap();
        let web = |of: &Certificates| of.tls().unwrap().web;
        let trusting = own.client().unwrap();
        for name in names.into_iter().chain([ANY_MEMBER]) {
            assert!(accepted(web(&own), trusting.clone(), name).await, "{name}");
        }
        for name in ["10.0.0.2", "example.com", "node-7.ferry.internal"] {
            assert!(!accepted(web(&own), trusting.clone(), name).await, "{name}");
        }
        // The same names from another cluster's authority count for nothing.
        let other = create("c-1", names.map(str::to_owned).into()).unwrap();
        assert!(!accepted(web(&other), trusting, "10.0.0.1").await);
        assert_ne!(
            fingerprint(&own.node).unwrap(),
            fingerprint(&other.node).unwrap()
        );
        assert_eq!(fingerprint(&own.node).unwrap().len(), 32 * 3 - 1);
    }

    #[tokio::test]
    async fn a_joining_host_accepts_the_cluster_of_its_token_only() {
        let own = create("c-1", vec!["10.0.0.1".into()]).unwrap();
        let other = create("c-1", vec!["10.0.0.1".into()]).unwrap();
        let known = |of: &Certificates| Arc::new(pinned(&of.ca_fingerprint().unwrap()).unwrap());
        let enroll = |of: &Certificates| of.tls().unwrap().enroll;
        assert!(accepted(enroll(&own), known(&own), ANY_MEMBER).await);
        assert!(!accepted(enroll(&other), known(&own), ANY_MEMBER).await);
        // An impostor may show the right authority, but nothing signed by it.
        let mut forged = other.clone();
        forged.ca = own.ca.clone();
        assert!(!accepted(enroll(&forged), known(&own), ANY_MEMBER).await);
    }

    #[test]
    fn only_a_fitting_certificate_replaces_the_present_one() {
        let mut own = create("c-1", vec!["10.0.0.1".into()]).unwrap();
        let before = own.serial.clone();
        let other = create("c-1", vec!["10.0.0.1".into()]).unwrap();
        let issued = Issued {
            certificate: other.node.clone(),
            serial: other.serial.clone(),
            valid_until: other.valid_until,
        };
        assert!(own.accept(issued).is_err());
        let foreign = other.ca_key.clone().unwrap();
        assert!(own.renew_with("c-1", &foreign, Some("7"), vec![]).is_err());
        assert_eq!(own.serial, before);
        let key = own.ca_key.clone().unwrap();
        own.renew_with("c-1", &key, Some("7"), vec!["10.0.0.1".into()])
            .unwrap();
        assert_ne!(own.serial, before);
        let shown = certificates::serial(&der(&own.node).unwrap());
        assert_eq!(shown.as_ref(), Some(&own.serial));
    }
}
