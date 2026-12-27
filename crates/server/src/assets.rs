//! Serves the built web UI from inside the binary so one executable is the
//! whole deployment in Docker mode and the Tauri sidecar in desktop mode.

use axum::{
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use rust_embed::Embed;
use sea_orm::EntityTrait;

#[derive(Embed)]
#[folder = "../../dist"]
struct Web;

pub async fn serve_configured(
    axum::extract::State(s): axum::extract::State<crate::state::AppState>,
    uri: Uri,
    headers: axum::http::HeaderMap,
) -> crate::error::Result<Response> {
    let path = uri.path().trim_start_matches('/');
    // Static assets retain their immutable caching and never query platform settings.
    if path != "index.html" && Web::get(path).is_some() {
        return Ok(serve(uri).await);
    }
    let row = crate::entities::platform_state::Entity::find_by_id(1)
        .one(&s.db)
        .await?;
    let config = crate::accounts::platform_scripts::Configuration::read(
        row.as_ref().and_then(|r| r.page_scripts.as_deref()),
    )?;
    let site = crate::accounts::site::Configuration::read(
        row.as_ref().and_then(|r| r.site_config.as_deref()),
    )?;
    let turnstile = crate::accounts::login_guard::Configuration::read(
        &s,
        row.as_ref().and_then(|r| r.login_security.as_deref()),
    )?
    .mode
        == "turnstile";
    if let Some((script, policy)) = config.document() {
        if let Some(file) = Web::get("index.html") {
            let html = localized_html(&file.data, &uri, &headers, Some(&site.site_name))
                .replace("</head>", &format!("{script}</head>"));
            let mut response =
                ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response();
            response.headers_mut().insert(
                header::CONTENT_SECURITY_POLICY,
                policy
                    .parse()
                    .map_err(|_| crate::error::ApiError::missing())?,
            );
            allow_turnstile(&mut response, turnstile)?;
            return Ok(response);
        }
    }
    let mut response = if let Some(file) = Web::get("index.html") {
        (
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            localized_html(&file.data, &uri, &headers, Some(&site.site_name)),
        )
            .into_response()
    } else {
        serve(uri).await
    };
    allow_turnstile(&mut response, turnstile)?;
    Ok(response)
}

fn localized_html(
    bytes: &[u8],
    uri: &Uri,
    headers: &axum::http::HeaderMap,
    site_name: Option<&str>,
) -> String {
    use crate::i18n::Locale;
    let locale = uri
        .path()
        .split('/')
        .nth(1)
        .filter(|tag| {
            Locale::ALL
                .iter()
                .any(|locale| locale.tag().eq_ignore_ascii_case(tag))
        })
        .and_then(Locale::from_tag)
        .unwrap_or_else(|| Locale::negotiate(headers));
    let catalog = match locale {
        Locale::EnUs => include_str!("../../../src/shared/i18n/locales/en-US.json"),
        Locale::ZhCn => include_str!("../../../src/shared/i18n/locales/zh-CN.json"),
        Locale::ZhTw => include_str!("../../../src/shared/i18n/locales/zh-TW.json"),
        Locale::JaJp => include_str!("../../../src/shared/i18n/locales/ja-JP.json"),
        Locale::KoKr => include_str!("../../../src/shared/i18n/locales/ko-KR.json"),
        Locale::MsMy => include_str!("../../../src/shared/i18n/locales/ms-MY.json"),
    };
    let value: serde_json::Value = serde_json::from_str(catalog).expect("UI locale catalog");
    let title = site_name
        .filter(|name| !name.is_empty())
        .or_else(|| value["app"]["title"].as_str())
        .unwrap_or("Application")
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let mut html = String::from_utf8_lossy(bytes).replace(
        "<html lang=\"en-US\">",
        &format!("<html lang=\"{}\">", locale.tag()),
    );
    if let Some(start) = html.find("<title>") {
        if let Some(end) = html[start..].find("</title>") {
            html.replace_range(start + 7..start + end, &title);
        }
    }
    html
}

fn allow_turnstile(response: &mut Response, enabled: bool) -> crate::error::Result<()> {
    if !enabled {
        return Ok(());
    }
    let policy = response
        .headers()
        .get(header::CONTENT_SECURITY_POLICY)
        .and_then(|h| h.to_str().ok())
        .unwrap_or(crate::DEFAULT_CSP);
    let mut directives = policy
        .split(';')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(|v| {
            if v.starts_with("script-src ") || v.starts_with("connect-src ") {
                format!("{v} https://challenges.cloudflare.com")
            } else {
                v.to_owned()
            }
        })
        .collect::<Vec<_>>();
    directives.push("frame-src 'self' https://challenges.cloudflare.com".into());
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        directives
            .join("; ")
            .parse()
            .map_err(|_| crate::error::ApiError::missing())?,
    );
    Ok(())
}

pub async fn serve(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let file = Web::get(path).or_else(|| Web::get("index.html"));
    match file {
        // A client-side route is not a file; the shell resolves it.
        Some(file) => {
            let mime = mime_guess::from_path(if Web::get(path).is_some() {
                path
            } else {
                "index.html"
            })
            .first_or_octet_stream();
            let mut response = ([(header::CONTENT_TYPE, mime.as_ref())], file.data).into_response();
            // Only real, content-addressed build outputs may survive an upgrade.
            // Unknown asset paths fall back to the shell and must never be cached.
            if Web::get(path).is_some()
                && path.starts_with("assets/")
                && path.rsplit_once('.').is_some_and(|(stem, _)| {
                    stem.get(stem.len().saturating_sub(9)..)
                        .is_some_and(|suffix| {
                            suffix.starts_with('-')
                                && suffix[1..].len() == 8
                                && suffix[1..].bytes().all(|byte| {
                                    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
                                })
                        })
                })
            {
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    "public, max-age=31536000, immutable".parse().unwrap(),
                );
            }
            response
        }
        None => (
            StatusCode::NOT_FOUND,
            crate::i18n::message("assets.not_built"),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn configured_site_name_is_escaped_in_initial_html() {
        let html = b"<html lang=\"en-US\"><head><title>Application</title></head></html>";
        let uri = "/zh-CN/login".parse().unwrap();
        let headers = axum::http::HeaderMap::new();
        let output = super::localized_html(html, &uri, &headers, Some("Example <&>"));
        assert!(output.contains("<title>Example &lt;&amp;&gt;</title>"));
        assert!(
            super::localized_html(html, &uri, &headers, Some(""))
                .contains("<title>AI 工作台</title>")
        );
    }
    #[test]
    fn first_document_title_uses_url_then_browser_language_then_english() {
        use super::*;
        let html = b"<html lang=\"en-US\"><head><title>Operations platform</title></head></html>";
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(header::ACCEPT_LANGUAGE, "ms-MY".parse().unwrap());
        assert!(
            localized_html(html, &"/zh-CN/login".parse().unwrap(), &headers, None)
                .contains("<title>AI 工作台</title>")
        );
        assert!(
            localized_html(html, &"/login".parse().unwrap(), &headers, None)
                .contains("<title>Ruang Kerja AI</title>")
        );
        headers.insert(header::ACCEPT_LANGUAGE, "xx-XX".parse().unwrap());
        assert!(
            localized_html(html, &"/login".parse().unwrap(), &headers, None)
                .contains("<title>AI Workspace</title>")
        );
    }
    use super::*;

    #[tokio::test]
    async fn build_assets_are_cached_but_shell_and_api_are_not() {
        let asset = Web::iter()
            .find(|path| path.starts_with("assets/index-") && path.ends_with(".js"))
            .expect("production frontend build");
        let app = axum::Router::new()
            .route(
                "/api/probe",
                axum::routing::get(|| async { "private data" }),
            )
            .route(
                "/api/private",
                axum::routing::get(|| async { [(header::CACHE_CONTROL, "private, no-store")] }),
            )
            .fallback(serve)
            .layer(axum::middleware::from_fn(|req, next| async {
                crate::guard(req, next).await
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();
        for (path, expected) in [
            (format!("/{asset}"), "public, max-age=31536000, immutable"),
            ("/".into(), "no-store"),
            ("/zh-CN/workspaces/example".into(), "no-store"),
            ("/assets/missing-AbCd1234.js".into(), "no-store"),
            ("/api/probe".into(), "no-store"),
            ("/api/private".into(), "private, no-store"),
        ] {
            let response = client.get(format!("{origin}{path}")).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                expected,
                "{path}"
            );
            assert_eq!(
                response.headers()[header::X_CONTENT_TYPE_OPTIONS],
                "nosniff"
            );
        }
        server.abort();
    }
}

#[cfg(test)]
#[test]
fn client_meta_requires_both_values() {
    let build = "f".repeat(64);
    let version = r#"<meta name="client-version" content="1.2.3-beta">"#;
    assert!(parse_client_build(version).is_none());
    let html = format!(r#"{version}<meta name="client-build" content="{build}" />"#);
    let (v, b) = parse_client_build(&html).unwrap();
    assert_eq!(v.to_string(), "1.2.3-beta");
    assert_eq!(b, build);
    assert!(parse_client_build(&format!("{html}{version}")).is_none());
}

pub(crate) fn client_build() -> Option<(crate::client_updates::Version, String)> {
    let file = Web::get("index.html")?;
    parse_client_build(std::str::from_utf8(&file.data).ok()?)
}

fn parse_client_build(html: &str) -> Option<(crate::client_updates::Version, String)> {
    let meta = |name: &str| {
        let expected = format!("name=\"{name}\"");
        let mut tags = html
            .split("<meta ")
            .skip(1)
            .filter_map(|tag| tag.split_once('>').map(|(attrs, _)| attrs))
            .filter(|attrs| {
                attrs
                    .split_ascii_whitespace()
                    .any(|field| field == expected)
            });
        let value = tags.next()?.split_once("content=\"")?.1.split_once('"')?.0;
        tags.next().is_none().then_some(value)
    };
    let version = crate::client_updates::Version::parse(meta("client-version")?)?;
    let build = meta("client-build")?;
    (build.len() == 64 && build.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| (version, build.to_owned()))
}
