//! Requests carried by the signed node mailbox for database protection.
use serde::{Deserialize, Serialize};

pub const WORK: &str = "/protection-work";

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Protect,
    Switch { target: u64 },
}

#[derive(Deserialize, Serialize)]
pub struct Work {
    pub id: String,
    pub cluster_id: String,
    pub epoch: u64,
    pub expires_at: i64,
    pub action: Action,
}

#[derive(Deserialize, Serialize)]
pub struct Completion {
    pub id: String,
    pub succeeded: bool,
}
