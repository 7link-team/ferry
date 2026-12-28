//! Version-one terminal conversation messages, separate from the ordinary PTY wire.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub const CAPABILITY: &str = "terminal_v1";
pub const MAX_CHUNK_BYTES: usize = 64 * 1024;
pub const MAX_SNAPSHOT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_RECORD_BLOCK_BYTES: usize = 32 * 1024;
pub const MAX_RECORD_BLOCKS: usize = 128;
// A full line can contain 128 blocks; JSON may escape each body byte as six bytes.
pub const MAX_FRAME_BYTES: usize = 6 * MAX_RECORD_BLOCK_BYTES * MAX_RECORD_BLOCKS + 64 * 1024;
pub const MAX_CHANNEL_FRAME_BYTES: usize = 7 * MAX_CHUNK_BYTES;
pub const MAX_INPUT_BYTES: usize = 4 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub installation_id: String,
    pub conversation_id: i64,
    pub generation: u64,
    pub fence: u64,
    pub request_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Frame<M> {
    pub identity: Identity,
    pub message: M,
}

/// The immutable start reservation, required even for a Stop that races Start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reservation {
    pub native_id: String,
    pub cwd: String,
    pub request_hash: String,
    pub workspace_id: i64,
    pub owner_id: i64,
    pub login_id: i64,
    pub agent_id: i64,
    pub revision_id: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ChannelToRunner {
    Open {
        fence: u64,
        installation: String,
    },
    NativeClaimed {
        request_id: String,
        ids: Vec<String>,
    },
    Prepare {
        request_id: String,
        cwd: String,
    },
    Conversation {
        frame: Frame<ToRunner>,
        reservation: Option<Reservation>,
        record_cursor: Option<Cursor>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ChannelFromRunner {
    Opened {
        native_gate: bool,
    },
    NativeClaims {
        request_id: String,
        ids: Vec<String>,
    },
    Prepared {
        request_id: String,
        cwd: String,
        cli_version: String,
    },
    Refused {
        request_id: String,
        reason: String,
    },
    RecordPart {
        first: bool,
        last: bool,
        text: String,
    },
    Conversation {
        frame: Frame<FromRunner>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitProof {
    NeverStarted,
    JobEmpty,
    BootChanged,
    Confirmed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    Attached,
    ProvenAbsent,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RightsVerdict {
    Allowed,
    Revoked,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cursor {
    pub file_key: Option<String>,
    pub offset: u64,
    pub prefix_hash: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordBlock {
    pub source_uuid: String,
    pub role: Role,
    pub body: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputStatus {
    Applied,
    Rejected,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToRunner {
    Start,
    Admission {
        challenge: String,
        permit: Option<StartPermit>,
    },
    Rights {
        challenge: String,
        verdict: RightsVerdict,
    },
    Attach {
        connection_id: String,
        after: Option<u64>,
    },
    Stop,
    Seal {
        request_id: String,
    },
    Inventory,
    InventoryCheck {
        request_id: String,
    },
    ExitAck,
    RecordAck {
        cursor: Cursor,
    },
    RecordDone,
    Archive {
        confirmed: bool,
    },
    Ack {
        connection_id: String,
        seq: u64,
    },
    Acquire {
        connection_id: String,
    },
    Renew {
        connection_id: String,
        epoch: u64,
    },
    Release {
        connection_id: String,
        epoch: u64,
    },
    Revoke {
        connection_id: String,
        epoch: u64,
    },
    Input {
        connection_id: String,
        epoch: u64,
        seq: u64,
        text: String,
    },
    Resize {
        connection_id: String,
        epoch: u64,
        seq: u64,
        cols: u16,
        rows: u16,
    },
    InputPermit {
        connection_id: String,
        epoch: u64,
        seq: u64,
        challenge: String,
        allowed: bool,
    },
    View {
        request_id: String,
        connection_id: String,
        action: ViewerAction,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartPermit {
    pub native_id: String,
    pub cwd: String,
    pub request_hash: String,
    pub workspace_id: i64,
    pub owner_id: i64,
    pub login_id: i64,
    pub agent_id: i64,
    pub revision_id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub sql_now_ms: i64,
    pub deadline_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum FromRunner {
    AdmissionCheck {
        challenge: String,
    },
    RightsCheck {
        challenge: String,
    },
    Presence {
        state: Presence,
        proof: Option<ExitProof>,
    },
    Exit {
        proof: ExitProof,
        exit_code: Option<u32>,
    },
    Inventory {
        state: Presence,
        proof: Option<ExitProof>,
    },
    InventoryResult {
        request_id: String,
        state: Presence,
        proof: Option<ExitProof>,
    },
    AttachResult {
        connection_id: String,
        state: Presence,
        proof: Option<ExitProof>,
    },
    Sealed {
        request_id: String,
        alive: bool,
    },
    Bound {
        file_key: String,
    },
    RecordLine {
        before: Cursor,
        after: Cursor,
        chain_head: Option<String>,
        blocks: Vec<RecordBlock>,
    },
    RecordFault {
        cursor: Cursor,
        reason: String,
    },
    RecordSeal {
        cursor: Cursor,
        blocked_reason: Option<String>,
    },
    Snapshot {
        connection_id: String,
        seq: u64,
        part: u16,
        parts: u16,
        bytes: Vec<u8>,
    },
    Gap {
        connection_id: String,
        seq: u64,
    },
    Output {
        connection_id: String,
        seq: u64,
        bytes: Vec<u8>,
    },
    Resize {
        connection_id: String,
        seq: u64,
        cols: u16,
        rows: u16,
    },
    WriterState {
        connection_id: String,
        epoch: Option<u64>,
    },
    InputCheck {
        connection_id: String,
        epoch: u64,
        seq: u64,
        challenge: String,
    },
    InputResult {
        connection_id: String,
        epoch: u64,
        seq: u64,
        status: InputStatus,
    },
    Viewed {
        request_id: String,
        event: ViewerEvent,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClientMessage {
    Subscribe {
        generation: u64,
        after: Option<u64>,
    },
    Ack {
        generation: u64,
        seq: u64,
    },
    Acquire {
        generation: u64,
    },
    Renew {
        generation: u64,
        epoch: u64,
    },
    Release {
        generation: u64,
        epoch: u64,
    },
    Input {
        generation: u64,
        epoch: u64,
        seq: u64,
        text: String,
    },
    Resize {
        generation: u64,
        epoch: u64,
        seq: u64,
        cols: u16,
        rows: u16,
    },
}

impl ClientMessage {
    pub fn generation(&self) -> u64 {
        match *self {
            Self::Subscribe { generation, .. }
            | Self::Ack { generation, .. }
            | Self::Acquire { generation }
            | Self::Renew { generation, .. }
            | Self::Release { generation, .. }
            | Self::Input { generation, .. }
            | Self::Resize { generation, .. } => generation,
        }
    }

    pub fn writes(&self) -> bool {
        matches!(
            self,
            Self::Acquire { .. } | Self::Renew { .. } | Self::Input { .. } | Self::Resize { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ViewerAction {
    Client {
        message: ClientMessage,
    },
    Poll,
    Detach,
    ChatStart {
        send_id: String,
        text: ChatText,
    },
    ChatTrial {
        send_id: String,
        fault: Option<ChatFault>,
    },
    ChatLookup {
        send_id: String,
    },
    ChatDismiss {
        send_id: String,
    },
    ChatPoll {
        send_id: String,
    },
    ChatPermit {
        send_id: String,
        challenge: String,
    },
    Permit {
        epoch: u64,
        seq: u64,
        challenge: String,
    },
}

// The terminal-conversation-test builds are the only peers that use these.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatFault {
    Approval,
    MissingEcho,
    AfterTyping,
    AfterReturn,
    BeforeConfirmation,
}

pub const MAX_CHAT_BYTES: usize = 16 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ChatText(pub String);

impl std::fmt::Debug for ChatText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<terminal chat text>")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatBlock {
    Unsupported,
    Unknown,
    Waiting,
    Busy,
    Draft,
    Occupied,
    Alternate,
    Pending,
    Stopped,
    Slash,
    InvalidText,
    Echo,
    Limit,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ChatResult {
    Sending,
    Sent { line_offset: Option<u64> },
    NotSent { reason: ChatBlock },
    Unconfirmed,
    NeverAdmitted,
    Dismissed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatReceipt {
    pub send_id: String,
    pub result: ChatResult,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatState {
    pub reason: Option<ChatBlock>,
    pub receipt: Option<ChatReceipt>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ViewerEvent {
    Idle,
    Busy,
    Closed,
    Chat {
        receipt: ChatReceipt,
    },
    ChatTrial {
        reached: bool,
        returned: bool,
    },
    ChatCheck {
        challenge: String,
    },
    Page {
        message: ServerMessage,
    },
    Check {
        epoch: u64,
        seq: u64,
        challenge: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Starting,
    Running,
    Stopping,
    Unknown,
    Ended,
    Deleted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ServerMessage {
    ChatState {
        generation: u64,
        connection_id: String,
        chat: ChatState,
    },
    Snapshot {
        generation: u64,
        seq: u64,
        part: u16,
        parts: u16,
        bytes: Vec<u8>,
    },
    Gap {
        generation: u64,
        seq: u64,
    },
    Output {
        generation: u64,
        seq: u64,
        bytes: Vec<u8>,
    },
    Resize {
        generation: u64,
        seq: u64,
        cols: u16,
        rows: u16,
    },
    WriterState {
        generation: u64,
        epoch: Option<u64>,
        #[serde(default)]
        occupied: bool,
    },
    InputResult {
        generation: u64,
        epoch: u64,
        seq: u64,
        status: InputStatus,
    },
    State {
        generation: u64,
        phase: Phase,
    },
    HistoryChanged {
        generation: u64,
    },
    Revoked {
        generation: u64,
    },
}

pub trait Message: Serialize + DeserializeOwned {
    fn validate(&self) -> Result<()>;
}

fn input(text: &str) -> Result<()> {
    ensure!(
        (1..=MAX_INPUT_BYTES).contains(&text.len()),
        "invalid terminal input size"
    );
    Ok(())
}

fn dimensions(cols: u16, rows: u16) -> Result<()> {
    ensure!(
        (20..=300).contains(&cols) && (5..=120).contains(&rows),
        "invalid terminal dimensions"
    );
    Ok(())
}

fn chunk(bytes: &[u8]) -> Result<()> {
    ensure!(
        bytes.len() <= MAX_CHUNK_BYTES,
        "terminal chunk exceeds size limit"
    );
    Ok(())
}

fn snapshot(part: u16, parts: u16, bytes: &[u8]) -> Result<()> {
    ensure!(
        part < parts && !bytes.is_empty(),
        "invalid terminal snapshot fragment"
    );
    chunk(bytes)
}

impl Message for ToRunner {
    fn validate(&self) -> Result<()> {
        match self {
            Self::Seal { request_id } | Self::InventoryCheck { request_id } => {
                channel_request(request_id)
            }
            Self::Input { text, .. } => input(text),
            Self::Resize { cols, rows, .. } => dimensions(*cols, *rows),
            Self::View {
                request_id,
                connection_id,
                action,
            } => {
                channel_request(request_id)?;
                channel_request(connection_id)?;
                if let ViewerAction::Permit { challenge, .. } = action {
                    channel_request(challenge)?;
                }
                match action {
                    ViewerAction::ChatStart { send_id, text } => {
                        channel_request(send_id)?;
                        ensure!(
                            text.0.len() <= MAX_CHAT_BYTES,
                            "terminal chat text too large"
                        );
                    }
                    ViewerAction::ChatPoll { send_id }
                    | ViewerAction::ChatLookup { send_id }
                    | ViewerAction::ChatDismiss { send_id }
                    | ViewerAction::ChatTrial { send_id, .. } => channel_request(send_id)?,
                    ViewerAction::ChatPermit { send_id, challenge } => {
                        channel_request(send_id)?;
                        channel_request(challenge)?;
                    }
                    _ => {}
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

impl Message for FromRunner {
    fn validate(&self) -> Result<()> {
        match self {
            Self::Sealed { request_id, .. } | Self::InventoryResult { request_id, .. } => {
                channel_request(request_id)
            }
            Self::AttachResult { connection_id, .. } => channel_request(connection_id),
            Self::Viewed { request_id, event } => {
                channel_request(request_id)?;
                match event {
                    ViewerEvent::Page { message } => message.validate(),
                    ViewerEvent::Check { challenge, .. } | ViewerEvent::ChatCheck { challenge } => {
                        channel_request(challenge)
                    }
                    ViewerEvent::Chat { receipt } => channel_request(&receipt.send_id),
                    _ => Ok(()),
                }
            }
            Self::RecordLine { blocks, .. } => {
                ensure!(
                    blocks.len() <= MAX_RECORD_BLOCKS
                        && blocks
                            .iter()
                            .all(|block| (1..=MAX_RECORD_BLOCK_BYTES).contains(&block.body.len())),
                    "invalid terminal record block sizes"
                );
                Ok(())
            }
            Self::Snapshot {
                part, parts, bytes, ..
            } => snapshot(*part, *parts, bytes),
            Self::Output { bytes, .. } => chunk(bytes),
            Self::Resize { cols, rows, .. } => dimensions(*cols, *rows),
            _ => Ok(()),
        }
    }
}

fn channel_request(request_id: &str) -> Result<()> {
    ensure!(
        !request_id.is_empty() && request_id.len() <= 64 && request_id.is_ascii(),
        "invalid terminal channel request id"
    );
    Ok(())
}

fn native_batch(request_id: &str, ids: &[String]) -> Result<()> {
    channel_request(request_id)?;
    ensure!(
        ids.len() <= 200 && ids.iter().all(|id| id.len() == 36 && id.is_ascii()),
        "invalid terminal native claim batch"
    );
    Ok(())
}

impl Message for ChannelToRunner {
    fn validate(&self) -> Result<()> {
        match self {
            Self::Open {
                fence,
                installation,
            } => {
                ensure!(
                    *fence > 0
                        && !installation.is_empty()
                        && installation.len() <= 128
                        && installation.is_ascii(),
                    "invalid terminal channel identity"
                );
                Ok(())
            }
            Self::NativeClaimed { request_id, ids } => native_batch(request_id, ids),
            Self::Prepare { request_id, cwd } => {
                channel_request(request_id)?;
                ensure!(
                    !cwd.is_empty() && cwd.len() <= 4096 && !cwd.contains('\0'),
                    "invalid terminal directory"
                );
                Ok(())
            }
            Self::Conversation { frame, .. } => frame.message.validate(),
        }
    }
}

impl Message for ChannelFromRunner {
    fn validate(&self) -> Result<()> {
        match self {
            Self::Opened { .. } => Ok(()),
            Self::NativeClaims { request_id, ids } => native_batch(request_id, ids),
            Self::Prepared {
                request_id,
                cwd,
                cli_version,
            } => {
                channel_request(request_id)?;
                ensure!(
                    !cwd.is_empty()
                        && cwd.len() <= 4096
                        && !cwd.contains('\0')
                        && !cli_version.is_empty()
                        && cli_version.len() <= 256,
                    "invalid terminal preflight"
                );
                Ok(())
            }
            Self::Refused { request_id, reason } => {
                channel_request(request_id)?;
                ensure!(reason.len() <= 64, "invalid terminal refusal");
                Ok(())
            }
            Self::RecordPart { text, .. } => {
                ensure!(
                    (1..=MAX_CHUNK_BYTES).contains(&text.len()),
                    "invalid terminal record fragment"
                );
                Ok(())
            }
            Self::Conversation { frame } => frame.message.validate(),
        }
    }
}
impl Message for ClientMessage {
    fn validate(&self) -> Result<()> {
        match self {
            Self::Input { text, .. } => input(text),
            Self::Resize { cols, rows, .. } => dimensions(*cols, *rows),
            _ => Ok(()),
        }
    }
}

impl Message for ServerMessage {
    fn validate(&self) -> Result<()> {
        match self {
            Self::Snapshot {
                part, parts, bytes, ..
            } => snapshot(*part, *parts, bytes),
            Self::Output { bytes, .. } => chunk(bytes),
            Self::Resize { cols, rows, .. } => dimensions(*cols, *rows),
            _ => Ok(()),
        }
    }
}

fn encode(value: &impl Serialize) -> Result<String> {
    let text = serde_json::to_string(value)?;
    ensure!(
        text.len() <= MAX_FRAME_BYTES,
        "terminal frame exceeds size limit"
    );
    Ok(text)
}

fn decode<T: DeserializeOwned>(text: &str) -> Result<T> {
    ensure!(
        text.len() <= MAX_FRAME_BYTES,
        "terminal frame exceeds size limit"
    );
    Ok(serde_json::from_str(text)?)
}

impl<M: Message> Frame<M> {
    pub fn encode(&self) -> Result<String> {
        self.message.validate()?;
        encode(self)
    }

    pub fn decode(text: &str) -> Result<Self> {
        let frame: Self = decode(text)?;
        frame.message.validate()?;
        Ok(frame)
    }
}

pub fn encode_page(message: &impl Message) -> Result<String> {
    message.validate()?;
    encode(message)
}

pub fn decode_page<M: Message>(text: &str) -> Result<M> {
    let message: M = decode(text)?;
    message.validate()?;
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_channel_bounds_record_fragments_and_correlates_seal() {
        let frame = ChannelFromRunner::RecordPart {
            first: true,
            last: false,
            text: "x".repeat(MAX_CHUNK_BYTES),
        };
        assert_eq!(
            decode_page::<ChannelFromRunner>(&encode_page(&frame).unwrap()).unwrap(),
            frame
        );
        let oversized = ChannelFromRunner::RecordPart {
            first: true,
            last: true,
            text: "x".repeat(MAX_CHUNK_BYTES + 1),
        };
        assert!(encode_page(&oversized).is_err());
        assert!(
            decode_page::<ChannelFromRunner>(&serde_json::to_string(&oversized).unwrap()).is_err()
        );
        assert!(
            encode_page(&ChannelToRunner::Conversation {
                frame: Frame {
                    identity: identity(),
                    message: ToRunner::Seal {
                        request_id: String::new()
                    }
                },
                reservation: None,
                record_cursor: None,
            })
            .is_err()
        );
    }

    fn identity() -> Identity {
        Identity {
            installation_id: "install".into(),
            conversation_id: 42,
            generation: 1,
            fence: 9,
            request_id: "00000000-0000-7000-8000-000000000001".into(),
        }
    }

    #[test]
    fn terminal_frames_round_trip() {
        let start = Frame {
            identity: identity(),
            message: ToRunner::Start,
        };
        assert_eq!(
            Frame::<ToRunner>::decode(&start.encode().unwrap()).unwrap(),
            start
        );
        let rights = Frame {
            identity: identity(),
            message: ToRunner::Rights {
                challenge: "check".into(),
                verdict: RightsVerdict::Unknown,
            },
        };
        assert_eq!(
            Frame::<ToRunner>::decode(&rights.encode().unwrap()).unwrap(),
            rights
        );
        let line = Frame {
            identity: identity(),
            message: FromRunner::RecordLine {
                before: Cursor {
                    file_key: None,
                    offset: 0,
                    prefix_hash: None,
                },
                after: Cursor {
                    file_key: Some("key".into()),
                    offset: 38,
                    prefix_hash: Some("hash".into()),
                },
                chain_head: Some("source".into()),
                blocks: vec![RecordBlock {
                    source_uuid: "source".into(),
                    role: Role::User,
                    body: "é".into(),
                }],
            },
        };
        assert_eq!(
            Frame::<FromRunner>::decode(&line.encode().unwrap()).unwrap(),
            line
        );
        let subscribe = ClientMessage::Subscribe {
            generation: 1,
            after: Some(20),
        };
        assert_eq!(
            decode_page::<ClientMessage>(&encode_page(&subscribe).unwrap()).unwrap(),
            subscribe
        );
    }

    #[test]
    fn terminal_frames_reject_unknown_and_oversized() {
        let frame = Frame {
            identity: identity(),
            message: ToRunner::Start,
        };
        let encoded = frame.encode().unwrap();
        assert!(Frame::<ToRunner>::decode(&encoded.replace("\"start\"", "\"future\"")).is_err());
        assert!(Frame::<FromRunner>::decode(&encoded).is_err());
        assert!(Frame::<ToRunner>::decode(&" ".repeat(MAX_FRAME_BYTES + 1)).is_err());
        let resize = Frame {
            identity: identity(),
            message: ToRunner::Resize {
                connection_id: "view".into(),
                epoch: 1,
                seq: 1,
                cols: 301,
                rows: 30,
            },
        };
        assert!(resize.encode().is_err());
        let snapshot = Frame {
            identity: identity(),
            message: FromRunner::Snapshot {
                connection_id: "view".into(),
                seq: 1,
                part: 0,
                parts: 1,
                bytes: vec![0; MAX_CHUNK_BYTES + 1],
            },
        };
        assert!(snapshot.encode().is_err());
        let raw = serde_json::to_string(&snapshot).unwrap();
        assert!(Frame::<FromRunner>::decode(&raw).is_err());
    }
}
