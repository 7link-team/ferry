fn main() {
    assert!(
        std::env::var_os("CARGO_FEATURE_TERMINAL_CONVERSATION_TEST").is_none()
            || std::env::var("PROFILE").as_deref() == Ok("debug"),
        "terminal-conversation-test is forbidden in release builds"
    );
    println!("cargo:rerun-if-env-changed=RUNNER_UPDATE_PUBLIC_KEY");
    println!("cargo:rerun-if-changed=../../desktop/tauri.conf.json");
    let config: serde_json::Value =
        serde_json::from_str(include_str!("../../desktop/tauri.conf.json"))
            .expect("desktop release configuration");
    let key = std::env::var("RUNNER_UPDATE_PUBLIC_KEY").unwrap_or_else(|_| {
        config["plugins"]["updater"]["pubkey"]
            .as_str()
            .expect("release public key")
            .to_owned()
    });
    assert!(
        !key.is_empty() && !key.chars().any(char::is_control),
        "invalid release public key"
    );
    println!("cargo:rustc-env=RUNNER_UPDATE_PUBLIC_KEY={key}");
    let repository = config["plugins"]["release"]["repository"]
        .as_str()
        .expect("release repository");
    assert!(
        repository.split_once('/').is_some_and(|(owner, name)| {
            [owner, name].iter().all(|part| {
                !part.is_empty()
                    && *part != "."
                    && *part != ".."
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            })
        }),
        "invalid release repository"
    );
    println!("cargo:rustc-env=RUNNER_RELEASE_REPOSITORY={repository}");
    println!(
        "cargo:rustc-env=RUNNER_BUILD_TARGET={}",
        std::env::var("TARGET").unwrap()
    );
}
