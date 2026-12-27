//! One writer lease per terminal generation. Calls are serialized by its owner.
#![allow(dead_code)]

use ferry_protocol::terminal_conversation::{InputStatus, MAX_INPUT_BYTES};
use std::{
    collections::VecDeque,
    io,
    time::{Duration, Instant},
};

const LEASE: Duration = Duration::from_secs(3);
const AUTH_WINDOW: Duration = Duration::from_millis(900);
const MAX_QUEUE_BYTES: usize = 16 * 1024;
const MAX_QUEUE_ITEMS: usize = 32;
const MAX_WRITE_BYTES: usize = 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WriterIdentity {
    pub(crate) connection: String,
    pub(crate) fence: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Check {
    pub(crate) identity: WriterIdentity,
    pub(crate) epoch: u64,
    pub(crate) seq: u64,
    pub(crate) challenge: String,
    sent: Instant,
}

impl Check {
    pub(crate) fn deadline(&self) -> Instant {
        self.sent + AUTH_WINDOW
    }

    pub(crate) fn current(&self, now: Instant) -> bool {
        now < self.deadline()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Submit {
    Queued,
    Result(InputStatus),
}

struct Item {
    seq: u64,
    action: Action,
    written: usize,
}

enum Action {
    Text(String),
    Resize { cols: u16, rows: u16 },
}

impl Action {
    fn len(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::Resize { .. } => 0,
        }
    }

    fn valid(&self) -> bool {
        match self {
            Self::Text(text) => valid_input(text),
            Self::Resize { cols, rows } => (20..=300).contains(cols) && (5..=120).contains(rows),
        }
    }
}

pub(crate) enum Operation {
    Write(Vec<u8>),
    Resize { cols: u16, rows: u16 },
}

pub(crate) enum Authorization {
    Apply(Operation),
    Result(InputStatus),
}

struct Flight {
    check: Check,
    item: Item,
    expected: Option<usize>,
}

struct Lease {
    identity: WriterIdentity,
    until: Instant,
    next: u64,
}

struct ResultEntry {
    identity: WriterIdentity,
    epoch: u64,
    seq: u64,
    status: InputStatus,
}

#[derive(Default)]
pub(crate) struct Writer {
    epoch: u64,
    lease: Option<Lease>,
    pending: VecDeque<Item>,
    bytes: usize,
    check: Option<Check>,
    in_flight: Option<Flight>,
    history: VecDeque<ResultEntry>,
}

impl Writer {
    pub(crate) fn chat_available(&mut self, identity: &WriterIdentity, now: Instant) -> bool {
        !self.occupied(identity, now) && self.pending.is_empty() && self.in_flight.is_none()
    }

    pub(crate) fn epoch(&mut self, identity: &WriterIdentity, now: Instant) -> Option<u64> {
        self.expire(now);
        self.lease
            .as_ref()
            .filter(|lease| &lease.identity == identity)
            .map(|_| self.epoch)
    }

    pub(crate) fn disconnect(&mut self, identity: &WriterIdentity) {
        self.release(identity, self.epoch);
    }

    pub(crate) fn prepare_for(&mut self, identity: &WriterIdentity, now: Instant) -> Option<Check> {
        self.epoch(identity, now)?;
        self.prepare(now)
    }

    pub(crate) fn matching_check(
        &self,
        identity: &WriterIdentity,
        epoch: u64,
        seq: u64,
        challenge: &str,
    ) -> Option<Check> {
        self.check
            .as_ref()
            .filter(|check| {
                &check.identity == identity
                    && check.epoch == epoch
                    && check.seq == seq
                    && check.challenge == challenge
            })
            .cloned()
    }

    pub(crate) fn acquire(
        &mut self,
        identity: WriterIdentity,
        caught_up: bool,
        now: Instant,
    ) -> Option<u64> {
        self.expire(now);
        if let Some(lease) = &self.lease {
            return (lease.identity == identity).then_some(self.epoch);
        }
        if !caught_up || identity.fence == 0 || self.in_flight.is_some() {
            return None;
        }
        self.epoch = self.epoch.checked_add(1)?;
        self.lease = Some(Lease {
            identity,
            until: now + LEASE,
            next: 1,
        });
        Some(self.epoch)
    }

    pub(crate) fn renew(&mut self, identity: &WriterIdentity, epoch: u64, now: Instant) -> bool {
        self.expire(now);
        let Some(lease) = self
            .lease
            .as_mut()
            .filter(|lease| lease.identity == *identity && epoch == self.epoch)
        else {
            return false;
        };
        lease.until = now + LEASE;
        true
    }

    pub(crate) fn release(&mut self, identity: &WriterIdentity, epoch: u64) {
        if self
            .lease
            .as_ref()
            .is_some_and(|lease| lease.identity == *identity && epoch == self.epoch)
        {
            self.revoke();
        }
    }

    pub(crate) fn revoke(&mut self) {
        self.check = None;
        self.pending.clear();
        self.bytes = self
            .in_flight
            .as_ref()
            .map_or(0, |flight| flight.item.action.len());
        self.lease = None;
    }

    fn expire(&mut self, now: Instant) {
        if self.lease.as_ref().is_some_and(|lease| now >= lease.until) {
            self.revoke();
        }
    }

    pub(crate) fn occupied(&mut self, identity: &WriterIdentity, now: Instant) -> bool {
        self.expire(now);
        self.lease
            .as_ref()
            .is_some_and(|lease| lease.identity != *identity)
    }

    pub(crate) fn defer_resize(&mut self, check: &Check) {
        if self.check.as_ref() == Some(check) {
            self.check = None;
        }
    }

    pub(crate) fn is_resize(&self, check: &Check) -> bool {
        self.check.as_ref() == Some(check)
            && self
                .pending
                .front()
                .is_some_and(|item| matches!(item.action, Action::Resize { .. }))
    }

    pub(crate) fn enqueue(
        &mut self,
        identity: &WriterIdentity,
        epoch: u64,
        seq: u64,
        text: &str,
        now: Instant,
    ) -> Submit {
        self.queue(identity, epoch, seq, Action::Text(text.into()), now)
    }

    pub(crate) fn enqueue_resize(
        &mut self,
        identity: &WriterIdentity,
        epoch: u64,
        seq: u64,
        cols: u16,
        rows: u16,
        now: Instant,
    ) -> Submit {
        self.queue(identity, epoch, seq, Action::Resize { cols, rows }, now)
    }

    pub(crate) fn reject(
        &mut self,
        identity: &WriterIdentity,
        epoch: u64,
        seq: u64,
        now: Instant,
    ) -> InputStatus {
        // Empty input follows the existing ordered rejection path.
        match self.enqueue(identity, epoch, seq, "", now) {
            Submit::Result(status) => status,
            Submit::Queued => unreachable!("empty terminal input"),
        }
    }

    fn queue(
        &mut self,
        identity: &WriterIdentity,
        epoch: u64,
        seq: u64,
        action: Action,
        now: Instant,
    ) -> Submit {
        self.expire(now);
        if let Some(existing) = self
            .history
            .iter()
            .find(|entry| entry.identity == *identity && entry.epoch == epoch && entry.seq == seq)
        {
            return Submit::Result(existing.status);
        }
        let Some(lease) = self
            .lease
            .as_mut()
            .filter(|lease| lease.identity == *identity && self.epoch == epoch)
        else {
            return Submit::Result(InputStatus::Unknown);
        };
        if seq < lease.next {
            return Submit::Result(InputStatus::Unknown);
        }
        if seq > lease.next {
            self.revoke();
            return Submit::Result(InputStatus::Unknown);
        }
        let Some(next) = lease.next.checked_add(1) else {
            self.revoke();
            return Submit::Result(InputStatus::Unknown);
        };
        lease.next = next;
        if !action.valid()
            || self.pending.len() + usize::from(self.in_flight.is_some()) >= MAX_QUEUE_ITEMS
            || self.bytes + action.len() > MAX_QUEUE_BYTES
        {
            self.remember(identity.clone(), epoch, seq, InputStatus::Rejected);
            return Submit::Result(InputStatus::Rejected);
        }
        self.bytes += action.len();
        self.pending.push_back(Item {
            seq,
            action,
            written: 0,
        });
        Submit::Queued
    }

    pub(crate) fn prepare(&mut self, now: Instant) -> Option<Check> {
        self.expire(now);
        if self
            .check
            .as_ref()
            .is_some_and(|check| now.saturating_duration_since(check.sent) >= AUTH_WINDOW)
        {
            self.revoke();
        }
        if self.check.is_some() || self.in_flight.is_some() {
            return None;
        }
        let lease = self.lease.as_ref()?;
        let item = self.pending.front()?;
        let check = Check {
            identity: lease.identity.clone(),
            epoch: self.epoch,
            seq: item.seq,
            challenge: uuid::Uuid::new_v4().to_string(),
            sent: now,
        };
        self.check = Some(check.clone());
        Some(check)
    }

    /// Commit one authorized block. The owner serializes its I/O and settlement
    /// with epoch revocation.
    pub(crate) fn authorize(
        &mut self,
        check: &Check,
        allowed: bool,
        now: Instant,
    ) -> Option<Authorization> {
        if self.check.as_ref() != Some(check) {
            return None;
        }
        self.check = None;
        let item = self.pending.pop_front()?;
        if !allowed || !self.valid_lease(check, now) || !check.current(now) {
            let status = if item.written == 0 {
                InputStatus::Rejected
            } else {
                InputStatus::Unknown
            };
            self.settle(check, item, status);
            return Some(Authorization::Result(status));
        }
        let (operation, expected) = match &item.action {
            Action::Text(text) => {
                let rest = &text[item.written..];
                let mut end = rest.len().min(MAX_WRITE_BYTES);
                while !rest.is_char_boundary(end) {
                    end -= 1;
                }
                (Operation::Write(rest.as_bytes()[..end].to_vec()), Some(end))
            }
            Action::Resize { cols, rows } => (
                Operation::Resize {
                    cols: *cols,
                    rows: *rows,
                },
                None,
            ),
        };
        self.in_flight = Some(Flight {
            check: check.clone(),
            item,
            expected,
        });
        Some(Authorization::Apply(operation))
    }

    pub(crate) fn complete(
        &mut self,
        check: &Check,
        result: io::Result<usize>,
        now: Instant,
    ) -> Option<InputStatus> {
        if self
            .in_flight
            .as_ref()
            .is_none_or(|flight| flight.check != *check)
        {
            return None;
        }
        let mut flight = self.in_flight.take().expect("matching input flight");
        let status = match (flight.expected, result) {
            (Some(expected), Ok(count)) if count == expected => {
                flight.item.written += count;
                if flight.item.written == flight.item.action.len() {
                    InputStatus::Applied
                } else if self.valid_lease(check, now) {
                    self.pending.push_front(flight.item);
                    return None;
                } else {
                    InputStatus::Unknown
                }
            }
            (None, Ok(_)) => InputStatus::Applied,
            _ => InputStatus::Unknown,
        };
        self.settle(check, flight.item, status);
        Some(status)
    }

    fn valid_lease(&self, check: &Check, now: Instant) -> bool {
        self.lease.as_ref().is_some_and(|lease| {
            lease.identity == check.identity && self.epoch == check.epoch && now < lease.until
        })
    }

    fn settle(&mut self, check: &Check, item: Item, status: InputStatus) {
        self.bytes -= item.action.len();
        self.remember(check.identity.clone(), check.epoch, check.seq, status);
        if status != InputStatus::Applied {
            self.revoke();
        }
    }

    fn remember(&mut self, identity: WriterIdentity, epoch: u64, seq: u64, status: InputStatus) {
        if self.history.len() >= MAX_QUEUE_ITEMS {
            self.history.pop_front();
        }
        self.history.push_back(ResultEntry {
            identity,
            epoch,
            seq,
            status,
        });
    }
}

fn valid_input(text: &str) -> bool {
    if text.is_empty() || text.len() > MAX_INPUT_BYTES {
        return false;
    }
    // A control/key sequence is a single item. Text chunks cannot contain a
    // hidden Enter or be joined with a later key.
    text.chars().all(|ch| !ch.is_control())
        || (text.len() == 1 && text.as_bytes()[0].is_ascii_control())
        || (text.len() <= MAX_WRITE_BYTES
            && text.starts_with('\x1b')
            && text[1..].bytes().all(|b| b.is_ascii_graphic()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_input_gap_and_partial_write_revoke_epoch() {
        let now = Instant::now();
        let source = WriterIdentity {
            connection: "view".into(),
            fence: 1,
        };
        let mut writer = Writer::default();
        let epoch = writer.acquire(source.clone(), true, now).unwrap();
        assert_eq!(
            writer.enqueue(&source, epoch, 2, "missed", now),
            Submit::Result(InputStatus::Unknown)
        );
        assert!(writer.prepare(now).is_none());
        let replacement = writer.acquire(source.clone(), true, now).unwrap();
        assert_ne!(replacement, epoch);
        let epoch = replacement;
        assert_eq!(
            writer.enqueue(&source, epoch, 1, "hello", now),
            Submit::Queued
        );
        let check = writer.prepare(now).unwrap();
        assert!(matches!(
            writer.authorize(&check, true, now),
            Some(Authorization::Apply(Operation::Write(_)))
        ));
        writer.revoke();
        assert!(writer.acquire(source.clone(), true, now).is_none());
        assert_eq!(
            writer.complete(&check, Ok(2), now),
            Some(InputStatus::Unknown)
        );
        assert_eq!(
            writer.enqueue(&source, epoch, 1, "hello", now),
            Submit::Result(InputStatus::Unknown)
        );
        assert!(writer.prepare(now).is_none());
        assert!(writer.acquire(source, true, now).is_some());
    }

    #[test]
    fn terminal_input_is_split_and_duplicates_never_write_again() {
        let now = Instant::now();
        let source = WriterIdentity {
            connection: "view".into(),
            fence: 1,
        };
        let mut writer = Writer::default();
        assert!(writer.acquire(source.clone(), false, now).is_none());
        let epoch = writer.acquire(source.clone(), true, now).unwrap();
        assert_eq!(
            writer.enqueue(&source, epoch, 1, &"字".repeat(26), now),
            Submit::Queued
        );
        let mut writes = Vec::new();
        while let Some(check) = writer.prepare(now) {
            let Some(Authorization::Apply(Operation::Write(bytes))) =
                writer.authorize(&check, true, now)
            else {
                panic!("expected text")
            };
            assert!(std::str::from_utf8(&bytes).is_ok());
            writes.push(bytes.len());
            writer.complete(&check, Ok(bytes.len()), now);
        }
        assert_eq!(writes, [60, 18]);
        assert_eq!(
            writer.enqueue(&source, epoch, 1, "changed", now),
            Submit::Result(InputStatus::Applied)
        );
        assert!(writer.prepare(now).is_none());
    }
}
