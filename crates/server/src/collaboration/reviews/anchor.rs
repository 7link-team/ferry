//! Where a comment points: a range of whole lines in Markdown text or in one side of a patch,
//! and where that range is in the next revision. Any ambiguity is `Lost`, never a guess.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

const MAX_LINES: usize = 200;
const MAX_BYTES: usize = 8 * 1024;
/// Stored neighbours and headings are for display only, so a huge line is shortened there.
const MAX_SHOWN: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Side {
    Old,
    New,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Anchor {
    pub v: u8,
    pub path: String,
    pub side: Side,
    pub start: u32,
    pub end: u32,
    pub quote: String,
    /// Up to three filled lines. Fewer in Markdown means that the file starts or ends there.
    pub before: Vec<String>,
    pub after: Vec<String>,
    /// Markdown only: the headings above, outermost first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headings: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Not in the text, not in one hunk, or only blank lines in Markdown.
    Range,
    Size,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    Exact,
    Moved,
    Changed,
    Manual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Lost {
    Repeated,
    /// The lines around it differ, are repeated or are not visible.
    Neighbors,
    /// The headings above it differ or are repeated.
    Headings,
    Removed,
    /// What replaced it is too large.
    Size,
    /// The lines are not in the text or the patch.
    Outside,
    NoPatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Position {
    At(State, u32, u32),
    Lost(Lost),
}

/// Line endings as snapshots store them, so that line numbers match the Markdown parser.
pub(crate) fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

pub(super) fn relative_path(path: &str) -> bool {
    !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

pub(super) fn file_patch<'a>(
    diff: &'a ferry_protocol::worktree::ResultDiff,
    path: &str,
    side: Side,
) -> Result<&'a str, Lost> {
    use ferry_protocol::worktree::FileStatus;

    let mut matches = diff.files.iter().filter(|file| file.path == path);
    let file = matches.next().ok_or(if diff.truncated {
        Lost::Outside
    } else {
        Lost::Removed
    })?;
    if matches.next().is_some() {
        return Err(Lost::Repeated);
    }
    if matches!(
        (file.status, side),
        (FileStatus::Deleted, Side::New) | (FileStatus::Added, Side::Old)
    ) {
        return Err(Lost::Removed);
    }
    if file.binary || file.omitted.is_some() {
        return Err(Lost::NoPatch);
    }
    file.patch.as_deref().ok_or(Lost::NoPatch)
}

struct Heading<'a> {
    line: usize,
    level: usize,
    text: &'a str,
    parent: Option<usize>,
}

/// The visible lines, without trailing blanks. `None` is an edge: of the file in Markdown, of a
/// hunk in a patch. An edge repeats the number of the line before it, so numbers never decrease
/// and a range that crosses an edge does not add up.
pub(crate) struct Text<'a> {
    side: Side,
    markdown: bool,
    lines: Vec<Option<&'a str>>,
    numbers: Vec<u32>,
    headings: Vec<Heading<'a>>,
}

impl<'a> Text<'a> {
    /// `text` must be normalized.
    pub(crate) fn markdown(text: &'a str) -> Self {
        let mut this = Self::empty(Side::New, true);
        for (number, line) in (1..).zip(text.split('\n')) {
            this.push(line, number);
        }
        this.edge();
        this.headings = headings(&this.lines);
        this
    }

    /// One side of the unified patch of one file. Stops at anything malformed.
    pub(crate) fn patch(patch: &'a str, side: Side) -> Self {
        let mut this = Self::empty(side, false);
        let mut lines = patch.split_terminator('\n');
        while let Some(line) = lines.next() {
            let Some([(old, mut removed), (new, mut added)]) = hunk(line) else {
                continue;
            };
            let (start, count) = match side {
                Side::Old => (old, removed),
                Side::New => (new, added),
            };
            if count > 0 && this.numbers.last().is_some_and(|&last| start <= last) {
                break;
            }
            let first = this.lines.len();
            while removed > 0 || added > 0 {
                let Some(line) = lines.next() else { break };
                let shown = match line.as_bytes().first() {
                    // Git can omit the prefix on an empty context line.
                    Some(b' ') | None if removed > 0 && added > 0 => {
                        removed -= 1;
                        added -= 1;
                        true
                    }
                    Some(b'-') if removed > 0 => {
                        removed -= 1;
                        side == Side::Old
                    }
                    Some(b'+') if added > 0 => {
                        added -= 1;
                        side == Side::New
                    }
                    Some(b'\\') if line.starts_with("\\ ") => false,
                    _ => break,
                };
                if shown {
                    this.push(
                        line.get(1..).unwrap_or_default(),
                        start + (this.lines.len() - first) as u32,
                    );
                }
            }
            if removed != 0 || added != 0 {
                this.lines.truncate(first);
                this.numbers.truncate(first);
                break;
            }
            this.edge();
        }
        this
    }

    fn empty(side: Side, markdown: bool) -> Self {
        Self {
            side,
            markdown,
            lines: vec![None],
            numbers: vec![0],
            headings: Vec::new(),
        }
    }

    fn push(&mut self, line: &'a str, number: u32) {
        self.lines
            .push(Some(line.trim_end_matches([' ', '\t', '\r'])));
        self.numbers.push(number);
    }

    fn edge(&mut self) {
        self.lines.push(None);
        self.numbers.push(self.numbers[self.numbers.len() - 1]);
    }

    /// Indexes of the lines `start..=end`, when all of them are visible in one piece.
    fn range(&self, start: u32, end: u32) -> Option<std::ops::Range<usize>> {
        let length = end.checked_sub(start)? as usize;
        let first = self.numbers.partition_point(|&number| number < start);
        let last = first.checked_add(length)?;
        let found = start > 0
            && self.numbers.get(first) == Some(&start)
            && self.numbers.get(last) == Some(&end)
            && self.lines[first..=last].iter().all(Option::is_some);
        found.then_some(first..last.saturating_add(1))
    }

    /// The closest heading above a line, as an index into `headings`.
    fn heading(&self, line: usize) -> Option<usize> {
        self.headings
            .partition_point(|heading| heading.line < line)
            .checked_sub(1)
    }

    /// The anchor for a range a person selected. Only the numbers come from the client.
    pub(crate) fn cut(&self, path: &str, start: u32, end: u32) -> Result<Anchor, Refusal> {
        let range = self.range(start, end).ok_or(Refusal::Range)?;
        if range.len() > MAX_LINES {
            return Err(Refusal::Size);
        }
        let quoted: Vec<&str> = self.lines[range.clone()]
            .iter()
            .flatten()
            .copied()
            .collect();
        if self.markdown && quoted.iter().all(|line| line.is_empty()) {
            return Err(Refusal::Range);
        }
        if size(&quoted) > MAX_BYTES {
            return Err(Refusal::Size);
        }
        let mut before = shown(self.lines[..range.start].iter().rev());
        before.reverse();
        let mut headings = Vec::new();
        let mut above = self.heading(range.start);
        while let Some(index) = above {
            let heading = &self.headings[index];
            headings.push(shorten(&format!(
                "{} {}",
                "#".repeat(heading.level),
                heading.text
            )));
            above = heading.parent;
        }
        headings.reverse();
        Ok(Anchor {
            v: 1,
            path: path.into(),
            side: self.side,
            start,
            end,
            quote: quoted.join("\n"),
            before,
            after: shown(self.lines[range.end..].iter()),
            headings,
        })
    }
}

fn size(lines: &[&str]) -> usize {
    lines.iter().map(|line| line.len() + 1).sum::<usize>() - 1
}

fn shown<'a>(lines: impl Iterator<Item = &'a Option<&'a str>>) -> Vec<String> {
    lines
        .map_while(|line| *line)
        .filter(|line| !line.is_empty())
        .take(3)
        .map(shorten)
        .collect()
}

fn shorten(line: &str) -> String {
    line[..line.floor_char_boundary(MAX_SHOWN)].into()
}

/// First line and line count of both sides in `@@ -1,2 +3,4 @@`.
fn hunk(line: &str) -> Option<[(u32, u32); 2]> {
    let (old, rest) = line.strip_prefix("@@ -")?.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let side = |text: &str| {
        let (start, count) = text.split_once(',').unwrap_or((text, "1"));
        let start: u32 = start.parse().ok()?;
        let count: u32 = count.parse().ok()?;
        if count > 0 {
            start.checked_sub(1)?.checked_add(count)?;
        }
        Some((start, count))
    };
    Some([side(old)?, side(new)?])
}

/// `#` headings outside code fences.
fn headings<'a>(lines: &[Option<&'a str>]) -> Vec<Heading<'a>> {
    let mut found: Vec<Heading> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for (index, line) in lines.iter().enumerate() {
        let line = line.unwrap_or_default();
        let text = line.trim_start_matches(' ');
        if line.len() - text.len() > 3 {
            continue;
        }
        let Some(mark @ ('#' | '`' | '~')) = text.chars().next() else {
            continue;
        };
        let rest = text.trim_start_matches(mark);
        let length = text.len() - rest.len();
        if let Some((open, least)) = fence {
            if mark == open && length >= least && rest.trim().is_empty() {
                fence = None;
            }
        } else if mark != '#' {
            if length >= 3 && !(mark == '`' && rest.contains('`')) {
                fence = Some((mark, length));
            }
        } else if length <= 6 && (rest.is_empty() || rest.starts_with([' ', '\t'])) {
            let mut parent = found.len().checked_sub(1);
            while let Some(above) = parent.filter(|&above| found[above].level >= length) {
                parent = found[above].parent;
            }
            found.push(Heading {
                line: index,
                level: length,
                text: rest.trim(),
                parent,
            });
        }
    }
    found
}

const BLANK: u32 = 0;
const EDGE: u32 = 1;

/// Up to three filled lines and then the edge of the file, closest first; the rest is `BLANK`.
type Context = [u32; 3];
/// The numbers of two contexts: nothing visible, and nothing but the edge of the file.
const NOTHING: u32 = 0;
const FILE_EDGE: u32 = 1;

/// A text whose lines and contexts are numbers, equal exactly when what they stand for is.
struct Version<'a> {
    text: &'a Text<'a>,
    ids: Vec<u32>,
    /// Indexes of the lines that are not blank, edges included.
    filled: Vec<usize>,
    /// For every line, how many filled lines are above it.
    above: Vec<usize>,
    /// For every filled line, the context that ends right above it and the one it starts.
    before: Vec<u32>,
    after: Vec<u32>,
    /// For every heading, the number of its chain, unless a heading in it is repeated.
    sections: Vec<Option<u32>>,
}

impl Version<'_> {
    fn context<'i>(&self, lines: impl Iterator<Item = &'i usize>) -> Context {
        let mut found = [BLANK; 3];
        for (slot, &line) in found.iter_mut().zip(lines) {
            let id = self.ids[line];
            if id != EDGE || self.text.markdown {
                *slot = id;
            }
            if id == EDGE {
                break;
            }
        }
        found
    }

    fn around(&self, start: usize, length: usize) -> (u32, u32) {
        (
            self.before[self.above[start]],
            self.after[self.above[start + length]],
        )
    }

    /// The headings above a line: 0 for none, `Err` when they do not name one place.
    fn section(&self, line: usize) -> Result<u32, Lost> {
        self.text.heading(line).map_or(Ok(0), |heading| {
            self.sections[heading].ok_or(Lost::Headings)
        })
    }

    /// The only filled lines with this context above and from there on, in this order.
    fn gap(&self, (before, after): (u32, u32)) -> Option<(usize, usize)> {
        Some((only(&self.before, before)?, only(&self.after, after)?))
    }
}

/// The index of `wanted` when it occurs once. The first entry is the edge above the text.
fn only(contexts: &[u32], wanted: u32) -> Option<usize> {
    let mut found = (1..contexts.len()).filter(|&index| contexts[index] == wanted);
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// Two revisions of the same text, prepared once for all comments.
pub(crate) struct Comparison<'a> {
    old: Version<'a>,
    new: Version<'a>,
    frozen: bool,
}

impl<'a> Comparison<'a> {
    /// `same_base`: both patches start from the same commit.
    pub(crate) fn new(old: &'a Text<'a>, new: &'a Text<'a>, same_base: bool) -> Self {
        let mut ids = HashMap::from([("", BLANK)]);
        let mut contexts =
            HashMap::from([([BLANK; 3], NOTHING), ([EDGE, BLANK, BLANK], FILE_EDGE)]);
        let mut chains = HashMap::new();
        let mut version = |text: &'a Text<'a>| {
            let mut number = |line: &'a str| {
                let next = ids.len() as u32 + 1;
                *ids.entry(line).or_insert(next)
            };
            let mut version = Version {
                text,
                ids: text
                    .lines
                    .iter()
                    .map(|line| line.map_or(EDGE, &mut number))
                    .collect(),
                filled: Vec::new(),
                above: Vec::new(),
                before: Vec::new(),
                after: Vec::new(),
                sections: Vec::new(),
            };
            for (line, &id) in version.ids.iter().enumerate() {
                version.above.push(version.filled.len());
                if id != BLANK {
                    version.filled.push(line);
                }
            }
            let mut number = |context: Context| {
                let next = contexts.len() as u32;
                *contexts.entry(context).or_insert(next)
            };
            for gap in 0..version.filled.len() {
                let (above, below) = version.filled.split_at(gap);
                let before = number(version.context(above.iter().rev()));
                let after = number(version.context(below.iter()));
                version.before.push(before);
                version.after.push(after);
            }
            let mut chain: Vec<u32> = Vec::new();
            let mut uses = HashMap::new();
            for heading in &text.headings {
                let parent = heading.parent.map_or(0, |parent| chain[parent]);
                let next = chains.len() as u32 + 1;
                let id = *chains
                    .entry((parent, heading.level, heading.text))
                    .or_insert(next);
                *uses.entry(id).or_insert(0) += 1;
                chain.push(id);
            }
            for (heading, id) in text.headings.iter().zip(chain) {
                let known = heading
                    .parent
                    .is_none_or(|parent| version.sections[parent].is_some());
                version
                    .sections
                    .push((known && uses[&id] == 1).then_some(id));
            }
            version
        };
        Self {
            old: version(old),
            new: version(new),
            frozen: same_base && old.side == Side::Old,
        }
    }

    /// Where a position in the old revision is in the new one. `Lost` stays lost, and `Changed`
    /// stays changed, until a person selects the lines again.
    pub(crate) fn place(&self, from: Position) -> Position {
        let Position::At(state, start, end) = from else {
            return from;
        };
        let found = if self.frozen {
            // Nothing moves in a base that stays the same. When the lines are no longer shown,
            // equal lines elsewhere are another place.
            if self.same_coordinates(start, end) {
                Ok((State::Exact, start, end))
            } else {
                Err(Lost::Outside)
            }
        } else {
            self.find_using_context(start, end)
        };
        match found {
            Ok((_, start, end)) if state == State::Changed => Position::At(state, start, end),
            Ok((found, start, end)) => Position::At(found, start, end),
            Err(reason) => Position::Lost(reason),
        }
    }

    fn same_coordinates(&self, start: u32, end: u32) -> bool {
        self.old
            .text
            .range(start, end)
            .zip(self.new.text.range(start, end))
            .is_some_and(|(old, new)| self.old.ids[old] == self.new.ids[new])
    }

    fn find_using_context(&self, start: u32, end: u32) -> Result<(State, u32, u32), Lost> {
        let (old, new) = (&self.old, &self.new);
        let range = old.text.range(start, end).ok_or(Lost::Outside)?;
        let (first, length) = (range.start, range.len());
        let quote = &old.ids[range];
        let context = old.around(first, length);
        if context.0 == NOTHING || context.1 == NOTHING {
            return Err(Lost::Neighbors);
        }
        let same = |version: &Version, found: &mut dyn Iterator<Item = usize>| {
            let mut found = found.filter(|&line| version.around(line, length) == context);
            (found.next(), found.next())
        };
        if same(old, &mut matches(&old.ids, quote)).1.is_some() {
            return Err(Lost::Repeated);
        }
        let mut found = matches(&new.ids, quote).peekable();
        let gone = found.peek().is_none();
        match same(new, &mut found) {
            (Some(line), None) => {
                if old.section(first)? != new.section(line)? {
                    return Err(Lost::Headings);
                }
                let moved = new.text.numbers[line];
                let state = if moved == start {
                    State::Exact
                } else {
                    State::Moved
                };
                return Ok((state, moved, new.text.numbers[line + length - 1]));
            }
            (Some(_), Some(_)) => return Err(Lost::Repeated),
            _ if !gone => return Err(Lost::Neighbors),
            _ => {}
        }

        // The text is gone: what is now between its neighbours, if both name one place.
        if context == (FILE_EDGE, FILE_EDGE) {
            return Err(Lost::Removed);
        }
        old.gap(context).ok_or(Lost::Repeated)?;
        let (from, to) = new.gap(context).ok_or(Lost::Neighbors)?;
        if from == to {
            return Err(Lost::Removed);
        }
        let filled = new.filled.get(from..to).ok_or(Lost::Neighbors)?;
        if filled.len() > MAX_LINES.min((length * 3).max(20)) {
            return Err(Lost::Size);
        }
        let range = filled[0]..filled[filled.len() - 1] + 1;
        if range.len() > MAX_LINES {
            return Err(Lost::Size);
        }
        // An edge in between: the neighbours are in different hunks.
        let lines: Option<Vec<&str>> = new.text.lines[range.clone()].iter().copied().collect();
        if size(&lines.ok_or(Lost::Neighbors)?) > MAX_BYTES {
            return Err(Lost::Size);
        }
        if old.section(first)? != new.section(range.start)? {
            return Err(Lost::Headings);
        }
        let number = |line: usize| new.text.numbers[line];
        Ok((State::Changed, number(range.start), number(range.end - 1)))
    }
}

/// Every place where `quote` starts, overlapping ones included, in linear time (KMP).
fn matches(lines: &[u32], quote: &[u32]) -> impl Iterator<Item = usize> {
    let mut fallback = vec![0; quote.len()];
    let mut matched = 0;
    for index in 1..quote.len() {
        while matched > 0 && quote[index] != quote[matched] {
            matched = fallback[matched - 1];
        }
        if quote[index] == quote[matched] {
            matched += 1;
        }
        fallback[index] = matched;
    }
    matched = 0;
    lines.iter().enumerate().filter_map(move |(index, line)| {
        while matched > 0 && *line != quote[matched] {
            matched = fallback[matched - 1];
        }
        if *line == quote[matched] {
            matched += 1;
        }
        (matched == quote.len()).then(|| {
            matched = fallback[matched - 1];
            index + 1 - quote.len()
        })
    })
}

#[cfg(test)]
#[path = "anchor_tests.rs"]
mod tests;
