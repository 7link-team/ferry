use std::sync::OnceLock;

pub(crate) fn text(key: &str) -> &'static str {
    static MESSAGES: OnceLock<serde_json::Value> = OnceLock::new();
    let messages = MESSAGES.get_or_init(|| {
        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|key| std::env::var(key).ok().filter(|value| !value.is_empty()))
            .unwrap_or_default();
        let source = if locale.starts_with("zh_TW") || locale.starts_with("zh-TW") {
            include_str!("../../../server/src/i18n/deployment-zh-TW.json")
        } else if locale.starts_with("en") {
            include_str!("../../../server/src/i18n/deployment-en-US.json")
        } else if locale.starts_with("ms") {
            include_str!("../../../server/src/i18n/deployment-ms-MY.json")
        } else if locale.starts_with("ja") {
            include_str!("../../../server/src/i18n/deployment-ja-JP.json")
        } else if locale.starts_with("ko") {
            include_str!("../../../server/src/i18n/deployment-ko-KR.json")
        } else {
            include_str!("../../../server/src/i18n/deployment-zh-CN.json")
        };
        serde_json::from_str(source).expect("deployment messages")
    });
    messages[format!("deployment.{key}")]
        .as_str()
        .unwrap_or("Missing cluster message")
}
