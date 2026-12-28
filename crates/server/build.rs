fn main() {
    assert!(
        std::env::var_os("CARGO_FEATURE_TERMINAL_CONVERSATION_TEST").is_none()
            || std::env::var("PROFILE").as_deref() == Ok("debug"),
        "terminal-conversation-test is forbidden in release builds"
    );
    // The MSVC default reserves 1 MiB. Debug startup polls nested schema,
    // storage and cluster futures on the executable's entry thread.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bin=ferry-server=/STACK:8388608");
    }
    // rust-embed resolves its folder at compile time. A fresh clone has no web
    // build yet, and `vite build` empties the directory, so no tracked
    // placeholder can hold it open.
    let dist = concat!(env!("CARGO_MANIFEST_DIR"), "/../../dist");
    std::fs::create_dir_all(dist).expect("create web asset directory");
    println!("cargo:rerun-if-changed={dist}");
}
