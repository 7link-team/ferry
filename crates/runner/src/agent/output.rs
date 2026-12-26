//! Tool output as shown in a conversation: readable and bounded.

/// Stored output budget per step; the head and tail halves are kept.
pub(crate) const OUTPUT_LIMIT: usize = 16 * 1024;

/// Strips ANSI escapes and keeps the first and last 8 KiB of longer output,
/// cut on character boundaries. Returns the text and whether it was cut.
pub(crate) fn clip_output(raw: &str) -> (String, bool) {
    let plain = strip_ansi(raw);
    if plain.len() <= OUTPUT_LIMIT {
        return (plain, false);
    }
    let half = OUTPUT_LIMIT / 2;
    let mut head = half;
    while !plain.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = plain.len() - half;
    while !plain.is_char_boundary(tail) {
        tail += 1;
    }
    let omitted = tail - head;
    (
        format!(
            "{}\n…[省略 {omitted} 字节]…\n{}",
            &plain[..head],
            &plain[tail..]
        ),
        true,
    )
}

/// Removes CSI (`ESC [ … final`) and OSC (`ESC ] … BEL|ESC \`) sequences and
/// other two-character escapes; terminal colors mean nothing in a chat.
fn strip_ansi(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\x07' || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_output_keeps_head_and_tail_on_char_boundaries() {
        let head = "开始\x1b[31mred\x1b[0m ";
        let body = "中文字符".repeat(4000);
        let raw = format!("{head}{body} 结束");
        let (text, truncated) = clip_output(&raw);
        assert!(truncated);
        assert!(!text.contains('\x1b'));
        assert!(text.starts_with("开始red "));
        assert!(text.ends_with(" 结束"));
        assert!(text.len() <= OUTPUT_LIMIT + 64, "{}", text.len());
        assert!(text.contains("省略"));
    }

    #[test]
    fn clip_output_keeps_both_halves_of_one_long_line() {
        let raw = format!("{}{}", "a".repeat(524288), "z".repeat(524288));
        assert_eq!(
            clip_output(&raw),
            (
                format!(
                    "{}\n…[省略 1032192 字节]…\n{}",
                    "a".repeat(8192),
                    "z".repeat(8192)
                ),
                true
            )
        );
    }

    #[test]
    fn short_output_is_kept_whole_without_escapes() {
        assert_eq!(clip_output("ok\x1b[1m!\x1b[0m\n"), ("ok!\n".into(), false));
    }
}
