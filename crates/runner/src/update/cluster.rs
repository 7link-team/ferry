use super::{Installed, download_artifact, verified_binary, version_dir, write_stage};
use crate::cluster::i18n::text;
use anyhow::{Context, ensure};
use ferry_protocol::release::{Artifact, MAX_CATALOG, verify_cluster_catalog};
use semver::Version;
use serde::Deserialize;
use std::{
    borrow::Cow,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

const MANIFEST: &str = "cluster-update.json";
const SIGNATURE: &str = "cluster-update.json.sig";
const SIGNATURE_LIMIT: usize = 8192;
const TARGET: &str = env!("RUNNER_BUILD_TARGET");
const REPOSITORY: &str = env!("RUNNER_RELEASE_REPOSITORY");

pub(crate) struct ClusterRelease {
    pub(crate) version: String,
    pub(crate) cluster: ferry_protocol::release::ClusterRelease,
    artifact: Artifact,
    bytes: Vec<u8>,
    signature: String,
}

impl ClusterRelease {
    pub(crate) async fn read(
        version: Option<&str>,
        offline: Option<&Path>,
        current: &str,
    ) -> anyhow::Result<Self> {
        let version = version
            .map(|tag| Version::parse(tag.strip_prefix('v').unwrap_or(tag)))
            .transpose()
            .context(text("upgradeCatalog"))?;
        let (bytes, signature, version) = if let Some(directory) = offline {
            (
                read(directory.join(MANIFEST), MAX_CATALOG)?,
                read(directory.join(SIGNATURE), SIGNATURE_LIMIT)?,
                version,
            )
        } else {
            let client = client()?;
            let version = match version {
                Some(version) => version,
                None => latest(&client).await?,
            };
            let base = format!("https://github.com/{REPOSITORY}/releases/download/v{version}");
            (
                fetch(&client, &format!("{base}/{MANIFEST}"), MAX_CATALOG).await?,
                fetch(&client, &format!("{base}/{SIGNATURE}"), SIGNATURE_LIMIT).await?,
                Some(version),
            )
        };
        let expected = version.map(|version| version.to_string());
        Self::from_signed(
            bytes,
            String::from_utf8(signature)?,
            expected.as_deref(),
            current,
        )
    }

    pub(crate) fn from_signed(
        bytes: Vec<u8>,
        signature: String,
        version: Option<&str>,
        current: &str,
    ) -> anyhow::Result<Self> {
        let (version, cluster, artifact) =
            verify_cluster_catalog(&bytes, &signature, &public_key(), TARGET, current, version)
                .context(text("upgradeCatalog"))?;
        Ok(Self {
            version,
            cluster,
            artifact,
            bytes,
            signature,
        })
    }

    pub(crate) fn signed(&self) -> (&[u8], &str) {
        (&self.bytes, &self.signature)
    }

    pub(crate) fn artifact_size(&self) -> u64 {
        self.artifact.size
    }

    pub(crate) async fn stage(
        &self,
        root: &Path,
        offline: Option<&Path>,
    ) -> anyhow::Result<Installed> {
        if let Some(directory) = offline {
            let release_file = directory.join(format!("ferry-runner-{TARGET}"));
            let path = if release_file.try_exists()? {
                release_file
            } else {
                directory.join("ferry-runner")
            };
            self.stage_from(root, &path)
        } else {
            let file = download_artifact(&client()?, root, &self.artifact).await?;
            self.stage_from(root, file.path())
        }
    }

    fn stage_from(&self, root: &Path, binary: &Path) -> anyhow::Result<Installed> {
        write_stage(
            root,
            &self.bytes,
            &self.signature,
            binary,
            &self.version,
            &self.artifact,
            |installed| staged_cluster_binary(root, installed),
        )
    }
}

pub(crate) fn staged_cluster_binary(root: &Path, installed: &Installed) -> anyhow::Result<PathBuf> {
    let directory = version_dir(root, installed)?;
    let bytes = read(directory.join("manifest.json"), MAX_CATALOG)?;
    let signature = String::from_utf8(read(directory.join("manifest.sig"), SIGNATURE_LIMIT)?)?;
    let release =
        ClusterRelease::from_signed(bytes, signature, Some(&installed.version), "0.0.0-0")?;
    verified_binary(&directory, installed, &release.artifact)
}

fn public_key() -> Cow<'static, str> {
    #[cfg(debug_assertions)]
    if let Ok(key) = std::env::var("FERRY_CLUSTER_UPDATE_PUBLIC_KEY") {
        return Cow::Owned(key);
    }
    Cow::Borrowed(env!("RUNNER_UPDATE_PUBLIC_KEY"))
}

fn client() -> anyhow::Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(concat!("ferry-runner/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .timeout(Duration::from_secs(300))
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()?)
}

async fn latest(client: &reqwest::Client) -> anyhow::Result<Version> {
    const PAGE_SIZE: usize = 100;
    #[derive(Deserialize)]
    struct Asset {
        name: String,
    }
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
        draft: bool,
        assets: Vec<Asset>,
    }
    let mut newest = None;
    for page in 1.. {
        let mut result = client
            .get(format!(
                "https://api.github.com/repos/{REPOSITORY}/releases?per_page={PAGE_SIZE}&page={page}"
            ))
            .send()
            .await?
            .error_for_status()?;
        let releases: Vec<Release> =
            serde_json::from_slice(&response(&mut result, 8 * 1024 * 1024).await?)?;
        let last_page = releases.len() < PAGE_SIZE;
        let versions = releases
            .into_iter()
            .filter(|release| {
                !release.draft && release.assets.iter().any(|asset| asset.name == MANIFEST)
            })
            .filter_map(|release| Version::parse(release.tag_name.strip_prefix('v')?).ok());
        newest = newest
            .into_iter()
            .chain(versions)
            .max_by(Version::cmp_precedence);
        if last_page {
            break;
        }
    }
    newest.context(text("upgradeCatalog"))
}

fn read(path: PathBuf, limit: usize) -> anyhow::Result<Vec<u8>> {
    let mut data = Vec::new();
    File::open(&path)
        .with_context(|| path.display().to_string())?
        .take((limit + 1) as u64)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= limit, "{}", text("upgradeCatalogSize"));
    Ok(data)
}

async fn fetch(client: &reqwest::Client, url: &str, limit: usize) -> anyhow::Result<Vec<u8>> {
    response(
        &mut client.get(url).send().await?.error_for_status()?,
        limit,
    )
    .await
}

async fn response(response: &mut reqwest::Response, limit: usize) -> anyhow::Result<Vec<u8>> {
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= limit - data.len(),
            "{}",
            text("upgradeCatalogSize")
        );
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}
