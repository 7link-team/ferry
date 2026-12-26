pub(crate) mod access;
pub(crate) mod alerts;
pub(crate) mod center;
pub(crate) mod channel;
pub(crate) mod devices;
pub(crate) mod events;
pub(crate) mod inbox;
pub(crate) mod outbox;
pub(crate) mod preferences;
pub(crate) mod providers;
pub(crate) mod records;
pub(crate) mod settings;
pub(crate) mod sms;
pub(crate) mod webhook;
pub(crate) mod worker;

// Leave room for predicates and update values even on SQLite's 999-bind builds.
pub(crate) const ID_BATCH: usize = 500;

#[test]
fn subscription_bits_are_stable() {
    assert_eq!(category_bit("approval"), Some(1));
    assert_eq!(category_bit("alert"), Some(64));
    assert_eq!(category_bit("alert_firing"), None);
    assert_eq!(kind_bit("alert_recovered"), Some(64));
    assert_eq!(kind_bit("alert"), None);
}

pub(crate) const CATEGORIES: [&str; 7] = [
    "approval",
    "question",
    "conversation",
    "pipeline_failure",
    "pipeline_approval",
    "workflow_failure",
    "alert",
];
pub(crate) fn category_bit(name: &str) -> Option<i32> {
    CATEGORIES.iter().position(|c| *c == name).map(|i| 1 << i)
}
pub(crate) fn kind_bit(kind: &str) -> Option<i32> {
    match kind {
        "alert_firing" | "alert_recovered" => Some(64),
        "alert" => None,
        k => category_bit(k),
    }
}

// Do not construct a JsonRejection: its diagnostic can contain submitted values.
pub(crate) struct Sensitive<T, const PLATFORM_SETTINGS: bool = false>(pub T);
impl<S: Send + Sync, T: serde::de::DeserializeOwned, const PLATFORM_SETTINGS: bool>
    axum::extract::FromRequest<S> for Sensitive<T, PLATFORM_SETTINGS>
{
    type Rejection = crate::error::ApiError;
    async fn from_request(req: axum::extract::Request, state: &S) -> crate::error::Result<Self> {
        use axum::http::StatusCode;
        let reject = |status, key| {
            if PLATFORM_SETTINGS {
                crate::error::ApiError::localized(status, crate::i18n::Message::new(key))
            } else {
                settings::invalid()
            }
        };
        if !req
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            .is_some_and(|v| {
                if PLATFORM_SETTINGS {
                    return v.parse::<mime_guess::Mime>().is_ok_and(|mime| {
                        mime.type_() == "application"
                            && (mime.subtype() == "json"
                                || mime.suffix().is_some_and(|s| s == "json"))
                    });
                }
                v.split(';').next().is_some_and(|m| {
                    let m = m.trim().to_ascii_lowercase();
                    m == "application/json"
                        || (m.starts_with("application/") && m.ends_with("+json"))
                })
            })
        {
            return Err(reject(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "request.jsonContentType",
            ));
        }
        let bytes = <bytes::Bytes as axum::extract::FromRequest<S>>::from_request(req, state)
            .await
            .map_err(|err| reject(err.status(), "request.body"))?;
        let object = bytes.trim_ascii_start().starts_with(b"{");
        if !PLATFORM_SETTINGS && !object {
            return Err(settings::invalid());
        }
        let value = serde_json::from_slice(&bytes).map_err(|err| {
            if !PLATFORM_SETTINGS {
                return settings::invalid();
            }
            // Match error::Json for legacy requests without ever formatting
            // the decoder diagnostic. Inspect only failed data, never use a
            // second parse to accept a patch or discard duplicate fields.
            if err.is_data() {
                if serde_json::from_slice::<serde_json::Value>(&bytes)
                    .is_ok_and(|v| v.get("push").is_some())
                {
                    return settings::invalid();
                }
                reject(StatusCode::UNPROCESSABLE_ENTITY, "request.jsonData")
            } else {
                reject(StatusCode::BAD_REQUEST, "request.jsonSyntax")
            }
        })?;
        if !object {
            return Err(reject(StatusCode::UNPROCESSABLE_ENTITY, "request.jsonData"));
        }
        Ok(Self(value))
    }
}
