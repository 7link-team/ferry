//! Signed Runner catalog contract, shared by bootstrap and upgrades.
use anyhow::{Context, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io::Read};

pub const MAX_CATALOG: usize = 64 * 1024;
pub const MAX_PAYLOAD: u64 = 256 * 1024 * 1024;

/// Stable identity for application validation failures; cryptographic checks are unchanged.
#[derive(Debug)]
pub struct ValidationError {
    pub code: &'static str,
    fallback: &'static str,
}

impl ValidationError {
    pub const fn new(code: &'static str, fallback: &'static str) -> Self {
        Self { code, fallback }
    }
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.fallback)
    }
}
impl std::error::Error for ValidationError {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    schema: u32,
    protocol: u32,
    version: String,
    targets: BTreeMap<String, Artifact>,
    #[serde(default)]
    cluster: Option<ClusterRelease>,
}

pub const CLUSTER_STATE_FORMAT: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ClusterRelease {
    pub server_image: String,
    pub node_image: String,
    pub schema_format: String,
    pub state_format: u32,
    pub oldest_compatible_version: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

fn decoded(value: &str) -> anyhow::Result<String> {
    ensure!(
        value.len() <= 8192,
        ValidationError::new(
            "signatureSize",
            "The update signature or public key is too large."
        )
    );
    Ok(String::from_utf8(STANDARD.decode(value.trim())?)?)
}

pub fn verify_catalog(
    bytes: &[u8],
    signature: &str,
    public_key: &str,
    target: &str,
    current: &str,
    expected: &str,
) -> anyhow::Result<Artifact> {
    let catalog = signed_catalog(bytes, signature, public_key)?;
    verify_target(catalog, target, current, Some(expected))
}

pub fn verify_cluster_catalog(
    bytes: &[u8],
    signature: &str,
    public_key: &str,
    target: &str,
    current: &str,
    expected: Option<&str>,
) -> anyhow::Result<(String, ClusterRelease, Artifact)> {
    ensure!(
        bytes.len() <= MAX_CATALOG,
        ValidationError::new("manifestSize", "The update manifest size is invalid.")
    );
    let mut catalog = signed_catalog(bytes, signature, public_key)?;
    let cluster = catalog.cluster.take().context(ValidationError::new(
        "clusterMetadata",
        "The signed catalog has no cluster release metadata.",
    ))?;
    let version = catalog.version.clone();
    let artifact = verify_target(catalog, target, current, expected)?;
    cluster.validate(&semver::Version::parse(&version)?)?;
    Ok((version, cluster, artifact))
}

fn signed_catalog(bytes: &[u8], signature: &str, public_key: &str) -> anyhow::Result<Catalog> {
    ensure!(
        !bytes.is_empty(),
        ValidationError::new("manifestSize", "The update manifest size is invalid.")
    );
    let key = minisign_verify::PublicKey::decode(&decoded(public_key)?)?;
    let signature = minisign_verify::Signature::decode(&decoded(signature)?)?;
    key.verify(bytes, &signature, false)
        .context(ValidationError::new(
            "signatureInvalid",
            "The update manifest signature is invalid.",
        ))?;
    // Metadata is trusted only after verifying the exact original bytes.
    let catalog: Catalog = serde_json::from_slice(bytes)?;
    ensure!(
        catalog.schema == 1,
        ValidationError::new("schema", "The update manifest version is unsupported.")
    );
    ensure!(
        catalog.protocol == crate::VERSION,
        ValidationError::new("protocol", "The update protocol is incompatible.")
    );
    Ok(catalog)
}

fn verify_target(
    mut catalog: Catalog,
    target: &str,
    current: &str,
    expected: Option<&str>,
) -> anyhow::Result<Artifact> {
    ensure!(
        expected.is_none_or(|expected| catalog.version == expected),
        ValidationError::new("version", "The update version does not match the request.")
    );
    ensure!(
        semver::Version::parse(&catalog.version)?
            .cmp_precedence(&semver::Version::parse(current)?)
            .is_gt(),
        ValidationError::new(
            "upgradeOnly",
            "The update version must be newer than the current version."
        )
    );
    let artifact = catalog
        .targets
        .remove(target)
        .context(ValidationError::new(
            "target",
            "The update does not support this platform architecture.",
        ))?;
    ensure!(
        artifact.size > 0,
        ValidationError::new("payloadSize", "The update file size is invalid.")
    );
    ensure!(
        is_sha256(&artifact.sha256),
        ValidationError::new("hash", "The update file hash is invalid.")
    );
    let url = url::Url::parse(&artifact.url)?;
    ensure!(
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        ValidationError::new("url", "The update URL must use HTTPS without credentials.")
    );
    Ok(artifact)
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn pinned_image(value: &str) -> bool {
    value
        .split_once("@sha256:")
        .is_some_and(|(repository, digest)| {
            let name = repository.rsplit('/').next().unwrap_or_default();
            !name.is_empty()
                && !name.contains(':')
                && repository
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b".-_/:".contains(&b))
                && is_sha256(digest)
        })
}

impl ClusterRelease {
    fn validate(&self, version: &semver::Version) -> anyhow::Result<()> {
        ensure!(
            pinned_image(&self.server_image) && pinned_image(&self.node_image),
            ValidationError::new("clusterImage", "Cluster images must be pinned by digest.")
        );
        ensure!(
            self.state_format == CLUSTER_STATE_FORMAT,
            ValidationError::new("clusterState", "The cluster state format is incompatible.")
        );
        ensure!(
            !self.schema_format.is_empty()
                && self.schema_format.len() <= 128
                && self
                    .schema_format
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            ValidationError::new("clusterSchema", "The cluster schema format is invalid.")
        );
        ensure!(
            !semver::Version::parse(&self.oldest_compatible_version)?
                .cmp_precedence(version)
                .is_gt(),
            ValidationError::new(
                "clusterFloor",
                "The cluster rollback compatibility floor is invalid."
            )
        );
        Ok(())
    }

    pub fn rollback_compatible(&self, current: &str) -> anyhow::Result<bool> {
        Ok(!semver::Version::parse(current)?
            .cmp_precedence(&semver::Version::parse(&self.oldest_compatible_version)?)
            .is_lt())
    }
}

impl Artifact {
    pub fn verify(&self, mut reader: impl Read) -> anyhow::Result<()> {
        let mut hash = Sha256::new();
        let mut length = 0u64;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let count = reader.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            length += count as u64;
            ensure!(
                length <= self.size,
                ValidationError::new(
                    "payloadOversize",
                    "The update file exceeds its signed manifest size."
                )
            );
            hash.update(&buffer[..count]);
        }
        ensure!(
            length == self.size,
            ValidationError::new(
                "payloadIncomplete",
                "The update file was not fully downloaded."
            )
        );
        ensure!(
            format!("{:x}", hash.finalize()) == self.sha256,
            ValidationError::new("payloadHash", "The update file hash does not match.")
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use semver::Version;

    fn metadata() -> ClusterRelease {
        ClusterRelease {
            server_image: format!("registry.invalid/project/server@sha256:{}", "a".repeat(64)),
            node_image: format!("registry.invalid/project/node@sha256:{}", "b".repeat(64)),
            schema_format: "cluster_files_v1".to_owned(),
            state_format: CLUSTER_STATE_FORMAT,
            oldest_compatible_version: "1.9.0".to_owned(),
        }
    }

    #[test]
    fn cluster_metadata_requires_both_immutable_images_and_supported_formats() {
        let version = Version::parse("2.0.0").unwrap();
        metadata().validate(&version).unwrap();
        for invalid in [
            ClusterRelease {
                server_image: "server:new".into(),
                ..metadata()
            },
            ClusterRelease {
                node_image: format!("node@sha256:{}", "F".repeat(64)),
                ..metadata()
            },
            ClusterRelease {
                schema_format: "".into(),
                ..metadata()
            },
            ClusterRelease {
                state_format: CLUSTER_STATE_FORMAT + 1,
                ..metadata()
            },
            ClusterRelease {
                oldest_compatible_version: "2.0.1".into(),
                ..metadata()
            },
        ] {
            assert!(invalid.validate(&version).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn rollback_compatibility_uses_the_signed_floor_including_prereleases() {
        let release = metadata();
        assert!(release.rollback_compatible("1.9.0").unwrap());
        assert!(!release.rollback_compatible("1.9.0-rc.1").unwrap());
        assert!(!release.rollback_compatible("1.8.9").unwrap());
    }

    #[test]
    fn cluster_catalog_requires_signed_bytes_and_a_newer_expected_version() {
        const CATALOG: &str = concat!(
            r#"{"schema":1,"protocol":1,"version":"2.0.0","targets":{"linux":{"url":"https://example.invalid/runner","#,
            r#""size":1,"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}},"cluster":{"#,
            r#""server_image":"example.invalid/server@sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","#,
            r#""node_image":"example.invalid/node@sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc","#,
            r#""schema_format":"test_schema","state_format":1,"oldest_compatible_version":"1.9.0"}}"#,
        );
        const KEY: &str = concat!(
            "dW50cnVzdGVkIGNvbW1lbnQ6IHRlc3QKUldSWEZkV0Rjb0ZXNWFBOUJPbkhBTDJp",
            "MHdYalVzdXB1SGhkYjQ5bFYyb2xicGtkL1pnWjBpcHYK",
        );
        const SIGNATURE: &str = concat!(
            "dW50cnVzdGVkIGNvbW1lbnQ6IHRlc3QKUlVSWEZkV0Rjb0ZXNWVqZEd1NzRrQjVzT09QZ25naU1lNmE2",
            "VzdZVUo3SjB4TGlEUTNYOVpyLzlvKzlsQllsYzNZdllDRUh0MWhLa1FnZFQwNm0rSDFTbFh1bENMRmow",
            "NkE0PQp0cnVzdGVkIGNvbW1lbnQ6IGZlcnJ5IGNsdXN0ZXIgY2F0YWxvZyB0ZXN0CjI1L2IrbHRIQnN3",
            "bUdRRVVYUHhaWXROUGNuaEFWaGJYNSs5SzZ0ZDVkQS9ISjNIMHpxeVM4QTQ4SUhQNFlqOERXNk45RTVY",
            "OEV1SkVGYk1teHd2ZENnPT0K",
        );
        let check = |catalog: &str, signature: &str, current, expected| {
            verify_cluster_catalog(
                catalog.as_bytes(),
                signature,
                KEY,
                "linux",
                current,
                expected,
            )
        };
        let (version, cluster, _) = check(CATALOG, SIGNATURE, "1.9.0", None).unwrap();
        assert_eq!(version, "2.0.0");
        assert_eq!(cluster.schema_format, "test_schema");
        assert!(check(CATALOG, "", "1.9.0", None).is_err());
        assert!(check(CATALOG, SIGNATURE, "2.0.0", None).is_err());
        assert!(check(CATALOG, SIGNATURE, "2.0.1", None).is_err());
        assert!(check(CATALOG, SIGNATURE, "1.9.0", Some("2.0.1")).is_err());
        let tampered = CATALOG.replace("test_schema", "other_schema");
        assert!(check(&tampered, SIGNATURE, "1.9.0", None).is_err());
    }
}
