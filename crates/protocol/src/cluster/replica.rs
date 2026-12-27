//! Traffic carried by the authenticated replica member channel.

use super::Secret;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub enum Request {
    Inspect {
        id: Option<String>,
    },
    Prepare {
        id: String,
    },
    Discard {
        id: String,
    },
    Stream {
        id: String,
        epoch: u64,
        backup: bool,
    },
    Report {
        #[serde(default)]
        epoch: u64,
        progress: Progress,
        #[serde(default)]
        streaming: bool,
        lag_bytes: Option<u64>,
        lag_seconds: Option<f64>,
    },
}

#[derive(Serialize, Deserialize)]
pub enum Reply {
    Info(Primary),
    Prepared(Secret),
    Discarded,
    Streaming,
    Status { epoch: u64, copies: Vec<Status> },
    Refused(String),
}

#[derive(Serialize, Deserialize)]
pub struct Primary {
    pub system: String,
    pub bytes: u64,
    pub usable_slot: bool,
    pub streaming: bool,
    pub catching_up: bool,
    pub lag_bytes: Option<u64>,
    pub lag_seconds: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Progress {
    #[default]
    Preparing,
    Copying,
    Streaming,
    Behind,
    Stopped {
        reason: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Status {
    pub member: String,
    pub host: String,
    #[serde(flatten)]
    pub progress: Progress,
    pub lag_bytes: Option<u64>,
    pub lag_seconds: Option<f64>,
}
