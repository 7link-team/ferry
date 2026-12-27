//! Shared sequence and replay buffer. Each subscriber manages its own cursor.
#![allow(dead_code)]

use anyhow::{Result, ensure};
use ferry_protocol::terminal_conversation::{MAX_CHUNK_BYTES, MAX_SNAPSHOT_BYTES};
use std::{
    collections::VecDeque,
    num::NonZeroU16,
    sync::Arc,
    time::{Duration, Instant},
};

const RING_FRAMES: usize = 4096;
const RING_BYTES: usize = 2 * 1024 * 1024;
const SUBSCRIBER_BYTES: usize = 256 * 1024;
const FRAME_OVERHEAD: usize = 1024;
const STALLED: Duration = Duration::from_secs(5);
// JSON byte arrays can take four wire bytes per data byte.
const WIRE_CHUNK: usize = (SUBSCRIBER_BYTES - FRAME_OVERHEAD) / 4;

pub(crate) trait TerminalState {
    /// Only the live ingestion path calls this method. Its replies go to the PTY.
    fn advance(&mut self, bytes: &[u8], visible: &mut Vec<u8>) -> Vec<Vec<u8>>;
    fn resize(&mut self, cols: u16, rows: u16);
    /// The same parser supplies both screens, cursor and mode state.
    fn snapshot(&self) -> Vec<u8>;
}

pub(crate) struct Vt {
    parser: vt100::Parser<Queries>,
    pending: Vec<u8>,
}

#[derive(Default)]
struct Queries {
    exact: Option<char>,
    replies: Vec<Vec<u8>>,
}

impl vt100::Callbacks for Queries {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        first: Option<u8>,
        second: Option<u8>,
        params: &[&[u16]],
        final_byte: char,
    ) {
        if self.exact != Some(final_byte) || first.is_some() || second.is_some() {
            return;
        }
        match (final_byte, params) {
            ('n', [param]) if *param == [6] => {
                let (row, col) = screen.cursor_position();
                let (_, cols) = screen.size();
                self.replies.push(
                    format!("\x1b[{};{}R", row + 1, col.min(cols.get() - 1) + 1).into_bytes(),
                );
            }
            ('c', _) => self.replies.push(b"\x1b[?1;2c".to_vec()),
            _ => {}
        }
    }
}

impl Vt {
    pub(crate) fn new() -> Self {
        Self {
            parser: vt100::Parser::new_with_callbacks(
                NonZeroU16::new(30).unwrap(),
                NonZeroU16::new(120).unwrap(),
                0,
                Queries::default(),
            ),
            pending: Vec::with_capacity(3),
        }
    }
}

impl TerminalState for Vt {
    fn advance(&mut self, bytes: &[u8], visible: &mut Vec<u8>) -> Vec<Vec<u8>> {
        let mut start = 0;
        for (index, byte) in bytes.iter().copied().enumerate() {
            let exact = match (self.pending.as_slice(), byte) {
                (b"\x1b[6", b'n') => Some('n'),
                (b"\x1b[" | b"\x1b[0", b'c') => Some('c'),
                _ => None,
            };
            if let Some(exact) = exact {
                self.parser.process(&bytes[start..index]);
                let replies_before = self.parser.callbacks_mut().replies.len();
                self.parser.callbacks_mut().exact = Some(exact);
                self.parser.process(&bytes[index..=index]);
                self.parser.callbacks_mut().exact = None;
                start = index + 1;
                if self.parser.callbacks_mut().replies.len() != replies_before {
                    self.pending.clear();
                    continue;
                }
            }
            match (self.pending.as_slice(), byte) {
                (b"\x1b", b'[') | (b"\x1b[", b'0' | b'6') => self.pending.push(byte),
                _ => {
                    visible.extend_from_slice(&self.pending);
                    self.pending.clear();
                    if byte == 0x1b {
                        self.pending.push(byte);
                    } else {
                        visible.push(byte);
                    }
                }
            }
        }
        self.parser.process(&bytes[start..]);
        std::mem::take(&mut self.parser.callbacks_mut().replies)
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        self.parser.set_size(
            NonZeroU16::new(rows).unwrap(),
            NonZeroU16::new(cols).unwrap(),
        );
    }

    fn snapshot(&self) -> Vec<u8> {
        let screen = self.parser.screen();
        let (rows, cols) = screen.size();
        let mut other = vt100::Parser::new(rows, cols, 0);
        *other.screen_mut() = screen.clone();
        // Switch the clone so each buffer is rendered by the same screen model.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&cols.get().to_le_bytes());
        bytes.extend_from_slice(&rows.get().to_le_bytes());
        bytes.extend_from_slice(b"\x1bc");
        if screen.alternate_screen() {
            other.process(b"\x1b[?47l");
            bytes.extend_from_slice(other.screen().state_formatted().as_bytes());
            bytes.extend_from_slice(b"\x1b[?1049h");
        } else {
            other.process(b"\x1b[?47h");
            bytes.extend_from_slice(b"\x1b[?47h");
            bytes.extend_from_slice(other.screen().state_formatted().as_bytes());
            bytes.extend_from_slice(b"\x1b[?47l");
        }
        bytes.extend_from_slice(screen.state_formatted().as_bytes());
        bytes
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Data {
    Bytes(Arc<[u8]>),
    Resize { cols: u16, rows: u16 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    Gap {
        seq: u64,
    },
    Snapshot {
        seq: u64,
        part: u16,
        parts: u16,
        bytes: Vec<u8>,
    },
    Frame {
        seq: u64,
        data: Data,
    },
}

struct Snapshot {
    seq: u64,
    next: usize,
    bytes: Arc<[u8]>,
}

pub(crate) struct Subscriber {
    applied: Option<u64>,
    awaiting: Option<(u64, Instant)>,
    snapshot: Option<Snapshot>,
    initial: Instant,
}

impl Subscriber {
    pub(crate) fn new(after: Option<u64>, now: Instant) -> Self {
        Self {
            applied: after,
            awaiting: None,
            snapshot: None,
            initial: now,
        }
    }

    pub(crate) fn ack(&mut self, seq: u64, now: Instant) -> bool {
        let Some((expected, sent)) = self.awaiting else {
            return false;
        };
        if expected != seq || now.saturating_duration_since(sent) >= STALLED {
            return false;
        }
        self.applied = Some(seq);
        self.awaiting = None;
        self.initial = now;
        true
    }

    pub(crate) fn caught_up(&self, seq: u64) -> bool {
        self.applied == Some(seq) && self.awaiting.is_none() && self.snapshot.is_none()
    }
}

pub(crate) struct Output<V> {
    screen: V,
    seq: u64,
    ring: VecDeque<(u64, Data)>,
    bytes: usize,
    snapshot_cache: Option<(u64, Arc<[u8]>)>,
}

impl Output<Vt> {
    pub(super) fn screen(&self) -> &vt100::Screen {
        self.screen.parser.screen()
    }
}

impl<V: TerminalState> Output<V> {
    pub(crate) fn new(screen: V) -> Self {
        Self {
            screen,
            seq: 0,
            ring: VecDeque::new(),
            bytes: 0,
            snapshot_cache: None,
        }
    }

    pub(crate) fn sequence(&self) -> u64 {
        self.seq
    }

    pub(crate) fn advance(&mut self, bytes: &[u8]) -> Result<Vec<Vec<u8>>> {
        let mut visible = Vec::with_capacity(bytes.len());
        let replies = self.screen.advance(bytes, &mut visible);
        for chunk in visible.chunks(WIRE_CHUNK.min(MAX_CHUNK_BYTES)) {
            self.publish(Data::Bytes(Arc::from(chunk)))?;
        }
        Ok(replies)
    }

    /// Call only after the OS confirms resize. The resulting event shares the output sequence.
    pub(crate) fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
        ensure!(
            (20..=300).contains(&cols) && (5..=120).contains(&rows),
            "terminal resize out of bounds"
        );
        self.screen.resize(cols, rows);
        self.publish(Data::Resize { cols, rows })
    }

    fn publish(&mut self, data: Data) -> Result<()> {
        self.seq = self
            .seq
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("terminal output sequence exhausted"))?;
        self.snapshot_cache = None;
        self.bytes += size(&data);
        self.ring.push_back((self.seq, data));
        while self.ring.len() > RING_FRAMES || self.bytes > RING_BYTES {
            let (_, data) = self.ring.pop_front().expect("nonempty terminal ring");
            self.bytes -= size(&data);
        }
        Ok(())
    }

    /// The subscriber's transport calls again only when its previous send has
    /// drained. Snapshot parts share one application ACK, after assembly.
    pub(crate) fn next(
        &mut self,
        viewer: &mut Subscriber,
        now: Instant,
    ) -> Result<Option<Delivery>> {
        if let Some((_, sent)) = viewer.awaiting {
            ensure!(
                now.saturating_duration_since(sent) < STALLED,
                "terminal subscriber stalled"
            );
            return Ok(None);
        }
        if let Some(snapshot) = viewer.snapshot.as_mut() {
            ensure!(
                now.saturating_duration_since(viewer.initial) < STALLED,
                "terminal snapshot stalled"
            );
            let part = snapshot.next;
            let parts = snapshot.bytes.len().div_ceil(WIRE_CHUNK);
            let at = part * WIRE_CHUNK;
            let bytes = snapshot.bytes[at..(at + WIRE_CHUNK).min(snapshot.bytes.len())].to_vec();
            let seq = snapshot.seq;
            snapshot.next += 1;
            if snapshot.next == parts {
                viewer.snapshot = None;
                viewer.awaiting = Some((seq, now));
            }
            return Ok(Some(Delivery::Snapshot {
                seq,
                part: part as u16,
                parts: parts as u16,
                bytes,
            }));
        }
        let gap = if let Some(after) = viewer.applied {
            ensure!(after <= self.seq, "terminal subscriber watermark is ahead");
            if after == self.seq {
                return Ok(None);
            }
            if let Some((first, _)) = self.ring.front() {
                if let Some((seq, data)) = (after + 1)
                    .checked_sub(*first)
                    .and_then(|index| usize::try_from(index).ok())
                    .and_then(|index| self.ring.get(index))
                {
                    viewer.awaiting = Some((*seq, now));
                    return Ok(Some(Delivery::Frame {
                        seq: *seq,
                        data: data.clone(),
                    }));
                }
            }
            true
        } else {
            false
        };
        let bytes = match &self.snapshot_cache {
            Some((_, bytes)) => Arc::clone(bytes),
            None => {
                let raw = self.screen.snapshot();
                ensure!(
                    (1..=MAX_SNAPSHOT_BYTES).contains(&raw.len()),
                    "terminal snapshot exceeds budget"
                );
                let bytes: Arc<[u8]> = raw.into();
                self.snapshot_cache = Some((self.seq, Arc::clone(&bytes)));
                bytes
            }
        };
        viewer.snapshot = Some(Snapshot {
            seq: self.seq,
            next: 0,
            bytes,
        });
        viewer.initial = now;
        if gap {
            Ok(Some(Delivery::Gap { seq: self.seq }))
        } else {
            self.next(viewer, now)
        }
    }
}

fn size(data: &Data) -> usize {
    match data {
        Data::Bytes(bytes) => bytes.len(),
        Data::Resize { .. } => std::mem::size_of::<(u16, u16)>(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_vt_exact_queries_and_alternate_snapshot() {
        let mut vt = Vt::new();
        vt.resize(100, 25);
        let mut visible = Vec::new();
        assert!(vt.advance(b"main\x1b[3;4H\x1b[", &mut visible).is_empty());
        assert_eq!(
            vt.advance(b"6n\x1b[0", &mut visible),
            [b"\x1b[3;4R".to_vec()]
        );
        assert_eq!(
            vt.advance(b"c\x1b[c", &mut visible),
            [b"\x1b[?1;2c".to_vec(), b"\x1b[?1;2c".to_vec()]
        );
        assert_eq!(visible, b"main\x1b[3;4H");
        assert!(
            vt.advance(b"\x1b[?1049h\x1b[1;1Halternate", &mut visible)
                .is_empty()
        );
        let snapshot = vt.snapshot();
        assert_eq!(snapshot[..4], [100, 0, 25, 0]);
        let mut replay = Vt::new();
        replay.resize(100, 25);
        assert!(replay.advance(&snapshot[4..], &mut visible).is_empty());
        assert!(replay.parser.screen().alternate_screen());
        assert!(replay.parser.screen().contents().contains("alternate"));
        assert!(replay.advance(b"\x1b[?1049l", &mut visible).is_empty());
        assert!(replay.parser.screen().contents().contains("main"));
    }

    struct TestScreen {
        snapshot_size: usize,
        carry: Vec<u8>,
    }

    impl TerminalState for TestScreen {
        fn advance(&mut self, bytes: &[u8], visible: &mut Vec<u8>) -> Vec<Vec<u8>> {
            visible.extend_from_slice(bytes);
            self.carry.extend_from_slice(bytes);
            if self.carry.ends_with(b"\x1b[6n") {
                self.carry.clear();
                vec![b"\x1b[1;1R".to_vec()]
            } else {
                Vec::new()
            }
        }

        fn resize(&mut self, _: u16, _: u16) {}

        fn snapshot(&self) -> Vec<u8> {
            vec![0; self.snapshot_size]
        }
    }

    #[test]
    fn terminal_output_slow_subscriber_snapshot_and_fast_replay() {
        let mut output = Output::new(TestScreen {
            snapshot_size: SUBSCRIBER_BYTES + 1,
            carry: Vec::new(),
        });
        let now = Instant::now();
        let mut slow = Subscriber::new(Some(0), now);
        let mut fast = Subscriber::new(Some(0), now);
        for number in 1..=RING_FRAMES as u64 + 1 {
            output.advance(&[b'a']).unwrap();
            let Some(Delivery::Frame { seq, .. }) = output.next(&mut fast, now).unwrap() else {
                panic!("fast subscriber lost a frame")
            };
            assert_eq!(seq, number);
            assert!(fast.ack(seq, now));
        }
        assert!(matches!(
            output.next(&mut slow, now).unwrap(),
            Some(Delivery::Gap { .. })
        ));
        let mut reconstructed = Vec::new();
        let fixed = output.sequence();
        loop {
            let Some(Delivery::Snapshot {
                seq,
                part,
                parts,
                bytes,
            }) = output.next(&mut slow, now).unwrap()
            else {
                panic!("missing snapshot part")
            };
            assert_eq!(seq, fixed);
            assert!(bytes.len() * 4 + FRAME_OVERHEAD <= SUBSCRIBER_BYTES);
            reconstructed.extend_from_slice(&bytes);
            if part + 1 == parts {
                break;
            }
            assert!(!slow.ack(seq, now));
            output.advance(b"x").unwrap();
        }
        assert_eq!(reconstructed.len(), SUBSCRIBER_BYTES + 1);
        assert!(slow.ack(fixed, now));
        assert!(
            matches!(output.next(&mut slow, now).unwrap(), Some(Delivery::Frame { seq, .. }) if seq == fixed + 1)
        );
        assert!(output.next(&mut slow, now + STALLED).is_err());
        assert!(output.next(&mut fast, now).unwrap().is_some());
    }

    #[test]
    fn terminal_output_split_query_and_resize_use_one_sequence() {
        let mut output = Output::new(Vt::new());
        assert!(output.advance(b"a\x1b[").unwrap().is_empty());
        assert_eq!(output.advance(b"6nb").unwrap(), [b"\x1b[1;2R".to_vec()]);
        let now = Instant::now();
        output.resize(100, 25).unwrap();
        for _ in 0..2 {
            let mut view = Subscriber::new(Some(0), now);
            for (seq, expected) in [(1, b'a'), (2, b'b')] {
                assert!(matches!(output.next(&mut view, now).unwrap(),
                        Some(Delivery::Frame { seq: seen, data: Data::Bytes(bytes) })
                        if seen == seq && bytes.as_ref() == [expected]));
                assert!(view.ack(seq, now));
            }
            assert!(matches!(
                output.next(&mut view, now).unwrap(),
                Some(Delivery::Frame {
                    seq: 3,
                    data: Data::Resize {
                        cols: 100,
                        rows: 25
                    }
                })
            ));
            assert!(view.ack(3, now));
            assert!(view.caught_up(output.sequence()));
        }
    }
}
