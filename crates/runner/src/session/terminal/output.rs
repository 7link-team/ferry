//! Shared sequence and replay buffer. Each subscriber manages its own cursor.
#![allow(dead_code)]

use anyhow::{Result, ensure};
use ferry_protocol::terminal_conversation::{MAX_CHUNK_BYTES, MAX_SNAPSHOT_BYTES};
use std::{
    collections::VecDeque,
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
    fn advance(&mut self, bytes: &[u8]) -> Vec<Vec<u8>>;
    fn resize(&mut self, cols: u16, rows: u16);
    /// The same parser supplies both screens, cursor and mode state.
    fn snapshot(&self) -> Vec<u8>;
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
        let replies = self.screen.advance(bytes);
        for chunk in bytes.chunks(WIRE_CHUNK.min(MAX_CHUNK_BYTES)) {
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

    struct TestScreen {
        snapshot_size: usize,
        carry: Vec<u8>,
    }

    impl TerminalState for TestScreen {
        fn advance(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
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
        let mut output = Output::new(TestScreen {
            snapshot_size: 1,
            carry: Vec::new(),
        });
        assert!(output.advance(b"\x1b[").unwrap().is_empty());
        assert_eq!(output.advance(b"6n").unwrap(), [b"\x1b[1;1R".to_vec()]);
        let now = Instant::now();
        let mut view = Subscriber::new(Some(0), now);
        output.resize(100, 25).unwrap();
        for sequence in 1..=3 {
            assert!(
                matches!(output.next(&mut view, now).unwrap(), Some(Delivery::Frame { seq, .. }) if seq == sequence)
            );
            assert!(view.ack(sequence, now));
        }
        assert!(view.caught_up(output.sequence()));
    }
}
