use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

tokio::task_local! {
    static PROTECTED_MUTATION: ();
}

pub(crate) async fn protected_mutation<T>(run: impl Future<Output = T>) -> T {
    PROTECTED_MUTATION.scope((), run).await
}

pub(crate) fn database_outcome_unknown(error: &sea_orm::DbErr) -> Option<ApiError> {
    (PROTECTED_MUTATION.try_with(|()| ()).is_ok() && !crate::lock::definite(error)).then(|| {
        ApiError::localized(
            StatusCode::INTERNAL_SERVER_ERROR,
            crate::i18n::Message::new("error.databaseOutcomeUnknown"),
        )
    })
}

/// Framework extraction errors retain their HTTP status and raw diagnostics.
/// Only the application-facing summary is translated.
#[derive(Debug)]
pub struct ExtractionError {
    status: StatusCode,
    key: &'static str,
    detail: String,
}

impl IntoResponse for ExtractionError {
    fn into_response(self) -> Response {
        (
            self.status,
            axum::Json(json!({
                "error": crate::i18n::message(self.key), "detail": self.detail,
            })),
        )
            .into_response()
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Json<T>(pub T);

impl<T: serde::Serialize> IntoResponse for Json<T> {
    fn into_response(self) -> Response {
        axum::Json(self.0).into_response()
    }
}

impl<S: Send + Sync, T: serde::de::DeserializeOwned> axum::extract::FromRequest<S> for Json<T> {
    type Rejection = ExtractionError;
    async fn from_request(
        request: axum::extract::Request,
        state: &S,
    ) -> std::result::Result<Self, Self::Rejection> {
        axum::Json::<T>::from_request(request, state)
            .await
            .map(|value| Self(value.0))
            .map_err(|error| {
                use axum::extract::rejection::JsonRejection;
                let key = match &error {
                    JsonRejection::JsonDataError(_) => "request.jsonData",
                    JsonRejection::JsonSyntaxError(_) => "request.jsonSyntax",
                    JsonRejection::MissingJsonContentType(_) => "request.jsonContentType",
                    _ => "request.body",
                };
                ExtractionError {
                    status: error.status(),
                    key,
                    detail: error.body_text(),
                }
            })
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Query<T>(pub T);

impl<S: Send + Sync, T: serde::de::DeserializeOwned> axum::extract::FromRequestParts<S>
    for Query<T>
{
    type Rejection = ExtractionError;
    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> std::result::Result<Self, Self::Rejection> {
        axum::extract::Query::<T>::from_request_parts(parts, state)
            .await
            .map(|value| Self(value.0))
            .map_err(|error| ExtractionError {
                status: error.status(),
                key: "request.query",
                detail: error.body_text(),
            })
    }
}

#[derive(Debug, Clone)]
pub struct Path<T>(pub T);

impl<S: Send + Sync, T: serde::de::DeserializeOwned + Send> axum::extract::FromRequestParts<S>
    for Path<T>
{
    type Rejection = ExtractionError;
    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> std::result::Result<Self, Self::Rejection> {
        axum::extract::Path::<T>::from_request_parts(parts, state)
            .await
            .map(|value| Self(value.0))
            .map_err(|error| ExtractionError {
                status: error.status(),
                key: "request.path",
                detail: error.body_text(),
            })
    }
}

#[derive(Debug)]
pub struct ApiError(pub StatusCode, pub String, pub Option<crate::i18n::Message>);
pub type Result<T> = std::result::Result<T, ApiError>;

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}
impl std::error::Error for ApiError {}

impl ApiError {
    /// Canonical English remains available to logs and legacy display callers;
    /// the identity is retained for localization at response and storage boundaries.
    pub fn localized(status: StatusCode, message: crate::i18n::Message) -> Self {
        Self(
            status,
            crate::i18n::render(crate::i18n::Locale::EnUs, &message),
            Some(message),
        )
    }
    pub fn raw(status: StatusCode, detail: String) -> Self {
        Self(status, detail, None)
    }
    pub fn render(&self, locale: crate::i18n::Locale) -> String {
        self.2
            .as_ref()
            .map(|message| crate::i18n::render(locale, message))
            .unwrap_or_else(|| self.1.clone())
    }
    /// Use only at an application-error storage boundary, never for user data.
    pub fn stored(&self) -> String {
        self.2
            .as_ref()
            .map(crate::i18n::store_message)
            .unwrap_or_else(|| crate::i18n::store_raw(&self.1))
    }
    pub fn bad(message: impl Into<String>) -> Self {
        Self::raw(StatusCode::BAD_REQUEST, message.into())
    }
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::raw(StatusCode::CONFLICT, message.into())
    }
    pub fn unauthorized() -> Self {
        Self::localized(
            StatusCode::UNAUTHORIZED,
            crate::i18n::Message::new("error.unauthorized"),
        )
    }
    pub fn forbidden() -> Self {
        Self::localized(
            StatusCode::FORBIDDEN,
            crate::i18n::Message::new("error.forbidden"),
        )
    }
    pub fn missing() -> Self {
        Self::localized(
            StatusCode::NOT_FOUND,
            crate::i18n::Message::new("error.missing"),
        )
    }
}

/// A "can't happen" internal fault (broken invariant, undecodable stored data).
/// The full context and source location go to the server log under a short
/// incident id; users only see a generic message carrying that id.
#[track_caller]
pub fn internal_fault(context: impl std::fmt::Display) -> ApiError {
    let id = uuid::Uuid::new_v4().simple().to_string()[..8].to_ascii_uppercase();
    let location = std::panic::Location::caller();
    tracing::error!(incident = %id, %location, %context, "internal fault");
    ApiError::localized(
        StatusCode::INTERNAL_SERVER_ERROR,
        crate::i18n::Message::new("error.internalFault").with("id", id),
    )
}

/// Removes query strings and credentials from URLs inside an error text, so a
/// logged cause never carries a webhook key or token.
pub fn redact_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("://") {
        let scheme_start = rest[..start]
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.'))
            .map_or(0, |i| i + 1);
        out.push_str(&rest[..scheme_start]);
        let url_end = rest[start..]
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | '"' | '\'' | '>' | ','))
            .map_or(rest.len(), |i| start + i);
        let url = &rest[scheme_start..url_end];
        let url = url.split(['?', '#']).next().unwrap_or(url);
        // user:password@host
        match url.find("://").and_then(|i| {
            let authority = &url[i + 3..];
            let end = authority.find('/').unwrap_or(authority.len());
            authority[..end]
                .rfind('@')
                .map(|at| (i + 3, i + 3 + at + 1))
        }) {
            Some((from, to)) => {
                out.push_str(&url[..from]);
                out.push_str(&url[to..]);
            }
            None => out.push_str(url),
        }
        rest = &rest[url_end..];
    }
    out.push_str(rest);
    out
}

/// Logs why an operation failed before a user-facing message replaces the cause.
pub trait LogCause {
    fn log_cause(self, context: &'static str) -> Self;
}
impl<T, E: std::fmt::Display> LogCause for std::result::Result<T, E> {
    #[track_caller]
    fn log_cause(self, context: &'static str) -> Self {
        if let Err(error) = &self {
            let location = std::panic::Location::caller();
            let cause = redact_urls(&format!("{error:#}"));
            tracing::warn!(%location, context, %cause, "operation failed");
        }
        self
    }
}

// Public wire values are independent of the localization keys. Keep the
// published list in docs/design/mobile-inbox-api.md in sync.
fn public_code(key: &str) -> Option<&'static str> {
    Some(match key {
        "error.unauthorized" => "unauthorized",
        "error.forbidden" => "forbidden",
        "error.missing" => "not_found",
        "error.databaseOutcomeUnknown" => "outcome_unknown",
        "conversations.staleDecision" => "approval_expired",
        "conversations.questionAnswered" => "question_answered",
        "conversations.busy" => "conversation_busy",
        "conversations.archived" => "conversation_archived",
        "conversations.changed" => "content_mismatch",
        "runner.clusterUnavailable" | "storage.unavailable" => "service_unavailable",
        _ => return None,
    })
}

/// The reason of a worktree refusal, for clients that explain it themselves.
fn execution_code(key: &str) -> Option<&str> {
    key.strip_prefix("conversationExecution.").filter(|code| {
        matches!(
            *code,
            "notRepo"
                | "bare"
                | "empty"
                | "missing"
                | "noGit"
                | "unsafe"
                | "occupied"
                | "cross_volume"
                | "diverged"
                | "protected"
                | "unsupported"
                | "identity"
                | "busy"
                | "failed"
                | "orphan"
                | "prepare"
                | "recovering"
        )
    })
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let detail = self.render(crate::i18n::current_locale());
        let identity = self.2.clone();
        let mut response = (self.0, Json(json!({"error": detail}))).into_response();
        // Internal callers can classify failures without matching translated copy.
        // Extensions are not serialized: the public error body remains unchanged.
        if let Some(message) = identity {
            let code = public_code(&message.key).or_else(|| execution_code(&message.key));
            if let Some(code) = code
                && let Ok(header) = axum::http::HeaderValue::from_str(code)
            {
                response.headers_mut().insert("x-error-code", header);
            }
            response.extensions_mut().insert(message);
        }
        response
    }
}

impl From<sea_orm::DbErr> for ApiError {
    fn from(error: sea_orm::DbErr) -> Self {
        tracing::error!(%error, "database operation failed");
        database_outcome_unknown(&error).unwrap_or_else(|| {
            Self::localized(
                StatusCode::INTERNAL_SERVER_ERROR,
                crate::i18n::Message::new("error.database"),
            )
        })
    }
}

impl From<std::io::Error> for ApiError {
    fn from(error: std::io::Error) -> Self {
        tracing::error!(%error, "file operation failed");
        Self::localized(
            StatusCode::INTERNAL_SERVER_ERROR,
            crate::i18n::Message::new("error.file"),
        )
    }
}

#[cfg(test)]
mod extraction_tests {
    use super::*;
    use axum::{
        Router,
        extract::DefaultBodyLimit,
        middleware,
        routing::{get, post},
    };
    use serde::Deserialize;

    #[tokio::test]
    async fn lost_connection_marks_a_protected_mutation_unknown() {
        let lost = || sea_orm::DbErr::Conn(sea_orm::RuntimeErr::Internal("lost".into()));
        let ordinary = ApiError::from(lost()).into_response();
        assert!(!ordinary.headers().contains_key("x-error-code"));
        let protected = protected_mutation(async { ApiError::from(lost()).into_response() }).await;
        assert_eq!(protected.headers()["x-error-code"], "outcome_unknown");
    }

    #[tokio::test]
    async fn public_error_codes_are_allowlisted_and_preserve_body() {
        use crate::i18n::Message;
        for (error, code) in [
            (ApiError::unauthorized(), "unauthorized"),
            (ApiError::forbidden(), "forbidden"),
            (ApiError::missing(), "not_found"),
            (crate::cluster::unavailable(), "service_unavailable"),
            (
                crate::artifact_store::storage_unavailable(),
                "service_unavailable",
            ),
            (
                ApiError::localized(
                    StatusCode::CONFLICT,
                    Message::new("conversations.staleDecision"),
                ),
                "approval_expired",
            ),
            (
                ApiError::localized(
                    StatusCode::CONFLICT,
                    Message::new("conversations.questionAnswered"),
                ),
                "question_answered",
            ),
            (
                ApiError::localized(StatusCode::CONFLICT, Message::new("conversations.busy")),
                "conversation_busy",
            ),
            (
                ApiError::localized(StatusCode::CONFLICT, Message::new("conversations.archived")),
                "conversation_archived",
            ),
            (
                ApiError::localized(StatusCode::CONFLICT, Message::new("conversations.changed")),
                "content_mismatch",
            ),
        ] {
            let expected = json!({"error": error.render(crate::i18n::current_locale())});
            let response = error.into_response();
            assert_eq!(response.headers()["x-error-code"], code);
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            assert_eq!(bytes.as_ref(), expected.to_string().as_bytes());
        }
        for response in [
            ApiError::conflict("conversations.busy").into_response(),
            ApiError::localized(
                StatusCode::CONFLICT,
                Message::new("conversations.questionPending"),
            )
            .into_response(),
            ExtractionError {
                status: StatusCode::BAD_REQUEST,
                key: "request.path",
                detail: String::new(),
            }
            .into_response(),
        ] {
            assert!(!response.headers().contains_key("x-error-code"));
        }
    }

    #[tokio::test]
    async fn localized_error_identity_stays_internal_without_changing_the_http_body() {
        let error = crate::artifact_store::storage_unavailable();
        let expected = error.render(crate::i18n::current_locale());
        let response = error.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response
                .extensions()
                .get::<crate::i18n::Message>()
                .map(|message| message.key.as_str()),
            Some("storage.unavailable")
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            json!({"error":expected})
        );
    }

    #[tokio::test]
    async fn typed_extraction_rejections_keep_status_and_diagnostics_in_all_six_languages() {
        #[derive(Deserialize)]
        struct Input {
            count: u32,
            text: String,
        }
        #[derive(Deserialize)]
        struct Page {
            page: u32,
        }
        let app = Router::new()
            .route(
                "/body",
                post(|Json(input): Json<Input>| async move {
                    Json(json!({"count":input.count,"text":input.text}))
                }),
            )
            .route(
                "/query",
                get(|Query(page): Query<Page>| async move { Json(json!({"page":page.page})) }),
            )
            .route(
                "/path/{id}",
                get(|Path(id): Path<crate::snowflake::Id>| async move { Json(json!({"id":id})) }),
            )
            .layer(DefaultBodyLimit::max(128))
            .layer(middleware::from_fn(crate::i18n::middleware));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();
        let mut diagnostics = std::collections::BTreeMap::new();
        for locale in crate::i18n::Locale::ALL {
            for (label, method, path, body, content_type, status, key) in [
                (
                    "syntax",
                    reqwest::Method::POST,
                    "/body",
                    "{",
                    Some("application/json"),
                    StatusCode::BAD_REQUEST,
                    "request.jsonSyntax",
                ),
                (
                    "missing",
                    reqwest::Method::POST,
                    "/body",
                    "{}",
                    Some("application/json"),
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "request.jsonData",
                ),
                (
                    "type",
                    reqwest::Method::POST,
                    "/body",
                    r#"{"count":"invalid","text":"raw"}"#,
                    Some("application/json"),
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "request.jsonData",
                ),
                (
                    "content-type",
                    reqwest::Method::POST,
                    "/body",
                    "{}",
                    Some("text/plain"),
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "request.jsonContentType",
                ),
                (
                    "missing-content-type",
                    reqwest::Method::POST,
                    "/body",
                    "{}",
                    None,
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "request.jsonContentType",
                ),
                (
                    "size",
                    reqwest::Method::POST,
                    "/body",
                    &"x".repeat(129),
                    Some("application/json"),
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "request.body",
                ),
                (
                    "path",
                    reqwest::Method::GET,
                    "/path/not-an-id",
                    "",
                    None,
                    StatusCode::BAD_REQUEST,
                    "request.path",
                ),
                (
                    "query",
                    reqwest::Method::GET,
                    "/query?page=invalid",
                    "",
                    None,
                    StatusCode::BAD_REQUEST,
                    "request.query",
                ),
                (
                    "missing-query",
                    reqwest::Method::GET,
                    "/query",
                    "",
                    None,
                    StatusCode::BAD_REQUEST,
                    "request.query",
                ),
            ] {
                let mut request = client
                    .request(method, format!("{url}{path}"))
                    .header("Accept-Language", locale.tag());
                if !body.is_empty() {
                    request = request.body(body.to_owned());
                }
                if let Some(content_type) = content_type {
                    request = request.header("Content-Type", content_type);
                }
                let response = request.send().await.unwrap();
                assert_eq!(response.status(), status, "{} {label}", locale.tag());
                assert_eq!(response.headers()["Content-Language"], locale.tag());
                assert_eq!(response.headers()["Content-Type"], "application/json");
                let value: serde_json::Value = response.json().await.unwrap();
                assert_eq!(
                    value["error"],
                    crate::i18n::render(locale, &crate::i18n::Message::new(key))
                );
                let detail = value["detail"].as_str().unwrap();
                assert!(!detail.is_empty());
                if locale == crate::i18n::Locale::EnUs {
                    diagnostics.insert(label, detail.to_owned());
                } else {
                    assert_eq!(
                        detail, diagnostics[label],
                        "framework diagnostics are literal"
                    );
                }
            }
            let literal = "用户原文 {request.path}";
            let response = client
                .post(format!("{url}/body"))
                .header("Accept-Language", locale.tag())
                .json(&json!({"count":7,"text":literal}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.json::<serde_json::Value>().await.unwrap(),
                json!({"count":7,"text":literal})
            );
            let response = client
                .get(format!("{url}/path/7"))
                .header("Accept-Language", locale.tag())
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.json::<serde_json::Value>().await.unwrap(),
                json!({"id":"7"})
            );
        }
        server.abort();
    }
}

#[cfg(test)]
mod redaction_tests {
    #[test]
    fn logged_causes_never_carry_url_queries_or_credentials() {
        let text = "error sending request for url (https://gitee.com/api/v5/repos/a/b?access_token=SECRET&ref=main): connection refused";
        let redacted = super::redact_urls(text);
        assert!(!redacted.contains("SECRET"), "{redacted}");
        assert!(
            redacted.contains("https://gitee.com/api/v5/repos/a/b"),
            "{redacted}"
        );
        assert!(redacted.ends_with("connection refused"), "{redacted}");
        let redacted =
            super::redact_urls("POST https://user:pass@hooks.example.com/x?key=K failed");
        assert!(
            !redacted.contains("pass") && !redacted.contains("key=K"),
            "{redacted}"
        );
        assert!(
            redacted.contains("https://hooks.example.com/x"),
            "{redacted}"
        );
        assert_eq!(super::redact_urls("no url here"), "no url here");
    }
}
