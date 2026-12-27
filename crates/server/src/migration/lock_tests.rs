//! Published migrations never change: every migration's source is hashed into
//! `crates/server/migration.lock`. A new migration is appended with
//! `FERRY_UPDATE_MIGRATION_LOCK=1 cargo test -p ferry-server migration_lock`;
//! an entry whose hash changed always fails, even while updating.

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

/// A migration file up to its own test module: tests may evolve, schema steps may not.
fn schema_part(text: &str) -> &str {
    match text.find("\n#[cfg(test)]") {
        Some(end) => &text[..=end],
        None => text,
    }
}

/// `impl <Trait> for <name> { ... }` blocks at column 0, through the closing `}` line.
fn blocks<'a>(source: &'a str, header: &str) -> Vec<(String, &'a str)> {
    let mut found = Vec::new();
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        if let Some(rest) = line.strip_prefix(header) {
            let name = rest.trim_end().trim_end_matches('{').trim().to_owned();
            let tail = &source[offset..];
            let end = tail.find("\n}\n").map_or(tail.len(), |end| end + 3);
            found.push((name, &tail[..end]));
        }
        offset += line.len();
    }
    found
}

/// Migration name → hash of the source that defines it.
pub(super) fn current(directory: &Path) -> BTreeMap<String, String> {
    let mut hashes = BTreeMap::new();
    let mut files: Vec<_> = std::fs::read_dir(directory.join("migration"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .collect();
    files.sort();
    for path in files {
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        // Test-only modules hold no migration.
        if stem == "tests" || stem.ends_with("_tests") {
            continue;
        }
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("\r\n", "\n");
        hashes.insert(stem, digest(schema_part(&text)));
    }
    let inline = std::fs::read_to_string(directory.join("migration.rs"))
        .unwrap()
        .replace("\r\n", "\n");
    let names: BTreeMap<_, _> = blocks(&inline, "impl MigrationName for ")
        .into_iter()
        .collect();
    for (name, body) in blocks(&inline, "impl MigrationTrait for ") {
        // The name decides whether a database runs it again, so it is locked too.
        let label = names.get(&name).copied().unwrap_or_default();
        hashes.insert(name, digest(&format!("{label}{body}")));
    }
    hashes
}

/// What is wrong with `locked` against `actual`: changed or missing entries, and new ones.
pub(super) fn compare(
    locked: &BTreeMap<String, String>,
    actual: &BTreeMap<String, String>,
) -> (Vec<String>, Vec<String>) {
    let mut broken = Vec::new();
    for (name, hash) in locked {
        match actual.get(name) {
            Some(now) if now == hash => {}
            Some(_) => broken.push(format!("{name}: published migration was modified")),
            None => broken.push(format!(
                "{name}: published migration was removed or renamed"
            )),
        }
    }
    let added = actual
        .iter()
        .filter(|(name, _)| !locked.contains_key(*name))
        .map(|(name, hash)| format!("  \"{name}\": \"{hash}\","))
        .collect();
    (broken, added)
}

#[test]
fn migration_lock_matches_published_migrations() {
    let directory = root().join("src");
    let lock = root().join("migration.lock");
    let locked: BTreeMap<String, String> = std::fs::read_to_string(&lock)
        .ok()
        .map(|text| serde_json::from_str(&text).expect("migration.lock is not valid JSON"))
        .unwrap_or_default();
    let actual = current(&directory);
    let (broken, added) = compare(&locked, &actual);
    assert!(
        broken.is_empty(),
        "Published migrations must never change; add a new migration instead:\n{}",
        broken.join("\n")
    );
    if added.is_empty() {
        return;
    }
    if std::env::var_os("FERRY_UPDATE_MIGRATION_LOCK").is_some_and(|v| v == "1") {
        // Only appends reach here: every locked entry matched above.
        let mut text = serde_json::to_string_pretty(&actual).unwrap();
        text.push('\n');
        std::fs::write(&lock, text).unwrap();
        return;
    }
    panic!(
        "New migrations are not in crates/server/migration.lock. Run once with \
         FERRY_UPDATE_MIGRATION_LOCK=1, or append:\n{}",
        added.join("\n")
    );
}

#[test]
fn worktrees_wg1_migration_lock_covers_recycle_checks() {
    let source = schema_part(include_str!("conversation_worktrees.rs"));
    for literal in [
        "'recycling'",
        "'recycled'",
        "'restoring'",
        "'purging'",
        "'recycle'",
        "'restore'",
        "'purge'",
    ] {
        assert!(source.contains(literal));
        let locked = BTreeMap::from([("conversation_worktrees".into(), digest(source))]);
        let changed = BTreeMap::from([(
            "conversation_worktrees".into(),
            digest(&source.replace(literal, "")),
        )]);
        let (broken, added) = compare(&locked, &changed);
        assert_eq!(broken.len(), 1);
        assert!(added.is_empty());
    }
}

#[test]
fn lock_detects_changes_removals_and_additions() {
    let source = "impl MigrationName for A {\n    fn name(&self) -> &str {\n        \"a_v1\"\n    }\n}\n#[async_trait::async_trait]\nimpl MigrationTrait for A {\n    async fn up() {}\n}\n";
    let blocks_found = blocks(source, "impl MigrationTrait for ");
    assert_eq!(blocks_found.len(), 1);
    assert_eq!(blocks_found[0].0, "A");
    assert!(blocks_found[0].1.ends_with("}\n") && !blocks_found[0].1.contains("a_v1"));
    assert_eq!(schema_part("up\n#[cfg(test)]\nmod tests {}\n"), "up\n");
    let locked = BTreeMap::from([
        ("a".to_owned(), "1".to_owned()),
        ("b".to_owned(), "2".to_owned()),
    ]);
    let actual = BTreeMap::from([
        ("a".to_owned(), "9".to_owned()),
        ("c".to_owned(), "3".to_owned()),
    ]);
    let (broken, added) = compare(&locked, &actual);
    assert_eq!(broken.len(), 2);
    assert!(broken[0].contains("modified") && broken[1].contains("removed"));
    assert_eq!(added, ["  \"c\": \"3\","]);
}
