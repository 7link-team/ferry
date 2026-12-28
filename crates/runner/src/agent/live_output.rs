//! Per-turn live command output. Only redacted, complete lines leave this buffer.
use ferry_protocol::agent::{Event, ToolOutputTail, output_filter::filter_output};
use std::{collections::VecDeque, time::Duration};
use tokio::time::Instant;

// The server coalesces these snapshots into at most one write per turn per second.
// A faster transport cadence keeps the pending snapshot fresh at that write boundary.
const INTERVAL: Duration = Duration::from_millis(125);
/// The first lines after a pause wait only for what arrives with them.
const FIRST: Duration = Duration::from_millis(100);
/// Commands running at the same time; one that ends makes room for the next.
const MAX_COMMANDS: usize = 8;
const MAX_BYTES: usize = 8 * 1024;
const MAX_LINES: usize = 200;
const MAX_LINE: usize = 4 * 1024;
const MAX_PENDING: usize = 64 * 1024;

#[derive(Default)]
pub(super) struct LiveOutput {
    items: Vec<Command>,
    deadline: Option<Instant>,
    last: Option<Instant>,
}

struct Command {
    id: String,
    active: bool,
    ansi: Ansi,
    pending: String,
    line: String,
    long_line: bool,
    after_cr: bool,
    lost_line: bool,
    redaction_blocked: bool,
    lines: VecDeque<String>,
    bytes: usize,
    truncated: bool,
    dirty: bool,
}

#[derive(Default)]
enum Ansi {
    #[default]
    Text,
    Escape,
    Intermediate,
    Csi,
    ControlString,
    ControlEscape,
}

impl Ansi {
    // CLI JSON supplies valid UTF-8 strings. Escape state survives notifications.
    fn append(&mut self, text: &str, plain: &mut String) {
        use Ansi::*;
        for ch in text.chars() {
            *self = match (&self, ch) {
                (Text, '\x1b') => Escape,
                (Text, '\u{9b}') | (Escape, '[') => Csi,
                (Text, '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}')
                | (Escape, ']' | 'P' | 'X' | '^' | '_') => ControlString,
                (Text, c) if c.is_control() && !matches!(c, '\r' | '\n' | '\t') => Text,
                (Text, _) => {
                    plain.push(ch);
                    Text
                }
                (Escape | Intermediate, ' '..='/') => Intermediate,
                (Escape | Intermediate, _) => Text,
                (Csi, '@'..='~')
                | (ControlString | ControlEscape, '\x07' | '\u{9c}')
                | (ControlEscape, '\\') => Text,
                (ControlString | ControlEscape, '\x1b') => ControlEscape,
                (Csi, _) => Csi,
                (ControlString | ControlEscape, _) => ControlString,
            };
        }
    }
}

impl LiveOutput {
    pub(super) fn contains(&self, id: &str) -> bool {
        self.items.iter().any(|item| item.id == id && item.active)
    }

    pub(super) fn start(&mut self, id: &str) -> bool {
        if let Some(item) = self.items.iter().find(|item| item.id == id) {
            return item.active;
        }
        if self.items.len() >= MAX_COMMANDS
            && let Some(ended) = self.items.iter().position(|item| !item.active)
        {
            self.items.remove(ended);
        }
        if self.items.len() >= MAX_COMMANDS || !ferry_protocol::agent::valid_output_item(id) {
            return false;
        }
        self.items.push(Command {
            id: id.into(),
            active: true,
            ansi: Ansi::default(),
            pending: String::new(),
            line: String::new(),
            long_line: false,
            after_cr: false,
            lost_line: false,
            redaction_blocked: false,
            lines: VecDeque::new(),
            bytes: 0,
            truncated: false,
            dirty: false,
        });
        true
    }

    pub(super) fn finish(&mut self, id: &str) {
        if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
            item.active = false;
            item.dirty = false;
            item.lines.clear();
            item.pending.clear();
            item.line.clear();
        }
    }

    pub(super) fn lost_chunk(&mut self, id: &str, protected: bool) {
        if let Some(item) = self
            .items
            .iter_mut()
            .find(|item| item.id == id && item.active)
        {
            // A line break can be inside a folded secret. Only a new command
            // has a trustworthy starting boundary after an unknown gap.
            item.pending.clear();
            item.line.clear();
            item.ansi = Ansi::default();
            item.long_line = false;
            item.after_cr = false;
            item.lost_line = true;
            item.redaction_blocked |= protected;
            item.truncated = true;
        }
    }

    pub(super) fn append(&mut self, id: &str, text: &str, secrets: &[&str]) {
        let Some(item) = self
            .items
            .iter_mut()
            .find(|item| item.id == id && item.active && !item.redaction_blocked)
        else {
            return;
        };
        // Filter before retaining or dropping any line. Work in bounded batches
        // and carry the undecided suffix into the next one.
        let mut remaining = text;
        while !remaining.is_empty() {
            let mut end = remaining.len().min(MAX_BYTES);
            while !remaining.is_char_boundary(end) {
                end -= 1;
            }
            let (chunk, rest) = remaining.split_at(end);
            remaining = rest;
            item.ansi.append(chunk, &mut item.pending);
            let visible = filter_output(&mut item.pending, secrets, false);
            if item.pending.len() > MAX_PENDING {
                item.pending.clear();
                item.line.clear();
                item.redaction_blocked = true;
                item.truncated = true;
                item.dirty |= !item.lines.is_empty();
                break;
            }
            for part in visible.split_inclusive(['\n', '\r']) {
                let line = part.trim_end_matches(['\n', '\r']);
                if item.lost_line {
                    item.lost_line = line.len() == part.len();
                    continue;
                }
                if !item.long_line && item.line.len() + line.len() <= MAX_LINE {
                    item.line.push_str(line);
                } else {
                    item.long_line = true;
                    item.line.clear();
                }
                if line.len() == part.len() {
                    continue;
                }
                if part.ends_with('\n') && line.is_empty() && item.after_cr {
                    item.after_cr = false;
                    continue;
                }
                item.after_cr = part.ends_with('\r');
                let mut complete = std::mem::take(&mut item.line);
                if std::mem::take(&mut item.long_line) {
                    complete.push('…');
                    item.truncated = true;
                }
                complete.push('\n');
                item.bytes += complete.len();
                item.lines.push_back(complete);
                while item.bytes > MAX_BYTES || item.lines.len() > MAX_LINES {
                    item.bytes -= item.lines.pop_front().unwrap().len();
                    item.truncated = true;
                }
                item.dirty = true;
            }
        }
        if item.dirty {
            let now = Instant::now();
            self.deadline.get_or_insert_with(|| {
                self.last
                    .map(|last| last + INTERVAL)
                    .filter(|next| *next > now)
                    .unwrap_or(now + FIRST)
            });
        }
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub(super) fn flush(&mut self) -> Option<Event> {
        self.deadline = None;
        let items: Vec<_> = self
            .items
            .iter_mut()
            .filter(|item| item.active && item.dirty)
            .map(|item| {
                item.dirty = false;
                ToolOutputTail {
                    item_id: item.id.clone(),
                    text: item.lines.iter().map(String::as_str).collect(),
                    truncated: item.truncated,
                }
            })
            .collect();
        if items.is_empty() {
            return None;
        }
        self.last = Some(Instant::now());
        Some(Event::ToolOutputs { items })
    }
}

pub(super) fn final_text(text: &str, secrets: &[&str]) -> String {
    let mut plain = String::new();
    Ansi::default().append(text, &mut plain);
    filter_output(&mut plain, secrets, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(output: &mut LiveOutput) -> ToolOutputTail {
        let Some(Event::ToolOutputs { mut items }) = output.flush() else {
            panic!("no live snapshot");
        };
        assert_eq!(items.len(), 1);
        items.pop().unwrap()
    }

    #[test]
    fn redacts_random_path_before_every_chunk_and_output_cut() {
        let marker = uuid::Uuid::new_v4().simple().to_string();
        let secret = format!("C:\\scratch\\{marker}\\r\u{e9}sum\u{e9}");
        let json = serde_json::to_string(&secret)
            .unwrap()
            .trim_matches('"')
            .to_owned();
        let unicode = secret
            .chars()
            .map(|c| format!("\\u{:04x}", c as u32))
            .collect::<String>();
        let fold = secret.replace(
            &marker,
            &format!("{}\r\n\n\r{}", &marker[..8], &marker[8..]),
        );
        let ansi = secret.replace(
            &marker,
            &format!("{}\x1b[32m{}\x1b]0;hidden\x07", &marker[..7], &marker[7..]),
        );
        let assert_clean = |text: &str| {
            for part in marker.as_bytes().windows(6) {
                assert!(!text.contains(std::str::from_utf8(part).unwrap()));
            }
        };
        for spelling in [&secret, &json, &unicode, &fold, &ansi] {
            let raw = format!("{spelling}\nleft {spelling} right\r\n{spelling}\n");
            for split in raw.char_indices().map(|(at, _)| at) {
                let mut output = LiveOutput::default();
                assert!(output.start("cmd"));
                output.append("cmd", &raw[..split], &[&secret]);
                if let Some(Event::ToolOutputs { items }) = output.flush() {
                    assert_clean(&items[0].text);
                }
                output.append("cmd", &raw[split..], &[&secret]);
                if let Some(Event::ToolOutputs { items }) = output.flush() {
                    let text = &items[0].text;
                    assert_clean(text);
                    assert!(text.contains("left \u{2026} right"));
                }
            }
            let giant = format!(
                "head {}{spelling}{} tail",
                "x".repeat(8190),
                "y".repeat(1_000_000)
            );
            let final_output = final_text(&giant, &[&secret]);
            let (final_output, clipped) = super::super::output::clip_output(&final_output);
            assert!(
                clipped && final_output.starts_with("head ") && final_output.ends_with(" tail")
            );
            assert_clean(&final_output);
            let mut output = LiveOutput::default();
            output.start("cmd");
            output.append("cmd", &format!("{giant}\nlast\n"), &[&secret]);
            let item = snapshot(&mut output);
            assert!(item.truncated);
            assert_eq!(item.text, "\u{2026}\nlast\n");
            assert_clean(&item.text);
        }
    }

    #[test]
    fn an_unknown_gap_blocks_only_that_command() {
        let mut output = LiveOutput::default();
        output.start("lost");
        output.start("intact");
        output.lost_chunk("lost", true);
        output.append(
            "lost",
            "fold\n\nsecret-suffix\n",
            &["prefixfoldsecret-suffix"],
        );
        output.append("intact", "safe\n", &[]);
        assert_eq!(snapshot(&mut output).text, "safe\n");
    }

    #[test]
    fn limits_and_finishes_a_turn_without_publishing_partial_lines() {
        let mut output = LiveOutput::default();
        for id in 0..8 {
            assert!(output.start(&id.to_string()));
        }
        assert!(!output.start("ninth"));
        output.append("0", "partial", &[]);
        assert!(output.flush().is_none());
        output.append("0", "\r", &[]);
        assert_eq!(snapshot(&mut output).text, "partial\n");
        output.append("0", "\n", &[]);
        assert!(output.flush().is_none());
        output.append("0", &"line\n".repeat(225), &[]);
        let item = snapshot(&mut output);
        assert!(item.truncated);
        assert_eq!(item.text.lines().count(), MAX_LINES);
        output.append("0", &format!("{}\n", "x".repeat(4000)).repeat(3), &[]);
        let item = snapshot(&mut output);
        assert!(item.truncated);
        assert!(item.text.len() <= MAX_BYTES);
        output.append("0", "discarded\n", &[]);
        output.finish("0");
        assert!(!output.start("0"));
        output.append("0", "late\n", &[]);
        assert!(output.flush().is_none());
        // Its place is free for the next command, and it stays silent itself.
        assert!(output.start("ninth"));
        assert!(!output.start("tenth"));
        output.append("0", "later\n", &[]);
        assert!(output.flush().is_none());
        output.append("ninth", "seen\n", &[]);
        assert_eq!(snapshot(&mut output).text, "seen\n");
    }

    #[test]
    fn a_secret_that_starts_inside_a_redaction_is_held_across_chunks() {
        let mut output = LiveOutput::default();
        assert!(output.start("command"));
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let overlap = format!("shared{suffix}");
        let secrets = &["prefixshared", overlap.as_str()];
        output.append("command", "safe\nprefixshared", secrets);
        assert_eq!(snapshot(&mut output).text, "safe\n");
        output.append("command", &format!("{suffix}\nnext\n"), secrets);
        assert_eq!(snapshot(&mut output).text, "safe\n\u{2026}\nnext\n");
    }

    #[tokio::test(start_paused = true)]
    async fn batches_commands_without_delaying_a_scheduled_snapshot() {
        let mut output = LiveOutput::default();
        let now = Instant::now();
        for id in ["one", "two"] {
            assert!(output.start(id));
            output.append(id, "first\n", &[]);
        }
        assert_eq!(output.deadline(), Some(now + FIRST));
        tokio::time::advance(FIRST).await;
        let Some(Event::ToolOutputs { items }) = output.flush() else {
            panic!("no batched command output");
        };
        assert_eq!(items.len(), 2);
        assert!(output.deadline().is_none());
        let sent = Instant::now();
        tokio::time::advance(Duration::from_millis(100)).await;
        output.append("two", "second\n", &[]);
        assert_eq!(output.deadline(), Some(sent + Duration::from_millis(125)));
        tokio::time::advance(Duration::from_millis(25)).await;
        assert_eq!(snapshot(&mut output).text, "first\nsecond\n");

        tokio::time::advance(Duration::from_secs(2)).await;
        output.append("two", "after a pause\n", &[]);
        assert_eq!(output.deadline(), Some(Instant::now() + FIRST));
    }
}
