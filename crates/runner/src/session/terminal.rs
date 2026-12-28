//! Terminal conversations are opt-in on Windows x64.

pub(crate) use crate::agent::terminal_native_gate::check_native_id;
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) mod channel;
mod chat;
pub(crate) mod input;
pub(crate) mod journal;
pub(crate) mod output;
pub(crate) mod owner;
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) mod windows;

#[cfg(all(feature = "terminal-conversation-test", not(debug_assertions)))]
compile_error!("terminal-conversation-test is forbidden in release builds");

pub(crate) fn enabled(configured: bool) -> bool {
    (configured || cfg!(feature = "terminal-conversation-test"))
        && cfg!(all(windows, target_arch = "x86_64"))
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn prepare_installation(
    configured: bool,
    owners: &owner::Owners,
    protected_id: Option<&str>,
) -> anyhow::Result<Option<String>> {
    if enabled(configured) {
        let id = owners.installation_id()?;
        channel::install_native_gate()?;
        return Ok(Some(protected_id.map_or(id, str::to_owned)));
    }
    if owners.has_installation()? {
        // A previously enabled installation must not reopen claimed Claude IDs.
        // No terminal relay means the installed resolver fails closed.
        channel::install_native_gate()?;
    }
    Ok(None)
}

pub(crate) fn refuse() -> anyhow::Result<()> {
    anyhow::bail!("unsupported");
}

#[cfg(all(
    test,
    windows,
    target_arch = "x86_64",
    not(feature = "terminal-conversation-test")
))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn turning_off_an_existing_installation_keeps_native_ids_isolated() {
        use std::os::windows::process::CommandExt;

        // Keep the process-wide native lookup registration out of other fixtures.
        const CHILD: &str = "FERRY_TEST_TERMINAL_GATE_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "session::terminal::tests::turning_off_an_existing_installation_keeps_native_ids_isolated"])
                .env(CHILD, "1")
                .creation_flags(0x08000000)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"));
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let owners = owner::Owners::new(dir.path());
        let id = uuid::Uuid::new_v4().to_string();
        assert!(
            prepare_installation(false, &owners, None)
                .unwrap()
                .is_none()
        );
        assert!(check_native_id(&id).await.is_ok());
        owners.installation_id().unwrap();
        assert!(
            prepare_installation(false, &owners, None)
                .unwrap()
                .is_none()
        );
        assert!(check_native_id(&id).await.is_err());
    }
}
