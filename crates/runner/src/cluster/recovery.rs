use super::{
    certificates::{self, Recovery},
    node::Store,
};
use anyhow::{Context, anyhow, bail, ensure};
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    path::Path,
    sync::OnceLock,
};
use zeroize::Zeroizing;

const HEADER: &[u8] = b"FERRY-RECOVERY\x01";
const SALT_BYTES: usize = 16;
const NONCE_BYTES: usize = 24;
const MAX_FILE_BYTES: usize = 1024 * 1024;
const MAX_PASSPHRASE_BYTES: usize = 4096;

#[derive(Serialize, Deserialize)]
pub(super) struct RecoveryBundle {
    pub(super) cluster_id: String,
    pub(super) master_key: String,
    pub(super) previous_master_keys: Vec<String>,
    pub(super) authority: Recovery,
}

pub(super) fn message(key: &str) -> &'static str {
    static TEXT: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    let messages = TEXT.get_or_init(|| {
        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|key| std::env::var(key).ok())
            .find(|value| !value.is_empty())
            .unwrap_or_default()
            .to_ascii_lowercase()
            .replace('_', "-");
        let source = if locale.starts_with("zh-tw") || locale.starts_with("zh-hk") {
            include_str!("../../../server/src/i18n/runner-zh-TW.json")
        } else if locale.starts_with("zh") {
            include_str!("../../../server/src/i18n/runner-zh-CN.json")
        } else if locale.starts_with("ms") {
            include_str!("../../../server/src/i18n/runner-ms-MY.json")
        } else if locale.starts_with("ja") {
            include_str!("../../../server/src/i18n/runner-ja-JP.json")
        } else if locale.starts_with("ko") {
            include_str!("../../../server/src/i18n/runner-ko-KR.json")
        } else {
            include_str!("../../../server/src/i18n/runner-en-US.json")
        };
        serde_json::from_str(source).expect("runner translations")
    });
    &messages[key]
}

fn cipher(passphrase: &[u8], salt: &[u8]) -> anyhow::Result<XChaCha20Poly1305> {
    // The parameters belong to format 1 and must stay stable across upgrades.
    let params = Params::new(19 * 1024, 2, 1, Some(32)).expect("valid Argon2 parameters");
    let mut key = Zeroizing::new([0; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase, salt, &mut *key)
        .map_err(|_| anyhow!(message("runner.recoveryEncrypt")))?;
    Ok(XChaCha20Poly1305::new((&*key).into()))
}

fn seal(bundle: &RecoveryBundle, passphrase: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut random = [0; SALT_BYTES + NONCE_BYTES];
    getrandom::fill(&mut random).map_err(|_| anyhow!(message("runner.recoveryEncrypt")))?;
    let (salt, nonce) = random.split_at(SALT_BYTES);
    let nonce: [u8; NONCE_BYTES] = nonce.try_into()?;
    let plain = Zeroizing::new(serde_json::to_vec(bundle)?);
    let encrypted = cipher(passphrase, salt)?
        .encrypt(
            &XNonce::from(nonce),
            Payload {
                msg: &plain,
                aad: HEADER,
            },
        )
        .map_err(|_| anyhow!(message("runner.recoveryEncrypt")))?;
    let bytes = [HEADER, &random, &encrypted].concat();
    ensure!(
        bytes.len() <= MAX_FILE_BYTES,
        message("runner.recoveryFormat")
    );
    Ok(bytes)
}

fn open(bytes: &[u8], passphrase: &[u8]) -> anyhow::Result<RecoveryBundle> {
    let malformed = || anyhow!(message("runner.recoveryFormat"));
    let rest = bytes.strip_prefix(HEADER).ok_or_else(malformed)?;
    let (salt, rest) = rest.split_at_checked(SALT_BYTES).ok_or_else(malformed)?;
    let (nonce, encrypted) = rest.split_at_checked(NONCE_BYTES).ok_or_else(malformed)?;
    let nonce: [u8; NONCE_BYTES] = nonce.try_into()?;
    let plain = Zeroizing::new(
        cipher(passphrase, salt)?
            .decrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: encrypted,
                    aad: HEADER,
                },
            )
            .map_err(|_| anyhow!(message("runner.recoveryDecrypt")))?,
    );
    let bundle: RecoveryBundle = serde_json::from_slice(&plain).map_err(|_| malformed())?;
    bundle.validate().map_err(|_| malformed())?;
    Ok(bundle)
}

impl RecoveryBundle {
    fn validate(&self) -> anyhow::Result<()> {
        let valid_hex = |value: &str, len| {
            value.len() == len && value.bytes().all(|byte| byte.is_ascii_hexdigit())
        };
        ensure!(
            valid_hex(&self.cluster_id, 32),
            message("runner.recoveryFormat")
        );
        ensure!(
            std::iter::once(&self.master_key)
                .chain(&self.previous_master_keys)
                .all(|key| valid_hex(key, 64)),
            message("runner.recoveryFormat")
        );
        certificates::der(&self.authority.ca_certificate)?;
        ferry_protocol::cluster::certificates::public_key(&self.authority.ca_private_key)?;
        Ok(())
    }
}

pub(super) fn read(path: &Path, passphrase_file: Option<&Path>) -> anyhow::Result<RecoveryBundle> {
    let mut bytes = Vec::new();
    File::open(path)
        .with_context(|| path.display().to_string())?
        .take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_FILE_BYTES,
        message("runner.recoveryFormat")
    );
    ensure!(bytes.starts_with(HEADER), message("runner.recoveryFormat"));
    open(&bytes, &passphrase(passphrase_file, false)?)
}

pub(super) fn export(
    dir: &Path,
    path: &Path,
    passphrase_file: Option<&Path>,
) -> anyhow::Result<()> {
    let passphrase = passphrase(passphrase_file, true)?;
    let bytes = encrypted_file(dir, &passphrase)?;
    write(path, &bytes)?;
    println!("{} {}", message("runner.recoveryExported"), path.display());
    Ok(())
}

pub(super) fn encrypted_file(dir: &Path, passphrase: &[u8]) -> anyhow::Result<Vec<u8>> {
    ensure!(
        !passphrase.is_empty() && passphrase.len() <= MAX_PASSPHRASE_BYTES,
        message("runner.recoveryFormat")
    );
    let node = Store::load(dir)?
        .context(message("runner.recoveryNode"))?
        .get();
    let bundle = RecoveryBundle {
        cluster_id: node.cluster_id,
        master_key: node.master_key,
        previous_master_keys: node.previous_master_keys,
        authority: Recovery {
            ca_certificate: node.certificates.ca,
            ca_private_key: node
                .certificates
                .ca_key
                .context(message("runner.recoveryNoCa"))?,
        },
    };
    bundle.validate()?;
    seal(&bundle, passphrase)
}

fn write(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut pending = tempfile::NamedTempFile::new_in(parent)?;
    pending.write_all(bytes)?;
    pending.as_file().sync_all()?;
    pending
        .persist_noclobber(path)
        .with_context(|| path.display().to_string())?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

fn passphrase(file: Option<&Path>, confirm: bool) -> anyhow::Result<Zeroizing<Vec<u8>>> {
    read_secret(
        file,
        confirm,
        "runner.recoveryPrompt",
        "runner.recoveryRepeat",
        "runner.recoveryPassphrase",
    )
}

#[cfg(target_os = "linux")]
pub(super) fn admin_password(file: Option<&Path>) -> anyhow::Result<Zeroizing<Vec<u8>>> {
    let bytes = read_secret(
        file,
        true,
        "runner.recoverAdminPrompt",
        "runner.recoverAdminRepeat",
        "runner.recoverAdminPassword",
    )?;
    ensure!(
        std::str::from_utf8(&bytes).is_ok(),
        message("runner.recoverAdminPassword")
    );
    Ok(bytes)
}

fn read_secret(
    file: Option<&Path>,
    confirm: bool,
    prompt: &str,
    repeat: &str,
    invalid: &str,
) -> anyhow::Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::new());
    if let Some(path) = file {
        File::open(path)
            .with_context(|| path.display().to_string())?
            .take(MAX_PASSPHRASE_BYTES as u64 + 3)
            .read_to_end(&mut bytes)?;
        if bytes.pop_if(|byte| *byte == b'\n').is_some() {
            bytes.pop_if(|byte| *byte == b'\r');
        }
    } else {
        read_terminal(message(prompt), &mut bytes)?;
        if confirm {
            let mut repeated = Zeroizing::new(Vec::new());
            read_terminal(message(repeat), &mut repeated)?;
            ensure!(
                bytes.as_slice() == repeated.as_slice(),
                message("runner.recoveryMismatch")
            );
        }
    }
    ensure!(
        !bytes.is_empty()
            && bytes.len() <= MAX_PASSPHRASE_BYTES
            && !bytes.iter().any(|&byte| matches!(byte, b'\r' | b'\n')),
        message(invalid)
    );
    Ok(bytes)
}

#[cfg(unix)]
fn read_terminal(prompt: &str, bytes: &mut Vec<u8>) -> anyhow::Result<()> {
    use std::os::fd::AsRawFd;

    struct Terminal(File, libc::termios);
    impl Drop for Terminal {
        fn drop(&mut self) {
            // This also restores echo if input fails or the user presses Ctrl+C.
            unsafe { libc::tcsetattr(self.0.as_raw_fd(), libc::TCSAFLUSH, &self.1) };
            let _ = self.0.write_all(b"\n");
        }
    }

    let tty = File::options()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .context(message("runner.recoveryTerminal"))?;
    let fd = tty.as_raw_fd();
    let mut settings = std::mem::MaybeUninit::uninit();
    if unsafe { libc::tcgetattr(fd, settings.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let settings = unsafe { settings.assume_init() };
    let mut hidden = settings;
    hidden.c_lflag &= !(libc::ECHO | libc::ICANON | libc::ISIG | libc::IEXTEN);
    hidden.c_cc[libc::VMIN] = 1;
    hidden.c_cc[libc::VTIME] = 0;
    if unsafe { libc::tcsetattr(fd, libc::TCSAFLUSH, &hidden) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let mut tty = Terminal(tty, settings);
    write!(tty.0, "{prompt} ")?;
    loop {
        let mut byte = [0];
        tty.0.read_exact(&mut byte)?;
        match byte[0] {
            b'\r' | b'\n' => return Ok(()),
            3 | 4 => bail!(message("runner.recoveryCancelled")),
            8 | 127 => while bytes.pop().is_some_and(|byte| byte & 0xc0 == 0x80) {},
            byte => {
                ensure!(
                    bytes.len() < MAX_PASSPHRASE_BYTES,
                    message("runner.recoveryPassphrase")
                );
                bytes.push(byte);
            }
        }
    }
}

#[cfg(not(unix))]
fn read_terminal(_prompt: &str, _bytes: &mut Vec<u8>) -> anyhow::Result<()> {
    bail!(message("runner.recoveryTerminal"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn administrator_password_file_accepts_one_utf8_line() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), b"admin-password\r\n").unwrap();
        assert_eq!(
            admin_password(Some(file.path())).unwrap().as_slice(),
            b"admin-password"
        );
        for invalid in [&b"\n"[..], &b"first\nsecond"[..], &b"\xff"[..]] {
            std::fs::write(file.path(), invalid).unwrap();
            assert!(admin_password(Some(file.path())).is_err());
        }
    }

    #[test]
    fn encrypted_export_recovers_every_key_and_rejects_wrong_passphrase_or_tampering() {
        let cluster_id = "1a".repeat(16);
        let authority =
            ferry_protocol::cluster::certificates::create_authority(&cluster_id).unwrap();
        let bundle = RecoveryBundle {
            cluster_id,
            master_key: "bb".repeat(32),
            previous_master_keys: vec!["cc".repeat(32), "dd".repeat(32)],
            authority: Recovery {
                ca_certificate: authority.certificate,
                ca_private_key: authority.key,
            },
        };
        let passphrase = b"test passphrase";
        let mut encrypted = seal(&bundle, passphrase).unwrap();
        let another = seal(&bundle, passphrase).unwrap();
        assert_ne!(encrypted, another);
        assert!(
            !encrypted
                .windows(64)
                .any(|bytes| bytes == bundle.master_key.as_bytes())
        );
        let read = open(&encrypted, passphrase).unwrap();
        assert_eq!(read.cluster_id, bundle.cluster_id);
        assert_eq!(read.master_key, bundle.master_key);
        assert_eq!(read.previous_master_keys, bundle.previous_master_keys);
        assert_eq!(
            read.authority.ca_certificate,
            bundle.authority.ca_certificate
        );
        assert_eq!(
            read.authority.ca_private_key,
            bundle.authority.ca_private_key
        );
        assert!(open(&encrypted, b"wrong passphrase").is_err());
        *encrypted.last_mut().unwrap() ^= 1;
        assert!(open(&encrypted, passphrase).is_err());
        assert!(open(&encrypted[..HEADER.len()], passphrase).is_err());
        encrypted[HEADER.len() - 1] += 1;
        assert!(open(&encrypted, passphrase).is_err());
    }

    #[test]
    fn export_does_not_replace_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recovery.ferry");
        write(&path, b"first").unwrap();
        assert!(write(&path, b"second").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn a_passphrase_file_supplies_exactly_one_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("passphrase");
        std::fs::write(&path, b" preserve spaces \r\n").unwrap();
        assert_eq!(
            passphrase(Some(&path), false).unwrap().as_slice(),
            b" preserve spaces "
        );
        for invalid in [b"\n".as_slice(), b"passphrase\nextra", b"pass\rphrase"] {
            std::fs::write(&path, invalid).unwrap();
            assert!(passphrase(Some(&path), false).is_err());
        }
    }
}
