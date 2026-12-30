//! Per-generation admission and delivery receipts for chat submissions.
#![allow(dead_code)]

use crate::agent::terminal_hook::{EventKind, EventMetadata, EventName};
use ferry_protocol::terminal_conversation::{
    ChatBlock as Block, ChatReceipt, ChatResult, MAX_CHAT_BYTES,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

const REQUESTS: usize = 4096;
const CHECK: Duration = Duration::from_millis(900);
const PIECE_DELAY: Duration = Duration::from_millis(12);
const CONFIRM: Duration = Duration::from_secs(3);

pub(crate) fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

fn text_to_type(text: &str) -> Result<String, Block> {
    if text.len() > MAX_CHAT_BYTES {
        return Err(Block::InvalidText);
    }
    let mut clean: String = text
        .chars()
        .filter(|&ch| ch == '\n' || !ch.is_control())
        .collect();
    match clean.trim_start().chars().next() {
        None => return Err(Block::InvalidText),
        Some('/') => return Err(Block::Slash),
        Some('!') => clean.insert(0, ' '),
        _ => {}
    }
    if clean
        .split_whitespace()
        .next_back()
        .is_some_and(|word| word.strip_prefix('@').is_some_and(|name| !name.is_empty()))
        && !clean.ends_with(char::is_whitespace)
    {
        clean.push(' ');
    }
    if clean.len() > MAX_CHAT_BYTES {
        return Err(Block::InvalidText);
    }
    Ok(clean)
}

/// Recognize only the current prompt and cursor. Unknown layouts fail closed.
pub(super) fn prompt_echo(screen: &vt100::Screen, sent: &str) -> bool {
    let (row, col) = screen.cursor_position();
    let (rows, cols) = screen.size();
    if screen.alternate_screen() || col >= cols.get() || row + 1 >= rows.get() {
        return false;
    }
    let cells = |row, start, end| {
        (start..end)
            .filter_map(move |col| screen.cell(row, col))
            .filter(|cell| !cell.is_wide_continuation())
            .map(|cell| {
                if cell.has_contents() {
                    cell.contents()
                } else {
                    " "
                }
            })
            .collect::<String>()
    };
    let prefix = cells(row, 0, col);
    fn prompt_input(line: &str) -> Option<&str> {
        ["❯ ", "  ❯ ", "❯\u{a0}", ">\u{a0}"]
            .into_iter()
            .find_map(|mark| line.strip_prefix(mark))
    }
    if prompt_input(&prefix).is_none() {
        // Claude indents continuations. Follow only contiguous input rows
        // back to their prompt mark.
        if !prefix.starts_with("  ")
            || !(0..row)
                .rev()
                .map(|line| cells(line, 0, cols.get()))
                .take_while(|line| {
                    prompt_input(line).is_some()
                        || (!line.trim().is_empty() && line.starts_with("  "))
                })
                .any(|line| prompt_input(&line).is_some())
        {
            return false;
        }
    }
    let last = sent.rsplit('\n').next().unwrap_or_default();
    let mut suffix = last.chars().rev().take(14).collect::<Vec<_>>();
    suffix.reverse();
    let suffix = suffix.into_iter().collect::<String>();
    let prompt = prompt_input(&prefix);
    let input = prompt.unwrap_or(&prefix);
    let after = cells(row, col, cols.get());
    let quoted_hint = after.trim_end().ends_with('"');
    // On a narrow terminal Claude can truncate the hint at the screen edge.
    let truncated_hint = screen
        .cell(row, cols.get() - 1)
        .is_some_and(|cell| cell.contents() == "…")
        && after.bytes().filter(|&byte| byte == b'"').count() == 1;
    // Claude's empty composer can contain a muted welcome hint to the right
    // of its cursor. Ordinary unstyled input at that position is still a draft.
    let welcome_hint = sent.is_empty()
        && prompt == Some("")
        && after.starts_with("Try \"")
        && cells(row + 1, 0, cols.get()).trim_end().starts_with("────")
        && screen.cell(row, col).is_some_and(|first| {
            ((quoted_hint && (first.fgcolor() != vt100::Color::Default || first.dim()))
                || (truncated_hint && first.dim()))
                && (col..cols.get())
                    .filter_map(|column| screen.cell(row, column))
                    .filter(|cell| {
                        cell.has_contents()
                            && (truncated_hint || !cell.contents().trim().is_empty())
                    })
                    .all(|cell| {
                        cell.fgcolor() == first.fgcolor()
                            && cell.dim() == first.dim()
                            && cell.bgcolor() == vt100::Color::Default
                            && !cell.inverse()
                    })
        });
    if (suffix.trim().is_empty() && !(sent.is_empty() && prompt == Some("")))
        || !input.ends_with(&suffix)
        || (last == suffix && prompt.is_some() && input != last)
        || (last.ends_with(' ')
            && !screen
                .cell(row, col.saturating_sub(1))
                .is_some_and(|cell| cell.has_contents()))
        || (!after.trim().is_empty() && !welcome_hint)
    {
        return false;
    }
    !(row + 1..rows.get()).any(|below| {
        (0..cols.get()).any(|col| {
            screen.cell(below, col).is_some_and(|cell| {
                cell.has_contents() && (cell.inverse() || cell.bgcolor() != vt100::Color::Default)
            })
        })
    })
}

#[derive(Default)]
pub(crate) struct Chat {
    pub(crate) supported: bool,
    idle: Option<bool>,
    waiting: bool,
    draft: bool,
    draft_revision: u64,
    terminal_enters: VecDeque<u64>,
    terminal_order_lost: bool,
    chat_submit: Option<String>,
    continuous: bool,
    #[cfg(feature = "terminal-conversation-test")]
    trial: Option<Trial>,
    active: Option<Attempt>,
    entries: HashMap<String, Entry>,
    receipt_version: u64,
    order: u64,
    record_seen: Option<u64>,
}

#[cfg(feature = "terminal-conversation-test")]
struct Trial {
    id: String,
    fault: ferry_protocol::terminal_conversation::ChatFault,
    reached: bool,
    returned: bool,
}

#[cfg(feature = "terminal-conversation-test")]
impl Chat {
    pub(super) fn trial(
        &mut self,
        id: String,
        fault: Option<ferry_protocol::terminal_conversation::ChatFault>,
    ) -> (bool, bool) {
        if let Some(fault) = fault {
            self.trial = Some(Trial {
                id: id.clone(),
                fault,
                reached: false,
                returned: false,
            });
        }
        self.trial
            .as_ref()
            .filter(|trial| trial.id == id)
            .map_or((false, false), |trial| (trial.reached, trial.returned))
    }

    pub(super) fn trial_write(&mut self, id: &str, enter: bool) {
        use ferry_protocol::terminal_conversation::ChatFault;
        let Some(trial) = self.trial.as_mut().filter(|trial| trial.id == id) else {
            return;
        };
        trial.returned |= enter;
        match trial.fault {
            ChatFault::Approval if !enter => {
                trial.reached = true;
                self.permission();
            }
            ChatFault::AfterTyping
                if self
                    .active
                    .as_ref()
                    .is_some_and(|a| a.offset == a.text.len()) =>
            {
                trial.reached = true;
                if let Some(active) = self.active.as_mut() {
                    active.expires = Instant::now() + Duration::from_secs(10);
                }
            }
            ChatFault::AfterReturn if enter => trial.reached = true,
            _ => {}
        }
    }

    fn trial_confirmation(&mut self, hash: &str) -> bool {
        use ferry_protocol::terminal_conversation::ChatFault;
        let Some(trial) = self.trial.as_mut() else {
            return false;
        };
        let matches = self
            .entries
            .get(&trial.id)
            .and_then(|entry| entry.confirmation.as_ref())
            .is_some_and(|proof| proof.hash == hash);
        if trial.returned
            && matches
            && matches!(
                trial.fault,
                ChatFault::AfterReturn | ChatFault::BeforeConfirmation
            )
        {
            trial.reached = true;
            return true;
        }
        false
    }
}

struct Entry {
    result: ChatResult,
    confirmation: Option<Confirmation>,
    version: u64,
}

struct Confirmation {
    hash: String,
    floor: u64,
    order: u64,
    late_hook: bool,
    late_record: bool,
}

struct Attempt {
    id: String,
    connection: String,
    text: String,
    offset: usize,
    next: Instant,
    expires: Instant,
    challenge: Option<(String, Instant)>,
    screen_before: Option<u64>,
    echo_until: Option<Instant>,
}

impl Chat {
    pub(crate) fn fresh() -> Self {
        Self {
            continuous: true,
            ..Self::default()
        }
    }

    pub(crate) fn lookup(&mut self, id: &str) -> ChatResult {
        if let Some(receipt) = self.receipt(id) {
            return receipt.result;
        }
        if !self.continuous || self.entries.len() == REQUESTS {
            return ChatResult::Unconfirmed;
        }
        // Fence out a delayed POST for the same request after reporting it absent.
        self.entries.insert(
            id.into(),
            Entry {
                result: ChatResult::NeverAdmitted,
                confirmation: None,
                version: 0,
            },
        );
        ChatResult::NeverAdmitted
    }

    pub(crate) fn dismiss(&mut self, id: &str) -> ChatResult {
        if let Some(entry) = self.entries.get_mut(id) {
            if entry.result == ChatResult::Unconfirmed {
                entry.result = ChatResult::Dismissed;
                self.receipt_version += 1;
                entry.version = self.receipt_version;
            }
            return entry.result.clone();
        }
        if self.entries.len() == REQUESTS {
            return ChatResult::Unconfirmed;
        }
        // An unavailable receipt can still have a delayed POST on this lane.
        self.entries.insert(
            id.into(),
            Entry {
                result: ChatResult::Dismissed,
                confirmation: None,
                version: 0,
            },
        );
        ChatResult::Dismissed
    }

    pub(crate) fn ready(&mut self) {
        self.idle = Some(true);
        self.waiting = false;
    }

    fn permission(&mut self) {
        self.waiting = true;
        self.abort(Block::Waiting);
    }

    pub(crate) fn lost_hooks(&mut self) {
        self.supported = false;
        self.idle = None;
        self.abort(Block::Unknown);
    }

    pub(crate) fn disconnect(&mut self, connection: &str) {
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.connection == connection)
        {
            self.abort(Block::Unknown);
        }
    }

    pub(crate) fn hook(&mut self, event: &EventMetadata, now: Instant) {
        match event.hook_event_name {
            EventName::SessionStart => {
                if self.writing() {
                    self.abort(Block::Unknown);
                }
                self.terminal_enters.clear();
                self.terminal_order_lost = false;
                self.ready();
            }
            EventName::Stop => {
                if self.writing() {
                    self.abort(Block::Stopped);
                }
                self.ready();
            }
            EventName::UserPromptSubmit => {
                self.idle = self.idle.map(|_| false);
                if self.writing() {
                    self.abort(Block::Unknown);
                }
                if self.chat_submit.is_some() && self.chat_submit == event.prompt_hash {
                    self.chat_submit = None;
                } else if let Some(through) = self.terminal_enters.pop_front() {
                    self.draft = self.draft_revision != through;
                }
                #[cfg(feature = "terminal-conversation-test")]
                if event
                    .prompt_hash
                    .as_deref()
                    .is_some_and(|hash| self.trial_confirmation(hash))
                {
                    return;
                }
                for entry in self.entries.values_mut() {
                    if entry.result == ChatResult::Dismissed
                        && let Some(proof) = &mut entry.confirmation
                        && event.prompt_hash.as_ref() == Some(&proof.hash)
                    {
                        proof.late_hook = true;
                        if proof.late_record {
                            entry.confirmation = None;
                        }
                        continue;
                    }
                    if matches!(entry.result, ChatResult::Sending)
                        && let Some(proof) = &entry.confirmation
                        && now < self.active.as_ref().map_or(now, |active| active.expires)
                        && event.prompt_hash.as_ref() == Some(&proof.hash)
                    {
                        entry.result = ChatResult::Sent { line_offset: None };
                        self.receipt_version += 1;
                        entry.version = self.receipt_version;
                        self.active = None;
                    }
                }
            }
            EventName::PermissionRequest => {
                self.waiting = true;
                self.abort(Block::Waiting);
            }
            EventName::Notification if matches!(event.kind, Some(EventKind::PermissionPrompt)) => {
                self.waiting = true;
                self.abort(Block::Waiting);
            }
            EventName::PreToolUse | EventName::PostToolUse if self.idle == Some(true) => {
                // No submit was observed. In particular, the async tool hook
                // can arrive ahead of the submit hook.
                self.idle = None;
                if self.writing() {
                    self.abort(Block::Unknown);
                }
            }
            EventName::SessionEnd => {
                self.idle = None;
                self.abort(Block::Stopped);
            }
            _ => {}
        }
    }

    pub(crate) fn terminal_keys(&mut self, bytes: &[u8]) {
        // Use the Enter preceding the hook, even if later keys reached the PTY.
        for keys in bytes.split_inclusive(|byte| *byte == b'\r') {
            let enter = keys.last() == Some(&b'\r');
            let keys = if enter { &keys[..keys.len() - 1] } else { keys };
            if keys.iter().any(|b| *b >= b' ' && *b != 0x7f)
                || keys.contains(&0x1b) && keys.len() > 1
                || keys.iter().any(|b| matches!(b, 0x10 | 0x0e | 0x12 | 0x0a))
            {
                self.draft_revision += 1;
                self.draft = true;
            }
            if enter && self.draft && !self.terminal_order_lost {
                if self.terminal_enters.len() == 64 {
                    self.terminal_enters.clear();
                    self.terminal_order_lost = true;
                } else {
                    self.terminal_enters.push_back(self.draft_revision);
                }
            }
        }
    }

    pub(crate) fn writing(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| !active.text.is_empty())
    }

    pub(crate) fn reason(&self) -> Option<Block> {
        if !self.supported {
            Some(Block::Unsupported)
        } else if self.waiting {
            Some(Block::Waiting)
        } else if self.draft {
            Some(Block::Draft)
        } else if self.idle.is_none() {
            Some(Block::Unknown)
        } else if self.active.is_some()
            || self
                .entries
                .values()
                .any(|e| e.result == ChatResult::Unconfirmed)
        {
            Some(Block::Pending)
        } else if self.idle == Some(false) {
            Some(Block::Busy)
        } else {
            None
        }
    }

    pub(crate) fn receipt(&self, id: &str) -> Option<ChatReceipt> {
        Some(ChatReceipt {
            send_id: id.into(),
            result: self.entries.get(id)?.result.clone(),
        })
    }

    pub(crate) fn next_receipt(&self, after: u64) -> Option<(u64, ChatReceipt)> {
        let (id, entry) = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.version > after)
            .min_by_key(|(_, entry)| entry.version)?;
        Some((entry.version, self.receipt(id)?))
    }

    pub(crate) fn start(
        &mut self,
        id: String,
        connection: String,
        text: &str,
        external: Option<Block>,
        now: Instant,
    ) -> ChatReceipt {
        if let Some(prior) = self.receipt(&id) {
            return prior;
        }
        if self.entries.len() == REQUESTS {
            return ChatReceipt {
                send_id: id,
                result: ChatResult::NotSent {
                    reason: Block::Limit,
                },
            };
        }
        let result = match text_to_type(text).and_then(|text| {
            if let Some(reason) = self.reason().or(external) {
                return Err(reason);
            }
            let hash = digest(&text);
            // Both confirmation streams correlate by text. Keep a dismissed
            // prompt's evidence attributable to its original receipt.
            if self.entries.values().any(|entry| {
                entry.result == ChatResult::Dismissed
                    && entry
                        .confirmation
                        .as_ref()
                        .is_some_and(|proof| proof.hash == hash)
            }) {
                return Err(Block::Pending);
            }
            Ok(text)
        }) {
            Err(reason) => ChatResult::NotSent { reason },
            Ok(text) => {
                self.active = Some(Attempt {
                    id: id.clone(),
                    connection,
                    text,
                    offset: 0,
                    next: now,
                    expires: now + CHECK,
                    challenge: None,
                    screen_before: None,
                    echo_until: None,
                });
                ChatResult::Sending
            }
        };
        self.entries.insert(
            id.clone(),
            Entry {
                result: result.clone(),
                confirmation: None,
                version: 0,
            },
        );
        ChatReceipt {
            send_id: id,
            result,
        }
    }

    pub(crate) fn abort(&mut self, reason: Block) {
        let Some(active) = self.active.take() else {
            return;
        };
        let entry = self
            .entries
            .get_mut(&active.id)
            .expect("active chat receipt");
        if entry.confirmation.is_some() {
            entry.result = ChatResult::Unconfirmed;
        } else {
            if active.offset > 0 {
                self.draft_revision += 1;
                self.draft = true;
            }
            entry.result = ChatResult::NotSent { reason };
        }
        self.receipt_version += 1;
        entry.version = self.receipt_version;
    }

    pub(crate) fn tick(&mut self, now: Instant) {
        if self
            .active
            .as_ref()
            .is_some_and(|active| now >= active.expires)
        {
            self.abort(Block::Unknown);
        }
    }

    pub(crate) fn poll(&mut self, id: &str, connection: &str, now: Instant) -> Option<String> {
        self.tick(now);
        let active = self.active.as_mut()?;
        if active.id != id
            || active.connection != connection
            || active.text.is_empty()
            || active.next > now
            || active.challenge.is_some()
        {
            return None;
        }
        #[cfg(feature = "terminal-conversation-test")]
        if self.trial.as_ref().is_some_and(|trial| {
            trial.id == id
                && trial.reached
                && trial.fault == ferry_protocol::terminal_conversation::ChatFault::AfterTyping
        }) {
            return None;
        }
        let challenge = uuid::Uuid::new_v4().to_string();
        active.challenge = Some((challenge.clone(), now + CHECK));
        Some(challenge)
    }

    /// Returns one authorized piece. The caller holds the lane through I/O.
    pub(crate) fn piece(
        &mut self,
        id: &str,
        connection: &str,
        challenge: &str,
        now: Instant,
        screen: &vt100::Screen,
        screen_seq: u64,
        record_floor: Option<u64>,
    ) -> Option<(Vec<u8>, Instant)> {
        self.tick(now);
        let active = self.active.as_mut()?;
        let (expected, deadline) = active.challenge.as_ref()?;
        if active.id != id
            || active.connection != connection
            || expected != challenge
            || now >= *deadline
        {
            return None;
        }
        let deadline = *deadline;
        active.challenge = None;
        if active.offset == active.text.len() {
            let fresh = active
                .screen_before
                .is_some_and(|before| screen_seq > before);
            let echo = fresh && prompt_echo(screen, &active.text);
            #[cfg(feature = "terminal-conversation-test")]
            let echo = if let Some(trial) = self.trial.as_mut().filter(|trial| {
                trial.id == id
                    && trial.fault == ferry_protocol::terminal_conversation::ChatFault::MissingEcho
            }) {
                trial.reached = true;
                false
            } else {
                echo
            };
            let Some(floor) = record_floor.filter(|_| echo) else {
                if active.echo_until.is_some_and(|until| now < until) {
                    active.next = now + Duration::from_millis(40);
                    active.expires = now + CHECK;
                } else {
                    self.abort(if echo { Block::Unknown } else { Block::Echo });
                }
                return None;
            };
            self.order += 1;
            let entry = self.entries.get_mut(id).expect("active chat receipt");
            entry.confirmation = Some(Confirmation {
                hash: digest(&active.text),
                floor,
                order: self.order,
                late_hook: false,
                late_record: false,
            });
            self.idle = self.idle.map(|_| false);
            self.chat_submit = Some(digest(&active.text));
            active.text.clear();
            active.expires = now + CONFIRM;
            return Some((vec![b'\r'], deadline));
        }
        if active.offset == 0 && !prompt_echo(screen, "") {
            self.abort(Block::Draft);
            return None;
        }
        let rest = &active.text[active.offset..];
        let end = if rest.starts_with('\n') {
            1
        } else {
            let mut end = rest.find('\n').unwrap_or(rest.len()).min(48);
            while !rest.is_char_boundary(end) {
                end -= 1;
            }
            end
        };
        let bytes = rest.as_bytes()[..end].to_vec();
        active.offset += end;
        if active.offset == active.text.len() {
            active.screen_before = Some(screen_seq);
            active.echo_until = Some(now + Duration::from_millis(600));
        }
        active.next = now
            + if active.offset == active.text.len() {
                Duration::from_millis(120)
            } else {
                PIECE_DELAY
            };
        active.expires = now + CHECK;
        Some((bytes, deadline))
    }

    pub(crate) fn needs_echo(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| !active.text.is_empty() && active.offset == active.text.len())
    }

    pub(crate) fn write_failed(&mut self, id: &str, submitted: bool, reason: Block) {
        if !submitted && let Some(entry) = self.entries.get_mut(id) {
            entry.confirmation = None;
            self.chat_submit = None;
        }
        self.abort(reason);
    }

    pub(crate) fn defer(&mut self, id: &str, challenge: &str) {
        if let Some(active) = &mut self.active
            && active.id == id
            && active
                .challenge
                .as_ref()
                .is_some_and(|(expected, _)| expected == challenge)
        {
            active.challenge = None;
        }
    }

    pub(crate) fn record(
        &mut self,
        offset: u64,
        evidence: &crate::agent::terminal_record::PromptEvidence,
    ) {
        use crate::agent::terminal_record::PromptEvidence;
        if self.record_seen.is_some_and(|seen| offset <= seen) {
            return;
        }
        self.record_seen = Some(offset);
        let hash = match evidence {
            PromptEvidence::Interrupted => {
                if self.writing() {
                    self.abort(Block::Stopped);
                }
                self.ready();
                return;
            }
            PromptEvidence::User(hash) => {
                if self.writing() {
                    self.abort(Block::Busy);
                }
                hash
            }
        };
        #[cfg(feature = "terminal-conversation-test")]
        if self.trial_confirmation(hash) {
            return;
        }
        let candidate =
            self.entries
                .iter_mut()
                .filter_map(|(id, entry)| {
                    let proof = entry.confirmation.as_ref()?;
                    (offset >= proof.floor && hash == &proof.hash && !proof.late_record)
                        .then_some((proof.order, id, entry))
                })
                .min_by_key(|(order, _, _)| *order);
        let Some((_, id, entry)) = candidate else {
            return;
        };
        if entry.result == ChatResult::Dismissed
            && let Some(proof) = &mut entry.confirmation
        {
            proof.late_record = true;
            if proof.late_hook {
                entry.confirmation = None;
            }
            return;
        }
        entry.result = ChatResult::Sent {
            line_offset: Some(offset),
        };
        entry.confirmation = None;
        if self.active.as_ref().is_some_and(|active| &active.id == id) {
            self.active = None;
        }
        self.receipt_version += 1;
        entry.version = self.receipt_version;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::terminal_record::PromptEvidence;
    use std::num::NonZeroU16;

    fn screen(text: &str) -> vt100::Parser {
        let mut parser = vt100::Parser::new(
            NonZeroU16::new(12).unwrap(),
            NonZeroU16::new(80).unwrap(),
            0,
        );
        parser.process(text.as_bytes());
        parser
    }

    fn event(name: EventName, hash: Option<String>) -> EventMetadata {
        serde_json::from_value(serde_json::json!({
            "hook_event_name": name,
            "session_id": "00000000-0000-4000-8000-000000000001",
            "prompt_hash": hash,
        }))
        .unwrap()
    }

    fn ready() -> Chat {
        let mut chat = Chat {
            supported: true,
            ..Default::default()
        };
        chat.ready();
        chat
    }

    fn start(chat: &mut Chat, id: &str, text: &str, now: Instant) -> ChatResult {
        chat.start(id.into(), "page".into(), text, None, now).result
    }

    fn piece(chat: &mut Chat, id: &str, now: Instant, pane: &str, seq: u64) -> Option<Vec<u8>> {
        let challenge = chat.poll(id, "page", now)?;
        chat.piece(
            id,
            "page",
            &challenge,
            now,
            screen(pane).screen(),
            seq,
            Some(10),
        )
        .map(|(bytes, _)| bytes)
    }

    #[test]
    fn terminal_chat_echo_requires_current_input_and_unselected_menu() {
        for (pane, text, allowed) in [
            ("❯ hello", "hello", true),
            ("❯ hello\x1b[D", "hello", false),
            ("❯ hello!", "hello", false),
            ("❯ existing draft hello", "hello", false),
            ("  hello", "hello", false),
            ("❯ first\r\n  second", "first\nsecond", true),
            ("❯ first\r\n\r\n  second", "first\nsecond", false),
            ("\x1b[?1049h❯ hello", "hello", false),
            (
                "❯ hello\x1b7\r\n  \x1b[7mchoice\x1b[0m\x1b8",
                "hello",
                false,
            ),
            (
                "❯ hello\x1b7\r\n  \x1b[44mchoice\x1b[0m\x1b8",
                "hello",
                false,
            ),
            ("❯ hello\x1b[H", "hello", false),
            ("❯ @word ", "@word ", true),
            ("❯ @word\x1b[C", "@word ", false),
            ("❯ ababcdefghijklmn", "zzabcdefghijklmn", true),
            ("❯ 文字🙂", "文字🙂", true),
            (">\u{a0}hello", "hello", true),
            (
                ">\u{a0}\x1b[38;2;110;109;106mTry \"fix lint errors\"\x1b[0m\r\n────\x1b[1;3H",
                "",
                true,
            ),
            (">\u{a0}Try \"fix lint errors\"\r\n────\x1b[1;3H", "", false),
        ] {
            assert_eq!(
                prompt_echo(screen(pane).screen(), text),
                allowed,
                "{pane:?}"
            );
        }
    }

    #[test]
    fn terminal_chat_accepts_a_uniform_dim_welcome_hint_only() {
        for (pane, allowed) in [
            (
                ">\u{a0}\x1b[2mTry \"fix lint errors\"\x1b[0m\r\n────\x1b[1;3H",
                true,
            ),
            (
                ">\u{a0}\x1b[2;44mTry \"fix lint errors\"\x1b[0m\r\n────\x1b[1;3H",
                false,
            ),
            (
                ">\u{a0}\x1b[2mTry \"fix\x1b[22m lint errors\"\r\n────\x1b[1;3H",
                false,
            ),
            (
                ">\u{a0}\x1b[2;7mTry \"fix lint errors\"\x1b[0m\r\n────\x1b[1;3H",
                false,
            ),
            (
                ">\u{a0}\x1b[2mTry \"fix lint errors\"\x1b[0m\r\n────\r\n\x1b[7mAllow\x1b[0m\x1b[1;3H",
                false,
            ),
            (">\u{a0}Try \"fix lint errors\"\r\n────\x1b[1;3H", false),
            (">\u{a0}existing draft\r\n────\x1b[1;3H", false),
        ] {
            assert_eq!(prompt_echo(screen(pane).screen(), ""), allowed, "{pane:?}");
        }
    }

    #[test]
    fn terminal_chat_accepts_a_dim_welcome_hint_truncated_at_the_right_edge() {
        let columns = 34;
        let divider = "─".repeat(usize::from(columns));
        for (name, hint, below, allowed) in [
            (
                "dim hint at the edge",
                "\x1b[2mTry \"abcdefghijklmnopqrstuvwxyz…",
                divider.as_str(),
                true,
            ),
            (
                "one empty cell at the edge",
                "\x1b[2mTry \"abcdefghijklmnopqrstuvwxy…",
                divider.as_str(),
                false,
            ),
            (
                "ASCII punctuation at the edge",
                "\x1b[2mTry \"abcdefghijklmnopqrstuvwxyz.",
                divider.as_str(),
                false,
            ),
            (
                "additional quote",
                "\x1b[2mTry \"abcdefghijklmnopqrstuvwxy\"…",
                divider.as_str(),
                false,
            ),
            (
                "dim style resets mid-hint",
                "\x1b[2mTry \"abcdefghijk\x1b[22mlmnopqrstuvwxyz…",
                divider.as_str(),
                false,
            ),
            (
                "space with a different style",
                "\x1b[2mTry\x1b[22m \x1b[2m\"abcdefghijklmnopqrstuvwxyz…",
                divider.as_str(),
                false,
            ),
            (
                "colored hint without dim style",
                "\x1b[90mTry \"abcdefghijklmnopqrstuvwxyz…",
                divider.as_str(),
                false,
            ),
            (
                "unstyled draft",
                "Try \"abcdefghijklmnopqrstuvwxyz…",
                divider.as_str(),
                false,
            ),
            (
                "missing divider",
                "\x1b[2mTry \"abcdefghijklmnopqrstuvwxyz…",
                "",
                false,
            ),
        ] {
            let mut parser = vt100::Parser::new(
                NonZeroU16::new(30).unwrap(),
                NonZeroU16::new(columns).unwrap(),
                0,
            );
            let pane = format!(">\u{a0}{hint}\x1b[0m\r\n{below}\x1b[1;3H");
            parser.process(pane.as_bytes());
            assert_eq!(prompt_echo(parser.screen(), ""), allowed, "{name}");

            if allowed {
                parser.process(b"\x1b[3;1H\x1b[7mAllow\x1b[0m\x1b[1;3H");
                assert!(!prompt_echo(parser.screen(), ""), "highlighted approval");
            }
        }
    }

    #[test]
    fn terminal_chat_sanitizes_commands_and_limits() {
        for text in ["/help", " \n/help", "\x1b/help"] {
            assert_eq!(text_to_type(text), Err(Block::Slash));
        }
        assert_eq!(text_to_type("!abc").unwrap(), " !abc");
        assert_eq!(text_to_type("x @word").unwrap(), "x @word ");
        assert_eq!(text_to_type("@word\n").unwrap(), "@word\n");
        assert_eq!(text_to_type("x\r\x1b\0\ty\nz").unwrap(), "xy\nz");
        assert_eq!(text_to_type("\r\t"), Err(Block::InvalidText));
        assert_eq!(
            text_to_type(&"x".repeat(MAX_CHAT_BYTES + 1)),
            Err(Block::InvalidText)
        );
        let mut chat = ready();
        let now = Instant::now();
        let text = format!("{}🙂\nmore", "x".repeat(47));
        assert_eq!(start(&mut chat, "a", &text, now), ChatResult::Sending);
        for (step, expected) in ["x".repeat(47), "🙂".into(), "\n".into(), "more".into()]
            .iter()
            .enumerate()
        {
            assert_eq!(
                piece(&mut chat, "a", now + PIECE_DELAY * step as u32, "❯ ", 0).unwrap(),
                expected.as_bytes()
            );
        }
    }

    #[test]
    fn terminal_chat_admission_rejects_each_unsafe_state() {
        let now = Instant::now();
        let mut chat = Chat::default();
        assert_eq!(
            start(&mut chat, "a", "hello", now),
            ChatResult::NotSent {
                reason: Block::Unsupported
            }
        );
        chat.supported = true;
        assert_eq!(
            start(&mut chat, "b", "hello", now),
            ChatResult::NotSent {
                reason: Block::Unknown
            }
        );
        chat.hook(&event(EventName::Stop, None), now);
        for (id, reason) in [
            ("occupant", Block::Occupied),
            ("alt", Block::Alternate),
            ("stopped", Block::Stopped),
        ] {
            assert_eq!(
                chat.start(id.into(), "page".into(), "hello", Some(reason), now)
                    .result,
                ChatResult::NotSent { reason }
            );
        }
        chat.terminal_keys(b"\x1b[A");
        chat.terminal_keys(b"\x03");
        assert_eq!(
            start(&mut chat, "c", "hello", now),
            ChatResult::NotSent {
                reason: Block::Draft
            }
        );
        chat.hook(
            &event(EventName::UserPromptSubmit, Some(digest("old input"))),
            now,
        );
        assert_eq!(
            start(&mut chat, "d", "hello", now),
            ChatResult::NotSent {
                reason: Block::Draft
            }
        );
        chat.terminal_keys(b"\r");
        chat.hook(&event(EventName::UserPromptSubmit, None), now);
        assert_eq!(
            start(&mut chat, "busy", "hello", now),
            ChatResult::NotSent {
                reason: Block::Busy
            }
        );
        chat.ready();
        assert_eq!(start(&mut chat, "idle", "hello", now), ChatResult::Sending);
        assert_eq!(
            start(&mut chat, "e", "hello", now),
            ChatResult::NotSent {
                reason: Block::Pending
            }
        );
        chat.lost_hooks();
        assert_eq!(chat.reason(), Some(Block::Unsupported));
    }

    #[test]
    fn terminal_chat_late_submit_does_not_clear_newer_terminal_keys() {
        let now = Instant::now();
        let mut chat = ready();
        chat.terminal_keys(b"first\rsecond");
        chat.hook(
            &event(EventName::UserPromptSubmit, Some(digest("first"))),
            now,
        );
        chat.hook(&event(EventName::Stop, None), now);
        assert_eq!(chat.reason(), Some(Block::Draft));
        chat.terminal_keys(b"\r");
        chat.hook(
            &event(EventName::UserPromptSubmit, Some(digest("second"))),
            now,
        );
        chat.hook(&event(EventName::Stop, None), now);
        assert_eq!(chat.reason(), None);
    }

    #[test]
    fn terminal_chat_first_piece_requires_empty_prompt() {
        let now = Instant::now();
        for pane in [
            "",
            "❯ existing draft",
            "❯ draft\x1b[3G",
            "❯ \x1b7\r\n\x1b[7mchoice\x1b8",
        ] {
            let mut chat = ready();
            assert_eq!(
                start(&mut chat, "a", "abcdefghijklmnopqrst", now),
                ChatResult::Sending
            );
            assert!(piece(&mut chat, "a", now, pane, 0).is_none());
            assert_eq!(
                chat.lookup("a"),
                ChatResult::NotSent {
                    reason: Block::Draft
                }
            );
        }
    }

    #[test]
    fn terminal_chat_receipt_recovery_never_reopens_admission() {
        let now = Instant::now();
        let mut chat = Chat::fresh();
        chat.supported = true;
        chat.ready();
        assert_eq!(chat.lookup("late"), ChatResult::NeverAdmitted);
        assert_eq!(
            start(&mut chat, "late", "hello", now),
            ChatResult::NeverAdmitted
        );
        assert!(chat.poll("late", "page", now).is_none());
        assert_eq!(Chat::default().lookup("late"), ChatResult::Unconfirmed);
    }

    #[test]
    fn terminal_chat_dismissal_fences_the_id_and_late_confirmation() {
        let now = Instant::now();
        let mut chat = ready();
        assert_eq!(start(&mut chat, "a", "hello", now), ChatResult::Sending);
        assert_eq!(chat.dismiss("a"), ChatResult::Sending);
        assert_eq!(piece(&mut chat, "a", now, "❯ ", 0), Some(b"hello".to_vec()));
        let now = now + Duration::from_millis(150);
        assert_eq!(piece(&mut chat, "a", now, "❯ hello", 1), Some(vec![b'\r']));
        chat.abort(Block::Unknown);
        chat.ready();
        assert_eq!(chat.reason(), Some(Block::Pending));
        assert_eq!(chat.dismiss("a"), ChatResult::Dismissed);
        assert_eq!(chat.dismiss("a"), ChatResult::Dismissed);
        assert_eq!(chat.reason(), None);
        assert_eq!(start(&mut chat, "a", "changed", now), ChatResult::Dismissed);

        assert_eq!(
            start(&mut chat, "same-text", "hello", now),
            ChatResult::NotSent {
                reason: Block::Pending
            }
        );
        assert_eq!(
            start(&mut chat, "different", "world", now),
            ChatResult::Sending
        );
        let hash = digest("hello");
        chat.hook(&event(EventName::UserPromptSubmit, Some(hash.clone())), now);
        chat.record(20, &PromptEvidence::User(hash));
        assert_eq!(chat.lookup("a"), ChatResult::Dismissed);
        assert_eq!(
            chat.lookup("different"),
            ChatResult::NotSent {
                reason: Block::Unknown
            }
        );
        chat.ready();
        assert_eq!(start(&mut chat, "new", "hello", now), ChatResult::Sending);
    }

    #[test]
    fn terminal_chat_dismissal_of_unavailable_id_fences_delayed_post() {
        let mut chat = Chat::default();
        let now = Instant::now();
        assert_eq!(chat.lookup("late"), ChatResult::Unconfirmed);
        assert_eq!(chat.dismiss("late"), ChatResult::Dismissed);
        assert_eq!(
            start(&mut chat, "late", "hello", now),
            ChatResult::Dismissed
        );
    }

    #[test]
    fn terminal_chat_permission_and_stop_never_submit_a_partial_prompt() {
        let now = Instant::now();
        let permission = event(EventName::PermissionRequest, None);
        let mut chat = ready();
        chat.hook(&permission, now);
        assert_eq!(
            start(&mut chat, "a", "hello", now),
            ChatResult::NotSent {
                reason: Block::Waiting
            }
        );
        for (signal, reason) in [
            (EventName::PermissionRequest, Block::Waiting),
            (EventName::Stop, Block::Stopped),
        ] {
            for text in ["hello", &"x".repeat(60)] {
                let mut chat = ready();
                start(&mut chat, "b", text, now);
                assert!(piece(&mut chat, "b", now, "❯ ", 0).is_some());
                let next = now + Duration::from_millis(150);
                let challenge = chat.poll("b", "page", next).unwrap();
                chat.hook(&event(signal, None), next);
                assert!(
                    chat.piece(
                        "b",
                        "page",
                        &challenge,
                        next,
                        screen("❯ hello").screen(),
                        1,
                        Some(10)
                    )
                    .is_none()
                );
                assert_eq!(
                    chat.receipt("b").unwrap().result,
                    ChatResult::NotSent { reason }
                );
                assert!(chat.draft);
            }
        }
    }

    #[test]
    fn terminal_chat_no_return_on_old_echo_and_no_repeat_after_lost_confirmation() {
        let now = Instant::now();
        let next = now + Duration::from_millis(150);
        let mut chat = ready();
        start(&mut chat, "a", "hello", now);
        assert_eq!(piece(&mut chat, "a", now, "❯ ", 7), Some(b"hello".to_vec()));
        assert!(piece(&mut chat, "a", next, "❯ hello", 7).is_none());
        let next = next + Duration::from_millis(50);
        assert_eq!(piece(&mut chat, "a", next, "❯ hello", 8), Some(vec![b'\r']));
        assert!(piece(&mut chat, "a", next, "❯ hello", 8).is_none());
        chat.hook(&event(EventName::PermissionRequest, None), next);
        assert_eq!(
            start(&mut chat, "a", "different", next),
            ChatResult::Unconfirmed
        );
        let user = PromptEvidence::User(digest("hello"));
        chat.record(9, &user);
        assert_eq!(chat.receipt("a").unwrap().result, ChatResult::Unconfirmed);
        chat.record(20, &user);
        assert_eq!(
            start(&mut chat, "a", "hello", next),
            ChatResult::Sent {
                line_offset: Some(20)
            }
        );
        assert!(chat.poll("a", "page", next).is_none());
    }

    #[test]
    fn terminal_chat_bad_echo_leaves_a_draft_and_the_receipt_ledger_is_bounded() {
        let now = Instant::now();
        let mut chat = ready();
        start(&mut chat, "a", "hello", now);
        assert_eq!(piece(&mut chat, "a", now, "❯ ", 0), Some(b"hello".to_vec()));
        let later = now + Duration::from_millis(650);
        assert!(piece(&mut chat, "a", later, "❯ different", 1).is_none());
        assert_eq!(
            chat.receipt("a").unwrap().result,
            ChatResult::NotSent {
                reason: Block::Echo
            }
        );
        assert_eq!(chat.reason(), Some(Block::Draft));
        for n in 1..REQUESTS {
            assert_eq!(
                start(&mut chat, &n.to_string(), "hello", later),
                ChatResult::NotSent {
                    reason: Block::Draft
                }
            );
        }
        assert_eq!(
            start(&mut chat, "overflow", "hello", later),
            ChatResult::NotSent {
                reason: Block::Limit
            }
        );
        assert_eq!(
            start(&mut chat, "a", "hello", later),
            ChatResult::NotSent {
                reason: Block::Echo
            }
        );
    }
}
