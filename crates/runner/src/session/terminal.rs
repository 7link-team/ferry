//! Terminal conversation support stays behind the disabled Runner capability.

pub(crate) use crate::agent::terminal_native_gate::check_native_id;
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) mod channel;
pub(crate) mod input;
pub(crate) mod journal;
pub(crate) mod output;
pub(crate) mod owner;
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) mod windows;

pub(crate) const TERMINAL_V1: bool = false;

pub(crate) fn enabled() -> bool {
    TERMINAL_V1 && cfg!(all(windows, target_arch = "x86_64"))
}

pub(crate) fn refuse() -> anyhow::Result<()> {
    anyhow::bail!("unsupported");
}
