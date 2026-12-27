//! Terminal conversation admission is disabled until Runner ownership is wired.

use std::{future::Future, pin::Pin, sync::OnceLock};

pub(crate) mod journal;
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) mod windows;

pub(crate) fn refuse() -> anyhow::Result<()> {
    anyhow::bail!("unsupported");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // Package 7 supplies the deployed lookup.
pub(crate) enum NativeClaim {
    Unclaimed,
    Claimed,
    Unavailable,
}

pub(crate) type NativeLookup =
    for<'a> fn(&'a str) -> Pin<Box<dyn Future<Output = NativeClaim> + Send + 'a>>;

static NATIVE_LOOKUP: OnceLock<NativeLookup> = OnceLock::new();

/// Runner startup must register the deployed lookup before advertising terminal support.
#[allow(dead_code)]
pub(crate) fn install_native_lookup(lookup: NativeLookup) -> anyhow::Result<()> {
    NATIVE_LOOKUP
        .set(lookup)
        .map_err(|_| anyhow::anyhow!("terminal native ID lookup already registered"))
}

pub(crate) async fn check_native_id(native_id: &str) -> anyhow::Result<()> {
    let claim = match NATIVE_LOOKUP.get() {
        Some(lookup) => lookup(native_id).await,
        // Admission is disabled, so terminal conversations cannot reserve an ID.
        None => NativeClaim::Unclaimed,
    };
    ensure_unclaimed(claim)
}

fn ensure_unclaimed(claim: NativeClaim) -> anyhow::Result<()> {
    anyhow::ensure!(
        claim == NativeClaim::Unclaimed,
        "agents.nativeSessionsIsolated"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn disabled_terminal_admission_and_existing_resume() {
        assert_eq!(refuse().unwrap_err().to_string(), "unsupported");
        assert!(check_native_id("legacy-id").await.is_ok());
        assert!(ensure_unclaimed(NativeClaim::Claimed).is_err());
        assert!(ensure_unclaimed(NativeClaim::Unavailable).is_err());
    }
}
