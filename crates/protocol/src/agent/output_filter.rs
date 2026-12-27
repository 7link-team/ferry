fn short_escape(ch: char) -> Option<&'static str> {
    Some(match ch {
        '\\' => "\\\\",
        '/' => "\\/",
        '"' => "\\\"",
        '\n' => "\\n",
        '\r' => "\\r",
        '\t' => "\\t",
        '\x08' => "\\b",
        '\x0c' => "\\f",
        _ => return None,
    })
}

fn unicode_escape(ch: char) -> String {
    ch.encode_utf16(&mut [0; 2])
        .iter()
        .map(|unit| format!("\\u{unit:04x}"))
        .collect()
}

// Match raw or JSON-escaped text without decoding/re-encoding unrelated bytes.
// Return the longest complete spelling and whether more input could extend it.
fn secret_start(text: &str, secret: &str) -> (usize, bool) {
    match_secret(text, secret, false)
}

fn skip_fold(text: &str) -> &str {
    text.strip_prefix("\r\n")
        .or_else(|| text.strip_prefix(['\n', '\r']))
        .unwrap_or(text)
}

fn folded_raw(text: &str, secret: &str) -> (usize, bool) {
    let mut rest = text;
    for (index, ch) in secret.chars().enumerate() {
        if index != 0 && !matches!(ch, '\r' | '\n') {
            rest = skip_fold(rest);
        }
        if rest.is_empty() {
            return (0, true);
        }
        let Some(next) = rest.strip_prefix(ch) else {
            return (0, rest == "\r" && index != 0);
        };
        rest = next;
    }
    (text.len() - rest.len(), false)
}

fn match_secret(text: &str, secret: &str, folds: bool) -> (usize, bool) {
    let (folded, folded_partial) = if folds {
        folded_raw(text, secret)
    } else {
        (0, false)
    };
    let raw = if text.starts_with(secret) {
        secret.len()
    } else {
        folded
    };
    let partial = folded_partial || (secret.len() > text.len() && secret.starts_with(text));
    let mut rest = text;
    for (index, ch) in secret.chars().enumerate() {
        if folds && index != 0 && !matches!(ch, '\r' | '\n') {
            rest = skip_fold(rest);
        }
        if rest.is_empty() || rest == "\\" {
            return (raw, true);
        }
        if rest.starts_with("\\u") {
            let escape = unicode_escape(ch);
            let n = escape.len().min(rest.len());
            if !rest.as_bytes()[..n].eq_ignore_ascii_case(&escape.as_bytes()[..n]) {
                return (raw, partial);
            }
            rest = &rest[n..];
            if n < escape.len() {
                return (raw, true);
            }
        } else if rest.starts_with('\\') {
            let Some(next) = short_escape(ch).and_then(|s| rest.strip_prefix(s)) else {
                return (raw, partial);
            };
            rest = next;
        } else if let Some(next) = rest.strip_prefix(ch) {
            rest = next;
        } else {
            return (raw, partial);
        }
    }
    (raw.max(text.len() - rest.len()), partial)
}

// The first visible byte can even be inside an escape or a surrogate pair.
fn tail_match(text: &str, secret: &str) -> usize {
    let mut longest = 0;
    for (at, ch) in secret.char_indices() {
        longest = longest.max(secret_start(text, &secret[at..]).0);
        let after = &secret[at + ch.len_utf8()..];
        let unicode = unicode_escape(ch);
        for escape in short_escape(ch).into_iter().chain([unicode.as_str()]) {
            for cut in 1..escape.len() {
                let suffix = &escape[cut..];
                let Some(prefix) = text.get(..suffix.len()) else {
                    continue;
                };
                if prefix == suffix || (escape == unicode && prefix.eq_ignore_ascii_case(suffix)) {
                    let n = secret_start(&text[suffix.len()..], after).0;
                    if n > 0 || after.is_empty() {
                        longest = longest.max(suffix.len() + n);
                    }
                }
            }
        }
    }
    longest
}

pub enum Boundary {
    Head,
    Tail,
    Stream,
    End,
    Live,
    LiveEnd,
    /// Complete text whose line breaks must survive, so that a review keeps its line numbers.
    Public,
}

pub fn redact_text(text: &str, secrets: &[&str], boundary: Boundary) -> (String, usize) {
    if secrets.iter().all(|secret| secret.is_empty()) {
        return (text.to_owned(), text.len());
    }
    let mut out = String::with_capacity(text.len());
    let mut hidden = 0;
    let mut mask_start = (0, 0);
    for (at, ch) in text.char_indices() {
        let rest = &text[at..];
        let mut matched = 0;
        for &secret in secrets {
            if secret.is_empty() {
                continue;
            }
            if at == 0 && matches!(boundary, Boundary::Tail) {
                matched = matched.max(tail_match(rest, secret));
            }
            if ch != '\\' && !secret.starts_with(ch) {
                continue;
            }
            let folded = matches!(boundary, Boundary::Live | Boundary::LiveEnd);
            let (len, partial) = match_secret(rest, secret, folded);
            if partial {
                match boundary {
                    Boundary::Live if at < hidden => {
                        out.truncate(mask_start.1);
                        return (out, mask_start.0);
                    }
                    Boundary::Stream | Boundary::Live if at >= hidden => return (out, at),
                    Boundary::LiveEnd => matched = rest.len(),
                    Boundary::Head => matched = rest.len(),
                    _ => (),
                }
            }
            matched = matched.max(len);
        }
        // Scan inside a match too: another secret can overlap its end.
        if matches!(boundary, Boundary::Public) && matches!(ch, '\r' | '\n') {
            out.push(ch);
        } else if at >= hidden {
            if matched > 0 {
                mask_start = (at, out.len());
            }
            out.push(if matched > 0 { '…' } else { ch });
        }
        hidden = hidden.max(at + matched);
    }
    (out, text.len())
}

pub fn filter_text(pending: &mut String, secrets: &[&str], end: bool) -> String {
    let boundary = if end { Boundary::End } else { Boundary::Stream };
    let (out, consumed) = redact_text(pending, secrets, boundary);
    pending.drain(..consumed);
    out
}

/// Release text only once a split path, escape or terminal fold can be decided.
pub fn filter_output(pending: &mut String, secrets: &[&str], end: bool) -> String {
    let boundary = if end {
        Boundary::LiveEnd
    } else {
        Boundary::Live
    };
    let (out, consumed) = redact_text(pending, secrets, boundary);
    pending.drain(..consumed);
    out
}
