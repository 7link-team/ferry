//! Claude JSONL validation and the committed record cursor.
#![allow(dead_code)] // The transport carries Bound/Line/Fault/Seal in package 9.

use ferry_protocol::terminal_conversation::{
    Cursor, FromRunner, MAX_RECORD_BLOCK_BYTES, MAX_RECORD_BLOCKS, RecordBlock, Role,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io::{BufRead, Read, Seek, SeekFrom},
};
use uuid::Uuid;

const MAX_LINE: usize = 8 * 1024 * 1024;
const MAX_FILE: u64 = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    BadLine,
    ForeignSession,
    MissingField,
    DuplicateUuid,
    UnknownParent,
    WrongCwd,
    LineLimit,
    BlockLimit,
    FileLimit,
    PartialLine,
    ChangedPrefix,
    ReplacedFile,
    Io,
}

impl Fault {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::BadLine => "bad_line",
            Self::ForeignSession => "foreign_session",
            Self::MissingField => "missing_field",
            Self::DuplicateUuid => "duplicate_uuid",
            Self::UnknownParent => "unknown_parent",
            Self::WrongCwd => "wrong_cwd",
            Self::LineLimit => "line_limit",
            Self::BlockLimit => "block_limit",
            Self::FileLimit => "file_limit",
            Self::PartialLine => "partial_line",
            Self::ChangedPrefix => "changed_prefix",
            Self::ReplacedFile => "replaced_file",
            Self::Io => "record_io",
        }
    }
}

type Result<T> = std::result::Result<T, Fault>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Line {
    pub(crate) before: Cursor,
    pub(crate) after: Cursor,
    pub(crate) chain_head: Option<String>,
    pub(crate) blocks: Vec<RecordBlock>,
    pub(crate) prompt: Option<PromptEvidence>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PromptEvidence {
    Interrupted,
    User(String),
}

fn prompt_evidence(
    kind: &str,
    row: &serde_json::Map<String, Value>,
    blocks: &[RecordBlock],
) -> Option<PromptEvidence> {
    if row.get("isSidechain") == Some(&Value::Bool(true)) {
        return None;
    }
    if kind != "user" {
        return None;
    }
    let message = row.get("message")?;
    let content = message.get("content")?;
    let text = content.as_str().or_else(|| {
        let items = content.as_array()?;
        (items.len() == 1 && items[0].get("type")?.as_str()? == "text")
            .then(|| items[0].get("text")?.as_str())
            .flatten()
    })?;
    if matches!(
        text,
        "[Request interrupted by user]" | "[Request interrupted by user for tool use]"
    ) {
        return Some(PromptEvidence::Interrupted);
    }
    (!blocks.is_empty())
        .then(|| PromptEvidence::User(format!("{:x}", Sha256::digest(text.as_bytes()))))
}

struct Pending {
    line: Line,
    uuid: Option<Uuid>,
    first_user: bool,
    hash: Sha256,
}

pub(crate) struct Record {
    native: String,
    cwd: String,
    file_key: String,
    offset: u64,
    hash: Sha256,
    seen: HashSet<Uuid>,
    chain_head: Option<String>,
    first_user_seen: bool,
    pending: Option<Pending>,
}

impl Record {
    pub(crate) fn new(native: String, file_key: String, cwd: String) -> Result<Self> {
        canonical_uuid(&native)?;
        if file_key.len() != 64
            || !file_key
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(Fault::ReplacedFile);
        }
        Ok(Self {
            native,
            cwd,
            file_key,
            offset: 0,
            hash: Sha256::new(),
            seen: HashSet::new(),
            chain_head: None,
            first_user_seen: false,
            pending: None,
        })
    }

    pub(crate) fn cursor(&self) -> Cursor {
        Cursor {
            file_key: Some(self.file_key.clone()),
            offset: self.offset,
            prefix_hash: (self.offset != 0).then(|| format!("{:x}", self.hash.clone().finalize())),
        }
    }

    pub(crate) fn offer(
        &mut self,
        raw: &[u8],
        verify_cwd: impl FnOnce(&str) -> bool,
    ) -> Result<&Line> {
        if raw.len() > MAX_LINE + 1 {
            return Err(Fault::LineLimit);
        }
        if !raw.ends_with(b"\n") {
            return Err(if raw.len() > MAX_LINE {
                Fault::LineLimit
            } else {
                Fault::PartialLine
            });
        }
        let offset = self.offset + raw.len() as u64;
        if offset > MAX_FILE {
            return Err(Fault::FileLimit);
        }
        let mut hash = self.hash.clone();
        hash.update(raw);
        let after = Cursor {
            file_key: Some(self.file_key.clone()),
            offset,
            prefix_hash: Some(format!("{:x}", hash.clone().finalize())),
        };
        if self.pending.is_some() {
            let pending = self.pending.as_ref().unwrap();
            return if pending.line.after == after {
                Ok(&pending.line)
            } else {
                Err(Fault::ChangedPrefix)
            };
        }
        let raw = std::str::from_utf8(raw).map_err(|_| Fault::BadLine)?;
        let row: Value = serde_json::from_str(raw).map_err(|_| Fault::BadLine)?;
        let row = row.as_object().ok_or(Fault::BadLine)?;
        let kind = row.get("type").and_then(Value::as_str);
        // Claude writes file-history snapshots before the referenced user row.
        // Those opaque rows have a message ID but no session ID or chain UUID.
        let snapshot = kind == Some("file-history-snapshot")
            && !row.contains_key("sessionId")
            && !row.contains_key("uuid")
            && !row.contains_key("parentUuid")
            && !row.contains_key("message")
            && row
                .get("messageId")
                .and_then(Value::as_str)
                .is_some_and(|id| {
                    canonical_uuid(id).is_ok()
                        && row
                            .get("snapshot")
                            .and_then(|value| value.get("messageId"))
                            .and_then(Value::as_str)
                            == Some(id)
                });
        if !snapshot && row.get("sessionId").and_then(Value::as_str) != Some(self.native.as_str()) {
            return Err(Fault::ForeignSession);
        }
        let kind = kind.ok_or(Fault::MissingField)?;
        let uuid = match row.get("uuid") {
            Some(value) => Some(canonical_uuid(value.as_str().ok_or(Fault::MissingField)?)?),
            None => None,
        };
        if let Some(uuid) = uuid {
            if self.seen.contains(&uuid) {
                return Err(Fault::DuplicateUuid);
            }
            let parent = row.get("parentUuid").ok_or(Fault::MissingField)?;
            if !parent.is_null() {
                let parent = canonical_uuid(parent.as_str().ok_or(Fault::MissingField)?)?;
                if !self.seen.contains(&parent) {
                    return Err(Fault::UnknownParent);
                }
            }
        }
        let role = match kind {
            "user" => Some(Role::User),
            "assistant" => Some(Role::Assistant),
            _ => None,
        };
        let side = row.get("isSidechain") == Some(&Value::Bool(true));
        let visible = role.is_some()
            && !side
            && row.get("isMeta") != Some(&Value::Bool(true))
            && row.get("isCompactSummary") != Some(&Value::Bool(true));
        let first_user = !side && role == Some(Role::User) && !self.first_user_seen;
        if first_user {
            let cwd = row
                .get("cwd")
                .and_then(Value::as_str)
                .ok_or(Fault::MissingField)?;
            if !verify_cwd(cwd) {
                return Err(Fault::WrongCwd);
            }
        }
        let mut blocks = Vec::new();
        if visible {
            let role = role.unwrap();
            let name = match role {
                Role::User => "user",
                Role::Assistant => "assistant",
            };
            let source = uuid.ok_or(Fault::MissingField)?.to_string();
            let message = row
                .get("message")
                .and_then(Value::as_object)
                .ok_or(Fault::MissingField)?;
            if message.get("role").and_then(Value::as_str) != Some(name) {
                return Err(Fault::MissingField);
            }
            match message.get("content").ok_or(Fault::MissingField)? {
                Value::String(text) => push_text(&mut blocks, &source, role, text)?,
                Value::Array(content) => {
                    for block in content {
                        let kind = block
                            .get("type")
                            .and_then(Value::as_str)
                            .ok_or(Fault::MissingField)?;
                        if kind == "text" {
                            push_text(
                                &mut blocks,
                                &source,
                                role,
                                block
                                    .get("text")
                                    .and_then(Value::as_str)
                                    .ok_or(Fault::MissingField)?,
                            )?;
                        }
                    }
                }
                _ => return Err(Fault::MissingField),
            }
        }
        let chain_head = uuid
            .filter(|_| role.is_some() && !side)
            .map(|id| id.to_string())
            .or_else(|| self.chain_head.clone());
        let line = Line {
            before: self.cursor(),
            after,
            chain_head,
            prompt: prompt_evidence(kind, row, &blocks),
            blocks,
        };
        Ok(&self
            .pending
            .insert(Pending {
                line,
                uuid,
                first_user,
                hash,
            })
            .line)
    }

    pub(crate) fn ack(&mut self, cursor: &Cursor) -> Result<()> {
        if self.cursor() == *cursor && self.pending.is_none() {
            return Ok(());
        }
        if self
            .pending
            .as_ref()
            .is_none_or(|pending| pending.line.after != *cursor)
        {
            return Err(Fault::ChangedPrefix);
        }
        let accepted = self.pending.take().expect("checked journal cursor");
        if let Some(uuid) = accepted.uuid {
            self.seen.insert(uuid);
        }
        self.chain_head = accepted.line.chain_head;
        self.first_user_seen |= accepted.first_user;
        self.hash = accepted.hash;
        self.offset = cursor.offset;
        Ok(())
    }

    /// Rebuild UUID attribution from byte zero through the authoritative cursor.
    /// The old in-memory state is preserved on any failure.
    pub(crate) fn resume(
        &mut self,
        reader: &mut (impl BufRead + Seek),
        cursor: &Cursor,
        verify_cwd: impl Fn(&str) -> bool,
    ) -> Result<()> {
        if cursor.file_key.as_deref() != Some(self.file_key.as_str()) {
            return Err(Fault::ReplacedFile);
        }
        if cursor.offset > MAX_FILE {
            return Err(Fault::FileLimit);
        }
        reader.seek(SeekFrom::Start(0)).map_err(|_| Fault::Io)?;
        let mut next = Self::new(self.native.clone(), self.file_key.clone(), self.cwd.clone())?;
        while next.offset < cursor.offset {
            let raw = read_line(reader)?.ok_or(Fault::ChangedPrefix)?;
            let accepted = next.offer(&raw, &verify_cwd)?.after.clone();
            if accepted.offset > cursor.offset {
                return Err(Fault::ChangedPrefix);
            }
            next.ack(&accepted)?;
        }
        if next.cursor() != *cursor {
            return Err(Fault::ChangedPrefix);
        }
        *self = next;
        Ok(())
    }

    /// Verify the same file and prefix before reading another line. EOF while
    /// attached is a poll result; sealing tells the caller when a tail is partial.
    pub(crate) fn poll(
        &mut self,
        reader: &mut (impl BufRead + Seek),
        observed_file_key: &str,
        sealed: bool,
        verify_cwd: impl FnOnce(&str) -> bool,
    ) -> Result<Option<&Line>> {
        if observed_file_key != self.file_key {
            return Err(Fault::ReplacedFile);
        }
        reader.seek(SeekFrom::Start(0)).map_err(|_| Fault::Io)?;
        let mut hash = Sha256::new();
        let mut remaining = self.offset;
        let mut bytes = [0; 16 * 1024];
        while remaining != 0 {
            let take = remaining.min(bytes.len() as u64) as usize;
            reader.read_exact(&mut bytes[..take]).map_err(|error| {
                if error.kind() == std::io::ErrorKind::UnexpectedEof {
                    Fault::ChangedPrefix
                } else {
                    Fault::Io
                }
            })?;
            hash.update(&bytes[..take]);
            remaining -= take as u64;
        }
        if hash.finalize() != self.hash.clone().finalize() {
            return Err(Fault::ChangedPrefix);
        }
        let Some(raw) = read_line(reader)? else {
            return if self.pending.is_some() {
                Err(Fault::ChangedPrefix)
            } else {
                Ok(None)
            };
        };
        if !sealed && !raw.ends_with(b"\n") && self.pending.is_none() {
            return Ok(None);
        }
        self.offer(&raw, verify_cwd).map(Some)
    }

    /// Only pass `exited` after obtaining the owner's durable exit evidence.
    /// The cursor in a Fault or Seal always names the last acknowledged line.
    pub(crate) fn next_frame(
        &mut self,
        reader: &mut (impl BufRead + Seek),
        observed_file_key: &str,
        exited: bool,
        verify_cwd: impl FnOnce(&str) -> bool,
    ) -> Option<FromRunner> {
        match self.poll(reader, observed_file_key, exited, verify_cwd) {
            Ok(Some(line)) => Some(FromRunner::RecordLine {
                before: line.before.clone(),
                after: line.after.clone(),
                chain_head: line.chain_head.clone(),
                blocks: line.blocks.clone(),
            }),
            Ok(None) if exited => Some(FromRunner::RecordSeal {
                cursor: self.cursor(),
                blocked_reason: None,
            }),
            Ok(None) => None,
            Err(reason) if exited => Some(FromRunner::RecordSeal {
                cursor: self.cursor(),
                blocked_reason: Some(reason.code().into()),
            }),
            Err(reason) => Some(FromRunner::RecordFault {
                cursor: self.cursor(),
                reason: reason.code().into(),
            }),
        }
    }

    pub(crate) fn pending_prompt(&self) -> Option<(u64, &PromptEvidence)> {
        let line = &self.pending.as_ref()?.line;
        Some((line.before.offset, line.prompt.as_ref()?))
    }
}

fn canonical_uuid(value: &str) -> Result<Uuid> {
    let uuid = Uuid::parse_str(value).map_err(|_| Fault::MissingField)?;
    if uuid.hyphenated().to_string() != value {
        return Err(Fault::MissingField);
    }
    Ok(uuid)
}

fn read_line(reader: &mut impl BufRead) -> Result<Option<Vec<u8>>> {
    let mut raw = Vec::new();
    reader
        .take((MAX_LINE + 2) as u64)
        .read_until(b'\n', &mut raw)
        .map_err(|_| Fault::Io)?;
    if raw.len() > MAX_LINE + usize::from(raw.ends_with(b"\n")) {
        return Err(Fault::LineLimit);
    }
    Ok((!raw.is_empty()).then_some(raw))
}

fn push_text(
    blocks: &mut Vec<RecordBlock>,
    source: &str,
    role: Role,
    mut text: &str,
) -> Result<()> {
    while !text.is_empty() {
        if blocks.len() >= MAX_RECORD_BLOCKS {
            return Err(Fault::BlockLimit);
        }
        let mut end = text.len().min(MAX_RECORD_BLOCK_BYTES);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        blocks.push(RecordBlock {
            source_uuid: source.into(),
            role,
            body: text[..end].into(),
        });
        text = &text[end..];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SID: &str = "00000000-0000-4000-8000-000000000001";
    const A: &str = "00000000-0000-4000-8000-000000000002";
    const B: &str = "00000000-0000-4000-8000-000000000003";
    const C: &str = "00000000-0000-4000-8000-000000000004";
    const D: &str = "00000000-0000-4000-8000-000000000005";

    fn user(uuid: &str, parent: Option<&str>, text: &str) -> Vec<u8> {
        let row = json!({"type":"user","sessionId":SID,"uuid":uuid,"parentUuid":parent,
            "cwd":"base","message":{"role":"user","content":text}});
        format!("{row}\n").into_bytes()
    }

    fn record() -> Record {
        Record::new(SID.into(), "a".repeat(64), "base".into()).unwrap()
    }

    #[test]
    fn terminal_record_opaque_rows_forks_and_cursor_replay() {
        let first = user(A, None, "<same>");
        let opaque = format!(
            "{}\n",
            json!({"type":"future","sessionId":SID,"uuid":B,"parentUuid":A,
            "payload":"x".repeat(1024 * 1024 + 1)})
        )
        .into_bytes();
        let branch = user(C, Some(A), "<same>");
        let root = user(D, None, "new root");
        let mut scanner = record();
        let row = scanner.offer(&first, |cwd| cwd == "base").unwrap().clone();
        assert!(scanner.ack(&row.before).is_err());
        assert_eq!(scanner.offer(&first, |_| false).unwrap(), &row);
        scanner.ack(&row.after).unwrap();
        let hidden = scanner.offer(&opaque, |_| false).unwrap().clone();
        assert!(hidden.blocks.is_empty());
        scanner.ack(&hidden.after).unwrap();
        let fork = scanner.offer(&branch, |_| false).unwrap().clone();
        assert_eq!(fork.blocks[0].body, "<same>");
        scanner.ack(&fork.after).unwrap();
        let new_root = scanner.offer(&root, |_| false).unwrap().clone();
        scanner.ack(&new_root.after).unwrap();

        let data = [first, opaque, branch, root].concat();
        let mut rebuilt = record();
        rebuilt
            .resume(&mut std::io::Cursor::new(&data), &new_root.after, |cwd| {
                cwd == "base"
            })
            .unwrap();
        assert_eq!(rebuilt.cursor(), new_root.after);
        assert_eq!(
            rebuilt.offer(&user(B, Some(C), "hidden UUID reused"), |_| true),
            Err(Fault::DuplicateUuid)
        );
    }

    #[test]
    fn terminal_record_refuses_bad_identity_missing_fields_and_half_lines() {
        let mut scanner = record();
        assert_eq!(scanner.offer(b"{\n", |_| true), Err(Fault::BadLine));
        assert_eq!(scanner.offer(b"{}\n", |_| true), Err(Fault::ForeignSession));
        let no_parent = format!("{}\n", json!({"type":"future","sessionId":SID,"uuid":A}));
        assert_eq!(
            scanner.offer(no_parent.as_bytes(), |_| true),
            Err(Fault::MissingField)
        );
        assert_eq!(
            scanner.offer(&user(A, Some(B), "dangling"), |_| true),
            Err(Fault::UnknownParent)
        );
        assert_eq!(
            scanner.offer(&user(A, None, "wrong cwd"), |_| false),
            Err(Fault::WrongCwd)
        );
        assert_eq!(scanner.offer(b"\xff\n", |_| true), Err(Fault::BadLine));
        assert_eq!(
            scanner.offer(&user(A, None, "missing newline")[..10], |_| true),
            Err(Fault::PartialLine)
        );
        let good = user(A, None, "valid");
        let line = scanner.offer(&good, |_| true).unwrap().clone();
        let mut changed = good.clone();
        let at = changed.iter().position(|byte| *byte == b'v').unwrap();
        changed[at] = b'w';
        assert_eq!(scanner.offer(&changed, |_| true), Err(Fault::ChangedPrefix));
        assert_eq!(scanner.cursor(), line.before);
        let mut rebuilt = record();
        assert_eq!(
            rebuilt.resume(&mut std::io::Cursor::new(changed), &line.after, |_| true),
            Err(Fault::ChangedPrefix)
        );
    }

    #[test]
    fn terminal_record_advances_over_claude_file_history_before_user_message() {
        let snapshot = json!({"type":"file-history-snapshot", "messageId": A,
            "snapshot":{"messageId": A, "trackedFileBackups": {}}, "isSnapshotUpdate": false});
        let mut scanner = record();
        let mut foreign = snapshot.clone();
        foreign["sessionId"] = B.into();
        assert_eq!(
            scanner.offer(format!("{foreign}\n").as_bytes(), |_| true),
            Err(Fault::ForeignSession)
        );
        let mut message = snapshot.clone();
        message["type"] = "user".into();
        assert_eq!(
            scanner.offer(format!("{message}\n").as_bytes(), |_| true),
            Err(Fault::ForeignSession)
        );
        let line = scanner
            .offer(format!("{snapshot}\n").as_bytes(), |_| false)
            .unwrap();
        assert!(line.blocks.is_empty());
        assert!(line.chain_head.is_none());
        let after = line.after.clone();
        scanner.ack(&after).unwrap();
        let line = scanner
            .offer(&user(A, None, "first"), |cwd| cwd == "base")
            .unwrap();
        assert_eq!(line.before, after);
        assert_eq!(line.blocks[0].body, "first");
    }

    #[test]
    fn terminal_record_exit_waits_for_line_ack_and_seals_at_safe_cursor() {
        let line = user(A, None, "one");
        let data = [&line[..], b"{\"type\":"].concat();
        let mut file = std::io::Cursor::new(data);
        let mut scanner = record();
        let key = scanner.file_key.clone();
        let offered = scanner
            .next_frame(&mut file, &key, false, |_| true)
            .unwrap();
        assert_eq!(
            scanner.next_frame(&mut file, &key, true, |_| false),
            Some(offered.clone())
        );
        let FromRunner::RecordLine { after, .. } = offered else {
            panic!("expected line")
        };
        scanner.ack(&after).unwrap();
        assert_eq!(scanner.next_frame(&mut file, &key, false, |_| false), None);
        assert_eq!(
            scanner.next_frame(&mut file, &key, true, |_| false),
            Some(FromRunner::RecordSeal {
                cursor: after,
                blocked_reason: Some("partial_line".into()),
            })
        );
    }

    #[test]
    fn terminal_record_sidechain_is_hidden_and_file_replacement_or_truncation_faults() {
        let first = user(A, None, "<visible>");
        let mut side: Value = serde_json::from_slice(&user(B, Some(A), "hidden")).unwrap();
        side["isSidechain"] = Value::Bool(true);
        let side = format!("{side}\n");
        let mut fork: Value = serde_json::from_slice(&user(C, Some(B), "<visible>")).unwrap();
        fork["cwd"] = Value::String("base/subdirectory".into());
        let fork = format!("{fork}\n");
        let mut scanner = record();
        let row = scanner.offer(&first, |cwd| cwd == "base").unwrap().clone();
        scanner.ack(&row.after).unwrap();
        let row = scanner
            .offer(side.as_bytes(), |_| panic!("sidechain cwd"))
            .unwrap()
            .clone();
        assert!(row.blocks.is_empty());
        assert_eq!(row.chain_head.as_deref(), Some(A));
        scanner.ack(&row.after).unwrap();
        let row = scanner
            .offer(fork.as_bytes(), |_| panic!("later cwd"))
            .unwrap()
            .clone();
        assert_eq!(row.blocks[0].body, "<visible>");
        scanner.ack(&row.after).unwrap();
        let mut truncated = std::io::Cursor::new(first);
        assert_eq!(
            scanner.poll(&mut truncated, &"b".repeat(64), false, |_| true),
            Err(Fault::ReplacedFile)
        );
        assert_eq!(
            scanner.poll(&mut truncated, &"a".repeat(64), false, |_| true),
            Err(Fault::ChangedPrefix)
        );
    }

    #[test]
    fn terminal_record_bounds_and_utf8_blocks() {
        let mut scanner = record();
        let row = scanner
            .offer(&user(A, None, &"字".repeat(11000)), |_| true)
            .unwrap();
        assert_eq!(row.blocks.len(), 2);
        assert_eq!(row.blocks[0].body.len(), 32766);
        assert_eq!(row.blocks[1].body.len(), 234);
        let mut scanner = record();
        assert_eq!(
            scanner.offer(&vec![b'x'; MAX_LINE + 1], |_| true),
            Err(Fault::LineLimit)
        );
        let content = vec![json!({"type":"text","text":"x"}); MAX_RECORD_BLOCKS + 1];
        let row = format!(
            "{}\n",
            json!({"type":"assistant","sessionId":SID,"uuid":A,
            "parentUuid":null,"message":{"role":"assistant","content":content}})
        );
        assert_eq!(
            scanner.offer(row.as_bytes(), |_| true),
            Err(Fault::BlockLimit)
        );
    }
}
