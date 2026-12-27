use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

const DAY: u64 = 86_400;

pub(in crate::agent) fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

pub(super) fn future(at: u64, now: u64) -> Option<u64> {
    (at > now && at - now <= 8 * DAY).then_some(at)
}

// Matching rules adapted from Orca, MIT License.
// Copyright (c) 2026 Lovecast Inc.
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.
fn claude_meter(name: &str) -> &str {
    match name {
        "session" | "5-hour" => "five_hour",
        "weekly" => "seven_day",
        "fable" => "seven_day_overage_included",
        "opus" => "seven_day_opus",
        "sonnet" => "seven_day_sonnet",
        other => other,
    }
}

pub(super) fn claude_error_line(
    frame: &Value,
    text: &str,
    now: u64,
) -> Option<(Option<String>, Option<u64>)> {
    for field in ["api_error_status", "apiErrorStatus"] {
        if !frame[field].is_null() && frame[field].as_u64() != Some(429) {
            return None;
        }
    }
    claude_line(text, now)
}

/// Only the failed assistant/result's own limit sentence supplies a fallback.
pub(super) fn claude_line(text: &str, now: u64) -> Option<(Option<String>, Option<u64>)> {
    let text = text.trim().to_ascii_lowercase();
    if text.contains(['\r', '\n']) {
        return None;
    }
    let mut line = text.as_str();
    if let Some(body) = line.strip_prefix("api error: request rejected (429) ·") {
        line = body.trim_start();
        if let Some((body, status)) = line.rsplit_once(" (http ") {
            let status = status.strip_suffix(')')?;
            if status.split(", ").next()? != "429" {
                return None;
            }
            line = body;
        }
        for _ in 0..3 {
            if [
                "you've hit your ",
                "you’ve hit your ",
                "claude ai usage limit reached|",
            ]
            .iter()
            .any(|prefix| line.starts_with(*prefix))
            {
                break;
            }
            let (label, rest) = line.split_once(": ")?;
            if label.is_empty()
                || label.len() > 64
                || label.contains(['(', ')', ','])
                || (label.contains("http ") && label != "http 429")
            {
                return None;
            }
            line = rest;
        }
    }
    if let Some(epoch) = line.strip_prefix("claude ai usage limit reached|") {
        let at = decimal(epoch, 9, 11)?;
        return Some((None, future(at, now)));
    }
    let body = line
        .strip_prefix("you've hit your ")
        .or_else(|| line.strip_prefix("you’ve hit your "))?;
    let mut parts = body.trim_end_matches('.').split('·').map(str::trim);
    let meter = match parts.next()? {
        "limit" => None,
        name => {
            let name = name.strip_suffix(" limit")?;
            match name {
                "session" | "5-hour" | "weekly" | "fable" | "opus" | "sonnet" | "usage"
                | "spend" | "monthly spend" => Some(claude_meter(name).to_owned()),
                _ => return None,
            }
        }
    };
    let second = parts.next();
    let reset = second.and_then(|part| part.strip_prefix("resets "));
    let hint = if reset.is_some() {
        parts.next()
    } else {
        second
    };
    if let Some(hint) = hint {
        let command = hint.split_whitespace().next()?;
        if !matches!(command, "/usage-credits" | "/upgrade") || parts.next().is_some() {
            return None;
        }
    }
    Some((meter, reset.and_then(|text| claude_clock(text, now))))
}

fn claude_clock(text: &str, now: u64) -> Option<u64> {
    let (wall, zone) = text.strip_suffix(')')?.rsplit_once(" (")?;
    let offset = fixed_offset(zone)?;
    let (date, time) = wall
        .rsplit_once(" at ")
        .or_else(|| wall.rsplit_once(", "))
        .map_or((None, wall), |(date, time)| (Some(date), time));
    let date = match date {
        Some(date) => {
            let (month, rest) = date.split_once(' ')?;
            let (day, year) = rest
                .split_once(", ")
                .map_or((rest, None), |(day, year)| (day, Some(year)));
            let year = match year {
                Some(year) => Some(decimal(year, 4, 4)?),
                None => None,
            };
            Some((month_number(month)?, decimal(day, 1, 2)?, year))
        }
        None => None,
    };
    let clock = minutes(time, false)?;
    clock_reset(now, offset, date, clock, true)
}

/// Only zones with a fixed, explicit UTC offset can be read without time-zone rules.
pub(in crate::agent) fn fixed_offset(zone: &str) -> Option<i64> {
    let zone = zone.to_ascii_lowercase();
    if matches!(zone.as_str(), "utc" | "etc/utc" | "gmt" | "etc/gmt") {
        return Some(0);
    }
    // IANA Etc/GMT signs follow POSIX conventions.
    let offset = zone.strip_prefix("etc/gmt")?;
    let (sign, hours) = offset.split_at_checked(1)?;
    let hours = i64::try_from(decimal(hours, 1, 2)?).ok()?;
    match sign {
        "+" if (1..=12).contains(&hours) && hours.to_string() == offset[1..] => Some(-3600 * hours),
        "-" if (1..=14).contains(&hours) && hours.to_string() == offset[1..] => Some(3600 * hours),
        _ => None,
    }
}

fn decimal(text: &str, min: usize, max: usize) -> Option<u64> {
    ((min..=max).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

fn month_number(month: &str) -> Option<u64> {
    [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ]
    .iter()
    .position(|name| *name == month)
    .map(|index| index as u64 + 1)
}

fn minutes(time: &str, require_minutes: bool) -> Option<u64> {
    let (time, pm) = if let Some(time) = time.strip_suffix("am") {
        (time, false)
    } else {
        (time.strip_suffix("pm")?, true)
    };
    let time = time.strip_suffix(' ').unwrap_or(time);
    let (hour, minute) = match time.split_once(':') {
        Some((hour, minute)) => (hour, decimal(minute, 2, 2)?),
        None if !require_minutes => (time, 0),
        None => return None,
    };
    let hour = decimal(hour, 1, 2)?;
    ((1..=12).contains(&hour) && minute < 60)
        .then_some((hour % 12 + (pm as u64) * 12) * 60 + minute)
}

fn days_before_year(year: u64) -> u64 {
    let previous = year - 1;
    previous * 365 + previous / 4 - previous / 100 + previous / 400
}

fn clock_reset(
    now: u64,
    offset: i64,
    date: Option<(u64, u64, Option<u64>)>,
    clock: u64,
    next_day: bool,
) -> Option<u64> {
    let local_now = now.checked_add_signed(offset)?;
    let today = local_now / DAY;
    let mut day = today;
    if let Some((month, date_day, year)) = date {
        let epoch = days_before_year(1970);
        let year = year.unwrap_or_else(|| {
            let mut year = 1970 + today / 366;
            while days_before_year(year + 1) <= epoch + today {
                year += 1;
            }
            year
        });
        if year < 1970 || date_day == 0 {
            return None;
        }
        let february = 28 + (year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)) as u64;
        let months = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        let index = month as usize - 1;
        if date_day > months[index] {
            return None;
        }
        day = days_before_year(year) - epoch + months[..index].iter().sum::<u64>() + date_day - 1;
    }
    let mut local = day * DAY + clock * 60;
    if next_day && date.is_none() && local + 60 <= local_now {
        local += DAY;
    }
    future(local.checked_add_signed(-offset)?, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn codex_error_fields_require_an_exact_future_clock() {
        let now = 1_768_478_400; // 2026-01-15 12:00 UTC.
        for (error, expected) in [
            (
                json!({"message":"Please try again at 1:30 PM."}),
                Some(now + 5400),
            ),
            (
                json!({"additionalDetails":"Please try again at Jan 16th, 2026 1:30 PM."}),
                Some(now + DAY + 5400),
            ),
            (json!({"message":"Try again at 11:30 AM."}), None),
            (
                json!({"message":"Try again at Jan 25th, 2026 1:30 PM."}),
                None,
            ),
            (
                json!({"message":"Try again at 1:30 PM.","additionalDetails":"Try again at 2:30 PM."}),
                None,
            ),
        ] {
            assert_eq!(codex_error_reset(&error, now, 0), expected);
        }
    }

    #[test]
    fn codex_snapshot_rejects_credits_and_out_of_range_resets() {
        let now = 1_768_478_400;
        let mut snapshot = json!({
            "limitId":"codex",
            "primary":{"usedPercent":100,"resetsAt":now+8*DAY},
        });
        assert_eq!(codex_snapshot_reset(&snapshot, now), Some(now + 8 * DAY));
        for at in [now, now - 1, now + 8 * DAY + 1] {
            snapshot["primary"]["resetsAt"] = json!(at);
            assert_eq!(codex_snapshot_reset(&snapshot, now), None);
        }
        snapshot["primary"]["resetsAt"] = json!(now + DAY);
        snapshot["rateLimitReachedType"] = json!("workspace_owner_credits_depleted");
        assert_eq!(codex_snapshot_reset(&snapshot, now), None);
    }
}

/// Codex's usage error gives a local wall time in either of its two text fields.
pub(super) fn codex_error_reset(error: &Value, now: u64, offset: i64) -> Option<u64> {
    let mut found = None;
    for key in ["message", "additionalDetails"] {
        let Some(text) = error[key].as_str() else {
            continue;
        };
        let text = text.to_ascii_lowercase();
        for (before, rest) in text
            .match_indices("try again at ")
            .map(|(index, word)| (&text[..index], &text[index + word.len()..]))
        {
            if before.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
                continue;
            }
            let clock = rest.split_once('.')?.0;
            let (date, time) = if let Some((date, tail)) = clock.split_once(", ") {
                let (month, day) = date.split_once(' ')?;
                let day = ["st", "nd", "rd", "th"]
                    .into_iter()
                    .find_map(|suffix| day.strip_suffix(suffix))?;
                let (year, time) = tail.split_once(' ')?;
                (
                    Some((
                        month_number(month)?,
                        decimal(day, 1, 2)?,
                        Some(decimal(year, 4, 4)?),
                    )),
                    time,
                )
            } else {
                (None, clock)
            };
            if !(time.ends_with(" am") || time.ends_with(" pm")) {
                return None;
            }
            let at = clock_reset(now, offset, date, minutes(time, true)?, false)?;
            if found.is_some_and(|old| old != at) {
                return None;
            }
            found = Some(at);
        }
    }
    found
}

pub(super) fn codex_snapshot_reset(snapshot: &Value, now: u64) -> Option<u64> {
    if !snapshot.is_object()
        || !(snapshot["limitId"].is_null() || snapshot["limitId"] == "codex")
        || codex_credits_depleted(snapshot)
    {
        return None;
    }
    let mut reset = None;
    for field in ["primary", "secondary"] {
        let window = &snapshot[field];
        if window.is_null() {
            continue;
        }
        let used = window["usedPercent"].as_f64()?;
        if !(0.0..=100.0).contains(&used) {
            return None;
        }
        if used == 100.0 {
            let at = future(window["resetsAt"].as_u64()?, now)?;
            if reset.is_some_and(|previous| previous != at) {
                return None;
            }
            reset = Some(at);
        }
    }
    reset
}

pub(super) fn codex_credits_depleted(snapshot: &Value) -> bool {
    matches!(
        snapshot["rateLimitReachedType"].as_str(),
        Some("workspace_owner_credits_depleted" | "workspace_member_credits_depleted")
    )
}
