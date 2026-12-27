fn main() {
    assert!(
        std::env::var_os("CARGO_FEATURE_TERMINAL_CONVERSATION_TEST").is_none()
            || std::env::var("PROFILE").as_deref() == Ok("debug"),
        "terminal-conversation-test is forbidden in release builds"
    );
    // rust-embed resolves its folder at compile time. A fresh clone has no web
    // build yet, and `vite build` empties the directory, so no tracked
    // placeholder can hold it open.
    let dist = concat!(env!("CARGO_MANIFEST_DIR"), "/../../dist");
    std::fs::create_dir_all(dist).expect("create web asset directory");
    println!("cargo:rerun-if-changed={dist}");
}
