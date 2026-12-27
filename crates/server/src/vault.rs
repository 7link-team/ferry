//! Encryption for everything the product must store but must never show:
//! SSH passwords and private keys, Git tokens, and the secret half of a
//! workspace's variables.
//!
//! One master key, XChaCha20-Poly1305, a fresh random nonce per secret, and
//! the row's identity as associated data. The AAD is the part that is easy to
//! leave out and expensive to miss: without it a ciphertext copied from one
//! credential row into another — or into another workspace's row — would still
//! decrypt. With it, a moved ciphertext fails to open.
//!
//! The master key comes from a mounted file, `FERRY_MASTER_KEY`, or the
//! private key file in the data directory.
//!
//! Rotation is a key ring, not a re-encryption pass: set the new key and list
//! the old ones in `FERRY_MASTER_KEY_PREVIOUS` (comma-separated). New values
//! are sealed with the current key only; old values still open with a previous
//! key and move to the current key the next time they are written.
//
// ponytail: one master key, no per-workspace key-wrapping layer. The design
// doc's wrapped-DEK scheme buys crypto-shredding a single workspace by
// destroying its key; nothing needs that yet. Add the layer when workspace
// deletion has to be provably irreversible.

use crate::{
    error::{ApiError, Result},
    i18n::{self, Message},
};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use rand::RngCore;
use std::path::Path;

const KEY_BYTES: usize = 32;
const NONCE_BYTES: usize = 24;
/// Bumped if the scheme ever changes, so old rows stay readable.
const VERSION: u8 = 1;

#[derive(Clone)]
pub struct Vault {
    key: [u8; KEY_BYTES],
    /// Retired keys, only ever used to open.
    previous: Vec<[u8; KEY_BYTES]>,
}

/// Parses `FERRY_MASTER_KEY_PREVIOUS`; an error names the 1-based entry.
fn previous_keys(raw: &str) -> anyhow::Result<Vec<[u8; KEY_BYTES]>> {
    raw.split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .enumerate()
        .map(|(index, entry)| {
            hex::decode(entry)
                .ok()
                .and_then(|bytes| <[u8; KEY_BYTES]>::try_from(bytes.as_slice()).ok())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "FERRY_MASTER_KEY_PREVIOUS 第 {} 个密钥无效：每个旧密钥必须是 64 位十六进制字符（32 字节），以逗号分隔。",
                        index + 1
                    )
                })
        })
        .collect()
}

pub(crate) struct KeySources {
    current: Option<String>,
    previous: Vec<[u8; KEY_BYTES]>,
}

impl KeySources {
    pub(crate) fn read() -> anyhow::Result<Self> {
        let (env, file) = configured_sources("FERRY_MASTER_KEY", "FERRY_MASTER_KEY_FILE")?;
        let current = merge_sources(env, file, |key| {
            anyhow::ensure!(
                key.len() == KEY_BYTES * 2 && key.bytes().all(|byte| byte.is_ascii_hexdigit()),
                key_source_error("vault.keySourceInvalid", "FERRY_MASTER_KEY")
            );
            Ok(key.to_ascii_lowercase())
        })?;
        let (env, file) = configured_sources(
            "FERRY_MASTER_KEY_PREVIOUS",
            "FERRY_MASTER_KEY_PREVIOUS_FILE",
        )?;
        let previous = merge_sources(env, file, previous_keys)?.unwrap_or_default();
        Ok(Self { current, previous })
    }

    pub(crate) fn current(&self) -> Option<&str> {
        self.current.as_deref()
    }
}

fn configured_sources(env: &str, file: &str) -> anyhow::Result<(Option<String>, Option<String>)> {
    let env = match std::env::var(env) {
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => None,
        Err(error) => return Err(error.into()),
    };
    let file = std::env::var_os(file)
        .map(|path| read_key_file(Path::new(&path), file))
        .transpose()?;
    Ok((env, file))
}

fn read_key_file(path: &Path, setting: &str) -> anyhow::Result<String> {
    use anyhow::Context as _;
    use std::io::Read as _;
    let mut input = std::fs::File::open(path).with_context(|| format!("cannot open {setting}"))?;
    let meta = input.metadata()?;
    anyhow::ensure!(
        meta.is_file(),
        key_source_error("vault.keySourceFileMode", setting)
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        anyhow::ensure!(
            meta.permissions().mode() & 0o7777 == 0o600,
            key_source_error("vault.keySourceFileMode", setting)
        );
    }
    let mut value = String::new();
    input.read_to_string(&mut value)?;
    Ok(value)
}

fn key_source_error(key: &'static str, setting: &str) -> String {
    i18n::render(
        i18n::current_locale(),
        &Message::new(key).with("setting", setting),
    )
}

fn merge_sources<T: PartialEq>(
    env: Option<String>,
    file: Option<String>,
    parse: impl Fn(&str) -> anyhow::Result<T>,
) -> anyhow::Result<Option<T>> {
    let env = env.as_deref().map(str::trim).map(&parse).transpose()?;
    let file = file.as_deref().map(str::trim).map(parse).transpose()?;
    if let (Some(env), Some(file)) = (&env, &file) {
        anyhow::ensure!(env == file, i18n::message("vault.keySourceConflict"));
    }
    Ok(file.or(env))
}

impl Vault {
    pub(crate) fn key_ids(&self) -> Vec<String> {
        use sha2::{Digest, Sha256};
        let mut ids: Vec<_> = std::iter::once(&self.key)
            .chain(&self.previous)
            .map(|key| hex::encode(Sha256::digest(key)))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// An explicitly configured key wins; otherwise a key file in the data directory,
    /// generated on first run.
    ///
    /// Generating it is safe in every deployment because the key lands beside
    /// the database it protects: whatever makes the data durable makes the key
    /// durable, and losing the directory loses both. In Docker that directory
    /// is the `/data` volume. An earlier version refused to start in server
    /// mode on the theory that a container restart would lose a generated key
    /// — it would not, the volume is the whole point — and the only effect was
    /// that `docker compose up` failed out of the box.
    ///
    /// Supplying `FERRY_MASTER_KEY` is still the better operational choice: it
    /// keeps the key out of the backup that contains the ciphertext.
    pub fn open(data_dir: &Path, server_mode: bool) -> anyhow::Result<Self> {
        Self::open_with(data_dir, server_mode, KeySources::read()?)
    }

    pub(crate) fn open_with(
        data_dir: &Path,
        server_mode: bool,
        sources: KeySources,
    ) -> anyhow::Result<Self> {
        let mut vault = Self::open_current(data_dir, server_mode, sources.current())?;
        vault.previous = sources.previous;
        Ok(vault)
    }

    fn open_current(
        data_dir: &Path,
        server_mode: bool,
        configured: Option<&str>,
    ) -> anyhow::Result<Self> {
        if let Some(configured) = configured {
            let mut key = [0; KEY_BYTES];
            hex::decode_to_slice(configured, &mut key)?;
            return Ok(Self::current(key));
        }

        let path = data_dir.join("master.key");
        if let Ok(stored) = std::fs::read_to_string(&path) {
            let bytes = hex::decode(stored.trim())
                .map_err(|_| anyhow::anyhow!("{} 内容损坏，无法解析为密钥。", path.display()))?;
            let key: [u8; KEY_BYTES] = bytes
                .as_slice()
                .try_into()
                .map_err(|_| anyhow::anyhow!("{} 不是 32 字节密钥。", path.display()))?;
            return Ok(Self::current(key));
        }

        let mut key = [0u8; KEY_BYTES];
        rand::thread_rng().fill_bytes(&mut key);
        write_private(&path, &hex::encode(key))?;
        if server_mode {
            // Worth saying out loud once: the key is now inside the same
            // volume as the ciphertext, so a backup of that volume is also a
            // backup of the key. An operator who wants them separated sets
            // FERRY_MASTER_KEY instead.
            tracing::warn!(
                path = %path.display(),
                "已自动生成主密钥并保存在数据目录中。该目录的备份同时包含密文与密钥；\
                 若要分开保管，请改用 FERRY_MASTER_KEY 环境变量。"
            );
        } else {
            tracing::info!(path = %path.display(), "已生成本机主密钥");
        }
        Ok(Self::current(key))
    }

    fn current(key: [u8; KEY_BYTES]) -> Self {
        Self {
            key,
            previous: Vec::new(),
        }
    }

    fn cipher(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new((&self.key).into())
    }

    /// `v1.<nonce-hex>.<ciphertext-hex>`. `aad` binds the ciphertext to the row
    /// it belongs to; pass the same value to `open_secret`.
    pub fn seal(&self, plaintext: &str, aad: &str) -> Result<String> {
        self.seal_bytes(plaintext.as_bytes(), aad)
    }

    pub(crate) fn seal_bytes(&self, plaintext: &[u8], aad: &str) -> Result<String> {
        let mut nonce = [0u8; NONCE_BYTES];
        rand::thread_rng().fill_bytes(&mut nonce);
        let sealed = self
            .cipher()
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: plaintext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| {
                ApiError::localized(
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    crate::i18n::Message::new("vault.encryptionFailed"),
                )
            })?;
        Ok(format!(
            "v{VERSION}.{}.{}",
            hex::encode(nonce),
            hex::encode(sealed)
        ))
    }

    pub fn open_secret(&self, stored: &str, aad: &str) -> Result<String> {
        decode_text(self.open_bytes(stored, aad)?)
    }

    pub(crate) fn open_proof(&self, stored: &str, aad: &str) -> Result<String> {
        if crate::node::is_cluster_machine() {
            decode_text(self.open_with_previous(stored, aad, &[])?)
        } else {
            self.open_secret(stored, aad)
        }
    }

    pub(crate) fn open_bytes(&self, stored: &str, aad: &str) -> Result<Vec<u8>> {
        self.open_with_previous(stored, aad, &self.previous)
    }

    fn open_with_previous(
        &self,
        stored: &str,
        aad: &str,
        previous: &[[u8; KEY_BYTES]],
    ) -> Result<Vec<u8>> {
        let mut parts = stored.splitn(3, '.');
        let version = parts.next().unwrap_or_default();
        let (Some(nonce), Some(body)) = (parts.next(), parts.next()) else {
            return Err(broken());
        };
        if version != format!("v{VERSION}") {
            return Err(broken());
        }
        let nonce = hex::decode(nonce).map_err(|_| broken())?;
        let body = hex::decode(body).map_err(|_| broken())?;
        if nonce.len() != NONCE_BYTES {
            return Err(broken());
        }
        let nonce = XNonce::from(<[u8; NONCE_BYTES]>::try_from(&nonce[..]).map_err(|_| broken())?);
        std::iter::once(&self.key)
            .chain(previous)
            .find_map(|key| {
                XChaCha20Poly1305::new(key.into())
                    .decrypt(
                        &nonce,
                        Payload {
                            msg: &body,
                            aad: aad.as_bytes(),
                        },
                    )
                    .ok()
            })
            // A wrong master key and a tampered or relocated row are the same
            // failure here on purpose: the response must not say which.
            .ok_or_else(broken)
    }
}

fn broken() -> ApiError {
    ApiError::localized(
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        crate::i18n::Message::new("vault.decryptionFailed"),
    )
}

fn decode_text(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).map_err(|_| broken())
}

/// The identity a secret is bound to. Changing the shape invalidates existing
/// rows, so it is written once, here.
pub fn aad(workspace_id: &str, resource: &str, id: &str) -> String {
    format!("{workspace_id}/{resource}/{id}")
}

fn write_private(path: &Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> Vault {
        Vault {
            key: [7u8; KEY_BYTES],
            previous: Vec::new(),
        }
    }

    #[test]
    fn backup_key_ids_are_stable_across_rotation_and_hide_key_bytes() {
        use sha2::{Digest, Sha256};
        let first = [1u8; KEY_BYTES];
        let second = [2u8; KEY_BYTES];
        let before = Vault {
            key: first,
            previous: vec![second],
        };
        let after = Vault {
            key: second,
            previous: vec![first, first],
        };
        let ids = before.key_ids();
        assert_eq!(ids, after.key_ids());
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&hex::encode(Sha256::digest(first))));
        assert!(!ids.contains(&hex::encode(first)));
    }

    #[test]
    fn vault_reads_previous_keys() {
        let a = [1u8; KEY_BYTES];
        let b = [2u8; KEY_BYTES];
        let old = Vault {
            key: a,
            previous: Vec::new(),
        };
        let sealed = old.seal("rotated", "aad").unwrap();
        let rotated = Vault {
            key: b,
            previous: vec![a],
        };
        assert_eq!(rotated.open_secret(&sealed, "aad").unwrap(), "rotated");
        // A moved ciphertext still fails under every key.
        assert!(rotated.open_secret(&sealed, "other").is_err());
        let forgotten = Vault {
            key: b,
            previous: Vec::new(),
        };
        assert!(forgotten.open_secret(&sealed, "aad").is_err());
        // New values are always sealed with the current key.
        let fresh = rotated.seal("fresh", "aad").unwrap();
        assert_eq!(forgotten.open_secret(&fresh, "aad").unwrap(), "fresh");
        assert!(old.open_secret(&fresh, "aad").is_err());
    }

    #[test]
    fn previous_keys_are_parsed_and_errors_name_the_entry() {
        let a = hex::encode([1u8; KEY_BYTES]);
        let b = hex::encode([2u8; KEY_BYTES]);
        assert!(previous_keys("").unwrap().is_empty());
        assert_eq!(
            previous_keys(&format!(" {a} , {b} ,")).unwrap(),
            vec![[1u8; KEY_BYTES], [2u8; KEY_BYTES]]
        );
        let error = previous_keys(&format!("{a},nothex"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("FERRY_MASTER_KEY_PREVIOUS"), "{error}");
        assert!(error.contains('2'), "{error}");
        let error = previous_keys(&format!("{a},{b},abcd"))
            .unwrap_err()
            .to_string();
        assert!(error.contains('3'), "{error}");
    }

    /// The property the whole scheme rests on: a restart must find the same
    /// key, or every stored credential becomes unreadable.
    #[test]
    fn a_generated_key_survives_a_restart_and_still_opens_old_secrets() {
        let dir = std::env::temp_dir().join(format!("ferry-vault-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(dir.join("master.key"));
        // SAFETY: single-threaded test; the variable must be absent so the
        // file path is exercised rather than the env path.
        unsafe { std::env::remove_var("FERRY_MASTER_KEY") };

        let first = Vault::open(&dir, true).unwrap();
        let sealed = first
            .seal("a-password", &aad("ws", "credentials", "c1"))
            .unwrap();

        // A second process against the same data directory — i.e. a restart.
        let second = Vault::open(&dir, true).unwrap();
        assert_eq!(
            second
                .open_secret(&sealed, &aad("ws", "credentials", "c1"))
                .unwrap(),
            "a-password"
        );
        assert_eq!(first.key, second.key);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("master.key"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(
                mode & 0o777,
                0o600,
                "the key file must not be world-readable"
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_secret_round_trips() {
        let v = vault();
        let sealed = v
            .seal("hunter2-correct-horse", "ws/credentials/c1")
            .unwrap();
        assert_eq!(
            v.open_secret(&sealed, "ws/credentials/c1").unwrap(),
            "hunter2-correct-horse"
        );
    }

    #[test]
    fn mounted_and_environment_sources_must_agree() {
        let key = hex::encode([1u8; KEY_BYTES]);
        let old = hex::encode([2u8; KEY_BYTES]);
        assert_eq!(
            merge_sources(Some(key.clone()), Some(format!("{key}\n")), previous_keys).unwrap(),
            Some(vec![[1; KEY_BYTES]]),
        );
        assert!(
            merge_sources(
                Some(key.clone()),
                Some(format!("{key},{old}")),
                previous_keys,
            )
            .is_err()
        );
        assert_eq!(
            merge_sources(None, Some(old), previous_keys).unwrap(),
            Some(vec![[2; KEY_BYTES]]),
        );
    }

    #[tokio::test]
    async fn old_keys_can_read_rows_but_cannot_authenticate_cluster_requests() {
        let old = vault();
        let current = Vault {
            key: [8; KEY_BYTES],
            previous: vec![old.key],
        };
        let old_ciphertext = old.seal("proof", "platform/reauth").unwrap();
        assert_eq!(
            current
                .open_secret(&old_ciphertext, "platform/reauth")
                .unwrap(),
            "proof"
        );
        assert!(
            current
                .open_proof(&old_ciphertext, "platform/reauth")
                .is_ok()
        );
        let new_ciphertext = current.seal("proof", "platform/reauth").unwrap();
        crate::node::TEST_CLUSTER_MACHINE
            .scope((), async {
                assert!(
                    current
                        .open_proof(&old_ciphertext, "platform/reauth")
                        .is_err()
                );
                assert_eq!(
                    current
                        .open_proof(&new_ciphertext, "platform/reauth")
                        .unwrap(),
                    "proof"
                );
            })
            .await;
    }

    #[cfg(unix)]
    #[test]
    fn mounted_secret_reader_requires_private_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        let mounted = tempfile::NamedTempFile::new().unwrap();
        let key = hex::encode([3u8; KEY_BYTES]);
        std::fs::write(mounted.path(), &key).unwrap();
        assert_eq!(
            read_key_file(mounted.path(), "FERRY_MASTER_KEY_FILE").unwrap(),
            key
        );
        std::fs::set_permissions(mounted.path(), std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_key_file(mounted.path(), "FERRY_MASTER_KEY_FILE").is_err());
    }

    #[test]
    fn the_stored_form_never_contains_the_plaintext() {
        let sealed = vault()
            .seal("super-secret-value", "ws/credentials/c1")
            .unwrap();
        assert!(!sealed.contains("super-secret-value"));
        assert!(sealed.starts_with("v1."));
    }

    #[test]
    fn the_same_plaintext_seals_differently_every_time() {
        // A deterministic ciphertext would leak that two hosts share a password.
        let v = vault();
        let a = v.seal("same", "ws/credentials/c1").unwrap();
        let b = v.seal("same", "ws/credentials/c1").unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn a_ciphertext_moved_to_another_row_will_not_open() {
        let v = vault();
        let sealed = v.seal("secret", &aad("ws-a", "credentials", "c1")).unwrap();
        // Same vault, different row: this is the attack the AAD exists to stop.
        assert!(
            v.open_secret(&sealed, &aad("ws-a", "credentials", "c2"))
                .is_err()
        );
        assert!(
            v.open_secret(&sealed, &aad("ws-b", "credentials", "c1"))
                .is_err()
        );
        assert!(
            v.open_secret(&sealed, &aad("ws-a", "variables", "c1"))
                .is_err()
        );
        // And the row it belongs to still opens.
        assert_eq!(
            v.open_secret(&sealed, &aad("ws-a", "credentials", "c1"))
                .unwrap(),
            "secret"
        );
    }

    #[test]
    fn another_master_key_cannot_read_it() {
        let sealed = vault().seal("secret", "aad").unwrap();
        let other = Vault {
            key: [9u8; KEY_BYTES],
            previous: Vec::new(),
        };
        assert!(other.open_secret(&sealed, "aad").is_err());
    }

    #[test]
    fn tampering_is_detected_rather_than_returning_garbage() {
        let v = vault();
        let sealed = v.seal("secret", "aad").unwrap();
        // Flip the last ciphertext nibble.
        let mut bytes: Vec<char> = sealed.chars().collect();
        let last = bytes.len() - 1;
        bytes[last] = if bytes[last] == '0' { '1' } else { '0' };
        let tampered: String = bytes.into_iter().collect();
        assert!(v.open_secret(&tampered, "aad").is_err());
    }

    #[test]
    fn malformed_stored_values_are_refused_without_panicking() {
        let v = vault();
        for bad in [
            "",
            "v1",
            "v1.",
            "v1.zz.zz",
            "v2.00.00",
            "garbage",
            "v1.00.",
            &"v1.".repeat(9),
        ] {
            assert!(v.open_secret(bad, "aad").is_err(), "{bad}");
        }
    }

    #[test]
    fn decryption_failure_has_a_localized_identity_without_exposing_ciphertext() {
        let error = vault()
            .open_secret("malformed-private-ciphertext", "private-aad")
            .unwrap_err();
        assert_eq!(error.0, axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(error.2.as_ref().unwrap().key, "vault.decryptionFailed");
        let mut translations = std::collections::HashSet::new();
        for locale in crate::i18n::Locale::ALL {
            let text = error.render(locale);
            assert!(!text.contains("private"));
            translations.insert(text);
        }
        assert_eq!(translations.len(), 6);
    }
}
