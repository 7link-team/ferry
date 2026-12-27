//! Versioned receipt for one terminal generation, under the installation's owner lock.
#![allow(dead_code)] // The owner and its installation lock arrive in package 4.

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const VERSION: u32 = 1;
const MAX_RECEIPT_BYTES: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BootId([u8; 16]);

impl BootId {
    pub(crate) fn current() -> Result<Self> {
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            let bytes = super::windows::boot_identifier()?;
            ensure!(bytes != [0; 16], "Windows returned an empty boot identity");
            Ok(Self(bytes))
        }
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        anyhow::bail!("unsupported");
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Key {
    pub deployment_id: String,
    pub installation_id: String,
    pub host_id: i64,
    pub conversation_id: i64,
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    pub key: Key,
    pub request_id: String,
    pub native_id: String,
    pub request_hash: String,
    pub workspace_id: i64,
    pub owner_id: i64,
    pub login_id: i64,
    pub agent_id: i64,
    pub revision_id: i64,
    pub cwd: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
pub(crate) enum Proof {
    NeverStarted,
    JobEmpty { exit_code: u32 },
    BootChanged,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "phase", deny_unknown_fields)]
pub(crate) enum Stage {
    Reserved,
    Created {
        pid: u32,
    },
    Bound {
        pid: u32,
        file_key: String,
    },
    Stopping {
        pid: Option<u32>,
        file_key: Option<String>,
    },
    Proven {
        proof: Proof,
        pid: Option<u32>,
        file_key: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    version: u32,
    binding: Binding,
    boot: BootId,
    stage: Stage,
    #[serde(default)]
    confirmed_archive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    record_path: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Recovery {
    Unknown,
    Proven(Proof),
}

pub(crate) struct Journal {
    path: PathBuf,
    receipt: Receipt,
    // A restarted owner cannot infer whether a Reserved receipt reached CreateProcessW.
    fresh: bool,
}

fn lowercase_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn canonical_uuid(value: &str) -> Option<uuid::Uuid> {
    let uuid = uuid::Uuid::parse_str(value).ok()?;
    (uuid.hyphenated().to_string() == value).then_some(uuid)
}

impl Receipt {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.version == VERSION,
            "unsupported terminal journal version"
        );
        let b = &self.binding;
        ensure!(
            b.key.host_id > 0
                && b.key.conversation_id > 0
                && b.key.generation == 1
                && !b.key.deployment_id.is_empty()
                && b.key.deployment_id.len() <= 128
                && !b.key.installation_id.is_empty()
                && b.key.installation_id.len() <= 128
                && b.key.installation_id.is_ascii()
                && b.workspace_id > 0
                && b.owner_id > 0
                && b.login_id > 0
                && b.agent_id > 0
                && b.revision_id > 0
                && !b.cwd.is_empty()
                && b.cwd.len() <= 4096
                && canonical_uuid(&b.request_id)
                    .is_some_and(|id| id.get_version_num() == 7
                        && id.get_variant() == uuid::Variant::RFC4122)
                && canonical_uuid(&b.native_id).is_some()
                && lowercase_hex(&b.request_hash)
                && self.boot.0 != [0; 16],
            "invalid terminal journal identity",
        );
        let (pid, file_key) = match &self.stage {
            Stage::Reserved => (None, None),
            Stage::Created { pid } => (Some(*pid), None),
            Stage::Bound { pid, file_key } => (Some(*pid), Some(file_key.as_str())),
            Stage::Stopping { pid, file_key } | Stage::Proven { pid, file_key, .. } => {
                (*pid, file_key.as_deref())
            }
        };
        ensure!(
            pid != Some(0) && file_key.is_none_or(|value| pid.is_some() && lowercase_hex(value)),
            "invalid terminal journal stage"
        );
        ensure!(
            self.record_path
                .as_ref()
                .is_none_or(|path| pid.is_some() && path.is_absolute()),
            "invalid verified record path"
        );
        ensure!(
            !self.confirmed_archive
                || matches!(self.stage, Stage::Stopping { .. } | Stage::Proven { .. }),
            "terminal archive requires a sealed generation"
        );
        match self.stage {
            Stage::Proven {
                proof: Proof::NeverStarted,
                ..
            } => ensure!(pid.is_none(), "invalid never-started receipt"),
            Stage::Proven {
                proof: Proof::JobEmpty { .. },
                ..
            } => ensure!(pid.is_some(), "invalid Job-empty receipt"),
            _ => {}
        }
        Ok(())
    }
}

impl Journal {
    /// The caller serializes all activity on this path under the installation owner lock.
    /// The parent directory must already exist in the installation's local state.
    pub(crate) fn reserve(path: &Path, binding: Binding, boot: BootId) -> Result<Self> {
        let receipt = Receipt {
            version: VERSION,
            binding,
            boot,
            stage: Stage::Reserved,
            confirmed_archive: false,
            record_path: None,
        };
        let receipt = persist(path, &receipt, false)?;
        Ok(Self {
            path: path.into(),
            receipt,
            fresh: true,
        })
    }

    pub(crate) fn open(path: &Path, key: &Key) -> Result<Self> {
        let receipt = read(path)?;
        ensure!(&receipt.binding.key == key, "wrong terminal journal scope");
        Ok(Self {
            path: path.into(),
            receipt,
            fresh: false,
        })
    }

    pub(super) fn has_exit_proof(path: &Path) -> Result<bool> {
        let receipt = read(path)?;
        let filename = format!("{}.json", receipt.binding.key.conversation_id);
        Ok(path.file_name() == Some(std::ffi::OsStr::new(&filename))
            && matches!(receipt.stage, Stage::Proven { .. }))
    }

    pub(crate) fn binding(&self) -> &Binding {
        &self.receipt.binding
    }

    pub(crate) fn stage(&self) -> &Stage {
        &self.receipt.stage
    }

    pub(super) fn record_path(&self) -> Option<&Path> {
        self.receipt.record_path.as_deref()
    }

    pub(super) fn verify_record_path(
        &mut self,
        path: &Path,
        file_key: Option<String>,
    ) -> Result<()> {
        let Stage::Created { pid } = self.stage() else {
            anyhow::bail!("terminal hook requires a created Job");
        };
        ensure!(
            self.record_path().is_none(),
            "terminal hook already verified"
        );
        let stage = file_key.map_or_else(
            || self.stage().clone(),
            |file_key| Stage::Bound {
                pid: *pid,
                file_key,
            },
        );
        self.replace(Receipt {
            stage,
            record_path: Some(path.to_owned()),
            ..self.receipt.clone()
        })
    }

    pub(crate) fn recovery(&self, current_boot: BootId) -> Recovery {
        if let Stage::Proven { proof, .. } = self.receipt.stage {
            Recovery::Proven(proof)
        } else if self.receipt.boot != current_boot {
            Recovery::Proven(Proof::BootChanged)
        } else {
            Recovery::Unknown
        }
    }

    pub(crate) fn created(&mut self, pid: u32) -> Result<()> {
        ensure!(
            self.fresh && matches!(self.stage(), Stage::Reserved),
            "terminal creation is not reserved by this owner"
        );
        // If recording a successful CreateProcessW fails, this reservation cannot
        // subsequently be used as a never-started receipt.
        self.fresh = false;
        self.transition(Stage::Created { pid })
    }

    pub(crate) fn bound(&mut self, file_key: String) -> Result<()> {
        let next = match self.stage() {
            Stage::Created { pid } => Stage::Bound {
                pid: *pid,
                file_key,
            },
            Stage::Stopping {
                pid: Some(pid),
                file_key: None,
            } => Stage::Stopping {
                pid: Some(*pid),
                file_key: Some(file_key),
            },
            Stage::Proven {
                proof,
                pid: Some(pid),
                file_key: None,
            } => Stage::Proven {
                proof: *proof,
                pid: Some(*pid),
                file_key: Some(file_key),
            },
            _ => anyhow::bail!("terminal binding requires a created Job and a first file key"),
        };
        self.transition(next)
    }

    pub(crate) fn stopping(&mut self) -> Result<()> {
        let (pid, file_key) = match self.stage() {
            Stage::Reserved => (None, None),
            Stage::Created { pid } => (Some(*pid), None),
            Stage::Bound { pid, file_key } => (Some(*pid), Some(file_key.clone())),
            Stage::Stopping { .. } => return Ok(()),
            Stage::Proven { .. } => anyhow::bail!("terminal generation already has exit evidence"),
        };
        self.transition(Stage::Stopping { pid, file_key })
    }

    /// Use only after sealing the launch path on this owner, before CreateProcessW can run.
    pub(crate) fn never_started(&mut self) -> Result<()> {
        ensure!(
            self.fresh && matches!(self.stage(), Stage::Stopping { pid: None, .. }),
            "terminal creation may have happened"
        );
        self.transition(Stage::Proven {
            proof: Proof::NeverStarted,
            pid: None,
            file_key: None,
        })?;
        self.fresh = false;
        Ok(())
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    pub(crate) fn job_empty(&mut self, evidence: &super::windows::JobEmpty<'_>) -> Result<()> {
        ensure!(
            evidence.key() == &self.binding().key,
            "wrong terminal Job scope"
        );
        let Stage::Stopping {
            pid: Some(pid),
            file_key,
        } = self.stage()
        else {
            anyhow::bail!("terminal Job evidence requires durable stop intent");
        };
        self.transition(Stage::Proven {
            proof: Proof::JobEmpty {
                exit_code: evidence.exit_code(),
            },
            pid: Some(*pid),
            file_key: file_key.clone(),
        })
    }

    pub(crate) fn record_boot_change(&mut self, current_boot: BootId) -> Result<()> {
        ensure!(
            self.recovery(current_boot) == Recovery::Proven(Proof::BootChanged),
            "terminal boot change is unproven"
        );
        let (pid, file_key) = match self.stage() {
            Stage::Reserved => (None, None),
            Stage::Created { pid } => (Some(*pid), None),
            Stage::Bound { pid, file_key } => (Some(*pid), Some(file_key.clone())),
            Stage::Stopping { pid, file_key } => (*pid, file_key.clone()),
            Stage::Proven { .. } => return Ok(()),
        };
        self.transition(Stage::Proven {
            proof: Proof::BootChanged,
            pid,
            file_key,
        })
    }

    pub(super) fn confirmed_archive(&self) -> bool {
        self.receipt.confirmed_archive
    }

    pub(super) fn confirm_archive(&mut self) -> Result<()> {
        if self.confirmed_archive() {
            return Ok(());
        }
        self.replace(Receipt {
            confirmed_archive: true,
            ..self.receipt.clone()
        })
    }

    fn transition(&mut self, stage: Stage) -> Result<()> {
        self.replace(Receipt {
            stage,
            ..self.receipt.clone()
        })
    }

    fn replace(&mut self, next: Receipt) -> Result<()> {
        let stored = read(&self.path)?;
        if stored == next {
            // A previous attempt may have published the receipt before readback failed.
            self.receipt = stored;
            return Ok(());
        }
        ensure!(
            stored == self.receipt,
            "terminal journal changed under owner"
        );
        self.receipt = persist(&self.path, &next, true)?;
        Ok(())
    }
}

fn read(path: &Path) -> Result<Receipt> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_RECEIPT_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_RECEIPT_BYTES,
        "terminal journal exceeds size limit"
    );
    // Deserialization errors can contain data; expose only the receipt failure.
    let receipt: Receipt =
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid terminal journal"))?;
    receipt.validate()?;
    Ok(receipt)
}

fn persist(path: &Path, receipt: &Receipt, replace: bool) -> Result<Receipt> {
    receipt.validate()?;
    let parent = path
        .parent()
        .context("terminal journal requires a parent directory")?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?.into_parts();
    serde_json::to_writer(&mut temp.0, receipt)?;
    temp.0.flush()?;
    temp.0.sync_all()?;
    // Windows can reject renaming an open file, so close before publishing.
    drop(temp.0);
    #[cfg(windows)]
    crate::update::durable_rename(&temp.1, path, replace)?;
    #[cfg(not(windows))]
    {
        if replace {
            std::fs::rename(&temp.1, path)?;
        } else {
            std::fs::hard_link(&temp.1, path)?;
        }
        File::open(parent)?.sync_all()?;
    }
    let verified = read(path)?;
    ensure!(&verified == receipt, "terminal journal readback differs");
    Ok(verified)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn binding() -> Binding {
        Binding {
            key: Key {
                deployment_id: "deployment".into(),
                installation_id: "installation".into(),
                host_id: 5,
                conversation_id: 1,
                generation: 1,
            },
            request_id: "00000000-0000-7000-8000-000000000001".into(),
            native_id: "00000000-0000-4000-8000-000000000001".into(),
            request_hash: "a".repeat(64),
            workspace_id: 2,
            owner_id: 3,
            login_id: 4,
            agent_id: 6,
            revision_id: 7,
            cwd: ".".into(),
        }
    }

    #[test]
    fn terminal_review_archive_write_can_be_retried_after_lost_readback() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.json");
        let mut journal = Journal::reserve(&path, binding(), BootId([1; 16])).unwrap();
        journal.stopping().unwrap();
        // Simulate publication followed by a failed readback in this owner.
        let next = Receipt {
            confirmed_archive: true,
            ..journal.receipt.clone()
        };
        persist(&path, &next, true).unwrap();
        assert!(!journal.confirmed_archive());
        journal.confirm_archive().unwrap();
        assert!(journal.confirmed_archive());
    }

    #[test]
    fn terminal_journal_boot_and_scope() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.json");
        let binding = binding();
        let boot = BootId([1; 16]);
        let next_boot = BootId([2; 16]);
        let mut journal = Journal::reserve(&path, binding.clone(), boot).unwrap();
        assert!(Journal::reserve(&path, binding.clone(), boot).is_err());
        assert!(journal.bound("a".repeat(64)).is_err());
        drop(journal);
        let restored = Journal::open(&path, &binding.key).unwrap();
        assert_eq!(restored.recovery(boot), Recovery::Unknown);
        assert_eq!(
            restored.recovery(next_boot),
            Recovery::Proven(Proof::BootChanged)
        );
        let mut wrong = binding.key.clone();
        wrong.installation_id.push('x');
        assert!(Journal::open(&path, &wrong).is_err());
        wrong = binding.key.clone();
        wrong.host_id += 1;
        assert!(Journal::open(&path, &wrong).is_err());
        std::fs::write(&path, "{").unwrap();
        assert!(Journal::open(&path, &binding.key).is_err());
        assert!(Journal::open(&dir.path().join("missing.json"), &binding.key).is_err());
    }

    #[test]
    fn terminal_journal_never_started_requires_the_fresh_owner() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.json");
        let binding = binding();
        let boot = BootId([1; 16]);
        let mut owner = Journal::reserve(&path, binding.clone(), boot).unwrap();
        owner.stopping().unwrap();
        let mut recovered = Journal::open(&path, &binding.key).unwrap();
        assert!(recovered.never_started().is_err());
        assert_eq!(recovered.recovery(boot), Recovery::Unknown);
        owner.never_started().unwrap();
        let recovered = Journal::open(&path, &binding.key).unwrap();
        assert_eq!(
            recovered.recovery(boot),
            Recovery::Proven(Proof::NeverStarted)
        );
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn terminal_journal_crash_at_each_step() {
        use super::super::windows::{JobProcess, test_cmd, wait_test_process};
        use std::time::Duration;
        let (exe, cwd) = test_cmd();
        let boot = BootId::current().unwrap();
        assert_eq!(boot, BootId::current().unwrap());
        let binding = binding();
        let dir = tempfile::tempdir().unwrap();

        // Reserved, created before recording, created recorded, bound, stop intent,
        // Job empty before writing proof, and proof read back before owner loss.
        for cut in 0..=6 {
            let path = dir.path().join(format!("{cut}.json"));
            let mut journal = Journal::reserve(&path, binding.clone(), boot).unwrap();
            let mut child = None;
            let mut root = None;
            let mut exit_code = None;
            if cut >= 1 {
                let process = JobProcess::spawn(
                    binding.key.clone(),
                    &exe,
                    &["/D".into(), "/K".into()],
                    &cwd,
                    |_| {},
                )
                .unwrap();
                assert!(!process.root_exited(Duration::ZERO).unwrap());
                root = Some(process.test_handle());
                child = Some(process);
            }
            if cut >= 2 {
                journal.created(child.as_ref().unwrap().pid()).unwrap();
            }
            if cut >= 3 {
                journal.bound("a".repeat(64)).unwrap();
            }
            if cut >= 4 {
                journal.stopping().unwrap();
            }
            if cut >= 5 {
                let proof = child
                    .as_mut()
                    .unwrap()
                    .stop_and_drain(Duration::from_secs(5))
                    .unwrap();
                exit_code = Some(proof.exit_code());
                if cut >= 6 {
                    journal.job_empty(&proof).unwrap();
                }
            }
            drop(child);
            drop(journal);
            if let Some(root) = root {
                wait_test_process(&root);
            }
            let reopened = Journal::open(&path, &binding.key).unwrap();
            assert_eq!(
                reopened.recovery(boot),
                if cut == 6 {
                    Recovery::Proven(Proof::JobEmpty {
                        exit_code: exit_code.unwrap(),
                    })
                } else {
                    Recovery::Unknown
                },
                "cut {cut}"
            );
        }
    }
}
