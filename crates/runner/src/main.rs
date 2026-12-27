//! Ferry runner: one command enrols a host, then holds an outbound control
//! connection so the server can reach it without an inbound SSH route.
//!
//! The control connection carries no bulk data. For a terminal, a transfer or
//! a command the server sends `OpenSession` and the runner dials a second,
//! dedicated connection for it.

mod agent;
mod cli;
// Cluster hosts are Linux; elsewhere it is only checked and tested.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod cluster;
mod enrollment;
mod exec_stream;
#[cfg(windows)]
mod process_job;
mod runtime;
mod service;
mod session;
mod timezone;
mod transport;
mod update;

use clap::Parser;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() == Some(std::ffi::OsStr::new("terminal-session-start")) {
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            let nonce = args
                .next()
                .and_then(|value| value.into_string().ok())
                .ok_or_else(|| anyhow::anyhow!("terminal hook requires a nonce"))?;
            anyhow::ensure!(args.next().is_none(), "unexpected terminal hook argument");
            return tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(agent::terminal_hook::hook_main(&nonce));
        }
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        return session::terminal::refuse();
    }
    if matches!(
        std::env::args().nth(1).as_deref(),
        Some("ferry-mcp" | "platform-mcp")
    ) {
        return tokio::runtime::Runtime::new()?.block_on(agent::platform::stdio());
    }
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "ferry_runner=info".into()),
        )
        .init();
    match std::env::args_os()
        .nth(1)
        .as_deref()
        .and_then(std::ffi::OsStr::to_str)
    {
        Some("cluster") => return cluster::local::dispatch(false),
        #[cfg(target_os = "linux")]
        Some("node-container") => return cluster::local::dispatch(true),
        #[cfg(target_os = "linux")]
        Some("node-worker") => return cluster::local::worker(),
        _ => {}
    }
    if service::dispatch()? {
        return Ok(());
    }
    runtime::foreground(cli::Config::parse())
}
