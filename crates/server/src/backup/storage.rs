use super::{Digest, sha};
use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use futures::{StreamExt, TryStreamExt};
use object_store::{
    MultipartId, ObjectStore, PutMode, PutOptions, aws::AmazonS3Builder, multipart::MultipartStore,
    path::Path as ObjectPath,
};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
};

const CHUNK: usize = 8 * 1024 * 1024;
const MANIFEST_LIMIT: u64 = 64 * 1024 * 1024;

pub(super) enum Repository {
    Local(PathBuf),
    S3 {
        store: object_store::aws::AmazonS3,
        prefix: ObjectPath,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct S3Credentials {
    region: String,
    access_key: String,
    secret_key: String,
    session_token: Option<String>,
    endpoint: Option<String>,
}

impl Repository {
    pub(super) fn open(target: &str, credentials: Option<&Path>) -> Result<Self> {
        let Some(s3) = target.strip_prefix("s3://") else {
            let path = PathBuf::from(target);
            ensure!(path.is_absolute(), "backup directory must be absolute");
            ensure!(credentials.is_none(), "S3 credentials require an S3 target");
            return Ok(Self::Local(path));
        };
        let (bucket, prefix) = s3.split_once('/').unwrap_or((s3, ""));
        ensure!(
            !bucket.is_empty() && !s3.contains(['?', '#', '@']),
            "invalid S3 backup URL"
        );
        let credentials = credentials.context("S3 backup needs a credentials file")?;
        let file = std::fs::File::open(credentials)?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file() && metadata.len() <= 16 * 1024,
            "invalid S3 credentials file"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                metadata.permissions().mode() & 0o777 == 0o600,
                "S3 credentials file must have mode 0600"
            );
        }
        let config: S3Credentials = serde_json::from_reader(file)
            .map_err(|_| anyhow::anyhow!("invalid S3 credentials file"))?;
        ensure!(
            !config.access_key.is_empty()
                && !config.secret_key.is_empty()
                && !config.region.is_empty(),
            "incomplete S3 credentials"
        );
        let mut builder = AmazonS3Builder::new()
            .with_bucket_name(bucket)
            .with_region(config.region)
            .with_access_key_id(config.access_key)
            .with_secret_access_key(config.secret_key);
        if let Some(token) = config.session_token {
            builder = builder.with_token(token);
        }
        if let Some(endpoint) = config.endpoint {
            builder = builder.with_endpoint(endpoint);
        }
        Ok(Self::S3 {
            store: builder.build()?,
            prefix: ObjectPath::parse(prefix)?,
        })
    }

    fn key(prefix: &ObjectPath, name: &str) -> Result<ObjectPath> {
        Ok(ObjectPath::parse(if prefix.as_ref().is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        })?)
    }

    pub(super) async fn exists(&self, name: &str) -> Result<bool> {
        match self {
            Self::Local(root) => Ok(fs::try_exists(root.join(name)).await?),
            Self::S3 { store, prefix } => match store.head(&Self::key(prefix, name)?).await {
                Ok(_) => Ok(true),
                Err(object_store::Error::NotFound { .. }) => Ok(false),
                Err(error) => Err(error.into()),
            },
        }
    }

    pub(super) async fn manifest(&self, name: &str) -> Result<Bytes> {
        match self {
            Self::Local(root) => {
                let file = fs::File::open(root.join(name)).await?;
                let mut bytes = Vec::new();
                file.take(MANIFEST_LIMIT + 1)
                    .read_to_end(&mut bytes)
                    .await?;
                ensure!(
                    bytes.len() as u64 <= MANIFEST_LIMIT,
                    "backup manifest is too large"
                );
                Ok(bytes.into())
            }
            Self::S3 { store, prefix } => {
                let response = store.get(&Self::key(prefix, name)?).await?;
                ensure!(
                    response.meta.size <= MANIFEST_LIMIT,
                    "backup manifest is too large"
                );
                Ok(response.bytes().await?)
            }
        }
    }

    pub(super) async fn publish(&self, name: &str, bytes: Vec<u8>) -> Result<()> {
        ensure!(
            bytes.len() as u64 <= MANIFEST_LIMIT,
            "backup manifest is too large"
        );
        match self {
            Self::Local(root) => write_new(&root.join(name), &bytes).await,
            Self::S3 { store, prefix } => {
                store
                    .put_opts(
                        &Self::key(prefix, name)?,
                        bytes.into(),
                        PutOptions {
                            mode: PutMode::Create,
                            ..Default::default()
                        },
                    )
                    .await?;
                Ok(())
            }
        }
    }

    pub(super) async fn upload(
        &self,
        manifest: &super::Manifest,
        name: &str,
        file: &Path,
        digest: &Digest,
    ) -> Result<()> {
        match self {
            Self::Local(root) => transfer_local(file, Some(&root.join(name)), Some(digest))
                .await
                .map(|_| ()),
            Self::S3 { store, prefix } => {
                let key = Self::key(prefix, name)?;
                let payload = name
                    .rsplit('/')
                    .next()
                    .context("missing backup payload name")?;
                let journal = Self::key(
                    prefix,
                    &format!(
                        "incomplete/{}/{}/{payload}",
                        manifest.cluster_id, manifest.id
                    ),
                )?;
                let mut file = fs::File::open(file).await?;
                if digest.bytes == 0 {
                    ensure!(
                        digest.sha256 == sha(&[]),
                        "invalid digest for an empty object"
                    );
                    store
                        .put(&journal, Bytes::from_static(b"null").into())
                        .await?;
                    store.put(&key, Bytes::new().into()).await?;
                } else {
                    let part_size = usize::try_from(digest.bytes.div_ceil(10_000))?.max(CHUNK);
                    let upload = store.create_multipart(&key).await?;
                    let result = async {
                        // S3's object listing cannot see uploaded parts. Record the ID before
                        // sending any part so a new process can abort the upload.
                        store
                            .put(&journal, serde_json::to_vec(&upload)?.into())
                            .await?;
                        let mut hash = Sha256::new();
                        let mut remaining = digest.bytes;
                        let mut parts = Vec::new();
                        while remaining != 0 {
                            let size = remaining.min(part_size as u64) as usize;
                            let mut part = vec![0; size];
                            file.read_exact(&mut part).await?;
                            hash.update(&part);
                            parts.push(
                                store
                                    .put_part(&key, &upload, parts.len(), part.into())
                                    .await?,
                            );
                            remaining -= size as u64;
                        }
                        ensure!(
                            file.read(&mut [0]).await? == 0,
                            "backup payload length mismatch"
                        );
                        digest.verify(digest.bytes, hash)?;
                        store.complete_multipart(&key, &upload, parts).await?;
                        Ok::<_, anyhow::Error>(())
                    }
                    .await;
                    if let Err(error) = result {
                        let _ = store.abort_multipart(&key, &upload).await;
                        return Err(error);
                    }
                }
                self.verify(name, digest, None).await
            }
        }
    }

    pub(super) async fn clear_upload_journal(&self, manifest: &super::Manifest) -> Result<()> {
        if let Self::S3 { store, prefix } = self {
            let path = Self::key(
                prefix,
                &format!("incomplete/{}/{}", manifest.cluster_id, manifest.id),
            )?;
            let mut entries = store.list(Some(&path));
            while let Some(entry) = entries.try_next().await? {
                store.delete(&entry.location).await?;
            }
        }
        Ok(())
    }

    pub(super) async fn preflight(
        &self,
        control: &Path,
        dump_bytes: u64,
        cluster_id: &str,
    ) -> Result<()> {
        super::space(&[(control, dump_bytes)])?;
        let Self::S3 { store, prefix } = self else {
            return Ok(());
        };
        let journal = Self::key(prefix, &format!("incomplete/{cluster_id}"))?;
        let mut entries = store.list(Some(&journal));
        let mut published = BTreeMap::new();
        let mut referenced = None;
        while let Some(entry) = entries.try_next().await? {
            let mut parts = entry.location.prefix_match(&journal).into_iter().flatten();
            let id = parts
                .next()
                .filter(|part| super::valid_id(part.as_ref()))
                .context("invalid backup journal ID")?;
            let payload = parts.next().context("missing backup journal payload")?;
            ensure!(parts.next().is_none(), "invalid backup journal path");
            let id: &str = id.as_ref();
            let payload: &str = payload.as_ref();
            let is_published = if let Some(&value) = published.get(id) {
                value
            } else {
                let value = self.exists(&format!("{id}/{}", super::MANIFEST)).await?;
                published.insert(id.to_owned(), value);
                value
            };
            if !is_published {
                let name = if payload == super::DUMP {
                    format!("{id}/{payload}")
                } else {
                    ensure!(super::hex_id(payload, 64), "invalid backup journal payload");
                    format!("objects/{cluster_id}/{payload}")
                };
                let key = Self::key(prefix, &name)?;
                let bytes = store.get(&entry.location).await?.bytes().await?;
                let upload: Option<MultipartId> = serde_json::from_slice(&bytes)?;
                if let Some(upload) = upload {
                    match store.abort_multipart(&key, &upload).await {
                        Ok(()) | Err(object_store::Error::NotFound { .. }) => (),
                        Err(error) => return Err(error.into()),
                    }
                }
                if payload != super::DUMP && referenced.is_none() {
                    referenced = Some(self.referenced_objects(cluster_id).await?);
                }
                if referenced.as_ref().is_none_or(|keys| !keys.contains(&name)) {
                    self.remove(&name).await?;
                }
            }
            store.delete(&entry.location).await?;
        }
        Ok(())
    }

    async fn referenced_objects(&self, cluster_id: &str) -> Result<BTreeSet<String>> {
        Ok(self
            .cluster_manifests(cluster_id)
            .await?
            .iter()
            .flat_map(|manifest| {
                manifest
                    .objects
                    .iter()
                    .map(|object| manifest.object_key(object))
            })
            .collect())
    }

    pub(super) async fn verify(
        &self,
        name: &str,
        digest: &Digest,
        output: Option<&Path>,
    ) -> Result<()> {
        match self {
            Self::Local(root) => transfer_local(&root.join(name), output, Some(digest))
                .await
                .map(|_| ()),
            Self::S3 { store, prefix } => {
                let response = store.get(&Self::key(prefix, name)?).await?;
                ensure!(
                    response.meta.size == digest.bytes,
                    "backup payload length mismatch"
                );
                let mut stream = response.into_stream();
                let mut output = Staged::for_path(output).await?;
                let mut hash = Sha256::new();
                let mut bytes = 0;
                while let Some(chunk) = stream.try_next().await? {
                    bytes += chunk.len() as u64;
                    ensure!(bytes <= digest.bytes, "backup payload length mismatch");
                    hash.update(&chunk);
                    if let Some(output) = &mut output {
                        output.file.write_all(&chunk).await?;
                    }
                }
                digest.verify(bytes, hash)?;
                if let Some(output) = output {
                    output.publish().await?;
                }
                Ok(())
            }
        }
        .with_context(|| format!("backup payload {name}"))
    }

    pub(super) async fn manifests(&self) -> Result<Vec<String>> {
        let mut names = Vec::new();
        match self {
            Self::Local(root) => {
                let mut entries = fs::read_dir(root).await?;
                while let Some(entry) = entries.next_entry().await? {
                    if let Some(id) = entry.file_name().to_str().filter(|id| super::valid_id(id))
                        && fs::try_exists(entry.path().join("manifest.json")).await?
                    {
                        names.push(id.to_owned());
                    }
                }
            }
            Self::S3 { store, prefix } => {
                let mut entries = store.list(Some(prefix));
                while let Some(entry) = entries.next().await {
                    let entry = entry?;
                    let mut parts = entry.location.prefix_match(prefix).into_iter().flatten();
                    if let Some(id) = parts.next().filter(|id| super::valid_id(id.as_ref()))
                        && parts
                            .next()
                            .is_some_and(|name| name.as_ref() == "manifest.json")
                        && parts.next().is_none()
                    {
                        names.push(id.as_ref().to_owned());
                    }
                }
            }
        }
        Ok(names)
    }

    pub(super) async fn cluster_manifests(&self, cluster_id: &str) -> Result<Vec<super::Manifest>> {
        let mut manifests = Vec::new();
        for id in self.manifests().await? {
            let bytes = self.manifest(&format!("{id}/{}", super::MANIFEST)).await?;
            let manifest = super::Manifest::read(&bytes, &id)?;
            if manifest.cluster_id == cluster_id {
                manifests.push(manifest);
            }
        }
        Ok(manifests)
    }

    pub(super) async fn remove(&self, name: &str) -> Result<()> {
        match self {
            Self::Local(root) => {
                let path = root.join(name);
                match fs::remove_file(&path).await {
                    Ok(()) => {
                        super::sync_dir(path.parent().context("backup file directory")?).await?
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                    Err(error) => return Err(error.into()),
                }
            }
            Self::S3 { store, prefix } => {
                store.delete(&Self::key(prefix, name)?).await?;
            }
        }
        Ok(())
    }
}

/// A temporary link in the same directory keeps partially written bytes out of
/// final names. Hard-link publication refuses existing immutable files.
struct Staged {
    target: PathBuf,
    path: PathBuf,
    file: fs::File,
}

impl Staged {
    async fn for_path(path: Option<&Path>) -> Result<Option<Self>> {
        let Some(target) = path else {
            return Ok(None);
        };
        let parent = target.parent().context("backup file directory")?;
        fs::create_dir_all(parent).await?;
        let path = parent.join(format!(".writing-{}", uuid::Uuid::new_v4().simple()));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let file = options.open(&path).await?;
        Ok(Some(Self {
            target: target.into(),
            path,
            file,
        }))
    }

    async fn publish(self) -> Result<()> {
        self.file.sync_all().await?;
        let parent = self.target.parent().context("backup file directory")?;
        super::install_file(&self.path, &self.target).await?;
        if let Some(parent) = parent.parent() {
            super::sync_dir(parent).await?;
        }
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub(super) async fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut output = Staged::for_path(Some(path))
        .await?
        .context("backup output path")?;
    output.file.write_all(bytes).await?;
    output.publish().await
}

pub(super) async fn transfer_local(
    source: &Path,
    path: Option<&Path>,
    expected: Option<&Digest>,
) -> Result<Digest> {
    let mut input = fs::File::open(source).await?;
    let metadata = input.metadata().await?;
    ensure!(metadata.is_file(), "backup payload must be a regular file");
    if let Some(expected) = expected {
        ensure!(
            metadata.len() == expected.bytes,
            "backup payload length mismatch"
        );
    }
    let mut output = Staged::for_path(path).await?;
    let mut hash = Sha256::new();
    let mut bytes = 0;
    let mut buf = vec![0; CHUNK];
    loop {
        let n = input.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        ensure!(bytes <= metadata.len(), "backup payload length mismatch");
        hash.update(&buf[..n]);
        if let Some(output) = &mut output {
            output.file.write_all(&buf[..n]).await?;
        }
    }
    let digest = Digest {
        bytes,
        sha256: hex::encode(hash.finalize()),
    };
    ensure!(
        bytes == metadata.len() && expected.is_none_or(|expected| expected == &digest),
        "backup payload checksum or length mismatch"
    );
    if let Some(output) = output {
        output.publish().await?;
    }
    Ok(digest)
}
