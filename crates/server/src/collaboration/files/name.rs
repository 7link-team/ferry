//! Names every desktop system can hold: NFC, at most 255 UTF-8 bytes and
//! UTF-16 units, no control characters or `/\:*?"<>|`, no trailing dot or
//! space and no reserved Windows device name. Siblings compare by case-folded
//! key, so `Report.txt` and `report.TXT` collide.
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

/// The display name and its collision key, or `None` when not portable.
pub(crate) fn portable(input: &str) -> Option<(String, String)> {
    let name: String = input.nfc().collect();
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.ends_with('.')
        || name.ends_with(' ')
        || name.len() > 255
        || name.encode_utf16().count() > 255
        || name
            .chars()
            .any(|c| c.is_control() || r#"/\:*?"<>|"#.contains(c))
    {
        return None;
    }
    let base = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_uppercase();
    if ["CON", "PRN", "AUX", "NUL", "CLOCK$", "CONIN$", "CONOUT$"].contains(&base.as_str()) {
        return None;
    }
    let chars: Vec<char> = base.chars().collect();
    if chars.len() == 4
        && (base.starts_with("COM") || base.starts_with("LPT"))
        && "123456789¹²³".contains(chars[3])
    {
        return None;
    }
    let key = key(&name);
    Some((name, key))
}

/// Case-folded NFC, hashed so the index stays short for long names.
pub(crate) fn key(name: &str) -> String {
    let folded: String = caseless::default_case_fold_str(name).nfc().collect();
    hex::encode(Sha256::digest(folded.as_bytes()))
}

/// The lowercased last extension of a file name (`""` for none).
pub(crate) fn extension(name: &str) -> String {
    match name.rfind('.') {
        Some(at) if at > 0 => name[at + 1..].to_lowercase(),
        Some(0) if name.len() > 1 => name[1..].to_lowercase(),
        _ => String::new(),
    }
}

/// `stem (n).ext` for the n-th free try, the stem trimmed to fit 255 bytes.
pub(crate) fn numbered(name: &str, file: bool, n: usize) -> String {
    let ext = if file {
        match name.rfind('.') {
            Some(at) => &name[at..],
            None => "",
        }
    } else {
        ""
    };
    let suffix = format!(" ({n}){ext}");
    let mut stem = &name[..name.len() - ext.len()];
    while stem.len() + suffix.len() > 255 && !stem.is_empty() {
        let last = stem.chars().next_back().map_or(0, char::len_utf8);
        stem = &stem[..stem.len() - last];
    }
    format!("{stem}{suffix}")
}

/// A best-effort portable name for files that came from elsewhere
/// (conversation uploads, attachments): invalid characters become `_`.
pub(crate) fn sanitized(input: &str) -> String {
    let mut name: String = input
        .nfc()
        .map(|c| {
            if c.is_control() || r#"/\:*?"<>|"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    while name.len() > 255 {
        name.pop();
    }
    let trimmed = name.trim_end_matches(['.', ' ']).to_owned();
    if portable(&trimmed).is_some() {
        trimmed
    } else {
        format!("_{trimmed}")
            .chars()
            .take(200)
            .collect::<String>()
            .trim_end_matches(['.', ' '])
            .to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_names() {
        for bad in [
            "", ".", "..", "a.", "a ", "a/b", r"a\b", "a:b", "a*b", "a?b", "a\"b", "a<b",
            "a>b", "a|b", "a\u{1}b", "CON", "con.txt", "Nul ", "COM1", "lpt9.log", "COM²",
            "CLOCK$", "conin$.x",
        ] {
            assert!(portable(bad).is_none(), "{bad:?}");
        }
        assert!(portable(&"a".repeat(256)).is_none());
        assert!(portable(&"a".repeat(255)).is_some());
        for good in ["COM0", "COM10", "console", "a b.txt", ".env", "报告.docx"] {
            assert!(portable(good).is_some(), "{good:?}");
        }
        // NFC: decomposed é equals composed é.
        let (name, k) = portable("e\u{301}.txt").unwrap();
        assert_eq!(name, "\u{e9}.txt");
        assert_eq!(k, portable("\u{c9}.TXT").unwrap().1);
        assert_eq!(key("Straße"), key("STRASSE"));
        assert_ne!(key("a"), key("b"));
    }

    #[test]
    fn extensions_and_numbering() {
        assert_eq!(extension("a.TXT"), "txt");
        assert_eq!(extension("a.tar.gz"), "gz");
        assert_eq!(extension("noext"), "");
        assert_eq!(extension(".env"), "env");
        assert_eq!(numbered("a.txt", true, 1), "a (1).txt");
        assert_eq!(numbered("dir.v2", false, 3), "dir.v2 (3)");
        assert_eq!(numbered("noext", true, 2), "noext (2)");
        let long = format!("{}.txt", "长".repeat(84));
        let n = numbered(&long, true, 12);
        assert!(n.len() <= 255 && n.ends_with(" (12).txt"));
        assert_eq!(sanitized("a/b:c."), "a_b_c");
        assert_eq!(sanitized("CON"), "_CON");
    }
}
