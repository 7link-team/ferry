//! Negotiated conversation worktrees. Session supplies the outer type tag.
use crate::agent::{Binding, Runtime};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Optional error_code on a failed diff or commit. Refresh the preview;
/// the worktree's identity has not been invalidated.
pub const STALE_PREVIEW: &str = "stale_preview";
/// Binds a commit token to the staged-list semantics of the negotiated preview.
pub const EVIDENCE_INDEX_PREFIX: &str = "evidence:";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Tree {
    pub worktree_id: String,
    pub repo_identity: String,
    pub branch: String,
    pub relative_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Execution {
    pub operation_id: String,
    pub generation: i64,
    pub fingerprint: String,
    pub installation_id: String,
    pub workspace_id: String,
    pub host_id: String,
    pub conversation_id: String,
    pub chat_agent_id: String,
    pub agent_id: String,
    pub tree: Tree,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub operation_id: String,
    pub generation: i64,
    pub installation_id: String,
    pub challenge: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permit {
    pub operation_id: String,
    pub generation: i64,
    pub installation_id: String,
    pub challenge: String,
    pub allow: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub name: String,
    pub oid: String,
}

pub const PROBE_REF_LIMIT: usize = 200;

pub fn valid_ref_search(query: &str) -> bool {
    query.len() <= 255 && !query.bytes().any(|b| b < 32 || b == 127)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaseInfo {
    pub refs_truncated: bool,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_ref: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub current_ref: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub commit_time: Option<i64>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub behind_default: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileChange {
    pub path: String,
    pub kind: String,
    pub binary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub size_bytes: Option<u64>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub omitted: Option<Omission>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Omission {
    FileLimit,
    ResponseLimit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResultDiff {
    pub base_oid: String,
    pub result_oid: String,
    pub files: Vec<ResultFile>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResultFile {
    pub path: String,
    pub status: FileStatus,
    pub binary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub omitted: Option<ResultOmission>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResultOmission {
    FileLimit,
    ResponseLimit,
    Binary,
    NonUtf8,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OrphanBranch {
    Same,
    Ahead,
    Unknown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OrphanPlace {
    Vacant,
    OtherDirectory,
    OriginalDirectory,
    Unknown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OrphanEvidence {
    pub branch: OrphanBranch,
    pub place: OrphanPlace,
}

pub const STATUS_PATH_LIMIT: usize = 200;
pub const STATUS_BYTE_LIMIT: usize = 128 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum StatusPaths {
    Complete { paths: Vec<String> },
    Truncated { paths: Vec<String> },
    Unknown,
}

impl StatusPaths {
    fn valid(&self) -> bool {
        match self {
            Self::Complete { paths } | Self::Truncated { paths } => {
                paths.len() <= STATUS_PATH_LIMIT
                    && paths.iter().map(String::len).sum::<usize>() <= STATUS_BYTE_LIMIT
                    && paths.iter().all(|p| {
                        !p.is_empty() && p.len() <= 4096 && !p.chars().any(char::is_control)
                    })
            }
            Self::Unknown => true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeStatus {
    pub conflicts: StatusPaths,
    pub staged: StatusPaths,
    pub untracked: StatusPaths,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexKind {
    Stage,
    Unstage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexOutcome {
    Applied,
    NotApplied,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub request_id: String,
    pub installation_id: String,
    pub operation: String,
    pub status: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub operation_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub generation: Option<i64>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub error_code: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub repo_identity: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub relative_dir: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub head_oid: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub refs: Option<Vec<Reference>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub base_info: Option<BaseInfo>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub binding: Option<Binding>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub index_token: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub path_token: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub index_outcome: Option<IndexOutcome>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub files: Option<Vec<FileChange>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub truncated: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub staged_complete: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub result_diff: Option<ResultDiff>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub worktree_status: Option<WorktreeStatus>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub orphan_evidence: Option<OrphanEvidence>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub commit_oid: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub branch_kept: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub original: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub phase: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub outcome: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub result: Option<Evidence>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub binding: Option<Binding>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub head_oid: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub commit_oid: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub branch_kept: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub error_code: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub finished: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Probe {
        request_id: String,
        installation_id: String,
        workspace_id: String,
        host_id: String,
        source_cwd: String,
        runtimes: Vec<Runtime>,
        start_ref: String,
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        ref_search: Option<String>,
    },
    Create {
        request_id: String,
        installation_id: String,
        workspace_id: String,
        host_id: String,
        conversation_id: String,
        chat_agent_id: String,
        agent_id: String,
        runtime: Runtime,
        tree: Tree,
        start_oid: String,
        operation_id: String,
        generation: i64,
        fingerprint: String,
        source_cwd: String,
        start_ref: String,
    },
    Head {
        request_id: String,
        installation_id: String,
        workspace_id: String,
        host_id: String,
        conversation_id: String,
        chat_agent_id: String,
        agent_id: String,
        runtime: Runtime,
        tree: Tree,
        start_oid: String,
        binding: Binding,
    },
    Recycle {
        request_id: String,
        installation_id: String,
        workspace_id: String,
        host_id: String,
        conversation_id: String,
        chat_agent_id: String,
        agent_id: String,
        runtime: Runtime,
        tree: Tree,
        start_oid: String,
        binding: Binding,
        operation_id: String,
        generation: i64,
        fingerprint: String,
        expected_head: String,
    },
    Restore {
        request_id: String,
        installation_id: String,
        workspace_id: String,
        host_id: String,
        conversation_id: String,
        chat_agent_id: String,
        agent_id: String,
        runtime: Runtime,
        tree: Tree,
        start_oid: String,
        binding: Binding,
        operation_id: String,
        generation: i64,
        fingerprint: String,
        expected_head: String,
    },
    Diff {
        request_id: String,
        installation_id: String,
        workspace_id: String,
        host_id: String,
        conversation_id: String,
        chat_agent_id: String,
        agent_id: String,
        runtime: Runtime,
        tree: Tree,
        start_oid: String,
        binding: Binding,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        evidence: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        result_view: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        status_fallback: bool,
    },
    OrphanEvidence {
        request_id: String,
        installation_id: String,
        workspace_id: String,
        host_id: String,
        conversation_id: String,
        chat_agent_id: String,
        agent_id: String,
        runtime: Runtime,
        tree: Tree,
        start_oid: String,
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        recorded_head: Option<String>,
    },
    IndexPreview {
        request_id: String,
        installation_id: String,
        workspace_id: String,
        host_id: String,
        conversation_id: String,
        chat_agent_id: String,
        agent_id: String,
        runtime: Runtime,
        tree: Tree,
        start_oid: String,
        binding: Binding,
        expected_head: String,
        index_token: String,
        kind: IndexKind,
        path: String,
    },
    IndexUpdate {
        request_id: String,
        installation_id: String,
        workspace_id: String,
        host_id: String,
        conversation_id: String,
        chat_agent_id: String,
        agent_id: String,
        runtime: Runtime,
        tree: Tree,
        start_oid: String,
        binding: Binding,
        expected_head: String,
        index_token: String,
        kind: IndexKind,
        path: String,
        operation_id: String,
        generation: i64,
        fingerprint: String,
        path_token: String,
    },
    Commit {
        request_id: String,
        installation_id: String,
        workspace_id: String,
        host_id: String,
        conversation_id: String,
        chat_agent_id: String,
        agent_id: String,
        runtime: Runtime,
        tree: Tree,
        start_oid: String,
        operation_id: String,
        generation: i64,
        fingerprint: String,
        binding: Binding,
        expected_head: String,
        index_token: String,
        message: String,
    },
    Remove {
        request_id: String,
        installation_id: String,
        workspace_id: String,
        host_id: String,
        conversation_id: String,
        chat_agent_id: String,
        agent_id: String,
        runtime: Runtime,
        tree: Tree,
        start_oid: String,
        operation_id: String,
        generation: i64,
        fingerprint: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding: Option<Binding>,
        recheck_only: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_head: Option<String>,
    },
    Inspect {
        request_id: String,
        installation_id: String,
        workspace_id: String,
        host_id: String,
        conversation_id: String,
        chat_agent_id: String,
        agent_id: String,
        runtime: Runtime,
        tree: Tree,
        start_oid: String,
        operation_id: String,
        generation: i64,
        #[serde(deserialize_with = "original_action")]
        original: String,
        seal_if_absent: bool,
    },
}

fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}
fn original_action<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let action = String::deserialize(d)?;
    if matches!(
        action.as_str(),
        "create" | "commit" | "remove" | "turn" | "recycle" | "restore" | "index_update"
    ) {
        Ok(action)
    } else {
        Err(serde::de::Error::custom("invalid original operation"))
    }
}
fn evidence_fields(action: &str, e: &Evidence) -> bool {
    let count = [
        e.binding.is_some(),
        e.head_oid.is_some(),
        e.commit_oid.is_some(),
        e.branch_kept.is_some(),
        e.error_code.is_some(),
        e.finished.is_some(),
    ]
    .into_iter()
    .filter(|x| *x)
    .count();
    if e.error_code.is_some() {
        return count == 1;
    }
    match action {
        "recycle" | "restore" => count == 2 && e.head_oid.is_some() && e.branch_kept == Some(true),
        "create" => count == 2 && e.binding.is_some() && e.head_oid.is_some(),
        "remove" => {
            e.branch_kept == Some(e.head_oid.is_some())
                && count == 1 + usize::from(e.head_oid.is_some())
        }
        "commit" => count == 1 && e.commit_oid.is_some(),
        "turn" => count == 1 && e.finished == Some(true),
        _ => false,
    }
}

/// Validate the flat result before a consumer can observe any payload.
pub(crate) fn response<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Response, D::Error> {
    let r = Response::deserialize(d)?;
    if let Some(original) = r.original.as_deref() {
        let phase = r.phase.as_deref().unwrap_or_default();
        let valid = matches!(phase, "reserved" | "unknown")
            || matches!(
                (original, phase),
                ("create", "reserve" | "branch" | "register" | "checkout")
                    | ("commit", "object" | "ref")
                    | (
                        "index_update",
                        "index_publish" | "index_applied" | "index_not_applied"
                    )
                    | ("remove", "remove")
                    | ("turn", "started" | "finished")
                    | (
                        "recycle" | "restore",
                        "lock" | "rename" | "relink" | "unlock" | "finish"
                    )
            );
        if !valid
            || (r.outcome.as_deref() == Some("not_started") && phase != "reserved")
            || (matches!(original, "recycle" | "restore")
                && r.result.as_ref().is_some_and(|e| e.error_code.is_none())
                && phase != "finish")
        {
            return Err(serde::de::Error::custom("invalid operation phase"));
        }
    }
    let action = r.operation.as_str();
    let leased = matches!(
        action,
        "create" | "commit" | "remove" | "inspect" | "recycle" | "restore" | "index_update"
    );
    let valid_id = leased == r.operation_id.is_some()
        && leased == r.generation.is_some()
        && r.generation.is_none_or(|g| g > 0);
    let count = [
        r.repo_identity.is_some(),
        r.relative_dir.is_some(),
        r.head_oid.is_some(),
        r.refs.is_some(),
        r.base_info.is_some(),
        r.binding.is_some(),
        r.index_token.is_some(),
        r.path_token.is_some(),
        r.index_outcome.is_some(),
        r.files.is_some(),
        r.truncated.is_some(),
        r.staged_complete.is_some(),
        r.result_diff.is_some(),
        r.worktree_status.is_some(),
        r.orphan_evidence.is_some(),
        r.commit_oid.is_some(),
        r.branch_kept.is_some(),
        r.original.is_some(),
        r.phase.is_some(),
        r.outcome.is_some(),
        r.result.is_some(),
    ]
    .into_iter()
    .filter(|x| *x)
    .count();
    let valid = if r.status != "ok" {
        matches!(
            r.status.as_str(),
            "failed" | "unknown" | "mismatch" | "busy" | "missing"
        ) && count == 0
            && r.error_code.is_some()
    } else {
        r.error_code.is_none()
            && match action {
                "head" => count == 1 && r.head_oid.is_some(),
                "recycle" | "restore" => {
                    count == 2 && r.head_oid.is_some() && r.branch_kept == Some(true)
                }
                "probe" => {
                    count == 4 + usize::from(r.base_info.is_some())
                        && r.repo_identity.is_some()
                        && r.relative_dir.is_some()
                        && r.head_oid.is_some()
                        && r.refs.as_ref().is_some_and(|v| v.len() <= PROBE_REF_LIMIT)
                }
                "diff" => {
                    if let Some(result) = &r.result_diff {
                        count == 2
                            && r.head_oid.is_some()
                            && result.files.len() <= 200
                            && result.files.iter().all(|file| {
                                if let Some(patch) = &file.patch {
                                    !file.binary
                                        && file.omitted.is_none()
                                        && patch.len() <= 256 * 1024
                                } else {
                                    file.omitted.is_some()
                                }
                            })
                    } else if let Some(status) = &r.worktree_status {
                        count == 2
                            && r.head_oid.is_some()
                            && status.conflicts.valid()
                            && status.staged.valid()
                            && status.untracked.valid()
                    } else {
                        count == 4 + usize::from(r.staged_complete.is_some())
                            && r.head_oid.is_some()
                            && r.index_token.is_some()
                            && r.truncated.is_some()
                            && (r.staged_complete != Some(false) || r.truncated == Some(true))
                            && r.files.as_ref().is_some_and(|files| {
                                files.len() <= 200
                                    && files.iter().all(|f| {
                                        matches!(
                                            f.kind.as_str(),
                                            "cumulative" | "staged" | "unstaged" | "untracked"
                                        ) && (!(f.binary
                                            || f.kind == "untracked"
                                            || f.omitted.is_some())
                                            || f.patch.is_none())
                                            && (r.staged_complete.is_some()
                                                || (f.size_bytes.is_none() && f.omitted.is_none()))
                                            && (f.omitted.is_none() || f.size_bytes.is_some())
                                    })
                            })
                    }
                }
                "orphan_evidence" => count == 1 && r.orphan_evidence.is_some(),
                "create" => count == 2 && r.binding.is_some() && r.head_oid.is_some(),
                "commit" => count == 1 && r.commit_oid.is_some(),
                "index_preview" => {
                    count == 1
                        && r.path_token.as_deref().is_some_and(|token| {
                            token.len() == 64
                                && token.bytes().all(|byte| {
                                    byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()
                                })
                        })
                }
                "index_update" => count == 1 && r.index_outcome.is_some(),
                "remove" => {
                    r.branch_kept == Some(r.head_oid.is_some())
                        && count == 1 + usize::from(r.head_oid.is_some())
                }
                "inspect" => {
                    matches!(
                        r.original.as_deref(),
                        Some(
                            "create"
                                | "commit"
                                | "remove"
                                | "turn"
                                | "recycle"
                                | "restore"
                                | "index_update"
                        )
                    ) && r.phase.is_some()
                        && match r.outcome.as_deref() {
                            Some("ended")
                                if r.original.as_deref() == Some("index_update")
                                    && r.index_outcome.is_some() =>
                            {
                                count == 4
                                    && matches!(
                                        (r.phase.as_deref(), r.index_outcome),
                                        (Some("index_applied"), Some(IndexOutcome::Applied))
                                            | (
                                                Some("index_not_applied"),
                                                Some(IndexOutcome::NotApplied)
                                            )
                                    )
                            }
                            Some("ended") => {
                                count == 4
                                    && r.result.as_ref().is_some_and(|e| {
                                        evidence_fields(
                                            r.original.as_deref().unwrap_or_default(),
                                            e,
                                        )
                                    })
                            }
                            Some("not_started" | "running" | "unknown") => {
                                count == 3 && r.result.is_none()
                            }
                            _ => false,
                        }
                }
                _ => false,
            }
    };
    if valid
        && valid_id
        && (leased
            || matches!(
                action,
                "probe" | "diff" | "head" | "orphan_evidence" | "index_preview"
            ))
    {
        Ok(r)
    } else {
        Err(serde::de::Error::custom("invalid worktree result"))
    }
}

/// Canonical digest, independent of serde_json's preserve_order feature.
pub fn digest(value: &serde_json::Value) -> String {
    let mut v = value.clone();
    v.sort_all_objects();
    format!("{:x}", Sha256::digest(v.to_string().as_bytes()))
}
impl Request {
    pub fn fingerprint(&self) -> String {
        let mut v = serde_json::json!(crate::Session::AgentWorktree(self.clone()));
        for key in ["request_id", "generation", "fingerprint"] {
            v.as_object_mut().unwrap().remove(key);
        }
        digest(&v)
    }
}
pub fn agent_fingerprint(request: &crate::agent::Request) -> String {
    let mut v = serde_json::json!(request);
    if let Some(e) = v["execution"].as_object_mut() {
        e.remove("generation");
        e.remove("fingerprint");
    }
    digest(&v)
}
#[cfg(test)]
mod tests;
