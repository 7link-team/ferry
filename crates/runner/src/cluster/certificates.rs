//! The cluster's own authority and the certificate this host shows. rcgen
//! only builds and signs; everything that checks a certificate is rustls.

use anyhow::Context;
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio_rustls::rustls::{
    ClientConfig, RootCertStore, ServerConfig,
    crypto::ring,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// PEM text.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Certificates {
    pub(super) ca: String,
    pub(super) ca_key: String,
    pub(super) node: String,
    pub(super) node_key: String,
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

/// `names` are the IP addresses and domains under which the host is reached.
pub(super) fn create(cluster_id: &str, names: Vec<String>) -> anyhow::Result<Certificates> {
    let ca_key = KeyPair::generate()?;
    let mut ca = params(vec![], &format!("Ferry cluster {cluster_id}"), 3650)?;
    ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let ca_certificate = ca.self_signed(&ca_key)?;

    let node_key = KeyPair::generate()?;
    let mut node = params(names, "Ferry node", 365)?;
    node.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    node.extended_key_usages = vec![
        ExtendedKeyUsagePurpose::ServerAuth,
        ExtendedKeyUsagePurpose::ClientAuth,
    ];
    node.use_authority_key_identifier_extension = true;
    let node = node.signed_by(&node_key, &Issuer::from_params(&ca, &ca_key))?;
    Ok(Certificates {
        ca: ca_certificate.pem(),
        ca_key: ca_key.serialize_pem(),
        node: node.pem(),
        node_key: node_key.serialize_pem(),
    })
}

fn der(pem: &str) -> anyhow::Result<CertificateDer<'static>> {
    CertificateDer::from_pem_slice(pem.as_bytes()).context("证书无法读取")
}

/// As browsers show it.
pub(super) fn fingerprint(pem: &str) -> anyhow::Result<String> {
    let digest = Sha256::digest(der(pem)?);
    let pairs: Vec<_> = digest.iter().map(|byte| format!("{byte:02X}")).collect();
    Ok(pairs.join(":"))
}

impl Certificates {
    pub(super) fn server(&self) -> anyhow::Result<Arc<ServerConfig>> {
        let key =
            PrivateKeyDer::from_pem_slice(self.node_key.as_bytes()).context("证书私钥无法读取")?;
        let mut config = ServerConfig::builder_with_provider(ring::default_provider().into())
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![der(&self.node)?, der(&self.ca)?], key)?;
        // WebSockets need HTTP/1.1, which every client speaks.
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(config.into())
    }

    /// Trusts this cluster and nobody else.
    pub(super) fn client(&self) -> anyhow::Result<Arc<ClientConfig>> {
        let mut roots = RootCertStore::empty();
        roots.add(der(&self.ca)?)?;
        let config = ClientConfig::builder_with_provider(ring::default_provider().into())
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(config.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_rustls::{TlsAcceptor, TlsConnector, rustls::pki_types::ServerName};

    /// Whether `client` accepts what `server` shows under this name.
    async fn accepted(server: &Certificates, client: &Certificates, name: &'static str) -> bool {
        let (near, far) = tokio::io::duplex(64 * 1024);
        let acceptor = TlsAcceptor::from(server.server().unwrap());
        tokio::spawn(async move { acceptor.accept(far).await });
        let connector = TlsConnector::from(client.client().unwrap());
        let name = ServerName::try_from(name).unwrap();
        connector.connect(name, near).await.is_ok()
    }

    #[tokio::test]
    async fn the_node_certificate_is_valid_for_every_advertised_name_and_no_other() {
        let names = ["10.0.0.1", "203.0.113.1", "fd00::1", "ops.example.com"];
        let own = create("c-1", names.map(str::to_owned).into()).unwrap();
        for name in names {
            assert!(accepted(&own, &own, name).await, "{name}");
        }
        assert!(!accepted(&own, &own, "10.0.0.2").await);
        assert!(!accepted(&own, &own, "example.com").await);
        // The same names from another cluster's authority count for nothing.
        let other = create("c-1", names.map(str::to_owned).into()).unwrap();
        assert!(!accepted(&other, &own, "10.0.0.1").await);
        assert_ne!(
            fingerprint(&own.node).unwrap(),
            fingerprint(&other.node).unwrap()
        );
        assert_eq!(fingerprint(&own.node).unwrap().len(), 32 * 3 - 1);
    }
}
