use anyhow::{Result, anyhow, ensure};
use async_nats::{Client, ConnectOptions, ReconnectToServer, ServerAddr};
use std::{
    net::IpAddr,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio_rustls::rustls::{
    self, ClientConfig, RootCertStore,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};

#[derive(Default)]
pub(crate) struct Settings<'a> {
    pub ca: Option<&'a Path>,
    pub cert: Option<&'a Path>,
    pub key: Option<&'a Path>,
    /// Never use an address learned from a server, only the configured ones.
    pub configured_only: bool,
}

struct Servers {
    addresses: Vec<ServerAddr>,
    username: Option<String>,
    password: Option<String>,
    require_tls: bool,
}

impl Servers {
    fn parse(urls: &str) -> Result<Self> {
        let mut addresses = Vec::<ServerAddr>::new();
        let mut credentials = None;
        let decode = |part: &str| {
            percent_encoding::percent_decode_str(part)
                .decode_utf8()
                .map(|decoded| decoded.into_owned())
                .map_err(|_| anyhow!("cluster NATS URL credentials must be valid UTF-8"))
        };
        for (index, url) in urls.split(',').map(str::trim).enumerate() {
            let invalid = || {
                anyhow!(
                    "cluster NATS URL entry {} must be a nats:// or tls:// address (encode commas in passwords as %2C)",
                    index + 1
                )
            };
            ensure!(url.contains("://"), invalid());
            let address: ServerAddr = url.parse().map_err(|_| invalid())?;
            let mut endpoint = address.clone().into_inner();
            ensure!(
                matches!(address.scheme(), "nats" | "tls")
                    && !address.host().is_empty()
                    && matches!(endpoint.path(), "" | "/")
                    && endpoint.query().is_none()
                    && endpoint.fragment().is_none()
                    && (address.username().is_some() || address.password().is_none()),
                invalid()
            );
            let auth = (
                address.username().map(decode).transpose()?,
                address.password().map(decode).transpose()?,
            );
            if let Some(first) = addresses.first() {
                ensure!(
                    first.scheme() == address.scheme(),
                    "cluster NATS URLs must not mix nats:// and tls://"
                );
                ensure!(
                    credentials.as_ref() == Some(&auth),
                    "cluster NATS URLs must use identical credentials"
                );
            } else {
                credentials = Some(auth);
            }
            // async-nats logs ServerAddr at debug level. Give it only the endpoint.
            endpoint.set_password(None).map_err(|_| invalid())?;
            endpoint.set_username("").map_err(|_| invalid())?;
            addresses.push(ServerAddr::from_url(endpoint).map_err(|_| invalid())?);
        }
        let (username, password) = credentials.expect("split yields at least one entry");
        Ok(Self {
            require_tls: addresses[0].tls_required(),
            addresses,
            username,
            password,
        })
    }
}

fn warn_for_plaintext(host: &str) -> bool {
    match host.parse::<IpAddr>() {
        Ok(ip) => !ip.to_canonical().is_loopback(),
        Err(_) => host.contains('.'),
    }
}

fn certificates(path: &Path, setting: &'static str) -> Result<Vec<CertificateDer<'static>>> {
    let certs = CertificateDer::pem_file_iter(path)
        .and_then(|certs| certs.collect::<std::result::Result<Vec<_>, _>>())
        .map_err(|_| anyhow!("cannot read PEM certificates from {setting}"))?;
    ensure!(!certs.is_empty(), "{setting} contains no PEM certificates");
    Ok(certs)
}

impl Settings<'_> {
    fn client_config(&self) -> Result<ClientConfig> {
        ensure!(
            self.cert.is_some() == self.key.is_some(),
            "FERRY_NATS_CERT_FILE and FERRY_NATS_KEY_FILE must be set together"
        );
        let mut roots = RootCertStore::empty();
        let native = rustls_native_certs::load_native_certs();
        ensure!(
            native.errors.is_empty(),
            "cannot load system NATS TLS roots"
        );
        roots.add_parsable_certificates(native.certs);
        if let Some(path) = self.ca {
            for cert in certificates(path, "FERRY_NATS_CA_FILE")? {
                roots
                    .add(cert)
                    .map_err(|_| anyhow!("FERRY_NATS_CA_FILE contains an invalid certificate"))?;
            }
        }

        let builder =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .map_err(|_| anyhow!("cannot configure NATS TLS protocol versions"))?
                .with_root_certificates(roots);
        if let Some((cert, key)) = self.cert.zip(self.key) {
            let certs = certificates(cert, "FERRY_NATS_CERT_FILE")?;
            let key = PrivateKeyDer::from_pem_file(key)
                .map_err(|_| anyhow!("cannot read PEM private key from FERRY_NATS_KEY_FILE"))?;
            builder
                .with_client_auth_cert(certs, key)
                .map_err(|_| anyhow!("invalid NATS TLS client certificate or key"))
        } else {
            Ok(builder.with_no_client_auth())
        }
    }
}

pub(super) async fn connect(url: &str, settings: Settings<'_>) -> Result<Client> {
    let servers = Servers::parse(url)?;
    let require_tls = servers.require_tls
        || settings.ca.is_some()
        || settings.cert.is_some()
        || settings.key.is_some();
    let options = match (servers.username, servers.password) {
        (Some(user), Some(password)) => ConnectOptions::with_user_and_password(user, password),
        (Some(token), None) => ConnectOptions::with_token(token),
        _ => ConnectOptions::new(),
    };
    let mut options = options
        .request_timeout(Some(super::broker::IO_TIMEOUT))
        .retain_servers_order()
        .require_tls(require_tls);
    if settings.configured_only {
        options = options.ignore_discovered_servers();
    }
    if require_tls {
        // A supplied ClientConfig replaces the async-nats TLS configuration.
        let discovery_attempt = AtomicUsize::new(0);
        options = options
            .tls_client_config(settings.client_config()?)
            .reconnect_to_server_callback(move |mut servers, _| {
                let attempt = discovery_attempt.fetch_add(1, Ordering::Relaxed);
                async move {
                    // async-nats skips the NATS TLS upgrade for WebSocket addresses,
                    // even when one arrives in a TCP server's discovery response.
                    if !servers.iter().any(|server| server.addr.is_websocket()) {
                        return None;
                    }
                    // At least one configured TCP seed remains in the pool.
                    servers.retain(|server| !server.addr.is_websocket());
                    let index = attempt % servers.len();
                    Some(ReconnectToServer {
                        addr: servers.swap_remove(index).addr,
                        delay: None,
                    })
                }
            });
    } else if servers
        .addresses
        .iter()
        .any(|addr| warn_for_plaintext(addr.host()))
    {
        tracing::warn!("NATS TLS is not required for an address outside localhost");
    }

    // The error source can contain connection details. Report only its kind.
    options
        .connect(servers.addresses)
        .await
        .map_err(|err| anyhow!("cannot connect to cluster NATS: {}", err.kind()))
}

#[cfg(test)]
mod tests;
